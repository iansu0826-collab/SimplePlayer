//! 工作列:縮圖預覽下方的 ⏮ ⏯ ⏭ 按鈕,以及工作列圖示上的播放進度(ITaskbarList3)。
//! 按鈕圖示在程式裡畫(白色向量形狀,依視窗 DPI 決定大小),不需要圖檔。

/// 縮圖按鈕 ID
pub const BTN_PREV: u16 = 1;
pub const BTN_PLAY: u16 = 2;
pub const BTN_NEXT: u16 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Prev,
    Play,
    Pause,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    None,
    Indeterminate,
    Normal,
    Paused,
    Error,
}

type Poly = &'static [(f32, f32)];

/// 圖示的凸多邊形(座標以 0~1 的正方形為準,順時針)
fn shapes(g: Glyph) -> &'static [Poly] {
    const PLAY: &[Poly] = &[&[(0.30, 0.18), (0.82, 0.50), (0.30, 0.82)]];
    const PAUSE: &[Poly] = &[
        &[(0.26, 0.20), (0.43, 0.20), (0.43, 0.80), (0.26, 0.80)],
        &[(0.57, 0.20), (0.74, 0.20), (0.74, 0.80), (0.57, 0.80)],
    ];
    const PREV: &[Poly] = &[
        &[(0.20, 0.22), (0.31, 0.22), (0.31, 0.78), (0.20, 0.78)],
        &[(0.80, 0.22), (0.80, 0.78), (0.33, 0.50)],
    ];
    const NEXT: &[Poly] = &[
        &[(0.20, 0.22), (0.67, 0.50), (0.20, 0.78)],
        &[(0.69, 0.22), (0.80, 0.22), (0.80, 0.78), (0.69, 0.78)],
    ];
    match g {
        Glyph::Play => PLAY,
        Glyph::Pause => PAUSE,
        Glyph::Prev => PREV,
        Glyph::Next => NEXT,
    }
}

fn inside(poly: Poly, x: f32, y: f32) -> bool {
    let n = poly.len();
    let mut sign = 0i8;
    for i in 0..n {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % n];
        let c = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        let s = if c > 0.0 { 1 } else if c < 0.0 { -1 } else { 0 };
        if s != 0 {
            if sign != 0 && s != sign {
                return false;
            }
            sign = s;
        }
    }
    true
}

