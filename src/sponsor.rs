//! 略過片段(SponsorBlock):YouTube 影片的贊助、開頭、結尾、非音樂片段等,資料來自社群維護的
//! SponsorBlock(sponsor.ajay.app)。
//!
//! 查詢時只送出影片 ID 的 SHA-256 前 4 碼,伺服器回傳所有前綴相同的影片,
//! 再在本機挑出這一部:伺服器不知道正在看哪一部影片。
//! 本機檔案的檔名如果是 yt-dlp 預設的「標題 [影片ID].副檔名」,也會查詢(長度要和資料相符才會略過)。

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const API: &str = "https://sponsor.ajay.app/api/skipSegments/";

/// 片段類別:鍵值(API 用)、名稱、進度條顏色(SponsorBlock 的配色)、預設處理方式
pub struct Cat {
    pub key: &'static str,
    pub label: &'static str,
    pub color: (u8, u8, u8),
    pub default_mode: &'static str,
}

pub const CATS: &[Cat] = &[
    Cat { key: "sponsor", label: "贊助", color: (0, 212, 0), default_mode: "auto" },
    Cat { key: "music_offtopic", label: "非音樂片段", color: (255, 153, 0), default_mode: "auto" },
    Cat { key: "intro", label: "開頭", color: (0, 255, 255), default_mode: "auto" },
    Cat { key: "outro", label: "結尾", color: (2, 2, 237), default_mode: "auto" },
    Cat { key: "selfpromo", label: "自我宣傳", color: (255, 255, 0), default_mode: "button" },
    Cat { key: "interaction", label: "要求訂閱 / 按讚", color: (204, 0, 255), default_mode: "button" },
    Cat { key: "preview", label: "預告 / 回顧", color: (0, 143, 214), default_mode: "mark" },
    Cat { key: "filler", label: "離題閒聊", color: (115, 0, 255), default_mode: "off" },
    Cat { key: "poi_highlight", label: "精華時間點", color: (255, 22, 132), default_mode: "mark" },
];

/// 處理方式:鍵值、名稱
pub const MODES: &[(&str, &str)] = &[("auto", "自動略過"), ("button", "顯示略過按鈕"), ("mark", "只在進度條標示"), ("off", "關閉")];
/// 精華時間點只是一個位置,不能略過
pub const POI_MODES: &[(&str, &str)] = &[("mark", "標示(Shift+G 跳到精華)"), ("off", "關閉")];

pub fn cat(key: &str) -> Option<&'static Cat> {
    CATS.iter().find(|c| c.key == key)
}

pub fn label(key: &str) -> &'static str {
    cat(key).map(|c| c.label).unwrap_or("片段")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// 略過
    Skip,
    /// 靜音(只有聲音要去掉,例如口播贊助但畫面有內容)
    Mute,
    /// 整部影片都是這個類別
    Full,
    /// 一個時間點(精華)
    Poi,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub cat: &'static str,
    pub action: Action,
    /// 提交片段時的影片長度(0 = 不知道)。和實際長度不同代表影片被重新剪輯過,時間可能不準
    pub video_dur: f64,
}

impl Segment {
    /// 和實際長度相符(或資料沒有長度)才信任這個片段的時間
    pub fn matches(&self, dur: f64) -> bool {
        self.video_dur <= 0.0 || (dur > 0.0 && (self.video_dur - dur).abs() <= 2.0)
    }

    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && t < self.end
    }
}

/// 播放的路徑 → YouTube 影片 ID(網址,或 yt-dlp 下載的「標題 [ID].mkv」)
pub fn video_id(path: &Path) -> Option<String> {
    let s = path.to_str()?;
    let ok = |id: &str| crate::ytlist::valid_video_id(id).then(|| id.to_string());
    if let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        let (host, rest) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.to_ascii_lowercase();
        let (p, query) = rest.split_once('?').unwrap_or((rest, ""));
        let p = p.split('#').next().unwrap_or("");
        if host == "youtu.be" {
            return ok(p.trim_end_matches('/'));
        }
        let yt = ["www.youtube.com", "youtube.com", "m.youtube.com", "music.youtube.com", "www.youtube-nocookie.com", "youtube-nocookie.com"];
        if !yt.contains(&host.as_str()) {
            return None;
        }
        if p == "watch" {
            let query = query.split('#').next().unwrap_or("");
            return query.split('&').find_map(|kv| kv.strip_prefix("v=")).and_then(ok);
        }
        for pre in ["shorts/", "live/", "embed/", "v/"] {
            if let Some(id) = p.strip_prefix(pre) {
                return ok(id.trim_end_matches('/'));
            }
        }
        return None;
    }
    // 本機檔案:yt-dlp 預設檔名「標題 [影片ID].副檔名」
    let stem = path.file_stem()?.to_str()?;
    let inner = stem.strip_suffix(']')?;
    let open = inner.rfind('[')?;
    ok(&inner[open + 1..])
}

