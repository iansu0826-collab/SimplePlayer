//! 網路串流統計與自適應控制(停頓偵測、動態緩衝門檻、卡住看門狗、退避重連、自動升降畫質)。
//!
//! 所有判斷邏輯都寫成不依賴 mpv 的純函式與小型結構體,單位統一使用:
//! - 時間:`Instant` / `Duration`、影片位置 `f64`(秒)
//! - 速度與碼率:**位元組 / 秒**(`f64`,bytes/s;mpv 的 `video-bitrate` 為 bits/s 需除以 8,yt-dlp 的 `tbr` 為 kbps 需乘以 125)

use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 門檻常數(集中管理)
// ---------------------------------------------------------------------------

/// 網路串流基礎緩衝門檻(秒):方案 A 採 1.0 秒穩健起播,弱網路反覆停頓時自動拉高至 5 / 10 秒
pub const PAUSE_WAIT_BASE: f64 = 1.0;
/// 60 秒內停頓 ≥ 2 次時調高至 5 秒
pub const PAUSE_WAIT_MID: f64 = 5.0;
/// 60 秒內停頓 ≥ 4 次時調高至 10 秒(上限,避免每次恢復要等太久)
pub const PAUSE_WAIT_MAX: f64 = 10.0;
/// 計算近期停頓次數的滑動視窗
pub const STALL_WINDOW: Duration = Duration::from_secs(60);
pub const PAUSE_WAIT_MID_STALLS: usize = 2;
pub const PAUSE_WAIT_MAX_STALLS: usize = 4;
/// 連續 2 分鐘沒有停頓後,一步一步降回基礎 2 秒
pub const PAUSE_WAIT_STABLE: Duration = Duration::from_secs(120);

/// 跳轉(seek)後 3 秒內的緩衝屬於讀取新位置,不計入網路停頓
pub const SEEK_GRACE: Duration = Duration::from_secs(3);

/// 下載速度移動平均視窗(最近 30 秒有效下載取樣)
pub const SPEED_WINDOW: Duration = Duration::from_secs(30);
pub const SPEED_MAX_SAMPLES: usize = 30;

/// 緩衝持續 ≥ 15 秒且這段期間平均速度 < 1 KiB/s → 視為連線卡死(N4)
pub const STUCK_SECS: u64 = 15;
pub const STUCK_MAX_SPEED_BPS: f64 = 1024.0;

/// 串流中斷自動重連上限與退避秒數(N5:2s → 6s → 15s,避免斷線瞬間把重試用完)
pub const MAX_STREAM_RETRIES: u32 = 3;
pub const RETRY_BACKOFF_SECS: [u64; 3] = [2, 6, 15];
/// 距離最後一次重試 60 秒內的中斷算同一次
pub const RETRY_WINDOW: Duration = Duration::from_secs(60);

/// 自動降畫質門檻(N6):60 秒內停頓 ≥ 3 次,或單次停頓 ≥ 10 秒;且 30 秒均速 < 目前碼率 × 1.2
pub const LOWER_STALLS_60S: usize = 3;
pub const LOWER_LONG_STALL: Duration = Duration::from_secs(10);
pub const LOWER_SPEED_RATIO: f64 = 1.2;
/// 同一部影片兩次自動降級至少間隔 45 秒(讓新畫質有時間建立緩衝與量測速度)
pub const LOWER_COOLDOWN: Duration = Duration::from_secs(45);

/// 自動升回畫質門檻(N6):初始等待 2 分鐘、期間無停頓、均速 ≥ 上一級碼率 × 1.5、已緩衝 ≥ 20 秒
pub const RAISE_HOLD_BASE: Duration = Duration::from_secs(120);
pub const RAISE_HOLD_MAX: Duration = Duration::from_secs(900);
pub const RAISE_SPEED_RATIO: f64 = 1.5;
pub const RAISE_MIN_BUFFER_SECS: f64 = 20.0;
/// 符合回升條件時,若接下來 10 秒內有章節切換點就等跨章時重開,減少打斷感
pub const RAISE_CHAPTER_LOOKAHEAD: f64 = 10.0;
/// 防抖動:回升後 5 分鐘內又因停頓降級 → 下次回升等待時間加倍(最多 15 分鐘)
pub const FLAP_WINDOW: Duration = Duration::from_secs(300);
/// 連續穩定 15 分鐘無停頓與降級後,回升等待時間重設回基礎 2 分鐘
pub const FLAP_RESET_STABLE: Duration = Duration::from_secs(900);

/// 由高到低的視訊畫質階梯(`audio` 不參與自動升降)
pub const QUALITIES: &[&str] = &["best", "2160", "1440", "1080", "720", "480"];

// ---------------------------------------------------------------------------
// N2: 停頓偵測與統計
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StallRecord {
    pub start: Instant,
    pub end: Instant,
    pub pos: f64,
}

#[derive(Debug, Clone, Default)]
pub struct StallTracker {
    /// 開檔 / 重開後收到第一次 `EV_PLAYBACK_RESTART` 的(時間, 位置)
    restart_at: Option<(Instant, f64)>,
    /// 畫面已確實往前播放(排除 `cache-pause-initial=yes` 在第一張畫面 `EV_PLAYBACK_RESTART` 後立刻觸發的初始緩衝)
    started: bool,
    last_seek_at: Option<Instant>,
    /// 正在進行中的停頓:(開始時間, 當時播放位置)
    cur: Option<(Instant, f64)>,
    /// 已結束的停頓紀錄(保留最近幾分鐘供視窗統計)
    history: VecDeque<StallRecord>,
    /// 這部影片累計停頓次數(資訊面板顯示用)
    total: usize,
}