/// 畫出 size×size 的圖示:BGRA(由上而下),白色、以覆蓋率為 alpha(4×4 超取樣抗鋸齒)
pub fn raster(g: Glyph, size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size * size * 4];
    let polys = shapes(g);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (px as f32 + (sx as f32 + 0.5) / 4.0) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / 4.0) / size as f32;
                    if polys.iter().any(|p| inside(p, x, y)) {
                        hits += 1;
                    }
                }
            }
            let a = (hits * 255 / 16) as u8;
            let i = (py * size + px) * 4;
            out[i..i + 4].copy_from_slice(&[255, 255, 255, a]);
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::core::Result;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

    fn make_icon(g: Glyph, size: usize) -> Option<HICON> {
        let px = raster(g, size);
        unsafe {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32), // 由上而下
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let color = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(color.0));
                return None;
            }
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
            let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            icon
        }
    }

    fn tip(s: &str) -> [u16; 260] {
        let mut t = [0u16; 260];
        for (i, c) in s.encode_utf16().take(259).enumerate() {
            t[i] = c;
        }
        t
    }

    pub struct Taskbar {
        list: ITaskbarList3,
        hwnd: HWND,
        /// prev, play, pause, next
        icons: [HICON; 4],
        added: bool,
        buttons: Option<(bool, bool, bool)>,
        progress: Option<(Progress, u64)>,
    }

    impl Taskbar {
        pub fn new(hwnd: isize) -> std::result::Result<Self, String> {
            let hwnd = HWND(hwnd as *mut _);
            let list: ITaskbarList3 = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }.map_err(|e| e.message())?;
            unsafe { list.HrInit() }.map_err(|e| e.message())?;
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as usize;
            let size = (16 * dpi / 96).clamp(16, 64);
            let mut icons = [HICON::default(); 4];
            for (i, g) in [Glyph::Prev, Glyph::Play, Glyph::Pause, Glyph::Next].into_iter().enumerate() {
                let Some(icon) = make_icon(g, size) else {
                    for prev in &icons[..i] {
                        if !prev.is_invalid() {
                            let _ = unsafe { DestroyIcon(*prev) };
                        }
                    }
                    return Err("CreateIconIndirect failed".into());
                };
                icons[i] = icon;
            }
            Ok(Self { list, hwnd, icons, added: false, buttons: None, progress: None })
        }

        fn button_defs(&self, playing: bool, prev: bool, next: bool) -> [THUMBBUTTON; 3] {
            let flags = |on: bool| if on { THBF_ENABLED } else { THBF_DISABLED };
            let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
            [
                THUMBBUTTON { dwMask: mask, iId: BTN_PREV as u32, hIcon: self.icons[0], szTip: tip(t!("上一個", "Previous")), dwFlags: flags(prev), ..Default::default() },
                THUMBBUTTON {
                    dwMask: mask,
                    iId: BTN_PLAY as u32,
                    hIcon: if playing { self.icons[2] } else { self.icons[1] },
                    szTip: tip(if playing { t!("暫停", "Pause") } else { t!("播放", "Play") }),
                    dwFlags: THBF_ENABLED,
                    ..Default::default()
                },
                THUMBBUTTON { dwMask: mask, iId: BTN_NEXT as u32, hIcon: self.icons[3], szTip: tip(t!("下一個", "Next")), dwFlags: flags(next), ..Default::default() },
            ]
        }

        /// 工作列按鈕(重新)建立了:之後要重新加入縮圖按鈕
        pub fn recreated(&mut self) {
            self.added = false;
            self.buttons = None;
            self.progress = None;
            let _ = unsafe { self.list.HrInit() };
        }

        pub fn update_buttons(&mut self, playing: bool, prev: bool, next: bool) {
            if self.buttons == Some((playing, prev, next)) {
                return;
            }
            let defs = self.button_defs(playing, prev, next);
            // 每個工作列按鈕只能 Add 一次:TaskbarButtonCreated 可能在已經加入之後才收到
            // (掛鉤比視窗晚建立),這時 Add 會失敗,改用 Update
            let r: Result<()> = unsafe {
                if self.added {
                    self.list.ThumbBarUpdateButtons(self.hwnd, &defs)
                } else {
                    self.list.ThumbBarAddButtons(self.hwnd, &defs).or_else(|_| self.list.ThumbBarUpdateButtons(self.hwnd, &defs))
                }
            };
            match r {
                Ok(()) => {
                    self.added = true;
                    self.buttons = Some((playing, prev, next));
                }
                // 工作列按鈕還沒建立:等 TaskbarButtonCreated 再試(避免每幀重試)
                Err(e) => {
                    crate::dbg_t(&format!("taskbar: thumb buttons failed: {}", e.message()));
                    self.buttons = Some((playing, prev, next));
                }
            }
        }

        /// 進度:frac 是 0~1
        pub fn set_progress(&mut self, p: Progress, frac: f64) {
            let v = (frac.clamp(0.0, 1.0) * 1000.0).round() as u64;
            let v = if matches!(p, Progress::None | Progress::Indeterminate) { 0 } else { v };
            if self.progress == Some((p, v)) {
                return;
            }
            let flag = match p {
                Progress::None => TBPF_NOPROGRESS,
                Progress::Indeterminate => TBPF_INDETERMINATE,
                Progress::Normal => TBPF_NORMAL,
                Progress::Paused => TBPF_PAUSED,
                Progress::Error => TBPF_ERROR,
            };
            unsafe {
                let prev_state = self.progress.map(|(s, _)| s);
                if prev_state != Some(p) {
                    let _ = self.list.SetProgressState(self.hwnd, flag);
                }
                if !matches!(p, Progress::None | Progress::Indeterminate) {
                    let _ = self.list.SetProgressValue(self.hwnd, v, 1000);
                }
            }
            self.progress = Some((p, v));
        }
    }

    impl Drop for Taskbar {
        fn drop(&mut self) {
            unsafe {
                let _ = self.list.SetProgressState(self.hwnd, TBPF_NOPROGRESS);
                for i in self.icons {
                    if !i.is_invalid() {
                        let _ = DestroyIcon(i);
                    }
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub struct Taskbar;
    impl Taskbar {
        pub fn new(_hwnd: isize) -> Result<Self, String> {
            Err("not supported".into())
        }
        pub fn recreated(&mut self) {}
        pub fn update_buttons(&mut self, _playing: bool, _prev: bool, _next: bool) {}
        pub fn set_progress(&mut self, _p: Progress, _frac: f64) {}
    }
}

pub use imp::Taskbar;

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(px: &[u8], size: usize, x: usize, y: usize) -> u8 {
        px[(y * size + x) * 4 + 3]
    }

    #[test]
    fn glyphs_have_expected_coverage() {
        let s = 32;
        let play = raster(Glyph::Play, s);
        assert_eq!(play.len(), s * s * 4);
        assert_eq!(alpha(&play, s, 15, 16), 255); // 三角形中央
        assert_eq!(alpha(&play, s, 2, 2), 0); // 角落
        assert_eq!(alpha(&play, s, 28, 4), 0); // 三角形右上方
        let pause = raster(Glyph::Pause, s);
        assert_eq!(alpha(&pause, s, 16, 16), 0); // 兩條之間的空隙
        assert_eq!(alpha(&pause, s, 11, 16), 255);
        // 上一個 / 下一個左右對稱
        let (p, n) = (raster(Glyph::Prev, s), raster(Glyph::Next, s));
        let sum = |v: &[u8]| v.chunks(4).map(|c| c[3] as u32).sum::<u32>();
        assert!((sum(&p) as i64 - sum(&n) as i64).abs() < 16 * 255);
        // 邊緣有半透明(抗鋸齒)
        assert!(play.chunks(4).any(|c| c[3] > 0 && c[3] < 255));
    }

    #[test]
    fn point_in_polygon() {
        let sq: Poly = &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        assert!(inside(sq, 0.5, 0.5));
        assert!(!inside(sq, 1.5, 0.5));
    }
}
