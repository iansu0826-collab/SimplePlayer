//! 載入檔案、上一個 / 下一個、章節、解碼與插幀設定、播完與串流中斷後的重試。

use super::*;

/// 播完一部之後要做的事
#[derive(Debug, PartialEq)]
enum EofStep {
    /// 停在結尾
    Stay,
    /// 播清單的第幾部
    Play(usize),
    /// 從頭再播同一部
    Restart,
}

fn next_index(idx: usize, len: usize, end_action: &str) -> Option<usize> {
    if idx + 1 < len {
        Some(idx + 1)
    } else {
        (end_action == "loop_all" && len > 1).then_some(0)
    }
}

/// 自動播放跳過已播歌曲:從 `idx + 1` 往後找第一首未播項目;`loop_all` 時繞回 `0..idx` 繼續找
pub(crate) fn next_unplayed_index(idx: usize, len: usize, end_action: &str, mut is_played: impl FnMut(usize) -> bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    for i in (idx + 1)..len {
        if !is_played(i) {
            return Some(i);
        }
    }
    if end_action == "loop_all" {
        for i in 0..idx.min(len) {
            if !is_played(i) {
                return Some(i);
            }
        }
    }
    None
}

/// `music.youtube.com/watch?v=<id>` 交給 mpv 的 ytdl_hook 時統一用 `www.youtube.com/watch?v=<id>`
/// (和背景預先解析一致;程式內的 cur_path / 清單仍維持 music.youtube.com 以保留音樂畫面)
pub(crate) fn yt_load_url(path: &Path) -> String {
    if let Some(id) = path
        .to_str()
        .and_then(|s| s.strip_prefix("https://music.youtube.com/watch?v="))
        .filter(|id| crate::ytlist::valid_video_id(id))
    {
        return crate::ytlist::watch_url(id);
    }
    path.to_string_lossy().into_owned()
}

/// 判斷 EV_END_FILE 是否為上一首(已取代)殘留在 mpv 事件佇列的過期事件
pub(crate) fn is_stale_end_file(cur_entry_id: Option<i64>, ev_entry_id: i64) -> bool {
    match cur_entry_id {
        None => true,
        Some(cur) => ev_entry_id != 0 && ev_entry_id != cur,
    }
}

/// 網址播放、知道影片長度且停在離結尾 3 秒以上,或是剛載入還沒拿到長度就在 1 秒前就觸發 EOF → 串流中斷 / 過早 EOF,不是真的播完
pub(crate) fn is_stream_interrupted(is_url: bool, loaded: bool, pos: f64, dur: f64) -> bool {
    is_url && loaded && ((dur <= 0.0 && pos < 1.0) || (dur > 10.0 && pos < dur - 3.0))
}

/// 偵測 EDL(`!delay_open` + `length=dur`)在開檔當下串流失敗造成的假 EOF:
/// mpv 不會報 END_REASON_ERROR,而是瞬間把 time-pos 跳到 duration 並送出 eof-reached=yes。
/// 若未曾手動跳轉、且依載入後經過時間與播放速度根本不可能播完整首歌 → 一定是假 EOF。
pub(crate) fn is_premature_edl_eof(is_url: bool, loaded: bool, dur: f64, start_pos: f64, elapsed_secs: f64, speed: f64, has_sought: bool) -> bool {
    if !is_url || !loaded || dur <= 10.0 || has_sought {
        return false;
    }
    let max_possible = elapsed_secs.max(0.0) * speed.max(1.0) + 5.0;
    start_pos + max_possible < dur
}

/// 單檔循環(`loop`)由 mpv 的 loop-file 處理,不會走到這裡
fn eof_step(idx: usize, len: usize, end_action: &str) -> EofStep {
    match (end_action, next_index(idx, len, end_action)) {
        ("next" | "loop_all", Some(i)) => EofStep::Play(i),
        ("loop_all", None) => EofStep::Restart,
        _ => EofStep::Stay,
    }
}

/// 重複播放按鈕按一下之後的模式:不重複 → 整份清單循環 → 單檔循環 → 不重複
pub(crate) fn next_repeat(mode: &str) -> &'static str {
    match mode {
        "loop_all" => "loop",
        "loop" => "next",
        _ => "loop_all",
    }
}

/// 播完後動作的名稱(按鈕提示、右鍵選單、OSD)
pub(crate) fn repeat_label(mode: &str) -> &'static str {
    match mode {
        "loop_all" => t!("清單循環", "Repeat all"),
        "loop" => t!("單檔循環", "Repeat one"),
        "stop" => t!("播完後停止", "Stop after this file"),
        _ => t!("不重複", "Off"),
    }
}