impl StallTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 換片時重置全部統計
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 同一部影片重開(重連或換畫質):結束目前停頓並重新排除開檔初始緩衝,但保留本片累計與歷史紀錄
    pub fn on_reload(&mut self, now: Instant) {
        if let Some((start, pos)) = self.cur.take() {
            self.push_record(StallRecord { start, end: now.max(start), pos });
        }
        self.restart_at = None;
        self.started = false;
    }

    /// 收到 `EV_PLAYBACK_RESTART`:記下基準時間與位置
    pub fn on_playback_restart_at(&mut self, now: Instant, pos: f64) {
        if self.restart_at.is_none() {
            self.restart_at = Some((now, pos));
        }
    }

    #[cfg(test)]
    pub fn on_playback_restart(&mut self) {
        self.on_playback_restart_at(Instant::now(), 0.0);
        self.started = true;
    }

    /// `time-pos` 前進超過 0.25 秒即確認初始緩衝已完成、正式進入播放
    pub fn on_pos(&mut self, pos: f64) {
        if !self.started {
            if let Some((_, p0)) = self.restart_at {
                if (pos - p0).abs() > 0.25 {
                    self.started = true;
                }
            }
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    /// 記錄使用者或程式觸發的 seek
    pub fn on_seek(&mut self, now: Instant) {
        self.last_seek_at = Some(now);
    }

    pub fn has_sought(&self) -> bool {
        self.last_seek_at.is_some()
    }

    /// `paused-for-cache` 變化時呼叫。若剛剛開始一次計入統計的新停頓,回傳 `true`。
    pub fn on_buffering(&mut self, buffering: bool, now: Instant, pos: f64) -> bool {
        if buffering {
            if self.cur.is_some() {
                return false;
            }
            if !self.started {
                let Some((t0, p0)) = self.restart_at else {
                    return false;
                };
                // `cache-pause-initial=yes` 會在第一張畫面解出(`EV_PLAYBACK_RESTART`)後幾十毫秒內、位置未動時進入初始緩衝
                if now.saturating_duration_since(t0) < Duration::from_millis(600) && (pos - p0).abs() <= 0.25 {
                    return false;
                }
                self.started = true;
            }
            if self.last_seek_at.is_some_and(|t| now.saturating_duration_since(t) < SEEK_GRACE) {
                return false;
            }
            self.cur = Some((now, pos));
            self.total += 1;
            true
        } else {
            if let Some((start, p0)) = self.cur.take() {
                self.push_record(StallRecord { start, end: now.max(start), pos: p0 });
            }
            false
        }
    }

    /// 除錯鉤子(`SP_DEBUG_NAV=stall:<秒>`):注入一次假停頓
    pub fn inject_stall(&mut self, dur: Duration, now: Instant, pos: f64) {
        let start = now.checked_sub(dur).unwrap_or(now);
        self.total += 1;
        self.push_record(StallRecord { start, end: now, pos });
    }

    fn push_record(&mut self, rec: StallRecord) {
        self.history.push_back(rec);
        while self.history.len() > 128 {
            self.history.pop_front();
        }
    }

    /// 過去 `window` 內且在 `since` 之後的停頓次數(降級後只統計新畫質之下的停頓,不重複用舊畫質的停頓連降兩級)
    pub fn stalls_since(&self, since: Option<Instant>, now: Instant, window: Duration) -> usize {
        let win_start = now.checked_sub(window).unwrap_or(now);
        let done = self
            .history
            .iter()
            .filter(|r| r.end >= win_start && since.is_none_or(|s| r.end > s))
            .count();
        let cur = self.cur.is_some_and(|(st, _)| since.is_none_or(|s| st >= s));
        done + usize::from(cur)
    }

    /// 過去 `window` 內且在 `since` 之後最長的一次停頓時間
    pub fn max_stall_since(&self, since: Option<Instant>, now: Instant, window: Duration) -> Duration {
        let win_start = now.checked_sub(window).unwrap_or(now);
        let hist_max = self
            .history
            .iter()
            .filter(|r| r.end >= win_start && since.is_none_or(|s| r.end > s))
            .map(|r| r.end.saturating_duration_since(r.start))
            .max()
            .unwrap_or(Duration::ZERO);
        let cur_dur = self
            .cur
            .filter(|(st, _)| since.is_none_or(|s| *st >= s))
            .map(|(st, _)| now.saturating_duration_since(st))
            .unwrap_or(Duration::ZERO);
        hist_max.max(cur_dur)
    }

    /// 過去 `window` 內的停頓次數(含正在進行中的停頓)
    pub fn stalls_in(&self, now: Instant, window: Duration) -> usize {
        self.stalls_since(None, now, window)
    }

    /// 若目前正處於計入統計的停頓中,回傳已持續多久
    pub fn stalled_for(&self, now: Instant) -> Option<Duration> {
        self.cur.map(|(start, _)| now.saturating_duration_since(start))
    }

    /// 過去 `window` 內最長的一次停頓時間(含正在進行中的停頓)
    pub fn max_stall_in(&self, now: Instant, window: Duration) -> Duration {
        self.max_stall_since(None, now, window)
    }

    /// 最近一次停頓的時間點(進行中則為 `now`)
    pub fn last_stall_at(&self, now: Instant) -> Option<Instant> {
        if self.cur.is_some() {
            Some(now)
        } else {
            self.history.back().map(|r| r.end)
        }
    }

    /// 最近一次停頓發生時的影片位置(秒)
    pub fn last_stall_pos(&self) -> Option<f64> {
        self.cur.map(|(_, p)| p).or_else(|| self.history.back().map(|r| r.pos))
    }

    pub fn total_stalls(&self) -> usize {
        self.total
    }
}

// ---------------------------------------------------------------------------
// N3: 動態調整 cache-pause-wait
// ---------------------------------------------------------------------------

/// 依近 60 秒停頓次數與連續穩定時間計算新的 `cache-pause-wait`(秒)。
pub fn pause_wait_for(stalls_60s: usize, current: f64, stable_for: Duration) -> f64 {
    let want = if stalls_60s >= PAUSE_WAIT_MAX_STALLS {
        PAUSE_WAIT_MAX
    } else if stalls_60s >= PAUSE_WAIT_MID_STALLS {
        PAUSE_WAIT_MID
    } else {
        PAUSE_WAIT_BASE
    };
    if want > current {
        return want;
    }
    if current > PAUSE_WAIT_BASE && stalls_60s == 0 && stable_for >= PAUSE_WAIT_STABLE {
        if current > PAUSE_WAIT_MID + 0.1 {
            PAUSE_WAIT_MID
        } else {
            PAUSE_WAIT_BASE
        }
    } else {
        current.max(PAUSE_WAIT_BASE)
    }
}

// ---------------------------------------------------------------------------
// N5: 退避重連排程
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StreamRetry {
    pub path: PathBuf,
    pub count: u32,
    pub first_at: Instant,
    /// 最後一次排程或執行重連的時間(60 秒視窗從這裡算起)
    pub last_at: Instant,
    pub pos: f64,
    pub due: Option<Instant>,
}

impl StreamRetry {
    /// 排程下一次重連:回傳 `(更新後的狀態, 等待秒數)`。已達 `MAX_STREAM_RETRIES` 時回傳 `None`。
    /// 若已經在等待排程(`due.is_some()`)且路徑相同,直接回傳剩餘秒數不重複累加次數。
    pub fn schedule(prev: Option<&Self>, path: PathBuf, cur_pos: f64, now: Instant) -> Option<(Self, u64)> {
        if let Some(r) = prev {
            if r.path == path {
                if let Some(due) = r.due {
                    let rem = due.saturating_duration_since(now).as_secs().max(1);
                    return Some((r.clone(), rem));
                }
            }
        }
        let (count, first_at, pos) = match prev {
            Some(r) if r.path == path && now.saturating_duration_since(r.last_at) < RETRY_WINDOW => {
                (r.count, r.first_at, r.pos)
            }
            _ => (0, now, (cur_pos - 2.0).max(0.0)),
        };
        if count >= MAX_STREAM_RETRIES {
            return None;
        }
        let wait_secs = RETRY_BACKOFF_SECS
            .get(count as usize)
            .copied()
            .unwrap_or(*RETRY_BACKOFF_SECS.last().unwrap());
        let next = Self {
            path,
            count: count + 1,
            first_at,
            last_at: now,
            pos,
            due: Some(now + Duration::from_secs(wait_secs)),
        };
        Some((next, wait_secs))
    }

    /// 這部影片是否在同一次中斷的 60 秒重試視窗內(供開檔立即失敗時接續重試)
    pub fn active_for(&self, path: &Path, now: Instant) -> bool {
        self.path == path && now.saturating_duration_since(self.last_at) < RETRY_WINDOW
    }

    /// 檢查排程是否到時:到時則清除 `due`、更新 `last_at`,回傳 `(path, count, pos)` 以執行 `loadfile`
    pub fn poll_due(&mut self, now: Instant) -> Option<(PathBuf, u32, f64)> {
        let due = self.due?;
        if now < due {
            return None;
        }
        self.due = None;
        self.last_at = now;
        Some((self.path.clone(), self.count, self.pos))
    }
}

// ---------------------------------------------------------------------------
// N6: 畫質階梯、碼率估算與自動升降決策
// ---------------------------------------------------------------------------

fn quality_rank(q: &str) -> Option<usize> {
    QUALITIES.iter().position(|&x| x == q)
}

pub fn quality_label(q: &str) -> &'static str {
    match q {
        "best" => t!("最佳", "Best"),
        "2160" => "2160p",
        "1440" => "1440p",
        "1080" => "1080p",
        "720" => "720p",
        "480" => "480p",
        "audio" => t!("僅音訊", "Audio only"),
        _ => "1080p",
    }
}

/// 有效畫質 = `min(使用者設定上限, 暫時覆寫)`。`audio` 永遠維持 `audio`。
pub fn effective_quality<'a>(user_cap: &'a str, ovr: Option<&'a str>) -> &'a str {
    if user_cap == "audio" {
        return "audio";
    }
    let Some(c_idx) = quality_rank(user_cap) else {
        return user_cap;
    };
    match ovr.and_then(quality_rank) {
        // 索引越大代表畫質越低(0 = best, 5 = 480)
        Some(o_idx) if o_idx > c_idx => QUALITIES[o_idx],
        _ => QUALITIES[c_idx],
    }
}

/// 往下降一級(best→2160→1440→1080→720→480);已在 480 或 audio 時回傳 `None`
pub fn lower_one(q: &str) -> Option<&'static str> {
    let idx = quality_rank(q)?;
    QUALITIES.get(idx + 1).copied()
}

/// 往上升一級,但不超過 `user_cap`;已達上限或 `audio` 時回傳 `None`
pub fn raise_one(cur: &str, user_cap: &str) -> Option<&'static str> {
    if cur == "audio" || user_cap == "audio" {
        return None;
    }
    let cur_idx = quality_rank(cur)?;
    let cap_idx = quality_rank(user_cap)?;
    if cur_idx <= cap_idx || cur_idx == 0 {
        return None;
    }
    let next_idx = (cur_idx - 1).max(cap_idx);
    Some(QUALITIES[next_idx])
}

/// 從 yt-dlp info JSON 擷取的各畫質階層最大總碼率(bytes/s)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TierBitrates {
    /// 對應 QUALITIES 順序:[best, 2160, 1440, 1080, 720, 480],0.0 表示未知
    bps: [f64; 6],
}

impl TierBitrates {
    pub fn get(&self, q: &str) -> Option<f64> {
        let idx = quality_rank(q)?;
        let v = self.bps[idx];
        (v > 0.0).then_some(v)
    }

    pub fn is_empty(&self) -> bool {
        self.bps.iter().all(|&v| v <= 0.0)
    }

    pub fn set(&mut self, q: &str, v: f64) {
        if let Some(idx) = quality_rank(q) {
            if v.is_finite() && v > 0.0 {
                self.bps[idx] = v;
            }
        }
    }
}

/// 從 yt-dlp `-J` 的 JSON 解析各畫質階層的預估總碼率(bytes/s)。
/// 單獨視訊軌會加上最高音訊軌的 `abr`,合併軌直接用 `tbr`。
pub fn parse_format_bitrates(json: &[u8], avoid_av1: bool) -> TierBitrates {
    let Ok(v) = serde_json::from_slice::<Value>(json) else {
        return TierBitrates::default();
    };
    fn s<'a>(o: &'a Value, k: &str) -> &'a str {
        o.get(k).and_then(Value::as_str).unwrap_or("")
    }
    let num = |o: &Value, k: &str| o.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);

    let mut all_fmts: Vec<&Value> = Vec::new();
    if let Some(arr) = v.get("formats").and_then(Value::as_array) {
        all_fmts.extend(arr.iter());
    }
    if let Some(arr) = v.get("requested_formats").and_then(Value::as_array) {
        all_fmts.extend(arr.iter());
    }

    let mut max_audio_kbps = 0.0f64;
    for fmt in &all_fmts {
        let is_vid = !matches!(s(fmt, "vcodec"), "" | "none");
        let is_aud = !matches!(s(fmt, "acodec"), "" | "none");
        let note = format!("{} {}", s(fmt, "format_note"), s(fmt, "format_id")).to_ascii_lowercase();
        if !is_vid && is_aud && !note.contains("drc") {
            if let Some(r) = num(fmt, "abr").or_else(|| num(fmt, "tbr")) {
                max_audio_kbps = max_audio_kbps.max(r);
            }
        }
    }

    let mut out = TierBitrates::default();
    for fmt in &all_fmts {
        let vcodec = s(fmt, "vcodec");
        if matches!(vcodec, "" | "none") {
            continue;
        }
        if avoid_av1 && vcodec.starts_with("av01") {
            continue;
        }
        let Some(v_kbps) = num(fmt, "tbr").or_else(|| num(fmt, "vbr")) else {
            continue;
        };
        let has_aud = !matches!(s(fmt, "acodec"), "" | "none");
        let total_bps = (if has_aud { v_kbps } else { v_kbps + max_audio_kbps }) * 125.0;
        // best(索引 0):所有視訊格式中的最高碼率
        out.bps[0] = out.bps[0].max(total_bps);
        if let Some(h) = num(fmt, "height") {
            let h = h.round() as u32;
            let band = if h <= 480 {
                Some(5) // 480
            } else if h <= 720 {
                Some(4) // 720
            } else if h <= 1080 {
                Some(3) // 1080
            } else if h <= 1440 {
                Some(2) // 1440
            } else if h <= 2160 {
                Some(1) // 2160
            } else {
                None
            };
            if let Some(i) = band {
                out.bps[i] = out.bps[i].max(total_bps);
            }
        }
    }
    out
}

/// 相鄰往上一級的比例表(沒有 yt-dlp JSON 時的備援)
pub fn step_up_ratio(from_q: &str, to_q: &str) -> f64 {
    let (Some(a), Some(b)) = (quality_rank(from_q), quality_rank(to_q)) else {
        return 2.0;
    };
    if a <= b {
        return 1.0;
    }
    let mut mult = 1.0;
    let mut i = a;
    while i > b {
        mult *= match QUALITIES[i] {
            "480" => 2.0,  // 480 → 720
            "720" => 2.0,  // 720 → 1080
            "1080" => 1.8, // 1080 → 1440
            "1440" => 2.2, // 1440 → 2160
            "2160" => 1.2, // 2160 → best
            _ => 1.5,
        };
        i -= 1;
    }
    mult
}

