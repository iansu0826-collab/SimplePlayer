//! 一起看:幾台電腦同步播放同一部影片(暫停、播放、跳轉、速度)。
//!
//! 一台當主持人(開房間,TCP 伺服器),其他人輸入主持人的位址與 6 位數房間代碼加入。
//! 訊息是一行一個 JSON。主持人每秒(以及有變化時立刻)送出目前的播放狀態,
//! 加入的人依狀態調整:暫停狀態不同就跟著改,位置差超過 1 秒(串流 2 秒)就跳過去。
//! 任何人暫停 / 跳轉都會送給主持人,主持人執行後再廣播給所有人。
//!
//! 網址(YouTube 等)會自動開啟主持人正在看的那一部;本機檔案只比對檔名,每個人要自己有同一個檔案。

use super::*;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, Sender};

pub const DEFAULT_PORT: u16 = 8781;
const PROTO: u32 = 1;
const MAX_PEERS: usize = 16;
const MAX_LINE: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    Hello { code: String, name: String, v: u32 },
    Welcome { host: String },
    Reject { why: String },
    State { pos: f64, paused: bool, speed: f64, media: String, title: String, dur: f64 },
    /// 加入的人要求主持人:op = "pause" | "play" | "seek"
    Req { op: String, pos: f64 },
    Peers { names: Vec<String> },
    Ping { ts: u64 },
    Pong { ts: u64 },
}

impl Msg {
    fn line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// 網路執行緒 → UI 執行緒
#[derive(Debug)]
enum Ev {
    Msg(u64, Msg),
    Joined(u64, String),
    Left(u64),
    Closed(String),
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 讀一行(上限 MAX_LINE);連線結束或格式錯誤回傳 None
fn read_msg(r: &mut BufReader<TcpStream>) -> Option<Result<Msg, ()>> {
    let mut buf = Vec::new();
    loop {
        let avail = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if avail.is_empty() {
            return None;
        }
        let (take, done) = match avail.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (avail.len(), false),
        };
        buf.extend_from_slice(&avail[..take]);
        r.consume(take);
        if buf.len() > MAX_LINE {
            return None;
        }
        if done {
            break;
        }
    }
    let s = String::from_utf8(buf).ok()?;
    Some(serde_json::from_str(s.trim()).map_err(|_| ()))
}

/// 每個連線一個寫入執行緒,UI 執行緒只把要送的行丟進 channel(不會被慢的連線卡住)
fn spawn_writer(mut s: TcpStream) -> Sender<String> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = std::thread::Builder::new().name("wt-write".into()).spawn(move || {
        for line in rx {
            if s.write_all(line.as_bytes()).and_then(|_| s.write_all(b"\n")).is_err() {
                break;
            }
        }
        let _ = s.shutdown(Shutdown::Both);
    });
    tx
}

struct Peer {
    id: u64,
    name: String,
    tx: Sender<String>,
    sock: TcpStream,
}

