//! 一起看:幾台電腦同步播放同一部影片(暫停、播放、跳轉、速度)。
//!
//! 一台當主持人(開房間,TCP 伺服器),其他人輸入主持人的位址與 6 位數房間代碼加入。
//! 訊息是一行一個 JSON。主持人每秒(以及有變化時立刻)送出目前的播放狀態,
//! 加入的人依狀態調整:暫停狀態不同就跟著改,位置差超過 1 秒(串流 2 秒)就跳過去。
//! 任何人暫停 / 跳轉都會送給主持人,主持人執行後再廣播給所有人。
//!
//! 網址(YouTube 等)會自動開啟主持人正在看的那一部;本機檔案只比對檔名,每個人要自己有同一個檔案。
//!
//! 1.3.0(協定第 2 版):主持人的整個播放清單也會同步(`List`),加入的人在「一起看」分頁看到同一份清單;
//! 任何人都可以編輯(`Edit`:播放某一項、加入、移除、排序),由主持人套用後再廣播。
//! 本機檔案依檔名在自己的其他分頁、播放記錄與指定的資料夾裡尋找。

use super::*;
use crate::util::now_ms;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, SyncSender};

pub const DEFAULT_PORT: u16 = 8781;
const PROTO: u32 = 2;
const MAX_PEERS: usize = 16;
const MAX_LINE: usize = 2 * 1024 * 1024;
const MAX_GUEST_LINE: usize = 64 * 1024;
const MAX_HELLO_LINE: usize = 4096;
const MAX_GUEST_MSG_PER_SEC: u32 = 30;
const MAX_EDIT_ADD: usize = 50;
/// 同步的清單最多幾項
const MAX_LIST: usize = 3000;
/// 掃描搜尋資料夾:深度與檔案數上限
const SCAN_DEPTH: usize = 8;
const SCAN_CAP: usize = 100_000;

fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn is_public_v4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    let cgnat = o[0] == 100 && (o[1] & 0xc0) == 64;
    !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast() || v4.is_multicast() || cgnat)
}

/// 一起看允許的遠端網址:只放行公開 http(s) 主機,拒絕 loopback / 私有 / link-local / CGNAT 與非標準數值 IP 防 SSRF
fn wt_safe_url(u: &str) -> bool {
    if !features::is_url(u) || u.len() > 8192 || u.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let rest = if let Some(r) = u.get(..8).filter(|h| h.eq_ignore_ascii_case("https://")).map(|_| &u[8..]) {
        r
    } else if let Some(r) = u.get(..7).filter(|h| h.eq_ignore_ascii_case("http://")).map(|_| &u[7..]) {
        r
    } else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..end];
    if auth.is_empty() || auth.contains(['@', '\\']) {
        return false;
    }
    let bracketed = auth.starts_with('[');
    let host = if let Some(h) = auth.strip_prefix('[') {
        let Some(c) = h.find(']') else { return false };
        &h[..c]
    } else {
        auth.split(':').next().unwrap_or("")
    };
    let h_low = host.trim_end_matches('.').to_ascii_lowercase();
    if h_low.is_empty() || h_low == "localhost" || h_low.ends_with(".localhost") || h_low == "0.0.0.0" {
        return false;
    }
    if let Ok(ip) = h_low.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_public_v4(v4),
            IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return is_public_v4(v4);
                }
                let s = v6.segments();
                !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80)
            }
        };
    }
    if bracketed {
        return false;
    }
    let last = h_low.rsplit('.').next().unwrap_or("");
    if last.starts_with("0x") || !last.bytes().any(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthOutcome {
    Ok,
    Fail,
    Neutral,
}

#[derive(Default)]
struct HsGuard {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
    fails: HashMap<IpAddr, (u32, Instant)>,
}

impl HsGuard {
    fn try_enter(&mut self, ip: IpAddr) -> bool {
        let now = Instant::now();
        if let Some((cnt, until)) = self.fails.get(&ip) {
            if *cnt >= 5 && *until > now {
                return false;
            }
        }
        let cur = self.per_ip.get(&ip).copied().unwrap_or(0);
        if self.total >= 8 || cur >= 2 {
            return false;
        }
        self.total += 1;
        *self.per_ip.entry(ip).or_insert(0) += 1;
        true
    }
    fn leave(&mut self, ip: IpAddr, outcome: AuthOutcome) {
        self.total = self.total.saturating_sub(1);
        if let Some(c) = self.per_ip.get_mut(&ip) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                self.per_ip.remove(&ip);
            }
        }
        match outcome {
            AuthOutcome::Fail => {
                let now = Instant::now();
                if self.fails.len() > 256 {
                    self.fails.retain(|_, (_, until)| *until > now);
                }
                let e = self.fails.entry(ip).or_insert((0, now));
                if e.1 <= now && e.0 >= 5 {
                    e.0 = 0;
                }
                e.0 = e.0.saturating_add(1);
                e.1 = now + Duration::from_secs(if e.0 >= 5 { 60 } else { 15 });
            }
            AuthOutcome::Ok => {
                self.fails.remove(&ip);
            }
            AuthOutcome::Neutral => {}
        }
    }
}

/// 清單裡的一項:網址是完整網址,本機檔案只有檔名
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Item {
    pub media: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: bool,
}

/// 對清單的編輯(加入的人送給主持人;主持人套用到自己播放中的清單)
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum EditOp {
    Play { i: usize },
    /// 網址或檔名
    Add { items: Vec<String> },
    Remove { i: usize },
    Move { from: usize, to: usize },
}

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
    /// 主持人播放中的清單(rev = 版本、idx = 正在播的項目)
    List { rev: u64, idx: usize, items: Vec<Item> },
    Edit { op: EditOp },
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

/// 讀一行(上限 MAX_LINE);連線結束或格式錯誤回傳 None
fn read_msg(r: &mut BufReader<TcpStream>) -> Option<Result<Msg, ()>> {
    read_msg_within(r, Duration::MAX, MAX_LINE)
}

