//! 略過片段:YouTube 與 Bilibili 影片的贊助、開頭、結尾、非音樂片段等,資料來自社群維護的
//! SponsorBlock(sponsor.ajay.app)與 BilibiliSponsorBlock(bsbsb.top,介面相同)。
//!
//! 查詢時只送出影片 ID(YouTube 影片 ID / Bilibili BV 號)的 SHA-256 前 4 碼,伺服器回傳所有前綴相同的影片,
//! 再在本機挑出這一部:伺服器不知道正在看哪一部影片。
//! Bilibili 的分 P 影片每一 P 的片段不同(以 cid 區分):有片段時才向 Bilibili 查這一 P 的 cid。
//! 本機檔案的檔名如果是 yt-dlp 預設的「標題 [影片ID].副檔名」,也會查詢(長度要和資料相符才會略過)。

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const YT_API: &str = "https://sponsor.ajay.app/api/skipSegments/";
/// BilibiliSponsorBlock 的主伺服器與官方備援(另一個純 HTTP 的 IP 備援不使用)
const BILI_APIS: &[&str] = &["https://bsbsb.top/api/skipSegments/", "https://bsbsb.cc/api/skipSegments/"];
const BILI_PAGELIST: &str = "https://api.bilibili.com/x/player/pagelist?bvid=";

/// 片段類別:鍵值(API 用)、名稱、進度條顏色(SponsorBlock 的配色)、預設處理方式、YouTube 是否有這個類別
pub struct Cat {
    pub key: &'static str,
    pub label: &'static str,
    pub label_en: &'static str,
    pub color: (u8, u8, u8),
    pub default_mode: &'static str,
    pub yt: bool,
}

pub const CATS: &[Cat] = &[
    Cat { key: "sponsor", label: "贊助", label_en: "Sponsor", color: (0, 212, 0), default_mode: "auto", yt: true },
    Cat { key: "music_offtopic", label: "非音樂片段", label_en: "Non-music section", color: (255, 153, 0), default_mode: "auto", yt: true },
    Cat { key: "intro", label: "開頭", label_en: "Intro", color: (0, 255, 255), default_mode: "auto", yt: true },
    Cat { key: "outro", label: "結尾", label_en: "Outro", color: (2, 2, 237), default_mode: "auto", yt: true },
    Cat { key: "padding", label: "片尾空白(Bilibili)", label_en: "Ending padding (Bilibili)", color: (110, 110, 110), default_mode: "auto", yt: false },
    Cat { key: "selfpromo", label: "自我宣傳", label_en: "Self-promotion", color: (255, 255, 0), default_mode: "button", yt: true },
    Cat { key: "interaction", label: "要求訂閱 / 按讚", label_en: "Subscribe / like reminder", color: (204, 0, 255), default_mode: "button", yt: true },
    Cat { key: "preview", label: "預告 / 回顧", label_en: "Preview / recap", color: (0, 143, 214), default_mode: "mark", yt: true },
    Cat { key: "filler", label: "離題閒聊", label_en: "Off-topic filler", color: (115, 0, 255), default_mode: "off", yt: true },
    Cat { key: "jumpscare", label: "驚嚇畫面(Bilibili)", label_en: "Jump scare (Bilibili)", color: (220, 40, 40), default_mode: "mark", yt: false },
    Cat { key: "exclusive_access", label: "品牌合作", label_en: "Exclusive access", color: (0, 138, 92), default_mode: "mark", yt: true },
    Cat { key: "poi_highlight", label: "精華時間點", label_en: "Highlight", color: (255, 22, 132), default_mode: "mark", yt: true },
];

/// 處理方式:鍵值、名稱
pub const MODES: &[(&str, &str)] = &[("auto", "自動略過"), ("button", "顯示略過按鈕"), ("mark", "只在進度條標示"), ("off", "關閉")];
/// 精華時間點只是一個位置,不能略過
const POI_MODES: &[(&str, &str)] = &[("mark", "標示(Shift+G 跳到精華)"), ("off", "關閉")];
/// 只標示整部影片的類別
const FULL_MODES: &[(&str, &str)] = &[("mark", "整部影片是這類時提示"), ("off", "關閉")];
/// 只能靜音的類別
const MUTE_MODES: &[(&str, &str)] = &[("auto", "自動靜音"), ("mark", "只在進度條標示"), ("off", "關閉")];

