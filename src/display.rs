//! 偵測視窗所在螢幕的更新率(插幀需要知道螢幕的 Hz)。

/// 常見的 NTSC 系列更新率(Windows 回報整數,例如 59 其實是 59.94)
fn ntsc_fix(hz: u32) -> f64 {
    match hz {
        23 | 29 | 47 | 59 | 71 | 119 | 143 | 239 => (hz + 1) as f64 * 1000.0 / 1001.0,
        _ => hz as f64,
    }
}

#[cfg(any(windows, test))]
fn parse_refresh_hz(hz: u32) -> Option<f64> {
    (23..=1000).contains(&hz).then(|| ntsc_fix(hz))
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
        parse_refresh_hz(dm.dmDisplayFrequency)
    }
}

#[cfg(not(windows))]
pub fn refresh_rate(_hwnd: isize) -> Option<f64> {
    // 非 Windows:可用環境變數模擬(測試用)
    std::env::var("SP_DEBUG_HZ").ok().and_then(|s| s.parse::<u32>().ok()).map(ntsc_fix)
}

/// 視為「高更新率」螢幕的門檻(Hz)。
pub const HIGH_REFRESH_HZ: f64 = 100.0;

/// 同步 / 插幀的決策結果(純資料,方便測試)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncPlan {
    pub video_sync: &'static str,
    pub interpolation: bool,
    pub tscale: &'static str,
    /// 插幀目前關閉,但這個螢幕 / 影片組合建議開啟(OSD 提示用)
    pub recommend_interpolation: bool,
}

/// 螢幕更新率 `hz` 除以影片幀率後不是整數(例如 144Hz / 24fps = 6 剛好整除,60Hz / 24fps 不行)
/// 就會有抖動。`fps` 未知時保守地視為會抖動。
pub fn judders(hz: f64, fps: Option<f64>) -> bool {
    match fps {
        Some(f) if f > 1.0 && hz > 1.0 => {
            let r = hz / f;
            (r - r.round()).abs() > 0.02
        }
        _ => true,
    }
}

/// 依更新率決定 video-sync / interpolation:
/// - 使用者開了插幀:display-resample + interpolation(既有行為)
/// - 沒開:維持 audio 同步;但螢幕 >= 100Hz 且影片幀率會抖動時建議開啟插幀
///   (高更新率下插幀的瑕疵最不明顯、效果最好,不過會多用 GPU,所以只建議不強制)
pub fn sync_plan(hz: f64, fps: Option<f64>, interpolation_on: bool) -> SyncPlan {
    if interpolation_on {
        SyncPlan { video_sync: "display-resample", interpolation: true, tscale: "oversample", recommend_interpolation: false }
    } else {
        SyncPlan {
            video_sync: "audio",
            interpolation: false,
            tscale: "oversample",
            recommend_interpolation: hz >= HIGH_REFRESH_HZ && judders(hz, fps),
        }
    }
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

/// 視窗所在螢幕的工作區(扣掉工作列),實體像素 (left, top, right, bottom)
#[cfg(windows)]
pub fn work_area(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let m = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if m.is_null() || GetMonitorInfoW(m, &mut mi) == 0 {
            return None;
        }
        let r = mi.rcWork;
        Some((r.left, r.top, r.right, r.bottom))
    }
}

#[cfg(not(windows))]
pub fn work_area(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

/// 實體像素座標的這一點是否在某個螢幕上
#[cfg(windows)]
pub fn point_on_screen(x: i32, y: i32) -> bool {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    unsafe { !MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL).is_null() }
}

#[cfg(not(windows))]
pub fn point_on_screen(_x: i32, _y: i32) -> bool {
    true
}

/// 從 eframe 的視窗取得 HWND(其他平台回傳 0)。
pub fn hwnd_of(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsc() {
        assert!((ntsc_fix(59) - 59.94).abs() < 0.01);
        assert_eq!(ntsc_fix(144), 144.0);
    }

    #[test]
    fn refresh_hz_23() {
        let hz = parse_refresh_hz(23).expect("23 Hz should be accepted");
        assert!((hz - 23.976).abs() < 0.001);
        assert!(parse_refresh_hz(22).is_none());
        assert!(parse_refresh_hz(1001).is_none());
    }

    #[test]
    fn judder_detection() {
        assert!(!judders(120.0, Some(24.0)));
        assert!(!judders(143.856, Some(23.976)));
        assert!(!judders(144.0, Some(24.0)));
        assert!(judders(144.0, Some(25.0)));
        assert!(judders(120.0, None));
    }

    #[test]
    fn plan_high_refresh() {
        let p = sync_plan(144.0, Some(25.0), false);
        assert!(p.recommend_interpolation && !p.interpolation && p.video_sync == "audio");
        assert!(!sync_plan(144.0, Some(24.0), false).recommend_interpolation);
        assert!(!sync_plan(60.0, Some(25.0), false).recommend_interpolation);
        assert!(sync_plan(165.0, None, false).recommend_interpolation);
        let on = sync_plan(60.0, Some(24.0), true);
        assert!(on.interpolation && on.video_sync == "display-resample" && !on.recommend_interpolation);
    }
}
