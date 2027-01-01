//! 設為預設播放器(Windows)。
//!
//! Windows 10/11 不允許程式自行把自己設成預設值(UserChoice 有雜湊保護),
//! 正確做法是:把程式登錄為可處理影片的應用程式(寫在 HKCU,不需系統管理員),
//! 再開啟系統的「預設應用程式」頁面讓使用者選擇。

pub const PROGID: &str = "SimplePlayer.Video";

/// 從登錄的開啟命令(`"C:\path\SimplePlayer.exe" "%1"`)取出執行檔路徑。
pub fn exe_from_command(cmd: &str) -> Option<&str> {
    let cmd = cmd.trim();
    let exe = match cmd.strip_prefix('"') {
        Some(rest) => &rest[..rest.find('"')?],
        None => cmd.split_whitespace().next()?,
    };
    (!exe.is_empty()).then_some(exe)
}

/// 已登錄的執行檔是否已經不在了(被搬走或刪除),這時才由目前這份程式接手登錄。
/// 只要原本登錄的那份還在,就不要因為另一份(例如開發版、可攜版)啟動而把登錄搶走。
pub fn registered_exe_gone(registered: Option<&str>) -> bool {
    registered.is_none_or(|p| !std::path::Path::new(p).is_file())
}

#[cfg(windows)]
mod imp {
    use super::PROGID;
    use crate::VIDEO_EXTS;
    use crate::util::wide as w;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    /// HKCU 底下開啟的機碼;離開作用域時關閉
    pub(crate) struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    pub(crate) fn create(path: &str) -> Result<Key, String> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = w(path);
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
            return Err(tf!("無法建立登錄機碼 {path} (錯誤 {r})", "Can't create registry key {path} (error {r})"));
        }
        Ok(Key(h))
    }

    pub(crate) fn open_read(path: &str) -> Option<Key> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = w(path);
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, p.as_ptr(), 0, KEY_READ, &mut h) };
        (r == 0).then_some(Key(h))
    }

    pub(crate) fn set_str(k: &Key, name: Option<&str>, value: &str) -> Result<(), String> {
        let v = w(value);
        let n = name.map(w);
        let r = unsafe {
            RegSetValueExW(
                k.0,
                n.as_ref().map(|n| n.as_ptr()).unwrap_or(std::ptr::null()),
                0,
                REG_SZ,
                v.as_ptr() as *const u8,
                (v.len() * 2) as u32,
            )
        };
        if r != 0 {
            return Err(tf!("無法寫入登錄值 (錯誤 {r})", "Can't write registry value (error {r})"));
        }
        Ok(())
    }

    pub(crate) fn get_str(k: &Key, name: Option<&str>) -> Option<String> {
        let n = name.map(w);
        let np = n.as_ref().map(|n| n.as_ptr()).unwrap_or(std::ptr::null());
        let mut ty: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        unsafe {
            if RegQueryValueExW(k.0, np, std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size) != 0
                || ty != REG_SZ
                || size == 0
                || size > 65536
            {
                return None;
            }
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            if RegQueryValueExW(k.0, np, std::ptr::null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut size) != 0 {
                return None;
            }
            while buf.last() == Some(&0) {
                buf.pop();
            }
            Some(String::from_utf16_lossy(&buf))
        }
    }

    fn exe() -> Result<String, String> {
        std::env::current_exe().map(|p| p.display().to_string()).map_err(|e| e.to_string())
    }

    /// 目前 .mp4 的預設程式是否為本程式。
    pub fn is_default() -> bool {
        for key in ["UserChoiceLatest", "UserChoice"] {
            let path = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.mp4\{key}");
            if let Some(k) = open_read(&path) {
                if let Some(id) = get_str(&k, Some("ProgId")) {
                    return id == PROGID || id.eq_ignore_ascii_case(r"Applications\SimplePlayer.exe");
                }
            }
        }
        false
    }

    pub fn is_registered() -> bool {
        open_read(r"Software\SimplePlayer\Capabilities").is_some()
    }

    /// 把程式登錄為影片播放器(只寫目前使用者的 HKCU)。
    pub fn register() -> Result<(), String> {
        let exe = exe()?;
        let open_cmd = format!("\"{exe}\" \"%1\"");
        let icon = format!("\"{exe}\",0");

        let k = create(&format!(r"Software\Classes\{PROGID}"))?;
        set_str(&k, None, "影片檔 (簡易播放器)")?;
        set_str(&create(&format!(r"Software\Classes\{PROGID}\DefaultIcon"))?, None, &icon)?;
        set_str(&create(&format!(r"Software\Classes\{PROGID}\shell\open\command"))?, None, &open_cmd)?;
        // 檔案總管選取超過 15 個檔案時仍顯示「開啟」,並交給同一個播放器(搭配單一視窗)
        set_str(&create(&format!(r"Software\Classes\{PROGID}\shell\open"))?, Some("MultiSelectModel"), "Player")?;

        let app = create(r"Software\Classes\Applications\SimplePlayer.exe")?;
        set_str(&app, Some("FriendlyAppName"), "簡易播放器")?;
        set_str(&create(r"Software\Classes\Applications\SimplePlayer.exe\shell\open\command")?, None, &open_cmd)?;
        set_str(&create(r"Software\Classes\Applications\SimplePlayer.exe\shell\open")?, Some("MultiSelectModel"), "Player")?;
        let types = create(r"Software\Classes\Applications\SimplePlayer.exe\SupportedTypes")?;

        let caps = create(r"Software\SimplePlayer\Capabilities")?;
        set_str(&caps, Some("ApplicationName"), "簡易播放器")?;
        set_str(&caps, Some("ApplicationDescription"), "以 libmpv 為核心的影片播放器")?;
        set_str(&caps, Some("ApplicationIcon"), &icon)?;
        let fa = create(r"Software\SimplePlayer\Capabilities\FileAssociations")?;

        for ext in VIDEO_EXTS {
            let e = format!(".{ext}");
            set_str(&fa, Some(&e), PROGID)?;
            set_str(&types, Some(&e), "")?;
            set_str(&create(&format!(r"Software\Classes\{e}\OpenWithProgids"))?, Some(PROGID), "")?;
        }
        set_str(&create(r"Software\RegisteredApplications")?, Some("SimplePlayer"), r"Software\SimplePlayer\Capabilities")?;

        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as _, SHCNF_IDLIST as _, std::ptr::null(), std::ptr::null());
        }
        Ok(())
    }

    /// 程式被搬到別的資料夾時,更新已登錄的路徑。
    pub fn refresh_if_registered() {
        if !is_registered() {
            return;
        }
        let Ok(exe) = exe() else { return };
        let path = format!(r"Software\Classes\{PROGID}\shell\open\command");
        let cur = open_read(&path).and_then(|k| get_str(&k, None)).unwrap_or_default();
        let multi = open_read(&format!(r"Software\Classes\{PROGID}\shell\open"))
            .and_then(|k| get_str(&k, Some("MultiSelectModel")))
            .unwrap_or_default();
        // 只有原本登錄的執行檔不見了才改登錄為目前這份;舊版登錄缺少 MultiSelectModel 時,
        // 由登錄的那份程式自己補上
        let reg_exe = super::exe_from_command(&cur);
        let gone = super::registered_exe_gone(reg_exe);
        if gone || (reg_exe.is_some_and(|p| p.eq_ignore_ascii_case(&exe)) && multi != "Player") {
            let _ = register();
        }
    }

    /// 開啟 Windows 的「預設應用程式」設定頁(Windows 11 會直接跳到本程式的頁面)。
    pub fn open_settings() {
        let uri = w("ms-settings:defaultapps?registeredAppUser=SimplePlayer");
        let op = w("open");
        unsafe {
            ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), uri.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL as _);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn is_default() -> bool {
        true // 非 Windows:不詢問
    }
    pub fn register() -> Result<(), String> {
        Err(t!("只支援 Windows", "Windows only").into())
    }
    pub fn refresh_if_registered() {}
    pub fn open_settings() {}
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exe_from_open_command() {
        assert_eq!(exe_from_command(r#""D:\Tools\SimplePlayer 簡易播放器\SimplePlayer.exe" "%1""#), Some(r"D:\Tools\SimplePlayer 簡易播放器\SimplePlayer.exe"));
        assert_eq!(exe_from_command(r"C:\sp\SimplePlayer.exe %1"), Some(r"C:\sp\SimplePlayer.exe"));
        assert_eq!(exe_from_command(""), None);
        assert_eq!(exe_from_command(r#""unterminated"#), None);
    }

    #[test]
    fn only_takes_over_when_registered_exe_is_gone() {
        let me = std::env::current_exe().unwrap();
        assert!(!registered_exe_gone(Some(&me.to_string_lossy())));
        assert!(registered_exe_gone(Some(r"Z:\no\such\SimplePlayer.exe")));
        assert!(registered_exe_gone(None));
    }
}
