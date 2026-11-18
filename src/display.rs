//! 偵測視窗所在螢幕的更新率(插幀需要知道螢幕的 Hz)。

/// 常見的 NTSC 系列更新率(Windows 回報整數,例如 59 其實是 59.94)
fn ntsc_fix(hz: u32) -> f64 {
    match hz {
        23 | 29 | 47 | 59 | 71 | 119 | 143 | 239 => (hz + 1) as f64 * 1000.0 / 1001.0,
        _ => hz as f64,
    }
}

#[cfg(windows)]
pub fn refresh_rate(hwnd: isize) -> Option<f64> {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let mon = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST);
        if mon.is_null() {
            return None;
        }
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) == 0 {
            return None;
        }
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) == 0 {
            return None;
        }
        let hz = dm.dmDisplayFrequency;
        (24..=1000).contains(&hz).then(|| ntsc_fix(hz))
    }
}

#[cfg(not(windows))]
pub fn refresh_rate(_hwnd: isize) -> Option<f64> {
    // 非 Windows:可用環境變數模擬(測試用)
    std::env::var("SP_DEBUG_HZ").ok().and_then(|s| s.parse::<u32>().ok()).map(ntsc_fix)
}

/// 視窗的標題列是否完全不在任何螢幕上(例如上次所在的外接螢幕已拔除)。
#[cfg(windows)]
pub fn titlebar_offscreen(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut r) == 0 {
            return false;
        }
        let pts = [
            POINT { x: (r.left + r.right) / 2, y: r.top + 10 },
            POINT { x: r.left + 60, y: r.top + 10 },
            POINT { x: r.right - 60, y: r.top + 10 },
        ];
        !pts.iter().any(|p| !MonitorFromPoint(*p, MONITOR_DEFAULTTONULL).is_null())
    }
}

#[cfg(not(windows))]
pub fn titlebar_offscreen(_hwnd: isize) -> bool {
    false
}

/// 從 eframe 的視窗取得 HWND(其他平台回傳 0)。
pub fn hwnd_of(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
        _ => 0,
    }
}