/// 同上;整行要在 `limit` 內送完且不超過 `max_line` 位元組
fn read_msg_within(r: &mut BufReader<TcpStream>, limit: Duration, max_line: usize) -> Option<Result<Msg, ()>> {
    let start = Instant::now();
    let mut buf = Vec::new();
    loop {
        if start.elapsed() > limit {
            return None;
        }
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
        if buf.len() > max_line {
            return None;
        }
        if done {
            break;
        }
    }
    let s = String::from_utf8(buf).ok()?;
    Some(serde_json::from_str(s.trim()).map_err(|_| ()))
}

/// 每個連線一個寫入執行緒,UI 執行緒只把要送的行丟進有界 channel(不會被慢的連線卡住或吃光記憶體)
fn spawn_writer(mut s: TcpStream) -> SyncSender<String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(128);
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
    tx: SyncSender<String>,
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
                let _ = p.tx.try_send(line.clone());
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
        let (tx, rx) = std::sync::mpsc::sync_channel(256);
        let (stop2, peers2, code2) = (stop.clone(), peers.clone(), code.clone());
        let hs_guard = Arc::new(Mutex::new(HsGuard::default()));
        let thread = std::thread::Builder::new()
            .name("wt-host".into())
            .spawn(move || {
                let mut next_id = 1u64;
                while !stop2.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((s, addr)) => {
                            let full = peers2.lock().map(|p| p.len() >= MAX_PEERS).unwrap_or(true);
                            if !crate::net::is_lan_peer(addr.ip()) || full {
                                continue;
                            }
                            let entered = hs_guard.lock().map(|mut g| g.try_enter(addr.ip())).unwrap_or(false);
                            if !entered {
                                continue;
                            }
                            let id = next_id;
                            next_id += 1;
                            let ip = addr.ip();
                            let (tx, peers, code, wake, st, hs, hn) = (tx.clone(), peers2.clone(), code2.clone(), wake.clone(), stop2.clone(), hs_guard.clone(), host_name.clone());
                            let r = std::thread::Builder::new().name("wt-peer".into()).spawn(move || host_conn(s, ip, id, &code, &hn, &peers, &tx, &*wake, &st, &hs));
                            if r.is_err() {
                                if let Ok(mut g) = hs_guard.lock() {
                                    g.leave(ip, AuthOutcome::Neutral);
                                }
                            }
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

struct RateLimit {
    win_start: Instant,
    count: u32,
    max_per_sec: u32,
}

impl RateLimit {
    fn new(max_per_sec: u32) -> Self {
        Self { win_start: Instant::now(), count: 0, max_per_sec }
    }
    fn allow(&mut self, now: Instant) -> bool {
        if now.duration_since(self.win_start) >= Duration::from_secs(1) {
            self.win_start = now;
            self.count = 0;
        }
        if self.count >= self.max_per_sec {
            return false;
        }
        self.count += 1;
        true
    }
}

fn send_lifecycle(tx: &SyncSender<Ev>, mut ev: Ev, wake: &(dyn Fn() + Send + Sync), stop: &AtomicBool) {
    loop {
        match tx.try_send(ev) {
            Ok(()) => {
                wake();
                return;
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return,
            Err(std::sync::mpsc::TrySendError::Full(e)) => {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                wake();
                ev = e;
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn host_conn(
    s: TcpStream,
    ip: IpAddr,
    id: u64,
    code: &str,
    host_name: &str,
    peers: &Mutex<Vec<Peer>>,
    tx: &SyncSender<Ev>,
    wake: &(dyn Fn() + Send + Sync),
    stop: &AtomicBool,
    hs_guard: &Mutex<HsGuard>,
) {
    let leave = |outcome: AuthOutcome| {
        if let Ok(mut g) = hs_guard.lock() {
            g.leave(ip, outcome);
        }
    };
    let _ = s.set_nonblocking(false);
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(ws) = s.try_clone() else {
        leave(AuthOutcome::Neutral);
        return;
    };
    let Ok(sock) = s.try_clone() else {
        leave(AuthOutcome::Neutral);
        return;
    };
    let mut r = BufReader::new(s);
    let out = spawn_writer(ws);
    let hello = read_msg_within(&mut r, Duration::from_secs(10), MAX_HELLO_LINE); // 慢慢送的連線不能一直佔住名額
    let name = match hello {
        Some(Ok(Msg::Hello { code: c, name, v })) if v == PROTO && ct_eq(c.trim(), code) => features::clip_text(name.trim(), 40),
        Some(Ok(Msg::Hello { v, .. })) if v != PROTO => {
            let _ = out.try_send(Msg::Reject { why: "version".into() }.line());
            leave(AuthOutcome::Neutral);
            return;
        }
        _ => {
            // 代碼錯誤:慢慢回,避免被一直猜
            std::thread::sleep(Duration::from_secs(1));
            let _ = out.try_send(Msg::Reject { why: "code".into() }.line());
            leave(AuthOutcome::Fail);
            return;
        }
    };
    leave(AuthOutcome::Ok);
    let name = if name.is_empty() { tf!("訪客 {id}", "Guest {id}") } else { name };
    let _ = out.try_send(Msg::Welcome { host: host_name.to_string() }.line());
    if let Ok(mut ps) = peers.lock() {
        ps.push(Peer { id, name: name.clone(), tx: out.clone(), sock });
    }
    send_lifecycle(tx, Ev::Joined(id, name), wake, stop);
    // 加入的人每 2 秒 ping 一次;30 秒沒有任何訊息就當作斷線
    let _ = r.get_ref().set_read_timeout(Some(Duration::from_secs(30)));
    let mut rl = RateLimit::new(MAX_GUEST_MSG_PER_SEC);
    while !stop.load(Ordering::Acquire) {
        match read_msg_within(&mut r, Duration::MAX, MAX_GUEST_LINE) {
            Some(Ok(Msg::Ping { ts })) => {
                if rl.allow(Instant::now()) {
                    let _ = out.try_send(Msg::Pong { ts }.line());
                }
            }
            Some(Ok(m @ (Msg::Req { .. } | Msg::Edit { .. }))) => {
                if rl.allow(Instant::now()) {
                    let _ = tx.try_send(Ev::Msg(id, m));
                    wake();
                }
            }
            Some(_) => {}
            None => break,
        }
    }
    if let Ok(mut ps) = peers.lock() {
        ps.retain(|p| p.id != id);
    }
    send_lifecycle(tx, Ev::Left(id), wake, stop);
}

pub struct Guest {
    stop: Arc<AtomicBool>,
    tx: SyncSender<String>,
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
        let _ = self.tx.try_send(m.line());
    }

    /// 在背景連線(不卡住畫面);結果以 Joined / Closed 事件送回
    fn connect(host: String, port: u16, code: String, name: String, wake: Arc<dyn Fn() + Send + Sync>) -> Guest {
        let stop = Arc::new(AtomicBool::new(false));
        let (ev_tx, rx) = std::sync::mpsc::sync_channel(256);
        let (tx, out_rx) = std::sync::mpsc::sync_channel::<String>(128);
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
            let (Ok(ws), Ok(rs)) = (s.try_clone(), s.try_clone()) else { return fail("socket".into()) };
            if let Ok(mut g) = sock2.lock() {
                // 留原本的 socket 給 Drop 關閉:用複製的那個,Windows 偶爾回報未連線,主持人要很久才知道
                *g = Some(s);
            }
            let mut ws = ws;
            let _ = ws.set_write_timeout(Some(Duration::from_secs(5)));
            if ws.write_all(format!("{}\n", Msg::Hello { code, name, v: PROTO }.line()).as_bytes()).is_err() {
                return fail(t!("連線中斷", "Connection lost").into());
            }
            let mut r = BufReader::new(rs);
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
    /// 主持人:上次廣播的清單(版本, 位置)
    list_sent: Option<(u64, usize)>,
    /// 加入的人:主持人最新的清單與正在播的項目
    list: Option<(Vec<Item>, usize)>,
    /// 加入的人:上次為了跟上主持人而播放的項目與時間
    follow: Option<(PathBuf, Instant)>,
    /// 已經提示過找不到的檔名
    missing_note: Option<String>,
    /// 搜尋資料夾裡的檔案(小寫檔名 → 路徑)與背景掃描
    dir_index: HashMap<String, PathBuf>,
    scan_rx: Option<Receiver<HashMap<String, PathBuf>>>,
}

impl WtState {
    pub fn active(&self) -> bool {
        !matches!(self.role, Role::None)
    }
}

/// 從路徑清單建立「小寫檔名 → 路徑」索引(只收本機絕對路徑;先出現的優先)
fn index_paths<'a>(map: &mut HashMap<String, PathBuf>, paths: impl IntoIterator<Item = &'a Path>) {
    for p in paths {
        if is_url_path(p) || !p.is_absolute() {
            continue;
        }
        if let Some(n) = p.file_name() {
            map.entry(n.to_string_lossy().to_lowercase()).or_insert_with(|| p.to_path_buf());
        }
    }
}

/// 只接受單純的檔名(不含路徑分隔、不是 . / ..)。長度上限和 NTFS 一樣以 UTF-16 計算
fn bare_name(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && s.encode_utf16().count() <= 255 && !s.contains(['/', '\\', ':', '\0']) && s != "." && s != "..").then_some(s)
}

/// 主持人送來的清單:本機檔案只接受檔名。不合格的項目換成不可能存在的檔名「?」而不是丟掉,
/// 否則後面項目的編號會和主持人的不同,點播、移除會動到別的項目
fn clean_items(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .take(MAX_LIST)
        .map(|it| {
            let url = wt_safe_url(&it.media);
            let media = if url { it.media } else { bare_name(&it.media).unwrap_or("?").to_string() };
            Item { media, title: features::clip_text(&it.title, 200), url }
        })
        .collect()
}

/// 依檔名找本機檔案
fn resolve_name(index: &HashMap<String, PathBuf>, name: &str) -> Option<PathBuf> {
    index.get(&bare_name(name)?.to_lowercase()).cloned()
}

/// 掃描資料夾裡的影音檔(遞迴,有深度與數量上限)
fn scan_media_dirs(dirs: &[PathBuf], max_depth: usize, cap: usize) -> HashMap<String, PathBuf> {
    let mut found = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if found.len() >= cap {
                break;
            }
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                if depth < max_depth {
                    stack.push((p, depth + 1));
                }
            } else if is_media(&p) {
                found.push(p);
            }
        }
    }
    let mut map = HashMap::new();
    index_paths(&mut map, found.iter().map(|p| p.as_path()));
    map
}

/// 一起看裡這個項目的名稱:網址用完整網址,本機檔案用檔名
fn media_of(p: &Path) -> String {
    if is_url_path(p) {
        p.to_string_lossy().into_owned()
    } else {
        p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// 鏡像分頁裡找不到的本機檔案(以檔名佔位的相對路徑)
pub(crate) fn is_placeholder(p: &Path) -> bool {
    !is_url_path(p) && !p.is_absolute()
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
        self.cur_path.as_deref().map(media_of).unwrap_or_default()
    }

    /// 找本機檔案用的索引:分頁(含播放中的清單)優先,再來是播放記錄、搜尋資料夾
    fn wt_name_index(&self) -> HashMap<String, PathBuf> {
        let mut m = HashMap::new();
        index_paths(&mut m, self.playlist.iter().map(|p| p.as_path()));
        for t in self.tabs.iter().filter(|t| !t.wt) {
            index_paths(&mut m, t.items.iter().map(|p| p.as_path()));
        }
        let hist: Vec<PathBuf> = self.history.items().iter().map(|h| PathBuf::from(&h.path)).collect();
        index_paths(&mut m, hist.iter().map(|p| p.as_path()));
        for (k, v) in &self.wt.dir_index {
            m.entry(k.clone()).or_insert_with(|| v.clone());
        }
        m
    }

    /// 在背景重新掃描搜尋資料夾
    pub(crate) fn wt_rescan(&mut self) {
        let dirs: Vec<PathBuf> = self.settings.wt_media_dirs.iter().map(PathBuf::from).collect();
        if dirs.is_empty() {
            self.wt.dir_index.clear();
            self.wt.scan_rx = None;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("wt-scan".into()).spawn(move || {
            let _ = tx.send(scan_media_dirs(&dirs, SCAN_DEPTH, SCAN_CAP));
            wake();
        });
        self.wt.scan_rx = Some(rx);
    }

    fn wt_poll_scan(&mut self) {
        let Some(rx) = &self.wt.scan_rx else { return };
        if let Ok(m) = rx.try_recv() {
            dbg_t(&format!("watch together: indexed {} files in search folders", m.len()));
            self.wt.dir_index = m;
            self.wt.scan_rx = None;
            // 找到新的檔案:重新對應主持人的清單
            if let Some((items, idx)) = self.wt.list.clone() {
                self.wt_apply_list(items, idx);
            }
        }
    }

    /// 主持人:播放中清單的訊息
    fn wt_list_msg(&self, rev: u64) -> Msg {
        let items = self
            .playlist
            .iter()
            .take(MAX_LIST)
            .map(|p| Item { media: media_of(p), title: self.yt_titles.get(p).map(|t| features::clip_text(t, 200)).unwrap_or_default(), url: is_url_path(p) })
            .collect();
        Msg::List { rev, idx: self.idx, items }
    }

    /// 一起看的鏡像分頁(加入的人)
    fn wt_tab(&self) -> Option<usize> {
        self.tabs.iter().position(|t| t.wt)
    }

    /// 加入的人、已連線,而且分頁 `tab` 是鏡像分頁:編輯要送給主持人
    fn wt_guest_owns(&self, tab: usize) -> bool {
        matches!(self.wt.role, Role::Guest(_)) && self.wt.connected && self.tabs.get(tab).is_some_and(|t| t.wt)
    }

    fn wt_send_edit(&mut self, op: EditOp) {
        dbg_t(&format!("watch together: send edit {op:?}"));
        if let Role::Guest(g) = &self.wt.role {
            g.send(&Msg::Edit { op });
        }
    }

    /// 清單視窗 / 手機遙控對鏡像分頁的移除、排序:交給主持人
    pub(crate) fn wt_intercept_edit(&mut self, tab: usize, e: &crate::playlist::RowEdit) -> bool {
        if !self.wt_guest_owns(tab) {
            return false;
        }
        let op = match *e {
            crate::playlist::RowEdit::Remove(i) => EditOp::Remove { i },
            crate::playlist::RowEdit::Move(from, to) => EditOp::Move { from, to },
        };
        self.wt_send_edit(op);
        true
    }

    /// 點鏡像分頁的項目:請主持人播放那一項
    pub(crate) fn wt_intercept_play(&mut self, tab: usize, i: usize) -> bool {
        if !self.wt_guest_owns(tab) {
            return false;
        }
        self.wt_send_edit(EditOp::Play { i });
        true
    }

    /// 單筆依檔名找本機檔案(不複製整個 dir_index,避免 UI 執行緒卡頓)
    fn wt_resolve_name(&self, name: &str) -> Option<PathBuf> {
        let key = bare_name(name)?.to_lowercase();
        let matches = |p: &Path| !is_url_path(p) && p.is_absolute() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase() == key);
        if let Some(p) = self.playlist.iter().find(|p| matches(p)) {
            return Some(p.clone());
        }
        for t in self.tabs.iter().filter(|t| !t.wt) {
            if let Some(p) = t.items.iter().find(|p| matches(p)) {
                return Some(p.clone());
            }
        }
        for h in self.history.items() {
            let p = Path::new(&h.path);
            if matches(p) {
                return Some(p.to_path_buf());
            }
        }
        self.wt.dir_index.get(&key).cloned()
    }

    /// 加入的人在鏡像分頁開啟檔案 / 網址:只允許請主持人加入本機檔名(網址僅主持人可新增)
    pub(crate) fn wt_intercept_open(&mut self, paths: &[PathBuf]) -> bool {
        if !self.wt_guest_owns(self.play_tab) {
            return false;
        }
        let has_url = paths.iter().any(|p| is_url_path(p));
        let items: Vec<String> = paths.iter().filter(|p| !is_url_path(p) && is_media(p)).take(MAX_EDIT_ADD).map(|p| media_of(p)).filter(|s| !s.is_empty()).collect();
        if items.is_empty() {
            self.osd(if has_url {
                t!("一起看:只有主持人可以新增網址", "Watch together: only the host can add URLs")
            } else {
                t!("一起看:只能加入影音檔", "Watch together: only media files can be added")
            });
        } else {
            let n = items.len();
            self.wt_send_edit(EditOp::Add { items });
            self.osd(tf!("一起看:已請主持人加入 {n} 項", "Watch together: asked the host to add {n} item(s)"));
        }
        true
    }

    /// 主持人:套用加入的人的編輯(只允許主持人新增或切換網址)
    fn wt_host_apply_edit(&mut self, who: &str, op: EditOp) {
        dbg_t(&format!("watch together: edit from {who}: {op:?}"));
        let t = self.play_tab;
        match op {
            EditOp::Play { i } if i < self.playlist.len() => {
                if self.playlist.get(i).is_some_and(|p| is_url_path(p)) {
                    self.osd(tf!("{who}:僅主持人可切換網址項目", "{who}: only the host can switch URL items"));
                    return;
                }
                self.play_index(i);
                self.osd(tf!("{who}:播放第 {} 項", "{who}: playing item {}", i + 1));
            }
            EditOp::Add { items } => {
                let (mut added, mut missing) = (0, 0);
                for s in items.iter().take(MAX_EDIT_ADD) {
                    let s = s.trim();
                    if features::is_url(s) {
                        missing += 1;
                        continue;
                    }
                    match self.wt_resolve_name(s) {
                        Some(p) if self.playlist.len() < MAX_LIST => {
                            self.playlist.push(p);
                            added += 1;
                        }
                        _ => missing += 1,
                    }
                }
                self.pl_touched();
                self.osd(if missing > 0 {
                    tf!("{who}:加入 {added} 項({missing} 項在這台電腦找不到或無法加入)", "{who}: added {added} item(s) ({missing} not found or not allowed)")
                } else {
                    tf!("{who}:加入 {added} 項", "{who}: added {added} item(s)")
                });
            }
            EditOp::Remove { i } => {
                if self.tab_remove(t, i) {
                    self.osd(tf!("{who}:從清單移除一項", "{who}: removed an item"));
                }
            }
            EditOp::Move { from, to } => {
                if self.tab_move(t, from, to) {
                    self.osd(tf!("{who}:調整了清單順序", "{who}: reordered the list"));
                }
            }
            EditOp::Play { .. } => {}
        }
    }

    /// 加入的人:把主持人的清單鏡像到「一起看」分頁
    fn wt_apply_list(&mut self, items: Vec<Item>, idx: usize) {
        let index = self.wt_name_index();
        let mut paths = Vec::with_capacity(items.len());
        let mut titles = HashMap::new();
        for it in &items {
            let p = if it.url {
                PathBuf::from(&it.media)
            } else {
                // 找不到:用檔名佔位(相對路徑,清單上顯示成灰色)
                resolve_name(&index, &it.media).unwrap_or_else(|| PathBuf::from(&it.media))
            };
            if !it.title.is_empty() && it.url {
                titles.insert(p.clone(), it.title.clone());
            }
            paths.push(p);
        }
        let idx = idx.min(paths.len().saturating_sub(1));
        let tab = match self.wt_tab() {
            Some(t) => t,
            None => {
                let mut t = crate::tabs::Tab::new(t!("一起看", "Watch together").into());
                t.custom_name = true;
                t.wt = true;
                if self.tabs.len() >= crate::tabs::MAX_TABS {
                    // 分頁已滿:換掉最後一個沒有保存、也不是播放中的分頁
                    match (0..self.tabs.len()).rev().find(|&i| !self.tabs[i].saved && i != self.play_tab) {
                        Some(i) => self.tabs[i] = t,
                        None => {
                            self.wt.list = Some((items, idx));
                            return;
                        }
                    }
                } else {
                    self.tabs.push(t);
                }
                let i = self.tabs.iter().position(|t| t.wt).unwrap_or(0);
                self.switch_play_tab(i);
                self.view_tab = i;
                i
            }
        };
        if tab == self.play_tab {
            self.playlist = paths;
            self.yt_titles = titles;
            self.idx = idx;
        } else if let Some(t) = self.tabs.get_mut(tab) {
            t.items = paths;
            t.titles = titles;
            t.idx = idx;
        }
        self.pl_touched();
        self.wt.list = Some((items, idx));
        self.wt_follow();
    }

    /// 加入的人:播放主持人正在播的那一項
    fn wt_follow(&mut self) {
        let Some(tab) = self.wt_tab() else { return };
        let Some((items, idx)) = &self.wt.list else { return };
        let idx = *idx;
        let Some(item) = items.get(idx) else { return };
        let media = item.media.clone();
        if media == self.wt_media() {
            return;
        }
        let target = if tab == self.play_tab { self.playlist.get(idx) } else { self.tabs[tab].items.get(idx) }.cloned();
        let Some(target) = target else { return };
        if is_placeholder(&target) {
            if self.wt.missing_note.as_deref() != Some(media.as_str()) {
                self.wt.missing_note = Some(media.clone());
                self.osd(tf!("一起看:這台電腦找不到 {media}", "Watch together: {media} isn't on this computer"));
            }
            return;
        }
        if !self.settings.wt_auto_open {
            return;
        }
        if self.wt.follow.as_ref().is_some_and(|(p, t)| *p == target && t.elapsed() < Duration::from_secs(10)) {
            return; // 剛開始讀取,還沒載入完成
        }
        if tab != self.play_tab {
            self.switch_play_tab(tab);
        }
        dbg_t(&format!("watch together: follow host -> #{idx} {}", target.display()));
        self.wt.follow = Some((target, Instant::now()));
        self.play_index(idx);
        self.wt_suppress(3.0);
    }

    /// 離開房間:鏡像分頁變回一般分頁,去掉找不到的項目
    fn wt_release_tab(&mut self) {
        let Some(tab) = self.wt_tab() else { return };
        let playing = tab == self.play_tab;
        let t = &mut self.tabs[tab];
        t.wt = false;
        let (items, idx) = if playing { (&mut self.playlist, &mut self.idx) } else { (&mut t.items, &mut t.idx) };
        let cur = items.get(*idx).cloned();
        items.retain(|p| !is_placeholder(p));
        *idx = cur.and_then(|c| items.iter().position(|p| *p == c)).unwrap_or(0);
        self.pl_touched();
    }

    fn wt_state_msg(&self, pos: Option<f64>) -> Msg {
        // 主持人正在重開同一部串流(換畫質或退避重連)時,保留重開位置並暫標為暫停,避免加入者跳回 0 秒或超前
        let (eff_pos, eff_paused) = match (pos, self.reload_target_pos, self.st.loaded) {
            (Some(p), _, _) => (p, self.st.paused),
            (None, Some(rp), false) => (rp, true),
            (None, _, _) => (self.st.pos, self.st.paused),
        };
        Msg::State {
            pos: eff_pos,
            paused: eff_paused,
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
        self.wt_release_tab();
        self.wt.list = None;
        self.wt.list_sent = None;
        self.wt.follow = None;
        self.wt.missing_note = None;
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
                self.wt_rescan();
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
        self.wt_rescan();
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

    /// 加入的人在換畫質重開時優先對準主持人的推算位置
    pub(crate) fn wt_expected_pos(&self) -> Option<f64> {
        if !matches!(self.wt.role, Role::Guest(_)) || !self.wt.connected {
            return None;
        }
        let hs = self.wt.host_state.as_ref()?;
        if hs.media.is_empty() || hs.media != self.wt_media() {
            return None;
        }
        Some(expected_pos(hs.pos, hs.paused, hs.speed, hs.at.elapsed().as_secs_f64(), self.wt.rtt.unwrap_or(0.0)))
    }

    /// 收到 `EV_PLAYBACK_RESTART`(開檔或換畫質重開完成):主持人立即補送最新位置,加入者立即對時
    pub(crate) fn wt_on_playback_restart(&mut self) {
        match &self.wt.role {
            Role::Host(_) => self.wt.last_broadcast = None,
            Role::Guest(_) if self.wt.connected => self.wt_apply_host(),
            _ => {}
        }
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
        self.wt_poll_scan();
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
                    // 新加入的人要拿到完整清單
                    self.wt.list_sent = None;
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
                Ev::Msg(id, Msg::Edit { op }) => {
                    let who = self.wt.peers.iter().find(|(p, _)| *p == id).map(|(_, n)| n.clone()).unwrap_or_default();
                    self.wt_host_apply_edit(&who, op);
                    send_now.get_or_insert(None);
                }
                Ev::Msg(..) | Ev::Closed(_) => {}
            }
        }
        if peers_changed {
            let Role::Host(h) = &self.wt.role else { return };
            h.broadcast(&Msg::Peers { names: h.names() });
        }
        // 清單變了(內容、順序、播到第幾項):先送清單,再送狀態
        let key = (self.pl_rev(), self.idx);
        if self.wt.list_sent != Some(key) && !self.wt.peers.is_empty() {
            self.wt.list_sent = Some(key);
            let m = self.wt_list_msg(key.0);
            if let Role::Host(h) = &self.wt.role {
                h.broadcast(&m);
            }
            send_now.get_or_insert(None);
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
                Ev::Msg(_, Msg::Peers { names }) => {
                    self.wt.host_names = names.into_iter().take(MAX_PEERS).map(|n| features::clip_text(n.trim(), 40)).collect();
                }
                Ev::Msg(_, Msg::List { idx, items, .. }) => {
                    let items = clean_items(items);
                    dbg_t(&format!("watch together: list from host ({} items, idx {idx})", items.len()));
                    self.wt_apply_list(items, idx);
                }
                Ev::Msg(_, Msg::State { pos, paused, speed, media, title, .. }) => {
                    if pos.is_finite() && speed.is_finite() && speed > 0.0 {
                        self.wt.host_state = Some(HostState { pos, paused, speed: speed.clamp(0.25, 4.0), media: features::clip_text(&media, 8192), title: features::clip_text(&title, 200), at: Instant::now() });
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
            let is_url = wt_safe_url(&media);
            if self.wt.list.is_some() {
                // 有清單:播放清單裡對應的那一項
                self.wt_follow();
            } else if is_url && self.settings.wt_auto_open && self.wt.opened.as_deref() != Some(media.as_str()) {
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
            Role::Guest(_) => format!(
                "guest connected={} status={:?} mismatch={:?} rtt={:?} list={:?} tab={:?}",
                self.wt.connected,
                self.wt.status,
                self.wt.mismatch,
                self.wt.rtt,
                self.wt.list.as_ref().map(|(l, i)| (l.len(), *i)),
                self.wt_tab().map(|t| if t == self.play_tab { self.playlist.clone() } else { self.tabs[t].items.clone() })
            ),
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
        crate::ui_kit::dialog(
            ctx,
            t!("一起看", "Watch together"),
            &mut open,
            400.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
            let pal = crate::theme::palette(ui);
            ui.set_max_width(380.0);
            match &self.wt.role {
                Role::None => self.wt_idle_ui(ui),
                Role::Host(h) => {
                    let (port, code) = (h.port, h.code.clone());
                    self.remote_ui.net.refresh(false);
                    let ip = self.remote_ui.net.current().map(|a| a.ip.to_string()).unwrap_or_else(|| "?".into());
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
                        ui.label(RichText::new(&code).monospace().size(crate::theme::theme(ui.ctx()).type_scale[4]).color(pal.accent));
                        ui.end_row();
                    });
                    self.remote_ui.net.ui(ui, &self.wake);
                    ui.add_space(4.0);
                    if self.wt.peers.is_empty() {
                        ui.label(RichText::new(t!("等待其他人加入…", "Waiting for others to join…")).weak());
                    } else {
                        ui.label(tf!("{} 人一起看:{}", "{} watching with you: {}", self.wt.peers.len(), self.wt.peers.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("、")));
                    }
                    crate::settingswin::note(ui, t!("把位址與房間代碼告訴對方。你的播放清單會同步給每個人,大家都可以點播、加入、移除與排序。本機檔案要每個人都有同一個檔案(依檔名比對)。", "Give the others the address and room code. Your playlist is shared with everyone, and anyone can play, add, remove or reorder items. For local files everyone needs the same file (matched by file name)."));
                    self.wt_dirs_ui(ui);
                    if crate::ui_kit::danger_button(ui, t!("結束房間", "Close room")).clicked() {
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
                            ui.label(RichText::new(tf!("主持人正在播放:{m}\n請開啟同一部影片才能同步。", "The host is playing: {m}\nOpen the same video to stay in sync.")).color(pal.warning));
                        } else if self.wt.host_state.is_some() {
                            ui.label(RichText::new(t!("同步中", "In sync")).color(pal.success));
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(&self.wt.status);
                        });
                    }
                    if self.wt.connected {
                        self.wt_dirs_ui(ui);
                    }
                    if crate::ui_kit::secondary_button(ui, t!("離開", "Leave")).clicked() {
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
            let pal = crate::theme::palette(ui);
            ui.label(RichText::new(&self.wt.status).color(pal.warning));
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
        if ui.checkbox(&mut auto, t!("自動播放主持人正在播的項目", "Automatically play what the host is playing")).changed() {
            self.settings.wt_auto_open = auto;
            self.settings.save();
        }
        if ui.button(t!("加入", "Join")).clicked() {
            self.wt_join();
        }
        self.wt_dirs_ui(ui);
        crate::settingswin::note(ui, t!("要在同一個區域網路(或 Tailscale、ZeroTier 等虛擬網路)。主持人的 Windows 防火牆擋下連線時,開房間後會顯示「允許連線」按鈕。", "Everyone must be on the same local network (or a virtual network such as Tailscale or ZeroTier). If Windows Firewall blocks the host, an 'Allow connections' button appears after opening the room."));
    }
}

impl App {
    /// 依檔名尋找本機檔案時另外搜尋的資料夾
    fn wt_dirs_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(tf!("本機檔案的搜尋資料夾({})", "Folders to search for local files ({})", self.settings.wt_media_dirs.len())).id_salt("wt_dirs").show(ui, |ui| {
            crate::settingswin::note(ui, t!("清單裡的本機檔案會依檔名,在你的其他播放清單、播放記錄與這些資料夾(含子資料夾)裡尋找。", "Local files in the list are looked up by file name in your other playlists, your history and these folders (including subfolders)."));
            let mut remove = None;
            for (i, d) in self.settings.wt_media_dirs.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("✕").clicked() {
                        remove = Some(i);
                    }
                    ui.label(RichText::new(d).small());
                });
            }
            let mut changed = false;
            if let Some(i) = remove {
                self.settings.wt_media_dirs.remove(i);
                changed = true;
            }
            ui.horizontal(|ui| {
                #[cfg(windows)]
                if self.settings.wt_media_dirs.len() < 20 && ui.button(t!("加入資料夾…", "Add folder…")).clicked() {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        let d = d.to_string_lossy().into_owned();
                        if !self.settings.wt_media_dirs.contains(&d) {
                            self.settings.wt_media_dirs.push(d);
                            changed = true;
                        }
                    }
                }
                if self.wt.scan_rx.is_some() {
                    ui.spinner();
                } else if !self.wt.dir_index.is_empty() {
                    ui.label(RichText::new(tf!("{} 個檔案", "{} files", self.wt.dir_index.len())).small().weak());
                }
            });
            if changed {
                self.settings.save();
                self.wt_rescan();
            }
        });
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
            Msg::List { rev: 7, idx: 1, items: vec![Item { media: "a.mkv".into(), title: String::new(), url: false }, Item { media: "https://youtu.be/x".into(), title: "X".into(), url: true }] },
            Msg::Edit { op: EditOp::Play { i: 2 } },
            Msg::Edit { op: EditOp::Add { items: vec!["b.mp4".into(), "https://example.com/v.m3u8".into()] } },
            Msg::Edit { op: EditOp::Remove { i: 0 } },
            Msg::Edit { op: EditOp::Move { from: 3, to: 0 } },
        ] {
            let l = m.line();
            assert!(!l.contains('\n'));
            assert_eq!(serde_json::from_str::<Msg>(&l).unwrap(), m);
        }
    }

    #[test]
    fn list_keeps_the_hosts_numbering() {
        let it = |m: &str| Item { media: m.into(), title: String::new(), url: false };
        let long = format!("{}.mp4", "影".repeat(200)); // 604 位元組,但 NTFS 可以有這樣的檔名
        let v = clean_items(vec![it("a.mp4"), it(r"\\evil\share\x.mp4"), it(&long), it("https://youtu.be/x"), it("")]);
        assert_eq!(v.iter().map(|i| i.media.as_str()).collect::<Vec<_>>(), ["a.mp4", "?", &long, "https://youtu.be/x", "?"]);
        assert!(v[3].url && !v[1].url);
        assert!(is_placeholder(Path::new("?")));
        assert!(wt_safe_url("https://youtu.be/x"));
        assert!(wt_safe_url("https://www.youtube.com/watch?v=abc"));
        assert!(wt_safe_url("https://1.1.1.1/a.mp4"));
        assert!(!wt_safe_url("http://127.0.0.1:8080/a"));
        assert!(!wt_safe_url("http://localhost/a"));
        assert!(!wt_safe_url("http://169.254.169.254/latest"));
        assert!(!wt_safe_url("http://192.168.1.1/a"));
        assert!(!wt_safe_url("http://[::ffff:127.0.0.1]/a"));
        assert!(!wt_safe_url("http://[::ffff:192.168.1.1]/a"));
        assert!(!wt_safe_url("http://[::ffff:169.254.169.254]/latest"));
        assert!(!wt_safe_url("http://[::ffff:100.64.0.1]/a"));
        assert!(!wt_safe_url("http://100.64.0.1/a"));
        assert!(!wt_safe_url("http://100.127.255.254/a"));
        assert!(!wt_safe_url("http://2130706433/a"));
        assert!(!wt_safe_url("http://0x7f000001/a"));
        assert!(!wt_safe_url("http://127.1/a"));
        assert!(!wt_safe_url("http://0177.0.0.1/a"));
        assert!(!wt_safe_url("rtsp://example.com/live"));
        assert!(ct_eq("123456", "123456") && !ct_eq("123456", "123457") && !ct_eq("123456", "12345"));
    }

    /// 一個字一個字慢慢送的連線要在期限內切斷,正常的一行照樣讀得到
    #[test]
    fn slow_handshake_is_dropped() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let mut r = BufReader::new(l.accept().unwrap().0);
        c.write_all(b"{\"t\":\"ping\",\"ts\":5}\n").unwrap();
        assert_eq!(read_msg_within(&mut r, Duration::from_secs(5), MAX_LINE), Some(Ok(Msg::Ping { ts: 5 })));
        let t = std::thread::spawn(move || {
            while c.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        assert_eq!(read_msg_within(&mut r, Duration::from_millis(200), MAX_LINE), None);
        assert!(start.elapsed() < Duration::from_secs(3));
        drop(r);
        t.join().unwrap();
    }

    #[test]
    fn neutral_leave_does_not_reset_lockout() {
        let mut g = HsGuard::default();
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 9));
        for _ in 0..4 {
            assert!(g.try_enter(ip));
            g.leave(ip, AuthOutcome::Fail);
        }
        assert!(g.try_enter(ip));
        g.leave(ip, AuthOutcome::Neutral);
        assert!(g.try_enter(ip));
        g.leave(ip, AuthOutcome::Fail);
        assert!(!g.try_enter(ip));
    }

    #[test]
    fn guest_flood_limits() {
        assert_eq!(MAX_EDIT_ADD, 50);
        assert_eq!(MAX_GUEST_LINE, 64 * 1024);
        let mut rl = RateLimit::new(MAX_GUEST_MSG_PER_SEC);
        let t0 = rl.win_start;
        for _ in 0..MAX_GUEST_MSG_PER_SEC {
            assert!(rl.allow(t0));
        }
        assert!(!rl.allow(t0));
        assert!(!rl.allow(t0 + Duration::from_millis(500)));
        assert!(rl.allow(t0 + Duration::from_secs(1)));

        let (tx, rx) = std::sync::mpsc::sync_channel::<Ev>(1);
        tx.try_send(Ev::Msg(1, Msg::Req { op: "pause".into(), pos: 0.0 })).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let th = std::thread::spawn(move || send_lifecycle(&tx, Ev::Left(7), &|| {}, &stop2));
        std::thread::sleep(Duration::from_millis(25));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Ok(Ev::Msg(1, _))));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Ok(Ev::Left(7))));
        th.join().unwrap();
    }

    #[test]
    fn bad_edits_are_rejected() {
        assert!(serde_json::from_str::<Msg>(r#"{"t":"edit","op":{"k":"remove","i":-1}}"#).is_err());
        assert!(serde_json::from_str::<Msg>(r#"{"t":"edit","op":{"k":"format_disk"}}"#).is_err());
    }

    /// 移除 / 排序套用在清單上,目前播放的位置跟著項目
    #[test]
    fn edit_ops_on_a_vec() {
        use crate::tabs::{vec_move, vec_remove};
        let mut v = vec!["a", "b", "c", "d"];
        let mut idx = 2; // c
        assert!(vec_move(&mut v, &mut idx, 3, 0));
        assert_eq!((v.as_slice(), v[idx]), (["d", "a", "b", "c"].as_slice(), "c"));
        assert_eq!(vec_remove(&mut v, &mut idx, 0, true), Some("d"));
        assert_eq!(v[idx], "c");
        // 刪除正在播的 c:idx 退到 b,「下一個」就是原本的下一項
        assert_eq!(vec_remove(&mut v, &mut idx, 2, true), Some("c"));
        assert_eq!((v.len(), idx), (2, 1));
        assert!(vec_remove(&mut v, &mut idx, 9, true).is_none());
        assert!(!vec_move(&mut v, &mut idx, 0, 5));
    }

    #[test]
    fn resolves_local_files_by_name() {
        let base = std::env::temp_dir().join(format!("sp_wt_test_{}", std::process::id()));
        let deep = base.join("Season 1").join("extra");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(base.join("Season 1").join("Ep01.MKV"), b"x").unwrap();
        std::fs::write(deep.join("bonus.mp4"), b"x").unwrap();
        std::fs::write(base.join("notes.txt"), b"x").unwrap();
        let idx = scan_media_dirs(std::slice::from_ref(&base), 8, 100);
        assert_eq!(resolve_name(&idx, "ep01.mkv"), Some(base.join("Season 1").join("Ep01.MKV")));
        assert_eq!(resolve_name(&idx, "bonus.mp4"), Some(deep.join("bonus.mp4")));
        assert_eq!(resolve_name(&idx, "notes.txt"), None, "only media files are indexed");
        assert_eq!(resolve_name(&idx, "..\\bonus.mp4"), None, "names with paths are refused");
        // 深度上限
        assert_eq!(resolve_name(&scan_media_dirs(std::slice::from_ref(&base), 1, 100), "bonus.mp4"), None);
        // 其他分頁的項目:網址與相對路徑不收
        let mut m = HashMap::new();
        let a = base.join("x.mkv");
        index_paths(&mut m, [a.as_path(), Path::new("rel.mkv"), Path::new("https://e.com/y.mkv")]);
        assert_eq!(m.len(), 1);
        assert!(is_placeholder(Path::new("rel.mkv")) && !is_placeholder(&a) && !is_placeholder(Path::new("https://e.com/y.mkv")));
        assert_eq!(media_of(&a), "x.mkv");
        let _ = std::fs::remove_dir_all(&base);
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
        g.send(&Msg::Edit { op: EditOp::Move { from: 1, to: 0 } });
        assert!(matches!(wait(&host.rx), Ev::Msg(_, Msg::Edit { op: EditOp::Move { from: 1, to: 0 } })));
        let big: Vec<Item> = (0..MAX_LIST).map(|i| Item { media: format!("video file number {i:05} with a long name.mkv"), title: String::new(), url: false }).collect();
        host.broadcast(&Msg::List { rev: 1, idx: 5, items: big });
        assert!(matches!(wait(&g.rx), Ev::Msg(0, Msg::List { idx: 5, ref items, .. }) if items.len() == MAX_LIST));
        g.send(&Msg::Ping { ts: 7 });
        assert!(matches!(wait(&g.rx), Ev::Msg(0, Msg::Pong { ts: 7 })));
        drop(g);
        assert!(matches!(wait(&host.rx), Ev::Left(_)));
    }
}
