//! 畫面幾何:旋轉(video-rotate)、畫面比例(video-aspect-override)、裁切黑邊(video-crop)。
//! - 旋轉與裁切每個檔案重置;比例可以選「固定套用到之後的影片」
//! - 裁黑邊:在背景取目前畫面(原始解析度、不含字幕),從四邊往內找出整列 / 整欄幾乎全黑的範圍
//! - mpv 的 dwidth / dheight 已經包含旋轉、比例與裁切,縮放平移不用另外處理

use super::*;

/// (顯示名稱, mpv 的 video-aspect-override 值);"-1" = 影片原本的比例
pub const ASPECTS: &[(&str, &str)] = &[
    ("原始比例", "-1"),
    ("16:9", "16:9"),
    ("4:3", "4:3"),
    ("21:9 (2.33:1)", "2.333333"),
    ("2.35:1", "2.35:1"),
    ("1.85:1", "1.85:1"),
    ("1:1", "1:1"),
    ("9:16(直式)", "9:16"),
];

pub fn valid_aspect(v: &str) -> bool {
    ASPECTS.iter().any(|(_, a)| *a == v)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Crop {
    pub fn mpv_value(&self) -> String {
        format!("{}x{}+{}+{}", self.w, self.h, self.x, self.y)
    }
}

/// 一列 / 一欄是否「黑」:亮度超過門檻的像素不到 1.5%(容許壓縮雜訊、浮水印的零星亮點)
fn line_black(px: impl Iterator<Item = [u8; 3]>, n: usize) -> bool {
    const LUMA: u32 = 40;
    let bright = px.filter(|p| (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) / 8 > LUMA).count();
    bright * 1000 <= n * 15
}

/// 偵測黑邊。回傳要保留的範圍(座標為偶數);沒有黑邊、或畫面太暗無法判斷時回傳 Err(原因)。
pub fn detect_bars(w: usize, h: usize, rgba: &[u8]) -> Result<Crop, &'static str> {
    let need = w.checked_mul(h).and_then(|n| n.checked_mul(4));
    if w < 16 || h < 16 || need.is_none_or(|n| rgba.len() < n) {
        return Err(t!("畫面尺寸異常", "Unexpected frame size"));
    }
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    };
    let row_black = |y: usize| line_black((0..w).map(|x| px(x, y)), w);
    let col_black = |x: usize, y0: usize, y1: usize| line_black((y0..y1).map(|y| px(x, y)), y1 - y0);
    let mut top = 0;
    while top < h && row_black(top) {
        top += 1;
    }
    if top == h {
        return Err(t!("畫面太暗,請在較亮的畫面再試一次", "The picture is too dark; try again on a brighter frame"));
    }
    let mut bottom = h;
    while bottom > top && row_black(bottom - 1) {
        bottom -= 1;
    }
    let mut left = 0;
    while left < w && col_black(left, top, bottom) {
        left += 1;
    }
    let mut right = w;
    while right > left && col_black(right - 1, top, bottom) {
        right -= 1;
    }
    // 只剩很小一塊:多半是暗場景,不是黑邊
    if (bottom - top) * 10 < h * 3 || (right - left) * 10 < w * 3 {
        return Err(t!("畫面太暗,請在較亮的畫面再試一次", "The picture is too dark; try again on a brighter frame"));
    }
    // 黑邊不到 1% 不必裁
    let (bh, bw) = (h - (bottom - top), w - (right - left));
    if bh * 100 < h && bw * 100 < w {
        return Err(t!("沒有偵測到黑邊", "No black bars detected"));
    }
    // 對齊到偶數(色度取樣),往內縮,寧可多裁一點點也不留黑線
    let x = (left + 1) & !1;
    let y = (top + 1) & !1;
    let cw = (right.saturating_sub(x)) & !1;
    let ch = (bottom.saturating_sub(y)) & !1;
    Ok(Crop { x, y, w: cw, h: ch })
}

/// 截圖是旋轉後的畫面時,把裁切範圍換算回原始影像座標(video-crop 套用在旋轉之前)。
/// `rot` 是順時針角度;`sw`/`sh` 是原始影像大小。
pub fn unrotate(c: Crop, rot: i64, sw: usize, sh: usize) -> Crop {
    match rot.rem_euclid(360) {
        90 => Crop { x: c.y, y: sh.saturating_sub(c.x + c.w), w: c.h, h: c.w },
        180 => Crop { x: sw.saturating_sub(c.x + c.w), y: sh.saturating_sub(c.y + c.h), w: c.w, h: c.h },
        270 => Crop { x: sw.saturating_sub(c.y + c.h), y: c.x, w: c.h, h: c.w },
        _ => c,
    }
}

/// 背景偵測的結果
pub type CropResult = Result<Crop, String>;

