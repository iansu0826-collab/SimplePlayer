//! 程式之間轉交檔案:第二次開啟程式時,把檔案交給已經在執行的播放器,然後自己結束。
//!
//! 有兩條通道:
//! - `Channel::Main`:「在目前視窗播放」模式用。第一個播放器一直持有,收到就取代目前播放的檔案。
//! - `Channel::Burst`:「開新視窗播放」模式用。檔案總管一次選取多個檔案開啟時,會同時啟動很多個
//!   程式;第一個開新視窗並短暫持有這條通道,其餘的把檔案交給它,合併成同一個新視窗。
//!   閒置一小段時間後就關閉,之後再開檔案就會是另一個新視窗。
//!
//! Windows 用具名管道(只授權給目前使用者,兩端互相確認同一使用者、同一工作階段,拒絕遠端連線);
//! 其他平台用使用者設定資料夾裡的 Unix socket(權限 0700)。
//! 協定:第一行 "SPv1",之後每行一個路徑(UTF-8)。

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

const MAGIC: &str = "SPv1";
const MAGIC_PREFETCH: &str = "SPv1-PREFETCH";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Channel {
    Main,
    Burst,
    /// 背景預解析通知(共用 Main 管道,不搶視窗焦點、不中斷目前播放)
    Prefetch,
}

/// 收到的轉交:從哪條通道來、檔案清單
pub type Msg = (Channel, Vec<PathBuf>);

impl Channel {
    fn suffix(self) -> &'static str {
        match self {
            Channel::Main | Channel::Prefetch => "",
            Channel::Burst => "-burst",
        }
    }
}

/// 建立伺服端的結果
#[derive(PartialEq, Debug)]
pub enum Serve {
    /// 成功,本程式就是主程式
    Ok,
    /// 已經有別的播放器是主程式(應改為轉交)
    Busy,
    /// 其他錯誤(放棄單一視窗,照常啟動)
    Failed,
}
const MAX_MSG: usize = 64 * 1024 * 1024; // 64MB:幾萬個路徑也夠用

fn encode_for(ch: Channel, paths: &[PathBuf]) -> Vec<u8> {
    let mut s = String::from(if ch == Channel::Prefetch { MAGIC_PREFETCH } else { MAGIC });
    s.push('\n');
    for p in paths {
        let t = p.to_string_lossy();
        if !t.contains('\n') {
            s.push_str(&t);
            s.push('\n');
        }
    }
    s.into_bytes()
}

#[cfg(test)]
fn encode(paths: &[PathBuf]) -> Vec<u8> {
    encode_for(Channel::Main, paths)
}

const MAX_PATHS: usize = 100_000;

fn decode_for(buf: &[u8], default_ch: Channel) -> Option<(Channel, Vec<PathBuf>)> {
    // 超過上限的訊息整份丟棄(不要開啟被截斷的半份清單)
    if buf.len() > MAX_MSG {
        return None;
    }
    let s = std::str::from_utf8(buf).ok()?;
    let mut lines = s.lines();
    let ch = match lines.next()? {
        MAGIC => default_ch,
        MAGIC_PREFETCH => Channel::Prefetch,
        _ => return None,
    };
    Some((ch, lines.filter(|l| !l.is_empty()).take(MAX_PATHS).map(PathBuf::from).collect()))
}

