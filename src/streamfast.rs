//! 純 Rust 快速直連串流解析(YouTube / YouTube Music Innertube + Bilibili `__playinfo__`)。
//!
//! 取代冷啟動 `yt-dlp` + Python + Deno(約 2~2.5 秒)的常見單部影片路徑:
//! - YouTube / YouTube Music:透過持久 Keep-Alive 連線池直連 `youtubei/v1/player`(`ANDROID_VR` 用戶端),
//!   單次請求直接取得直連影音串流(免 JS 解密簽章)、字幕軌與標題,實測約 200~550 ms。
//! - Bilibili:單次 GET 影片頁面擷取內嵌 `window.__playinfo__`(約 450 ms),或直接讀取瀏覽器擴充功能
//!   在影片頁交接的已登入 `__playinfo__`(0 ms,經嚴格 CDN 白名單驗證)。
//! - 任何不支援(直播、年齡 / 會員限制、網站改版)或逾時(4 秒)都回傳 `None`,呼叫端無縫退回原本的 `ytdl_hook`。

use crate::features::{lavf_opts, mpv_escape, YT_SUB_LANGS};
use crate::netstat::TierBitrates;
use crate::ytdirect::{Direct, SubTrack, REQUEST_SIZE};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CACHE_CAP: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(180);
const BAD_TTL: Duration = Duration::from_secs(300);
const HANDOFF_TTL: Duration = Duration::from_secs(30);
const MAX_BODY: u64 = 8 * 1024 * 1024;
const MAX_HANDOFF_BYTES: u64 = 256 * 1024;

const YT_VISION_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const BILI_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const YT_SESSION_TTL: Duration = Duration::from_secs(20 * 60);

/// Bilibili 允許的串流 CDN 網域白名單(驗證瀏覽器交接與 HTML 擷取的串流網址)
const BILI_CDN_SUFFIXES: &[&str] = &[
    ".bilivideo.com",
    ".bilivideo.cn",
    ".bilivideo.net",
    ".hdslb.com",
    ".szbdyd.com",
];

#[derive(Clone, Debug)]
pub struct Resolved {
    pub direct: Direct,
    pub bitrates: Option<TierBitrates>,
}

pub struct AsyncResult {
    pub gen: u64,
    pub path: PathBuf,
    pub resolved: Option<Resolved>,
    pub ms: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    url: String,
    quality: String,
    avoid_av1: bool,
}

enum Slot {
    Pending,
    Ready(Option<Resolved>, Instant),
}

struct CacheState {
    slots: HashMap<CacheKey, Slot>,
    order: VecDeque<CacheKey>,
    bad: HashMap<String, Instant>,
}

impl CacheState {
    fn new() -> Self {
        Self { slots: HashMap::new(), order: VecDeque::new(), bad: HashMap::new() }
    }
    fn is_bad(&mut self, url: &str) -> bool {
        if let Some(&t) = self.bad.get(url) {
            if t.elapsed() < BAD_TTL {
                return true;
            }
            self.bad.remove(url);
        }
        false
    }
    fn put(&mut self, key: CacheKey, val: Option<Resolved>) {
        self.slots.insert(key.clone(), Slot::Ready(val, Instant::now()));
        self.order.retain(|k| k != &key);
        self.order.push_back(key);
        while self.order.len() > CACHE_CAP {
            if let Some(old) = self.order.pop_front() {
                self.slots.remove(&old);
            }
        }
    }
}

static CACHE: OnceLock<(Mutex<CacheState>, Condvar)> = OnceLock::new();

fn cache() -> &'static (Mutex<CacheState>, Condvar) {
    CACHE.get_or_init(|| (Mutex::new(CacheState::new()), Condvar::new()))
}

/// 確保 `Slot::Pending` 在執行緒提前退出、panic 或 spawn 失敗時自動清除並喚醒等待者
struct PendingGuard<'a> {
    cache: &'a (Mutex<CacheState>, Condvar),
    key: Option<CacheKey>,
}

impl<'a> PendingGuard<'a> {
    fn new(cache: &'a (Mutex<CacheState>, Condvar), key: CacheKey) -> Self {
        Self { cache, key: Some(key) }
    }
    fn finish(mut self, val: Option<Resolved>) {
        if let Some(key) = self.key.take() {
            if let Ok(mut g) = self.cache.0.lock() {
                g.put(key, val);
                self.cache.1.notify_all();
            }
        }
    }
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if let Ok(mut g) = self.cache.0.lock() {
                if matches!(g.slots.get(&key), Some(Slot::Pending)) {
                    g.slots.remove(&key);
                }
                self.cache.1.notify_all();
            }
        }
    }
}

/// 持久 Keep-Alive HTTP 連線池(重複開影片 / 切換清單曲目省下 DNS + TCP + TLS 握手)
fn fast_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        crate::util::http()
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .into()
    })
}

/// 支援快速直連解析的目標
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastTarget {
    YouTube(String),
    Bilibili { bvid: String, page: u32 },
}

/// 判斷網址是否適用快速直連解析(排除 YouTube 播放清單網址:清單走 ytlist 匯入)
pub fn parse_target(url: &str) -> Option<FastTarget> {
    let s = url.trim();
    if crate::ytlist::parse_url(s).is_some() {
        return None;
    }
    match crate::sponsor::target(Path::new(s))? {
        crate::sponsor::Target::Yt(id) => Some(FastTarget::YouTube(id)),
        crate::sponsor::Target::Bili { bvid, page } => Some(FastTarget::Bilibili { bvid, page }),
        crate::sponsor::Target::BiliShort { .. } => None,
    }
}

/// 標記這個網址的直連結果失效(開檔失敗或假 EOF 時呼叫,退回 yt-dlp)
pub fn mark_bad(path: &Path) {
    let url = path.to_string_lossy().into_owned();
    let (mu, _) = cache();
    if let Ok(mut g) = mu.lock() {
        g.bad.insert(url.clone(), Instant::now());
        g.slots.retain(|k, _| k.url != url);
        g.order.retain(|k| k.url != url);
    }
}

/// 立刻查詢快取是否已經有可用的解析結果(不阻塞)
pub fn peek_ready(path: &Path, quality: &str, avoid_av1: bool) -> Option<Resolved> {
    let url = path.to_string_lossy().into_owned();
    let key = CacheKey { url: url.clone(), quality: quality.to_string(), avoid_av1 };
    let (mu, _) = cache();
    let mut g = mu.lock().ok()?;
    if g.is_bad(&url) {
        return None;
    }
    match g.slots.get(&key) {
        Some(Slot::Ready(Some(r), at)) if at.elapsed() < CACHE_TTL => Some(r.clone()),
        _ => None,
    }
}