impl App {
    /// 換檔時:旋轉與裁切回到原狀;比例沒有固定時也回到原始比例
    pub(crate) fn reset_transform(&mut self) {
        self.rotate = 0;
        self.crop = None;
        self.crop_job = None;
        if !self.settings.aspect_lock {
            self.aspect = "-1".into();
        }
        self.apply_transform();
    }

    pub(crate) fn apply_transform(&mut self) {
        self.mpv.set_str("video-rotate", &self.rotate.to_string());
        self.mpv.set_str("video-aspect-override", &self.aspect);
        self.mpv.set_str("video-crop", &self.crop.map(|c| c.mpv_value()).unwrap_or_default());
        self.reset_zoom();
        self.redraw.store(true, Ordering::Release);
    }

    pub(crate) fn rotate_by(&mut self, deg: i64) {
        self.rotate = (self.rotate + deg).rem_euclid(360);
        self.apply_transform();
        self.osd(if self.rotate == 0 { t!("旋轉:原始方向", "Rotation: original").to_string() } else { tf!("旋轉:順時針 {}°", "Rotation: {}° clockwise", self.rotate) });
    }

    pub(crate) fn set_aspect(&mut self, v: &str) {
        if !valid_aspect(v) {
            return;
        }
        self.aspect = v.to_string();
        if self.settings.aspect_lock {
            self.settings.aspect = self.aspect.clone();
            self.settings.save();
        }
        self.apply_transform();
        let name = ASPECTS.iter().find(|(_, a)| *a == v).map(|(n, _)| crate::i18n::tr(n)).unwrap_or(v);
        self.osd(tf!("畫面比例:{name}", "Aspect ratio: {name}"));
    }

    /// X:裁切黑邊 開 / 關
    pub(crate) fn toggle_autocrop(&mut self) {
        if self.crop.is_some() {
            self.crop = None;
            self.apply_transform();
            self.osd(t!("裁切黑邊:關閉", "Crop black bars: off"));
            return;
        }
        if !self.st.loaded || self.st.dw <= 0 {
            return;
        }
        if self.crop_job.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let mpv = self.mpv.clone();
        let wake = self.wake.clone();
        let rot = self.mpv.get_i64("video-params/rotate").unwrap_or(0);
        let (sw, sh) = (
            self.mpv.get_i64("video-params/w").unwrap_or(0).max(0) as usize,
            self.mpv.get_i64("video-params/h").unwrap_or(0).max(0) as usize,
        );
        let spawned = std::thread::Builder::new().name("autocrop".into()).spawn(move || {
            let r = mpv.screenshot_raw().and_then(|(w, h, rgba)| {
                let c = detect_bars(w, h, &rgba).map_err(str::to_string)?;
                // 截圖和原始影像的寬高對調 = 截圖已經旋轉過
                let c = if (w, h) == (sh, sw) && w != h { unrotate(c, rot, sw, sh) } else { c };
                dbg_t(&format!("autocrop: frame {w}x{h} source {sw}x{sh} rot {rot} -> {c:?}"));
                Ok(c)
            });
            let _ = tx.send(r);
            wake();
        });
        if spawned.is_ok() {
            self.crop_job = Some(rx);
            self.osd(t!("正在偵測黑邊…", "Detecting black bars…"));
        }
    }

    pub(crate) fn poll_crop(&mut self) {
        let Some(rx) = self.crop_job.as_ref() else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.crop_job = None;
        match r {
            Ok(c) => {
                self.crop = Some(c);
                self.apply_transform();
                self.osd(tf!("裁切黑邊:{}×{}(X 取消)", "Crop black bars: {}×{} (X to cancel)", c.w, c.h));
            }
            Err(e) => self.osd(tf!("裁切黑邊:{e}", "Crop black bars: {e}")),
        }
    }