/// SponsorBlock 的雜湊前綴查詢:影片 ID 的 SHA-256 前 4 碼(16 進位)
fn hash_prefix(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(id.as_bytes());
    format!("{:02x}{:02x}", h[0], h[1])
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn query_url(id: &str) -> String {
    let cats = format!("[{}]", CATS.iter().map(|c| format!("\"{}\"", c.key)).collect::<Vec<_>>().join(","));
    let actions = r#"["skip","mute","full","poi"]"#;
    format!("{API}{}?categories={}&actionTypes={}", hash_prefix(id), url_encode(&cats), url_encode(actions))
}

/// API 回應(前綴相同的所有影片)→ 這部影片的片段,依開始時間排序
pub fn parse(json: &str, id: &str) -> Vec<Segment> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let Some(video) = v.as_array().and_then(|a| a.iter().find(|e| e.get("videoID").and_then(Value::as_str) == Some(id))) else {
        return Vec::new();
    };
    let mut out: Vec<Segment> = video
        .get("segments")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .take(200)
        .filter_map(|s| {
            let seg = s.get("segment")?.as_array()?;
            let (start, end) = (seg.first()?.as_f64()?, seg.get(1)?.as_f64()?);
            let cat = cat(s.get("category")?.as_str()?)?.key;
            let action = match s.get("actionType").and_then(Value::as_str).unwrap_or("skip") {
                "skip" => Action::Skip,
                "mute" => Action::Mute,
                "full" => Action::Full,
                "poi" => Action::Poi,
                _ => return None,
            };
            let video_dur = s.get("videoDuration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(0.0);
            let valid = start.is_finite() && end.is_finite() && start >= 0.0 && end < 360_000.0;
            let len_ok = match action {
                Action::Skip | Action::Mute => end - start >= 0.3,
                Action::Poi => end >= start,
                Action::Full => true,
            };
            (valid && len_ok).then_some(Segment { start, end, cat, action, video_dur })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// 向 SponsorBlock 查詢(背景執行緒用;會等網路)
pub fn fetch(id: &str) -> Result<Vec<Segment>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into();
    let mut r = agent.get(&query_url(id)).call().map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        200 => {}
        // 前綴相同的影片都沒有片段
        404 => return Ok(Vec::new()),
        s => return Err(format!("HTTP {s}")),
    }
    let body = r.body_mut().with_config().limit(4 << 20).read_to_string().map_err(|e| e.to_string())?;
    Ok(parse(&body, id))
}

/// 播放器裡的略過片段狀態
pub struct State {
    tx: Sender<(String, Result<Vec<Segment>, String>)>,
    rx: Receiver<(String, Result<Vec<Segment>, String>)>,
    cache: HashMap<String, Arc<Vec<Segment>>>,
    pending: HashSet<String>,
    /// 目前這部的影片 ID
    pub cur: Option<String>,
    /// 目前這部每個片段是否已處理過(自動略過過一次、或使用者復原過):不再自動略過
    pub done: Vec<bool>,
    /// 最近一次自動略過:(片段開始位置, 時間, 類別),給「復原」用
    pub undo: Option<(f64, Instant, &'static str)>,
    /// 目前因為靜音片段而靜音
    pub muted: bool,
    /// 「整部影片都是…」的提示已經顯示過
    pub full_shown: bool,
}

impl State {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, cache: HashMap::new(), pending: HashSet::new(), cur: None, done: Vec::new(), undo: None, muted: false, full_shown: false }
    }

    /// 換一部影片(路徑不是 YouTube 影片 = 沒有片段)
    pub fn set_current(&mut self, id: Option<String>) {
        self.cur = id;
        self.done.clear();
        self.undo = None;
        self.full_shown = false;
    }

    /// 目前這部的片段(還沒查到 / 沒有 = None)
    pub fn current(&self) -> Option<Arc<Vec<Segment>>> {
        self.cache.get(self.cur.as_ref()?).cloned()
    }

    /// 背景查詢(已有結果或正在查就不重複)
    pub fn request(&mut self, id: &str, wake: Arc<dyn Fn() + Send + Sync>) {
        if self.cache.contains_key(id) || !self.pending.insert(id.to_string()) {
            return;
        }
        let tx = self.tx.clone();
        let id = id.to_string();
        let _ = std::thread::Builder::new().name("sponsorblock".into()).spawn(move || {
            let res = fetch(&id);
            crate::dbg_t(&format!("sponsorblock {id}: {:?}", res.as_ref().map(Vec::len)));
            let _ = tx.send((id, res));
            wake();
        });
    }

    /// 取回背景查詢的結果
    pub fn poll(&mut self) {
        while let Ok((id, res)) = self.rx.try_recv() {
            self.pending.remove(&id);
            // 查詢失敗不記住:下次開這部再查
            if let Ok(list) = res {
                if self.cache.len() >= 200 {
                    let cur = self.cur.clone();
                    self.cache.retain(|k, _| Some(k) == cur.as_ref());
                }
                self.cache.insert(id, Arc::new(list));
            }
        }
    }
}

/// 自動略過後多久內可以按 G 復原
const UNDO_SECS: u64 = 10;

impl crate::App {
    /// 這個類別的處理方式:"auto" | "button" | "mark" | "off"
    pub(crate) fn sponsor_mode(&self, key: &str) -> &str {
        match self.settings.sponsor_modes.get(key) {
            Some(m) => m.as_str(),
            None => cat(key).map(|c| c.default_mode).unwrap_or("off"),
        }
    }

    /// 開始播放一部(load_current):換成這部的片段,還沒查過就背景查詢
    pub(crate) fn sponsor_load(&mut self, path: &Path) {
        if self.sb.muted {
            self.sb.muted = false;
            self.mpv.set_flag("mute", false);
            self.st.mute = false;
        }
        let id = if self.settings.sponsor_enabled { video_id(path) } else { None };
        if let Some(id) = &id {
            self.sb.request(id, self.wake.clone());
        }
        self.sb.set_current(id);
    }

    /// 每秒:預先查詢清單的下一部
    pub(crate) fn sponsor_prefetch_next(&mut self) {
        if !self.settings.sponsor_enabled {
            return;
        }
        if let Some(id) = self.playlist.get(self.idx + 1).and_then(|p| video_id(p)) {
            self.sb.request(&id, self.wake.clone());
        }
    }

    /// 目前這部可信的片段(功能關閉、還沒查到、沒有 = None)
    fn sponsor_segments(&self) -> Option<Arc<Vec<Segment>>> {
        if !self.settings.sponsor_enabled || !self.st.loaded {
            return None;
        }
        self.sb.current().filter(|s| !s.is_empty())
    }

    /// 播放位置改變(time-pos):自動略過、靜音片段
    pub(crate) fn sponsor_on_pos(&mut self) {
        let Some(segs) = self.sponsor_segments() else {
            if self.sb.muted {
                self.sb.muted = false;
                self.mpv.set_flag("mute", false);
                self.st.mute = false;
            }
            return;
        };
        if self.sb.done.len() != segs.len() {
            self.sb.done = vec![false; segs.len()];
        }
        let (pos, dur) = (self.st.pos, self.st.dur);
        if !self.sb.full_shown {
            if let Some(s) = segs.iter().find(|s| s.action == Action::Full && self.sponsor_mode(s.cat) != "off") {
                self.sb.full_shown = true;
                self.osd(format!("這部影片整部是:{}", label(s.cat)));
            }
        }
        // 靜音片段
        let want_mute = segs.iter().any(|s| s.action == Action::Mute && s.contains(pos) && s.matches(dur) && self.sponsor_mode(s.cat) == "auto");
        if want_mute && !self.sb.muted && !self.st.mute {
            self.sb.muted = true;
            self.mpv.set_flag("mute", true);
            self.st.mute = true;
        } else if !want_mute && self.sb.muted {
            self.sb.muted = false;
            self.mpv.set_flag("mute", false);
            self.st.mute = false;
        }
        if self.st.paused {
            return;
        }
        // 自動略過:每個片段只自動略過一次(使用者自己拖回片段裡就照常播)
        let hit = segs.iter().enumerate().position(|(i, s)| {
            s.action == Action::Skip && !self.sb.done[i] && s.contains(pos) && pos < s.end - 0.3 && s.matches(dur) && self.sponsor_mode(s.cat) == "auto"
        });
        if let Some(i) = hit {
            self.sponsor_skip(&segs, i, true);
        }
    }

    /// 略過第 i 個片段(接著的、重疊的自動略過片段一起跳過)
    fn sponsor_skip(&mut self, segs: &[Segment], i: usize, auto: bool) {
        let dur = self.st.dur;
        if self.sb.done.len() != segs.len() {
            self.sb.done = vec![false; segs.len()];
        }
        self.sb.done[i] = true;
        let mut target = segs[i].end;
        loop {
            let next = segs.iter().enumerate().position(|(j, s)| {
                !self.sb.done[j] && s.action == Action::Skip && s.start <= target + 0.2 && s.end > target && s.matches(dur) && self.sponsor_mode(s.cat) == "auto"
            });
            let Some(j) = next else { break };
            self.sb.done[j] = true;
            target = segs[j].end;
        }
        // 片段一路到影片結束(例如結尾):直接跳到最後,照「播放完畢後」的設定接下一部
        if dur > 0.0 && target >= dur - 1.5 {
            target = dur;
        }
        let cat = segs[i].cat;
        crate::dbg_t(&format!("sponsorblock skip {cat} {:.1} -> {target:.1}", self.st.pos));
        self.seek_abs(target, true);
        if auto {
            self.sb.undo = Some((segs[i].start, Instant::now(), cat));
            self.osd(format!("已略過:{}(G 復原)", label(cat)));
        } else {
            self.sb.undo = None;
            self.osd(format!("已略過:{}", label(cat)));
        }
    }

    /// 目前位置要顯示「略過」按鈕的片段
    pub(crate) fn sponsor_button(&self) -> Option<(usize, &'static str)> {
        let segs = self.sponsor_segments()?;
        let (pos, dur) = (self.st.pos, self.st.dur);
        segs.iter()
            .enumerate()
            .find(|(_, s)| s.action == Action::Skip && s.contains(pos) && pos < s.end - 0.5 && s.matches(dur) && self.sponsor_mode(s.cat) == "button")
            .map(|(i, s)| (i, s.cat))
    }

    /// G:略過目前的片段(按鈕模式),或復原剛才的自動略過
    pub(crate) fn sponsor_key(&mut self) {
        if let (Some((i, _)), Some(segs)) = (self.sponsor_button(), self.sponsor_segments()) {
            self.sponsor_skip(&segs, i, false);
            return;
        }
        if let Some((start, at, cat)) = self.sb.undo.take() {
            if at.elapsed() < Duration::from_secs(UNDO_SECS) {
                self.seek_abs(start, true);
                self.osd(format!("已復原:回到{}開頭", label(cat)));
                return;
            }
        }
        if self.sponsor_segments().is_some() {
            self.osd("目前沒有可略過的片段");
        }
    }

    /// Shift+G:跳到精華時間點
    pub(crate) fn sponsor_highlight(&mut self) {
        let dur = self.st.dur;
        let poi = self
            .sponsor_segments()
            .and_then(|s| s.iter().find(|s| s.action == Action::Poi && s.matches(dur) && self.sponsor_mode(s.cat) != "off").map(|s| s.start));
        match poi {
            Some(t) => {
                self.seek_abs(t, true);
                self.osd("跳到精華");
            }
            None => self.osd("這部影片沒有精華時間點"),
        }
    }

    /// 進度條上要標示的片段:(開始, 結束, 顏色, 是否為時間點)
    pub(crate) fn sponsor_marks(&self) -> Vec<(f64, f64, eframe::egui::Color32, bool)> {
        let Some(segs) = self.sponsor_segments() else { return Vec::new() };
        let dur = self.st.dur;
        segs.iter()
            .filter(|s| s.action != Action::Full && s.matches(dur) && self.sponsor_mode(s.cat) != "off")
            .filter_map(|s| {
                let (r, g, b) = cat(s.cat)?.color;
                Some((s.start, s.end, eframe::egui::Color32::from_rgb(r, g, b), s.action == Action::Poi))
            })
            .collect()
    }

    /// 進度條預覽:這個時間點所在片段的名稱
    pub(crate) fn sponsor_label_at(&self, t: f64) -> Option<&'static str> {
        let segs = self.sponsor_segments()?;
        let dur = self.st.dur;
        segs.iter()
            .find(|s| matches!(s.action, Action::Skip | Action::Mute) && s.contains(t) && s.matches(dur) && self.sponsor_mode(s.cat) != "off")
            .map(|s| label(s.cat))
    }

    /// 片段中顯示的「略過」按鈕(影片右下角,控制列上方)
    pub(crate) fn sponsor_skip_ui(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui::{Align2, Area, Button, Color32, Id, Order, Pos2, RichText};
        let Some((i, cat)) = self.sponsor_button() else { return };
        let vr = self.vrect;
        let bottom = if self.ctrl_rect.is_positive() { self.ctrl_rect.top().min(vr.bottom()) } else { vr.bottom() };
        let mut clicked = false;
        Area::new(Id::new("sponsor_skip"))
            .order(Order::Foreground)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(Pos2::new(vr.right() - 16.0, bottom - 16.0))
            .show(ctx, |ui| {
                let b = Button::new(RichText::new(format!("略過{}  ▸   (G)", label(cat))).size(16.0).color(Color32::WHITE))
                    .fill(Color32::from_black_alpha(190))
                    .corner_radius(8.0);
                clicked = ui.add(b).clicked();
            });
        if clicked {
            if let Some(segs) = self.sponsor_segments() {
                self.sponsor_skip(&segs, i, false);
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn id(s: &str) -> Option<String> {
        video_id(&PathBuf::from(s))
    }

    #[test]
    fn extracts_video_ids() {
        assert_eq!(id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://www.youtube.com/watch?list=PL123&v=dQw4w9WgXcQ&t=10").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://youtu.be/dQw4w9WgXcQ?t=3").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://m.youtube.com/shorts/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://music.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id(r"D:\Videos\Some title [dQw4w9WgXcQ].mkv").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://evil.example/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(id("https://www.youtube.com/watch?v=short"), None);
        assert_eq!(id(r"D:\Videos\movie [1080p].mkv"), None);
        assert_eq!(id(r"D:\Videos\movie.mkv"), None);
    }

    #[test]
    fn hash_prefix_and_url() {
        // sha256("dQw4w9WgXcQ") 開頭是 5f6b
        assert_eq!(hash_prefix("dQw4w9WgXcQ"), "5f6b");
        let u = query_url("dQw4w9WgXcQ");
        assert!(u.starts_with("https://sponsor.ajay.app/api/skipSegments/5f6b?categories=%5B%22sponsor%22"));
        assert!(!u.contains("dQw4w9WgXcQ"));
    }

    #[test]
    fn parses_only_this_video() {
        let json = r#"[
            {"videoID":"other000000","segments":[{"segment":[1,5],"category":"sponsor","actionType":"skip","videoDuration":100}]},
            {"videoID":"dQw4w9WgXcQ","segments":[
                {"segment":[60.5,90],"category":"sponsor","actionType":"skip","videoDuration":212.1},
                {"segment":[0,12],"category":"intro","actionType":"skip","videoDuration":0},
                {"segment":[30,30],"category":"poi_highlight","actionType":"poi","videoDuration":212.1},
                {"segment":[40,50],"category":"sponsor","actionType":"mute","videoDuration":212.1},
                {"segment":[0,0],"category":"sponsor","actionType":"full","videoDuration":212.1},
                {"segment":[5,5.1],"category":"sponsor","actionType":"skip","videoDuration":212.1},
                {"segment":[1,9],"category":"unknown","actionType":"skip"},
                {"segment":[1,9],"category":"chapter","actionType":"chapter"}
            ]}
        ]"#;
        let s = parse(json, "dQw4w9WgXcQ");
        assert_eq!(s.len(), 5);
        assert_eq!((s[0].start, s[0].cat, s[0].action), (0.0, "intro", Action::Skip));
        assert!(s.iter().any(|x| x.action == Action::Poi && x.start == 30.0));
        assert!(s.iter().any(|x| x.action == Action::Mute));
        assert!(s.iter().any(|x| x.action == Action::Full));
        let sp = s.iter().find(|x| x.start == 60.5).unwrap();
        assert!(sp.matches(212.9) && !sp.matches(240.0) && !sp.matches(0.0));
        assert!(s[0].matches(0.0));
        assert!(parse("not json", "dQw4w9WgXcQ").is_empty());
        assert!(parse("[]", "dQw4w9WgXcQ").is_empty());
    }
}