#[cfg(test)]
fn decode(buf: &[u8]) -> Option<Vec<PathBuf>> {
    decode_for(buf, Channel::Main).map(|(_, v)| v)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{EqualSid, GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Pipes::*;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    // ---- 管道兩端的身分驗證 ------------------------------------------------
    //
    // 管道名稱可以預測,同一台電腦上的其他使用者可以搶先建立同名管道(squatting),
    // 騙第二個播放器把檔案清單送過去。所以:
    // - 伺服端:管道只授權給目前使用者;接到連線後再確認對方是同一使用者、同一工作階段
    // - 用戶端:送出前確認伺服端是同一使用者、同一工作階段,而且只允許對方「識別」
    //   自己的身分(SECURITY_IDENTIFICATION),不能拿來冒用

    /// 行程的使用者 SID(TOKEN_USER 緩衝區,SID 指標指向緩衝區內部)
    struct UserSid(Vec<u64>);

    impl UserSid {
        fn sid(&self) -> *mut core::ffi::c_void {
            unsafe { (*(self.0.as_ptr() as *const TOKEN_USER)).User.Sid }
        }
        fn of_process(process: HANDLE) -> Option<Self> {
            unsafe {
                let mut token: HANDLE = std::ptr::null_mut();
                if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                    return None;
                }
                let mut len: u32 = 0;
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
                let mut out = None;
                if len >= std::mem::size_of::<TOKEN_USER>() as u32 && len < 4096 {
                    // u64 對齊,讓 TOKEN_USER 的指標欄位可以安全讀取
                    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
                    if GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut _, len, &mut len) != 0 {
                        out = Some(Self(buf));
                    }
                }
                CloseHandle(token);
                out
            }
        }
        fn current() -> Option<Self> {
            Self::of_process(unsafe { GetCurrentProcess() })
        }
        fn of_pid(pid: u32) -> Option<Self> {
            unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    return None; // 打不開(通常是別的使用者的行程)= 不信任
                }
                let r = Self::of_process(h);
                CloseHandle(h);
                r
            }
        }
        fn same_as(&self, other: &Self) -> bool {
            unsafe { EqualSid(self.sid(), other.sid()) != 0 }
        }
        fn to_string_sid(&self) -> Option<String> {
            unsafe {
                let mut p: *mut u16 = std::ptr::null_mut();
                if ConvertSidToStringSidW(self.sid(), &mut p) == 0 || p.is_null() {
                    return None;
                }
                let mut n = 0usize;
                while *p.add(n) != 0 && n < 256 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                LocalFree(p as _);
                Some(s)
            }
        }
    }

    fn session_of(pid: u32) -> Option<u32> {
        let mut sid: u32 = 0;
        (unsafe { ProcessIdToSessionId(pid, &mut sid) } != 0).then_some(sid)
    }

    /// 對方行程是否和自己同一使用者、同一工作階段
    fn peer_trusted(pid: u32) -> bool {
        let (Some(me), Some(peer)) = (UserSid::current(), UserSid::of_pid(pid)) else { return false };
        me.same_as(&peer) && session_of(pid).is_some() && session_of(pid) == session_of(unsafe { GetCurrentProcessId() })
    }

    fn pipe_name(ch: Channel) -> Vec<u16> {
        let user: String = std::env::var("USERNAME")
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        let mut sid: u32 = 0;
        unsafe {
            ProcessIdToSessionId(GetCurrentProcessId(), &mut sid);
        }
        let name = format!(r"\\.\pipe\SimplePlayer-{user}-{sid}{}", ch.suffix());
        crate::util::wide(name)
    }

    /// 以用戶端身分連上管道(只允許對方識別身分,不能冒用)
    unsafe fn connect(name: &[u16]) -> HANDLE {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            std::ptr::null_mut(),
        )
    }

    pub fn try_forward(ch: Channel, paths: &[PathBuf]) -> bool {
        let name = pipe_name(ch);
        unsafe {
            let mut h = INVALID_HANDLE_VALUE;
            for _ in 0..3 {
                // SECURITY_IDENTIFICATION:伺服端只能「看到」我們的身分,不能冒用(防止假冒的伺服端借用權限)
                h = connect(&name);
                if h != INVALID_HANDLE_VALUE {
                    break;
                }
                if GetLastError() != ERROR_PIPE_BUSY {
                    return false; // 沒有其他播放器在執行
                }
                WaitNamedPipeW(name.as_ptr(), 2000);
            }
            if h == INVALID_HANDLE_VALUE {
                return false;
            }
            // 確認伺服端是同一使用者、同一工作階段的程式,才送出檔案清單
            let mut server_pid: u32 = 0;
            if GetNamedPipeServerProcessId(h, &mut server_pid) == 0 || !peer_trusted(server_pid) {
                CloseHandle(h);
                crate::dbg_t("ipc: pipe server is not trusted, not forwarding");
                return false;
            }
            // 讓已開啟的播放器可以把自己的視窗帶到最前面(只授權給已驗證的伺服端 PID)
            if ch != Channel::Prefetch {
                AllowSetForegroundWindow(server_pid);
            }
            let data = encode_for(ch, paths);
            let mut off = 0usize;
            let mut ok = true;
            while off < data.len() {
                let mut written: u32 = 0;
                let chunk = (data.len() - off).min(1 << 20) as u32;
                if WriteFile(h, data[off..].as_ptr(), chunk, &mut written, std::ptr::null_mut()) == 0 || written == 0 {
                    ok = false;
                    break;
                }
                off += written as usize;
            }
            // 等伺服端讀完再關閉。否則本程式可能在伺服端開始處理前就關閉並結束,
            // 伺服端確認身分時打不開已結束的行程,這一批檔案就會被丟棄
            // (多選開啟時實測約 1/6 機率遺失一個檔案)。伺服端拒絕連線時這裡會立刻返回錯誤,不會卡住
            if ok {
                FlushFileBuffers(h);
            }
            CloseHandle(h);
            ok
        }
    }

    /// 建立伺服端。`idle_close`:閒置超過這段時間就關閉通道(Burst 用;Main 傳 None 一直開著)。
    pub fn serve(ch: Channel, tx: Sender<Msg>, wake: Arc<dyn Fn() + Send + Sync>, idle_close: Option<Duration>) -> Serve {
        let name = pipe_name(ch);
        // 管道只授權給目前使用者(D:P = 受保護的 DACL,不繼承;GA = 完整存取)。
        // 預設的 DACL 會給 Everyone 讀取權,這裡收緊為只有自己
        let Some(sddl) = UserSid::current().and_then(|s| s.to_string_sid()).map(|sid| format!("D:P(A;;GA;;;{sid})")) else {
            return Serve::Failed;
        };
        let sddl_w = crate::util::wide(&sddl);
        let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl_w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
            return Serve::Failed;
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                1 << 20,
                0,
                &sa,
            )
        };
        unsafe { LocalFree(sd as _) };
        if h == INVALID_HANDLE_VALUE {
            let e = unsafe { GetLastError() };
            // 管道已存在(別的播放器建立的)→ Busy
            return if e == ERROR_ACCESS_DENIED || e == ERROR_PIPE_BUSY { Serve::Busy } else { Serve::Failed };
        }
        let h = h as usize; // 讓 handle 可以移進執行緒
        let state = Arc::new(IdleState::new());
        if let Some(idle) = idle_close {
            spawn_idle_closer(state.clone(), name.clone(), idle);
        }
        std::thread::Builder::new()
            .name("ipc".into())
            .spawn(move || unsafe {
                let h = h as HANDLE;
                loop {
                    let ok = ConnectNamedPipe(h, std::ptr::null_mut()) != 0;
                    let err = if ok { 0 } else { GetLastError() };
                    // ERROR_NO_DATA:用戶端在我們呼叫 ConnectNamedPipe 之前就已經連上、寫完、關閉了
                    // (多選開啟時很多程式同時轉交,實測約 1/6 機率發生)。資料還在管道緩衝區裡,
                    // 照樣讀取,否則那一批檔案會遺失
                    let connected = ok || err == ERROR_PIPE_CONNECTED || err == ERROR_NO_DATA;
                    if !connected {
                        crate::dbg_t(&format!("ipc: ConnectNamedPipe error {err}"));
                    } else if err == ERROR_NO_DATA {
                        crate::dbg_t("ipc: client already closed before connect (reading buffered data)");
                    }
                    // 只接受同一使用者、同一工作階段的程式(DACL 之外再確認一次)
                    let mut client_pid: u32 = 0;
                    let trusted = connected && GetNamedPipeClientProcessId(h, &mut client_pid) != 0 && peer_trusted(client_pid);
                    if connected && !trusted {
                        crate::dbg_t("ipc: rejected connection from untrusted process");
                    }
                    if trusted {
                        let mut buf = Vec::new();
                        let mut tmp = vec![0u8; 1 << 16];
                        loop {
                            let mut read: u32 = 0;
                            let ok = ReadFile(h, tmp.as_mut_ptr(), tmp.len() as u32, &mut read, std::ptr::null_mut()) != 0;
                            if read > 0 {
                                buf.extend_from_slice(&tmp[..read as usize]);
                                if buf.len() > MAX_MSG {
                                    break;
                                }
                            }
                            if !ok || read == 0 {
                                break;
                            }
                        }
                        // 關閉中也照樣處理已送來的檔案,不會漏掉剛好在關閉前送達的那一批
                        if let Some((msg_ch, paths)) = decode_for(&buf, ch) {
                            state.touch();
                            if tx.send((msg_ch, paths)).is_err() {
                                break;
                            }
                            wake();
                        }
                    }
                    DisconnectNamedPipe(h);
                    if state.closing.load(Ordering::Acquire) {
                        break;
                    }
                }
                CloseHandle(h);
                state.done.store(true, Ordering::Release);
            })
            .map(|_| Serve::Ok)
            .unwrap_or(Serve::Failed)
    }

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    /// 暫時性通道(Burst)的閒置狀態
    struct IdleState {
        last: Mutex<Instant>,
        closing: AtomicBool,
        done: AtomicBool,
    }

    impl IdleState {
        fn new() -> Self {
            Self { last: Mutex::new(Instant::now()), closing: AtomicBool::new(false), done: AtomicBool::new(false) }
        }
        fn touch(&self) {
            if let Ok(mut l) = self.last.lock() {
                *l = Instant::now();
            }
        }
        fn idle_for(&self) -> Duration {
            self.last.lock().map(|l| l.elapsed()).unwrap_or_default()
        }
    }

    /// 閒置超過 `idle` 就關閉通道。伺服端執行緒卡在 ConnectNamedPipe(阻塞)裡,
    /// 所以設好「關閉中」後自己連上去一次把它喚醒;直到伺服端真的關閉為止。
    fn spawn_idle_closer(state: Arc<IdleState>, name: Vec<u16>, idle: Duration) {
        let _ = std::thread::Builder::new().name("ipc-idle".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(100));
            if state.done.load(Ordering::Acquire) {
                return;
            }
            if state.idle_for() >= idle {
                state.closing.store(true, Ordering::Release);
                unsafe {
                    let h = connect(&name);
                    if h != INVALID_HANDLE_VALUE {
                        CloseHandle(h); // 不送任何資料:伺服端解碼失敗後就會結束
                    }
                }
            }
        });
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    fn sock_path(ch: Channel) -> PathBuf {
        // Unix socket 路徑上限約 108 位元組,設定資料夾太深時改用較短的位置
        let file = format!("simpleplayer{}.sock", ch.suffix());
        let mut dir = crate::store::data_dir();
        if dir.join(&file).as_os_str().len() > 100 {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(std::env::var_os("HOME").unwrap_or_default()).map(|m| m.uid()).unwrap_or(0);
            dir = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|d| d.join(&file).as_os_str().len() <= 100)
                .unwrap_or_else(|| PathBuf::from(format!("/tmp/simpleplayer-{uid}")));
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        dir.join(file)
    }

    /// 資料夾必須屬於自己、且其他人沒有任何權限(/tmp 底下可能被別的使用者搶先建立)
    fn dir_is_private(path: &std::path::Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Some(dir) = path.parent() else { return false };
        let (Ok(meta), Ok(home)) = (std::fs::symlink_metadata(dir), std::fs::metadata(std::env::var_os("HOME").unwrap_or_default()))
        else {
            return false;
        };
        meta.is_dir() && meta.uid() == home.uid() && meta.mode() & 0o077 == 0
    }

    pub fn try_forward(ch: Channel, paths: &[PathBuf]) -> bool {
        let path = sock_path(ch);
        if !dir_is_private(&path) {
            return false;
        }
        match UnixStream::connect(path) {
            Ok(mut s) => s.write_all(&encode_for(ch, paths)).is_ok(),
            Err(_) => false,
        }
    }

    pub fn serve(ch: Channel, tx: Sender<Msg>, wake: Arc<dyn Fn() + Send + Sync>, idle_close: Option<Duration>) -> Serve {
        let path = sock_path(ch);
        if !dir_is_private(&path) {
            return Serve::Failed; // 不安全的位置:放棄單一視窗
        }
        if UnixStream::connect(&path).is_ok() {
            return Serve::Busy; // 有人在服務
        }
        let _ = std::fs::remove_file(&path); // 上次異常結束留下的 socket
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Serve::Busy,
            Err(_) => return Serve::Failed,
        };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        // 有閒置關閉時改用非阻塞 accept 輪詢,才能在閒置後自己結束
        if idle_close.is_some() && listener.set_nonblocking(true).is_err() {
            return Serve::Failed;
        }
        std::thread::Builder::new()
            .name("ipc".into())
            .spawn(move || {
                let mut last = std::time::Instant::now();
                loop {
                    let stream = match listener.accept() {
                        Ok((s, _)) => s,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if idle_close.map(|d| last.elapsed() >= d).unwrap_or(false) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                            continue;
                        }
                        Err(_) => continue,
                    };
                    let _ = stream.set_nonblocking(false);
                    let mut buf = Vec::new();
                    // 逾時:避免某個連線卡住不送資料,讓後面的轉交都排不進來
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    // 多讀 1 位元組,用來判斷是否超過上限(超過就整份丟棄)
                    let _ = stream.take(MAX_MSG as u64 + 1).read_to_end(&mut buf);
                    if let Some((msg_ch, paths)) = decode_for(&buf, ch) {
                        last = std::time::Instant::now();
                        if tx.send((msg_ch, paths)).is_err() {
                            break;
                        }
                        wake();
                    }
                }
                if idle_close.is_some() {
                    let _ = std::fs::remove_file(&path);
                }
            })
            .map(|_| Serve::Ok)
            .unwrap_or(Serve::Failed)
    }
}