/// 觸發背景預解析(冷啟動並行、瀏覽器右鍵預解析)。已有快取或正在解析中就不重複發請求。
pub fn spawn_prefetch(path: PathBuf, quality: String, avoid_av1: bool, bili_cookies: Option<crate::features::Cookies>) {
    let url = path.to_string_lossy().into_owned();
    let Some(target) = parse_target(&url) else { return };
    let key = CacheKey { url: url.clone(), quality: quality.clone(), avoid_av1 };
    let cache = cache();
    let guard = {
        let Ok(mut g) = cache.0.lock() else { return };
        if g.is_bad(&url) {
            return;
        }
        match g.slots.get(&key) {
            Some(Slot::Pending) => return,
            Some(Slot::Ready(_, at)) if at.elapsed() < CACHE_TTL => return,
            _ => {}
        }
        g.slots.insert(key.clone(), Slot::Pending);
        PendingGuard::new(cache, key)
    };
    let _ = std::thread::Builder::new().name("streamfast".into()).spawn(move || {
        let t0 = Instant::now();
        let res = resolve_uncached(&url, &target, &quality, avoid_av1, bili_cookies.as_ref());
        crate::dbg_t(&format!(
            "streamfast prefetch done: ok={} in {:.0} ms ({})",
            res.is_some(),
            t0.elapsed().as_secs_f64() * 1000.0,
            url
        ));
        guard.finish(res);
    });
}

