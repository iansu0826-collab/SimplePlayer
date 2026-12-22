//! 主題系統與語意化色彩 Token(對應 `docs/design-system.md`)。
//!
//! - 支援五種模式:深色(`dark`,預設)、淺色(`light`)、跟隨系統(`system`)、OLED 純黑(`oled`)、高對比(`hc`)。
//! - 支援八組預設強調色 + 自訂 RGB;深淺底自動微調預設色碼以同時滿足文字與圖示對比度。
//! - 疊加在影片上的覆蓋層(全螢幕/疊加控制列、頂部資訊列、OSD、播放資訊)一律使用深色半透明 `overlay_scrim`,
//!   即使切換至淺色主題或播放全白畫面,對比度仍恆 ≥ 4.5:1。
//! - 字級嚴格限制為離散查表值(0.5pt 量化),禁止連續滑桿或動畫,避免 egui 字型圖集無限膨脹。

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Id, Shadow, Stroke, Style, TextStyle, Vec2, Visuals};
use serde::{Deserialize, Serialize};

/// 8px 基準間距節奏:`[4, 8, 16, 24, 32]`
pub const SPACE: [f32; 5] = [4.0, 8.0, 16.0, 24.0, 32.0];

/// 預設強調色定義:(id, 中文名, 英文名, 深底色碼, 深底 Hover, 淺底色碼, 淺底 Hover)
pub struct AccentDef {
    pub id: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub dark: [u8; 3],
    pub dark_hover: [u8; 3],
    pub light: [u8; 3],
    pub light_hover: [u8; 3],
}

impl AccentDef {
    pub fn label(&self) -> &'static str {
        if crate::i18n::en() { self.en } else { self.zh }
    }
}

pub const ACCENTS: &[AccentDef] = &[
    AccentDef {
        id: "coral",
        zh: "珊瑚紅(預設)",
        en: "Coral (default)",
        dark: [0xFF, 0x52, 0x52],
        dark_hover: [0xFF, 0x6E, 0x6E],
        light: [0xD3, 0x2F, 0x2F],
        light_hover: [0xB7, 0x1C, 0x1C],
    },
    AccentDef {
        id: "crimson",
        zh: "緋紅",
        en: "Crimson",
        dark: [0xF4, 0x43, 0x36],
        dark_hover: [0xEF, 0x53, 0x50],
        light: [0xC6, 0x28, 0x28],
        light_hover: [0xB7, 0x1C, 0x1C],
    },
    AccentDef {
        id: "amber",
        zh: "琥珀",
        en: "Amber",
        dark: [0xF5, 0x9E, 0x0B],
        dark_hover: [0xFB, 0xBF, 0x24],
        light: [0xB4, 0x53, 0x09],
        light_hover: [0x92, 0x40, 0x0E],
    },
    AccentDef {
        id: "emerald",
        zh: "翡翠",
        en: "Emerald",
        dark: [0x10, 0xB9, 0x81],
        dark_hover: [0x34, 0xD3, 0x99],
        light: [0x04, 0x78, 0x57],
        light_hover: [0x06, 0x5F, 0x46],
    },
    AccentDef {
        id: "cyan",
        zh: "青色",
        en: "Cyan",
        dark: [0x06, 0xB6, 0xD4],
        dark_hover: [0x22, 0xD3, 0xEE],
        light: [0x0E, 0x74, 0x90],
        light_hover: [0x15, 0x5E, 0x75],
    },
    AccentDef {
        id: "blue",
        zh: "湛藍",
        en: "Blue",
        dark: [0x3B, 0x82, 0xF6],
        dark_hover: [0x60, 0xA5, 0xFA],
        light: [0x1D, 0x4E, 0xD8],
        light_hover: [0x1E, 0x40, 0xAF],
    },
    AccentDef {
        id: "indigo",
        zh: "靛紫",
        en: "Indigo",
        dark: [0x81, 0x8C, 0xF8],
        dark_hover: [0xA5, 0xB4, 0xFC],
        light: [0x43, 0x38, 0xCA],
        light_hover: [0x37, 0x30, 0xA3],
    },
    AccentDef {
        id: "rose",
        zh: "玫瑰",
        en: "Rose",
        dark: [0xEC, 0x48, 0x99],
        dark_hover: [0xF4, 0x72, 0xB6],
        light: [0xBE, 0x18, 0x5D],
        light_hover: [0x9D, 0x17, 0x4D],
    },
];

