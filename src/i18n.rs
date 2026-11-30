//! 介面語言(繁體中文 / English)。
//!
//! 字串直接寫在使用的地方,中英文並列:
//! - `t!("中文", "English")` → `&'static str`
//! - `tf!("字幕延遲 {d:+.2} 秒", "Subtitle delay {d:+.2} s")` → `String`(用法同 `format!`)
//!
//! 兩種語言都是編譯期的字串常值:`format!` 的參數在兩邊都會被檢查,不會有漏翻或參數對不上的情況
//! (不需要另外的翻譯檔與「每個 key 都有翻譯」的測試)。語言在執行期切換,大部分介面立即生效。

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

// 測試是平行執行的:每個測試執行緒各自切換語言,互不影響
#[cfg(test)]
thread_local! {
    static TEST_EN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 目前是不是英文介面
#[inline]
pub fn en() -> bool {
    #[cfg(test)]
    return TEST_EN.with(|c| c.get());
    #[cfg(not(test))]
    EN.load(Ordering::Relaxed)
}

pub const LANGS: [(&str, &str); 3] = [("auto", "自動 / Auto"), ("zh", "繁體中文"), ("en", "English")];

pub fn valid_lang(v: &str) -> bool {
    LANGS.iter().any(|(k, _)| *k == v)
}

/// 設定值("auto" | "zh" | "en")→ 是否用英文。自動:Windows 顯示語言是中文就用中文,其他用英文
pub fn resolve_en(setting: &str) -> bool {
    match setting {
        "zh" => false,
        "en" => true,
        _ => !system_is_chinese(),
    }
}

pub fn apply(setting: &str) {
    let v = resolve_en(setting);
    #[cfg(test)]
    TEST_EN.with(|c| c.set(v));
    EN.store(v, Ordering::Relaxed);
}

#[cfg(windows)]
fn system_is_chinese() -> bool {
    // LANGID 的低 10 位元是主要語言;0x04 = 中文
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x3ff == 0x04
}

#[cfg(not(windows))]
fn system_is_chinese() -> bool {
    std::env::var("LANG").map(|l| l.to_ascii_lowercase().starts_with("zh")).unwrap_or(true)
}

/// 常數表格裡的中文(常數裡不能用 `t!`):顯示時用 `tr()` 換成目前的語言。
/// 表格:略過片段的處理方式、色調映射、去交錯、畫面比例、OpenSubtitles 語言、等化器預設
const TABLE: &[(&str, &str)] = &[
    ("自動略過", "Skip automatically"),
    ("顯示略過按鈕", "Show a skip button"),
    ("只在進度條標示", "Only mark on the seek bar"),
    ("關閉", "Off"),
    ("標示(Shift+G 跳到精華)", "Mark (Shift+G jumps to it)"),
    ("整部影片是這類時提示", "Notify when the whole video is this"),
    ("自動靜音", "Mute automatically"),
    ("自動", "Auto"),
    ("直接裁切", "Clip"),
    ("mpv 預設(目前為 BT.2390 或 spline,依版本而定)", "mpv default (currently BT.2390 or spline, depending on version)"),
    ("ITU 建議的曲線,亮部過渡自然,適合大多數影片", "ITU-recommended curve with natural highlight roll-off; suits most videos"),
    ("保留較多中間調的對比", "Keeps more midtone contrast"),
    ("電影感,暗部稍深", "Filmic, slightly deeper shadows"),
    ("接近原始亮度,亮部較容易過曝", "Close to the original brightness; highlights clip more easily"),
    ("簡單柔和,整體偏暗", "Simple and soft; darker overall"),
    ("不壓縮亮部(超出範圍的直接變白),用來比較", "No highlight compression (out-of-range turns white); for comparison"),
    ("自動(依影片標示)", "Auto (as flagged by the video)"),
    ("一律開啟", "Always on"),
    ("原始比例", "Original"),
    ("9:16(直式)", "9:16 (portrait)"),
    ("繁體中文", "Traditional Chinese"),
    ("簡體中文", "Simplified Chinese"),
    ("英文", "English"),
    ("日文", "Japanese"),
    ("韓文", "Korean"),
    ("平坦", "Flat"),
    ("人聲", "Vocal"),
    ("低音加強", "Bass boost"),
    ("高音加強", "Treble boost"),
    ("電影(對白清楚、低音飽滿)", "Movie (clear dialogue, full bass)"),
    ("筆電喇叭(補低頻、減刺耳)", "Laptop speakers (more lows, less harshness)"),
];

/// 常數表格裡的中文 → 目前語言(英文介面找不到翻譯時維持原文)
pub fn tr(zh: &'static str) -> &'static str {
    if !en() {
        return zh;
    }
    TABLE.iter().find(|(z, _)| *z == zh).map(|(_, e)| *e).unwrap_or(zh)
}

/// 中英文並列的字串常值 → `&'static str`
macro_rules! t {
    ($zh:literal, $en:literal $(,)?) => {
        if $crate::i18n::en() {
            $en
        } else {
            $zh
        }
    };
}

/// 中英文並列的 `format!`
macro_rules! tf {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::en() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($zh $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching() {
        let v = 1.5;
        apply("zh");
        assert_eq!(t!("開啟", "Open"), "開啟");
        assert_eq!(tf!("延遲 {v:+.1} 秒", "Delay {v:+.1} s"), "延遲 +1.5 秒");
        apply("en");
        assert_eq!(t!("開啟", "Open"), "Open");
        assert_eq!(tf!("延遲 {v:+.1} 秒", "Delay {v:+.1} s"), "Delay +1.5 s");
        assert_eq!(tf!("{} / {}", "{} of {}", 1, 2), "1 of 2");
        apply("zh");
        assert!(valid_lang("auto") && !valid_lang("fr"));
    }

    /// 常數表格裡每個有中文的字串都要有英文
    #[test]
    fn tables_translated() {
        let han = |s: &str| s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c));
        let mut all: Vec<&'static str> = Vec::new();
        for key in ["sponsor", "poi_highlight", "exclusive_access", "jumpscare"] {
            all.extend(crate::sponsor::modes(key).iter().map(|(_, n)| *n));
        }
        for (_, n, tip) in crate::videoopts::TONE_MAPPINGS {
            all.push(n);
            all.push(tip);
        }
        all.extend(crate::videoopts::DEINTERLACE.iter().map(|(_, n)| *n));
        all.extend(crate::transform::ASPECTS.iter().map(|(n, _)| *n));
        all.extend(crate::opensubs::LANGS.iter().map(|(_, n)| *n));
        all.extend(crate::audio::EQ_PRESETS.iter().map(|(_, n, _)| *n));
        apply("en");
        for s in all {
            assert!(!han(tr(s)), "no English for {s}");
        }
        for c in crate::sponsor::CATS {
            assert!(!han(c.name()), "no English for {}", c.label);
        }
    }
}
