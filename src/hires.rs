//! 高解析度螢幕自適應(全為純函式,方便單元測試):
//! 自動 UI 縮放、視窗預設 / 最小尺寸、控制列大小係數、縮圖預覽解析度。
//!
//! 名詞:`phys_h` = 螢幕實體像素高度;`native_ppp` = 作業系統 DPI 縮放(100% = 1.0、150% = 1.5);
//! `logical_h` = 套用 DPI 與 UI 縮放後的「邏輯點」高度(= 使用者實際看到的版面高度)。

/// 依螢幕實體高度與作業系統 DPI 縮放推導建議的 UI 縮放(`auto` 模式)。
///
/// - 作業系統已把介面放大(DPI ≥ 125%)就維持 1.0,避免重複放大。
/// - 100% DPI 的大螢幕才放大:1440p → 1.1、2K+(約 1800 以上)→ 1.25、4K 以上 → 1.5。
///
/// 回傳值一律落在設定視窗提供的離散階梯(0.75–2.0 之內)。
pub fn auto_ui_scale(phys_h: f32, native_ppp: f32) -> f32 {
    if !phys_h.is_finite() || phys_h <= 0.0 {
        return 1.0;
    }
    let ppp = if native_ppp.is_finite() && native_ppp > 0.0 { native_ppp } else { 1.0 };
    if ppp >= 1.25 {
        return 1.0;
    }
    if phys_h >= 2160.0 {
        1.5
    } else if phys_h >= 1800.0 {
        1.25
    } else if phys_h >= 1440.0 {
        1.1
    } else {
        1.0
    }
}

/// 高解析度檔位:0 = 一般、1 = 高、2 = 超高。依「邏輯高度」判斷(已含 DPI 與 UI 縮放,
/// 所以自動縮放已經放大過的螢幕不會被再放大一次)。
pub fn tier_for_logical_height(logical_h: f32) -> u8 {
    if !logical_h.is_finite() {
        0
    } else if logical_h >= 1900.0 {
        2
    } else if logical_h >= 1600.0 {
        1
    } else {
        0
    }
}

/// 控制列 / 拖曳條 / 圖示按鈕 / OSD / Toast 的尺寸係數
pub fn size_factor(tier: u8) -> f32 {
    match tier {
        0 => 1.0,
        1 => 1.1,
        _ => 1.2,
    }
}

/// 把基準大小乘上係數並四捨五入到整數點(避免半像素模糊)
pub fn scaled(base: f32, factor: f32) -> f32 {
    (base * factor).round()
}

/// 高解析度檔位對應的字級階梯:往上提一檔(sm→md→lg→xl,xl 維持)
pub fn bump_text_size(code: &str, tier: u8) -> &'static str {
    let order = ["sm", "md", "lg", "xl"];
    let idx = order.iter().position(|&c| c == code).unwrap_or(1);
    let up = if tier >= 1 { 1 } else { 0 };
    order[(idx + up).min(order.len() - 1)]
}

/// 第一次啟動的視窗預設大小(邏輯點):工作區的約 65%,下限 800×500、上限不超過工作區的 90%。
pub fn default_window_size(work_w: f32, work_h: f32) -> (f32, f32) {
    if !(work_w.is_finite() && work_h.is_finite()) || work_w <= 0.0 || work_h <= 0.0 {
        return (1100.0, 680.0);
    }
    let w = (work_w * 0.65).max(800.0).min(work_w * 0.9);
    let h = (work_h * 0.65).max(500.0).min(work_h * 0.9);
    (w.round(), h.round())
}

/// 視窗最小大小(邏輯點):工作區的約 25%,夾在 480×320 與 800×520 之間,且不超過工作區的一半。
pub fn min_window_size(work_w: f32, work_h: f32) -> (f32, f32) {
    if !(work_w.is_finite() && work_h.is_finite()) || work_w <= 0.0 || work_h <= 0.0 {
        return (480.0, 320.0);
    }
    let w = (work_w * 0.25).clamp(480.0, 800.0).min(work_w * 0.5);
    let h = (work_h * 0.25).clamp(320.0, 520.0).min(work_h * 0.5);
    (w.round(), h.round())
}

