//! Chromium 瀏覽器擴充功能橋接(Native Messaging Host)。
//!
//! 讓 Chrome / Edge / Brave / Vivaldi 等 Chromium 瀏覽器擴充功能透過官方的
//! Native Messaging 協定(stdin / stdout 長度前綴 JSON)將 YouTube / Bilibili / Twitch / Niconico 影片網址
//! 交給簡易播放器開啟:
//! - 不必經過自訂 URL 協定,不會跳出瀏覽器確認視窗,也不會被任意網站濫用
//! - 只接受固定擴充功能 ID(`EXT_ID`)的連線與白名單網站(`sites::SITES`)的 http(s) 網址
//! - 若播放器已經開啟(且設定為「在目前視窗播放」),直接透過現有的 IPC 具名管道轉交,不必再開新行程

use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const HOST_NAME: &str = "com.simpleplayer.bridge";
/// 對應 `browser-extension/manifest.json` 內固定公鑰產生的擴充功能 ID
pub const EXT_ID: &str = "dijopmjppfpaaplmhegipncbblloejph";

const MAX_MSG_LEN: usize = 16 * 1024;
const MAX_URL_LEN: usize = 2048;


/// 啟動參數是否為瀏覽器 Native Messaging 呼叫(或測試用的 `--native-host`)。
pub fn is_native_host_invocation(args: &[std::ffi::OsString]) -> bool {
    let Some(first) = args.first().and_then(|a| a.to_str()) else {
        return false;
    };
    first == "--native-host" || first == format!("chrome-extension://{EXT_ID}/")
}

/// 驗證並清理來自瀏覽器擴充功能的網址:只接受支援網站(`sites::SITES`)的 http(s) 網址。
pub fn validate_url(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim();
    if s.is_empty() || s.len() > MAX_URL_LEN {
        return Err("網址為空或過長");
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("網址包含非法字元");
    }
    let lower = s.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("只支援 http / https 網址")?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..auth_end];
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return Err("不支援的網址格式");
    }
    if crate::sites::site_of_host(host).is_none() {
        return Err("只允許開啟支援的網站(YouTube、Bilibili、Twitch、Niconico)");
    }
    if !crate::features::is_url(s) {
        return Err("不支援的網址格式");
    }
    Ok(s.to_string())
}

fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_MSG_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message length out of range"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

fn write_frame<W: Write>(w: &mut W, val: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(val)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let len = bytes.len() as u32;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

fn open_in_player(url: &str, new_window: bool) -> Result<&'static str, String> {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX);
    }

    let settings = crate::store::Settings::load();
    if !new_window && settings.open_mode != "new_window" && crate::ipc::try_forward(crate::ipc::Channel::Main, &[PathBuf::from(url)]) {
        return Ok("forwarded");
    }

    let exe = std::env::current_exe().map_err(|e| format!("無法取得執行檔路徑: {e}"))?;
    spawn_detached(&exe, url, new_window)?;
    Ok("spawned")
}

#[cfg(windows)]
fn spawn_detached(exe: &Path, url: &str, new_window: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    let make_cmd = |flags: u32| {
        let mut cmd = Command::new(exe);
        if new_window {
            cmd.arg("--new");
        }
        cmd.arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags);
        cmd
    };

    // Chrome 會在 Windows Job Object 中啟動 Native Messaging Host;
    // 優先脫離 Job Object,避免瀏覽器關閉 host 時連帶結束剛啟動的播放器。
    // 若 Job Object 不允許脫離(ERROR_ACCESS_DENIED),改用一般獨立行程群組啟動。
    match make_cmd(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP).spawn() {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => make_cmd(CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map(|_| ())
            .map_err(|e2| format!("無法啟動簡易播放器: {e2}")),
        Err(e) => Err(format!("無法啟動簡易播放器: {e}")),
    }
}

#[cfg(not(windows))]
fn spawn_detached(exe: &Path, url: &str, new_window: bool) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    if new_window {
        cmd.arg("--new");
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("無法啟動簡易播放器: {e}"))
}

