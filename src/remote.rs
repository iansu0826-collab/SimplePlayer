//! 手機遙控:在區域網路開一個小網頁(HTTP),用手機的瀏覽器掃 QR code 就能控制播放。
//!
//! - 只接受區域網路(私有位址 / Tailscale)的連線;網址裡有隨機的存取碼,猜不到就只會拿到 404。
//! - 不另外裝套件:標準函式庫的 TcpListener,每個連線一個短命的執行緒(同時最多 16 個)。
//! - 網頁開著時每 0.5 秒來讀狀態;播放器只在有人讀的期間把狀態寫成 JSON 放在共享的地方。
//!   按鈕送出的命令經 channel 交給 UI 執行緒。

use super::*;
use crate::keymap::{self, Act};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};

const PAGE: &str = include_str!("remote.html");
pub const DEFAULT_PORT: u16 = 8780;
const MAX_CONN: usize = 16;
/// 整個請求要在這段時間內送完:慢慢送的連線不能一直佔住名額
const REQUEST_TIME: Duration = Duration::from_secs(10);
/// 這麼久沒有網頁來讀狀態,就不再更新
const WATCH_TIME: Duration = Duration::from_secs(3);

/// 手機調整的歌詞樣式與來源設定(只帶入有變更的欄位)
#[derive(Debug, Default, PartialEq)]
pub struct LyricsStylePatch {
    pub size: Option<f32>,
    pub scale: Option<f32>,
    pub anim: Option<String>,
    pub align: Option<String>,
    pub color: Option<[u8; 3]>,
    pub translation: Option<bool>,
    pub romanize: Option<bool>,
    pub auto_translate: Option<bool>,
    pub to_trad: Option<bool>,
    pub wrap: Option<bool>,
    pub sources: Option<Vec<String>>,
}

/// 手機送來的命令
#[derive(Debug, PartialEq)]
pub enum Cmd {
    Act(Act),
    Seek(f64),
    Volume(f64),
    Speed(f64),
    /// 分鐘數;0 = 關閉、-1 = 播完這部
    Sleep(i32),
    Play(usize),
    /// 選音軌 / 字幕("audio" / "sub",None = 關閉字幕)
    Track(&'static str, Option<i64>),
    /// 播放完畢後:stop / next / loop
    EndAction(&'static str),
    Chapter(usize),
    /// 換播放中的分頁
    Tab(usize),
    Remove(usize),
    Move(usize, usize),
    /// 字幕延遲增減(秒)
    SubDelay(f64),
    /// 歌詞:線上重新搜尋
    LyricsSearch,
    /// 歌詞:套用第 i 個候選版本
    LyricsUse(usize),
    /// 歌詞:時間微調(0.0 = 重設,其他 = 增減秒數)
    LyricsOffset(f64),
    /// 歌詞:手動翻譯目前歌詞
    LyricsTranslate,
    /// 歌詞:外觀與來源設定
    LyricsStyle(LyricsStylePatch),
}

/// 遙控網頁可以觸發的動作(開檔案對話框之類會卡在電腦上的不開放)
const ALLOWED: &[Act] = &[
    Act::PlayPause,
    Act::SeekBack5,
    Act::SeekFwd5,
    Act::SeekBack10,
    Act::SeekFwd10,
    Act::SeekBack30,
    Act::SeekFwd30,
    Act::SeekStart,
    Act::VolUp,
    Act::VolDown,
    Act::Mute,
    Act::SpeedUp,
    Act::SpeedDown,
    Act::SpeedReset,
    Act::PrevFile,
    Act::NextFile,
    Act::PrevChapter,
    Act::NextChapter,
    Act::Fullscreen,
    Act::CycleAudio,
    Act::CycleSub,
    Act::SubVisible,
    Act::AudioOnly,
    Act::Screenshot,
    Act::SponsorSkip,
    Act::AbLoop,
    Act::FrameBack,
    Act::FrameFwd,
    Act::BookmarkAdd,
    Act::BookmarkNext,
    Act::BookmarkPrev,
    Act::ZoomReset,
    Act::RotateCw,
    Act::Danmaku,
];

/// 命令的 JSON → Cmd
pub fn parse_cmd(body: &str) -> Option<Cmd> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite());
    if let Some(a) = v.get("a").and_then(|x| x.as_str()) {
        let d = keymap::ACTIONS.iter().find(|d| d.id == a)?;
        return ALLOWED.contains(&d.act).then_some(Cmd::Act(d.act));
    }
    if let Some(t) = num("seek") {
        return Some(Cmd::Seek(t.max(0.0)));
    }
    if let Some(x) = num("vol") {
        return Some(Cmd::Volume(x.clamp(0.0, 100.0)));
    }
    if let Some(x) = num("speed") {
        return Some(Cmd::Speed(x.clamp(0.25, 4.0)));
    }
    if let Some(x) = num("sleep") {
        return Some(Cmd::Sleep((x as i32).clamp(-1, 24 * 60)));
    }
    if let Some(x) = num("play") {
        return (x >= 0.0).then_some(Cmd::Play(x as usize));
    }
    let index = |k: &str| num(k).filter(|x| *x >= 0.0 && *x < 1e6).map(|x| x as usize);
    if let Some(k) = v.get("track").and_then(|x| x.as_str()) {
        let kind = match k {
            "audio" => "audio",
            "sub" => "sub",
            _ => return None,
        };
        let id = match v.get("id") {
            None | Some(serde_json::Value::Null) => None,
            Some(x) => Some(x.as_i64().filter(|i| (0..10_000).contains(i))?),
        };
        // 音軌不能「關閉」
        return (kind == "sub" || id.is_some()).then_some(Cmd::Track(kind, id));
    }
    if let Some(e) = v.get("end").and_then(|x| x.as_str()) {
        return ["stop", "next", "loop_all", "loop"].into_iter().find(|x| *x == e).map(Cmd::EndAction);
    }
    if v.get("chapter").is_some() {
        return index("chapter").map(Cmd::Chapter);
    }
    if v.get("tab").is_some() {
        return index("tab").map(Cmd::Tab);
    }
    if v.get("remove").is_some() {
        return index("remove").map(Cmd::Remove);
    }
    if let Some(m) = v.get("move").and_then(|x| x.as_array()) {
        let f = |i: usize| m.get(i).and_then(|x| x.as_u64()).filter(|x| *x < 1_000_000).map(|x| x as usize);
        return (m.len() == 2).then(|| Some(Cmd::Move(f(0)?, f(1)?))).flatten();
    }
    if let Some(d) = num("subdelay") {
        return Some(Cmd::SubDelay(d.clamp(-5.0, 5.0)));
    }
    if v.get("ly_search").and_then(|x| x.as_bool()) == Some(true) {
        return Some(Cmd::LyricsSearch);
    }
    if v.get("ly_use").is_some() {
        return index("ly_use").map(Cmd::LyricsUse);
    }
    if let Some(d) = num("ly_offset") {
        return Some(Cmd::LyricsOffset(d.clamp(-5.0, 5.0)));
    }
    if v.get("ly_translate").and_then(|x| x.as_bool()) == Some(true) {
        return Some(Cmd::LyricsTranslate);
    }
    if let Some(obj) = v.get("ly_style").and_then(|x| x.as_object()) {
        let mut p = LyricsStylePatch::default();
        let mut any = false;
        if let Some(sz) = obj.get("size").and_then(|x| x.as_f64()).filter(|x| x.is_finite()) {
            p.size = Some((sz as f32).clamp(10.0, 48.0));
            any = true;
        }
        if let Some(sc) = obj.get("scale").and_then(|x| x.as_f64()).filter(|x| x.is_finite()) {
            p.scale = Some((sc as f32).clamp(1.0, 2.0));
            any = true;
        }
        if let Some(an) = obj.get("anim").and_then(|x| x.as_str()) {
            if ["none", "smooth", "fade", "zoom", "glow"].contains(&an) {
                p.anim = Some(an.to_string());
                any = true;
            }
        }
        if let Some(al) = obj.get("align").and_then(|x| x.as_str()) {
            if ["left", "center"].contains(&al) {
                p.align = Some(al.to_string());
                any = true;
            }
        }
        if let Some(hex) = obj.get("color").and_then(|x| x.as_str()).and_then(parse_hex_rgb) {
            p.color = Some(hex);
            any = true;
        }
        if let Some(b) = obj.get("tr").and_then(|x| x.as_bool()) {
            p.translation = Some(b);
            any = true;
        }
        if let Some(b) = obj.get("rm").and_then(|x| x.as_bool()) {
            p.romanize = Some(b);
            any = true;
        }
        if let Some(b) = obj.get("autoTr").and_then(|x| x.as_bool()) {
            p.auto_translate = Some(b);
            any = true;
        }
        if let Some(b) = obj.get("toTrad").and_then(|x| x.as_bool()) {
            p.to_trad = Some(b);
            any = true;
        }
        if let Some(b) = obj.get("wrap").and_then(|x| x.as_bool()) {
            p.wrap = Some(b);
            any = true;
        }
        if let Some(arr) = obj.get("sources").and_then(|x| x.as_array()) {
            let ids: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(str::to_string)).take(16).collect();
            let valid: Vec<String> = crate::lyrics::sources_from(&ids).into_iter().map(|s| s.id().to_string()).collect();
            p.sources = Some(valid);
            any = true;
        }
        return any.then_some(Cmd::LyricsStyle(p));
    }
    None
}

fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some([r, g, b])
}

/// 不依長度以外的內容提早結束的比較(存取碼)
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Default)]
struct Shared {
    state: String,
    list: String,
    lyrics: String,
    /// 網頁上次來讀狀態的時間
    polled: Option<Instant>,
    /// 播放器更新過幾次狀態
    pushes: u64,
}

impl Shared {
    /// 有網頁開著(最近讀過狀態)
    fn watched(&self) -> bool {
        self.polled.is_some_and(|t| t.elapsed() < WATCH_TIME)
    }
}

pub struct Server {
    stop: Arc<AtomicBool>,
    pub port: u16,
    rx: Receiver<Cmd>,
    shared: Arc<Mutex<Shared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // 等接收連線的執行緒結束(最多約 60 ms),連接埠才會釋放,重新開始時能用同一個連接埠
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn start(port: u16, token: String, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Server, String> {
    let mut last_err = String::new();
    let mut found = None;
    // 自動測試只開在本機:不接受區網連線,也不會跳出防火牆詢問
    let host = if std::env::var_os("SP_DEBUG_OFFSCREEN").is_some() { "127.0.0.1" } else { "0.0.0.0" };
    for p in port..port.saturating_add(10) {
        match TcpListener::bind((host, p)) {
            Ok(l) => {
                found = Some((l, p));
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let (listener, port) = found.ok_or_else(|| tf!("無法開啟連接埠 {port}:{last_err}", "Can't open port {port}: {last_err}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Mutex::new(Shared::default()));
    let (tx, rx) = std::sync::mpsc::sync_channel(128);
    let (stop2, shared2) = (stop.clone(), shared.clone());
    let active = Arc::new(AtomicUsize::new(0));
    let per_ip: Arc<Mutex<HashMap<std::net::IpAddr, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let thread = std::thread::Builder::new()
        .name("remote-http".into())
        .spawn(move || {
            while !stop2.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((s, addr)) => {
                        let ip = addr.ip();
                        if !crate::net::is_lan_peer(ip) || active.load(Ordering::Acquire) >= MAX_CONN {
                            continue; // 直接關閉
                        }
                        let ok_ip = per_ip.lock().is_ok_and(|mut m| {
                            let c = m.entry(ip).or_insert(0);
                            if *c >= 4 {
                                false
                            } else {
                                *c += 1;
                                true
                            }
                        });
                        if !ok_ip {
                            continue;
                        }
                        active.fetch_add(1, Ordering::AcqRel);
                        let (tok, tx, sh, wk, act, st, pip) = (token.clone(), tx.clone(), shared2.clone(), wake.clone(), active.clone(), stop2.clone(), per_ip.clone());
                        let (act2, pip2) = (active.clone(), per_ip.clone());
                        let r = std::thread::Builder::new().name("remote-conn".into()).spawn(move || {
                            if !st.load(Ordering::Acquire) {
                                handle(s, &tok, &tx, &sh, &*wk);
                            }
                            act.fetch_sub(1, Ordering::AcqRel);
                            if let Ok(mut m) = pip.lock() {
                                if let Some(c) = m.get_mut(&ip) {
                                    *c = c.saturating_sub(1);
                                    if *c == 0 {
                                        m.remove(&ip);
                                    }
                                }
                            }
                        });
                        if r.is_err() {
                            act2.fetch_sub(1, Ordering::AcqRel);
                            if let Ok(mut m) = pip2.lock() {
                                if let Some(c) = m.get_mut(&ip) {
                                    *c = c.saturating_sub(1);
                                    if *c == 0 {
                                        m.remove(&ip);
                                    }
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(60)),
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Server { stop, port, rx, shared, thread: Some(thread) })
}

struct Request {
    method: String,
    path: String,
    host: String,
    origin: String,
    sec_fetch_site: String,
    content_type: String,
    body: String,
}

fn valid_host(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() {
        return false;
    }
    let name = if let Some(rest) = h.strip_prefix('[') {
        let Some(end) = rest.find(']') else { return false };
        &rest[..end]
    } else {
        h.split(':').next().unwrap_or("")
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok()
}

fn origin_matches_host(origin: &str, host: &str) -> bool {
    let o = origin.trim();
    if o.is_empty() {
        return true;
    }
    let rest = o
        .get(..8)
        .filter(|h| h.eq_ignore_ascii_case("https://"))
        .map(|_| &o[8..])
        .or_else(|| o.get(..7).filter(|h| h.eq_ignore_ascii_case("http://")).map(|_| &o[7..]));
    rest.is_some_and(|r| r.eq_ignore_ascii_case(host.trim()))
}

fn read_request(s: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let start = Instant::now();
    let head_end = loop {
        if start.elapsed() > REQUEST_TIME {
            return None;
        }
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 16 * 1024 {
            return None;
        }
    };
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let (mut len, mut host, mut origin, mut sec_fetch_site, mut content_type) = (0usize, String::new(), String::new(), String::new(), String::new());
    for (k, v) in lines.filter_map(|l| l.split_once(':')) {
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("content-length") {
            len = v.parse::<usize>().unwrap_or(0);
        } else if k.eq_ignore_ascii_case("host") {
            host = v.to_string();
        } else if k.eq_ignore_ascii_case("origin") {
            origin = v.to_string();
        } else if k.eq_ignore_ascii_case("sec-fetch-site") {
            sec_fetch_site = v.to_string();
        } else if k.eq_ignore_ascii_case("content-type") {
            content_type = v.to_string();
        }
    }
    if len > 4096 {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        if start.elapsed() > REQUEST_TIME {
            return None;
        }
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    if body.len() < len {
        return None;
    }
    body.truncate(len);
    Some(Request { method, path, host, origin, sec_fetch_site, content_type, body: String::from_utf8(body).ok()? })
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let csp = if ctype.starts_with("text/html") {
        "Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\n{csp}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
    let _ = s.flush();
}

fn page(token: &str) -> String {
    let en = crate::i18n::en();
    let pairs: &[(&str, &str, &str)] = &[
        ("speed", "速度", "Speed"), ("sleep", "睡眠定時", "Sleep timer"), ("off", "關閉", "Off"), ("min", "分鐘", "min"),
        ("eof", "播完這部", "After this one"), ("fs", "全螢幕", "Fullscreen"), ("ao", "只播聲音", "Audio only"),
        ("sub", "字幕", "Subtitles"), ("aud", "音軌", "Audio track"), ("list", "播放清單", "Playlist"),
        ("lost", "和播放器的連線中斷", "Lost connection to the player"), ("nothing", "沒有播放中的影片", "Nothing playing"),
        ("playback", "播放", "Playback"), ("as", "音訊與字幕", "Audio & subtitles"), ("video", "畫面", "Video"),
        ("start", "開頭", "Start"), ("fback", "上一格", "◂ Frame"), ("ffwd", "下一格", "Frame ▸"), ("ab", "A-B 循環", "A-B loop"),
        ("end", "播放完畢後", "When it ends"), ("e_stop", "停止", "Stop"), ("e_next", "播放下一個", "Play next"), ("e_loopall", "清單循環", "Loop playlist"), ("e_loop", "單檔循環", "Loop this file"),
        ("chapter", "章節", "Chapter"), ("pchap", "上一章", "Prev chapter"), ("nchap", "下一章", "Next chapter"), ("skip", "略過片段", "Skip segment"),
        ("bprev", "上一個書籤", "Prev bookmark"), ("badd", "加書籤", "Add bookmark"), ("bnext", "下一個書籤", "Next bookmark"),
        ("sdelay", "字幕延遲", "Subtitle delay"), ("svis", "顯示 / 隱藏字幕", "Show / hide subs"), ("danmaku", "彈幕", "Danmaku"),
        ("zreset", "重置縮放", "Reset zoom"), ("rot", "旋轉 90°", "Rotate 90°"), ("shot", "截圖", "Screenshot"),
        ("tab", "播放中的分頁", "Playing tab"), ("rmq", "從清單移除?", "Remove from the playlist?"),
        ("nav_ctrl", "遙控", "Control"), ("nav_lyrics", "歌詞", "Lyrics"), ("nav_list", "清單", "Playlist"),
        ("ly_none", "目前沒有歌詞", "No lyrics yet"), ("ly_hint", "點下方「線上找歌詞」從 Better Lyrics / LRCLIB 等來源搜尋", "Tap 'Find lyrics' below to search Better Lyrics / LRCLIB"),
        ("ly_find", "線上找歌詞", "Find lyrics"), ("ly_src", "歌詞來源", "Sources"), ("ly_style", "歌詞樣式", "Style"),
        ("ly_tr_btn", "翻譯歌詞", "Translate"), ("ly_timing", "時間微調", "Timing"), ("ly_reset", "重設", "Reset"),
        ("ly_size", "字級", "Size"), ("ly_scale", "目前句放大", "Active scale"), ("ly_anim", "動畫效果", "Animation"),
        ("ly_align", "對齊方式", "Alignment"), ("ly_left", "靠左", "Left"), ("ly_center", "置中", "Center"),
        ("ly_color", "強調色", "Highlight color"), ("ly_show_tr", "顯示翻譯", "Show translation"),
        ("ly_show_rm", "顯示羅馬拼音", "Show romanization"), ("ly_auto_tr", "自動翻譯外語歌詞", "Auto-translate foreign lyrics"),
        ("ly_to_trad", "簡體轉繁體", "Simplified → Traditional"), ("ly_wrap", "長句換行", "Wrap long lines"),
        ("ly_use", "套用", "Use"), ("ly_using", "使用中", "In use"), ("ly_cands", "候選版本", "Available versions"),
        ("ly_order", "來源啟用與優先順序", "Enabled sources & priority"), ("ly_empty_cands", "尚未搜尋或沒有找到候選版本，請點「重新搜尋」", "No candidates yet — tap 'Search again'"),
        ("ly_research", "重新搜尋", "Search again"), ("ly_seek_tip", "點擊任一句歌詞可跳轉", "Tap any line to seek"),
        ("anim_none", "無", "None"), ("anim_smooth", "平滑捲動", "Smooth scroll"), ("anim_fade", "淡入淡出", "Fade"),
        ("anim_zoom", "放大", "Zoom"), ("anim_glow", "發光 (卡拉 OK)", "Glow (karaoke)"),
        ("more_ctrl", "更多控制", "More controls"), ("playing", "播放中", "Playing"), ("paused", "已暫停", "Paused"),
    ];
    let mut map = serde_json::Map::with_capacity(pairs.len());
    for &(k, zh, e) in pairs {
        map.insert(k.to_string(), serde_json::Value::String(if en { e } else { zh }.to_string()));
    }
    let strings = serde_json::Value::Object(map);
    PAGE.replace("{{LANG}}", if en { "en" } else { "zh-Hant" }).replace("{{TOKEN}}", token).replace("{{STRINGS}}", &strings.to_string())
}

fn handle(mut s: TcpStream, token: &str, tx: &SyncSender<Cmd>, shared: &Mutex<Shared>, wake: &(dyn Fn() + Send + Sync)) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(req) = read_request(&mut s) else { return };
    if !valid_host(&req.host) || req.sec_fetch_site.eq_ignore_ascii_case("cross-site") || !origin_matches_host(&req.origin, &req.host) {
        respond(&mut s, "403 Forbidden", "text/plain", b"forbidden");
        return;
    }
    let path = req.path.split('?').next().unwrap_or("");
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let not_found = |s: &mut TcpStream| {
        // 猜存取碼的請求慢慢回
        std::thread::sleep(Duration::from_millis(300));
        respond(s, "404 Not Found", "text/plain", b"not found");
    };
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["r", t]) if same(t, token) => respond(&mut s, "200 OK", "text/html; charset=utf-8", page(token).as_bytes()),
        ("GET", ["api", t, "state"]) if same(t, token) => {
            let read = || shared.lock().map(|g| (g.pushes, g.state.clone())).unwrap_or_default();
            let was_watched = shared.lock().is_ok_and(|mut g| {
                let w = g.watched();
                g.polled = Some(Instant::now());
                w
            });
            let (n, mut body) = read();
            if !was_watched {
                // 剛打開網頁:手上的狀態是舊的,請播放器更新一次再回
                wake();
                for _ in 0..25 {
                    std::thread::sleep(Duration::from_millis(20));
                    let (m, b) = read();
                    if m != n {
                        body = b;
                        break;
                    }
                }
            }
            if body.is_empty() {
                respond(&mut s, "503 Service Unavailable", "application/json", b"{}");
            } else {
                respond(&mut s, "200 OK", "application/json", body.as_bytes());
            }
        }
        ("GET", ["api", t, "list"]) if same(t, token) => {
            let body = shared.lock().map(|g| g.list.clone()).unwrap_or_default();
            respond(&mut s, "200 OK", "application/json", if body.is_empty() { b"[]" } else { body.as_bytes() });
        }
        ("GET", ["api", t, "lyrics"]) if same(t, token) => {
            let body = shared.lock().map(|g| g.lyrics.clone()).unwrap_or_default();
            respond(&mut s, "200 OK", "application/json", if body.is_empty() { b"{}" } else { body.as_bytes() });
        }
        ("POST", ["api", t, "cmd"]) if same(t, token) => {
            if !req.content_type.to_ascii_lowercase().starts_with("application/json") {
                respond(&mut s, "415 Unsupported Media Type", "text/plain", b"json required");
                return;
            }
            match parse_cmd(&req.body) {
                Some(c) => match tx.try_send(c) {
                    Ok(()) => {
                        wake();
                        respond(&mut s, "204 No Content", "text/plain", b"");
                    }
                    Err(TrySendError::Full(_)) => respond(&mut s, "429 Too Many Requests", "text/plain", b"busy"),
                    Err(TrySendError::Disconnected(_)) => respond(&mut s, "503 Service Unavailable", "text/plain", b"unavailable"),
                },
                None => respond(&mut s, "400 Bad Request", "text/plain", b"bad command"),
            }
        }
        _ => not_found(&mut s),
    }
}

/// 遙控視窗與伺服器的狀態
#[derive(Default)]
pub struct RemoteUi {
    pub open: bool,
    server: Option<Server>,
    err: String,
    /// 網址與它的 QR code
    qr: Option<(String, Vec<Vec<bool>>)>,
    pub net: NetUi,
    last_push: Option<Instant>,
    /// 上次送出的清單版本(App::pl_rev)
    list_sig: Option<u64>,
    list_ver: u64,
    /// 上次送出的歌詞版本(App::remote_lyrics_sig)
    lyrics_sig: Option<u64>,
    lyrics_ver: u64,
}

/// 對外的位址與防火牆狀態(手機遙控與一起看的視窗共用)
#[derive(Default)]
pub struct NetUi {
    pub addrs: Vec<crate::net::LanAddr>,
    /// 使用者選的網卡(None = 自動);網卡不見時回到自動
    pick: Option<String>,
    last: Option<Instant>,
    /// 上次檢查防火牆的網卡與時間
    fw_asked: Option<(String, Instant)>,
    fw: Arc<Mutex<FwShared>>,
    /// 允許防火牆規則涵蓋公用網路(如手機熱點;預設僅私人 / 網域網路)
    fw_allow_public: bool,
}

#[derive(Default)]
struct FwShared {
    /// (網卡, 結果)
    state: Option<(String, crate::firewall::State)>,
    checking: bool,
    /// 正在等使用者回應 UAC
    asking: bool,
}

impl NetUi {
    /// 目前使用的位址
    pub fn current(&self) -> Option<&crate::net::LanAddr> {
        self.addrs.iter().find(|a| self.pick.as_ref() == Some(&a.adapter)).or(self.addrs.first())
    }

    /// 重新讀取網路介面(視窗開著時每 3 秒一次,換網路、開關熱點會自動更新)
    pub fn refresh(&mut self, force: bool) {
        if force || self.last.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.last = Some(Instant::now());
            self.addrs = crate::net::lan_addrs();
        }
    }

    #[cfg(windows)]
    fn check_firewall(&mut self, wake: &Arc<dyn Fn() + Send + Sync>) {
        let Some(adapter) = self.current().map(|a| a.adapter.clone()) else { return };
        if self.fw_asked.as_ref().is_some_and(|(a, t)| *a == adapter && t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        {
            let Ok(mut g) = self.fw.lock() else { return };
            if g.checking || g.asking {
                return;
            }
            g.checking = true;
        }
        self.fw_asked = Some((adapter.clone(), Instant::now()));
        let (fw, wake) = (self.fw.clone(), wake.clone());
        std::thread::spawn(move || {
            let r = crate::firewall::check(&adapter);
            dbg_t(&format!("firewall {adapter}: {r:?}"));
            if let Ok(mut g) = fw.lock() {
                g.checking = false;
                g.state = r.ok().map(|s| (adapter, s));
            }
            wake();
        });
    }

    /// 選擇網路(有多個時)與防火牆提示
    pub fn ui(&mut self, ui: &mut egui::Ui, wake: &Arc<dyn Fn() + Send + Sync>) {
        use crate::net::NetKind;
        ui.ctx().request_repaint_after(Duration::from_secs(3));
        let Some(cur) = self.current().cloned() else { return };
        let label = |a: &crate::net::LanAddr| {
            let name = match a.kind {
                NetKind::Hotspot => t!("本機熱點", "PC hotspot").to_string(),
                _ => a.name.clone(),
            };
            format!("{name} · {}", a.ip)
        };
        if self.addrs.len() > 1 {
            ui.horizontal(|ui| {
                ui.label(t!("手機所在的網路", "Phone's network"));
                egui::ComboBox::from_id_salt("lan_addr").width(210.0).truncate().selected_text(label(&cur)).show_ui(ui, |ui| {
                    for a in &self.addrs {
                        if ui.selectable_label(*a == cur, label(a)).clicked() {
                            self.pick = Some(a.adapter.clone());
                        }
                    }
                });
            });
        }
        #[cfg(windows)]
        {
            self.check_firewall(wake);
            let (state, asking) = match self.fw.lock() {
                Ok(g) => (g.state.as_ref().filter(|(a, _)| self.current().is_some_and(|c| c.adapter == *a)).map(|(_, s)| *s), g.asking),
                Err(_) => return,
            };
            match state {
                Some(crate::firewall::State::Blocked) => {
                    crate::ui_kit::warn(ui, t!("Windows 防火牆會擋下這個網路的連線(熱點通常被視為「公用」網路),手機會連不上。", "Windows Firewall blocks connections on this network (hotspots usually count as 'Public'), so the phone can't connect."));
                    ui.checkbox(
                        &mut self.fw_allow_public,
                        t!("同時允許公用網路(手機熱點需要;公用 Wi-Fi 上會有其他陌生裝置)", "Also allow Public networks (needed for hotspots; untrusted devices may share public Wi-Fi)"),
                    );
                    let hint = t!("需要系統管理員權限。預設只允許私人 / 網域網路的同子網路裝置連到這個播放器", "Needs administrator permission. By default only allows same-subnet devices on Private/Domain networks");
                    if ui.add_enabled_ui(!asking, |ui| crate::ui_kit::primary_button(ui, t!("允許連線…", "Allow connections…"))).inner.on_hover_text(hint).clicked() {
                        if let Ok(mut g) = self.fw.lock() {
                            g.asking = true;
                        }
                        let (fw, wake, inc_pub) = (self.fw.clone(), wake.clone(), self.fw_allow_public);
                        self.fw_asked = None; // 完成後立刻重新檢查
                        std::thread::spawn(move || {
                            let ok = crate::firewall::allow_elevated(inc_pub);
                            dbg_t(&format!("firewall rule (public={inc_pub}): {ok}"));
                            if let Ok(mut g) = fw.lock() {
                                g.asking = false;
                            }
                            wake();
                        });
                    }
                }
                Some(crate::firewall::State::BlockAll) => {
                    crate::ui_kit::warn(ui, t!("Windows 防火牆設定為封鎖這種網路的所有連入連線,手機會連不上。請到「Windows 安全性 → 防火牆與網路保護」關閉「封鎖所有連入連線」。", "Windows Firewall is set to block all incoming connections on this type of network, so the phone can't connect. Turn that off in Windows Security → Firewall & network protection."));
                }
                _ => {}
            }
        }
        #[cfg(not(windows))]
        let _ = wake;
    }
}

impl RemoteUi {
    pub fn running(&self) -> bool {
        self.server.is_some()
    }
}

impl App {
    /// 啟動時:設定為開啟就開始(只有第一個播放器視窗,避免搶連接埠)
    pub(crate) fn remote_init(&mut self) {
        if self.settings.remote_enabled && crate::is_primary() {
            self.remote_start();
        }
    }

    fn remote_url(&self) -> Option<String> {
        let s = self.remote_ui.server.as_ref()?;
        let ip = self.remote_ui.net.current()?.ip;
        let tok = self.settings.remote_token_plain();
        Some(format!("http://{ip}:{}/r/{tok}", s.port))
    }

    /// 網址有變(網路改變、使用者選了另一個網路)時重做 QR code
    fn remote_update_qr(&mut self) {
        let url = self.remote_url();
        if url.as_ref() != self.remote_ui.qr.as_ref().map(|(u, _)| u) {
            self.remote_ui.qr = url.and_then(|u| crate::net::qr_matrix(&u).map(|m| (u, m)));
        }
    }

    pub(crate) fn remote_start(&mut self) {
        let mut tok = self.settings.remote_token_plain();
        if tok.len() < 20 {
            tok = crate::net::random_token(24);
            self.settings.set_remote_token(&tok);
            self.settings_dirty = Some(Instant::now());
        }
        self.remote_ui.server = None;
        match start(self.settings.remote_port, tok, self.wake.clone()) {
            Ok(s) => {
                dbg_t(&format!("remote control listening on port {}", s.port));
                self.remote_ui.server = Some(s);
                self.remote_ui.err.clear();
                self.remote_ui.list_sig = None;
                self.remote_ui.lyrics_sig = None;
                self.remote_ui.net.refresh(true);
                self.remote_update_qr();
                dbg_t(&format!("remote addresses: {:?}", self.remote_ui.net.addrs));
            }
            Err(e) => self.remote_ui.err = e,
        }
    }

    pub(crate) fn remote_stop(&mut self) {
        self.remote_ui.server = None;
        self.remote_ui.qr = None;
    }

    /// 每一幀:執行手機送來的命令、更新給網頁讀的狀態
    pub(crate) fn remote_tick(&mut self, ctx: &egui::Context) {
        let Some(srv) = &self.remote_ui.server else { return };
        let cmds: Vec<Cmd> = srv.rx.try_iter().take(50).collect();
        let had_cmds = !cmds.is_empty();
        for c in cmds {
            dbg_t(&format!("remote: {c:?}"));
            self.last_activity = Instant::now();
            match c {
                Cmd::Act(a) => self.run_action(a, ctx),
                Cmd::Seek(t) => {
                    let t = if self.st.dur > 0.0 { t.min(self.st.dur) } else { t };
                    self.seek_abs(t, true);
                }
                Cmd::Volume(v) => self.set_volume(v),
                Cmd::Speed(s) => self.set_speed(s),
                Cmd::Sleep(0) => self.sleep_set(None),
                Cmd::Sleep(m) if m < 0 => self.sleep_set(Some(crate::sleep::SleepMode::EndOfFile)),
                Cmd::Sleep(m) => self.sleep_minutes(m as u32),
                Cmd::Play(i) => {
                    if !self.wt_intercept_play(self.play_tab, i) {
                        self.play_index(i);
                    }
                }
                Cmd::Track(kind, id) => {
                    if id.is_none_or(|i| self.tracks.iter().any(|t| t.kind == kind && t.id == i)) {
                        self.select_track(kind, id);
                    }
                }
                Cmd::EndAction(e) => {
                    if self.settings.end_action != e {
                        self.settings.end_action = e.to_string();
                        self.apply_loop();
                        self.settings_dirty = Some(Instant::now());
                    }
                }
                Cmd::Chapter(i) => self.chapter_jump(i),
                Cmd::Tab(i) => {
                    if i < self.tabs.len() {
                        self.switch_play_tab(i);
                        self.view_tab = i;
                        self.pl_touched();
                    }
                }
                Cmd::Remove(i) => self.row_edit(self.play_tab, crate::playlist::RowEdit::Remove(i)),
                Cmd::Move(a, b) => self.row_edit(self.play_tab, crate::playlist::RowEdit::Move(a, b)),
                Cmd::SubDelay(d) => self.adjust_delay("sub-delay", d),
                Cmd::LyricsSearch => self.audio_online_lyrics_ex(true, false),
                Cmd::LyricsUse(i) => self.remote_lyrics_use(i),
                Cmd::LyricsOffset(d) => self.lyrics_nudge(d),
                Cmd::LyricsTranslate => self.audio_translate_lyrics(true),
                Cmd::LyricsStyle(p) => {
                    if let Some(v) = p.size { self.settings.lyr_size = v; }
                    if let Some(v) = p.scale { self.settings.lyr_scale = v; }
                    if let Some(v) = p.anim { self.settings.lyr_anim = v; }
                    if let Some(v) = p.align { self.settings.lyr_align = v; }
                    if let Some(v) = p.color { self.settings.lyr_color = v; }
                    if let Some(v) = p.translation { self.settings.lyr_translation = v; }
                    if let Some(v) = p.romanize { self.settings.lyr_romanize = v; }
                    if let Some(v) = p.auto_translate { self.settings.lyr_auto_translate = v; }
                    if let Some(v) = p.to_trad { self.settings.lyr_to_trad = v; }
                    if let Some(v) = p.wrap { self.settings.lyr_wrap = v; }
                    if let Some(v) = p.sources { self.settings.lyr_sources = v; }
                    self.settings_dirty = Some(Instant::now());
                    self.redraw.store(true, Ordering::Release);
                }
            }
        }
        let Some(srv) = &self.remote_ui.server else { return };
        if !srv.shared.lock().is_ok_and(|g| g.watched()) {
            self.remote_ui.last_push = None; // 下一個來讀的馬上更新
            return;
        }
        if !had_cmds && self.remote_ui.last_push.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
            ctx.request_repaint_after(Duration::from_millis(310));
            return;
        }
        self.remote_ui.last_push = Some(Instant::now());
        let rev = self.pl_rev();
        let list = if self.remote_ui.list_sig != Some(rev) {
            self.remote_ui.list_sig = Some(rev);
            self.remote_ui.list_ver += 1;
            let names: Vec<String> = self.playlist.iter().take(3000).map(|p| self.yt_titles.get(p).cloned().unwrap_or_else(|| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned()))).collect();
            Some(serde_json::to_string(&names).unwrap_or_default())
        } else {
            None
        };
        let lsig = self.remote_lyrics_sig();
        let lyrics_json = if self.remote_ui.lyrics_sig != Some(lsig) {
            self.remote_ui.lyrics_sig = Some(lsig);
            self.remote_ui.lyrics_ver += 1;
            Some(self.remote_lyrics_json())
        } else {
            None
        };
        let m = &self.audio.meta;
        let title = if !m.icy.is_empty() { m.icy.clone() } else if !m.title.is_empty() { m.title.clone() } else if self.cur_path.is_some() { self.st.title.clone() } else { String::new() };
        let live_pos = self.st.pos + self.pos_at.elapsed().as_secs_f64().min(0.5) * if self.st.paused { 0.0 } else { self.st.speed };
        let [lr, lg, lb] = self.settings.lyr_color;
        let all_sources: Vec<serde_json::Value> = crate::lyrics::Source::ALL.iter().map(|s| serde_json::json!([s.id(), s.name()])).collect();
        let ly_style = serde_json::json!({
            "size": self.settings.lyr_size,
            "scale": self.settings.lyr_scale,
            "anim": self.settings.lyr_anim,
            "align": self.settings.lyr_align,
            "color": format!("#{lr:02x}{lg:02x}{lb:02x}"),
            "tr": self.settings.lyr_translation,
            "rm": self.settings.lyr_romanize,
            "autoTr": self.settings.lyr_auto_translate,
            "toTrad": self.settings.lyr_to_trad,
            "wrap": self.settings.lyr_wrap,
            "sources": self.settings.lyr_sources,
            "allSources": all_sources,
        });
        let state = serde_json::json!({
            "title": title, "artist": m.artist, "album": m.album, "pos": live_pos, "dur": self.st.dur, "paused": self.st.paused,
            "vol": self.st.volume.round(), "mute": self.st.mute, "speed": self.st.speed, "sleep": self.sleep.badge(),
            "idx": self.idx, "n": self.playlist.len(), "lv": self.remote_ui.list_ver, "lyv": self.remote_ui.lyrics_ver,
            "lyOff": self.audio.offset, "isAudio": self.audio_mode().is_some(), "lyStyle": ly_style,
            "fs": self.fullscreen, "ao": self.audio.forced,
            "audio": self.remote_tracks("audio"), "subs": self.remote_tracks("sub"),
            "aid": self.aid.parse::<i64>().ok(), "sid": self.sid.parse::<i64>().ok(),
            "chapters": self.chapters.iter().take(500).map(|c| serde_json::json!({"t": c.title, "at": c.time})).collect::<Vec<_>>(),
            "chapter": self.st.chapter, "end": self.settings.end_action, "ab": [self.ab.0, self.ab.1],
            "tabs": self.tabs.iter().map(|t| t.name.clone()).collect::<Vec<_>>(), "tab": self.play_tab,
            "subdelay": self.sub_delay, "loaded": self.st.loaded,
        })
        .to_string();
        if let Some(srv) = &self.remote_ui.server {
            if let Ok(mut g) = srv.shared.lock() {
                g.state = state;
                g.pushes += 1;
                if let Some(l) = list {
                    g.list = l;
                }
                if let Some(ly) = lyrics_json {
                    g.lyrics = ly;
                }
            }
        }
        // 背景執行緒收到命令時會喚醒畫面;這裡只需要定期更新狀態
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// 給網頁的軌道清單:[{id, label}]
    fn remote_tracks(&self, kind: &str) -> Vec<serde_json::Value> {
        self.tracks.iter().filter(|t| t.kind == kind).take(100).map(|t| serde_json::json!({"id": t.id, "l": t.label()})).collect()
    }

    pub(crate) fn remote_window(&mut self, ctx: &egui::Context) {
        if !self.remote_ui.open {
            return;
        }
        let mut open = true;
        crate::ui_kit::dialog(
            ctx,
            t!("手機遙控", "Phone remote"),
            &mut open,
            380.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
            let pal = crate::theme::palette(ui);
            ui.set_max_width(360.0);
            let mut on = self.remote_ui.running();
            if ui.checkbox(&mut on, t!("開啟手機遙控", "Enable phone remote")).changed() {
                self.settings.remote_enabled = on;
                self.settings.save();
                if on {
                    self.remote_start();
                } else {
                    self.remote_stop();
                }
            }
            if !self.remote_ui.err.is_empty() {
                ui.label(RichText::new(&self.remote_ui.err).color(pal.danger));
            }
            if self.remote_ui.running() {
                self.remote_ui.net.refresh(false);
                self.remote_ui.net.ui(ui, &self.wake);
                self.remote_update_qr();
            }
            if let Some((url, m)) = &self.remote_ui.qr {
                ui.add_space(6.0);
                ui.label(t!("用手機相機掃描,或在手機瀏覽器輸入網址:", "Scan with your phone's camera, or type the address in the phone's browser:"));
                ui.vertical_centered(|ui| crate::net::draw_qr(ui, m, 220.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(url).monospace().small());
                    if ui.small_button(t!("複製", "Copy")).clicked() {
                        ui.ctx().copy_text(url.clone());
                    }
                });
            } else if self.remote_ui.running() {
                ui.label(t!("找不到這台電腦的區域網路位址", "Couldn't find this computer's local network address"));
            }
            ui.add_space(4.0);
            crate::settingswin::note(ui, t!("手機和電腦要連在同一個網路:同一個 Wi-Fi、電腦連到手機的熱點,或手機連到電腦的行動熱點都可以。只接受區域網路的連線,網址裡含有隨機存取碼;網址外流時請按「重新產生網址」。", "The phone and computer must be on the same network: the same Wi-Fi, the computer on the phone's hotspot, or the phone on the computer's hotspot. Only local-network connections are accepted and the address contains a random access code; if it leaks, press 'New address'."));
            ui.horizontal(|ui| {
                ui.label(t!("連接埠", "Port"));
                let mut port = self.settings.remote_port;
                if ui.add(egui::DragValue::new(&mut port).range(1024..=65000)).changed() {
                    self.settings.remote_port = port;
                    self.settings_dirty = Some(Instant::now());
                }
                if self.remote_ui.running() && ui.button(t!("套用", "Apply")).clicked() {
                    self.remote_start();
                }
            });
            if ui.button(t!("重新產生網址", "New address")).on_hover_text(t!("換一組存取碼,舊的網址就不能用了", "Use a new access code; the old address stops working")).clicked() {
                let tok = crate::net::random_token(24);
                self.settings.set_remote_token(&tok);
                self.settings.save();
                if self.remote_ui.running() {
                    self.remote_start();
                }
            }
        });
        if !open {
            self.remote_ui.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        assert_eq!(parse_cmd(r#"{"a":"play_pause"}"#), Some(Cmd::Act(Act::PlayPause)));
        assert_eq!(parse_cmd(r#"{"a":"open_file"}"#), None, "dialogs aren't allowed from the phone");
        assert_eq!(parse_cmd(r#"{"a":"nope"}"#), None);
        assert_eq!(parse_cmd(r#"{"seek":-5}"#), Some(Cmd::Seek(0.0)));
        assert_eq!(parse_cmd(r#"{"vol":150}"#), Some(Cmd::Volume(100.0)));
        assert_eq!(parse_cmd(r#"{"speed":1.5}"#), Some(Cmd::Speed(1.5)));
        assert_eq!(parse_cmd(r#"{"sleep":-1}"#), Some(Cmd::Sleep(-1)));
        assert_eq!(parse_cmd(r#"{"play":3}"#), Some(Cmd::Play(3)));
        assert_eq!(parse_cmd(r#"{"play":-3}"#), None);
        assert_eq!(parse_cmd("garbage"), None);
        assert_eq!(parse_cmd(r#"{"a":"ab_loop"}"#), Some(Cmd::Act(Act::AbLoop)));
        assert_eq!(parse_cmd(r#"{"a":"open_url"}"#), None);
        assert_eq!(parse_cmd(r#"{"a":"settings"}"#), None);
        assert_eq!(parse_cmd(r#"{"track":"audio","id":2}"#), Some(Cmd::Track("audio", Some(2))));
        assert_eq!(parse_cmd(r#"{"track":"sub","id":null}"#), Some(Cmd::Track("sub", None)));
        assert_eq!(parse_cmd(r#"{"track":"audio"}"#), None, "audio can't be turned off");
        assert_eq!(parse_cmd(r#"{"track":"video","id":1}"#), None);
        assert_eq!(parse_cmd(r#"{"track":"sub","id":"x"}"#), None);
        assert_eq!(parse_cmd(r#"{"end":"loop"}"#), Some(Cmd::EndAction("loop")));
        assert_eq!(parse_cmd(r#"{"end":"loop_all"}"#), Some(Cmd::EndAction("loop_all")));
        assert_eq!(parse_cmd(r#"{"end":"rm -rf"}"#), None);
        assert_eq!(parse_cmd(r#"{"chapter":2}"#), Some(Cmd::Chapter(2)));
        assert_eq!(parse_cmd(r#"{"chapter":-1}"#), None);
        assert_eq!(parse_cmd(r#"{"tab":1}"#), Some(Cmd::Tab(1)));
        assert_eq!(parse_cmd(r#"{"remove":0}"#), Some(Cmd::Remove(0)));
        assert_eq!(parse_cmd(r#"{"move":[3,1]}"#), Some(Cmd::Move(3, 1)));
        assert_eq!(parse_cmd(r#"{"move":[3]}"#), None);
        assert_eq!(parse_cmd(r#"{"move":[-1,2]}"#), None);
        assert_eq!(parse_cmd(r#"{"subdelay":-9}"#), Some(Cmd::SubDelay(-5.0)));
        assert_eq!(parse_cmd(r#"{"ly_search":true}"#), Some(Cmd::LyricsSearch));
        assert_eq!(parse_cmd(r#"{"ly_use":2}"#), Some(Cmd::LyricsUse(2)));
        assert_eq!(parse_cmd(r#"{"ly_offset":0.5}"#), Some(Cmd::LyricsOffset(0.5)));
        assert_eq!(parse_cmd(r#"{"ly_translate":true}"#), Some(Cmd::LyricsTranslate));
        assert_eq!(
            parse_cmd(r##"{"ly_style":{"size":20,"anim":"glow","align":"center","color":"#10a0ff","rm":true,"sources":["betterlyrics","qq","lrclib"]}}"##),
            Some(Cmd::LyricsStyle(LyricsStylePatch {
                size: Some(20.0),
                anim: Some("glow".into()),
                align: Some("center".into()),
                color: Some([0x10, 0xa0, 0xff]),
                romanize: Some(true),
                sources: Some(vec!["betterlyrics".into(), "lrclib".into()]),
                ..Default::default()
            }))
        );
        assert_eq!(parse_cmd(r#"{"ly_style":{"anim":"evil"}}"#), None);
    }

    #[test]
    fn token_compare() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
    }

    #[test]
    fn page_fills_placeholders() {
        let p = page("tok123");
        assert!(p.contains("\"tok123\"") && !p.contains("{{"));
    }

    #[test]
    fn serves_over_http() {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let srv = start(18780, "t0ken-for-test-xxxxxxxx".into(), wake).expect("bind");
        srv.shared.lock().unwrap().state = r#"{"pos":1}"#.into();
        srv.shared.lock().unwrap().lyrics = r#"{"has":true,"lines":[]}"#.into();
        let get = |path: &str, body: Option<&str>| -> String {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            let host = format!("127.0.0.1:{}", srv.port);
            let req = match body {
                Some(b) => format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()),
                None => format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            };
            c.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            out
        };
        let raw = |req: &str| -> String {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            c.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            out
        };
        assert!(raw("GET /api/t0ken-for-test-xxxxxxxx/state HTTP/1.1\r\nHost: evil.example\r\n\r\n").starts_with("HTTP/1.1 403"));
        assert!(raw(&format!("POST /api/t0ken-for-test-xxxxxxxx/cmd HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Site: cross-site\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}", srv.port)).starts_with("HTTP/1.1 403"));
        assert!(raw(&format!("POST /api/t0ken-for-test-xxxxxxxx/cmd HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\n{{\"a\":\"mute\"}}", srv.port)).starts_with("HTTP/1.1 415"));
        assert!(get("/api/t0ken-for-test-xxxxxxxx/state", None).ends_with(r#"{"pos":1}"#));
        assert!(get("/api/t0ken-for-test-xxxxxxxx/lyrics", None).ends_with(r#"{"has":true,"lines":[]}"#));
        assert!(get("/api/wrong/state", None).starts_with("HTTP/1.1 404"));
        assert!(srv.shared.lock().unwrap().watched());
        // 很久沒有人讀之後:等播放器更新過才回,不回舊的狀態
        srv.shared.lock().unwrap().polled = None;
        let sh = srv.shared.clone();
        let player = std::thread::spawn(move || {
            while !sh.lock().unwrap().watched() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut g = sh.lock().unwrap();
            g.state = r#"{"pos":2}"#.into();
            g.pushes += 1;
        });
        assert!(get("/api/t0ken-for-test-xxxxxxxx/state", None).ends_with(r#"{"pos":2}"#));
        player.join().unwrap();
        assert!(get("/r/t0ken-for-test-xxxxxxxx", None).contains("<!doctype html>"));
        assert!(get("/api/t0ken-for-test-xxxxxxxx/cmd", Some(r#"{"a":"mute"}"#)).starts_with("HTTP/1.1 204"));
        assert_eq!(srv.rx.recv_timeout(Duration::from_secs(2)).unwrap(), Cmd::Act(Act::Mute));
    }

    #[test]
    fn rejects_truncated_post() {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let srv = start(18790, "t0ken-trunc-test-xxxxxxx".into(), wake).expect("bind");
        let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
        let body = r#"{"a":"mute"} "#; // 13 bytes, Content-Length claims 50
        assert_eq!(body.len(), 13);
        let req = format!(
            "POST /api/t0ken-trunc-test-xxxxxxx/cmd HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n{body}",
            srv.port
        );
        c.write_all(req.as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        assert!(out.is_empty(), "truncated POST must be rejected without a 2xx response, got: {out:?}");
        assert!(srv.rx.try_recv().is_err(), "truncated POST must not enqueue a command");
    }

    #[test]
    fn empty_state_returns_503() {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let srv = start(18795, "t0ken-empty-state-xxxxxx".into(), wake).expect("bind");
        let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
        let req = format!("GET /api/t0ken-empty-state-xxxxxx/state HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", srv.port);
        c.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 503"), "expected 503 for empty state, got: {out:?}");
        assert!(out.contains("Content-Type: application/json"));
        assert!(out.ends_with("{}"));
    }
}