/// 非同步解析(供 `loadfile` 使用):若預解析已在進行中則直接等待該結果,不重複發請求;完成後透過 `tx` + `wake` 通知主迴圈。
pub fn spawn_resolve(
    gen: u64,
    path: PathBuf,
    quality: String,
    avoid_av1: bool,
    bili_cookies: Option<crate::features::Cookies>,
    tx: Sender<AsyncResult>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> bool {
    let url = path.to_string_lossy().into_owned();
    let Some(target) = parse_target(&url) else { return false };
    {
        let (mu, _) = cache();
        if let Ok(mut g) = mu.lock() {
            if g.is_bad(&url) {
                return false;
            }
        }
    }
    let _ = std::thread::Builder::new().name("streamfast-open".into()).spawn(move || {
        let t0 = Instant::now();
        let key = CacheKey { url: url.clone(), quality: quality.clone(), avoid_av1 };
        let cache = cache();
        let (mu, cvar) = cache;
        let mut pending = None;
        let cached = {
            let Ok(mut g) = mu.lock() else {
                let _ = tx.send(AsyncResult { gen, path, resolved: None, ms: 0.0 });
                wake();
                return;
            };
            loop {
                match g.slots.get(&key) {
                    Some(Slot::Pending) => {
                        let Ok((ng, wr)) = cvar.wait_timeout(g, Duration::from_secs(5)) else { break None };
                        g = ng;
                        if wr.timed_out() {
                            break None;
                        }
                    }
                    Some(Slot::Ready(v, at)) if at.elapsed() < CACHE_TTL => break Some(v.clone()),
                    _ => {
                        g.slots.insert(key.clone(), Slot::Pending);
                        pending = Some(PendingGuard::new(cache, key.clone()));
                        break None;
                    }
                }
            }
        };
        let resolved = if let Some(guard) = pending {
            let r = resolve_uncached(&url, &target, &quality, avoid_av1, bili_cookies.as_ref());
            guard.finish(r.clone());
            r
        } else {
            cached.flatten()
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = tx.send(AsyncResult { gen, path, resolved, ms });
        wake();
    });
    true
}

fn resolve_uncached(url: &str, target: &FastTarget, quality: &str, avoid_av1: bool, bili_cookies: Option<&crate::features::Cookies>) -> Option<Resolved> {
    match target {
        FastTarget::YouTube(id) => resolve_youtube(id, quality, avoid_av1),
        FastTarget::Bilibili { bvid, page } => resolve_bilibili(url, bvid, *page, quality, avoid_av1, bili_cookies),
    }
}

// ---------------------------------------------------------------------------
// YouTube / YouTube Music Innertube (VISIONOS 1.02 + 匿名工作階段 Cookie / Visitor-Id 快取)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct YtSession {
    cookie: String,
    visitor: String,
    at: Instant,
}

static YT_SESSION: OnceLock<Mutex<Option<YtSession>>> = OnceLock::new();

fn yt_session_file() -> Option<PathBuf> {
    Some(crate::ytlist::prefetch_dir()?.join("yt-session.json"))
}

fn load_disk_yt_session() -> Option<YtSession> {
    let p = yt_session_file()?;
    let age = p.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    if age >= YT_SESSION_TTL {
        return None;
    }
    let v: Value = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
    if v.get("v").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    let cookie = s(&v, "cookie").to_string();
    let visitor = s(&v, "visitor").to_string();
    if cookie.is_empty() || visitor.is_empty() {
        return None;
    }
    Some(YtSession { cookie, visitor, at: Instant::now() - age })
}

fn save_disk_yt_session(sess: &YtSession) {
    if let Some(p) = yt_session_file() {
        if let Ok(bytes) = serde_json::to_vec(&json!({ "v": 2, "cookie": sess.cookie, "visitor": sess.visitor })) {
            let _ = std::fs::write(p, bytes);
        }
    }
}

fn invalidate_yt_session() {
    if let Some(mu) = YT_SESSION.get() {
        if let Ok(mut g) = mu.lock() {
            *g = None;
        }
    }
    if let Some(p) = yt_session_file() {
        let _ = std::fs::remove_file(p);
    }
}

/// 1 位元組快速探測音訊串流（約 25 ms）：攔截 YouTube 實驗分桶(如 fexp=52227522)在 >1 MB 區段回傳 HTTP 403，
/// 避免把無聲串流交給 mpv 導致開播後 2.5 秒觸發斷線重連。
fn probe_audio_stream_ok(url: &str, clen: Option<u64>) -> bool {
    let range = match clen {
        Some(n) if n > 1_048_576 => "bytes=1048576-1048576",
        _ => "bytes=0-0",
    };
    let Ok(resp) = fast_agent()
        .get(url)
        .header("User-Agent", YT_VISION_UA)
        .header("Range", range)
        .call()
    else {
        return false;
    };
    matches!(resp.status().as_u16(), 200 | 206)
}

fn fetch_yt_session(seed_video_id: &str) -> Option<YtSession> {
    let url = format!("https://www.youtube.com/watch?v={seed_video_id}&bpctr=9999999999&has_verified=1");
    let mut resp = fast_agent()
        .get(&url)
        .header("User-Agent", BILI_UA)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-us,en;q=0.5")
        .header("Cookie", "PREF=hl=en&tz=UTC; SOCS=CAI")
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let mut pairs = vec!["PREF=hl=en&tz=UTC".to_string(), "SOCS=CAI".to_string()];
    for val in resp.headers().get_all("set-cookie") {
        if let Ok(raw) = val.to_str() {
            if let Some(kv) = raw.split(';').next().map(str::trim) {
                if kv.contains('=') && !kv.contains('\r') && !kv.contains('\n') {
                    pairs.push(kv.to_string());
                }
            }
        }
    }
    let bytes = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().ok()?;
    let html = String::from_utf8_lossy(&bytes);
    let marker = "\"VISITOR_DATA\":\"";
    let start = html.find(marker)? + marker.len();
    let rest = html.get(start..)?;
    let end = rest.find('"')?;
    let visitor = rest.get(..end)?.to_string();
    if visitor.is_empty() || visitor.len() > 1024 {
        return None;
    }
    let sess = YtSession { cookie: pairs.join("; "), visitor, at: Instant::now() };
    save_disk_yt_session(&sess);
    Some(sess)
}

fn get_yt_session(seed_video_id: &str, force_refresh: bool) -> Option<YtSession> {
    let mu = YT_SESSION.get_or_init(|| Mutex::new(None));
    if !force_refresh {
        if let Ok(mut g) = mu.lock() {
            if let Some(s) = g.as_ref() {
                if s.at.elapsed() < YT_SESSION_TTL {
                    return Some(s.clone());
                }
            }
            if let Some(s) = load_disk_yt_session() {
                *g = Some(s.clone());
                return Some(s);
            }
        }
    }
    let fresh = fetch_yt_session(seed_video_id)?;
    if let Ok(mut g) = mu.lock() {
        *g = Some(fresh.clone());
    }
    Some(fresh)
}

fn resolve_youtube(id: &str, quality: &str, avoid_av1: bool) -> Option<Resolved> {
    let body = json!({
        "videoId": id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": {
            "client": {
                "clientName": "VISIONOS",
                "clientVersion": "1.02",
                "deviceMake": "Apple",
                "deviceModel": "RealityDevice17,1",
                "userAgent": YT_VISION_UA,
                "osName": "visionOS",
                "osVersion": "26.5.23O471",
                "hl": "zh-TW"
            }
        }
    });
    for refresh in [false, true] {
        let sess = get_yt_session(id, refresh)?;
        let Ok(mut resp) = fast_agent()
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", YT_VISION_UA)
            .header("Content-Type", "application/json")
            .header("X-Youtube-Client-Name", "101")
            .header("X-Youtube-Client-Version", "1.02")
            .header("X-Goog-Visitor-Id", &sess.visitor)
            .header("Origin", "https://www.youtube.com")
            .header("Cookie", &sess.cookie)
            .send_json(&body)
        else {
            continue;
        };
        if resp.status().as_u16() != 200 {
            continue;
        }
        let Ok(bytes) = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec() else { continue };
        if let Some((res, audio_url, audio_clen)) = build_youtube_direct_inner(&bytes, quality, avoid_av1, YT_VISION_UA) {
            if probe_audio_stream_ok(&audio_url, audio_clen) {
                return Some(res);
            }
            crate::dbg_t(&format!("streamfast yt audio probe 403 (refresh={refresh}), refreshing yt-session"));
            invalidate_yt_session();
        }
        // 若剛刷新完仍失敗(例如真正的年齡限制或實驗分桶持續回 403),退回 yt-dlp
        if refresh {
            break;
        }
    }
    None
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn quality_cap(q: &str) -> Option<i64> {
    match q {
        "best" | "audio" => None,
        other => other.parse::<i64>().ok(),
    }
}

fn mime_codec(mime: &str) -> &str {
    let Some(i) = mime.find("codecs=\"") else { return "" };
    let rest = &mime[i + 8..];
    rest.split('"').next().unwrap_or("")
}

fn valid_https_url(u: &str) -> bool {
    u.starts_with("https://") && u.len() < 16_384 && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn clean_tag(t: &str, max: usize) -> String {
    t.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// 解析 YouTube Innertube `player` 回應並組出 `Direct`（純函式，方便單元測試）
#[cfg(test)]
pub fn build_youtube_direct(json_bytes: &[u8], quality: &str, avoid_av1: bool, ua: &str) -> Option<Resolved> {
    build_youtube_direct_inner(json_bytes, quality, avoid_av1, ua).map(|(r, _, _)| r)
}

fn build_youtube_direct_inner(json_bytes: &[u8], quality: &str, avoid_av1: bool, ua: &str) -> Option<(Resolved, String, Option<u64>)> {
    let v: Value = serde_json::from_slice(json_bytes).ok()?;
    if s(v.get("playabilityStatus")?, "status") != "OK" {
        return None;
    }
    let details = v.get("videoDetails")?;
    if details.get("isLiveContent").and_then(Value::as_bool).unwrap_or(false)
        || details.get("isLive").and_then(Value::as_bool).unwrap_or(false)
    {
        return None;
    }
    let duration = s(details, "lengthSeconds").parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0);
    let adaptive = v.get("streamingData")?.get("adaptiveFormats")?.as_array()?;

    let mut videos: Vec<(&Value, i64, i64, bool)> = Vec::new(); // (fmt, height, bitrate, is_av1)
    let mut audios: Vec<(&Value, i64, bool, bool)> = Vec::new(); // (fmt, bitrate, is_default, is_drc)
    for fmt in adaptive {
        let u = s(fmt, "url");
        if !valid_https_url(u) {
            continue;
        }
        let mime = s(fmt, "mimeType");
        let bitrate = fmt.get("bitrate").and_then(Value::as_i64).unwrap_or(0);
        let codec = mime_codec(mime);
        if mime.starts_with("video/") {
            let h = fmt.get("height").and_then(Value::as_i64).unwrap_or(0);
            if h > 0 {
                videos.push((fmt, h, bitrate, codec.starts_with("av01")));
            }
        } else if mime.starts_with("audio/") {
            let track = fmt.get("audioTrack");
            let is_default = track.and_then(|t| t.get("audioIsDefault")).and_then(Value::as_bool).unwrap_or(true);
            let is_drc = fmt.get("isDrc").and_then(Value::as_bool).unwrap_or(false);
            audios.push((fmt, bitrate, is_default, is_drc));
        }
    }

    // 挑選最佳音軌:優先預設音軌、非 DRC、高碼率
    let pick_audio = |prefer_default: bool, skip_drc: bool| {
        audios
            .iter()
            .filter(|(_, _, def, drc)| (!prefer_default || *def) && (!skip_drc || !*drc))
            .max_by_key(|(_, br, _, _)| *br)
            .map(|(f, _, _, _)| *f)
    };
    let best_audio = pick_audio(true, true).or_else(|| pick_audio(true, false)).or_else(|| pick_audio(false, false))?;

    // 挑選最佳視訊軌(純音訊模式不選視訊)
    let best_video = if quality == "audio" {
        None
    } else {
        let cap = quality_cap(quality);
        let pick_video = |skip_av1: bool, use_cap: bool| {
            videos
                .iter()
                .filter(|(_, h, _, av1)| (!skip_av1 || !*av1) && (!use_cap || cap.is_none_or(|c| *h <= c)))
                .max_by_key(|(_, h, br, _)| (*h, *br))
                .map(|(f, _, _, _)| *f)
        };
        pick_video(avoid_av1, true)
            .or_else(|| pick_video(false, true))
            .or_else(|| pick_video(avoid_av1, false))
            .or_else(|| pick_video(false, false))
    };

    if quality != "audio" && best_video.is_none() {
        return None;
    }

    let mut parts = Vec::new();
    if let Some(vf) = best_video {
        parts.push(innertube_edl_stream(vf, true, duration));
    }
    parts.push(innertube_edl_stream(best_audio, false, duration));

    let title = clean_tag(s(details, "title"), 300);
    let author = clean_tag(s(details, "author"), 200);
    let mut tags = Vec::new();
    if !title.is_empty() {
        tags.push(format!("title={}", mpv_escape(&title)));
    }
    if !author.is_empty() {
        tags.push(format!("uploader={}", mpv_escape(&author)));
    }
    let global = if tags.is_empty() { String::new() } else { format!("!global_tags,{};", tags.join(",")) };
    let url = format!("edl://{global}{}", parts.join(";"));

    let mut opts = vec![
        format!("curl-max-request-size={REQUEST_SIZE}"),
        format!("stream-lavf-o={}", mpv_escape(&lavf_opts(&[("request_size", REQUEST_SIZE)]))),
        format!("user-agent={}", mpv_escape(ua)),
    ];
    if !title.is_empty() {
        opts.push(format!("force-media-title={}", mpv_escape(&title)));
    }

    // 字幕軌(沿用 YT_SUB_LANGS 白名單語言)
    let want_langs: HashSet<&str> = YT_SUB_LANGS.split(',').collect();
    let mut subs = Vec::new();
    if let Some(tracks) = v
        .get("captions")
        .and_then(|c| c.get("playerCaptionsTracklistRenderer"))
        .and_then(|r| r.get("captionTracks"))
        .and_then(Value::as_array)
    {
        for tr in tracks.iter().take(40) {
            let lang = s(tr, "languageCode");
            if lang.is_empty() || lang.len() > 32 || !want_langs.contains(lang) {
                continue;
            }
            let base = s(tr, "baseUrl");
            if !valid_https_url(base) {
                continue;
            }
            let sub_url = if base.contains("fmt=") { base.to_string() } else { format!("{base}&fmt=vtt") };
            let name = tr
                .get("name")
                .and_then(|n| n.get("simpleText").or_else(|| n.get("runs").and_then(Value::as_array).and_then(|a| a.first()).and_then(|r| r.get("text"))))
                .and_then(Value::as_str)
                .unwrap_or(lang);
            subs.push(SubTrack {
                url: format!("edl://!no_clip;!delay_open,media_type=sub,codec=webvtt;{}", mpv_escape(&sub_url)),
                title: clean_tag(name, 100),
                lang: lang.to_string(),
            });
        }
    }

    // 記錄各畫質階層碼率供自動升降畫質使用
    let mut tiers = TierBitrates::default();
    let a_bps = best_audio.get("bitrate").and_then(Value::as_i64).unwrap_or(0) as f64 / 8.0;
    for &(label, cap_h) in &[("2160", 2160i64), ("1440", 1440), ("1080", 1080), ("720", 720), ("480", 480)] {
        if let Some((_, _, br, _)) = videos.iter().filter(|(_, h, _, av1)| *h <= cap_h && (!avoid_av1 || !*av1)).max_by_key(|(_, h, br, _)| (*h, *br)) {
            tiers.set(label, (*br as f64 / 8.0) + a_bps);
        }
    }
    let bitrates = (!tiers.is_empty()).then_some(tiers);

    let audio_url = s(best_audio, "url").to_string();
    let audio_clen = s(best_audio, "contentLength").parse::<u64>().ok();
    Some((Resolved { direct: Direct { url, opts, subs, chapters: None }, bitrates }, audio_url, audio_clen))
}

fn innertube_edl_stream(fmt: &Value, video: bool, duration: Option<f64>) -> String {
    let codec = mime_codec(s(fmt, "mimeType"));
    let open = if video {
        let mut o = format!("!delay_open,media_type=video,codec={}", mpv_escape(codec));
        if let (Some(w), Some(h)) = (fmt.get("width").and_then(Value::as_i64), fmt.get("height").and_then(Value::as_i64)) {
            o += &format!(",w={w},h={h}");
        }
        if let Some(fps) = fmt.get("fps").and_then(Value::as_i64) {
            o += &format!(",fps={fps}");
        }
        o
    } else {
        let mut o = format!("!delay_open,media_type=audio,codec={}", mpv_escape(codec));
        if let Ok(sr) = s(fmt, "audioSampleRate").parse::<i64>() {
            o += &format!(",samplerate={sr}");
        }
        o
    };
    let br = fmt.get("bitrate").and_then(Value::as_i64).unwrap_or(0);
    let label = s(fmt, "qualityLabel");
    let title = if !label.is_empty() { label } else if video { "video" } else { "audio" };
    let mut meta = format!("!track_meta,title={},flags=default", mpv_escape(title));
    if br > 0 {
        meta += &format!(",byterate={}", br / 8);
    }
    let mut seg = mpv_escape(s(fmt, "url"));
    if let Some(d) = duration {
        seg += &format!(",length={d}");
    }
    format!("!new_stream;!no_clip;!no_chapters;{open};{meta};{seg}")
}

// ---------------------------------------------------------------------------
// Bilibili: 瀏覽器 __playinfo__ 交接 + 單次 GET HTML 擷取
// ---------------------------------------------------------------------------

/// 嚴格檢查 Bilibili 串流網址的網域白名單(信任邊界檢查)
pub fn valid_bili_stream_url(u: &str) -> bool {
    if !valid_https_url(u) {
        return false;
    }
    let rest = &u["https://".len()..];
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    if authority.is_empty() || authority.contains(['@', ':', '\\']) {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    BILI_CDN_SUFFIXES.iter().any(|suf| host.ends_with(suf)) || (host.starts_with("upos-") && host.ends_with(".akamaized.net"))
}

fn handoff_path(url: &str) -> Option<PathBuf> {
    let dir = crate::ytlist::prefetch_dir()?;
    let h = crate::util::hex(&sha2_256(url.as_bytes()))[..16].to_string();
    Some(dir.join(format!("bili-handoff-{h}.json")))
}

fn sha2_256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
}

/// 瀏覽器擴充功能透過 Native Host 交接已載入頁面的精簡 `__playinfo__`:
/// 驗證每條串流網址都在 Bilibili CDN 白名單後,寫入使用者專屬快取資料夾供播放器零延遲讀取。
pub fn save_bili_handoff(url: &str, raw: &Value) -> bool {
    if !matches!(parse_target(url), Some(FastTarget::Bilibili { .. })) {
        return false;
    }
    // 嚴格清理並重建 JSON,絕不把未驗證的瀏覽器欄位原樣存檔
    let title = clean_tag(s(raw, "title"), 300);
    let dur = raw.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0 && *d < 86_400.0);
    let clean_streams = |arr: Option<&Vec<Value>>| -> Vec<Value> {
        arr.map(|v| {
            v.iter()
                .take(32)
                .filter_map(|it| {
                    let u = s(it, "url");
                    if !valid_bili_stream_url(u) {
                        return None;
                    }
                    Some(json!({
                        "url": u,
                        "codecs": clean_tag(s(it, "codecs"), 64),
                        "width": it.get("width").and_then(Value::as_i64).unwrap_or(0),
                        "height": it.get("height").and_then(Value::as_i64).unwrap_or(0),
                        "bandwidth": it.get("bandwidth").and_then(Value::as_i64).unwrap_or(0),
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
    };
    let videos = clean_streams(raw.get("video").and_then(Value::as_array));
    let audios = clean_streams(raw.get("audio").and_then(Value::as_array));
    if videos.is_empty() || audios.is_empty() {
        return false;
    }
    let clean = json!({ "title": title, "duration": dur, "video": videos, "audio": audios });
    let Some(path) = handoff_path(url) else { return false };
    let Ok(text) = serde_json::to_vec(&clean) else { return false };
    if text.len() as u64 > MAX_HANDOFF_BYTES {
        return false;
    }
    std::fs::write(&path, text).is_ok()
}

fn take_bili_handoff(url: &str, quality: &str, avoid_av1: bool) -> Option<Resolved> {
    let p = handoff_path(url)?;
    let fresh = p.metadata().ok()?.modified().ok()?.elapsed().ok()? < HANDOFF_TTL;
    let bytes = std::fs::read(&p).ok();
    let _ = std::fs::remove_file(&p);
    if !fresh {
        return None;
    }
    let bytes = bytes?;
    if bytes.len() as u64 > MAX_HANDOFF_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let title = clean_tag(s(&v, "title"), 300);
    let dur = v.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0);
    let videos = v.get("video")?.as_array()?;
    let audios = v.get("audio")?.as_array()?;
    build_bili_direct(url, &title, dur, videos, audios, quality, avoid_av1)
}

/// 產生工作階段用的匿名 `buvid3`（讓 Bilibili 單次 GET 頁面即內嵌 `window.__playinfo__`）
fn bili_buvid3() -> &'static str {
    static BUVID: OnceLock<String> = OnceLock::new();
    BUVID.get_or_init(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
            ^ (std::process::id() as u128);
        let h = crate::util::hex(&sha2_256(&seed.to_le_bytes())).to_ascii_uppercase();
        format!("{}-{}-{}-{}-{}12345infoc", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
    })
}

/// Bilibili 登入 Cookie 純記憶體快取（絕不寫入持久硬碟檔，關閉播放器即清除）
const BILI_COOKIE_TTL: Duration = Duration::from_secs(30 * 60);
const BILI_COOKIE_FAIL_TTL: Duration = Duration::from_secs(120);

struct BiliCookieState {
    source_key: String,
    loading: bool,
    header: Option<String>,
    at: Option<Instant>,
}

fn bili_cookie_cache() -> &'static (Mutex<BiliCookieState>, Condvar) {
    static CK: OnceLock<(Mutex<BiliCookieState>, Condvar)> = OnceLock::new();
    CK.get_or_init(|| {
        (
            Mutex::new(BiliCookieState { source_key: String::new(), loading: false, header: None, at: None }),
            Condvar::new(),
        )
    })
}

fn cookies_key(c: &crate::features::Cookies) -> String {
    match c {
        crate::features::Cookies::Browser(b) => format!("browser:{b}"),
        crate::features::Cookies::File(f) => format!("file:{f}"),
    }
}

/// 啟動時在背景預先載入一次 Bilibili 登入 Cookie 到記憶體（檔案來源 0ms 直接略過預熱）
pub fn warm_bili_cookies(cookies: crate::features::Cookies) {
    if !matches!(cookies, crate::features::Cookies::Browser(_)) {
        return;
    }
    let _ = std::thread::Builder::new().name("bili-cookie-warm".into()).spawn(move || {
        let _ = get_bili_cookie_header(&cookies);
    });
}

/// 解析 Netscape `cookies.txt` 中屬於 `bilibili.com` 且未過期的 Cookie 為 HTTP `Cookie` 標頭值
pub fn parse_netscape_bili_cookies(text: &str) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || (line.starts_with('#') && !line.starts_with("#HttpOnly_")) {
            continue;
        }
        let raw = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let cols: Vec<&str> = raw.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        let domain = cols[0].trim_start_matches('.').to_ascii_lowercase();
        if domain != "bilibili.com" && !domain.ends_with(".bilibili.com") {
            continue;
        }
        let exp: u64 = cols[4].parse().unwrap_or(0);
        if exp > 0 && exp < now {
            continue;
        }
        let (name, val) = (cols[5].trim(), cols[6].trim());
        if name.is_empty()
            || name.bytes().any(|b| b <= 0x20 || b == b';' || b == b'=')
            || val.bytes().any(|b| b < 0x20 || b == b';' || b == 0x7f)
        {
            continue;
        }
        if seen.insert(name.to_string()) {
            pairs.push(format!("{name}={val}"));
        }
    }
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

/// 確保暫存匯出檔無論成功或失敗都會在離開作用域時立刻覆寫並刪除
struct TempCookieGuard(PathBuf);
impl Drop for TempCookieGuard {
    fn drop(&mut self) {
        use std::io::Write;
        if let Ok(m) = std::fs::metadata(&self.0) {
            let mut rem = m.len().min(MAX_BODY) as usize;
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&self.0) {
                let zeros = [0u8; 64 * 1024];
                while rem > 0 {
                    let n = rem.min(zeros.len());
                    if f.write_all(&zeros[..n]).is_err() {
                        break;
                    }
                    rem -= n;
                }
            }
        }
        let _ = std::fs::remove_file(&self.0);
    }
}

const BILI_COOKIE_TIMEOUT: Duration = Duration::from_secs(20);

fn read_cookie_file_capped(path: &Path, cap: u64) -> Option<String> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(cap + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > cap {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn load_bili_cookie_header_uncached(cookies: &crate::features::Cookies) -> Option<String> {
    match cookies {
        crate::features::Cookies::File(path) => {
            let text = read_cookie_file_capped(Path::new(path), MAX_BODY)?;
            parse_netscape_bili_cookies(&text)
        }
        crate::features::Cookies::Browser(browser) => {
            let ytdlp = crate::features::tool_path("yt-dlp")?;
            let dir = crate::ytlist::prefetch_dir()?;
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(1);
            let guard = TempCookieGuard(dir.join(format!("bili-ck-{}-{nonce}.tmp", std::process::id())));
            let t0 = Instant::now();
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let _timer = {
                let (cancel, done) = (cancel.clone(), done.clone());
                std::thread::Builder::new().name("bili-ck-timeout".into()).spawn(move || {
                    let Ok(mut g) = done.0.lock() else { return };
                    while !*g {
                        let Ok((ng, wr)) = done.1.wait_timeout(g, BILI_COOKIE_TIMEOUT) else { return };
                        g = ng;
                        if wr.timed_out() {
                            cancel.store(true, std::sync::atomic::Ordering::Release);
                            return;
                        }
                    }
                })
            };
            let args: Vec<String> = vec![
                "--ignore-config".into(),
                "--cookies-from-browser".into(),
                browser.to_string(),
                "--cookies".into(),
                guard.0.to_string_lossy().into_owned(),
                "--skip-download".into(),
                "--no-warnings".into(),
            ];
            let res = crate::ytlist::run_tool(&ytdlp, args, None, "https://www.bilibili.com/robots.txt", &cancel);
            if let Ok(mut g) = done.0.lock() {
                *g = true;
                done.1.notify_all();
            }
            let timed_out = cancel.load(std::sync::atomic::Ordering::Acquire);
            let header = (!timed_out)
                .then(|| read_cookie_file_capped(&guard.0, MAX_BODY))
                .flatten()
                .and_then(|text| parse_netscape_bili_cookies(&text));
            crate::dbg_t(&format!(
                "streamfast bili cookie warm ({browser}): ok={} timed_out={} res={} in {:.0} ms",
                header.is_some(),
                timed_out,
                res.is_ok(),
                t0.elapsed().as_secs_f64() * 1000.0
            ));
            header
        }
    }
}

fn get_bili_cookie_header(cookies: &crate::features::Cookies) -> Option<String> {
    if matches!(cookies, crate::features::Cookies::File(_)) {
        return load_bili_cookie_header_uncached(cookies);
    }
    let key = cookies_key(cookies);
    let cache = bili_cookie_cache();
    let (mu, cvar) = cache;
    let mut g = mu.lock().ok()?;
    loop {
        if g.source_key == key {
            if let Some(at) = g.at {
                let ttl = if g.header.is_some() { BILI_COOKIE_TTL } else { BILI_COOKIE_FAIL_TTL };
                if !g.loading && at.elapsed() < ttl {
                    return g.header.clone();
                }
            }
            if g.loading {
                let Ok((ng, wr)) = cvar.wait_timeout(g, Duration::from_secs(4)) else { return None };
                g = ng;
                if wr.timed_out() {
                    return None;
                }
                continue;
            }
        }
        g.source_key = key.clone();
        g.loading = true;
        break;
    }
    drop(g);
    struct LoadingGuard<'a> {
        state: &'a (Mutex<BiliCookieState>, Condvar),
        key: &'a str,
        done: bool,
    }
    impl Drop for LoadingGuard<'_> {
        fn drop(&mut self) {
            if !self.done {
                if let Ok(mut g) = self.state.0.lock() {
                    if g.source_key == self.key {
                        g.loading = false;
                        self.state.1.notify_all();
                    }
                }
            }
        }
    }
    let mut lg = LoadingGuard { state: cache, key: &key, done: false };
    let loaded = load_bili_cookie_header_uncached(cookies);
    if let Ok(mut g) = mu.lock() {
        if g.source_key == key {
            g.header = loaded.clone();
            g.at = Some(Instant::now());
            g.loading = false;
            cvar.notify_all();
        }
    }
    lg.done = true;
    loaded
}

fn resolve_bilibili(
    url: &str,
    bvid: &str,
    page: u32,
    quality: &str,
    avoid_av1: bool,
    bili_cookies: Option<&crate::features::Cookies>,
) -> Option<Resolved> {
    if let Some(r) = take_bili_handoff(url, quality, avoid_av1) {
        crate::dbg_t("streamfast: bilibili hit browser __playinfo__ handoff (0ms)");
        return Some(r);
    }
    let cookie_hdr = match bili_cookies {
        Some(c) => {
            // 有設定登入 Cookies 時必須拿到記憶體登入態，拿不到就回退 yt-dlp，避免默默降成未登入 720p
            let mut h = get_bili_cookie_header(c)?;
            if !h.contains("buvid3=") {
                h.push_str("; buvid3=");
                h.push_str(bili_buvid3());
            }
            h
        }
        None => format!("buvid3={}", bili_buvid3()),
    };
    let req_url = if page > 1 {
        format!("https://www.bilibili.com/video/{bvid}/?p={page}")
    } else {
        format!("https://www.bilibili.com/video/{bvid}/")
    };
    let mut resp = fast_agent()
        .get(&req_url)
        .header("User-Agent", BILI_UA)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "zh-TW,zh;q=0.9,en;q=0.8")
        .header("Referer", "https://www.bilibili.com/")
        .header("Cookie", &cookie_hdr)
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let bytes = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().ok()?;
    let html = String::from_utf8_lossy(&bytes);
    let out = parse_bilibili_html(&req_url, &html, quality, avoid_av1);
    if out.is_none() {
        crate::dbg_t(&format!(
            "streamfast bilibili html parse miss: bytes={} has_playinfo={}",
            bytes.len(),
            html.contains("window.__playinfo__=")
        ));
    }
    out
}

/// 從 Bilibili 頁面 HTML 擷取 `window.__playinfo__` 並組出 `Direct`（純函式，方便單元測試）
pub fn parse_bilibili_html(referer_url: &str, html: &str, quality: &str, avoid_av1: bool) -> Option<Resolved> {
    let play_json = extract_js_object(html, "window.__playinfo__=")?;
    let v: Value = serde_json::from_str(play_json).ok()?;
    let data = v.get("data")?;
    let dash = data.get("dash")?;
    let dur = dash.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0);
    let videos = dash.get("video")?.as_array()?;
    let audios = dash.get("audio")?.as_array()?;
    let title = extract_html_title(html).unwrap_or_default();
    build_bili_direct(referer_url, &title, dur, videos, audios, quality, avoid_av1)
}

fn extract_js_object<'a>(html: &'a str, marker: &str) -> Option<&'a str> {
    let start = html.find(marker)? + marker.len();
    let rest = html.get(start..)?;
    if !rest.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, b) in rest.bytes().enumerate() {
        if i > 2 * 1024 * 1024 {
            return None;
        }
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return rest.get(..=i);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_html_title(html: &str) -> Option<String> {
    let s = html.find("<title")?;
    let after = html.get(s..)?;
    let gt = after.find('>')?;
    let body = after.get(gt + 1..)?;
    let end = body.find("</title>")?;
    let raw = body.get(..end)?.trim();
    let cleaned = raw
        .strip_suffix("_哔哩哔哩_bilibili")
        .or_else(|| raw.strip_suffix("_嗶哩嗶哩_bilibili"))
        .unwrap_or(raw);
    Some(clean_tag(cleaned, 300))
}

fn bili_stream_url(it: &Value) -> Option<&str> {
    // 優先信任 Bilibili GeoDNS 回傳的主節點 baseUrl(海外/台灣通常為較快的 akamaized),其次才用 backupUrl
    let candidates = [it.get("baseUrl"), it.get("base_url"), it.get("url")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let backups = it
        .get("backupUrl")
        .or_else(|| it.get("backup_url"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    candidates.chain(backups).find(|u| valid_bili_stream_url(u))
}

fn build_bili_direct(
    referer_url: &str,
    title: &str,
    duration: Option<f64>,
    videos: &[Value],
    audios: &[Value],
    quality: &str,
    avoid_av1: bool,
) -> Option<Resolved> {
    let cap = quality_cap(quality);
    let parsed_v: Vec<(&Value, &str, i64, i64, bool)> = videos
        .iter()
        .filter_map(|it| {
            let u = bili_stream_url(it)?;
            let h = it.get("height").and_then(Value::as_i64).unwrap_or(0);
            let bw = it.get("bandwidth").and_then(Value::as_i64).unwrap_or(0);
            let av1 = s(it, "codecs").starts_with("av01");
            (h > 0).then_some((it, u, h, bw, av1))
        })
        .collect();
    let best_a = audios
        .iter()
        .filter_map(|it| Some((it, bili_stream_url(it)?, it.get("bandwidth").and_then(Value::as_i64).unwrap_or(0))))
        .max_by_key(|(_, _, bw)| *bw)?;

    let best_v = if quality == "audio" {
        None
    } else {
        let pick = |skip_av1: bool, use_cap: bool| {
            parsed_v
                .iter()
                .filter(|(_, _, h, _, av1)| (!skip_av1 || !*av1) && (!use_cap || cap.is_none_or(|c| *h <= c)))
                .max_by_key(|(_, _, h, bw, _)| (*h, *bw))
                .copied()
        };
        pick(avoid_av1, true).or_else(|| pick(false, true)).or_else(|| pick(avoid_av1, false)).or_else(|| pick(false, false))
    };
    if quality != "audio" && best_v.is_none() {
        return None;
    }

    let mut parts = Vec::new();
    if let Some((vf, vu, h, bw, _)) = best_v {
        let codec = s(vf, "codecs");
        let mut open = format!("!delay_open,media_type=video,codec={}", mpv_escape(codec));
        if let Some(w) = vf.get("width").and_then(Value::as_i64).filter(|w| *w > 0) {
            open += &format!(",w={w},h={h}");
        }
        let mut seg = mpv_escape(vu);
        if let Some(d) = duration {
            seg += &format!(",length={d}");
        }
        parts.push(format!("!new_stream;!no_clip;!no_chapters;{open};!track_meta,title={},byterate={},flags=default;{seg}", mpv_escape(&format!("{h}p")), bw / 8));
    }
    {
        let (af, au, bw) = best_a;
        let codec = s(af, "codecs");
        let open = format!("!delay_open,media_type=audio,codec={}", mpv_escape(codec));
        let mut seg = mpv_escape(au);
        if let Some(d) = duration {
            seg += &format!(",length={d}");
        }
        parts.push(format!("!new_stream;!no_clip;!no_chapters;{open};!track_meta,title=%5%audio,byterate={},flags=default;{seg}", bw / 8));
    }

    let global = if title.is_empty() { String::new() } else { format!("!global_tags,title={};", mpv_escape(title)) };
    let url = format!("edl://{global}{}", parts.join(";"));
    let mut opts = vec![
        format!("curl-max-request-size={REQUEST_SIZE}"),
        format!("stream-lavf-o={}", mpv_escape(&lavf_opts(&[("request_size", REQUEST_SIZE)]))),
        format!("user-agent={}", mpv_escape(BILI_UA)),
        format!("referrer={}", mpv_escape(referer_url)),
    ];
    if !title.is_empty() {
        opts.push(format!("force-media-title={}", mpv_escape(title)));
    }
    Some(Resolved { direct: Direct { url, opts, subs: Vec::new(), chapters: None }, bitrates: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fast_targets_and_skips_playlists() {
        assert_eq!(parse_target("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), Some(FastTarget::YouTube("dQw4w9WgXcQ".into())));
        assert_eq!(parse_target("https://music.youtube.com/watch?v=dQw4w9WgXcQ"), Some(FastTarget::YouTube("dQw4w9WgXcQ".into())));
        assert_eq!(parse_target("https://www.youtube.com/playlist?list=PL123"), None);
        assert_eq!(parse_target("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123"), None);
        assert_eq!(parse_target("https://www.bilibili.com/video/BV1xx411c7mD?p=2"), Some(FastTarget::Bilibili { bvid: "BV1xx411c7mD".into(), page: 2 }));
        assert_eq!(parse_target("https://example.com/v.mp4"), None);
    }

    #[test]
    fn builds_youtube_innertube_direct_with_quality_and_subs() {
        let sample = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "title": "Song Title", "author": "Artist", "lengthSeconds": "213", "isLiveContent": false },
            "streamingData": {
                "adaptiveFormats": [
                    { "url": "https://rr1.googlevideo.com/v4k", "mimeType": "video/mp4; codecs=\"av01.0.08M.08\"", "width": 3840, "height": 2160, "fps": 60, "bitrate": 12000000, "qualityLabel": "2160p60" },
                    { "url": "https://rr1.googlevideo.com/v1080vp9", "mimeType": "video/webm; codecs=\"vp9\"", "width": 1920, "height": 1080, "fps": 30, "bitrate": 2500000, "qualityLabel": "1080p" },
                    { "url": "https://rr1.googlevideo.com/a1", "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 130000, "audioSampleRate": "48000" }
                ]
            },
            "captions": {
                "playerCaptionsTracklistRenderer": {
                    "captionTracks": [
                        { "languageCode": "zh-Hant", "baseUrl": "https://www.youtube.com/api/timedtext?v=abc&lang=zh-Hant", "name": { "simpleText": "中文(繁體)" } },
                        { "languageCode": "fr", "baseUrl": "https://www.youtube.com/api/timedtext?v=abc&lang=fr", "name": { "simpleText": "French" } }
                    ]
                }
            }
        });
        let r = build_youtube_direct(sample.to_string().as_bytes(), "1080", true, YT_VISION_UA).unwrap();
        assert!(r.direct.url.contains("https://rr1.googlevideo.com/v1080vp9"));
        assert!(r.direct.url.contains("https://rr1.googlevideo.com/a1"));
        assert!(!r.direct.url.contains("v4k"));
        assert_eq!(r.direct.subs.len(), 1);
        assert_eq!(r.direct.subs[0].lang, "zh-Hant");
        // 直播拒絕,回退 yt-dlp
        let mut live = sample.clone();
        live["videoDetails"]["isLiveContent"] = json!(true);
        assert!(build_youtube_direct(live.to_string().as_bytes(), "best", false, YT_VISION_UA).is_none());
    }

    #[test]
    fn validates_bili_cdn_and_parses_html_playinfo() {
        assert!(valid_bili_stream_url("https://upos-sz-mirrorcosov.bilivideo.com/upgcxcode/a.m4s"));
        assert!(valid_bili_stream_url("https://upos-hz-mirrorakam.akamaized.net/upgcxcode/a.m4s"));
        assert!(!valid_bili_stream_url("https://evil.akamaized.net/a.m4s"));
        assert!(!valid_bili_stream_url(r"https://evil.com\.bilivideo.com/a.m4s"));
        assert!(!valid_bili_stream_url("https://upos-sz-mirrorcosov.bilivideo.com:8443/a.m4s"));
        assert!(!valid_bili_stream_url("https://evil.example/bilivideo.com/a.m4s"));
        assert!(!valid_bili_stream_url("http://upos-sz-mirrorcosov.bilivideo.com/a.m4s"));

        let html = r#"<html><head><title>測試影片_哔哩哔哩_bilibili</title><script>window.__playinfo__={"data":{"dash":{"duration":120,"video":[{"baseUrl":"https://upos-sz-mirrorcosov.bilivideo.com/v1080.m4s","codecs":"avc1.640028","width":1920,"height":1080,"bandwidth":3000000}],"audio":[{"baseUrl":"https://upos-sz-mirrorcosov.bilivideo.com/a1.m4s","codecs":"mp4a.40.2","bandwidth":130000}]}}};</script></head></html>"#;
        let r = parse_bilibili_html("https://www.bilibili.com/video/BV1xx411c7mD", html, "1080", false).unwrap();
        assert!(r.direct.url.contains("v1080.m4s"));
        assert!(r.direct.url.contains("a1.m4s"));
        assert!(r.direct.opts.iter().any(|o| o.contains("force-media-title=") && o.contains("測試影片")));
        assert!(r.direct.opts.iter().any(|o| o.contains("referrer=")));

        let netscape = "\
# Netscape HTTP Cookie File
.bilibili.com\tTRUE\t/\tTRUE\t0\tSESSDATA\tabc123
#HttpOnly_.bilibili.com\tTRUE\t/\tTRUE\t4102444800\tbuvid3\txyz
.bilibili.com\tTRUE\t/\tTRUE\t1000\told_expired\tbad
.example.com\tTRUE\t/\tFALSE\t0\tother\tignored
";
        let hdr = parse_netscape_bili_cookies(netscape).unwrap();
        assert!(hdr.contains("SESSDATA=abc123"));
        assert!(hdr.contains("buvid3=xyz"));
        assert!(!hdr.contains("old_expired"));
        assert!(!hdr.contains("other="));
    }

    #[test]
    fn caps_cookie_file_read() {
        let p = std::env::temp_dir().join(format!("sp-test-ck-{}.txt", std::process::id()));
        let _guard = TempCookieGuard(p.clone());
        let valid = ".bilibili.com\tTRUE\t/\tTRUE\t0\tSESSDATA\tok123\n";
        std::fs::write(&p, valid).unwrap();
        assert_eq!(read_cookie_file_capped(&p, 1024).as_deref(), Some(valid));
        assert_eq!(read_cookie_file_capped(&p, 8), None);
        let hdr = load_bili_cookie_header_uncached(&crate::features::Cookies::File(p.to_string_lossy().into_owned()));
        assert_eq!(hdr.as_deref(), Some("SESSDATA=ok123"));
    }

    #[test]
    fn pending_guard_clears_slot_on_drop() {
        let state = (Mutex::new(CacheState::new()), Condvar::new());
        let key = CacheKey { url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(), quality: "1080".into(), avoid_av1: false };
        {
            state.0.lock().unwrap().slots.insert(key.clone(), Slot::Pending);
            let _guard = PendingGuard::new(&state, key.clone());
            assert!(matches!(state.0.lock().unwrap().slots.get(&key), Some(Slot::Pending)));
        }
        assert!(!state.0.lock().unwrap().slots.contains_key(&key));

        state.0.lock().unwrap().slots.insert(key.clone(), Slot::Pending);
        let guard = PendingGuard::new(&state, key.clone());
        guard.finish(None);
        assert!(matches!(state.0.lock().unwrap().slots.get(&key), Some(Slot::Ready(None, _))));
    }
}