/// 縮圖預覽的點陣圖寬度(像素,320–480):以 200 點的顯示寬度乘上畫面像素密度再多取樣 1.6 倍
pub fn thumb_px(ppp: f32) -> i32 {
    let ppp = if ppp.is_finite() && ppp > 0.0 { ppp } else { 1.0 };
    ((200.0 * ppp * 1.6).round() as i32).clamp(320, 480)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_scale_matrix() {
        // 1080p@100% / 1080p@125% 維持 1.0
        assert_eq!(auto_ui_scale(1080.0, 1.0), 1.0);
        assert_eq!(auto_ui_scale(1080.0, 1.25), 1.0);
        // 1440p@100% 略放大,@125% 不再放大
        assert_eq!(auto_ui_scale(1440.0, 1.0), 1.1);
        assert_eq!(auto_ui_scale(1440.0, 1.25), 1.0);
        // 4K@100% 放大 1.5;DPI 已放大(150% / 200%)維持 1.0
        assert_eq!(auto_ui_scale(2160.0, 1.0), 1.5);
        assert_eq!(auto_ui_scale(2160.0, 1.5), 1.0);
        assert_eq!(auto_ui_scale(2160.0, 2.0), 1.0);
        // 介於中間
        assert_eq!(auto_ui_scale(1800.0, 1.0), 1.25);
        // 壞資料回 1.0
        assert_eq!(auto_ui_scale(0.0, 1.0), 1.0);
        assert_eq!(auto_ui_scale(f32::NAN, 1.0), 1.0);
        assert_eq!(auto_ui_scale(2160.0, f32::NAN), 1.5);
    }

    #[test]
    fn auto_scale_in_allowed_range_and_monotonic() {
        let mut prev = 0.0;
        for h in (480..=4320).step_by(60) {
            let s = auto_ui_scale(h as f32, 1.0);
            assert!((0.75..=2.0).contains(&s));
            assert!(s >= prev, "auto scale must not shrink as the screen grows");
            prev = s;
        }
    }

    #[test]
    fn tier_uses_logical_height() {
        // 4K@100% 自動縮放 1.5 之後邏輯高度 1440 → 不再額外加大
        assert_eq!(tier_for_logical_height(2160.0 / 1.5), 0);
        // 4K@100% 使用者手動 1.0 → 超高檔
        assert_eq!(tier_for_logical_height(2160.0), 2);
        assert_eq!(tier_for_logical_height(1700.0), 1);
        assert_eq!(tier_for_logical_height(1080.0), 0);
        assert_eq!(tier_for_logical_height(f32::NAN), 0);
        // 與自動縮放搭配:所有常見組合邏輯高度都 < 1600
        for (h, ppp) in [(1080.0, 1.0), (1440.0, 1.0), (1440.0, 1.25), (2160.0, 1.0), (2160.0, 1.5), (2160.0, 2.0)] {
            let z = auto_ui_scale(h, ppp);
            assert_eq!(tier_for_logical_height(h / (ppp * z)), 0, "{h}@{ppp} auto");
        }
    }

    #[test]
    fn factor_and_rounding() {
        assert_eq!(size_factor(0), 1.0);
        assert!(size_factor(1) > 1.0 && size_factor(2) > size_factor(1));
        assert_eq!(scaled(36.0, size_factor(0)), 36.0);
        assert_eq!(scaled(36.0, size_factor(2)), 43.0);
        assert_eq!(scaled(20.0, 1.1), 22.0);
    }

    #[test]
    fn text_size_bump() {
        assert_eq!(bump_text_size("md", 0), "md");
        assert_eq!(bump_text_size("md", 1), "lg");
        assert_eq!(bump_text_size("lg", 2), "xl");
        assert_eq!(bump_text_size("xl", 2), "xl");
        assert_eq!(bump_text_size("bogus", 1), "lg");
    }

    #[test]
    fn default_window_relative_to_work_area() {
        // 1080p 工作區(約 1920×1040)
        let (w, h) = default_window_size(1920.0, 1040.0);
        assert_eq!((w, h), (1248.0, 676.0));
        // 4K@100% 工作區
        let (w, h) = default_window_size(3840.0, 2080.0);
        assert!(w > 2000.0 && w <= 3840.0 * 0.9 && h <= 2080.0 * 0.9);
        // 小螢幕:不超過工作區
        let (w, h) = default_window_size(1024.0, 700.0);
        assert!(w <= 1024.0 * 0.9 && h <= 700.0 * 0.9);
        // 壞資料回舊預設
        assert_eq!(default_window_size(0.0, 0.0), (1100.0, 680.0));
        assert_eq!(default_window_size(f32::NAN, 1000.0), (1100.0, 680.0));
    }

    #[test]
    fn min_window_bounds() {
        assert_eq!(min_window_size(1920.0, 1040.0), (480.0, 320.0));
        assert_eq!(min_window_size(3840.0, 2080.0), (800.0, 520.0));
        let (w, h) = min_window_size(640.0, 400.0);
        assert!(w <= 320.0 && h <= 200.0);
        assert_eq!(min_window_size(-1.0, 5.0), (480.0, 320.0));
        // 最小值永遠小於預設值
        for (ww, wh) in [(1366.0, 728.0), (1920.0, 1040.0), (2560.0, 1400.0), (3840.0, 2080.0)] {
            let (dw, dh) = default_window_size(ww, wh);
            let (mw, mh) = min_window_size(ww, wh);
            assert!(mw < dw && mh < dh);
        }
    }

    #[test]
    fn thumb_width_range() {
        assert_eq!(thumb_px(1.0), 320);
        assert_eq!(thumb_px(1.25), 400);
        assert_eq!(thumb_px(1.5), 480);
        assert_eq!(thumb_px(3.0), 480);
        assert_eq!(thumb_px(0.0), 320);
        assert_eq!(thumb_px(f32::NAN), 320);
    }
}