/// 控制列可自訂項目(U2 & U6)
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlItem {
    Prev,
    PlayPause,
    Next,
    SeekStep,
    Volume,
    Time,
    SubAudio,
    Speed,
    Quality,
    Chapters,
    AbLoop,
    Repeat,
    Screenshot,
    Pin,
    Mini,
    Playlist,
    Fullscreen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarZone {
    Left,
    Center,
    Right,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BarEntry {
    pub item: ControlItem,
    pub zone: BarZone,
    pub visible: bool,
}

impl ControlItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Prev => t!("上一部", "Previous"),
            Self::PlayPause => t!("播放 / 暫停", "Play / pause"),
            Self::Next => t!("下一部", "Next"),
            Self::SeekStep => t!("倒退 / 快轉 5 秒", "Back / forward 5s"),
            Self::Volume => t!("音量與靜音", "Volume & mute"),
            Self::Time => t!("時間進度", "Time"),
            Self::SubAudio => t!("字幕與音訊", "Subtitles & audio"),
            Self::Speed => t!("播放速度", "Speed"),
            Self::Quality => t!("畫面與畫質", "Video & quality"),
            Self::Chapters => t!("章節選單", "Chapters"),
            Self::AbLoop => t!("A-B 循環", "A-B loop"),
            Self::Repeat => t!("重複播放", "Repeat"),
            Self::Screenshot => t!("截圖", "Screenshot"),
            Self::Pin => t!("最上層釘選", "Always on top"),
            Self::Mini => t!("迷你模式", "Mini mode"),
            Self::Playlist => t!("播放清單", "Playlist"),
            Self::Fullscreen => t!("全螢幕", "Fullscreen"),
        }
    }

    /// 寬度不足時收進「更多」的優先保留分數(越高越晚被收起;`u8::MAX` = 永遠保留)
    pub fn priority(self) -> u8 {
        match self {
            Self::PlayPause | Self::Prev | Self::Next | Self::Time | Self::Playlist | Self::Fullscreen => u8::MAX,
            Self::SubAudio => 90,
            Self::Volume => 80,
            Self::Speed => 65,
            Self::Quality => 60,
            Self::Repeat => 55,
            Self::Pin => 50,
            Self::SeekStep => 45,
            Self::Chapters => 35,
            Self::Screenshot => 30,
            Self::Mini => 25,
            Self::AbLoop => 20,
        }
    }

    pub fn is_mandatory(self) -> bool {
        self.priority() == u8::MAX
    }
}

#[cfg(test)]
impl ControlItem {
    pub const ALL: &'static [ControlItem] = &[
        ControlItem::Prev,
        ControlItem::PlayPause,
        ControlItem::Next,
        ControlItem::SeekStep,
        ControlItem::Volume,
        ControlItem::Time,
        ControlItem::SubAudio,
        ControlItem::Speed,
        ControlItem::Quality,
        ControlItem::Chapters,
        ControlItem::AbLoop,
        ControlItem::Repeat,
        ControlItem::Screenshot,
        ControlItem::Pin,
        ControlItem::Mini,
        ControlItem::Playlist,
        ControlItem::Fullscreen,
    ];
}

pub fn bar_preset_entries(preset: &str) -> Vec<BarEntry> {
    use BarZone::*;
    use ControlItem::*;
    let vis = |it: ControlItem| match preset {
        "minimal" => matches!(it, Prev | PlayPause | Next | Volume | Time | SubAudio | Playlist | Fullscreen),
        "full" => true,
        _ => !matches!(it, Screenshot | Mini), // "standard"
    };
    vec![
        BarEntry { item: Prev, zone: Left, visible: vis(Prev) },
        BarEntry { item: PlayPause, zone: Left, visible: vis(PlayPause) },
        BarEntry { item: Next, zone: Left, visible: vis(Next) },
        BarEntry { item: SeekStep, zone: Left, visible: vis(SeekStep) },
        BarEntry { item: Volume, zone: Left, visible: vis(Volume) },
        BarEntry { item: Time, zone: Center, visible: vis(Time) },
        BarEntry { item: SubAudio, zone: Right, visible: vis(SubAudio) },
        BarEntry { item: Speed, zone: Right, visible: vis(Speed) },
        BarEntry { item: Quality, zone: Right, visible: vis(Quality) },
        BarEntry { item: Chapters, zone: Right, visible: vis(Chapters) },
        BarEntry { item: AbLoop, zone: Right, visible: vis(AbLoop) },
        BarEntry { item: Repeat, zone: Right, visible: vis(Repeat) },
        BarEntry { item: Screenshot, zone: Right, visible: vis(Screenshot) },
        BarEntry { item: Mini, zone: Right, visible: vis(Mini) },
        BarEntry { item: Pin, zone: Right, visible: vis(Pin) },
        BarEntry { item: Playlist, zone: Right, visible: vis(Playlist) },
        BarEntry { item: Fullscreen, zone: Right, visible: vis(Fullscreen) },
    ]
}