/// 估算上一級 `next_q` 的碼率(bytes/s):優先用 yt-dlp `formats[].tbr`,其次用目前碼率 × 比例表
pub fn estimate_next_bitrate(
    cur_q: &str,
    next_q: &str,
    cur_bitrate_bps: Option<f64>,
    tiers: Option<&TierBitrates>,
) -> Option<f64> {
    if let Some(b) = tiers.and_then(|t| t.get(next_q)) {
        // 若已知目前實際碼率,確保上一級估計值不會反常地比目前碼率還低
        return Some(match cur_bitrate_bps {
            Some(cur) if cur > 0.0 => b.max(cur * 1.15),
            _ => b,
        });
    }
    cur_bitrate_bps
        .filter(|&b| b > 0.0)
        .map(|b| b * step_up_ratio(cur_q, next_q))
}

/// 供 `should_lower` / `should_raise` 判斷的快照資料(純資料,方便單元測試)
#[derive(Debug, Clone)]
pub struct QualityStats<'a> {
    pub auto_enabled: bool,
    pub is_ytdl_stream: bool,
    pub user_cap: &'a str,
    pub quality_override: Option<&'a str>,
    pub stalls_60s: usize,
    pub max_stall_60s: Duration,
    /// 最近 30 秒有效下載均速(bytes/s)
    pub avg_speed_bps: Option<f64>,
    /// 目前播放軌總碼率(bytes/s;`video-bitrate + audio-bitrate` / 8)
    pub cur_bitrate_bps: Option<f64>,
    /// 下一級(往上升一級)的預估碼率(bytes/s)
    pub next_bitrate_bps: Option<f64>,
    /// `demuxer-cache-duration`(秒)
    pub cache_duration: f64,
    pub last_lower_at: Option<Instant>,
    pub last_change_at: Option<Instant>,
    pub last_stall_at: Option<Instant>,
    pub lower_cooldown: Duration,
    pub raise_hold: Duration,
}

/// 是否應該自動往下降一級畫質
pub fn should_lower(s: &QualityStats<'_>, now: Instant) -> bool {
    if !s.auto_enabled || !s.is_ytdl_stream {
        return false;
    }
    let eff = effective_quality(s.user_cap, s.quality_override);
    if lower_one(eff).is_none() {
        return false;
    }
    if s.last_lower_at.is_some_and(|t| now.saturating_duration_since(t) < s.lower_cooldown) {
        return false;
    }
    let stall_bad = s.stalls_60s >= LOWER_STALLS_60S || s.max_stall_60s >= LOWER_LONG_STALL;
    if !stall_bad {
        return false;
    }
    // 讀得到碼率與均速時,需滿足均速 < 目前碼率 × 1.2;讀不到碼率時只依停頓條件
    match (s.avg_speed_bps, s.cur_bitrate_bps.filter(|&b| b > 0.0)) {
        (Some(sp), Some(br)) => sp < br * LOWER_SPEED_RATIO,
        _ => true,
    }
}

/// 回升評估結果(同時供決策、資訊面板與 `netinfo` 除錯輸出共用,確保顯示完全一致)
#[derive(Debug, Clone, PartialEq)]
pub enum RaiseStatus {
    /// 目前沒有覆寫(已在或高於使用者設定)
    NoOverride,
    /// 自動調整已關閉或非適用串流
    Disabled,
    /// 距離上次升降級還未滿 `raise_hold`(附剩餘時間)
    WaitingHold(Duration),
    /// 近期有停頓,需再穩定一段時間(附剩餘時間)
    RecentStall(Duration),
    /// 平均下載速度不足以撐起上一級 × 1.5
    SlowSpeed { avg_bps: f64, need_bps: f64 },
    /// 已緩衝秒數未達 20 秒
    LowBuffer { buffered: f64, need: f64 },
    /// 條件全部成立,可以往上升一級
    Ready,
}

pub fn evaluate_raise(s: &QualityStats<'_>, now: Instant) -> RaiseStatus {
    if !s.auto_enabled || !s.is_ytdl_stream {
        return RaiseStatus::Disabled;
    }
    let eff = effective_quality(s.user_cap, s.quality_override);
    if raise_one(eff, s.user_cap).is_none() {
        return RaiseStatus::NoOverride;
    }
    if let Some(ch) = s.last_change_at {
        let elapsed = now.saturating_duration_since(ch);
        if elapsed < s.raise_hold {
            return RaiseStatus::WaitingHold(s.raise_hold - elapsed);
        }
    }
    if let Some(st) = s.last_stall_at {
        let elapsed = now.saturating_duration_since(st);
        if elapsed < s.raise_hold {
            return RaiseStatus::RecentStall(s.raise_hold - elapsed);
        }
    }
    if s.cache_duration < RAISE_MIN_BUFFER_SECS {
        return RaiseStatus::LowBuffer {
            buffered: s.cache_duration,
            need: RAISE_MIN_BUFFER_SECS,
        };
    }
    let Some(next_br) = s.next_bitrate_bps.filter(|&b| b > 0.0) else {
        return RaiseStatus::SlowSpeed { avg_bps: s.avg_speed_bps.unwrap_or(0.0), need_bps: 0.0 };
    };
    let need_bps = next_br * RAISE_SPEED_RATIO;
    let avg_bps = s.avg_speed_bps.unwrap_or(0.0);
    if avg_bps < need_bps {
        return RaiseStatus::SlowSpeed { avg_bps, need_bps };
    }
    RaiseStatus::Ready
}

pub fn should_raise(s: &QualityStats<'_>, now: Instant) -> bool {
    evaluate_raise(s, now) == RaiseStatus::Ready
}

/// 控制列「緩衝中…」顯示文字(N7:含百分比與「網路較慢」提示)
pub fn format_buffering_label(pct: Option<u8>, slow: bool) -> String {
    let mut s = match pct {
        Some(p) => tf!("緩衝中… {}%", "Buffering… {}%", p.min(100)),
        None => t!("緩衝中…", "Buffering…").to_string(),
    };
    if slow {
        s += t!("(網路較慢)", " (slow network)");
    }
    s
}

/// 資訊面板的畫質回升狀態文字(N7)
pub fn format_raise_status(status: &RaiseStatus, pending_chapter: bool) -> Option<String> {
    let fmt_dur = |d: Duration| -> String {
        let secs = d.as_secs().max(1);
        if secs >= 60 {
            tf!("{} 分 {} 秒", "{}m {}s", secs / 60, secs % 60)
        } else {
            tf!("{secs} 秒", "{secs} s")
        }
    };
    match status {
        RaiseStatus::NoOverride | RaiseStatus::Disabled => None,
        RaiseStatus::WaitingHold(rem) => Some(tf!("約 {}後嘗試提升", "Try raising in ~{}", fmt_dur(*rem))),
        RaiseStatus::RecentStall(rem) => Some(tf!(
            "暫不提升:最近有停頓(約 {}後再試)",
            "Not raising: recent stall (~{} left)",
            fmt_dur(*rem)
        )),
        RaiseStatus::SlowSpeed { .. } => Some(t!("暫不提升:速度不足", "Not raising: speed too low").to_string()),
        RaiseStatus::LowBuffer { buffered, need } => Some(tf!(
            "暫不提升:緩衝不足({buffered:.0}/{need:.0} 秒)",
            "Not raising: buffer too low ({buffered:.0}/{need:.0} s)"
        )),
        RaiseStatus::Ready if pending_chapter => {
            Some(t!("即將提升(等待章節切換)", "Raising soon (at next chapter)").to_string())
        }
        RaiseStatus::Ready => Some(t!("準備提升畫質…", "Raising quality…").to_string()),
    }
}

// ---------------------------------------------------------------------------
// 執行期狀態容器(掛在 App.net)
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct NetState {
    pub stalls: StallTracker,
    /// 最近 30 秒「正在下載時」的速度取樣(時間, bytes/s)
    speed_samples: VecDeque<(Instant, f64)>,
    /// 最新一次讀到的即時 `cache-speed`(bytes/s)
    pub last_speed_bps: Option<f64>,
    /// 最新一次讀到的 `demuxer-cache-duration`(秒)
    pub cache_duration: f64,
    /// 最新一次讀到的 `demuxer-cache-idle`
    pub cache_idle: bool,
    /// 上一次每秒取樣時 mpv 回報的原始 `cache-speed` 與 `cache_duration`(識別 `recv()` 阻塞時凍結未更新的舊速度)
    prev_raw_speed: Option<f64>,
    prev_cache_dur: Option<f64>,
    prev_fw_bytes: Option<f64>,
    /// 緩衝百分比 `cache-buffering-state`(0..=100)
    pub buffering_pct: Option<u8>,
    /// 目前有效碼率(bytes/s)
    pub cur_bitrate_bps: Option<f64>,
    /// 目前串流檔案設定的 `cache-pause-wait`(秒)
    pub pause_wait: f64,
    /// 上次調整 `cache-pause-wait` 或發生停頓的時間(計算連續穩定 2 分鐘降回用)
    pub wait_anchor: Instant,
    /// N4 卡住看門狗:本次連續 `st.buffering` 的開始時間、起始 `fw-bytes` 與期間內速度總和/次數
    stuck_since: Option<Instant>,
    stuck_start_fw: Option<f64>,
    stuck_last_fw: Option<f64>,
    stuck_speed_sum: f64,
    stuck_speed_cnt: u32,
    /// N6 自動調整畫質的跨影片狀態(換片時保留覆寫與防抖動計時)
    pub quality_override: Option<String>,
    pub last_lower_at: Option<Instant>,
    pub last_raise_at: Option<Instant>,
    pub last_change_at: Option<Instant>,
    pub last_any_stall_at: Option<Instant>,
    /// 未縮放的基礎回升等待時間(預設 2 分鐘;防抖動加倍 2→4→8→15 分鐘)
    pub raise_hold_raw: Duration,
    /// 符合回升條件且 10 秒內有章節點:記下預計切換的章節時間與開始等待時間
    pub pending_raise_chapter: Option<(f64, Instant)>,
    /// `SP_DEBUG_NAV=nettime:<倍數>` 時間加速倍率(預設 1.0)
    pub time_scale: f64,
    /// `SP_DEBUG_NAV=fakeyt` 讓本機 HTTP 測試網址套用 N6
    pub fakeyt: bool,
    /// 開檔時間(用來在極高速瞬間填滿快取時估算保底下載速度)
    pub file_opened_at: Instant,
}