fn handle_request(msg: &Value) -> Value {
    let action = msg.get("action").and_then(Value::as_str).unwrap_or("");
    match action {
        "ping" => {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "exe": exe,
            })
        }
        "open" => {
            let raw_url = msg.get("url").and_then(Value::as_str).unwrap_or("");
            let new_window = msg.get("new_window").and_then(Value::as_bool).unwrap_or(false);
            let url = match validate_url(raw_url) {
                Ok(u) => u,
                Err(e) => return json!({ "ok": false, "error": e }),
            };
            match open_in_player(&url, new_window) {
                Ok(mode) => json!({ "ok": true, "mode": mode }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        _ => json!({ "ok": false, "error": "未知的操作" }),
    }
}

/// 執行 Native Messaging 訊息迴圈(stdin 讀請求 → stdout 回應,直到瀏覽器關閉管道)。
pub fn run() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut r = stdin.lock();
    let mut w = stdout.lock();

    while let Ok(Some(frame)) = read_frame(&mut r) {
        let resp = match serde_json::from_slice::<Value>(&frame) {
            Ok(v) => handle_request(&v),
            Err(_) => json!({ "ok": false, "error": "無效的 JSON 格式" }),
        };
        if write_frame(&mut w, &resp).is_err() {
            break;
        }
    }
}

/// 尋找瀏覽器擴充功能資料夾(與執行檔同層的 `browser-extension`,開發模式下也檢查專案根目錄)。
pub fn extension_dir() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let direct = exe_dir.join("browser-extension");
    if direct.join("manifest.json").is_file() {
        return Some(direct);
    }
    // 開發模式:target\release\simpleplayer.exe → 上兩層專案根目錄
    let dev = exe_dir.parent()?.parent()?.join("browser-extension");
    if dev.join("manifest.json").is_file() {
        return Some(dev);
    }
    None
}

#[cfg(windows)]
mod imp {
    use super::{EXT_ID, HOST_NAME};
    use serde_json::json;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const REG_KEYS: &[&str] = &[
        r"Software\Google\Chrome\NativeMessagingHosts\com.simpleplayer.bridge",
        r"Software\Microsoft\Edge\NativeMessagingHosts\com.simpleplayer.bridge",
        r"Software\Chromium\NativeMessagingHosts\com.simpleplayer.bridge",
    ];

    fn w(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn manifest_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(crate::store::data_dir);
        base.join("SimplePlayer").join(format!("{HOST_NAME}.json"))
    }

    fn set_default_str(subkey: &str, value: &str) -> Result<(), String> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = w(subkey);
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                p.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE | KEY_READ,
                std::ptr::null(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        if r != 0 {
            return Err(format!("無法建立登錄機碼 {subkey} (錯誤 {r})"));
        }
        let v = w(value);
        let r2 = unsafe {
            RegSetValueExW(
                h,
                std::ptr::null(),
                0,
                REG_SZ,
                v.as_ptr() as *const u8,
                (v.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(h) };
        if r2 != 0 {
            return Err(format!("無法寫入登錄值 {subkey} (錯誤 {r2})"));
        }
        Ok(())
    }

    fn read_default_str(subkey: &str) -> Option<String> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = w(subkey);
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, p.as_ptr(), 0, KEY_READ, &mut h) } != 0 {
            return None;
        }
        let mut ty: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        let out = unsafe {
            if RegQueryValueExW(h, std::ptr::null(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size) == 0
                && ty == REG_SZ
                && size > 0
                && size <= 65536
            {
                let mut buf = vec![0u16; (size as usize).div_ceil(2)];
                if RegQueryValueExW(h, std::ptr::null(), std::ptr::null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut size) == 0 {
                    while buf.last() == Some(&0) {
                        buf.pop();
                    }
                    Some(String::from_utf16_lossy(&buf))
                } else {
                    None
                }
            } else {
                None
            }
        };
        unsafe { RegCloseKey(h) };
        out
    }

    pub fn is_registered() -> bool {
        let mp = manifest_path();
        if !mp.is_file() {
            return false;
        }
        let expected = mp.display().to_string();
        REG_KEYS
            .iter()
            .any(|k| read_default_str(k).map(|v| v.eq_ignore_ascii_case(&expected)).unwrap_or(false))
    }