/// 這個類別可以選的處理方式
pub fn modes(key: &str) -> &'static [(&'static str, &'static str)] {
    match key {
        "poi_highlight" => POI_MODES,
        "exclusive_access" => FULL_MODES,
        "jumpscare" => MUTE_MODES,
        _ => MODES,
    }
}

impl Cat {
    /// 目前介面語言的名稱
    pub fn name(&self) -> &'static str {
        if crate::i18n::en() {
            self.label_en
        } else {
            self.label
        }
    }
}

pub fn cat(key: &str) -> Option<&'static Cat> {
    CATS.iter().find(|c| c.key == key)
}

pub fn label(key: &str) -> &'static str {
    cat(key).map(|c| c.name().split('(').next().unwrap_or(c.name()).trim_end()).unwrap_or(t!("片段", "Segment"))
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

/// 要查詢片段的影片
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// YouTube 影片 ID
    Yt(String),
    /// Bilibili:BV 號、第幾 P(從 1 開始)
    Bili { bvid: String, page: u32 },
    /// Bilibili 短網址(b23.tv/代碼):查詢時才解析出 BV 號
    BiliShort { code: String, page: u32 },
}

impl Target {
    /// 快取的鍵值
    pub fn key(&self) -> String {
        match self {
            Target::Yt(id) => format!("yt:{id}"),
            Target::Bili { bvid, page } => format!("bili:{bvid}:{page}"),
            Target::BiliShort { code, page } => format!("b23:{code}:{page}"),
        }
    }
}

/// Bilibili BV 號:BV + 10 個英數字
pub fn valid_bvid(s: &str) -> bool {
    s.len() == 12 && s.starts_with("BV") && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// av 號 → BV 號(Bilibili 公開的對應演算法,不必連網;av 號網址的片段資料以 BV 號存放)
pub fn av_to_bv(aid: u64) -> Option<String> {
    const XOR: u64 = 23_442_827_791_579;
    const MAX_AID: u64 = 1 << 51;
    const TABLE: &[u8] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";
    const POS: [usize; 9] = [8, 7, 0, 5, 1, 3, 2, 4, 6];
    if aid == 0 || aid >= MAX_AID {
        return None;
    }
    let mut out = [0u8; 9];
    let mut t = (MAX_AID | aid) ^ XOR;
    for p in POS {
        out[p] = TABLE[(t % 58) as usize];
        t /= 58;
    }
    Some(format!("BV1{}", std::str::from_utf8(&out).ok()?))
}

/// 網址查詢字串裡的 p=N(分 P;沒有或不合法 = 1)
fn page_of(query: &str) -> u32 {
    query.split('&').find_map(|kv| kv.strip_prefix("p=")).and_then(|v| v.parse::<u32>().ok()).filter(|p| (1..=10_000).contains(p)).unwrap_or(1)
}

/// 播放的路徑 → 要查詢的影片(YouTube / Bilibili 網址,或 yt-dlp 下載的「標題 [ID].mkv」)
pub fn target(path: &Path) -> Option<Target> {
    let s = path.to_str()?;
    let yt = |id: &str| crate::ytlist::valid_video_id(id).then(|| Target::Yt(id.to_string()));
    if let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        let (host, rest) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.to_ascii_lowercase();
        let rest = rest.split('#').next().unwrap_or("");
        let (p, query) = rest.split_once('?').unwrap_or((rest, ""));
        let p = p.trim_end_matches('/');
        match host.as_str() {
            "youtu.be" => return yt(p),
            "www.youtube.com" | "youtube.com" | "m.youtube.com" | "music.youtube.com" | "www.youtube-nocookie.com" | "youtube-nocookie.com" => {
                if p == "watch" {
                    return query.split('&').find_map(|kv| kv.strip_prefix("v=")).and_then(yt);
                }
                return ["shorts/", "live/", "embed/", "v/"].iter().find_map(|pre| p.strip_prefix(pre)).and_then(yt);
            }
            "www.bilibili.com" | "bilibili.com" | "m.bilibili.com" => {
                let id = p.strip_prefix("video/")?;
                let page = page_of(query);
                if valid_bvid(id) {
                    return Some(Target::Bili { bvid: id.to_string(), page });
                }
                let aid = id.strip_prefix("av").or_else(|| id.strip_prefix("AV"))?.parse::<u64>().ok()?;
                return Some(Target::Bili { bvid: av_to_bv(aid)?, page });
            }
            "b23.tv" => {
                let page = page_of(query);
                if valid_bvid(p) {
                    return Some(Target::Bili { bvid: p.to_string(), page });
                }
                let ok = (1..=16).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric());
                return ok.then(|| Target::BiliShort { code: p.to_string(), page });
            }
            _ => return None,
        }
    }
    // 本機檔案:yt-dlp 預設檔名「標題 [影片ID].副檔名」;Bilibili 分 P 是 [BV號_p2]
    let stem = path.file_stem()?.to_str()?;
    let inner = stem.strip_suffix(']')?;
    let id = &inner[inner.rfind('[')? + 1..];
    let (bv, page) = match id.split_once("_p") {
        Some((bv, n)) => (bv, n.parse::<u32>().ok().filter(|p| (1..=10_000).contains(p))?),
        None => (id, 1),
    };
    if valid_bvid(bv) {
        return Some(Target::Bili { bvid: bv.to_string(), page });
    }
    yt(id)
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
    let cats = format!("[{}]", CATS.iter().filter(|c| c.yt).map(|c| format!("\"{}\"", c.key)).collect::<Vec<_>>().join(","));
    let actions = r#"["skip","mute","full","poi"]"#;
    format!("{YT_API}{}?categories={}&actionTypes={}", hash_prefix(id), url_encode(&cats), url_encode(actions))
}

