//! 全螢幕切換時的遮罩視窗。
//!
//! Windows 改變視窗大小(進入 / 離開全螢幕)後,要等程式以新尺寸畫好下一張畫面才會更新;
//! 中間 1~2 格,系統顯示的是舊尺寸的畫面(貼在左上角、其餘露出桌面或一片黑),看起來就是閃一下。
//! eframe 已經在收到大小改變時立刻重畫,延遲來自畫面合成本身,程式這邊縮短不了。
//!
//! 做法:切換前,在螢幕最上層蓋一個和螢幕一樣大的視窗,內容是「黑底 + 目前影片區域的畫面」
//! (正好就是轉場動畫的起點 / 終點),主視窗在它底下改大小;改好、畫好之後再拿掉。
//! 遮罩是靜止的畫面,只顯示約 0.1 秒,看不出影片停住。

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub struct Overlay {
        hwnd: HWND,
    }

    impl Drop for Overlay {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }

    fn class_name() -> Vec<u16> {
        "SimplePlayerFsOverlay\0".encode_utf16().collect()
    }

    fn register_class() -> bool {
        static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *OK.get_or_init(|| unsafe {
            let name = class_name();
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: GetModuleHandleW(std::ptr::null()),
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
                lpszMenuName: std::ptr::null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&wc) != 0
        })
    }

    /// 蓋住 `main` 所在的整個螢幕:黑底,`video`(螢幕的實體像素座標 x, y, w, h)這一塊複製目前螢幕上的畫面。
    /// 回傳時遮罩已經合成到螢幕上了。
    pub fn show(main: isize, video: (i32, i32, i32, i32)) -> Option<Overlay> {
        if main == 0 || !register_class() {
            return None;
        }
        unsafe {
            let mon = MonitorFromWindow(main as HWND, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) == 0 {
                return None;
            }
            let m: RECT = mi.rcMonitor;
            let (mw, mh) = (m.right - m.left, m.bottom - m.top);
            if mw <= 0 || mh <= 0 {
                return None;
            }
            let screen = GetDC(std::ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, mw, mh);
            let old = SelectObject(mem, bmp as HGDIOBJ);
            PatBlt(mem, 0, 0, mw, mh, BLACKNESS);
            // 影片區域:只取落在這個螢幕內的部分
            let (vx, vy, vw, vh) = video;
            let x0 = vx.max(m.left);
            let y0 = vy.max(m.top);
            let x1 = (vx + vw).min(m.right);
            let y1 = (vy + vh).min(m.bottom);
            if x1 > x0 && y1 > y0 {
                BitBlt(mem, x0 - m.left, y0 - m.top, x1 - x0, y1 - y0, screen, x0, y0, SRCCOPY);
            }
            let name = class_name();
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                name.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                m.left,
                m.top,
                mw,
                mh,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            let ok = !hwnd.is_null() && {
                let dst = POINT { x: m.left, y: m.top };
                let size = SIZE { cx: mw, cy: mh };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 0 };
                UpdateLayeredWindow(hwnd, screen, &dst, &size, mem, &src, 0, &blend, ULW_OPAQUE) != 0
            };
            SelectObject(mem, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            if !ok {
                if !hwnd.is_null() {
                    DestroyWindow(hwnd);
                }
                return None;
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            // 等遮罩真的出現在螢幕上,再讓主視窗改大小
            DwmFlush();
            Some(Overlay { hwnd })
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Overlay;
    pub fn show(_main: isize, _video: (i32, i32, i32, i32)) -> Option<Overlay> {
        None
    }
}

pub use imp::*;