pub use imp::{serve, try_forward};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_order_and_unicode() {
        let paths: Vec<PathBuf> = [r"C:\影片\第 1 集.mkv", r"\\nas\share\a b.mp4", "https://youtu.be/abc"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(decode(&encode(&paths)), Some(paths));
        assert_eq!(decode(&encode(&[])), Some(vec![]));
        let pf = vec![PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ")];
        assert_eq!(decode_for(&encode_for(Channel::Prefetch, &pf), Channel::Main), Some((Channel::Prefetch, pf)));
    }

    #[test]
    fn paths_with_newlines_are_dropped() {
        let paths = vec![PathBuf::from("ok.mp4"), PathBuf::from("bad\nC:/evil.mp4"), PathBuf::from("ok2.mp4")];
        assert_eq!(decode(&encode(&paths)), Some(vec![PathBuf::from("ok.mp4"), PathBuf::from("ok2.mp4")]));
    }

    #[test]
    fn rejects_bad_header_or_encoding() {
        assert_eq!(decode(b""), None);
        assert_eq!(decode(b"SPv2\na.mp4\n"), None);
        assert_eq!(decode(b"a.mp4\n"), None);
        assert_eq!(decode(b"SPv1\n\xff\xfe\n"), None);
    }

    #[test]
    fn crlf_and_blank_lines() {
        assert_eq!(decode(b"SPv1\r\na.mp4\r\n\r\nb.mp4"), Some(vec![PathBuf::from("a.mp4"), PathBuf::from("b.mp4")]));
    }

    #[test]
    fn limits() {
        let mut big = b"SPv1\n".to_vec();
        big.resize(MAX_MSG + 1, b'a');
        assert_eq!(decode(&big), None);
        let many: String = std::iter::once("SPv1".to_string()).chain((0..MAX_PATHS + 10).map(|i| i.to_string())).collect::<Vec<_>>().join("\n");
        assert_eq!(decode(many.as_bytes()).unwrap().len(), MAX_PATHS);
    }
}