/// API 回應(前綴相同的所有影片)→ 這部影片的片段與所屬的 cid(Bilibili 分 P;YouTube 沒有),依開始時間排序
fn parse_with_cid(json: &str, id: &str) -> Vec<(Option<String>, Segment)> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let Some(video) = v.as_array().and_then(|a| a.iter().find(|e| e.get("videoID").and_then(Value::as_str) == Some(id))) else {
        return Vec::new();
    };
    let mut out: Vec<(Option<String>, Segment)> = video
        .get("segments")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .take(500)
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
            let cid = match s.get("cid") {
                Some(Value::String(c)) if !c.is_empty() => Some(c.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            };
            (valid && len_ok).then_some((cid, Segment { start, end, cat, action, video_dur }))
        })
        .collect();
    out.sort_by(|a, b| a.1.start.total_cmp(&b.1.start));
    out
}

/// API 回應 → 這部影片的片段(不分 cid)
pub fn parse(json: &str, id: &str) -> Vec<Segment> {
    parse_with_cid(json, id).into_iter().map(|(_, s)| s).collect()
}

/// 只留這一 P 的片段。沒有 cid 的片段只在影片只有一 P 時採用
fn pick_page(segs: Vec<(Option<String>, Segment)>, cid: &str, single_page: bool) -> Vec<Segment> {
    segs.into_iter().filter(|(c, _)| c.as_deref().map(|c| c == cid).unwrap_or(single_page)).map(|(_, s)| s).collect()
}

fn agent(redirects: bool) -> ureq::Agent {
    let mut cfg = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false);
    if !redirects {
        cfg = cfg.max_redirects(0);
    }
    cfg.build().into()
}

/// GET:200 → 內容;404 → None(沒有資料);其他 → 錯誤
fn get_text(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Option<String>, String> {
    let mut r = agent.get(url).call().map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        200 => r.body_mut().with_config().limit(limit).read_to_string().map(Some).map_err(|e| e.to_string()),
        404 => Ok(None),
        s => Err(format!("HTTP {s}")),
    }
}