/// 儲存在 `settings.json` 的 `appearance` 設定結構(U6)
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Appearance {
    /// "dark" | "light" | "system" | "oled" | "hc"
    pub theme: String,
    /// 8 個預設 ID 之一或 "custom"
    pub accent: String,
    pub accent_custom: [u8; 3],
    /// 覆蓋層不透明度(0.60 ..= 0.96,預設 0.85)
    pub bar_opacity: f32,
    /// "sharp" | "sm" | "md" | "lg"
    pub radius: String,
    /// 操作面板預設組合:"minimal" | "standard" | "full" | "custom"
    pub bar_preset: String,
    /// 操作面板按鈕配置與區域順序
    pub bar_items: Vec<BarEntry>,
    /// 按鈕熱區尺寸:"sm"(32) | "md"(36,主鍵40) | "lg"(44,主鍵48)
    pub button_size: String,
    /// 疊加模式自動隱藏延遲秒數(0 = 不自動隱藏,1.0 ..= 10.0,預設 2.5)
    pub autohide_secs: f32,
    /// 介面字型家族名稱(空白 = 系統預設)
    pub ui_font: String,
    /// 文字大小階梯(離散值):"sm" | "md" | "lg" | "xl"
    pub text_size: String,
    /// 播放清單位置:"right"(預設) | "left" | "float"
    pub playlist_pos: String,
    /// 停靠清單寬度(220.0 ..= 520.0,預設 308.0)
    pub playlist_width: f32,
    /// 視窗模式操作面板:"fixed"(預設,固定在下方) | "overlay"(疊加自動隱藏)
    pub window_bar: String,
    /// 全螢幕 / 疊加時的控制列樣式:"gradient"(預設,漸層)| "float"(懸浮圓角面板)
    pub overlay_style: String,
    /// 顯示頂部資訊列(疊在影片上方)
    pub top_bar: bool,
    /// 進度條粗細:"thin"(4->6px) | "bold"(6->8px)
    pub seekbar_style: String,
    /// 進度條顯示章節刻度
    pub seekbar_chapters: bool,
    /// 時間顯示剩餘時間(`-19:03`)而非總長度
    pub show_remaining: bool,
    /// 播放資訊面板角落:"tl" | "tr" | "bl" | "br"
    pub info_corner: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            accent: "coral".into(),
            accent_custom: [0xFF, 0x52, 0x52],
            bar_opacity: 0.85,
            radius: "md".into(),
            bar_preset: "standard".into(),
            bar_items: bar_preset_entries("standard"),
            button_size: "md".into(),
            autohide_secs: 2.5,
            ui_font: String::new(),
            text_size: "md".into(),
            playlist_pos: "right".into(),
            playlist_width: 308.0,
            window_bar: "fixed".into(),
            overlay_style: "gradient".into(),
            top_bar: true,
            seekbar_style: "thin".into(),
            seekbar_chapters: true,
            show_remaining: false,
            info_corner: "tl".into(),
        }
    }
}

impl Appearance {
    pub fn normalize(&mut self) {
        let d = Self::default();
        if !["dark", "light", "system", "oled", "hc"].contains(&self.theme.as_str()) {
            self.theme = d.theme;
        }
        if self.accent != "custom" && !ACCENTS.iter().any(|a| a.id == self.accent) {
            self.accent = d.accent;
        }
        if !self.bar_opacity.is_finite() || !(0.60..=0.98).contains(&self.bar_opacity) {
            self.bar_opacity = d.bar_opacity;
        }
        if !["sharp", "sm", "md", "lg"].contains(&self.radius.as_str()) {
            self.radius = d.radius;
        }
        if !["minimal", "standard", "full", "custom"].contains(&self.bar_preset.as_str()) {
            self.bar_preset = d.bar_preset;
        }
        if !["sm", "md", "lg"].contains(&self.button_size.as_str()) {
            self.button_size = d.button_size;
        }
        if !self.autohide_secs.is_finite() || !(self.autohide_secs == 0.0 || (1.0..=10.0).contains(&self.autohide_secs)) {
            self.autohide_secs = d.autohide_secs;
        }
        if self.ui_font.len() > 128 || self.ui_font.contains(char::is_control) {
            self.ui_font.clear();
        }
        if !["sm", "md", "lg", "xl"].contains(&self.text_size.as_str()) {
            self.text_size = d.text_size;
        }
        if !["right", "left", "float"].contains(&self.playlist_pos.as_str()) {
            self.playlist_pos = d.playlist_pos;
        }
        if !self.playlist_width.is_finite() || !(220.0..=520.0).contains(&self.playlist_width) {
            self.playlist_width = d.playlist_width;
        }
        if !["fixed", "overlay"].contains(&self.window_bar.as_str()) {
            self.window_bar = d.window_bar;
        }
        if !["gradient", "float"].contains(&self.overlay_style.as_str()) {
            self.overlay_style = d.overlay_style;
        }
        if !["thin", "bold"].contains(&self.seekbar_style.as_str()) {
            self.seekbar_style = d.seekbar_style;
        }
        if !["tl", "tr", "bl", "br"].contains(&self.info_corner.as_str()) {
            self.info_corner = d.info_corner;
        }
        // 確保 `bar_items` 每個 `ControlItem` 恰好出現一次,且必留項目 `PlayPause` 不會完全消失
        let mut seen = std::collections::HashSet::new();
        self.bar_items.retain(|e| seen.insert(e.item));
        // 舊版設定沒有的項目:照目前預設組合的位置插在前一項後面(前一項被移到別區時跟著它),不是全部堆在最後
        let preset = bar_preset_entries(&self.bar_preset);
        for (i, def) in preset.iter().enumerate() {
            if seen.contains(&def.item) {
                continue;
            }
            let mut entry = def.clone();
            let prev = i.checked_sub(1).map(|p| &preset[p]);
            let at = match prev.and_then(|p| self.bar_items.iter().position(|e| e.item == p.item)) {
                Some(p) => {
                    if prev.is_some_and(|p| p.zone == def.zone) {
                        entry.zone = self.bar_items[p].zone;
                    }
                    p + 1
                }
                None => 0,
            };
            self.bar_items.insert(at, entry);
        }
        for e in &mut self.bar_items {
            if e.item == ControlItem::PlayPause {
                e.visible = true;
            }
        }
    }