    /// 「畫面」選單裡的旋轉 / 比例 / 裁切
    pub(crate) fn transform_menu(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(t!("旋轉", "Rotate")).strong());
        ui.horizontal(|ui| {
            if ui.button("-90°").on_hover_text(t!("逆時針 (Shift+R)", "Counter-clockwise (Shift+R)")).clicked() {
                self.rotate_by(-90);
            }
            if ui.button("+90°").on_hover_text(t!("順時針 (R)", "Clockwise (R)")).clicked() {
                self.rotate_by(90);
            }
            if ui.add_enabled(self.rotate != 0, egui::Button::new(t!("重設", "Reset"))).clicked() {
                self.rotate = 0;
                self.apply_transform();
            }
            if self.rotate != 0 {
                ui.label(RichText::new(format!("{}°", self.rotate)).weak());
            }
        });
        ui.add_space(4.0);
        ui.label(RichText::new(t!("畫面比例", "Aspect ratio")).strong());
        let mut a = self.aspect.clone();
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(240.0);
            for (name, v) in ASPECTS {
                ui.selectable_value(&mut a, v.to_string(), crate::i18n::tr(name));
            }
        });
        if a != self.aspect {
            self.set_aspect(&a);
        }
        let mut lock = self.settings.aspect_lock;
        if ui.checkbox(&mut lock, t!("固定套用到之後的影片", "Keep for the following videos")).on_hover_text(t!("不勾:換影片時回到原始比例", "Unticked: back to the original ratio when the video changes")).changed() {
            self.settings.aspect_lock = lock;
            self.settings.aspect = if lock { self.aspect.clone() } else { "-1".into() };
            self.settings.save();
        }
        ui.add_space(4.0);
        let mut on = self.crop.is_some();
        let label = if self.crop_job.is_some() { t!("裁切黑邊 (X)… 偵測中", "Crop black bars (X)… detecting") } else { t!("裁切黑邊 (X)", "Crop black bars (X)") };
        if ui.checkbox(&mut on, label).on_hover_text(t!("依目前畫面偵測上下左右的黑邊並裁掉;畫面太暗時請換到較亮的畫面再試", "Detects black bars on all sides of the current frame and crops them; if the picture is too dark, move to a brighter frame and try again")).changed() {
            self.toggle_autocrop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 產生 w×h 的畫面:content 範圍內是亮的漸層,其他是黑色(加一點雜訊)
    fn frame(w: usize, h: usize, content: (usize, usize, usize, usize)) -> Vec<u8> {
        let (cx, cy, cw, ch) = content;
        let mut v = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let inside = x >= cx && x < cx + cw && y >= cy && y < cy + ch;
                let val = if inside { 60 + ((x + y) % 150) as u8 } else if (x * 7 + y * 13) % 97 == 0 { 90 } else { 8 };
                v[i..i + 4].copy_from_slice(&[val, val, val, 255]);
            }
        }
        v
    }

    #[test]
    fn letterbox() {
        let (w, h) = (640, 360);
        let c = detect_bars(w, h, &frame(w, h, (0, 45, 640, 270))).unwrap();
        assert_eq!(c, Crop { x: 0, y: 46, w: 640, h: 268 });
        assert_eq!(c.mpv_value(), "640x268+0+46");
    }

    #[test]
    fn pillarbox_and_both() {
        let (w, h) = (640, 360);
        let c = detect_bars(w, h, &frame(w, h, (80, 0, 480, 360))).unwrap();
        assert_eq!((c.x, c.w, c.y, c.h), (80, 480, 0, 360));
        let c = detect_bars(w, h, &frame(w, h, (61, 31, 500, 300))).unwrap();
        assert!(c.x >= 61 && c.x + c.w <= 561 && c.y >= 31 && c.y + c.h <= 331);
        assert!(c.w >= 496 && c.h >= 296);
    }

    #[test]
    fn no_bars_or_too_dark() {
        let (w, h) = (320, 180);
        assert_eq!(detect_bars(w, h, &frame(w, h, (0, 0, 320, 180))), Err("沒有偵測到黑邊"));
        assert!(detect_bars(w, h, &frame(w, h, (0, 0, 0, 0))).unwrap_err().contains("太暗"));
        // 只有中間一小塊亮(暗場景)
        assert!(detect_bars(w, h, &frame(w, h, (150, 80, 20, 20))).unwrap_err().contains("太暗"));
        assert!(detect_bars(8, 8, &[0; 256]).is_err());
    }

    #[test]
    fn unrotate_maps_back_to_source() {
        // 原始 1920x1080,上下各 140 黑邊:原始座標的裁切是 1920x800+0+140
        let src = Crop { x: 0, y: 140, w: 1920, h: 800 };
        // 順時針 90° 後畫面是 1080x1920,黑邊變成左右
        let rotated = Crop { x: 140, y: 0, w: 800, h: 1920 };
        assert_eq!(unrotate(rotated, 90, 1920, 1080), src);
        let rotated270 = Crop { x: 140, y: 0, w: 800, h: 1920 };
        assert_eq!(unrotate(rotated270, 270, 1920, 1080), src);
        assert_eq!(unrotate(src, 180, 1920, 1080), src);
        assert_eq!(unrotate(src, 0, 1920, 1080), src);
    }

    #[test]
    fn aspects() {
        assert!(valid_aspect("-1"));
        assert!(valid_aspect("16:9"));
        assert!(!valid_aspect("lavfi"));
    }

    #[test]
    fn detect_bars_overflow() {
        assert!(detect_bars(usize::MAX, 16, &[0; 64]).is_err());
        assert!(detect_bars(16, usize::MAX, &[0; 64]).is_err());
        assert!(detect_bars(usize::MAX / 2, 16, &[0; 64]).is_err());
    }
}
