//! 各模組共用的小工具:時間、十六進位、網址編碼、HTTP 連線設定、啟動外部程式。

use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// UNIX 時間(秒)
pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// UNIX 時間(毫秒)
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 網址查詢字串的百分號編碼
pub fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Windows API 用的 UTF-16 字串(以 NUL 結尾)
#[cfg(windows)]
pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// 對外連線的共同設定:只走 https(轉址也是),HTTP 錯誤狀態由呼叫端判斷。
/// 例外(本機的引擎、測試伺服器)自己改 `https_only(false)`
pub fn http() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder().http_status_as_error(false).https_only(true)
}

pub fn agent(timeout: Duration) -> ureq::Agent {
    static POOL: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<Duration, ureq::Agent>>> = std::sync::OnceLock::new();
    let pool = POOL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(mut map) = pool.lock() {
        if let Some(a) = map.get(&timeout) {
            return a.clone();
        }
        let a: ureq::Agent = http().timeout_global(Some(timeout)).build().into();
        if map.len() < 16 {
            map.insert(timeout, a.clone());
        }
        return a;
    }
    http().timeout_global(Some(timeout)).build().into()
}

/// 背景執行主控台程式時不跳出視窗
pub fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = cmd;
}

/// 同上,而且低於一般優先順序:播放器(解碼、畫面)優先
pub fn no_window_low(cmd: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    #[cfg(not(windows))]
    let _ = cmd;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding() {
        assert_eq!(url_encode("a b&c/中"), "a%20b%26c%2F%E4%B8%AD");
        assert_eq!(hex(&[0, 1, 254, 255]), "0001feff");
        #[cfg(windows)]
        assert_eq!(wide("a中"), [0x61, 0x4e2d, 0]);
    }

    /// 金鑰、下載都靠這個設定:不加密的網址要在連線之前就被拒絕
    #[test]
    fn plain_http_is_refused() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        assert!(agent(Duration::from_secs(2)).get(&format!("http://{}/", l.local_addr().unwrap())).call().is_err());
        assert!(l.accept().is_err(), "no connection was made");
    }
}