impl Default for NetState {
    fn default() -> Self {
        let now = Instant::now();
        let mut time_scale = 1.0;
        let mut fakeyt = false;
        if let Ok(spec) = std::env::var("SP_DEBUG_NAV") {
            for item in spec.split(',') {
                let act = item.split('@').next().unwrap_or(item).trim();
                if act == "fakeyt" {
                    fakeyt = true;
                } else if let Some(sc) = act.strip_prefix("nettime:").and_then(|v| v.parse::<f64>().ok()) {
                    if (item.ends_with("@0") || !item.contains('@')) && sc.is_finite() && sc > 0.0 {
                        time_scale = sc;
                    }
                }
            }
        }
        Self {
            stalls: StallTracker::new(),
            speed_samples: VecDeque::new(),
            last_speed_bps: None,
            cache_duration: 0.0,
            cache_idle: false,
            prev_raw_speed: None,
            prev_cache_dur: None,
            prev_fw_bytes: None,
            buffering_pct: None,
            cur_bitrate_bps: None,
            pause_wait: PAUSE_WAIT_BASE,
            wait_anchor: now,
            stuck_since: None,
            stuck_start_fw: None,
            stuck_last_fw: None,
            stuck_speed_sum: 0.0,
            stuck_speed_cnt: 0,
            quality_override: None,
            last_lower_at: None,
            last_raise_at: None,
            last_change_at: None,
            last_any_stall_at: None,
            raise_hold_raw: RAISE_HOLD_BASE,
            pending_raise_chapter: None,
            time_scale,
            fakeyt,
            file_opened_at: now,
        }
    }
}

impl NetState {
    pub fn scaled(&self, d: Duration) -> Duration {
        let sc = if self.time_scale.is_finite() && self.time_scale > 0.0 {
            self.time_scale
        } else {
            1.0
        };
        Duration::from_secs_f64((d.as_secs_f64() / sc).max(0.05))
    }

    pub fn effective_raise_hold(&self) -> Duration {
        self.scaled(self.raise_hold_raw)
    }

    pub fn effective_lower_cooldown(&self) -> Duration {
        self.scaled(LOWER_COOLDOWN)
    }

    /// 換到新的一部影片時重置單片統計(保留 `quality_override` 與防抖動狀態)
    pub fn reset_for_new_file(&mut self, now: Instant) {
        self.stalls.reset();
        self.speed_samples.clear();
        self.last_speed_bps = None;
        self.cache_duration = 0.0;
        self.cache_idle = false;
        self.prev_raw_speed = None;
        self.prev_cache_dur = None;
        self.prev_fw_bytes = None;
        self.buffering_pct = None;
        self.cur_bitrate_bps = None;
        self.pause_wait = PAUSE_WAIT_BASE;
        self.wait_anchor = now;
        self.stuck_since = None;
        self.stuck_start_fw = None;
        self.stuck_last_fw = None;
        self.stuck_speed_sum = 0.0;
        self.stuck_speed_cnt = 0;
        self.pending_raise_chapter = None;
        self.file_opened_at = now;
        // 換片時重置本片的降級冷卻(新影片若也卡,不必等上一部的 45 秒)
        self.last_lower_at = None;
    }

    /// 同一部影片重開(重連或換畫質)
    pub fn on_same_file_reload(&mut self, now: Instant) {
        self.stalls.on_reload(now);
        self.buffering_pct = None;
        self.cache_duration = 0.0;
        self.cache_idle = false;
        self.prev_raw_speed = None;
        self.prev_cache_dur = None;
        self.prev_fw_bytes = None;
        self.stuck_since = None;
        self.stuck_start_fw = None;
        self.stuck_last_fw = None;
        self.stuck_speed_sum = 0.0;
        self.stuck_speed_cnt = 0;
        self.pending_raise_chapter = None;
        self.file_opened_at = now;
    }

    /// 手動調整畫質或關閉自動調整:清除暫時覆寫與等待狀態
    pub fn clear_override(&mut self) {
        self.quality_override = None;
        self.pending_raise_chapter = None;
    }

    /// 記錄一次新的停頓(真實或注入)
    pub fn note_stall(&mut self, now: Instant) {
        self.wait_anchor = now;
        self.last_any_stall_at = Some(now);
        self.pending_raise_chapter = None;
    }

    /// 注入假停頓時同步壓低目前速度樣本,使不限速環境也能測自動降畫質;之後真實取樣會自然補回
    pub fn inject_stall(&mut self, dur: Duration, now: Instant, pos: f64) {
        self.stalls.inject_stall(dur, now, pos);
        self.note_stall(now);
        self.speed_samples.clear();
        self.speed_samples.push_back((now, 0.0));
        self.last_speed_bps = Some(0.0);
    }

    /// 每秒推進速度與快取樣本
    pub fn record_sample(
        &mut self,
        now: Instant,
        speed_bps: Option<f64>,
        cache_dur: Option<f64>,
        cache_idle: bool,
        fw_bytes: Option<f64>,
        buffering: bool,
        paused: bool,
    ) {
        // 當底層 TCP 連線卡死在 recv() 時,mpv 的讀取執行緒阻塞,不會重算 cache-speed(會一直回報斷線前的高速舊值)。
        // 若正處於 paused-for-cache(解碼器已暫停消耗快取),但 fw-bytes 沒增加,或已緩衝秒數沒增加且原始 cache-speed 完全凍結未變,
        // 代表這 1 秒沒有收到任何新封包,實際速度為 0。
        let cur_dur = cache_dur.unwrap_or(0.0).max(0.0);
        let frozen_in_recv = buffering
            && !paused
            && match (self.prev_fw_bytes, fw_bytes) {
                (Some(prev), Some(cur)) => cur <= prev,
                _ => {
                    self.prev_cache_dur.is_some_and(|pd| cur_dur <= pd + 0.01)
                        && match (self.prev_raw_speed, speed_bps) {
                            (Some(ps), Some(cs)) => (cs - ps).abs() < 1e-6,
                            _ => false,
                        }
                }
            };
        let eff_speed = if frozen_in_recv { Some(0.0) } else { speed_bps };
        self.prev_raw_speed = speed_bps;
        self.prev_cache_dur = Some(cur_dur);
        self.prev_fw_bytes = fw_bytes;
        self.last_speed_bps = eff_speed;
        self.cache_duration = cur_dur;
        self.cache_idle = cache_idle;

        // 只有在實際從網路拉資料(!cache_idle 或正在緩衝,或速度 > 0)時才納入移動平均,
        // 避免 64 MiB 快取填滿進入 idle 後 cache-speed=0 把真實網速洗成 0
        if let Some(sp) = eff_speed.filter(|x| x.is_finite() && *x >= 0.0) {
            if !cache_idle || buffering || sp > 0.0 {
                self.speed_samples.push_back((now, sp));
                while self.speed_samples.len() > SPEED_MAX_SAMPLES {
                    self.speed_samples.pop_front();
                }
                while self
                    .speed_samples
                    .front()
                    .is_some_and(|(t, _)| now.saturating_duration_since(*t) > SPEED_WINDOW)
                {
                    self.speed_samples.pop_front();
                }
            }
        }
        // 極高速連線(如本機伺服器或高速光纖)在第一個每秒 tick 前就已把整段影片載入快取進入 idle:
        // 用已緩衝位元組 / 開檔經過秒數算保底速度
        if cache_idle && self.speed_samples.is_empty() && self.cache_duration >= 1.0 {
            let elapsed = now.saturating_duration_since(self.file_opened_at).as_secs_f64().max(0.1);
            let bytes = fw_bytes
                .filter(|&b| b > 0.0)
                .or_else(|| self.cur_bitrate_bps.map(|br| br * self.cache_duration))
                .unwrap_or(0.0);
            if bytes > 0.0 {
                self.speed_samples.push_back((now, bytes / elapsed));
            }
        }

        // N4 卡住看門狗計時(使用者暫停時不計)
        if buffering && !paused {
            if self.stuck_since.is_none() {
                self.stuck_since = Some(now);
                self.stuck_start_fw = fw_bytes;
            }
            self.stuck_last_fw = fw_bytes;
            self.stuck_speed_sum += eff_speed.unwrap_or(0.0).max(0.0);
            self.stuck_speed_cnt += 1;
        } else {
            self.stuck_since = None;
            self.stuck_start_fw = None;
            self.stuck_last_fw = None;
            self.stuck_speed_sum = 0.0;
            self.stuck_speed_cnt = 0;
        }

        // 防抖動連續穩定 15 分鐘後重設回基礎 2 分鐘
        if self.raise_hold_raw > RAISE_HOLD_BASE {
            let anchor = match (self.last_any_stall_at, self.last_lower_at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            if anchor.is_none_or(|t| now.saturating_duration_since(t) >= self.scaled(FLAP_RESET_STABLE)) {
                crate::dbg_t("netstat: stable period reached, raise_hold reset to 120s");
                self.raise_hold_raw = RAISE_HOLD_BASE;
            }
        }
    }

    /// 最近 30 秒有效下載均速(bytes/s)
    pub fn avg_speed_bps(&self) -> Option<f64> {
        if self.speed_samples.is_empty() {
            return None;
        }
        let sum: f64 = self.speed_samples.iter().map(|(_, s)| *s).sum();
        Some(sum / self.speed_samples.len() as f64)
    }

    /// 控制列「網路較慢」判斷:緩衝中且即時或近期速度 < 目前碼率
    pub fn is_slow_for_bitrate(&self) -> bool {
        let Some(br) = self.cur_bitrate_bps.filter(|&b| b > 0.0) else {
            return false;
        };
        let Some(sp) = self.last_speed_bps.or_else(|| self.avg_speed_bps()) else {
            return false;
        };
        sp < br
    }

    /// N4:若緩衝已卡死(持續 ≥ 15 秒且期間均速 < 1 KiB/s),重置計時並回傳 `(持續秒數, 期間均速 bytes/s)`
    pub fn take_stuck(&mut self, now: Instant) -> Option<(f64, f64)> {
        let since = self.stuck_since?;
        let secs = now.saturating_duration_since(since).as_secs_f64();
        if secs < STUCK_SECS as f64 {
            return None;
        }
        let sample_avg = if self.stuck_speed_cnt > 0 {
            self.stuck_speed_sum / self.stuck_speed_cnt as f64
        } else {
            0.0
        };
        // 有 fw-bytes 時優先以緩衝區實際增加的位元組計算期間均速(防止 mpv 阻塞時回報凍結舊速度)
        let avg = match (self.stuck_start_fw, self.stuck_last_fw) {
            (Some(f0), Some(f1)) => ((f1 - f0).max(0.0) / secs).min(sample_avg),
            _ => sample_avg,
        };
        if avg >= STUCK_MAX_SPEED_BPS {
            return None;
        }
        self.stuck_since = None;
        self.stuck_start_fw = None;
        self.stuck_last_fw = None;
        self.stuck_speed_sum = 0.0;
        self.stuck_speed_cnt = 0;
        Some((secs, avg))
    }

    /// N6:記錄一次自動降級並套用防抖動規則(若在回升後 5 分鐘內又降級,下次等待加倍)
    pub fn record_lower(&mut self, new_q: &str, now: Instant) {
        if let Some(r_at) = self.last_raise_at {
            if now.saturating_duration_since(r_at) < self.scaled(FLAP_WINDOW) {
                self.raise_hold_raw = (self.raise_hold_raw * 2).min(RAISE_HOLD_MAX);
                crate::dbg_t(&format!(
                    "netstat: flap detected within window -> base raise_hold={}s (effective {:.1}s)",
                    self.raise_hold_raw.as_secs(),
                    self.effective_raise_hold().as_secs_f64()
                ));
            }
        }
        self.quality_override = Some(new_q.to_string());
        self.last_lower_at = Some(now);
        self.last_change_at = Some(now);
        self.pending_raise_chapter = None;
    }

    /// N6:記錄一次自動回升;到達 `user_cap` 時清除覆寫並回傳 `true`(表示已恢復原設定)
    pub fn record_raise(&mut self, next_q: &str, user_cap: &str, now: Instant) -> bool {
        self.last_raise_at = Some(now);
        self.last_change_at = Some(now);
        self.pending_raise_chapter = None;
        if effective_quality(user_cap, Some(next_q)) == user_cap {
            self.quality_override = None;
            true
        } else {
            self.quality_override = Some(next_q.to_string());
            false
        }
    }
}

// ---------------------------------------------------------------------------
// App 整合方法(N2–N7)
// ---------------------------------------------------------------------------

impl crate::App {
    /// 目前播放的是否為 yt-dlp 處理的可跳轉串流(排除本機檔案、網路磁碟、直播與一般直連網址)
    pub(crate) fn is_ytdl_stream(&self) -> bool {
        let Some(path) = self.cur_path.as_deref() else { return false };
        if !crate::features::is_url_path(path) || self.st.dur <= 0.0 {
            return false;
        }
        if self.net.fakeyt {
            return true;
        }
        let ps = path.to_string_lossy();
        if crate::sites::is_live_url(&ps) {
            return false;
        }
        crate::sites::site_of(&ps).is_some()
            || self.yt_prefetch_used.as_deref() == Some(path)
            || self.stream_open_url.as_deref().is_some_and(|u| u != ps)
    }