    /// 登錄 Chromium Native Messaging Host(只寫目前使用者的 HKCU,不需要系統管理員)。
    pub fn register() -> Result<PathBuf, String> {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .map_err(|e| e.to_string())?;
        let mp = manifest_path();
        if let Some(parent) = mp.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("無法建立資料夾: {e}"))?;
        }
        let manifest = json!({
            "name": HOST_NAME,
            "description": "SimplePlayer browser extension bridge",
            "path": exe,
            "type": "stdio",
            "allowed_origins": [
                format!("chrome-extension://{EXT_ID}/")
            ]
        });
        let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
        std::fs::write(&mp, text).map_err(|e| format!("無法寫入橋接設定檔: {e}"))?;

        let mp_str = mp.display().to_string();
        for key in REG_KEYS {
            set_default_str(key, &mp_str)?;
        }
        Ok(mp)
    }

    /// 移除 Native Messaging Host 登錄與設定檔。
    pub fn unregister() -> Result<(), String> {
        for key in REG_KEYS {
            let p = w(key);
            unsafe {
                RegDeleteKeyW(HKEY_CURRENT_USER, p.as_ptr());
            }
        }
        let mp = manifest_path();
        if mp.is_file() {
            let _ = std::fs::remove_file(&mp);
        }
        Ok(())
    }

    /// 若已登錄但播放器被搬到別的資料夾,啟動時自動更新橋接設定檔內的執行檔路徑。
    pub fn refresh_if_registered() {
        if !is_registered() {
            return;
        }
        let Ok(exe) = std::env::current_exe().map(|p| p.display().to_string()) else {
            return;
        };
        let mp = manifest_path();
        let registered = std::fs::read_to_string(&mp)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(str::to_string));
        // 只在原本登錄的執行檔已經不在(播放器被搬走)時更新;
        // 否則啟動另一份(開發版、可攜版)會默默把瀏覽器連結搶過去
        let same = registered.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&exe));
        if !same && crate::assoc::registered_exe_gone(registered.as_deref()) {
            let _ = register();
        }
    }

    pub fn open_folder(dir: &Path) {
        let op = w("open");
        let target = w(&dir.display().to_string());
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL as _,
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::{Path, PathBuf};
    pub fn is_registered() -> bool {
        false
    }
    pub fn register() -> Result<PathBuf, String> {
        Err("目前只支援 Windows 自動登錄".into())
    }
    pub fn unregister() -> Result<(), String> {
        Ok(())
    }
    pub fn refresh_if_registered() {}
    pub fn open_folder(_dir: &Path) {}
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_youtube_and_bilibili_urls() {
        assert!(validate_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_ok());
        assert!(validate_url("https://youtu.be/dQw4w9WgXcQ?t=42").is_ok());
        assert!(validate_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123").is_ok());
        assert!(validate_url("https://www.youtube.com/shorts/abcdefghijk").is_ok());
        assert!(validate_url("https://www.bilibili.com/video/BV1xx411c7mD?p=2").is_ok());
        assert!(validate_url("https://www.bilibili.com/bangumi/play/ep12345").is_ok());
        assert!(validate_url("https://www.twitch.tv/videos/123456789").is_ok());
        assert!(validate_url("https://clips.twitch.tv/SomeSlug-abc").is_ok());
        assert!(validate_url("https://www.nicovideo.jp/watch/sm9").is_ok());
        assert!(validate_url("https://nico.ms/sm9").is_ok());
        assert!(validate_url("https://twitch.tv.evil.com/videos/1").is_err());
        assert!(validate_url("https://b23.tv/abc1234").is_ok());
    }

    #[test]
    fn rejects_untrusted_or_malformed_urls() {
        assert!(validate_url("https://example.com/watch?v=dQw4w9WgXcQ").is_err());
        assert!(validate_url("https://youtube.com@evil.com/watch?v=123").is_err());
        assert!(validate_url("https://www.youtube.com:8443/watch?v=123").is_err());
        assert!(validate_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_url("lavfi://testsrc").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("https://www.youtube.com/watch?v=123 --bad").is_err());
        assert!(validate_url("").is_err());
    }

    #[test]
    fn roundtrips_native_messaging_frames() {
        let mut buf = Vec::new();
        let req = json!({ "action": "ping" });
        write_frame(&mut buf, &req).unwrap();
        let mut cursor = io::Cursor::new(buf);
        let raw = read_frame(&mut cursor).unwrap().unwrap();
        let decoded: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(decoded, req);
        assert!(read_frame(&mut cursor).unwrap().is_none());
    }
}