fn fetch_yt(id: &str) -> Result<Vec<Segment>, String> {
    // 404:前綴相同的影片都沒有片段
    Ok(get_text(&agent(true), &query_url(id), 4 << 20)?.map(|b| parse(&b, id)).unwrap_or_default())
}

/// b23.tv 短網址 → BV 號與分 P(只看轉址目標,不下載頁面)
fn resolve_short(code: &str) -> Result<(String, u32), String> {
    let r = agent(false).get(&format!("https://b23.tv/{code}")).call().map_err(|e| e.to_string())?;
    let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).ok_or_else(|| tf!("b23.tv 沒有轉址(HTTP {})", "b23.tv didn't redirect (HTTP {})", r.status().as_u16()))?;
    match target(Path::new(loc)) {
        Some(Target::Bili { bvid, page }) => Ok((bvid, page)),
        _ => Err(t!("b23.tv 轉到的不是 Bilibili 影片", "b23.tv doesn't point to a Bilibili video").into()),
    }
}

/// 這部影片各 P 的 cid(Bilibili 公開 API,不需登入)→ (第 page P 的 cid, 總共幾 P)
fn page_cid(bvid: &str, page: u32) -> Result<(String, usize), String> {
    let body = get_text(&agent(true), &format!("{BILI_PAGELIST}{bvid}"), 1 << 20)?.ok_or(t!("Bilibili 找不到這部影片", "Bilibili can't find this video"))?;
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let pages = v.get("data").and_then(Value::as_array).ok_or_else(|| tf!("Bilibili 回應錯誤({})", "Bilibili returned an error ({})", v.get("code").and_then(Value::as_i64).unwrap_or(0)))?;
    let cid = pages
        .iter()
        .find(|p| p.get("page").and_then(Value::as_u64) == Some(page as u64))
        .and_then(|p| p.get("cid").and_then(Value::as_u64))
        .ok_or_else(|| tf!("這部影片沒有第 {page} P", "This video has no part {page}"))?;
    Ok((cid.to_string(), pages.len()))
}

fn fetch_bili(bvid: &str, page: u32) -> Result<Vec<Segment>, String> {
    // 主伺服器連不上或出錯時改用備援
    let mut body = Err(String::new());
    for api in BILI_APIS {
        body = get_text(&agent(true), &format!("{api}{}", hash_prefix(bvid)), 4 << 20);
        if body.is_ok() {
            break;
        }
    }
    let Some(body) = body? else { return Ok(Vec::new()) };
    let segs = parse_with_cid(&body, bvid);
    // 大部分影片沒有片段:有片段時才向 Bilibili 查這一 P 的 cid
    if segs.is_empty() {
        return Ok(Vec::new());
    }
    let (cid, pages) = page_cid(bvid, page)?;
    Ok(pick_page(segs, &cid, pages == 1))
}

/// 查詢片段(背景執行緒用;會等網路)
pub fn fetch(t: &Target) -> Result<Vec<Segment>, String> {
    match t {
        Target::Yt(id) => fetch_yt(id),
        Target::Bili { bvid, page } => fetch_bili(bvid, *page),
        Target::BiliShort { code, page } => {
            let (bvid, p) = resolve_short(code)?;
            fetch_bili(&bvid, if *page > 1 { *page } else { p })
        }
    }
}

/// 播放器裡的略過片段狀態
pub struct State {
    tx: Sender<(String, Result<Vec<Segment>, String>)>,
    rx: Receiver<(String, Result<Vec<Segment>, String>)>,
    cache: HashMap<String, Arc<Vec<Segment>>>,
    pending: HashSet<String>,
    /// 目前這部的快取鍵值(Target::key)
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

    /// 換一部影片(不是 YouTube / Bilibili 影片 = 沒有片段)
    pub fn set_current(&mut self, t: Option<&Target>) {
        self.cur = t.map(Target::key);
        self.done.clear();
        self.undo = None;
        self.full_shown = false;
    }