    /// `paused-for-cache` 變化時呼叫:只在網路串流上統計停頓並即時調整緩衝門檻
    pub(crate) fn on_stream_buffering(&mut self, buffering: bool) {
        if !self.cur_path.as_deref().is_some_and(crate::features::is_url_path) {
            return;
        }
        let now = Instant::now();
        if self.net.stalls.on_buffering(buffering, now, self.st.pos) {
            self.net.note_stall(now);
            let s60 = self.net.stalls.stalls_in(now, STALL_WINDOW);
            crate::dbg_t(&format!(
                "netstat: stall #{} at {:.1}s (stalls_60s={s60})",
                self.net.stalls.total_stalls(),
                self.st.pos
            ));
            self.sync_pause_wait(now);
        }
    }

    /// N3:依停頓次數動態調整目前串流檔案的 `cache-pause-wait`
    pub(crate) fn sync_pause_wait(&mut self, now: Instant) {
        if !self.cur_path.as_deref().is_some_and(crate::features::is_url_path) {
            return;
        }
        let stalls_60s = self.net.stalls.stalls_in(now, self.net.scaled(STALL_WINDOW));
        let anchor = match self.net.stalls.last_stall_at(now) {
            Some(st) => self.net.wait_anchor.max(st),
            None => self.net.wait_anchor,
        };
        let sc = if self.net.time_scale.is_finite() && self.net.time_scale > 0.0 {
            self.net.time_scale
        } else {
            1.0
        };
        let stable_for = Duration::from_secs_f64(now.saturating_duration_since(anchor).as_secs_f64() * sc);
        let next = pause_wait_for(stalls_60s, self.net.pause_wait, stable_for);
        if (next - self.net.pause_wait).abs() > 0.05 {
            crate::dbg_t(&format!(
                "netstat: cache-pause-wait {:.0}s -> {:.0}s (stalls_60s={stalls_60s}, stable={:.0}s)",
                self.net.pause_wait,
                next,
                stable_for.as_secs_f64()
            ));
            self.net.pause_wait = next;
            self.net.wait_anchor = now;
            self.mpv.set_f64("file-local-options/cache-pause-wait", next);
        }
    }

    fn build_quality_stats(&self, now: Instant) -> QualityStats<'_> {
        let eff = self.effective_stream_quality();
        let next_q = raise_one(eff, &self.settings.stream_quality);
        let tiers = self.cur_path.as_ref().and_then(|p| self.yt_bitrates.get(p));
        let next_bitrate_bps = next_q.and_then(|nq| estimate_next_bitrate(eff, nq, self.net.cur_bitrate_bps, tiers));
        QualityStats {
            auto_enabled: self.settings.stream_auto_lower,
            is_ytdl_stream: self.is_ytdl_stream(),
            user_cap: &self.settings.stream_quality,
            quality_override: self.net.quality_override.as_deref(),
            stalls_60s: self.net.stalls.stalls_since(self.net.last_lower_at, now, STALL_WINDOW),
            max_stall_60s: self.net.stalls.max_stall_since(self.net.last_lower_at, now, STALL_WINDOW),
            avg_speed_bps: self.net.avg_speed_bps(),
            cur_bitrate_bps: self.net.cur_bitrate_bps,
            next_bitrate_bps,
            cache_duration: self.net.cache_duration,
            last_lower_at: self.net.last_lower_at,
            last_change_at: self.net.last_change_at,
            last_stall_at: self.net.last_any_stall_at,
            lower_cooldown: self.net.effective_lower_cooldown(),
            raise_hold: self.net.effective_raise_hold(),
        }
    }

    /// 供資訊面板與 `netinfo` 共用的回升狀態評估
    pub(crate) fn net_raise_status(&self, now: Instant) -> RaiseStatus {
        let stats = self.build_quality_stats(now);
        evaluate_raise(&stats, now)
    }

    /// 執行 N6 自動降級或回升判斷(每秒 tick 與除錯注入停頓時呼叫)
    pub(crate) fn net_quality_step(&mut self, now: Instant) {
        let (do_lower, do_raise, stalls_60s, avg_sp, cur_br, next_br, buf_dur) = {
            let stats = self.build_quality_stats(now);
            (
                should_lower(&stats, now),
                should_raise(&stats, now),
                stats.stalls_60s,
                stats.avg_speed_bps,
                stats.cur_bitrate_bps,
                stats.next_bitrate_bps,
                stats.cache_duration,
            )
        };

        if do_lower {
            let eff = self.effective_stream_quality().to_string();
            if let Some(lq) = lower_one(&eff) {
                crate::dbg_t(&format!(
                    "netstat: auto-lower {eff} -> {lq} (stalls_60s={stalls_60s}, avg_speed={avg_sp:?}, cur_br={cur_br:?})"
                ));
                self.net.record_lower(lq, now);
                let pos = self.wt_expected_pos().unwrap_or_else(|| (self.st.pos - 2.0).max(0.0));
                self.reload_stream_at(pos);
                self.osd(tf!(
                    "網路不穩,暫時改用 {}",
                    "Unstable network, temporarily switching to {}",
                    quality_label(lq)
                ));
            }
            return;
        }

        if do_raise {
            // 若正在播放且接下來 10 秒內有章節切換點,等跨過目標章節(或暫停 / 滿 10 秒)再重開,減少打斷感
            let hold_for_chapter = if self.st.paused {
                false
            } else if let Some((ch_time, waited_since)) = self.net.pending_raise_chapter {
                self.st.pos + 0.25 < ch_time && now.saturating_duration_since(waited_since) < Duration::from_secs(10)
            } else if let Some(ch) = self
                .chapters
                .iter()
                .find(|c| c.time > self.st.pos + 0.25 && c.time <= self.st.pos + RAISE_CHAPTER_LOOKAHEAD)
            {
                self.net.pending_raise_chapter = Some((ch.time, now));
                true
            } else {
                false
            };
            if hold_for_chapter {
                return;
            }
            let eff = self.effective_stream_quality().to_string();
            let cap = self.settings.stream_quality.clone();
            if let Some(rq) = raise_one(&eff, &cap) {
                crate::dbg_t(&format!(
                    "netstat: auto-raise {eff} -> {rq} (cap={cap}, avg_speed={avg_sp:?}, next_br={next_br:?}, buf={buf_dur:.1}s)"
                ));
                let restored = self.net.record_raise(rq, &cap, now);
                let pos = self.wt_expected_pos().unwrap_or(self.st.pos);
                self.reload_stream_at(pos);
                if restored {
                    self.osd(t!("已恢復原本畫質", "Restored original quality"));
                } else {
                    self.osd(tf!(
                        "網路已恢復,畫質提升為 {}",
                        "Network recovered, quality raised to {}",
                        quality_label(rq)
                    ));
                }
            }
        } else {
            self.net.pending_raise_chapter = None;
        }
    }