pub struct Host {
    stop: Arc<AtomicBool>,
    pub port: u16,
    pub code: String,
    peers: Arc<Mutex<Vec<Peer>>>,
    rx: Receiver<Ev>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(ps) = self.peers.lock() {
            for p in ps.iter() {
                let _ = p.sock.shutdown(Shutdown::Both);
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Host {
    fn broadcast(&self, m: &Msg) {
        let line = m.line();
        if let Ok(ps) = self.peers.lock() {
            for p in ps.iter() {
                let _ = p.tx.send(line.clone());
            }
        }
    }

    fn names(&self) -> Vec<String> {
        self.peers.lock().map(|ps| ps.iter().map(|p| p.name.clone()).collect()).unwrap_or_default()
    }

    fn start(port: u16, host_name: String, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Host, String> {
        let mut found = None;
        let mut last_err = String::new();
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
        let code = crate::net::random_code();
        let stop = Arc::new(AtomicBool::new(false));
        let peers: Arc<Mutex<Vec<Peer>>> = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop2, peers2, code2) = (stop.clone(), peers.clone(), code.clone());
        let handshaking = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let thread = std::thread::Builder::new()
            .name("wt-host".into())
            .spawn(move || {
                let mut next_id = 1u64;
                while !stop2.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((s, addr)) => {
                            let full = peers2.lock().map(|p| p.len() >= MAX_PEERS).unwrap_or(true);
                            if !crate::net::is_lan_peer(addr.ip()) || full || handshaking.load(Ordering::Acquire) >= 8 {
                                continue;
                            }
                            let id = next_id;
                            next_id += 1;
                            let (tx, peers, code, wake, st, hs, hn) = (tx.clone(), peers2.clone(), code2.clone(), wake.clone(), stop2.clone(), handshaking.clone(), host_name.clone());
                            hs.fetch_add(1, Ordering::AcqRel);
                            let _ = std::thread::Builder::new().name("wt-peer".into()).spawn(move || host_conn(s, id, &code, &hn, &peers, &tx, &*wake, &st, &hs));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(60)),
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Host { stop, port, code, peers, rx, thread: Some(thread) })
    }
}

fn host_conn(
    s: TcpStream,
    id: u64,
    code: &str,
    host_name: &str,
    peers: &Mutex<Vec<Peer>>,
    tx: &Sender<Ev>,
    wake: &(dyn Fn() + Send + Sync),
    stop: &AtomicBool,
    handshaking: &std::sync::atomic::AtomicUsize,
) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(ws) = s.try_clone() else {
        handshaking.fetch_sub(1, Ordering::AcqRel);
        return;
    };
    let Ok(sock) = s.try_clone() else {
        handshaking.fetch_sub(1, Ordering::AcqRel);
        return;
    };
    let mut r = BufReader::new(s);
    let out = spawn_writer(ws);
    let hello = read_msg(&mut r);
    let name = match hello {
        Some(Ok(Msg::Hello { code: c, name, v })) if v == PROTO && c.trim() == code => features::clip_text(name.trim(), 40),
        Some(Ok(Msg::Hello { v, .. })) if v != PROTO => {
            let _ = out.send(Msg::Reject { why: "version".into() }.line());
            handshaking.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        _ => {
            // 代碼錯誤:慢慢回,避免被一直猜
            std::thread::sleep(Duration::from_secs(1));
            let _ = out.send(Msg::Reject { why: "code".into() }.line());
            handshaking.fetch_sub(1, Ordering::AcqRel);
            return;
        }
    };
    handshaking.fetch_sub(1, Ordering::AcqRel);
    let name = if name.is_empty() { tf!("訪客 {id}", "Guest {id}") } else { name };
    let _ = out.send(Msg::Welcome { host: host_name.to_string() }.line());
    if let Ok(mut ps) = peers.lock() {
        ps.push(Peer { id, name: name.clone(), tx: out.clone(), sock });
    }
    let _ = tx.send(Ev::Joined(id, name));
    wake();
    // 加入的人每 2 秒 ping 一次;30 秒沒有任何訊息就當作斷線
    let _ = r.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
    while !stop.load(Ordering::Acquire) {
        match read_msg(&mut r) {
            Some(Ok(Msg::Ping { ts })) => {
                let _ = out.send(Msg::Pong { ts }.line());
            }
            Some(Ok(m @ Msg::Req { .. })) => {
                let _ = tx.send(Ev::Msg(id, m));
                wake();
            }
            Some(_) => {}
            None => break,
        }
    }
    if let Ok(mut ps) = peers.lock() {
        ps.retain(|p| p.id != id);
    }
    let _ = tx.send(Ev::Left(id));
    wake();
}

pub struct Guest {
    stop: Arc<AtomicBool>,
    tx: Sender<String>,
    rx: Receiver<Ev>,
    sock: Arc<Mutex<Option<TcpStream>>>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(g) = self.sock.lock() {
            if let Some(s) = g.as_ref() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Guest {
    fn send(&self, m: &Msg) {
        let _ = self.tx.send(m.line());
    }

    /// 在背景連線(不卡住畫面);結果以 Joined / Closed 事件送回
    fn connect(host: String, port: u16, code: String, name: String, wake: Arc<dyn Fn() + Send + Sync>) -> Guest {
        let stop = Arc::new(AtomicBool::new(false));
        let (ev_tx, rx) = std::sync::mpsc::channel();
        let (tx, out_rx) = std::sync::mpsc::channel::<String>();
        let sock: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
        let (stop2, sock2) = (stop.clone(), sock.clone());
        let _ = std::thread::Builder::new().name("wt-guest".into()).spawn(move || {
            let fail = |why: String| {
                let _ = ev_tx.send(Ev::Closed(why));
                wake();
            };
            let addrs: Vec<_> = match (host.as_str(), port).to_socket_addrs() {
                Ok(a) => a.collect(),
                Err(e) => return fail(tf!("找不到 {host}:{e}", "Can't find {host}: {e}")),
            };
            let Some(s) = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(5)).ok()) else {
                return fail(tf!("無法連線到 {host}:{port}(主持人的房間有開著嗎?防火牆有允許嗎?)", "Can't connect to {host}:{port} (is the host's room open? does the firewall allow it?)"));
            };
            if stop2.load(Ordering::Acquire) {
                return;
            }
            let _ = s.set_nodelay(true);
            let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
            let (Ok(ws), Ok(ks)) = (s.try_clone(), s.try_clone()) else { return fail("socket".into()) };
            if let Ok(mut g) = sock2.lock() {
                *g = Some(ks);
            }
            let mut ws = ws;
            let _ = ws.set_write_timeout(Some(Duration::from_secs(5)));
            if ws.write_all(format!("{}\n", Msg::Hello { code, name, v: PROTO }.line()).as_bytes()).is_err() {
                return fail(t!("連線中斷", "Connection lost").into());
            }
            let mut r = BufReader::new(s);
            match read_msg(&mut r) {
                Some(Ok(Msg::Welcome { host: hn })) => {
                    let _ = ev_tx.send(Ev::Joined(0, features::clip_text(&hn, 40)));
                    wake();
                }
                Some(Ok(Msg::Reject { why })) if why == "version" => return fail(t!("雙方的播放器版本不同,請更新到同一版", "The players are different versions; update both to the same version").into()),
                Some(Ok(Msg::Reject { .. })) => return fail(t!("房間代碼錯誤", "Wrong room code").into()),
                _ => return fail(t!("對方沒有回應(不是簡易播放器的房間?)", "No answer (not a SimplePlayer room?)").into()),
            }
            // 寫入:UI 執行緒丟進 channel 的行
            let _ = std::thread::Builder::new().name("wt-write".into()).spawn(move || {
                for line in out_rx {
                    if ws.write_all(line.as_bytes()).and_then(|_| ws.write_all(b"\n")).is_err() {
                        break;
                    }
                }
                let _ = ws.shutdown(Shutdown::Both);
            });
            loop {
                match read_msg(&mut r) {
                    Some(Ok(m)) => {
                        let _ = ev_tx.send(Ev::Msg(0, m));
                        wake();
                    }
                    Some(Err(())) => {}
                    None => break,
                }
            }
            if !stop2.load(Ordering::Acquire) {
                fail(t!("和主持人的連線中斷", "Lost connection to the host").into());
            }
        });
        Guest { stop, tx, rx, sock }
    }
}

#[derive(Default)]
enum Role {
    #[default]
    None,
    Host(Host),
    Guest(Guest),
}

/// 主持人送來的最新狀態與收到的時間
struct HostState {
    pos: f64,
    paused: bool,
    speed: f64,
    media: String,
    title: String,
    at: Instant,
}

#[derive(Default)]
pub struct WtState {
    pub open: bool,
    role: Role,
    join_addr: String,
    join_code: String,
    status: String,
    peers: Vec<(u64, String)>,
    /// 加入的人:已通過房間代碼
    connected: bool,
    host_name: String,
    host_names: Vec<String>,
    // 偵測自己這邊的操作(和上一格比)
    last: Option<(f64, bool, Instant, Option<PathBuf>)>,
    /// 套用對方狀態造成的變化,這段時間內不當成自己的操作
    suppress_until: Option<Instant>,
    last_broadcast: Option<Instant>,
    rtt: Option<f64>,
    last_ping: Option<Instant>,
    host_state: Option<HostState>,
    /// 加入的人:主持人播的不是同一部(標題)
    mismatch: Option<String>,
    /// 已經為了跟上主持人而開啟的網址
    opened: Option<String>,
}

impl WtState {
    pub fn active(&self) -> bool {
        !matches!(self.role, Role::None)
    }
}

/// 自己這邊的變化
#[derive(Debug, PartialEq)]
enum Local {
    Pause(bool),
    Seek(f64),
}

/// 兩次檢查之間位置跳了多少才算「跳轉」:正常播放的前進量以外還差 1.5 秒,而且真的移動了 1 秒以上
/// (緩衝時位置停住不算)
fn is_jump(prev: f64, now: f64, elapsed: f64, speed: f64, paused: bool) -> bool {
    let d = now - prev;
    let natural = if paused { 0.0 } else { elapsed * speed };
    (d - natural).abs() > 1.5 && d.abs() > 1.0
}

/// 加入的人應該在的位置(主持人的位置 + 傳送延遲 + 收到之後經過的時間)
fn expected_pos(host_pos: f64, paused: bool, speed: f64, since_recv: f64, rtt: f64) -> f64 {
    if paused {
        host_pos
    } else {
        host_pos + (since_recv + rtt / 2.0) * speed
    }
}

impl App {
    /// 這部影片在「一起看」裡的名稱:網址用完整網址,本機檔案用檔名
    fn wt_media(&self) -> String {
        match &self.cur_path {
            Some(p) if is_url_path(p) => p.to_string_lossy().into_owned(),
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => String::new(),
        }
    }

    fn wt_state_msg(&self, pos: Option<f64>) -> Msg {
        Msg::State {
            pos: pos.unwrap_or(self.st.pos),
            paused: self.st.paused,
            speed: self.st.speed,
            media: self.wt_media(),
            title: features::clip_text(&self.st.title, 200),
            dur: self.st.dur,
        }
    }

    fn wt_name(&self) -> String {
        let n = self.settings.wt_name.trim();
        if !n.is_empty() {
            return features::clip_text(n, 40);
        }
        std::env::var("COMPUTERNAME").map(|c| features::clip_text(&c, 40)).unwrap_or_else(|_| t!("使用者", "Viewer").into())
    }

    fn wt_reset_tracking(&mut self) {
        self.wt.last = None;
        self.wt.host_state = None;
        self.wt.mismatch = None;
        self.wt.rtt = None;
        self.wt.opened = None;
        self.wt.peers.clear();
        self.wt.host_names.clear();
        self.wt.connected = false;
    }

    pub(crate) fn wt_host(&mut self) {
        self.wt.role = Role::None;
        self.wt_reset_tracking();
        match Host::start(self.settings.wt_port, self.wt_name(), self.wake.clone()) {
            Ok(h) => {
                self.wt.status = tf!("房間已開啟(連接埠 {})", "Room open (port {})", h.port);
                self.wt.role = Role::Host(h);
            }
            Err(e) => self.wt.status = e,
        }
    }

    pub(crate) fn wt_join(&mut self) {
        let Some((host, port)) = crate::net::parse_host_port(&self.wt.join_addr, DEFAULT_PORT) else {
            self.wt.status = t!("位址格式不對(例如 192.168.1.5 或 192.168.1.5:8781)", "Invalid address (e.g. 192.168.1.5 or 192.168.1.5:8781)").into();
            return;
        };
        let code: String = self.wt.join_code.chars().filter(|c| c.is_ascii_digit()).collect();
        if code.len() != 6 {
            self.wt.status = t!("房間代碼是 6 位數字", "The room code is 6 digits").into();
            return;
        }
        self.wt.role = Role::None;
        self.wt_reset_tracking();
        self.settings.wt_last_host = self.wt.join_addr.trim().to_string();
        self.settings.save();
        self.wt.status = tf!("正在連線到 {host}:{port}…", "Connecting to {host}:{port}…");
        self.wt.role = Role::Guest(Guest::connect(host, port, code, self.wt_name(), self.wake.clone()));
    }

    pub(crate) fn wt_leave(&mut self) {
        let was = self.wt.active();
        self.wt.role = Role::None;
        self.wt_reset_tracking();
        if was {
            self.wt.status = t!("已離開", "Left").into();
            self.osd(t!("一起看:已結束", "Watch together: ended"));
        }
    }

    /// 播完一部時:加入的人不要自己接下一部(等主持人)
    pub(crate) fn wt_on_eof(&mut self) -> bool {
        matches!(self.wt.role, Role::Guest(_)) && self.wt.connected
    }

    /// 自己這邊的操作(暫停 / 播放 / 跳轉)
    fn wt_detect_local(&mut self) -> Option<Local> {
        let now = Instant::now();
        let cur = (self.st.pos, self.st.paused, now, self.cur_path.clone());
        let prev = self.wt.last.replace(cur.clone());
        let (pos0, paused0, at0, path0) = prev?;
        if path0 != cur.3 || !self.st.loaded || self.st.buffering {
            return None;
        }
        if self.wt.suppress_until.is_some_and(|t| now < t) {
            return None;
        }
        if paused0 != self.st.paused {
            return Some(Local::Pause(self.st.paused));
        }
        if is_jump(pos0, self.st.pos, now.duration_since(at0).as_secs_f64(), self.st.speed, self.st.paused) {
            return Some(Local::Seek(self.st.pos));
        }
        None
    }

    fn wt_suppress(&mut self, secs: f64) {
        self.wt.suppress_until = Some(Instant::now() + Duration::from_secs_f64(secs));
        self.wt.last = None;
    }

    /// 每一幀(含最小化時)
    pub(crate) fn wt_tick(&mut self, ctx: &egui::Context) {
        match &self.wt.role {
            Role::None => {}
            Role::Host(_) => self.wt_host_tick(),
            Role::Guest(_) => self.wt_guest_tick(),
        }
        if self.wt.active() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn wt_host_tick(&mut self) {
        let Role::Host(h) = &self.wt.role else { return };
        let evs: Vec<Ev> = h.rx.try_iter().take(100).collect();
        let mut send_now: Option<Option<f64>> = None;
        let mut peers_changed = false;
        for ev in evs {
            match ev {
                Ev::Joined(id, name) => {
                    self.osd(tf!("一起看:{name} 加入了", "Watch together: {name} joined"));
                    self.wt.peers.push((id, name));
                    peers_changed = true;
                    send_now.get_or_insert(None);
                }
                Ev::Left(id) => {
                    if let Some(i) = self.wt.peers.iter().position(|(p, _)| *p == id) {
                        let (_, name) = self.wt.peers.remove(i);
                        self.osd(tf!("一起看:{name} 離開了", "Watch together: {name} left"));
                    }
                    peers_changed = true;
                }
                Ev::Msg(id, Msg::Req { op, pos }) => {
                    let who = self.wt.peers.iter().find(|(p, _)| *p == id).map(|(_, n)| n.clone()).unwrap_or_default();
                    match op.as_str() {
                        "pause" | "play" => {
                            let p = op == "pause";
                            if p != self.st.paused {
                                self.mpv.set_flag("pause", p);
                                self.st.paused = p;
                            }
                            self.osd(if p { tf!("{who}:暫停", "{who}: paused") } else { tf!("{who}:播放", "{who}: playing") });
                            send_now = Some(None);
                        }
                        "seek" if pos.is_finite() && pos >= 0.0 => {
                            self.seek_abs(pos, true);
                            self.osd(tf!("{who}:跳到 {}", "{who}: jumped to {}", fmt_time(pos)));
                            send_now = Some(Some(pos));
                        }
                        _ => {}
                    }
                    self.wt_suppress(1.0);
                }
                Ev::Msg(..) | Ev::Closed(_) => {}
            }
        }
        if peers_changed {
            let Role::Host(h) = &self.wt.role else { return };
            h.broadcast(&Msg::Peers { names: h.names() });
        }
        match self.wt_detect_local() {
            Some(Local::Seek(p)) => send_now = Some(Some(p)),
            Some(Local::Pause(_)) => send_now = send_now.or(Some(None)),
            None => {}
        }
        let periodic = self.wt.last_broadcast.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
        if let Some(pos) = send_now.or(periodic.then_some(None)) {
            self.wt.last_broadcast = Some(Instant::now());
            let m = self.wt_state_msg(pos);
            if let Role::Host(h) = &self.wt.role {
                h.broadcast(&m);
            }
        }
    }

    fn wt_guest_tick(&mut self) {
        let Role::Guest(g) = &self.wt.role else { return };
        let evs: Vec<Ev> = g.rx.try_iter().take(100).collect();
        for ev in evs {
            match ev {
                Ev::Joined(_, host) => {
                    self.wt.connected = true;
                    self.wt.status = tf!("已加入 {host} 的房間", "Joined {host}'s room");
                    self.osd(tf!("一起看:已加入 {host} 的房間", "Watch together: joined {host}'s room"));
                    self.wt.host_name = host;
                }
                Ev::Closed(why) => {
                    self.wt.role = Role::None;
                    self.wt_reset_tracking();
                    self.osd(tf!("一起看:{why}", "Watch together: {why}"));
                    self.wt.status = why;
                    return;
                }
                Ev::Msg(_, Msg::Pong { ts }) => {
                    let rtt = now_ms().saturating_sub(ts) as f64 / 1000.0;
                    if rtt < 10.0 {
                        self.wt.rtt = Some(self.wt.rtt.map(|r| r * 0.7 + rtt * 0.3).unwrap_or(rtt));
                    }
                }
                Ev::Msg(_, Msg::Peers { names }) => self.wt.host_names = names,
                Ev::Msg(_, Msg::State { pos, paused, speed, media, title, .. }) => {
                    if pos.is_finite() && speed.is_finite() && speed > 0.0 {
                        self.wt.host_state = Some(HostState { pos, paused, speed, media: features::clip_text(&media, 8192), title: features::clip_text(&title, 200), at: Instant::now() });
                        self.wt_apply_host();
                    }
                }
                Ev::Msg(..) | Ev::Left(_) => {}
            }
        }
        if !self.wt.connected {
            return;
        }
        if self.wt.last_ping.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
            self.wt.last_ping = Some(Instant::now());
            if let Role::Guest(g) = &self.wt.role {
                g.send(&Msg::Ping { ts: now_ms() });
            }
        }
        let local = self.wt_detect_local();
        if self.wt.mismatch.is_some() {
            return;
        }
        let req = match local {
            Some(Local::Pause(p)) => Some(Msg::Req { op: if p { "pause" } else { "play" }.into(), pos: self.st.pos }),
            Some(Local::Seek(p)) => Some(Msg::Req { op: "seek".into(), pos: p }),
            None => None,
        };
        if let (Some(m), Role::Guest(g)) = (req, &self.wt.role) {
            g.send(&m);
            // 主持人執行後會送回新的狀態;在那之前不要被舊狀態拉回去
            self.wt.host_state = None;
            self.wt_suppress(1.0);
        }
    }

    /// 加入的人:照主持人的狀態調整
    fn wt_apply_host(&mut self) {
        let Some(hs) = &self.wt.host_state else { return };
        let (pos, paused, speed, media, title, at) = (hs.pos, hs.paused, hs.speed, hs.media.clone(), hs.title.clone(), hs.at);
        if media.is_empty() {
            self.wt.mismatch = Some(t!("主持人還沒開始播放", "The host isn't playing anything").into());
            return;
        }
        if media != self.wt_media() {
            let is_url = features::is_url(&media);
            if is_url && self.settings.wt_auto_open && self.wt.opened.as_deref() != Some(media.as_str()) {
                self.wt.opened = Some(media.clone());
                self.osd(tf!("一起看:開啟主持人正在看的 {}", "Watch together: opening what the host is watching: {}", if title.is_empty() { &media } else { &title }));
                self.open_paths(vec![PathBuf::from(&media)], false);
                self.wt_suppress(3.0);
            }
            self.wt.mismatch = Some(if title.is_empty() { media } else { title });
            return;
        }
        self.wt.mismatch = None;
        if !self.st.loaded {
            return;
        }
        let mut changed = false;
        if paused != self.st.paused {
            self.mpv.set_flag("pause", paused);
            self.st.paused = paused;
            self.osd(if paused { tf!("{}:暫停", "{}: paused", self.wt.host_name) } else { tf!("{}:播放", "{}: playing", self.wt.host_name) });
            changed = true;
        }
        if (speed - self.st.speed).abs() > 0.01 {
            self.mpv.set_f64("speed", speed);
            self.st.speed = speed;
            changed = true;
        }
        let want = expected_pos(pos, paused, speed, at.elapsed().as_secs_f64(), self.wt.rtt.unwrap_or(0.0));
        let limit = if self.cur_path.as_deref().is_some_and(is_url_path) { 2.0 } else { 1.0 };
        if (self.st.pos - want).abs() > limit && (self.st.dur <= 0.0 || want < self.st.dur) {
            dbg_t(&format!("watch together: sync {:.2} -> {:.2}", self.st.pos, want));
            self.seek_abs(want, true);
            changed = true;
        }
        if changed {
            self.wt_suppress(1.5);
        }
    }

    /// 測試用(SP_DEBUG_NAV):目前的角色、連接埠、代碼、人數
    pub(crate) fn wt_debug(&self) -> String {
        match &self.wt.role {
            Role::None => format!("none status={:?}", self.wt.status),
            Role::Host(h) => format!("host port={} code={} peers={:?}", h.port, h.code, self.wt.peers),
            Role::Guest(_) => format!("guest connected={} status={:?} mismatch={:?} rtt={:?}", self.wt.connected, self.wt.status, self.wt.mismatch, self.wt.rtt),
        }
    }

    pub(crate) fn wt_debug_join(&mut self, addr: &str, code: &str) {
        self.wt.join_addr = addr.to_string();
        self.wt.join_code = code.to_string();
        self.wt_join();
        self.wt.open = true;
    }

    pub(crate) fn wt_window(&mut self, ctx: &egui::Context) {
        if !self.wt.open {
            return;
        }
        if self.wt.join_addr.is_empty() && !self.settings.wt_last_host.is_empty() {
            self.wt.join_addr = self.settings.wt_last_host.clone();
        }
        let mut open = true;
        egui::Window::new(t!("一起看", "Watch together")).open(&mut open).resizable(false).collapsible(false).show(ctx, |ui| {
            ui.set_max_width(380.0);
            match &self.wt.role {
                Role::None => self.wt_idle_ui(ui),
                Role::Host(h) => {
                    let (port, code) = (h.port, h.code.clone());
                    let ip = crate::net::local_ipv4().map(|i| i.to_string()).unwrap_or_else(|| "?".into());
                    ui.label(RichText::new(t!("房間已開啟", "Room open")).strong());
                    egui::Grid::new("wt_host").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label(t!("位址", "Address"));
                        ui.horizontal(|ui| {
                            let a = format!("{ip}:{port}");
                            ui.label(RichText::new(&a).monospace().strong());
                            if ui.small_button(t!("複製", "Copy")).clicked() {
                                ui.ctx().copy_text(a);
                            }
                        });
                        ui.end_row();
                        ui.label(t!("房間代碼", "Room code"));
                        ui.label(RichText::new(&code).monospace().size(22.0).color(ACCENT));
                        ui.end_row();
                    });
                    ui.add_space(4.0);
                    if self.wt.peers.is_empty() {
                        ui.label(RichText::new(t!("等待其他人加入…", "Waiting for others to join…")).weak());
                    } else {
                        ui.label(tf!("{} 人一起看:{}", "{} watching with you: {}", self.wt.peers.len(), self.wt.peers.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("、")));
                    }
                    crate::settingswin::note(ui, t!("把位址與房間代碼告訴對方。你播放的網址會自動在對方那裡開啟;本機檔案要每個人都有同一個檔案(依檔名比對)。", "Give the others the address and room code. URLs you play open automatically for them; for local files everyone needs the same file (matched by file name)."));
                    if ui.button(t!("結束房間", "Close room")).clicked() {
                        self.wt_leave();
                    }
                }
                Role::Guest(_) => {
                    if self.wt.connected {
                        ui.label(RichText::new(&self.wt.status).strong());
                        if !self.wt.host_names.is_empty() {
                            ui.label(tf!("一起看的人:{}", "Others watching: {}", self.wt.host_names.join("、")));
                        }
                        if let Some(r) = self.wt.rtt {
                            ui.label(RichText::new(tf!("網路延遲 {:.0} ms", "Network delay {:.0} ms", r * 1000.0)).small().weak());
                        }
                        if let Some(m) = &self.wt.mismatch {
                            ui.label(RichText::new(tf!("主持人正在播放:{m}\n請開啟同一部影片才能同步。", "The host is playing: {m}\nOpen the same video to stay in sync.")).color(ACCENT));
                        } else if self.wt.host_state.is_some() {
                            ui.label(RichText::new(t!("同步中", "In sync")).color(Color32::from_rgb(110, 200, 120)));
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(&self.wt.status);
                        });
                    }
                    if ui.button(t!("離開", "Leave")).clicked() {
                        self.wt_leave();
                    }
                }
            }
        });
        if !open {
            self.wt.open = false;
        }
    }

    fn wt_idle_ui(&mut self, ui: &mut egui::Ui) {
        if !self.wt.status.is_empty() {
            ui.label(RichText::new(&self.wt.status).color(ACCENT));
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            ui.label(t!("你的名字", "Your name"));
            let mut n = self.settings.wt_name.clone();
            if ui.add(egui::TextEdit::singleline(&mut n).desired_width(150.0).hint_text(self.wt_name())).changed() {
                self.settings.wt_name = features::clip_text(&n, 40);
                self.settings_dirty = Some(Instant::now());
            }
        });
        crate::settingswin::section(ui, t!("開房間(當主持人)", "Open a room (host)"));
        ui.horizontal(|ui| {
            ui.label(t!("連接埠", "Port"));
            let mut port = self.settings.wt_port;
            if ui.add(egui::DragValue::new(&mut port).range(1024..=65000)).changed() {
                self.settings.wt_port = port;
                self.settings_dirty = Some(Instant::now());
            }
            if ui.button(t!("開房間", "Open room")).clicked() {
                self.wt_host();
            }
        });
        crate::settingswin::section(ui, t!("加入別人的房間", "Join a room"));
        egui::Grid::new("wt_join").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label(t!("主持人位址", "Host address"));
            ui.add(egui::TextEdit::singleline(&mut self.wt.join_addr).desired_width(180.0).hint_text("192.168.1.5:8781"));
            ui.end_row();
            ui.label(t!("房間代碼", "Room code"));
            ui.add(egui::TextEdit::singleline(&mut self.wt.join_code).desired_width(90.0).char_limit(6).hint_text("123456"));
            ui.end_row();
        });
        let mut auto = self.settings.wt_auto_open;
        if ui.checkbox(&mut auto, t!("自動開啟主持人正在看的網址", "Automatically open the URL the host is watching")).changed() {
            self.settings.wt_auto_open = auto;
            self.settings.save();
        }
        if ui.button(t!("加入", "Join")).clicked() {
            self.wt_join();
        }
        crate::settingswin::note(ui, t!("要在同一個區域網路(或 Tailscale、ZeroTier 等虛擬網路)。主持人第一次開房間時 Windows 防火牆可能會詢問,請允許「私人網路」。", "Everyone must be on the same local network (or a virtual network such as Tailscale or ZeroTier). The first time the host opens a room, Windows Firewall may ask: allow 'Private networks'."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_detection() {
        // 正常播放 1 秒前進 1 秒:不是跳轉
        assert!(!is_jump(10.0, 11.0, 1.0, 1.0, false));
        // 緩衝:位置停住 3 秒也不是跳轉
        assert!(!is_jump(10.0, 10.0, 3.0, 2.0, false));
        assert!(is_jump(10.0, 40.0, 0.02, 1.0, false));
        assert!(is_jump(40.0, 10.0, 0.02, 1.0, false));
        assert!(is_jump(10.0, 12.0, 0.02, 1.0, true));
        assert!(!is_jump(10.0, 10.5, 0.02, 1.0, true));
    }

    #[test]
    fn expected_position() {
        assert_eq!(expected_pos(100.0, true, 1.0, 5.0, 0.2), 100.0);
        assert!((expected_pos(100.0, false, 2.0, 0.5, 0.2) - 101.2).abs() < 1e-9);
    }

    #[test]
    fn messages_round_trip() {
        for m in [
            Msg::Hello { code: "123456".into(), name: "A".into(), v: PROTO },
            Msg::State { pos: 1.5, paused: false, speed: 1.0, media: "x.mp4".into(), title: "X".into(), dur: 10.0 },
            Msg::Req { op: "seek".into(), pos: 3.0 },
            Msg::Peers { names: vec!["a".into()] },
        ] {
            let l = m.line();
            assert!(!l.contains('\n'));
            assert_eq!(serde_json::from_str::<Msg>(&l).unwrap(), m);
        }
    }

    /// 實際開房間、加入、送出要求(本機迴路)
    #[test]
    fn host_and_guest_over_loopback() {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let host = Host::start(18781, "H".into(), wake.clone()).expect("bind");
        let wait = |rx: &Receiver<Ev>| rx.recv_timeout(Duration::from_secs(5)).expect("event");
        // 代碼錯誤
        let bad_code = if host.code == "000000" { "111111" } else { "000000" };
        let bad = Guest::connect("127.0.0.1".into(), host.port, bad_code.into(), "x".into(), wake.clone());
        assert!(matches!(wait(&bad.rx), Ev::Closed(_)));
        // 正確代碼
        let g = Guest::connect("127.0.0.1".into(), host.port, host.code.clone(), "Guest A".into(), wake.clone());
        assert!(matches!(wait(&g.rx), Ev::Joined(0, ref h) if h == "H"));
        assert!(matches!(wait(&host.rx), Ev::Joined(_, ref n) if n == "Guest A"));
        host.broadcast(&Msg::State { pos: 5.0, paused: true, speed: 1.0, media: "a.mkv".into(), title: "A".into(), dur: 60.0 });
        assert!(matches!(wait(&g.rx), Ev::Msg(0, Msg::State { pos, .. }) if pos == 5.0));
        g.send(&Msg::Req { op: "seek".into(), pos: 30.0 });
        assert!(matches!(wait(&host.rx), Ev::Msg(_, Msg::Req { ref op, pos }) if op == "seek" && pos == 30.0));
        g.send(&Msg::Ping { ts: 7 });
        assert!(matches!(wait(&g.rx), Ev::Msg(0, Msg::Pong { ts: 7 })));
        drop(g);
        assert!(matches!(wait(&host.rx), Ev::Left(_)));
    }
}