    /// 目前這部的片段(還沒查到 / 沒有 = None)
    pub fn current(&self) -> Option<Arc<Vec<Segment>>> {
        self.cache.get(self.cur.as_ref()?).cloned()
    }

    /// 背景查詢(已有結果或正在查就不重複)
    pub fn request(&mut self, t: &Target, wake: Arc<dyn Fn() + Send + Sync>) {
        let key = t.key();
        if self.cache.contains_key(&key) || !self.pending.insert(key.clone()) {
            return;
        }
        let tx = self.tx.clone();
        let t = t.clone();
        let _ = std::thread::Builder::new().name("sponsorblock".into()).spawn(move || {
            let res = fetch(&t);
            crate::dbg_t(&format!("sponsorblock {key}: {:?}", res.as_ref().map(Vec::len)));
            let _ = tx.send((key, res));
            wake();
        });
    }

    /// 取回背景查詢的結果
    pub fn poll(&mut self) {
        while let Ok((key, res)) = self.rx.try_recv() {
            self.pending.remove(&key);
            // 查詢失敗不記住:下次開這部再查
            if let Ok(list) = res {
                if self.cache.len() >= 200 {
                    let cur = self.cur.clone();
                    self.cache.retain(|k, _| Some(k) == cur.as_ref());
                }
                self.cache.insert(key, Arc::new(list));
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
        let t = if self.settings.sponsor_enabled { target(path) } else { None };
        if let Some(t) = &t {
            self.sb.request(t, self.wake.clone());
        }
        self.sb.set_current(t.as_ref());
    }

    /// 每秒:預先查詢清單的下一部
    pub(crate) fn sponsor_prefetch_next(&mut self) {
        if !self.settings.sponsor_enabled {
            return;
        }
        if let Some(t) = self.next_index().and_then(|i| self.playlist.get(i)).and_then(|p| target(p)) {
            self.sb.request(&t, self.wake.clone());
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
                self.osd(tf!("這部影片整部是:{}", "This whole video is: {}", label(s.cat)));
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
            self.osd(tf!("已略過:{}(G 復原)", "Skipped: {} (G to undo)", label(cat)));
        } else {
            self.sb.undo = None;
            self.osd(tf!("已略過:{}", "Skipped: {}", label(cat)));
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
                self.osd(tf!("已復原:回到{}開頭", "Undone: back to the start of {}", label(cat)));
                return;
            }
        }
        if self.sponsor_segments().is_some() {
            self.osd(t!("目前沒有可略過的片段", "No segment to skip right now"));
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
                self.osd(t!("跳到精華", "Jumped to the highlight"));
            }
            None => self.osd(t!("這部影片沒有精華時間點", "This video has no highlight")),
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
        use eframe::egui::{Align2, Area, Button, CornerRadius, Id, Order, Pos2, RichText, Stroke};
        let Some((i, cat)) = self.sponsor_button() else { return };
        let th = crate::theme::theme(ctx);
        let p = th.palette;
        let vr = self.vrect;
        let bottom = if self.ctrl_rect.is_positive() { self.ctrl_rect.top().min(vr.bottom()) } else { vr.bottom() };
        let mut clicked = false;
        Area::new(Id::unique("sponsor_skip"))
            .order(Order::Foreground)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(Pos2::new(vr.right() - 16.0, bottom - 16.0))
            .show(ctx, |ui| {
                let b = Button::new(RichText::new(tf!("略過{}  ▶   (G)", "Skip {}  ▶   (G)", label(cat))).size(th.type_scale[2]).color(p.overlay_text))
                    .fill(p.overlay_scrim)
                    .stroke(Stroke::new(1.0, p.accent))
                    .corner_radius(CornerRadius::same(th.radius.md));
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
        match target(&PathBuf::from(s)) {
            Some(Target::Yt(id)) => Some(id),
            _ => None,
        }
    }

    fn bili(s: &str) -> Option<Target> {
        target(&PathBuf::from(s)).filter(|t| !matches!(t, Target::Yt(_)))
    }

    fn bv(id: &str, page: u32) -> Option<Target> {
        Some(Target::Bili { bvid: id.into(), page })
    }

    #[test]
    fn extracts_bilibili_targets() {
        assert_eq!(bili("https://www.bilibili.com/video/BV1GJ411x7h7"), bv("BV1GJ411x7h7", 1));
        assert_eq!(bili("https://www.bilibili.com/video/BV1kc8gztE2W/?p=3&spm_id_from=x"), bv("BV1kc8gztE2W", 3));
        assert_eq!(bili("https://m.bilibili.com/video/BV1GJ411x7h7?p=0"), bv("BV1GJ411x7h7", 1));
        assert_eq!(bili("https://www.bilibili.com/video/av80433022"), bv("BV1GJ411x7h7", 1));
        assert_eq!(bili("https://b23.tv/BV1GJ411x7h7"), bv("BV1GJ411x7h7", 1));
        assert_eq!(bili("https://b23.tv/AbC123x"), Some(Target::BiliShort { code: "AbC123x".into(), page: 1 }));
        assert_eq!(bili(r"D:\Videos\標題 [BV1kc8gztE2W_p2].mp4"), bv("BV1kc8gztE2W", 2));
        assert_eq!(bili(r"D:\Videos\標題 [BV1GJ411x7h7].mp4"), bv("BV1GJ411x7h7", 1));
        assert_eq!(bili("https://www.bilibili.com/bangumi/play/ep123"), None);
        assert_eq!(bili("https://www.bilibili.com/video/BV1GJ4"), None);
        assert_eq!(bili("https://b23.tv/a/b"), None);
        assert_eq!(bili("https://evil.example/video/BV1GJ411x7h7"), None);
    }

    #[test]
    fn av_to_bv_matches_bilibili() {
        assert_eq!(av_to_bv(80433022).as_deref(), Some("BV1GJ411x7h7"));
        assert_eq!(av_to_bv(170001).as_deref(), Some("BV17x411w7KC"));
        assert_eq!(av_to_bv(0), None);
    }

    #[test]
    fn picks_segments_of_this_page() {
        // 實際資料(BV1kc8gztE2W):每一 P 長度相近,片尾位置不同,只能靠 cid 區分
        let json = r#"[{"videoID":"BV1kc8gztE2W","segments":[
            {"cid":"31318804260","category":"outro","actionType":"skip","segment":[1319.542,1409.292],"videoDuration":1796.705},
            {"cid":"31318870495","category":"outro","actionType":"skip","segment":[1322.083,1411.542],"videoDuration":1798.678},
            {"cid":31318870495,"category":"padding","actionType":"skip","segment":[1421.542,1798.678],"videoDuration":1798.678},
            {"category":"jumpscare","actionType":"mute","segment":[10,12],"videoDuration":1798.678}
        ]}]"#;
        let all = parse_with_cid(json, "BV1kc8gztE2W");
        assert_eq!(all.len(), 4);
        let p2 = pick_page(all.clone(), "31318870495", false);
        assert_eq!(p2.iter().map(|s| (s.cat, s.start)).collect::<Vec<_>>(), vec![("outro", 1322.083), ("padding", 1421.542)]);
        let p1 = pick_page(all.clone(), "31318804260", false);
        assert_eq!(p1.len(), 1);
        // 沒有 cid 的片段只在只有一 P 時採用
        assert_eq!(pick_page(all, "31318804260", true).len(), 2);
    }

    #[test]
    fn category_modes() {
        assert!(modes("sponsor").iter().any(|(m, _)| *m == "button"));
        assert!(!modes("jumpscare").iter().any(|(m, _)| *m == "button"));
        assert_eq!(modes("exclusive_access")[0].0, "mark");
        for c in CATS {
            assert!(modes(c.key).iter().any(|(m, _)| *m == c.default_mode), "{}", c.key);
        }
        assert_eq!(label("padding"), "片尾空白");
        assert!(!query_url("dQw4w9WgXcQ").contains("padding"));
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