    /// 每秒呼叫一次:只在網路串流且已載入時讀取快取狀態並執行 N3 / N4 / N6
    pub(crate) fn net_tick(&mut self) {
        if !self.st.loaded || !self.cur_path.as_deref().is_some_and(crate::features::is_url_path) {
            return;
        }
        if self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
            return;
        }
        let now = Instant::now();
        let speed_bps = self.mpv.get_f64("cache-speed").filter(|x| x.is_finite() && *x >= 0.0);
        let cache_dur = self.mpv.get_f64("demuxer-cache-duration").filter(|x| x.is_finite() && *x >= 0.0);
        let cache_idle = self.mpv.get_string("demuxer-cache-idle").as_deref() == Some("yes");
        let fw_bytes = self.mpv.get_f64("demuxer-cache-state/fw-bytes").filter(|x| x.is_finite() && *x >= 0.0);
        if self.st.buffering && self.net.buffering_pct.is_none() {
            if let Some(p) = self.mpv.get_i64("cache-buffering-state").filter(|v| (0..=100).contains(v)) {
                self.net.buffering_pct = Some(p as u8);
            }
        }
        let vbr = self.mpv.get_f64("video-bitrate").filter(|x| x.is_finite() && *x > 0.0).unwrap_or(0.0);
        let abr = self.mpv.get_f64("audio-bitrate").filter(|x| x.is_finite() && *x > 0.0).unwrap_or(0.0);
        if vbr + abr > 0.0 {
            self.net.cur_bitrate_bps = Some((vbr + abr) / 8.0);
        }

        self.net.record_sample(now, speed_bps, cache_dur, cache_idle, fw_bytes, self.st.buffering, self.st.paused);
        self.sync_pause_wait(now);

        // N4: 卡住看門狗(緩衝持續 ≥ 15 秒且期間均速 < 1 KiB/s)
        if let Some((secs, avg)) = self.net.take_stuck(now) {
            crate::dbg_t(&format!("stream stuck: buffering {secs:.0}s, speed {avg:.0}B/s -> reconnect"));
            if !self.retry_stream() {
                self.on_stream_retries_exhausted();
            }
            return;
        }

        self.net_quality_step(now);
    }

    /// 除錯鉤子 `SP_DEBUG_NAV=stall:<秒>`
    pub(crate) fn debug_inject_stall(&mut self, secs: f64) {
        let now = Instant::now();
        let dur = Duration::from_secs_f64(secs.max(0.1));
        self.net.inject_stall(dur, now, self.st.pos);
        crate::dbg_t(&format!(
            "debug stall injected: {secs:.1}s at pos {:.1}s (stalls_60s={}, total={})",
            self.st.pos,
            self.net.stalls.stalls_in(now, STALL_WINDOW),
            self.net.stalls.total_stalls()
        ));
        self.sync_pause_wait(now);
        if self.st.loaded && self.cur_path.as_deref().is_some_and(crate::features::is_url_path) {
            self.net_quality_step(now);
        }
    }

    /// 除錯鉤子 `SP_DEBUG_NAV=netinfo`
    pub(crate) fn net_debug_info(&mut self) -> String {
        if self.info.visible {
            self.info_refresh();
        }
        let now = Instant::now();
        let status = self.net_raise_status(now);
        let mpv_wait = self.mpv.get_f64("cache-pause-wait");
        let mpv_init = self.mpv.get_string("cache-pause-initial");
        let info_stream: Vec<String> = self
            .info
            .rows
            .iter()
            .filter(|(sec, _)| *sec == "串流" || *sec == "Stream")
            .flat_map(|(_, kv)| kv.iter().map(|(k, v)| format!("{k}={v}")))
            .collect();
        format!(
            "url={} ytdl={} started={} stalls_total={} stalls_60s={} max_stall_60s={:.1}s stalled_for={:?} last_stall_pos={:?} pause_wait={:.1} mpv_wait={mpv_wait:?} mpv_init={mpv_init:?} eff_q={} user_q={} ovr={:?} auto_lower={} avg_speed={:?} last_speed={:?} cur_br={:?} buf_dur={:.1} buf_pct={:?} idle={} raise_hold={:.1}s(raw={}s) raise_status={status:?} info_stream={info_stream:?}",
            self.cur_path.as_deref().is_some_and(crate::features::is_url_path),
            self.is_ytdl_stream(),
            self.net.stalls.started(),
            self.net.stalls.total_stalls(),
            self.net.stalls.stalls_in(now, STALL_WINDOW),
            self.net.stalls.max_stall_in(now, STALL_WINDOW).as_secs_f64(),
            self.net.stalls.stalled_for(now),
            self.net.stalls.last_stall_pos(),
            self.net.pause_wait,
            self.effective_stream_quality(),
            self.settings.stream_quality,
            self.net.quality_override,
            self.settings.stream_auto_lower,
            self.net.avg_speed_bps(),
            self.net.last_speed_bps,
            self.net.cur_bitrate_bps,
            self.net.cache_duration,
            self.net.buffering_pct,
            self.net.cache_idle,
            self.net.effective_raise_hold().as_secs_f64(),
            self.net.raise_hold_raw.as_secs(),
        )
    }
}

// ---------------------------------------------------------------------------
// 單元測試
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 影像 / 聲音單軌停擺偵測
// ---------------------------------------------------------------------------

/// 播放位置往前走了這麼多秒,影像解碼器卻一直不存在(`estimated-vf-fps` 沒有值)→ 影像串流壞了。
/// 不能看 `estimated-frame-number`:影像軌結束後 mpv 仍會依播放時間推算而繼續增加(實測)
pub const VIDEO_STALL_SECS: f64 = 5.0;
/// 同上,聲音時間(`audio-pts`)沒有前進 → 聲音串流壞了
pub const AUDIO_STALL_SECS: f64 = 3.0;

/// 單一軌道(影像或聲音)的停擺偵測:每秒餵入「播放位置」與「該軌的進度值」。
///
/// Bilibili / YouTube 的影像與聲音是兩條獨立的串流,其中一條被 CDN 拒絕(HTTP 403)或中途斷線時,
/// mpv 只把那一軌當成播完,另一軌照常播放,不算錯誤。這裡以「位置前進但該軌進度沒動」判斷。
#[derive(Debug, Clone, Default)]
pub struct TrackStall {
    /// (基準位置, 基準進度值);進度值一有變化就重設
    base: Option<(f64, Option<f64>)>,
}

impl TrackStall {
    pub fn reset(&mut self) {
        self.base = None;
    }

