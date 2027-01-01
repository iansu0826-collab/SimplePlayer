//! 主視窗的訊息掛鉤(Windows subclass):攔下 egui / winit 不處理的系統訊息,
//! 放進佇列後喚醒畫面,由主迴圈取出處理。
//! - `WM_APPCOMMAND`:鍵盤 / 耳機的媒體鍵(視窗在前景時)
//! - `WM_COMMAND` + `THBN_CLICKED`:工作列縮圖上的按鈕
//! - `TaskbarButtonCreated`:工作列按鈕建立(或 Explorer 重新啟動)後才能設定縮圖按鈕與進度

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCmd {
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HookMsg {
    Media(MediaCmd),
    /// 工作列縮圖按鈕被按下(按鈕 ID)
    ThumbButton(u16),
    TaskbarCreated,
}

/// WM_APPCOMMAND 的指令代碼 → 媒體操作
pub fn media_from_appcommand(cmd: u16) -> Option<MediaCmd> {
    Some(match cmd {
        14 => MediaCmd::PlayPause, // APPCOMMAND_MEDIA_PLAY_PAUSE
        46 => MediaCmd::Play,      // APPCOMMAND_MEDIA_PLAY
        47 => MediaCmd::Pause,     // APPCOMMAND_MEDIA_PAUSE
        13 => MediaCmd::Stop,      // APPCOMMAND_MEDIA_STOP
        11 => MediaCmd::Next,      // APPCOMMAND_MEDIA_NEXTTRACK
        12 => MediaCmd::Prev,      // APPCOMMAND_MEDIA_PREVIOUSTRACK
        _ => return None,
    })
}

#[cfg(windows)]
mod imp {
    use super::*;
    use eframe::egui;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_APPCOMMAND, WM_COMMAND, WM_NCDESTROY};

    const SUBCLASS_ID: usize = 0x5350_484b; // "SPHK"
    const THBN_CLICKED: u32 = 0x1800;

    static QUEUE: Mutex<Vec<HookMsg>> = Mutex::new(Vec::new());
    static CTX: OnceLock<egui::Context> = OnceLock::new();
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    fn push(m: HookMsg) {
        if let Ok(mut q) = QUEUE.lock() {
            if q.len() < 256 {
                q.push(m);
            }
        }
        if let Some(c) = CTX.get() {
            c.request_repaint();
        }
    }

    unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == WM_NCDESTROY {
            unsafe { RemoveWindowSubclass(hwnd, Some(proc_), SUBCLASS_ID) };
        } else if msg == WM_APPCOMMAND {
            // GET_APPCOMMAND_LPARAM:高位字去掉裝置旗標(FAPPCOMMAND_MASK = 0xF000)
            let cmd = ((lp as usize >> 16) & 0x0fff) as u16;
            if let Some(m) = media_from_appcommand(cmd) {
                push(HookMsg::Media(m));
                return 1;
            }
        } else if msg == WM_COMMAND && (wp >> 16) as u32 & 0xffff == THBN_CLICKED {
            push(HookMsg::ThumbButton((wp & 0xffff) as u16));
            return 0;
        } else if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) {
            push(HookMsg::TaskbarCreated);
        }
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }

    /// 掛上主視窗(每個視窗只需一次)。成功時回傳 true。
    pub fn install(hwnd: isize, ctx: &egui::Context) -> bool {
        if hwnd == 0 {
            return false;
        }
        let _ = CTX.set(ctx.clone());
        let name = crate::util::wide("TaskbarButtonCreated");
        TASKBAR_CREATED.store(unsafe { RegisterWindowMessageW(name.as_ptr()) }, Ordering::Relaxed);
        unsafe { SetWindowSubclass(hwnd as HWND, Some(proc_), SUBCLASS_ID, 0) != 0 }
    }

    pub fn drain() -> Vec<HookMsg> {
        QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn install(_hwnd: isize, _ctx: &eframe::egui::Context) -> bool {
        false
    }
    pub fn drain() -> Vec<HookMsg> {
        Vec::new()
    }
}

pub use imp::{drain, install};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appcommand_mapping() {
        assert_eq!(media_from_appcommand(14), Some(MediaCmd::PlayPause));
        assert_eq!(media_from_appcommand(11), Some(MediaCmd::Next));
        assert_eq!(media_from_appcommand(12), Some(MediaCmd::Prev));
        assert_eq!(media_from_appcommand(8), None); // APPCOMMAND_VOLUME_MUTE 交給系統
    }
}