    pub fn button_hit_sizes(&self) -> (f32, f32) {
        match self.button_size.as_str() {
            "sm" => (32.0, 36.0),
            "lg" => (44.0, 48.0),
            _ => (36.0, 40.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub overlay_scrim: Color32,
    pub overlay_text: Color32,
    pub overlay_text_weak: Color32,
    pub text: Color32,
    pub text_weak: Color32,
    pub text_on_accent: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub border: Color32,
    pub focus: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Radii {
    pub sm: u8,
    pub md: u8,
    pub lg: u8,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Theme {
    pub dark: bool,
    pub high_contrast: bool,
    pub palette: Palette,
    pub radius: Radii,
    pub space: [f32; 5],
    /// `[xs, sm, md, lg, xl]`,嚴格離散查表值
    pub type_scale: [f32; 5],
    pub button_hit: f32,
    pub play_hit: f32,
    /// 高解析度尺寸係數(1.0 / 1.1 / 1.2;見 `hires::size_factor`),供拖曳條、圖示、OSD、Toast 使用
    pub scale: f32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// WCAG 2.1 相對亮度(0.0 = 純黑,1.0 = 純白)
pub fn wcag_luminance(c: Color32) -> f64 {
    fn ch(v: u8) -> f64 {
        let s = v as f64 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    }
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

/// WCAG 2.1 對比度(1.0 ..= 21.0)
#[allow(dead_code)]
pub fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    let (la, lb) = (wcag_luminance(a), wcag_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// 依 WCAG 亮度交叉點自動挑選黑色或白色前景字,保證對任意 RGB 背景對比度恆 ≥ 4.58:1
pub fn auto_text_on_accent(accent: Color32) -> Color32 {
    if wcag_luminance(accent) > 0.1791 { Color32::BLACK } else { Color32::WHITE }
}

/// 將半透明前景疊在實心底色上的結果(用於驗證 `overlay_scrim` 疊在亮/暗影片上的實際對比度)
#[allow(dead_code)]
pub fn composite_over(fg: Color32, bg: Color32) -> Color32 {
    let a = fg.a() as f32 / 255.0;
    let inv = 1.0 - a;
    // Color32 在 egui 內部為 premultiplied alpha:r() 已乘過 a
    let r = (fg.r() as f32 + bg.r() as f32 * inv).round().clamp(0.0, 255.0) as u8;
    let g = (fg.g() as f32 + bg.g() as f32 * inv).round().clamp(0.0, 255.0) as u8;
    let b = (fg.b() as f32 + bg.b() as f32 * inv).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(r, g, b)
}

pub fn discrete_type_scale(code: &str) -> [f32; 5] {
    match code {
        "sm" => [11.0, 12.0, 13.5, 16.0, 20.0],
        "lg" => [13.0, 14.5, 16.5, 20.0, 24.0],
        "xl" => [14.0, 16.0, 18.0, 22.0, 26.0],
        _ => [12.0, 13.0, 15.0, 18.0, 22.0],
    }
}

pub fn radii_of(code: &str) -> Radii {
    match code {
        "sharp" => Radii { sm: 0, md: 0, lg: 0 },
        "sm" => Radii { sm: 4, md: 6, lg: 8 },
        "lg" => Radii { sm: 10, md: 12, lg: 16 },
        _ => Radii { sm: 6, md: 8, lg: 12 },
    }
}

/// 讀取 Windows 系統目前的深淺色設定(`true` = 深色);其他平台預設深色
pub fn system_prefers_dark(ctx: Option<&egui::Context>) -> bool {
    if let Some(c) = ctx {
        if let Some(st) = c.system_theme() {
            return st == egui::Theme::Dark;
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ};
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
        let valname: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        unsafe {
            let mut hkey = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
                let mut data: u32 = 1;
                let mut len: u32 = 4;
                let ok = RegQueryValueExW(hkey, valname.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), (&mut data as *mut u32).cast(), &mut len);
                RegCloseKey(hkey);
                if ok == 0 {
                    return data == 0;
                }
            }
        }
    }
    true
}

fn adjust_custom_hover(c: [u8; 3], dark_bg: bool) -> Color32 {
    let step = |v: u8| -> u8 {
        if dark_bg { v.saturating_add(20) } else { v.saturating_sub(20) }
    };
    rgb(step(c[0]), step(c[1]), step(c[2]))
}

pub fn build_theme(app: &Appearance, sys_dark: bool) -> Theme {
    build_theme_hires(app, sys_dark, 0)
}

/// 同 `build_theme`,另依高解析度檔位(`hires::tier_for_logical_height`)放大按鈕熱區並把字級提高一檔
pub fn build_theme_hires(app: &Appearance, sys_dark: bool, tier: u8) -> Theme {
    let eff_mode = match app.theme.as_str() {
        "system" => if sys_dark { "dark" } else { "light" },
        m => m,
    };
    let dark = eff_mode != "light";
    let high_contrast = eff_mode == "hc";

    let (accent, accent_hover) = if app.accent == "custom" {
        let base = rgb(app.accent_custom[0], app.accent_custom[1], app.accent_custom[2]);
        (base, adjust_custom_hover(app.accent_custom, dark))
    } else {
        let def = ACCENTS.iter().find(|a| a.id == app.accent).unwrap_or(&ACCENTS[0]);
        if dark {
            (rgb(def.dark[0], def.dark[1], def.dark[2]), rgb(def.dark_hover[0], def.dark_hover[1], def.dark_hover[2]))
        } else {
            (rgb(def.light[0], def.light[1], def.light[2]), rgb(def.light_hover[0], def.light_hover[1], def.light_hover[2]))
        }
    };
    let text_on_accent = auto_text_on_accent(accent);
    let scrim_a = (app.bar_opacity.clamp(0.60, 0.98) * 255.0).round() as u8;
    let overlay_scrim = Color32::from_rgba_unmultiplied(11, 12, 15, if high_contrast { 242 } else { scrim_a });
    let overlay_text = rgb(0xF5, 0xF6, 0xF8);
    let overlay_text_weak = rgb(0xC2, 0xC7, 0xD0);

    let palette = match eff_mode {
        "light" => Palette {
            bg: rgb(0xF7, 0xF8, 0xFA),
            surface: rgb(0xFF, 0xFF, 0xFF),
            surface_alt: rgb(0xEE, 0xF0, 0xF4),
            overlay_scrim,
            overlay_text,
            overlay_text_weak,
            text: rgb(0x11, 0x18, 0x27),
            text_weak: rgb(0x52, 0x58, 0x66),
            text_on_accent,
            accent,
            accent_hover,
            border: rgb(0xD5, 0xD9, 0xE2),
            focus: rgb(0x25, 0x63, 0xEB),
            success: rgb(0x05, 0x96, 0x69),
            warning: rgb(0xB4, 0x53, 0x09),
            danger: rgb(0xDC, 0x26, 0x26),
        },
        "oled" => Palette {
            bg: Color32::BLACK,
            surface: rgb(0x0D, 0x0E, 0x11),
            surface_alt: rgb(0x17, 0x19, 0x1E),
            overlay_scrim: Color32::from_rgba_unmultiplied(5, 5, 7, scrim_a.max(220)),
            overlay_text,
            overlay_text_weak,
            text: rgb(0xF5, 0xF6, 0xF8),
            text_weak: rgb(0x9C, 0xA3, 0xAF),
            text_on_accent,
            accent,
            accent_hover,
            border: rgb(0x2A, 0x2D, 0x36),
            focus: rgb(0x60, 0xA5, 0xFA),
            success: rgb(0x34, 0xD3, 0x99),
            warning: rgb(0xFB, 0xBF, 0x24),
            danger: rgb(0xF8, 0x71, 0x71),
        },
        "hc" => Palette {
            bg: Color32::BLACK,
            surface: rgb(0x0A, 0x0A, 0x0A),
            surface_alt: rgb(0x1A, 0x1A, 0x1A),
            overlay_scrim,
            overlay_text: Color32::WHITE,
            overlay_text_weak: rgb(0xE5, 0xE7, 0xEB),
            text: Color32::WHITE,
            text_weak: rgb(0xE5, 0xE7, 0xEB),
            text_on_accent,
            accent,
            accent_hover,
            border: Color32::WHITE,
            focus: rgb(0xFF, 0xEE, 0x00),
            success: rgb(0x4A, 0xDE, 0x80),
            warning: rgb(0xFA, 0xCC, 0x15),
            danger: rgb(0xFF, 0x6B, 0x6B),
        },
        _ => Palette {
            bg: rgb(0x12, 0x13, 0x16),
            surface: rgb(0x1B, 0x1D, 0x22),
            surface_alt: rgb(0x24, 0x27, 0x2E),
            overlay_scrim,
            overlay_text,
            overlay_text_weak,
            text: rgb(0xF3, 0xF4, 0xF6),
            text_weak: rgb(0x9C, 0xA3, 0xAF),
            text_on_accent,
            accent,
            accent_hover,
            border: rgb(0x32, 0x36, 0x40),
            focus: rgb(0x60, 0xA5, 0xFA),
            success: rgb(0x34, 0xD3, 0x99),
            warning: rgb(0xFB, 0xBF, 0x24),
            danger: rgb(0xF8, 0x71, 0x71),
        },
    };

    let (button_hit, play_hit) = app.button_hit_sizes();
    let scale = crate::hires::size_factor(tier);
    Theme {
        dark,
        high_contrast,
        palette,
        radius: radii_of(&app.radius),
        space: SPACE,
        type_scale: discrete_type_scale(crate::hires::bump_text_size(&app.text_size, tier)),
        button_hit: crate::hires::scaled(button_hit, scale),
        play_hit: crate::hires::scaled(play_hit, scale),
        scale,
    }
}

fn theme_key_id() -> Id {
    Id::unique("sp_active_theme")
}

/// 取得目前套用中的主題(任何繪製處皆可零成本讀取)
pub fn theme(ctx: &egui::Context) -> Theme {
    ctx.data(|d| d.get_temp::<Theme>(theme_key_id())).unwrap_or_else(|| build_theme(&Appearance::default(), true))
}

pub fn palette(ui: &egui::Ui) -> Palette {
    theme(ui.ctx()).palette
}

/// 套用主題至 egui 的 `Style` / `Visuals`(僅在主題內容有變化時呼叫 `set_style`,閒置零開銷)
pub fn apply(ctx: &egui::Context, t: &Theme) {
    let unchanged = ctx.data(|d| d.get_temp::<Theme>(theme_key_id())).as_ref() == Some(t);
    if unchanged {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(theme_key_id(), t.clone()));

    let p = &t.palette;
    let r_sm = CornerRadius::same(t.radius.sm);
    let r_md = CornerRadius::same(t.radius.md);
    let r_lg = CornerRadius::same(t.radius.lg);

    let mut vis = if t.dark { Visuals::dark() } else { Visuals::light() };
    vis.override_text_color = None;
    vis.weak_text_color = Some(p.text_weak);
    vis.panel_fill = p.surface;
    vis.window_fill = p.surface;
    vis.faint_bg_color = p.surface_alt;
    vis.extreme_bg_color = p.bg;
    vis.code_bg_color = p.surface_alt;
    vis.warn_fg_color = p.warning;
    vis.error_fg_color = p.danger;
    vis.hyperlink_color = p.accent;

    let border_w = if t.high_contrast { 1.5 } else { 1.0 };
    vis.window_stroke = Stroke::new(border_w, p.border);
    vis.window_corner_radius = r_lg;
    vis.menu_corner_radius = r_md;

    vis.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if t.dark { 120 } else { 55 }),
    };
    vis.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(if t.dark { 105 } else { 45 }),
    };

    vis.selection.bg_fill = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), if t.dark { 72 } else { 48 });
    vis.selection.stroke = Stroke::new(1.5, p.text);

    vis.widgets.noninteractive.bg_fill = p.surface;
    vis.widgets.noninteractive.weak_bg_fill = p.surface;
    vis.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    vis.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    vis.widgets.noninteractive.corner_radius = r_sm;

    vis.widgets.inactive.bg_fill = p.surface_alt;
    vis.widgets.inactive.weak_bg_fill = p.surface_alt;
    vis.widgets.inactive.bg_stroke = Stroke::new(if t.high_contrast { 1.0 } else { 0.0 }, p.border);
    vis.widgets.inactive.fg_stroke = Stroke::new(1.2, p.text);
    vis.widgets.inactive.corner_radius = r_sm;

    let hov_fill = if t.dark {
        Color32::from_rgb(p.surface_alt.r().saturating_add(14), p.surface_alt.g().saturating_add(15), p.surface_alt.b().saturating_add(18))
    } else {
        Color32::from_rgb(p.surface_alt.r().saturating_sub(10), p.surface_alt.g().saturating_sub(10), p.surface_alt.b().saturating_sub(12))
    };
    vis.widgets.hovered.bg_fill = hov_fill;
    vis.widgets.hovered.weak_bg_fill = hov_fill;
    vis.widgets.hovered.bg_stroke = Stroke::new(1.2, p.focus);
    vis.widgets.hovered.fg_stroke = Stroke::new(1.5, p.text);
    vis.widgets.hovered.corner_radius = r_sm;

    // 注意:egui 的 `Visuals::strong_text_color()` 與取得焦點之輸入框/一般按鈕皆使用 `widgets.active.fg_stroke`,
    // 因此 `active` 的底與字必須維持表面底色 + 高對比 `p.text`,不可設為 `text_on_accent`(否則深色主題下 `.strong()` 會變黑字)!
    vis.widgets.active.bg_fill = hov_fill;
    vis.widgets.active.weak_bg_fill = hov_fill;
    vis.widgets.active.bg_stroke = Stroke::new(1.5, p.accent);
    vis.widgets.active.fg_stroke = Stroke::new(1.6, p.text);
    vis.widgets.active.corner_radius = r_sm;

    vis.widgets.open.bg_fill = p.surface_alt;
    vis.widgets.open.weak_bg_fill = p.surface_alt;
    vis.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
    vis.widgets.open.fg_stroke = Stroke::new(1.4, p.text);
    vis.widgets.open.corner_radius = r_sm;

    let mut style = Style { visuals: vis, ..Style::default() };
    let ts = t.type_scale;
    style.text_styles.insert(TextStyle::Small, FontId::new(ts[1], FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Body, FontId::new(ts[2], FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Button, FontId::new(ts[2], FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Monospace, FontId::new(ts[1], FontFamily::Monospace));
    style.text_styles.insert(TextStyle::Heading, FontId::new(ts[3], FontFamily::Proportional));

    style.spacing.item_spacing = Vec2::new(SPACE[1], SPACE[0] + 2.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(SPACE[2] as i8);
    style.spacing.menu_margin = egui::Margin::same(SPACE[1] as i8);
    style.spacing.interact_size = Vec2::new(40.0, 28.0);

    ctx.set_theme(if t.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| *s = style.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_contrast_all_presets_pass() {
        for mode in ["dark", "light", "oled", "hc"] {
            for acc in ACCENTS {
                let app = Appearance { theme: mode.into(), accent: acc.id.into(), ..Appearance::default() };
                let th = build_theme(&app, true);
                let p = th.palette;

                for (fg_name, fg) in [("text", p.text), ("text_weak", p.text_weak)] {
                    for (bg_name, bg) in [("bg", p.bg), ("surface", p.surface), ("surface_alt", p.surface_alt)] {
                        let cr = contrast_ratio(fg, bg);
                        assert!(cr >= 4.5, "{mode}/{} {fg_name} vs {bg_name} contrast {cr:.2} < 4.5", acc.id);
                    }
                }

                let cr_on = contrast_ratio(p.text_on_accent, p.accent);
                assert!(cr_on >= 4.5, "{mode}/{} text_on_accent contrast {cr_on:.2} < 4.5", acc.id);

                let cr_icon = contrast_ratio(p.accent, p.surface);
                assert!(cr_icon >= 3.0, "{mode}/{} accent vs surface contrast {cr_icon:.2} < 3.0", acc.id);

                // 覆蓋層疊在純白影片與純黑影片上皆須 ≥ 4.5:1
                for (vid_name, vid) in [("white_video", Color32::WHITE), ("black_video", Color32::BLACK)] {
                    let eff_bg = composite_over(p.overlay_scrim, vid);
                    let cr_ov = contrast_ratio(p.overlay_text, eff_bg);
                    let cr_ov_weak = contrast_ratio(p.overlay_text_weak, eff_bg);
                    assert!(cr_ov >= 4.5, "{mode} overlay_text over {vid_name} contrast {cr_ov:.2} < 4.5");
                    assert!(cr_ov_weak >= 4.5, "{mode} overlay_text_weak over {vid_name} contrast {cr_ov_weak:.2} < 4.5");
                }
            }
        }
    }

    #[test]
    fn auto_text_on_accent_guarantees_aa_for_any_rgb() {
        for r in (0..=255u8).step_by(17) {
            for g in (0..=255u8).step_by(17) {
                for b in (0..=255u8).step_by(17) {
                    let c = Color32::from_rgb(r, g, b);
                    let fg = auto_text_on_accent(c);
                    let cr = contrast_ratio(fg, c);
                    assert!(cr >= 4.5, "RGB({r},{g},{b}) fg={fg:?} contrast={cr:.2}");
                }
            }
        }
    }

    #[test]
    fn appearance_normalize_clamps_and_restores_mandatory() {
        let mut a = Appearance {
            theme: "invalid".into(),
            accent: "nonexistent".into(),
            bar_opacity: 5.0,
            radius: "huge".into(),
            button_size: "xxl".into(),
            autohide_secs: -3.0,
            text_size: "continuous_13.7".into(),
            playlist_pos: "bottom".into(),
            playlist_width: 9999.0,
            window_bar: "floating".into(),
            bar_items: vec![BarEntry { item: ControlItem::PlayPause, zone: BarZone::Left, visible: false }],
            ..Appearance::default()
        };
        a.normalize();
        assert_eq!(a.theme, "dark");
        assert_eq!(a.accent, "coral");
        assert_eq!(a.bar_opacity, 0.85);
        assert_eq!(a.radius, "md");
        assert_eq!(a.text_size, "md");
        assert_eq!(a.playlist_pos, "right");
        assert_eq!(a.window_bar, "fixed");
        assert_eq!(a.bar_items.len(), ControlItem::ALL.len());
        assert!(a.bar_items.iter().find(|e| e.item == ControlItem::PlayPause).unwrap().visible);
    }

    #[test]
    fn old_saved_bars_get_repeat_after_ab_loop() {
        for (preset, visible) in [("minimal", false), ("standard", true), ("full", true), ("custom", true)] {
            let mut a = Appearance { bar_preset: preset.into(), bar_items: bar_preset_entries(preset), ..Appearance::default() };
            a.bar_items.retain(|e| e.item != ControlItem::Repeat); // v1.8 存的設定
            a.normalize();
            assert_eq!(a.bar_items, bar_preset_entries(preset), "{preset}");
            assert_eq!(a.bar_items.iter().find(|e| e.item == ControlItem::Repeat).unwrap().visible, visible, "{preset}");
        }
        // 使用者把 A-B 移到左區並改了順序:重複按鈕跟著 A-B,其他項目不動
        let mut a = Appearance { bar_preset: "custom".into(), ..Appearance::default() };
        a.bar_items.retain(|e| !matches!(e.item, ControlItem::Repeat | ControlItem::AbLoop));
        a.bar_items.insert(1, BarEntry { item: ControlItem::AbLoop, zone: BarZone::Left, visible: true });
        let before = a.bar_items.clone();
        a.normalize();
        assert_eq!(a.bar_items[2], BarEntry { item: ControlItem::Repeat, zone: BarZone::Left, visible: true });
        a.bar_items.remove(2);
        assert_eq!(a.bar_items, before);
    }

    #[test]
    fn applied_visuals_strong_and_weak_text_never_low_contrast() {
        let ctx = egui::Context::default();
        for mode in ["dark", "light", "oled", "hc"] {
            for acc in ACCENTS {
                let app = Appearance { theme: mode.into(), accent: acc.id.into(), ..Appearance::default() };
                let th = build_theme(&app, mode != "light");
                apply(&ctx, &th);
                let vis = ctx.style_of(if th.dark { egui::Theme::Dark } else { egui::Theme::Light }).visuals.clone();
                for (name, fg) in [
                    ("text_color", vis.text_color()),
                    ("strong_text_color", vis.strong_text_color()),
                    ("weak_text_color", vis.weak_text_color()),
                    ("selection_stroke", vis.selection.stroke.color),
                ] {
                    let cr_surf = contrast_ratio(fg, vis.window_fill);
                    let cr_bg = contrast_ratio(fg, vis.extreme_bg_color);
                    assert!(cr_surf >= 4.5, "{mode}/{} {name} vs window_fill contrast {cr_surf:.2} < 4.5", acc.id);
                    assert!(cr_bg >= 4.5, "{mode}/{} {name} vs extreme_bg contrast {cr_bg:.2} < 4.5", acc.id);
                }
            }
        }
    }

    #[test]
    fn type_scale_tiers_are_discrete_and_ascending() {
        for code in ["sm", "md", "lg", "xl"] {
            let base = discrete_type_scale(code);
            assert!(base.windows(2).all(|w| w[0] < w[1]), "{code} not ascending");
        }
        let app = Appearance::default();
        let lo = build_theme_hires(&app, true, 0);
        let hi = build_theme_hires(&app, true, 2);
        assert_eq!(lo, build_theme(&app, true));
        assert_eq!(lo.type_scale, discrete_type_scale("md"));
        // 高解析度採用更大一檔,且仍是離散表中的值
        assert_eq!(hi.type_scale, discrete_type_scale("lg"));
        assert!(hi.type_scale[2] > lo.type_scale[2]);
        assert!(hi.button_hit > lo.button_hit && hi.play_hit > lo.play_hit);
        assert_eq!(lo.button_hit, 36.0);
        assert_eq!(lo.scale, 1.0);
    }
}