    /// `pos`:播放位置(秒);`value`:該軌進度(畫格數或 audio-pts,沒有值是 None);
    /// `limit`:位置前進多少秒仍沒有進度就算停擺。回傳 true 表示已停擺。
    pub fn feed(&mut self, pos: f64, value: Option<f64>, limit: f64) -> bool {
        let moved = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(x), Some(y)) => (x - y).abs() > 1e-6,
            (None, None) => false,
            _ => true,
        };
        match self.base {
            // 進度有變、或位置倒退(跳轉)→ 重設基準
            Some((p0, v0)) if !moved(v0, value) && pos >= p0 => pos - p0 >= limit,
            _ => {
                self.base = Some((pos, value));
                false
            }
        }
    }

    /// 「該軌存在與否」版本:`present` 為 false 持續、位置前進 `limit` 秒以上才算停擺;有出現就重設。
    pub fn feed_present(&mut self, pos: f64, present: bool, limit: f64) -> bool {
        if present {
            self.base = None;
            return false;
        }
        match self.base {
            Some((p0, _)) if pos >= p0 => pos - p0 >= limit,
            _ => {
                self.base = Some((pos, None));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_tracker_excludes_initial_and_seek_grace() {
        let t0 = Instant::now();
        let mut tr = StallTracker::new();

        // 第一次 playback-restart 之前的初始緩衝不計入
        assert!(!tr.on_buffering(true, t0, 0.0));
        assert_eq!(tr.stalls_in(t0 + Duration::from_secs(1), STALL_WINDOW), 0);
        tr.on_buffering(false, t0 + Duration::from_secs(2), 0.0);

        tr.on_playback_restart();
        let t1 = t0 + Duration::from_secs(5);
        // seek 後 3 秒內的緩衝不計入
        tr.on_seek(t1);
        assert!(!tr.on_buffering(true, t1 + Duration::from_secs(2), 30.0));
        tr.on_buffering(false, t1 + Duration::from_secs(4), 30.0);
        assert_eq!(tr.total_stalls(), 0);

        // seek 超過 3 秒後的緩衝正常計入
        let t2 = t1 + Duration::from_secs(4);
        assert!(tr.on_buffering(true, t2, 31.0));
        assert_eq!(tr.stalled_for(t2 + Duration::from_secs(3)), Some(Duration::from_secs(3)));
        assert_eq!(tr.stalls_in(t2 + Duration::from_secs(3), STALL_WINDOW), 1);
        tr.on_buffering(false, t2 + Duration::from_secs(4), 31.0);
        assert_eq!(tr.stalled_for(t2 + Duration::from_secs(5)), None);
        assert_eq!(tr.total_stalls(), 1);

        // 超過 60 秒滑動視窗後不再計入 stalls_in,但 total_stalls 保留
        assert_eq!(tr.stalls_in(t2 + Duration::from_secs(70), STALL_WINDOW), 0);
        assert_eq!(tr.total_stalls(), 1);

        tr.reset();
        assert_eq!(tr.total_stalls(), 0);
    }

    #[test]
    fn dynamic_pause_wait_raises_and_steps_down() {
        // 基礎 1 秒 → 2 次升 5 秒 → 4 次升 10 秒(上限)
        assert_eq!(pause_wait_for(0, 1.0, Duration::ZERO), 1.0);
        assert_eq!(pause_wait_for(1, 1.0, Duration::ZERO), 1.0);
        assert_eq!(pause_wait_for(2, 1.0, Duration::ZERO), 5.0);
        assert_eq!(pause_wait_for(4, 5.0, Duration::ZERO), 10.0);
        assert_eq!(pause_wait_for(9, 10.0, Duration::ZERO), 10.0);

        // 未滿 2 分鐘或仍有停頓時維持高門檻
        assert_eq!(pause_wait_for(0, 10.0, Duration::from_secs(119)), 10.0);
        assert_eq!(pause_wait_for(1, 10.0, Duration::from_secs(180)), 10.0);

        // 連續 2 分鐘無停頓:一步一步降回(10 → 5 → 1)
        let step1 = pause_wait_for(0, 10.0, Duration::from_secs(120));
        assert_eq!(step1, 5.0);
        let step2 = pause_wait_for(0, step1, Duration::from_secs(120));
        assert_eq!(step2, 1.0);
    }

    #[test]
    fn retry_backoff_schedule_and_window() {
        let t0 = Instant::now();
        let p = PathBuf::from("https://www.youtube.com/watch?v=abcdefghijk");

        // 第 1 次:等 2 秒,位置退 2 秒
        let (mut r, w1) = StreamRetry::schedule(None, p.clone(), 25.0, t0).unwrap();
        assert_eq!((r.count, w1, r.pos), (1, 2, 23.0));
        assert!(r.poll_due(t0 + Duration::from_secs(1)).is_none());
        let (_, c1, pos1) = r.poll_due(t0 + Duration::from_secs(2)).unwrap();
        assert_eq!((c1, pos1), (1, 23.0));

        // 第 2 次(在最後一次重試後 30 秒內):等 6 秒,沿用原位置 23.0
        let t1 = t0 + Duration::from_secs(32);
        let (mut r, w2) = StreamRetry::schedule(Some(&r), p.clone(), 23.0, t1).unwrap();
        assert_eq!((r.count, w2, r.pos), (2, 6, 23.0));
        let _ = r.poll_due(t1 + Duration::from_secs(6)).unwrap();

        // 第 3 次:等 15 秒
        let t2 = t1 + Duration::from_secs(20);
        let (mut r, w3) = StreamRetry::schedule(Some(&r), p.clone(), 23.0, t2).unwrap();
        assert_eq!((r.count, w3), (3, 15));
        let _ = r.poll_due(t2 + Duration::from_secs(15)).unwrap();

        // 第 4 次(60 秒視窗內):重試次數用完 → None
        let t3 = t2 + Duration::from_secs(25);
        assert!(StreamRetry::schedule(Some(&r), p.clone(), 23.0, t3).is_none());

        // 距離最後一次重試超過 60 秒:重新算第 1 次
        let t4 = t2 + Duration::from_secs(15 + 61);
        let (r_fresh, wf) = StreamRetry::schedule(Some(&r), p, 80.0, t4).unwrap();
        assert_eq!((r_fresh.count, wf, r_fresh.pos), (1, 2, 78.0));
    }

    #[test]
    fn quality_ladder_never_exceeds_user_cap() {
        assert_eq!(effective_quality("1080", None), "1080");
        assert_eq!(effective_quality("1080", Some("720")), "720");
        assert_eq!(effective_quality("1080", Some("2160")), "1080");
        assert_eq!(effective_quality("audio", Some("720")), "audio");

        assert_eq!(lower_one("best"), Some("2160"));
        assert_eq!(lower_one("2160"), Some("1440"));
        assert_eq!(lower_one("1440"), Some("1080"));
        assert_eq!(lower_one("1080"), Some("720"));
        assert_eq!(lower_one("720"), Some("480"));
        assert_eq!(lower_one("480"), None);
        assert_eq!(lower_one("audio"), None);

        assert_eq!(raise_one("480", "1080"), Some("720"));
        assert_eq!(raise_one("720", "1080"), Some("1080"));
        assert_eq!(raise_one("1080", "1080"), None);
        assert_eq!(raise_one("1440", "1080"), None);
        assert_eq!(raise_one("audio", "best"), None);
    }

    fn base_stats(now: Instant) -> QualityStats<'static> {
        QualityStats {
            auto_enabled: true,
            is_ytdl_stream: true,
            user_cap: "1080",
            quality_override: None,
            stalls_60s: 0,
            max_stall_60s: Duration::ZERO,
            avg_speed_bps: Some(500_000.0),
            cur_bitrate_bps: Some(500_000.0),
            next_bitrate_bps: Some(500_000.0),
            cache_duration: 25.0,
            last_lower_at: None,
            last_change_at: Some(now - Duration::from_secs(180)),
            last_stall_at: None,
            lower_cooldown: LOWER_COOLDOWN,
            raise_hold: RAISE_HOLD_BASE,
        }
    }

    #[test]
    fn should_lower_checks_all_boundaries() {
        let now = Instant::now();
        let mut s = base_stats(now);
        s.stalls_60s = 3;
        // 速度 500 KB/s < 500 KB/s * 1.2 (600 KB/s) → 降級
        assert!(should_lower(&s, now));

        // 速度足夠 (≥ 1.2x) → 不降級
        s.avg_speed_bps = Some(610_000.0);
        assert!(!should_lower(&s, now));

        // 碼率未知時只看停頓條件
        s.cur_bitrate_bps = None;
        assert!(should_lower(&s, now));

        // 單次長停頓 ≥ 10 秒也會觸發
        s.stalls_60s = 1;
        s.max_stall_60s = Duration::from_secs(10);
        s.cur_bitrate_bps = Some(500_000.0);
        s.avg_speed_bps = Some(200_000.0);
        assert!(should_lower(&s, now));

        // 480 與 audio 不再降
        s.user_cap = "480";
        assert!(!should_lower(&s, now));
        s.user_cap = "audio";
        assert!(!should_lower(&s, now));

        // 45 秒冷卻內不重複降級
        s.user_cap = "1080";
        s.last_lower_at = Some(now - Duration::from_secs(30));
        assert!(!should_lower(&s, now));
    }

    #[test]
    fn should_raise_requires_all_conditions() {
        let now = Instant::now();
        let mut s = base_stats(now);
        // 無覆寫時不升
        assert_eq!(evaluate_raise(&s, now), RaiseStatus::NoOverride);
        assert!(!should_raise(&s, now));

        s.quality_override = Some("720");
        s.cur_bitrate_bps = Some(250_000.0);
        s.next_bitrate_bps = Some(500_000.0); // 需要 ≥ 750_000 B/s
        s.avg_speed_bps = Some(800_000.0);
        s.cache_duration = 25.0;
        s.last_change_at = Some(now - Duration::from_secs(125));
        assert!(should_raise(&s, now));

        // 等待時間未到
        let mut s1 = s.clone();
        s1.last_change_at = Some(now - Duration::from_secs(90));
        assert!(matches!(evaluate_raise(&s1, now), RaiseStatus::WaitingHold(_)));

        // 期間有停頓
        let mut s2 = s.clone();
        s2.last_stall_at = Some(now - Duration::from_secs(50));
        assert!(matches!(evaluate_raise(&s2, now), RaiseStatus::RecentStall(_)));

        // 緩衝 < 20 秒
        let mut s3 = s.clone();
        s3.cache_duration = 19.5;
        assert!(matches!(evaluate_raise(&s3, now), RaiseStatus::LowBuffer { .. }));

        // 速度 < 上一級 × 1.5
        let mut s4 = s.clone();
        s4.avg_speed_bps = Some(740_000.0);
        assert!(matches!(evaluate_raise(&s4, now), RaiseStatus::SlowSpeed { .. }));
    }

    #[test]
    fn parses_yt_format_tbr_and_falls_back_to_ratio_table() {
        let json = serde_json::json!({
            "formats": [
                {"format_id": "251", "vcodec": "none", "acodec": "opus", "abr": 140.0},
                {"format_id": "135", "vcodec": "avc1.4d401e", "acodec": "none", "height": 480, "tbr": 600.0},
                {"format_id": "136", "vcodec": "avc1.4d401f", "acodec": "none", "height": 720, "tbr": 1360.0},
                {"format_id": "137", "vcodec": "avc1.640028", "acodec": "none", "height": 1080, "tbr": 2860.0},
                {"format_id": "401", "vcodec": "av01.0.12M.08", "acodec": "none", "height": 2160, "tbr": 9000.0}
            ]
        });
        let bytes = json.to_string().into_bytes();
        let tiers = parse_format_bitrates(&bytes, false);
        // 1080p: (2860 + 140) * 125 = 375_000 B/s
        assert_eq!(tiers.get("1080"), Some(375_000.0));
        assert_eq!(tiers.get("720"), Some(187_500.0));
        assert_eq!(tiers.get("2160"), Some(1_142_500.0));

        // 避開 AV1 時不計入 av01 的 2160p
        let no_av1 = parse_format_bitrates(&bytes, true);
        assert_eq!(no_av1.get("2160"), None);

        // 有 tbr 時優先用實際值,沒有時用比例表
        assert_eq!(estimate_next_bitrate("720", "1080", Some(150_000.0), Some(&tiers)), Some(375_000.0));
        assert_eq!(estimate_next_bitrate("720", "1080", Some(150_000.0), None), Some(300_000.0));
        assert!((estimate_next_bitrate("1080", "1440", Some(100_000.0), None).unwrap() - 180_000.0).abs() < 1e-6);
        assert!((estimate_next_bitrate("1440", "2160", Some(100_000.0), None).unwrap() - 220_000.0).abs() < 1e-6);
    }

    #[test]
    fn anti_flap_doubles_hold_up_to_15m_and_resets_after_stability() {
        let mut net = NetState::default();
        let mut t = Instant::now();
        assert_eq!(net.raise_hold_raw, Duration::from_secs(120));

        net.record_lower("720", t);
        t += Duration::from_secs(130);
        assert!(net.record_raise("1080", "1080", t));
        assert!(net.quality_override.is_none());

        // 回升後 5 分鐘內又降級:2 → 4 → 8 → 15(上限)
        for expected_mins in [4, 8, 15, 15] {
            t += Duration::from_secs(60);
            net.note_stall(t);
            net.record_lower("720", t);
            assert_eq!(net.raise_hold_raw, Duration::from_secs(expected_mins * 60));
            t += Duration::from_secs(expected_mins * 60 + 5);
            net.record_raise("1080", "1080", t);
        }

        // 連續穩定 15 分鐘無停頓/降級後重設回 2 分鐘
        t += Duration::from_secs(901);
        net.record_sample(t, Some(1_000_000.0), Some(30.0), false, None, false, false);
        assert_eq!(net.raise_hold_raw, Duration::from_secs(120));
    }

    #[test]
    fn fluctuating_network_simulation_converges_and_recovers() {
        // 模擬網速時好時壞:先卡在只撐得住 720p 的網速(約 350 KB/s:撐得住 720p=200 KB/s,撐不住 1080p=400 KB/s),
        // 之後完全恢復高速(2 MB/s),驗證切換次數有限、穩定停在 720p、最後恢復使用者設定 1440p
        let mut net = NetState::default();
        let user_cap = "1440";
        let tiers = TierBitrates {
            bps: [1_200_000.0, 1_200_000.0, 720_000.0, 400_000.0, 200_000.0, 100_000.0],
        };
        let mut now = Instant::now();
        net.stalls.on_playback_restart();
        let mut switches = 0usize;

        // 階段 1(0..25 分鐘):可用頻寬 350 KB/s(高於 720p 碼率,低於 1080p 碼率)
        for sec in 0..1500u64 {
            now += Duration::from_secs(1);
            let eff = effective_quality(user_cap, net.quality_override.as_deref()).to_string();
            let br = tiers.get(&eff).unwrap();
            let bw = 350_000.0;
            // 當頻寬 < 碼率時每 12 秒發生一次停頓
            let stalling = bw < br && sec % 12 == 5;
            if stalling {
                net.stalls.inject_stall(Duration::from_secs(3), now, sec as f64);
                net.note_stall(now);
            }
            net.cur_bitrate_bps = Some(br);
            let buf = if bw >= br { 25.0 } else { 2.0 };
            net.record_sample(now, Some(bw), Some(buf), false, None, stalling, false);

            let next_q = raise_one(&eff, user_cap);
            let stats = QualityStats {
                auto_enabled: true,
                is_ytdl_stream: true,
                user_cap,
                quality_override: net.quality_override.as_deref(),
                stalls_60s: net.stalls.stalls_in(now, STALL_WINDOW),
                max_stall_60s: net.stalls.max_stall_in(now, STALL_WINDOW),
                avg_speed_bps: net.avg_speed_bps(),
                cur_bitrate_bps: Some(br),
                next_bitrate_bps: next_q.and_then(|nq| estimate_next_bitrate(&eff, nq, Some(br), Some(&tiers))),
                cache_duration: net.cache_duration,
                last_lower_at: net.last_lower_at,
                last_change_at: net.last_change_at,
                last_stall_at: net.last_any_stall_at,
                lower_cooldown: net.effective_lower_cooldown(),
                raise_hold: net.effective_raise_hold(),
            };
            if should_lower(&stats, now) {
                if let Some(lq) = lower_one(&eff) {
                    net.record_lower(lq, now);
                    switches += 1;
                }
            } else if should_raise(&stats, now) {
                if let Some(rq) = next_q {
                    net.record_raise(rq, user_cap, now);
                    switches += 1;
                }
            }
        }
        // 350 KB/s 撐得住 720p(200 KB/s),且 < 1080p(400 KB/s)×1.5=600 KB/s,應穩定停在 720p 且不來回震盪
        assert_eq!(effective_quality(user_cap, net.quality_override.as_deref()), "720");
        assert!(switches <= 4, "switches={switches}");

        // 階段 2(接下來 10 分鐘):網速恢復到 2 MB/s → 逐級升回 1080 → 1440 並清除覆寫
        for _ in 0..600u64 {
            now += Duration::from_secs(1);
            let eff = effective_quality(user_cap, net.quality_override.as_deref()).to_string();
            let br = tiers.get(&eff).unwrap();
            net.cur_bitrate_bps = Some(br);
            net.record_sample(now, Some(2_000_000.0), Some(30.0), false, None, false, false);
            let next_q = raise_one(&eff, user_cap);
            let stats = QualityStats {
                auto_enabled: true,
                is_ytdl_stream: true,
                user_cap,
                quality_override: net.quality_override.as_deref(),
                stalls_60s: net.stalls.stalls_in(now, STALL_WINDOW),
                max_stall_60s: net.stalls.max_stall_in(now, STALL_WINDOW),
                avg_speed_bps: net.avg_speed_bps(),
                cur_bitrate_bps: Some(br),
                next_bitrate_bps: next_q.and_then(|nq| estimate_next_bitrate(&eff, nq, Some(br), Some(&tiers))),
                cache_duration: net.cache_duration,
                last_lower_at: net.last_lower_at,
                last_change_at: net.last_change_at,
                last_stall_at: net.last_any_stall_at,
                lower_cooldown: net.effective_lower_cooldown(),
                raise_hold: net.effective_raise_hold(),
            };
            if should_raise(&stats, now) {
                if let Some(rq) = next_q {
                    net.record_raise(rq, user_cap, now);
                    switches += 1;
                }
            }
        }
        assert_eq!(net.quality_override, None);
        assert_eq!(effective_quality(user_cap, net.quality_override.as_deref()), "1440");
        assert!(switches <= 8, "switches={switches}");
    }

    #[test]
    fn ui_labels_both_languages() {
        crate::i18n::apply("zh");
        assert_eq!(format_buffering_label(None, false), "緩衝中…");
        assert_eq!(format_buffering_label(Some(45), false), "緩衝中… 45%");
        assert_eq!(format_buffering_label(Some(45), true), "緩衝中… 45%(網路較慢)");
        assert_eq!(
            format_raise_status(&RaiseStatus::WaitingHold(Duration::from_secs(80)), false).as_deref(),
            Some("約 1 分 20 秒後嘗試提升")
        );
        assert_eq!(
            format_raise_status(&RaiseStatus::SlowSpeed { avg_bps: 10.0, need_bps: 20.0 }, false).as_deref(),
            Some("暫不提升:速度不足")
        );

        crate::i18n::apply("en");
        assert_eq!(format_buffering_label(Some(45), true), "Buffering… 45% (slow network)");
        assert_eq!(
            format_raise_status(&RaiseStatus::WaitingHold(Duration::from_secs(80)), false).as_deref(),
            Some("Try raising in ~1m 20s")
        );
        assert_eq!(
            format_raise_status(&RaiseStatus::LowBuffer { buffered: 12.0, need: 20.0 }, false).as_deref(),
            Some("Not raising: buffer too low (12/20 s)")
        );
        crate::i18n::apply("zh");
    }

    #[test]
    fn stuck_watchdog_detects_frozen_mpv_cache_speed_via_fw_bytes() {
        let mut net = NetState::default();
        let mut t = Instant::now();
        // 開頭高速下載了 2 MB (mpv cache-speed = 8 MB/s)
        net.record_sample(t, Some(8_000_000.0), Some(4.0), false, Some(2_000_000.0), false, false);

        // 接著連線卡死在 recv():st.buffering=true,fw_bytes 停在 0 不再增加,但 mpv 仍回報舊的 8 MB/s
        for _ in 0..16 {
            t += Duration::from_secs(1);
            net.record_sample(t, Some(8_000_000.0), Some(0.0), false, Some(0.0), true, false);
        }
        let stuck = net.take_stuck(t);
        assert!(stuck.is_some(), "expected stuck watchdog to trigger");
        let (secs, avg) = stuck.unwrap();
        assert!(secs >= 15.0 && avg < STUCK_MAX_SPEED_BPS, "secs={secs} avg={avg}");

        // 若緩衝期間 fw_bytes 每秒穩定增加 5 KiB(高於 1 KiB/s),不應誤判為卡死
        for i in 1..=17 {
            t += Duration::from_secs(1);
            net.record_sample(t, Some(5120.0), Some(i as f64 * 0.2), false, Some(i as f64 * 5120.0), true, false);
        }
        assert!(net.take_stuck(t).is_none());
    }

    #[test]
    fn stalls_before_lower_do_not_cascade_after_cooldown() {
        let t0 = Instant::now();
        let mut tr = StallTracker::new();
        tr.on_playback_restart();
        tr.inject_stall(Duration::from_secs(12), t0 + Duration::from_secs(5), 5.0);
        let lowered_at = t0 + Duration::from_secs(6);
        // 46 秒後(仍在 60 秒視窗內,但已過 45 秒冷卻):新畫質下沒有新的長停頓或 3 次停頓,不應連降第 2 次
        let later = lowered_at + Duration::from_secs(46);
        assert_eq!(tr.stalls_in(later, STALL_WINDOW), 1);
        assert_eq!(tr.stalls_since(Some(lowered_at), later, STALL_WINDOW), 0);
        assert_eq!(tr.max_stall_since(Some(lowered_at), later, STALL_WINDOW), Duration::ZERO);
    }

    #[test]
    fn track_stall_detects_frozen_video() {
        let mut t = TrackStall::default();
        // 畫格數持續增加:不算停擺
        for i in 0..20 {
            assert!(!t.feed(i as f64, Some(i as f64 * 30.0), VIDEO_STALL_SECS));
        }
        // 畫格數卡在 600,位置繼續前進
        let mut hit = None;
        for i in 20..40 {
            if t.feed(i as f64, Some(600.0), VIDEO_STALL_SECS) {
                hit = Some(i);
                break;
            }
        }
        assert_eq!(hit, Some(25), "第一次看到 600 在 pos=20 當基準,前進 5 秒後判定");
    }

    #[test]
    fn track_stall_resets_on_progress_and_seek() {
        let mut t = TrackStall::default();
        assert!(!t.feed(10.0, Some(1.0), 3.0));
        assert!(!t.feed(12.0, Some(1.0), 3.0));
        // 有進度 → 重設
        assert!(!t.feed(14.0, Some(2.0), 3.0));
        assert!(!t.feed(16.0, Some(2.0), 3.0));
        // 往回跳轉 → 重設,不誤判
        assert!(!t.feed(1.0, Some(2.0), 3.0));
        assert!(!t.feed(3.0, Some(2.0), 3.0));
        assert!(t.feed(4.5, Some(2.0), 3.0));
        t.reset();
        assert!(!t.feed(100.0, Some(2.0), 3.0));
    }

    #[test]
    fn track_stall_none_value_counts_as_stalled_only_when_persistent() {
        let mut t = TrackStall::default();
        assert!(!t.feed(0.0, None, 3.0));
        assert!(!t.feed(2.0, None, 3.0));
        assert!(t.feed(3.0, None, 3.0));
        // 值從 None 變成有值 = 有進度
        assert!(!t.feed(4.0, Some(0.5), 3.0));
    }

    #[test]
    fn track_stall_feed_present() {
        let mut t = TrackStall::default();
        assert!(!t.feed_present(0.0, true, 5.0));
        assert!(!t.feed_present(1.0, false, 5.0));
        assert!(!t.feed_present(5.9, false, 5.0));
        assert!(t.feed_present(6.0, false, 5.0));
        // 出現就重設(例如跳轉後解碼器重新建立)
        assert!(!t.feed_present(7.0, true, 5.0));
        assert!(!t.feed_present(8.0, false, 5.0));
        // 位置倒退 → 重設基準
        assert!(!t.feed_present(2.0, false, 5.0));
        assert!(!t.feed_present(6.9, false, 5.0));
        assert!(t.feed_present(7.0, false, 5.0));
    }
}