impl App {
    pub(crate) fn load_current(&mut self) {
        self.refresh_af_if_stale();
        self.save_resume();
        // 前一部影片的背景翻譯停下來(進度已存檔)
        self.video_gen.fetch_add(1, Ordering::Relaxed);
        self.play_pos.store(0f64.to_bits(), Ordering::Relaxed);
        let Some(path) = self.playlist.get(self.idx).cloned() else { return };
        // 換了一部:旋轉 / 裁切回到原狀(同一部串流重連時保留);字幕速度校正只適用於原本那部
        if self.cur_path.as_ref() != Some(&path) {
            self.yt_open_retries = 0;
            self.yt_open_retry_due = None;
            self.reset_transform();
            if self.sync.speed != 0.0 && self.sync.speed != 1.0 {
                self.mpv.set_f64("sub-speed", 1.0);
            }
            self.sync.points = [None, None];
            self.sync.speed = 1.0;
            self.net.reset_for_new_file(Instant::now());
            let f = self.ytdl_fmt();
            self.mpv.set_str("ytdl-format", &f);
        } else {
            self.net.on_same_file_reload(Instant::now());
        }
        self.reload_target_pos = None;
        let ps = path.to_string_lossy().into_owned();
        let mut resumed = None;
        // 開啟「記憶播放進度」的清單只記已播曲目,不記錄也不套用單首秒數(每次選歌都從 00:00 開始)
        if !self.play_tab_remembers_progress() {
            if let Some(sec) = self.resume.get(&ps) {
                if sec > 5.0 {
                    self.load_start = format!("{sec:.3}");
                    resumed = Some(sec);
                }
            }
            if resumed.is_none() {
                // 清單還原後的那一項:接著上次的位置
                if let Some(sec) = self.take_tab_pos(&path) {
                    self.load_start = format!("{sec:.3}");
                    resumed = Some(sec);
                }
            }
        }
        self.file_start_pos = resumed.unwrap_or(0.0);
        if resumed.is_none() {
            // 前一部的續播位置或串流重連的位置(開啟失敗時不會被清掉)不能帶到這一部
            self.load_start = "none".into();
        }
        // 換了一部:這部的外部字幕要重新檢查(轉換結果有快取,不會重做)
        self.sub_seen.clear();
        self.sub_user_off = false;
        self.sub_autoselected_for = None;
        self.sub_reloading = false;
        self.sub_needs_reload.clear();
        // 換了一部,或等待重連期間手動重開 / 換片:取消舊的串流重連排程
        if self.stream_retry.as_ref().is_some_and(|r| r.path != path || r.due.is_some()) {
            if self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
                dbg_t("stream retry cancelled");
            }
            self.stream_retry = None;
        }
        self.st.pos = 0.0;
        self.st.dur = 0.0;
        self.st.chapter = -1;
        self.st.loaded = false;
        self.st.dw = 0;
        self.st.dh = 0;
        self.chapters.clear();
        self.audio.reset();
        self.chap_osd = None;
        self.reset_zoom();
        self.thumb_cache.clear();
        self.preview_last = None;
        self.danmaku = None;
        self.thumb_order.clear();
        self.last_thumb = None;
        self.last_thumb_req = i64::MIN;
        self.tracks.clear();
        self.last_errors.clear();
        self.ab_clear(false);
        self.agc_reset();
        self.mpv.set_f64("sub-delay", 0.0);
        self.mpv.set_f64("secondary-sub-delay", 0.0);
        self.mpv.set_f64("audio-delay", 0.0);
        // 音軌 / 字幕回到自動選擇。執行中選過的音軌編號(例如 YouTube 多語音軌的第 5 條)mpv 會沿用到下一部,
        // 下一部沒有那條音軌就完全沒有聲音(實測)。mpv 自己無縫接續預載曲目時(auto_advanced)已在 per-file 選項帶入
        // aid=auto,sid=auto,不再於 EV_START_FILE 瞬間同步重設以免打斷音訊管線初始化
        let auto_advanced = self.advancing.take().as_ref() == Some(&path);
        self.loaded_at = None;
        self.file_loaded_at = None;
        self.start_kick_count = 0;
        self.start_kick_pos = 0.0;
        if !auto_advanced {
            self.cur_entry_id = None;
            self.mpv.set_str("aid", "auto");
            self.mpv.set_str("sid", "auto");
        }
        self.sid = "auto".into();
        self.mpv.set_flag("pause", false);
        self.st.paused = false;
        let net = !is_url_path(&path) && netfs::is_network(&path);
        self.apply_net_profile(net);
        self.subs_added_for = None;
        self.stream_open_url = None;
        if auto_advanced {
            // mpv 已經自己接到這部(排好的下一部):不必再開
        } else if self.mpv_next.as_ref() == Some(&path) {
            // 下一部已經排進 mpv 的清單(串流可能已經開好):直接切過去;
            // 先記下 yt_prefetch_used,若切換當下失敗才能正確回退成一般 ytdl_hook 重開
            self.yt_prefetch_used = Some(path.clone());
            self.mpv_next_requested = true;
            self.mpv.command_async(&["playlist-next", "force"]);
        } else if let Err(e) = self.loadfile(&path) {
            self.error = Some(format!("{}\n\n{}", path.display(), e));
        }
        self.cur_path = Some(path.clone());
        self.sponsor_load(&path);
        // 網路串流不做縮圖預覽(每次預覽都要重新連線解析,太慢)
        if is_url_path(&path) {
            self.thumbs.set_source(None);
            self.osd(t!("正在載入網址…", "Loading URL…"));
        } else {
            self.thumbs.set_source(Some(thumb::Source::file(&path)));
        }
        if let Some(sec) = resumed {
            self.osd(tf!("從 {} 繼續播放", "Resuming from {}", fmt_time(sec)));
        }
    }

    /// 網路串流的縮圖來源:主播放器實際開啟的串流網址(ytdl hook 或直接開啟組出的 edl://…)
    /// 加上同樣的 user-agent / Referer 等標頭。縮圖用的 mpv 不再執行 yt-dlp,直接向串流伺服器要畫面
    pub(crate) fn set_stream_thumb_source(&mut self) {
        let s = |k: &str| self.mpv.get_string(k).filter(|v| !v.is_empty() && v.len() < 64 * 1024);
        // 直接開啟的(預先解析)path 就是 edl://;經過 ytdl hook 的,用開檔期間觀察到的實際串流網址
        let Some(path) = s("path").filter(|p| p.starts_with("edl://")).or_else(|| self.stream_open_url.clone()).filter(|p| p.starts_with("edl://") || p.starts_with("https://") || p.starts_with("http://")) else {
            dbg_t("stream thumbnails: no resolved stream url");
            return;
        };
        let mut opts = vec!["access-references=yes".to_string()];
        for (prop, key) in [("user-agent", "user-agent"), ("referrer", "referrer"), ("http-header-fields", "http-header-fields")] {
            if let Some(v) = s(prop) {
                opts.push(format!("{key}={}", features::mpv_escape(&v)));
            }
        }
        dbg_t(&format!("stream thumbnails: {} ({} bytes)", if path.starts_with("edl://") { "edl" } else { "url" }, path.len()));
        if crate::dbg_on() {
            for k in ["user-agent", "referrer", "http-header-fields", "file-local-options/http-header-fields", "file-local-options/referrer", "cookies-file", "stream-lavf-o", "file-local-options/stream-lavf-o"] {
                eprintln!("thumb src prop {k} = {:?}", s(k).map(|v| v.chars().take(120).collect::<String>()));
            }
        }
        self.thumbs.set_source(Some(thumb::Source { path, opts: opts.join(",") }));
    }

    /// 交給 mpv 播放。
    ///
    /// 全域設定 `access-references=no`:本機檔案不跟隨檔案內的參照(偽裝成影片的播放清單等)。
    /// 但網址播放需要參照:YouTube 的 ytdl hook 會把分開的影像 / 聲音串流組成 `edl://`,
    /// HLS / DASH 串流也要開啟片段網址。所以只對「這一個網址」用 mpv 的 per-file 選項開啟;
    /// mpv 另外會限制來自網路的內容不能開啟本機檔案(stream origin)。
    ///
    /// YouTube 清單的下一部如果已經預先解析好,另外帶上 `ytdl-raw-options=...,load-info-json=<檔案>`,
    /// yt-dlp 就直接讀結果檔,不必再連網解析。
    pub(crate) fn loadfile(&mut self, path: &Path) -> Result<(), String> {
        let ps = path.to_string_lossy().into_owned();
        self.yt_prefetch_used = None;
        self.sf_gen += 1;
        self.sf_pending_start = None;
        // replace 會清掉 mpv 清單裡排好的下一部
        self.mpv_next = None;
        self.mpv_next_requested = false;
        // 開始位置用這個檔案自己的選項(per-file),不設全域的 start:
        // 上一個檔案若帶有 per-file 選項(排好的下一部),它結束時 mpv 會把那些選項還原,蓋掉剛設的全域值(實測)
        let start = format!("start={}", std::mem::replace(&mut self.load_start, "none".into()));
        if is_url_path(path) {
            if self.net.fakeyt {
                let eff = self.effective_stream_quality().to_string();
                let sep = if ps.contains('?') { '&' } else { '?' };
                let actual = format!("{ps}{sep}q={eff}");
                let opts = format!(
                    "access-references=yes,{},stream-lavf-o={},{start}",
                    features::stream_cache_opts(self.net.pause_wait),
                    features::mpv_escape(&features::lavf_opts(&[]))
                );
                dbg_t(&format!("loadfile url (fakeyt q={eff}): {actual}"));
                return self.mpv.command(&["loadfile", &actual, "replace", "-1", &opts]);
            }
            let open_url = yt_load_url(path);
            match self.prefetch_plan(path) {
                Some(features::LoadPlan::Direct { url, opts, subs }) => {
                    dbg_t("loadfile url (prefetched, direct)");
                    self.yt_pending_subs.insert(path.to_path_buf(), subs);
                    self.mpv.command(&["loadfile", &url, "replace", "-1", &format!("{opts},{start}")])
                }
                Some(features::LoadPlan::Hook(opts)) => {
                    dbg_t("loadfile url (prefetched, via yt-dlp)");
                    self.mpv.command(&["loadfile", &open_url, "replace", "-1", &format!("{opts},{start}")])
                }
                None => {
                    // 優先走純 Rust 直連解析(快取命中 0ms;未命中或並行進行中則非同步完成後直接 edl:// 開播,失敗無縫退回 ytdl_hook)
                    if self.yt_open_retries == 0 {
                        let q = self.effective_stream_quality().to_string();
                        let avoid = features::avoid_av1(&self.settings, &self.gl_renderer);
                        if let Some(r) = crate::streamfast::peek_ready(path, &q, avoid) {
                            dbg_t("loadfile url (streamfast cache hit, 0ms)");
                            return self.load_streamfast_direct(path, r, &start);
                        }
                        let bili_cookies = (!self.bili_cookie_failed).then(|| features::bili_cookies(&self.settings)).flatten();
                        if crate::streamfast::spawn_resolve(
                            self.sf_gen,
                            path.to_path_buf(),
                            q,
                            avoid,
                            bili_cookies,
                            self.sf_tx.clone(),
                            self.wake.clone(),
                        ) {
                            dbg_t("loadfile url (streamfast async resolving)");
                            self.sf_pending_start = Some(start);
                            return Ok(());
                        }
                    }
                    self.loadfile_ytdl_hook(path, &ps, &open_url, &start)
                }
            }
        } else {
            self.mpv.command(&["loadfile", &ps, "replace", "-1", &start])
        }
    }

    fn load_streamfast_direct(&mut self, path: &Path, r: crate::streamfast::Resolved, start: &str) -> Result<(), String> {
        if let Some(tiers) = r.bitrates {
            self.yt_bitrates.insert(path.to_path_buf(), tiers);
        }
        self.yt_prefetch_used = Some(path.to_path_buf());
        let opts = self.direct_opts(path, &r.direct);
        self.yt_pending_subs.insert(path.to_path_buf(), r.direct.subs);
        self.mpv.command(&["loadfile", &r.direct.url, "replace", "-1", &format!("{opts},{start}")])
    }

    fn loadfile_ytdl_hook(&mut self, path: &Path, ps: &str, open_url: &str, start: &str) -> Result<(), String> {
        let fallback_client = self.yt_open_retries >= 2 && features::is_youtube(path);
        dbg_t(&format!("loadfile url (prefetched: false, retry={}, fallback_client={fallback_client})", self.yt_open_retries));
        // Bilibili:有設定登入狀態時帶給 yt-dlp(1080p 以上、CC 字幕);只用在 Bilibili 網址
        let mut opts = format!(
            "access-references=yes,{},stream-lavf-o={},{start}",
            features::stream_cache_opts(self.net.pause_wait),
            features::mpv_escape(&features::lavf_opts(&[]))
        );
        self.bili_cookie_used = false;
        self.yt_cookie_used = false;
        let raw_base = if fallback_client { features::ytdl_raw_base_with_args(None) } else { features::ytdl_raw_base() };
        if crate::danmaku::is_bilibili(ps) && !self.bili_cookie_failed {
            if let Some(c) = features::bili_cookie_opt(&self.settings) {
                let raw = format!("{raw_base},{c}");
                opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw)));
                dbg_t("loadfile: bilibili with login cookies");
                self.bili_cookie_used = true;
            }
        }
        // YouTube:有設定登入狀態時帶給 yt-dlp(YouTube 要求「確認你不是機器人」時);只用在 YouTube 網址
        if features::is_youtube(path) {
            if !self.yt_cookie_failed {
                if let Some(c) = features::yt_cookies(&self.settings) {
                    let raw = format!("{raw_base},{}", c.raw_opt());
                    opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw)));
                    dbg_t("loadfile: youtube with login cookies");
                    self.yt_cookie_used = true;
                } else if fallback_client {
                    opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw_base)));
                }
            } else if fallback_client {
                opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw_base)));
            }
        }
        self.mpv.command(&["loadfile", open_url, "replace", "-1", &opts])
    }

    pub(crate) fn poll_streamfast(&mut self) {
        while let Ok(r) = self.sf_rx.try_recv() {
            if r.gen != self.sf_gen || self.cur_path.as_ref() != Some(&r.path) {
                continue; // 已經換別部了
            }
            let start = self.sf_pending_start.take().unwrap_or_else(|| "start=none".into());
            match r.resolved {
                Some(res) => {
                    dbg_t(&format!("streamfast resolved in {:.0} ms -> direct loadfile", r.ms));
                    if let Err(e) = self.load_streamfast_direct(&r.path, res, &start) {
                        self.error = Some(format!("{}\n\n{}", r.path.display(), e));
                    }
                }
                None => {
                    dbg_t(&format!("streamfast fallback to ytdl_hook after {:.0} ms", r.ms));
                    let ps = r.path.to_string_lossy().into_owned();
                    let open_url = yt_load_url(&r.path);
                    if let Err(e) = self.loadfile_ytdl_hook(&r.path, &ps, &open_url, &start) {
                        self.error = Some(format!("{}\n\n{}", r.path.display(), e));
                    }
                }
            }
        }
    }

    pub(crate) fn play_index(&mut self, i: usize) {
        if i < self.playlist.len() {
            self.idx = i;
            self.load_current();
        }
    }

    /// 清單的下一部(整份清單循環時,最後一部的下一部是第一部)
    pub(crate) fn next_index(&self) -> Option<usize> {
        next_index(self.idx, self.playlist.len(), &self.settings.end_action)
    }

    /// 自動播放(播完接下一首、預先解析、預排 mpv_next)用的下一部:開啟「自動播放跳過已播歌曲」時略過已播項目
    pub(crate) fn next_auto_index(&self) -> Option<usize> {
        if self.play_tab_skips_played() {
            let played = self.tabs.get(self.play_tab).map(|t| &t.played);
            next_unplayed_index(self.idx, self.playlist.len(), &self.settings.end_action, |i| {
                played.is_some_and(|set| set.contains(&self.playlist[i]))
            })
        } else {
            self.next_index()
        }
    }

    pub(crate) fn next_file(&mut self) {
        if let Some(i) = self.next_index() {
            self.play_index(i);
        } else {
            self.osd(t!("已經是最後一個", "This is the last one"));
        }
    }

    pub(crate) fn prev_file(&mut self) {
        // 播放超過 3 秒時,「上一個」先回到開頭(與一般播放器行為一致)
        if self.st.pos > 3.0 || self.idx == 0 {
            self.seek_abs(0.0, true);
        } else {
            self.play_index(self.idx - 1);
        }
    }

    pub(crate) fn open_dialog(&mut self) {
        #[cfg(windows)]
        {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter(t!("影片、音樂與播放清單", "Videos, music and playlists"), &[VIDEO_EXTS, AUDIO_EXTS, &["m3u", "m3u8"]].concat())
                .add_filter(t!("音樂", "Music"), AUDIO_EXTS)
                .add_filter(t!("播放清單", "Playlist"), &["m3u", "m3u8"])
                .add_filter(t!("所有檔案", "All files"), &["*"])
                .pick_files()
            {
                self.open_paths(files, false);
            }
        }
        #[cfg(not(windows))]
        self.osd(t!("此平台沒有檔案對話框,請把檔案拖進視窗", "No file dialog on this platform; drag files onto the window"));
    }

    // -----------------------------------------------------------------------
    // 章節
    // -----------------------------------------------------------------------

    /// 從 `chapter-list` 屬性(mpv_node 陣列,隨屬性變更事件送來)建立章節清單。
    pub(crate) fn apply_chapters(&mut self, list: &mpv::Value) {
        self.chapters.clear();
        let items = list.as_array();
        let n = items.len().min(MAX_CHAPTERS);
        for (i, c) in items.iter().take(MAX_CHAPTERS).enumerate() {
            let t = c.get("time").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| tf!("章節 {}", "Chapter {}", i + 1));
            if crate::dbg_on() {
                eprintln!("chapter-list[{i}/{n}] time={t} title={title:?}");
            }
            // 某些 MKV 的第一章時間會是極小的負數(檔案起始時間戳偏移),夾到 0 即可
            if t.is_finite() {
                self.chapters.push(Chapter { time: t.max(0.0), title: features::clip_text(&title, 200) });
            }
        }
        self.chapters.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
        // 少於 2 章沒有意義
        if self.chapters.len() < 2 {
            self.chapters.clear();
        }
    }

    pub(crate) fn chapter_jump(&mut self, i: usize) {
        if let Some(c) = self.chapters.get(i) {
            let (t, title) = (c.time, c.title.clone());
            self.seek_abs(t, true);
            self.chap_osd = Some((title, Instant::now()));
        }
    }

    pub(crate) fn chapter_step(&mut self, dir: i32) {
        if self.chapters.is_empty() {
            return;
        }
        let pos = self.st.pos;
        let cur = self.chapters.iter().rposition(|c| c.time <= pos + 0.05);
        let target = if dir > 0 {
            self.chapters.iter().position(|c| c.time > pos + 0.3)
        } else {
            match cur {
                // 離章節開頭超過 2 秒:先回到本章開頭
                Some(i) if pos - self.chapters[i].time > 2.0 => Some(i),
                Some(i) if i > 0 => Some(i - 1),
                _ => Some(0),
            }
        };
        if let Some(i) = target {
            self.chapter_jump(i);
        }
    }

    // -----------------------------------------------------------------------
    // 設定
    // -----------------------------------------------------------------------

    pub(crate) fn apply_hwdec(&mut self) {
        let v = hwdec_value(&self.settings.hwdec);
        self.mpv.set_str("hwdec", v);
        self.osd(tf!("解碼方式: {}", "Decoding: {}", match self.settings.hwdec.as_str() {
            "nvdec" => "NVIDIA NVDEC",
            "intel" => "Intel Quick Sync",
            "d3d11va" => "D3D11VA",
            "no" => t!("軟體解碼", "Software decoding"),
            _ => t!("自動", "Auto"),
        }));
    }

    pub(crate) fn apply_interpolation(&mut self) {
        let plan = display::sync_plan(self.effective_hz(), None, self.settings.interpolation);
        if plan.interpolation {
            self.mpv.set_f64("display-fps-override", self.effective_hz());
            self.mpv.set_str("video-sync", plan.video_sync);
            self.mpv.set_str("tscale", plan.tscale);
            self.mpv.set_flag("interpolation", true);
        } else {
            self.mpv.set_flag("interpolation", false);
            self.mpv.set_str("video-sync", plan.video_sync);
        }
    }

    /// 插幀使用的螢幕更新率:手動設定優先,否則用偵測值,偵測不到用 60。
    pub(crate) fn effective_hz(&self) -> f64 {
        if self.settings.display_hz > 0.0 {
            self.settings.display_hz
        } else {
            self.detected_hz.unwrap_or(60.0)
        }
    }

    /// 定期偵測視窗所在螢幕的更新率(視窗被拖到另一個螢幕時會跟著更新)。
    pub(crate) fn check_refresh(&mut self, frame: &eframe::Frame) {
        if let Some(t) = self.hz_check {
            if t.elapsed() < Duration::from_secs(3) {
                return;
            }
        }
        self.hz_check = Some(Instant::now());
        let hz = display::refresh_rate(display::hwnd_of(frame));
        if hz.is_some() && hz != self.detected_hz {
            self.detected_hz = hz;
            if self.settings.interpolation && self.settings.display_hz == 0.0 {
                self.apply_interpolation();
            }
            // 高更新率螢幕:插幀沒開時提示一次(每次執行只提示一次)
            static HINT_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            let fps = self.mpv.get_f64("container-fps");
            let plan = display::sync_plan(self.effective_hz(), fps, self.settings.interpolation);
            if plan.recommend_interpolation && !HINT_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                self.osd(tf!(
                    "偵測到 {} Hz 高更新率螢幕:可在設定開啟「插幀」讓動態更滑順",
                    "{} Hz high-refresh display detected: enable frame interpolation in Settings for smoother motion",
                    self.effective_hz().round() as i64
                ));
            }
        }
    }

    /// 控制列的重複播放按鈕:不重複 → 整份清單循環 → 單檔循環
    pub(crate) fn cycle_repeat(&mut self) {
        self.set_end_action(next_repeat(&self.settings.end_action));
    }

    pub(crate) fn set_end_action(&mut self, action: &str) {
        self.settings.end_action = action.into();
        self.apply_loop();
        self.settings.save();
        self.osd(tf!("重複播放:{}", "Repeat: {}", repeat_label(action)));
    }

    pub(crate) fn apply_loop(&mut self) {
        // 睡眠定時「播完這部」期間不循環,否則永遠不會播完
        let on = self.settings.end_action == "loop" && !self.sleep.end_of_file();
        self.mpv.set_str("loop-file", if on { "inf" } else { "no" });
    }

    // -----------------------------------------------------------------------
    // mpv 事件
    // -----------------------------------------------------------------------

    pub(crate) fn on_eof(&mut self) {
        // EDL(!delay_open)開檔瞬間失敗:mpv 會把 time-pos 跳到 duration 並送 eof-reached=yes。
        // 先攔截這種物理上不可能播完的假 EOF,避免誤判成播完而靜悄悄跳下一首
        if self.premature_edl_eof() {
            let elapsed = self.file_loaded_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
            dbg_t(&format!(
                "premature EDL EOF detected ({elapsed:.2}s after load, pos={:.1}/{:.1}, prefetch_used={})",
                self.st.pos,
                self.st.dur,
                self.yt_prefetch_used.is_some() && self.yt_prefetch_used == self.cur_path
            ));
            self.st.pos = self.file_start_pos;
            if self.yt_prefetch_used.is_some() && self.yt_prefetch_used == self.cur_path {
                if let Some(p) = self.yt_prefetch_used.take() {
                    self.prefetch_mark_bad(&p);
                    crate::streamfast::mark_bad(&p);
                }
                self.load_current();
                return;
            }
            if self.retry_stream() {
                return;
            }
            self.on_stream_retries_exhausted();
            return;
        }
        // 網址播放在還沒播完的地方就「結束」:串流中斷(例如 YouTube 回 HTTP 403、網路斷線、網址過期)。
        // mpv 會把它當成播完,keep-open 又讓畫面停在那裡,使用者看不到任何錯誤;改成自動重連
        if self.stream_interrupted() {
            if self.retry_stream() {
                return;
            }
            self.on_stream_retries_exhausted();
            return;
        }
        self.yt_fail_streak = 0;
        self.mark_current_played();
        // 睡眠定時「播完這部」:暫停或關閉,不接著播下一部
        if self.sleep_on_eof() {
            return;
        }
        // 一起看(加入的人):不自己接下一部,跟著主持人
        if self.wt_on_eof() {
            return;
        }
        if self.play_tab_skips_played() && matches!(self.settings.end_action.as_str(), "next" | "loop_all") {
            if let Some(i) = self.next_auto_index() {
                self.play_index(i);
            } else if self.settings.end_action == "loop_all" {
                // 全部歌曲皆已播過且為清單循環:自動清除已播紀錄並重新循環
                if let Some(t) = self.tabs.get_mut(self.play_tab) {
                    t.played.clear();
                    if t.saved {
                        self.tabs_dirty = Some(Instant::now());
                    }
                }
                self.osd(t!("清單已全部播完,重設進度並重新循環", "All tracks played; resetting progress for next loop"));
                if self.playlist.len() <= 1 {
                    let _ = self.mpv.command(&["seek", "0", "absolute+exact"]);
                    self.mpv.set_flag("pause", false);
                    self.st.pos = 0.0;
                    self.st.paused = false;
                } else {
                    self.play_index(0);
                }
            } else {
                self.osd(t!("清單中的項目皆已播過", "All items in this playlist have been played"));
            }
            return;
        }
        match eof_step(self.idx, self.playlist.len(), &self.settings.end_action) {
            EofStep::Play(i) => self.play_index(i),
            EofStep::Restart => {
                // 清單只有一部:等同單檔循環。先跳回開頭再解除 keep-open 的暫停,順序反過來會馬上又停在結尾
                dbg_t("loop_all: single item, restarting");
                let _ = self.mpv.command(&["seek", "0", "absolute+exact"]);
                self.mpv.set_flag("pause", false);
                self.st.pos = 0.0;
                self.st.paused = false;
            }
            EofStep::Stay => {}
        }
    }

    /// 重試次數已全部用完:YouTube 清單跳下一部,其餘顯示錯誤訊息
    pub(crate) fn on_stream_retries_exhausted(&mut self) {
        dbg_t("stream retries exhausted");
        if self.yt_skip_failed() {
            return;
        }
        let name = self.cur_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let n = netstat::MAX_STREAM_RETRIES;
        let mut msg = tf!(
            "{name}\n\n串流中斷,自動重新連線 {n} 次仍然失敗。",
            "{name}\n\nThe stream was interrupted and reconnecting {n} times failed."
        );
        if !self.last_errors.is_empty() {
            msg += t!("\n\n詳細訊息:\n", "\n\nDetails:\n");
            msg += &self.last_errors.iter().cloned().collect::<Vec<_>>().join("\n");
        }
        self.error = Some(msg);
    }

    /// 串流中斷後的自動重開,自己又在開啟時就失敗(例如又被拒絕):算同一次中斷,繼續重試。
    /// 回傳 true 表示已處理(重試中,或重試用完已顯示錯誤 / 跳下一部)。
    pub(crate) fn retry_after_open_failure(&mut self) -> bool {
        let now = Instant::now();
        let retrying = self
            .cur_path
            .as_deref()
            .is_some_and(|cur| self.stream_retry.as_ref().is_some_and(|r| r.active_for(cur, now)));
        if !retrying {
            return false;
        }
        if self.retry_stream() {
            return true;
        }
        self.on_stream_retries_exhausted();
        true
    }

    /// 換曲啟動卡住看門狗:開檔 / 無縫換到下一首後,UI 顯示播放中且未在緩衝,
    /// 但超過 1.5 秒時間軸仍停在原地不動(例如 keep-open 殘留 pause 或 prefetch-playlist / WASAPI AO
    /// 卡在 core-idle=yes),自動解除暫停或執行一次 pause true→false 喚醒音訊管線(每首最多 2 次)。
    /// 每秒呼叫一次
    pub(crate) fn start_stall_watchdog(&mut self) {
        let Some(since) = self.loaded_at else { return };
        if !self.st.loaded || self.st.paused || self.st.buffering || self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
            return;
        }
        if (self.st.pos - self.start_kick_pos).abs() >= 0.25 {
            // 已經正常往前播放,不再介入
            self.loaded_at = None;
            return;
        }
        let elapsed = since.elapsed();
        if elapsed < Duration::from_millis(1500) {
            return;
        }
        if elapsed > Duration::from_secs(12) || self.start_kick_count >= 2 {
            self.loaded_at = None;
            return;
        }
        if self.mpv.get_flag("eof-reached") == Some(true) {
            self.loaded_at = None;
            return;
        }
        let mpv_paused = self.mpv.get_flag("pause");
        let core_idle = self.mpv.get_flag("core-idle");
        if mpv_paused == Some(true) {
            self.start_kick_count += 1;
            self.loaded_at = Some(Instant::now());
            dbg_t(&format!("start watchdog #{}: mpv pause=true while UI playing at {:.2}s -> unpausing", self.start_kick_count, self.st.pos));
            self.mpv.set_flag("pause", false);
        } else if core_idle == Some(true) {
            self.start_kick_count += 1;
            self.loaded_at = Some(Instant::now());
            dbg_t(&format!("start watchdog #{}: mpv core-idle=true while UI playing at {:.2}s -> toggling pause to wake", self.start_kick_count, self.st.pos));
            self.mpv.set_flag("pause", true);
            self.mpv.set_flag("pause", false);
        }
    }

    /// 網址播放時,聲音串流可能開不起來(例如 YouTube 對聲音的網址回 HTTP 403):mpv 會只播畫面、完全沒有聲音,
    /// 也不算錯誤。有音軌、正在播放、畫面往前走了 2 秒以上,但一直沒有聲音輸出 → 從目前位置重新連線(重新解析網址)。
    /// 每秒呼叫一次
    pub(crate) fn audio_watchdog(&mut self) {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        let has_audio = self.aid != "no" && self.tracks.iter().any(|t| t.kind == "audio");
        if !url || !self.st.loaded || self.st.paused || !has_audio || self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
            self.audio_dead = None;
            return;
        }
        // 聲音的時間(audio-pts)有值 = 有在解碼聲音。不能看 current-ao:接續播放時上一部的音訊輸出會留著
        if self.mpv.get_f64("audio-pts").is_some_and(|t| t.is_finite()) {
            self.audio_dead = None;
            return;
        }
        let (since, pos0) = *self.audio_dead.get_or_insert((Instant::now(), self.st.pos));
        if since.elapsed() < Duration::from_secs(3) || self.st.pos - pos0 < 2.0 {
            return;
        }
        self.audio_dead = None;
        dbg_t(&format!("audio stream not playing at {:.1} s (aid={}): reconnecting", self.st.pos, self.aid));
        if !self.retry_stream() {
            self.osd(t!("無法載入這部影片的聲音(串流被拒絕)。可按「下一部」或稍後再試", "Couldn't load this video's audio (the stream was refused). Press 'Next' or try again later"));
        }
    }

    /// 網址播放時,影像或聲音其中一條串流中途壞掉(CDN 回 HTTP 403、連線被切斷):mpv 只把那一軌當成播完,
    /// 另一軌照常播,結果是「只有聲音」或「只有影像」。位置往前走、但該軌進度沒動 → 從目前位置重新連線
    /// (重新解析網址,通常會換到另一個 CDN 主機)。每秒呼叫一次
    pub(crate) fn track_watchdog(&mut self) {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        let waiting = self.stream_retry.as_ref().is_some_and(|r| r.due.is_some());
        let near_end = self.st.dur > 0.0 && self.st.pos > self.st.dur - 3.0;
        if !url || !self.st.loaded || self.st.paused || self.st.buffering || waiting || near_end {
            self.video_stall.reset();
            self.audio_stall.reset();
            return;
        }
        let pos = self.st.pos;
        let has_video = self.tracks.iter().any(|t| t.kind == "video" && t.selected && !t.albumart);
        let has_audio = self.aid != "no" && self.tracks.iter().any(|t| t.kind == "audio" && t.selected);
        let finite = |v: Option<f64>| v.filter(|x| x.is_finite());
        let v_dead = has_video && {
            // 影像解碼器還在時 estimated-vf-fps 有值;影像串流壞掉(影像軌 EOF)後沒有值
            let alive = finite(self.mpv.get_f64("estimated-vf-fps")).is_some();
            self.video_stall.feed_present(pos, alive, netstat::VIDEO_STALL_SECS)
        };
        let a_dead = has_audio && {
            let apts = finite(self.mpv.get_f64("audio-pts"));
            // 完全沒有聲音的情況由 audio_watchdog 處理;這裡處理播到一半停掉
            apts.is_some() && self.audio_stall.feed(pos, apts, netstat::AUDIO_STALL_SECS)
        };
        if !has_video {
            self.video_stall.reset();
        }
        if !has_audio {
            self.audio_stall.reset();
        }
        if v_dead || a_dead {
            self.video_stall.reset();
            self.audio_stall.reset();
            let which = if v_dead { "video" } else { "audio" };
            dbg_t(&format!("{which} stream stalled while playback advances at {pos:.1} s: reconnecting"));
            if !self.retry_stream() {
                self.osd(t!("影像或聲音串流中斷,重新連線失敗。可按「下一部」或稍後再試", "The video or audio stream stopped and reconnecting failed. Press 'Next' or try again later"));
            }
        }
    }

    /// 網址播放時判斷是否為串流中斷(不是真的播完)
    pub(crate) fn stream_interrupted(&self) -> bool {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        is_stream_interrupted(url, self.st.loaded, self.st.pos, self.st.dur)
    }

    /// 網址播放時判斷是否為 EDL 剛開檔就瞬間跳到片尾的假 EOF
    pub(crate) fn premature_edl_eof(&self) -> bool {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        let Some(elapsed) = self.file_loaded_at.map(|t| t.elapsed().as_secs_f64()) else { return false };
        is_premature_edl_eof(url, self.st.loaded, self.st.dur, self.file_start_pos, elapsed, self.st.speed, self.net.stalls.has_sought())
    }

    /// 排程從中斷的位置退避重新載入(第 1/2/3 次分別等 2/6/15 秒)。
    /// 距離最後一次重試超過 60 秒才重新計算次數;回傳 false 表示已用完重試次數。
    pub(crate) fn retry_stream(&mut self) -> bool {
        let Some(path) = self.cur_path.clone() else { return false };
        let already_waiting = self.stream_retry.as_ref().is_some_and(|r| r.path == path && r.due.is_some());
        let now = Instant::now();
        let Some((next, wait_secs)) = netstat::StreamRetry::schedule(self.stream_retry.as_ref(), path, self.st.pos, now) else {
            self.stream_retry = None;
            self.reload_target_pos = None;
            self.mpv.set_str("start", "none");
            return false;
        };
        if !already_waiting {
            let max = netstat::MAX_STREAM_RETRIES;
            dbg_t(&format!(
                "stream interrupted at {:.1}/{:.1} s, retry {}/{max} in {wait_secs}s from {:.1} s",
                self.st.pos, self.st.dur, next.count, next.pos
            ));
            self.osd(tf!(
                "串流中斷,{wait_secs} 秒後重新連線…({}/{max})",
                "Stream interrupted, reconnecting in {wait_secs} s… ({}/{max})",
                next.count
            ));
            self.reload_target_pos = Some(next.pos);
            self.st.loaded = false;
        }
        self.stream_retry = Some(next);
        true
    }

    /// 取消等待中的串流重連排程(使用者按播放 / 換片時)
    pub(crate) fn cancel_stream_retry(&mut self, why: &str) {
        self.yt_open_retry_due = None;
        if self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
            dbg_t(&format!("stream retry cancelled ({why})"));
            self.stream_retry = None;
            self.reload_target_pos = None;
        }
    }

    /// YouTube 清單歌曲開檔失敗時先短暫退避重試(最多 2 次:第 1 次改用標準 ytdl_hook,第 2 次改用 yt-dlp 預設用戶端),
    /// 避免暫時性解析延遲 / 403 就直接跳歌。回傳 true 表示已排程重試。
    pub(crate) fn schedule_yt_open_retry(&mut self) -> bool {
        const MAX_YT_OPEN_RETRIES: u8 = 2;
        let Some(cur) = self.cur_path.clone() else { return false };
        if !self.yt_titles.contains_key(&cur) || self.yt_open_retries >= MAX_YT_OPEN_RETRIES {
            return false;
        }
        self.yt_open_retries += 1;
        let n = self.yt_open_retries;
        self.prefetch_mark_bad(&cur);
        self.yt_open_retry_due = Some((cur, Instant::now() + Duration::from_millis(1500)));
        dbg_t(&format!("yt open failed, scheduling retry {n}/{MAX_YT_OPEN_RETRIES} in 1.5s; last_errors={:?}", self.last_errors));
        self.osd(tf!("載入失敗,正在重試…({n}/{MAX_YT_OPEN_RETRIES})", "Loading failed, retrying… ({n}/{MAX_YT_OPEN_RETRIES})"));
        true
    }

    /// 每格檢查退避排程是否到時(開檔失敗後 `st.loaded == false` 時也要能觸發)
    pub(crate) fn retry_tick(&mut self, ctx: &egui::Context) {
        if self.yt_open_retry_due.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
            if self.yt_open_retry_due.as_ref().is_some_and(|(_, due)| Instant::now() >= *due) {
                let (path, _) = self.yt_open_retry_due.take().unwrap();
                if self.cur_path.as_ref() == Some(&path) {
                    dbg_t(&format!("yt open retry {} executing for {}", self.yt_open_retries, path.display()));
                    self.cur_entry_id = None;
                    self.st.loaded = false;
                    self.last_errors.clear();
                    if let Err(e) = self.loadfile(&path) {
                        self.error = Some(format!("{}\n\n{}", path.display(), e));
                    }
                    self.mpv.set_flag("pause", false);
                    self.st.paused = false;
                }
            }
        }
        if self.stream_retry.as_ref().is_some_and(|r| r.due.is_some()) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let now = Instant::now();
        let Some((path, count, pos)) = self.stream_retry.as_mut().and_then(|r| r.poll_due(now)) else {
            return;
        };
        if self.cur_path.as_ref() != Some(&path) {
            self.stream_retry = None;
            self.reload_target_pos = None;
            return;
        }
        let max = netstat::MAX_STREAM_RETRIES;
        dbg_t(&format!("stream retry {count}/{max}: loading from {pos:.1} s"));
        self.osd(tf!("正在重新連線…({count}/{max})", "Reconnecting… ({count}/{max})"));
        self.net.on_same_file_reload(now);
        self.reload_target_pos = Some(pos);
        if pos > 1.0 {
            self.load_start = format!("{pos:.3}");
        }
        self.st.loaded = false;
        self.last_errors.clear();
        // 預先解析的串流網址可能就是失效的那組:重新解析
        self.prefetch_mark_bad(&path);
        if let Err(e) = self.loadfile(&path) {
            self.error = Some(format!("{}\n\n{}", path.display(), e));
        }
        self.mpv.set_flag("pause", false);
        self.st.paused = false;
    }

    /// 從指定位置重新開啟目前串流(手動或自動切換畫質時共用)
    pub(crate) fn reload_stream_at(&mut self, pos: f64) {
        let f = self.ytdl_fmt();
        self.mpv.set_str("ytdl-format", &f);
        let Some(p) = self.cur_path.clone().filter(|p| is_url_path(p)) else { return };
        let was_paused = self.st.paused;
        let target = pos.max(0.0);
        self.stream_retry = None;
        self.net.on_same_file_reload(Instant::now());
        self.reload_target_pos = Some(target);
        if target > 0.5 {
            self.load_start = format!("{target:.3}");
        }
        self.st.loaded = false;
        self.last_errors.clear();
        let _ = self.loadfile(&p);
        if was_paused {
            self.mpv.set_flag("pause", true);
            self.st.paused = true;
        }
    }

    /// 實際播放 AV1 時,記下這張顯示卡能不能硬體解碼 AV1(自動模式依此決定串流要不要避開 AV1)。
    /// `hwdec` 是播放開始後非同步讀到的 hwdec-current(這部影片實際用的解碼方式)。
    pub(crate) fn learn_av1_hw(&mut self, hwdec: &str) {
        // 使用者選了「軟體解碼」時看不出顯示卡的能力
        if !self.st.loaded || self.vcodec != "av1" || self.settings.hwdec == "no" {
            return;
        }
        // 「由另一張顯示卡解碼」不算:例如 AMD 內顯繪圖、AV1 卻交給 NVIDIA 獨顯的 NVDEC(nvdec-copy),
        // 會喚醒獨顯、多一次複製,在筆電上比讓內顯直接解碼 VP9 更耗電(實測這台就是這樣)
        let other_gpu = (hwdec.starts_with("nvdec") || hwdec.starts_with("cuda")) && !self.gl_renderer.to_ascii_uppercase().contains("NVIDIA");
        let hw = !hwdec.is_empty() && hwdec != "no" && !other_gpu;
        if self.settings.av1_hw == Some(hw) && self.settings.av1_hw_gpu == self.gl_renderer && self.settings.av1_hw_via == hwdec {
            return;
        }
        let was_avoiding = features::avoid_av1(&self.settings, &self.gl_renderer);
        self.settings.av1_hw = Some(hw);
        self.settings.av1_hw_gpu = self.gl_renderer.clone();
        self.settings.av1_hw_via = features::clip_text(hwdec, 32);
        self.settings.save();
        dbg_t(&format!("AV1 hardware decoding on this GPU: {hw} (hwdec-current={hwdec:?})"));
        let avoiding = features::avoid_av1(&self.settings, &self.gl_renderer);
        if avoiding != was_avoiding {
            // 之後的串流(含預先解析的下一部)改用新的格式;正在播的這部不中斷
            let f = self.ytdl_fmt();
            self.mpv.set_str("ytdl-format", &f);
            self.cancel_prefetch();
            self.start_prefetch_next();
            if avoiding {
                self.osd(if other_gpu {
                    t!("AV1 只能交給另一張顯示卡解碼(較耗電):之後的串流改用 VP9 / H.264(可在「畫面」選單調整)", "AV1 can only be decoded by the other graphics card (uses more power): later streams use VP9 / H.264 (adjustable in the 'Video' menu)")
                } else {
                    t!("這張顯示卡無法硬體解碼 AV1:之後的串流改用 VP9 / H.264(可在「畫面」選單調整)", "This graphics card can't hardware-decode AV1: later streams use VP9 / H.264 (adjustable in the 'Video' menu)")
                });
            }
        }
    }

    /// 目前實際採用的串流畫質(考慮自動調整的暫時覆寫,不超過使用者設定)
    pub(crate) fn effective_stream_quality(&self) -> &str {
        netstat::effective_quality(&self.settings.stream_quality, self.net.quality_override.as_deref())
    }

    /// 目前設定下給 yt-dlp 的格式
    pub(crate) fn ytdl_fmt(&self) -> String {
        features::ytdl_format(self.effective_stream_quality(), features::avoid_av1(&self.settings, &self.gl_renderer))
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    #[test]
    fn end_of_file_actions() {
        // 中間的項目:next / loop_all 都播下一部,stop 停住
        assert_eq!(eof_step(0, 3, "next"), EofStep::Play(1));
        assert_eq!(eof_step(0, 3, "loop_all"), EofStep::Play(1));
        assert_eq!(eof_step(0, 3, "stop"), EofStep::Stay);
        // 最後一部:只有 loop_all 回到第一部
        assert_eq!(eof_step(2, 3, "next"), EofStep::Stay);
        assert_eq!(eof_step(2, 3, "loop_all"), EofStep::Play(0));
        assert_eq!(eof_step(2, 3, "stop"), EofStep::Stay);
        // 只有一部(或清單是空的):loop_all 等同單檔循環
        assert_eq!(eof_step(0, 1, "loop_all"), EofStep::Restart);
        assert_eq!(eof_step(0, 0, "loop_all"), EofStep::Restart);
        assert_eq!(eof_step(0, 1, "next"), EofStep::Stay);
    }

    #[test]
    fn next_wraps_only_in_loop_all() {
        assert_eq!(next_index(1, 2, "loop_all"), Some(0));
        assert_eq!(next_index(1, 2, "next"), None);
        assert_eq!(next_index(1, 2, "loop"), None);
        // 只有一部時沒有「下一部」:不會把同一部預先排到自己後面
        assert_eq!(next_index(0, 1, "loop_all"), None);
        assert_eq!(next_index(0, 0, "loop_all"), None);
    }

    #[test]
    fn repeat_button_cycle() {
        assert_eq!(next_repeat("next"), "loop_all");
        assert_eq!(next_repeat("loop_all"), "loop");
        assert_eq!(next_repeat("loop"), "next");
        assert_eq!(next_repeat("stop"), "loop_all");
    }

    #[test]
    fn next_unplayed_skips_played_and_wraps() {
        // [0:played, 1:unplayed, 2:played, 3:unplayed]
        let played = [true, false, true, false];
        assert_eq!(next_unplayed_index(0, 4, "next", |i| played[i]), Some(1));
        assert_eq!(next_unplayed_index(1, 4, "next", |i| played[i]), Some(3));
        // 最後一首後面沒有未播項目:next 停止,loop_all 繞回 0..idx 找未播(索引 1)
        assert_eq!(next_unplayed_index(3, 4, "next", |i| played[i]), None);
        assert_eq!(next_unplayed_index(3, 4, "loop_all", |i| played[i]), Some(1));
        // 全部都播過:回傳 None(由 on_eof 依模式停止或重設循環)
        assert_eq!(next_unplayed_index(1, 4, "loop_all", |_| true), None);
        assert_eq!(next_unplayed_index(0, 0, "loop_all", |_| false), None);
    }

    #[test]
    fn yt_load_url_normalizes_music_watch() {
        assert_eq!(
            yt_load_url(Path::new("https://music.youtube.com/watch?v=dQw4w9WgXcQ")),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        // 非法 ID 或一般網址原樣保留
        assert_eq!(
            yt_load_url(Path::new("https://music.youtube.com/watch?v=bad")),
            "https://music.youtube.com/watch?v=bad"
        );
        assert_eq!(
            yt_load_url(Path::new("https://www.youtube.com/watch?v=dQw4w9WgXcQ")),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn stale_end_file_detection() {
        assert!(is_stale_end_file(None, 5));
        assert!(is_stale_end_file(Some(6), 5));
        assert!(!is_stale_end_file(Some(6), 6));
        assert!(!is_stale_end_file(Some(6), 0));
    }

    #[test]
    fn premature_eof_without_duration_counts_as_interrupted() {
        // 剛載入還沒拿到 duration 就觸發 EOF:視為串流中斷(自動重連),不能當成播完跳歌
        assert!(is_stream_interrupted(true, true, 0.0, 0.0));
        assert!(is_stream_interrupted(true, true, 12.0, 200.0));
        // 正常播到結尾
        assert!(!is_stream_interrupted(true, true, 198.5, 200.0));
        // 本機檔案不視為串流中斷
        assert!(!is_stream_interrupted(false, true, 0.0, 0.0));
    }

    #[test]
    fn premature_edl_eof_catches_instant_jump_to_end() {
        // 4 分鐘的歌剛載入 0.22 秒就跳到片尾:必為假 EOF
        assert!(is_premature_edl_eof(true, true, 249.0, 0.0, 0.22, 1.0, false));
        // 正常播滿 249 秒:不是假 EOF
        assert!(!is_premature_edl_eof(true, true, 249.0, 0.0, 249.0, 1.0, false));
        // 2 倍速播滿 125 秒:不是假 EOF
        assert!(!is_premature_edl_eof(true, true, 249.0, 0.0, 125.0, 2.0, false));
        // 從 230 秒續播 19 秒到結尾:不是假 EOF
        assert!(!is_premature_edl_eof(true, true, 249.0, 230.0, 19.0, 1.0, false));
        // 使用者手動拉到片尾:不是假 EOF
        assert!(!is_premature_edl_eof(true, true, 249.0, 0.0, 1.0, 1.0, true));
        // 本機檔案:不是假 EOF
        assert!(!is_premature_edl_eof(false, true, 249.0, 0.0, 0.2, 1.0, false));
    }
}
