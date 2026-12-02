//! 手機遙控:在區域網路開一個小網頁(HTTP),用手機的瀏覽器掃 QR code 就能控制播放。
//!
//! - 只接受區域網路(私有位址 / Tailscale)的連線;網址裡有隨機的存取碼,猜不到就只會拿到 404。
//! - 不另外裝套件:標準函式庫的 TcpListener,每個連線一個短命的執行緒(同時最多 16 個)。
//! - 播放器每 0.3 秒把狀態寫成 JSON 放在共享的地方,網頁每秒來讀;按鈕送出的命令經 channel 交給 UI 執行緒。

use super::*;
use crate::keymap::{self, Act};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, Sender};

const PAGE: &str = include_str!("remote.html");
pub const DEFAULT_PORT: u16 = 8780;
const MAX_CONN: usize = 16;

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
        return ["stop", "next", "loop"].into_iter().find(|x| *x == e).map(Cmd::EndAction);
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
    None
}

/// 不依長度以外的內容提早結束的比較(存取碼)
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Default)]
struct Shared {
    state: String,
    list: String,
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
    for p in port..port.saturating_add(10) {
        match TcpListener::bind(("0.0.0.0", p)) {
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
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop2, shared2) = (stop.clone(), shared.clone());
    let active = Arc::new(AtomicUsize::new(0));
    let thread = std::thread::Builder::new()
        .name("remote-http".into())
        .spawn(move || {
            while !stop2.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((s, addr)) => {
                        if !crate::net::is_lan_peer(addr.ip()) || active.load(Ordering::Acquire) >= MAX_CONN {
                            continue; // 直接關閉
                        }
                        active.fetch_add(1, Ordering::AcqRel);
                        let (tok, tx, sh, wk, act, st) = (token.clone(), tx.clone(), shared2.clone(), wake.clone(), active.clone(), stop2.clone());
                        let _ = std::thread::Builder::new().name("remote-conn".into()).spawn(move || {
                            if !st.load(Ordering::Acquire) {
                                handle(s, &tok, &tx, &sh, &*wk);
                            }
                            act.fetch_sub(1, Ordering::AcqRel);
                        });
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
    body: String,
}

fn read_request(s: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let head_end = loop {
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
    let len = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if len > 4096 {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    Some(Request { method, path, body: String::from_utf8(body).ok()? })
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
    let _ = s.flush();
}

fn page(token: &str) -> String {
    let en = crate::i18n::en();
    let l = |zh: &str, e: &str| if en { e.to_string() } else { zh.to_string() };
    let strings = serde_json::json!({
        "speed": l("速度", "Speed"), "sleep": l("睡眠定時", "Sleep timer"), "off": l("關閉", "Off"), "min": l("分鐘", "min"),
        "eof": l("播完這部", "After this one"), "fs": l("全螢幕", "Fullscreen"), "ao": l("只播聲音", "Audio only"),
        "sub": l("字幕", "Subtitles"), "aud": l("音軌", "Audio track"), "list": l("播放清單", "Playlist"),
        "lost": l("和播放器的連線中斷", "Lost connection to the player"), "nothing": l("沒有播放中的影片", "Nothing playing"),
        "playback": l("播放", "Playback"), "as": l("音訊與字幕", "Audio & subtitles"), "video": l("畫面", "Video"),
        "start": l("開頭", "Start"), "fback": l("上一格", "◂ Frame"), "ffwd": l("下一格", "Frame ▸"), "ab": l("A-B 循環", "A-B loop"),
        "end": l("播放完畢後", "When it ends"), "e_stop": l("停止", "Stop"), "e_next": l("播放下一個", "Play next"), "e_loop": l("單檔循環", "Loop this file"),
        "chapter": l("章節", "Chapter"), "pchap": l("上一章", "Prev chapter"), "nchap": l("下一章", "Next chapter"), "skip": l("略過片段", "Skip segment"),
        "bprev": l("上一個書籤", "Prev bookmark"), "badd": l("加書籤", "Add bookmark"), "bnext": l("下一個書籤", "Next bookmark"),
        "sdelay": l("字幕延遲", "Subtitle delay"), "svis": l("顯示 / 隱藏字幕", "Show / hide subs"), "danmaku": l("彈幕", "Danmaku"),
        "zreset": l("重置縮放", "Reset zoom"), "rot": l("旋轉 90°", "Rotate 90°"), "shot": l("截圖", "Screenshot"),
        "tab": l("播放中的分頁", "Playing tab"), "rmq": l("從清單移除?", "Remove from the playlist?"),
    });
    PAGE.replace("{{LANG}}", if en { "en" } else { "zh-Hant" }).replace("{{TOKEN}}", token).replace("{{STRINGS}}", &strings.to_string())
}

fn handle(mut s: TcpStream, token: &str, tx: &Sender<Cmd>, shared: &Mutex<Shared>, wake: &(dyn Fn() + Send + Sync)) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(req) = read_request(&mut s) else { return };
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
            let body = shared.lock().map(|g| g.state.clone()).unwrap_or_default();
            respond(&mut s, "200 OK", "application/json", body.as_bytes());
        }
        ("GET", ["api", t, "list"]) if same(t, token) => {
            let body = shared.lock().map(|g| g.list.clone()).unwrap_or_default();
            respond(&mut s, "200 OK", "application/json", if body.is_empty() { b"[]" } else { body.as_bytes() });
        }
        ("POST", ["api", t, "cmd"]) if same(t, token) => match parse_cmd(&req.body) {
            Some(c) => {
                let _ = tx.send(c);
                wake();
                respond(&mut s, "204 No Content", "text/plain", b"");
            }
            None => respond(&mut s, "400 Bad Request", "text/plain", b"bad command"),
        },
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
    last_push: Option<Instant>,
    /// 上次送出的清單版本(App::pl_rev)
    list_sig: Option<u64>,
    list_ver: u64,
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
        let ip = crate::net::local_ipv4().map(|i| i.to_string()).unwrap_or_else(|| "127.0.0.1".into());
        Some(format!("http://{ip}:{}/r/{}", s.port, self.settings.remote_token))
    }

    pub(crate) fn remote_start(&mut self) {
        if self.settings.remote_token.len() < 20 {
            self.settings.remote_token = crate::net::random_token(24);
        }
        self.remote_ui.server = None;
        match start(self.settings.remote_port, self.settings.remote_token.clone(), self.wake.clone()) {
            Ok(s) => {
                dbg_t(&format!("remote control listening on port {}", s.port));
                self.remote_ui.server = Some(s);
                self.remote_ui.err.clear();
                self.remote_ui.list_sig = None;
                self.remote_ui.qr = self.remote_url().and_then(|u| crate::net::qr_matrix(&u).map(|m| (u, m)));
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
            }
        }
        if self.remote_ui.last_push.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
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
        let m = &self.audio.meta;
        let title = if !m.icy.is_empty() { m.icy.clone() } else if !m.title.is_empty() { m.title.clone() } else if self.cur_path.is_some() { self.st.title.clone() } else { String::new() };
        let state = serde_json::json!({
            "title": title, "artist": m.artist, "pos": self.st.pos, "dur": self.st.dur, "paused": self.st.paused,
            "vol": self.st.volume.round(), "mute": self.st.mute, "speed": self.st.speed, "sleep": self.sleep.badge(),
            "idx": self.idx, "n": self.playlist.len(), "lv": self.remote_ui.list_ver, "fs": self.fullscreen, "ao": self.audio.forced,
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
                if let Some(l) = list {
                    g.list = l;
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
            crate::settingswin::note(ui, t!("手機和電腦要連在同一個區域網路(Wi-Fi)。第一次開啟時 Windows 防火牆可能會詢問,請允許「私人網路」。只接受區域網路的連線,網址裡含有隨機存取碼;網址外流時請按「重新產生網址」。", "The phone and computer must be on the same local network (Wi-Fi). The first time, Windows Firewall may ask: allow 'Private networks'. Only local-network connections are accepted and the address contains a random access code; if it leaks, press 'New address'."));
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
                self.settings.remote_token = crate::net::random_token(24);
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
        assert_eq!(parse_cmd(r#"{"end":"rm -rf"}"#), None);
        assert_eq!(parse_cmd(r#"{"chapter":2}"#), Some(Cmd::Chapter(2)));
        assert_eq!(parse_cmd(r#"{"chapter":-1}"#), None);
        assert_eq!(parse_cmd(r#"{"tab":1}"#), Some(Cmd::Tab(1)));
        assert_eq!(parse_cmd(r#"{"remove":0}"#), Some(Cmd::Remove(0)));
        assert_eq!(parse_cmd(r#"{"move":[3,1]}"#), Some(Cmd::Move(3, 1)));
        assert_eq!(parse_cmd(r#"{"move":[3]}"#), None);
        assert_eq!(parse_cmd(r#"{"move":[-1,2]}"#), None);
        assert_eq!(parse_cmd(r#"{"subdelay":-9}"#), Some(Cmd::SubDelay(-5.0)));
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
        let get = |path: &str, body: Option<&str>| -> String {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            let req = match body {
                Some(b) => format!("POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{b}", b.len()),
                None => format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"),
            };
            c.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            out
        };
        assert!(get("/api/t0ken-for-test-xxxxxxxx/state", None).ends_with(r#"{"pos":1}"#));
        assert!(get("/api/wrong/state", None).starts_with("HTTP/1.1 404"));
        assert!(get("/r/t0ken-for-test-xxxxxxxx", None).contains("<!doctype html>"));
        assert!(get("/api/t0ken-for-test-xxxxxxxx/cmd", Some(r#"{"a":"mute"}"#)).starts_with("HTTP/1.1 204"));
        assert_eq!(srv.rx.recv_timeout(Duration::from_secs(2)).unwrap(), Cmd::Act(Act::Mute));
    }
}
