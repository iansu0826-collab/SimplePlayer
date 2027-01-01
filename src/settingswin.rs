//! 「設定」視窗(U3 左側垂直導覽 + 上方跨頁搜尋 + 單項重設 + U6 外觀與操作面板自訂)。

use super::*;
use crate::features::clip_text;
use crate::theme::{self, BarZone, ControlItem, ACCENTS};
use crate::ui_kit::{self, card, segmented, setting_row, toggle, Icon};
use eframe::egui::{Button, ComboBox, CornerRadius, Frame, Margin, ScrollArea, Slider};

pub(crate) use crate::ui_kit::{note, page_transition, section, warn};

fn lyr_anim_label(v: &str) -> &'static str {
    match v {
        "none" => t!("無", "None"),
        "fade" => t!("淡入淡出", "Fade"),
        "zoom" => t!("放大", "Zoom"),
        "glow" => t!("發光(卡拉 OK)", "Glow (karaoke)"),
        _ => t!("平滑捲動", "Smooth scroll"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum SettingsTab {
    #[default]
    Play,
    Video,
    Audio,
    Subtitles,
    Network,
    Appearance,
    Keys,
    Advanced,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 8] = [
        SettingsTab::Play,
        SettingsTab::Video,
        SettingsTab::Audio,
        SettingsTab::Subtitles,
        SettingsTab::Network,
        SettingsTab::Appearance,
        SettingsTab::Keys,
        SettingsTab::Advanced,
    ];

    pub fn nth(n: usize) -> Self {
        Self::ALL.get(n).copied().unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Play => t!("播放", "Playback"),
            SettingsTab::Video => t!("畫面", "Video"),
            SettingsTab::Audio => t!("聲音", "Audio"),
            SettingsTab::Subtitles => t!("字幕", "Subtitles"),
            SettingsTab::Network => t!("串流與網路", "Streaming & network"),
            SettingsTab::Appearance => t!("外觀", "Appearance"),
            SettingsTab::Keys => t!("快捷鍵", "Shortcuts"),
            SettingsTab::Advanced => t!("進階", "Advanced"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            SettingsTab::Play => Icon::Play,
            SettingsTab::Video => Icon::Video,
            SettingsTab::Audio => Icon::AudioTrack,
            SettingsTab::Subtitles => Icon::Subtitles,
            SettingsTab::Network => Icon::Link,
            SettingsTab::Appearance => Icon::Appearance,
            SettingsTab::Keys => Icon::Keyboard,
            SettingsTab::Advanced => Icon::Info,
        }
    }
}

/// 開關設定列;切換或重設時更新 `val` 並回傳 `true`
pub(crate) fn toggle_row(ui: &mut egui::Ui, title: &str, desc: &str, val: &mut bool, def: bool) -> bool {
    let mut changed = false;
    if setting_row(ui, title, desc, *val != def, |ui| changed = toggle(ui, val, title).changed()) {
        *val = def;
        changed = true;
    }
    changed
}

/// 滑桿設定列;拖曳或重設時更新 `val` 並回傳 `true`
#[allow(clippy::too_many_arguments)]
fn slider_row(ui: &mut egui::Ui, title: &str, desc: &str, val: &mut f32, def: f32, range: std::ops::RangeInclusive<f32>, step: f64, suffix: &str) -> bool {
    let mut changed = false;
    if setting_row(ui, title, desc, (*val - def).abs() > 1e-4, |ui| {
        let mut slider = Slider::new(val, range).step_by(step).suffix(suffix);
        if step >= 1.0 {
            slider = slider.fixed_decimals(0);
        }
        changed = ui.add(slider).changed();
    }) {
        *val = def;
        changed = true;
    }
    changed
}

const STAT_CACHE_TTL: Duration = Duration::from_secs(2);

type CookieFileCache = std::sync::Mutex<std::collections::HashMap<String, (String, Instant, bool)>>;
static COOKIE_FILE_CACHE: std::sync::OnceLock<CookieFileCache> = std::sync::OnceLock::new();
static NATIVE_HOST_REG_CACHE: std::sync::Mutex<Option<(Instant, bool)>> = std::sync::Mutex::new(None);

fn cookie_file_exists_cached(id: &str, path: &str) -> bool {
    let cache = COOKIE_FILE_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some((cached_path, ts, exists)) = map.get(id) {
        if cached_path == path && now.duration_since(*ts) < STAT_CACHE_TTL {
            return *exists;
        }
    }
    let exists = Path::new(path).is_file();
    map.insert(id.to_string(), (path.to_string(), now, exists));
    exists
}

#[cfg(any(windows, test))]
fn invalidate_cookie_file_cache(id: &str) {
    if let Some(cache) = COOKIE_FILE_CACHE.get() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
}

fn angle_available_cached() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(angle_available)
}

fn extension_dir_cached() -> Option<&'static Path> {
    static CACHED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHED.get_or_init(crate::native_host::extension_dir).as_deref()
}

fn native_host_is_registered_cached() -> bool {
    let mut guard = NATIVE_HOST_REG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some((ts, v)) = *guard {
        if now.duration_since(ts) < STAT_CACHE_TTL {
            return v;
        }
    }
    let v = crate::native_host::is_registered();
    *guard = Some((now, v));
    v
}

fn invalidate_native_host_reg_cache() {
    *NATIVE_HOST_REG_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 登入狀態的設定列(不使用 / 瀏覽器 / cookies.txt);有改變時回傳 true
fn cookie_row(ui: &mut egui::Ui, id: &str, title: &str, desc: &str, off_label: &str, mode: &mut String, file: &mut String) -> bool {
    let before = (mode.clone(), file.clone());
    let label = |m: &str| match m {
        "firefox" => t!("Firefox 的登入狀態", "Firefox sign-in"),
        "edge" => t!("Edge 的登入狀態", "Edge sign-in"),
        "chrome" => t!("Chrome 的登入狀態", "Chrome sign-in"),
        "file" => t!("cookies.txt 檔案", "cookies.txt file"),
        _ => off_label,
    };
    if setting_row(ui, title, desc, mode != "off", |ui| {
        ComboBox::from_id_salt(("cookies", id)).selected_text(label(mode)).width(190.0).show_ui(ui, |ui| {
            for m in ["off", "firefox", "edge", "chrome", "file"] {
                ui.selectable_value(mode, m.to_string(), label(m));
            }
        });
    }) {
        *mode = "off".into();
    }
    if mode == "file" {
        ui.horizontal_wrapped(|ui| {
            let shown = if file.is_empty() { t!("(尚未選擇)", "(not selected)").to_string() } else { clip_text(file, 40) };
            ui.label(RichText::new(shown).small());
            #[cfg(windows)]
            if ui.button(t!("選擇…", "Choose…")).clicked() {
                if let Some(f) = rfd::FileDialog::new().add_filter("cookies", &["txt"]).pick_file() {
                    *file = f.to_string_lossy().into_owned();
                    invalidate_cookie_file_cache(id);
                }
            }
        });
        if !file.is_empty() && !cookie_file_exists_cached(id, file) {
            warn(ui, t!("找不到這個檔案。", "File not found."));
        }
    }
    if matches!(mode.as_str(), "chrome" | "edge") {
        note(
            ui,
            t!(
                "新版 Chrome / Edge 會加密登入資料,常常讀不到;讀不到時請改用 Firefox,或用瀏覽器擴充功能匯出 cookies.txt。讀取時瀏覽器最好先關閉。",
                "New Chrome / Edge versions encrypt sign-in data and often can't be read; use Firefox instead, or export cookies.txt with a browser extension. Close the browser before reading."
            ),
        );
    }
    (mode.clone(), file.clone()) != before
}

/// 最上層顯示的模式說明
pub fn on_top_label(mode: &str) -> &'static str {
    match mode {
        "always" => t!("永遠最上層", "Always on top"),
        "playing" => t!("播放時最上層", "On top while playing"),
        _ => t!("不置頂", "Not on top"),
    }
}

/// 跨頁設定搜尋索引項目(純函式測試與搜尋渲染共用)
pub struct SearchableSetting {
    pub id: &'static str,
    pub tab: SettingsTab,
    pub zh: &'static str,
    pub en: &'static str,
    pub keywords: &'static str,
}

pub const SEARCH_INDEX: &[SearchableSetting] = &[
    SearchableSetting { id: "end_action", tab: SettingsTab::Play, zh: "播放完畢後 重複播放 清單循環 單檔循環 下一部 停止", en: "When playback ends repeat playlist loop next stop", keywords: "eof" },
    SearchableSetting { id: "open_mode", tab: SettingsTab::Play, zh: "播放中再開啟其他檔案 單一視窗 開新視窗", en: "Opening another file single window new window", keywords: "instance replace" },
    SearchableSetting { id: "chapter_osd", tab: SettingsTab::Play, zh: "章節切換提示 OSD", en: "Chapter name OSD", keywords: "chapter" },
    SearchableSetting { id: "music_lyrics", tab: SettingsTab::Play, zh: "音樂畫面 封面 歌詞 背景 動畫", en: "Music view cover lyrics background animation", keywords: "lrc ytmusic" },
    SearchableSetting { id: "keep_awake", tab: SettingsTab::Play, zh: "防止睡眠 螢幕保持開啟", en: "Keep awake prevent sleep screen on", keywords: "power display" },
    SearchableSetting { id: "mouse", tab: SettingsTab::Play, zh: "滑鼠 滾輪 中鍵 側鍵 單擊 長按加速", en: "Mouse wheel middle side buttons click hold speed", keywords: "gesture" },
    SearchableSetting { id: "upscaler", tab: SettingsTab::Video, zh: "放大銳化 FSR", en: "Upscaling sharpening FSR", keywords: "shader" },
    SearchableSetting { id: "app_update", tab: SettingsTab::Advanced, zh: "播放器更新 檢查新版本", en: "Player update check new version", keywords: "upgrade release" },
    SearchableSetting { id: "hwdec", tab: SettingsTab::Video, zh: "硬體解碼 顯示卡 NVDEC D3D11VA 軟體解碼", en: "Hardware decoding GPU NVDEC D3D11VA software", keywords: "decode" },
    SearchableSetting { id: "render_quality", tab: SettingsTab::Video, zh: "渲染品質 去色帶 流暢 高品質", en: "Rendering quality deband smooth high", keywords: "shader gpu" },
    SearchableSetting { id: "interpolation", tab: SettingsTab::Video, zh: "畫面插幀 螢幕更新率 Hz", en: "Frame interpolation refresh rate Hz", keywords: "smooth motion" },
    SearchableSetting { id: "screenshot", tab: SettingsTab::Video, zh: "截圖格式 品質 字幕 存放資料夾", en: "Screenshot format quality subtitles folder", keywords: "png jpg webp" },
    SearchableSetting { id: "default_volume", tab: SettingsTab::Audio, zh: "音量 靜音 預設音量", en: "Volume mute level", keywords: "sound loud" },
    SearchableSetting { id: "audio_norm", tab: SettingsTab::Audio, zh: "音量平衡 正規化 夜間模式 LUFS", en: "Volume levelling loudness normalization night mode", keywords: "agc audio" },
    SearchableSetting { id: "audio_eq", tab: SettingsTab::Audio, zh: "等化器 輸出裝置 喇叭 耳機", en: "Equalizer audio output device speakers", keywords: "eq" },
    SearchableSetting { id: "sub_s2twp", tab: SettingsTab::Subtitles, zh: "簡體字幕轉繁體 雙語字幕 字幕樣式", en: "Simplified to Traditional bilingual subtitle style", keywords: "subtitles font" },
    SearchableSetting { id: "sub_translate", tab: SettingsTab::Subtitles, zh: "自動翻譯外語字幕 本機翻譯 Google OpenSubtitles 彈幕", en: "Translate foreign subtitles local Google OpenSubtitles danmaku", keywords: "ai model" },
    SearchableSetting { id: "stream_quality", tab: SettingsTab::Network, zh: "串流畫質 YouTube 4K 1080p 720p AV1", en: "Stream quality YouTube 4K 1080p 720p AV1", keywords: "resolution video" },
    SearchableSetting { id: "stream_auto_lower", tab: SettingsTab::Network, zh: "弱網自動降低畫質 緩衝重連", en: "Automatic quality downgrade network buffering", keywords: "auto lower stall" },
    SearchableSetting { id: "sponsor", tab: SettingsTab::Network, zh: "略過贊助片段 SponsorBlock", en: "Skip sponsor segments SponsorBlock", keywords: "intro outro" },
    SearchableSetting { id: "cookies", tab: SettingsTab::Network, zh: "YouTube Bilibili 登入狀態 Cookies", en: "YouTube Bilibili sign-in cookies", keywords: "firefox chrome edge" },
    SearchableSetting { id: "theme", tab: SettingsTab::Appearance, zh: "主題模式 深色 淺色 跟隨系統 OLED 高對比", en: "Theme mode dark light system OLED high contrast", keywords: "color" },
    SearchableSetting { id: "accent", tab: SettingsTab::Appearance, zh: "強調色 圓角 面板不透明度", en: "Accent color corner radius bar opacity", keywords: "coral blue emerald" },
    SearchableSetting { id: "bar_editor", tab: SettingsTab::Appearance, zh: "操作面板按鈕編輯器 按鈕大小 自動隱藏", en: "Control bar editor button size autohide", keywords: "toolbar customize" },
    SearchableSetting { id: "font_scale", tab: SettingsTab::Appearance, zh: "介面字型 文字大小 介面縮放", en: "Interface font text size UI scale zoom", keywords: "typography dpi" },
    SearchableSetting { id: "layout_dock", tab: SettingsTab::Appearance, zh: "播放清單位置 停靠側欄 浮動 頂部資訊列 進度條 全螢幕控制列 漸層 懸浮", en: "Playlist position dock sidebar float top bar seekbar fullscreen gradient floating panel", keywords: "layout overlay" },
    SearchableSetting { id: "on_top", tab: SettingsTab::Advanced, zh: "最上層顯示 置頂 語言 系統媒體控制 工作列進度", en: "Always on top pin language system media taskbar", keywords: "window smtc" },
    SearchableSetting { id: "render_backend", tab: SettingsTab::Advanced, zh: "繪圖後端 Direct3D 11 ANGLE OpenGL 預設播放器 更新", en: "Rendering backend Direct3D 11 ANGLE OpenGL default player update", keywords: "mpv ytdlp" },
];

pub fn match_settings_query(query: &str) -> Vec<&'static SearchableSetting> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    SEARCH_INDEX
        .iter()
        .filter(|s| {
            let hay = format!("{} {} {}", s.zh, s.en, s.keywords).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

impl App {
    pub(crate) fn apply_ui_scale(&mut self, ctx: &egui::Context) {
        let want = if self.settings.ui_scale_is_auto() {
            // 自動:依目前螢幕的實體高度與作業系統 DPI 推導;迷你模式維持 1.0(視窗本身很小)
            let (mon, npp) = ctx.input(|i| {
                let vp = i.viewport();
                (vp.monitor_size, vp.native_pixels_per_point)
            });
            match (mon, npp) {
                (Some(m), Some(n)) if !self.is_mini() => crate::hires::auto_ui_scale(m.y * n, n),
                _ => 1.0,
            }
        } else {
            self.settings.ui_scale
        };
        if (ctx.zoom_factor() - want).abs() > 1e-4 {
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            ctx.set_zoom_factor(want);
        }
    }

    pub(crate) fn apply_on_top(&mut self, ctx: &egui::Context) {
        let want = self.is_mini()
            || match self.settings.on_top.as_str() {
                "always" => true,
                "playing" => self.st.loaded && !self.st.paused,
                _ => false,
            };
        if self.on_top_applied != Some(want) {
            self.on_top_applied = Some(want);
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if want { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }));
        }
    }

    pub(crate) fn cycle_on_top(&mut self) {
        let next = match self.settings.on_top.as_str() {
            "off" => "playing",
            "playing" => "always",
            _ => "off",
        };
        self.settings.on_top = next.into();
        self.settings.save();
        self.osd(tf!("視窗:{}", "Window: {}", on_top_label(next)));
    }

    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let th = theme::theme(ctx);
        let pal = th.palette;
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 28.0).clamp(320.0, 820.0);
        let max_h = (screen.height() - 40.0).max(240.0);
        let def_w = 780.0_f32.min(max_w);
        let def_h = (screen.height() * 0.86).clamp(540.0, 760.0).min(max_h);

        egui::Window::new(t!("偏好設定", "Preferences"))
            .id(Id::unique("sp_preferences_win"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([def_w, def_h])
            .min_width(480.0_f32.min(max_w))
            .max_width(max_w)
            .max_height(max_h)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .show(ctx, |ui| {
                let total_w = ui.available_width().clamp(300.0, max_w - 32.0);
                ui.set_max_width(total_w);

                // 上方跨頁搜尋欄
                ui_kit::search_field(
                    ui,
                    "settings_global_search",
                    &mut self.settings_search,
                    t!("搜尋所有設定名稱與說明(例如:音量、字幕、圓角、自動調整畫質)…", "Search all settings (e.g. volume, subtitles, radius, quality)…"),
                    total_w,
                );
                ui.add_space(8.0);

                let narrow = total_w < 560.0;
                // 很窄時導覽列只留圖示,把寬度讓給設定內容
                let compact = total_w < 480.0;
                let nav_outer_w = if compact { 50.0 } else if narrow { 136.0 } else { 180.0 };
                let right_outer_w = (total_w - nav_outer_w - 12.0).max(160.0);
                let body_h = (ui.available_height() - 4.0).clamp(180.0, max_h - 84.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    // 左側垂直導覽列:明確使用 top_down 版面配置,避免繼承外層 horizontal_top 變成橫排!
                    ui.allocate_ui_with_layout(Vec2::new(nav_outer_w, body_h), Layout::top_down(Align::Min), |ui| {
                        Frame::new()
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(th.radius.md))
                            .inner_margin(Margin::same(6))
                            .show(ui, |ui| {
                                let nav_inner_w = nav_outer_w - 14.0;
                                ui.set_width(nav_inner_w);
                                ui.set_min_height((body_h - 14.0).max(120.0));
                                ScrollArea::vertical()
                                    .id_salt("settings_left_nav")
                                    .max_height((body_h - 14.0).max(120.0))
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            for tab in SettingsTab::ALL {
                                                let selected = self.settings_search.trim().is_empty() && self.settings_tab == tab;
                                                let fill = if selected { pal.surface_alt } else { Color32::TRANSPARENT };
                                                let fg = if selected { pal.text } else { pal.text_weak };
                                                let row = Frame::new()
                                                    .fill(fill)
                                                    .corner_radius(CornerRadius::same(th.radius.sm))
                                                    .inner_margin(Margin::symmetric(8, 6))
                                                    .show(ui, |ui| {
                                                        ui.set_width(nav_inner_w - 16.0);
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 8.0;
                                                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
                                                            ui_kit::paint_icon(ui.painter(), ir, tab.icon(), if selected { pal.accent } else { fg });
                                                            if !compact {
                                                                let txt = if selected { RichText::new(tab.label()).strong().color(fg) } else { RichText::new(tab.label()).color(fg) };
                                                                ui.add(egui::Label::new(txt).truncate());
                                                            }
                                                        });
                                                    });
                                                if selected {
                                                    let bar = Rect::from_min_size(row.response.rect.left_top() + Vec2::new(0.0, 5.0), Vec2::new(3.0, row.response.rect.height() - 10.0));
                                                    ui.painter().rect_filled(bar, 1.5, pal.accent);
                                                }
                                                let mut ir = ui.interact(row.response.rect, Id::unique(("nav_tab", tab as u8)), Sense::click());
                                                ir.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, tab.label()));
                                                if compact {
                                                    ir = ir.on_hover_text(tab.label());
                                                }
                                                ui_kit::draw_focus_ring(ui, row.response.rect, th.radius.sm, &ir);
                                                if ir.hovered() {
                                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                                }
                                                if ir.clicked() {
                                                    self.settings_tab = tab;
                                                    self.settings_search.clear();
                                                }
                                            }
                                        });
                                    });
                            });
                    });

                    // 右側設定內容捲動區:明確使用 top_down 垂直排列並限制最大行寬,避免水平撐爆與文字重疊
                    ui.allocate_ui_with_layout(Vec2::new(right_outer_w, body_h), Layout::top_down(Align::Min), |ui| {
                        Frame::new()
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(th.radius.md))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                let scroll_w = (right_outer_w - 26.0).max(140.0);
                                let scroll_h = (body_h - 26.0).max(120.0);
                                ui.set_width(scroll_w);
                                ui.set_height(scroll_h);
                                let mut area = ScrollArea::both()
                                    .id_salt("settings_main_scroll")
                                    .max_width(scroll_w)
                                    .max_height(scroll_h)
                                    .auto_shrink([false, false]);
                                // SP_DEBUG_SETTINGS_Y=600:固定捲動位置(截圖測試用)
                                if let Some(y) = std::env::var("SP_DEBUG_SETTINGS_Y").ok().and_then(|v| v.parse().ok()) {
                                    area = area.scroll_offset(Vec2::new(0.0, y));
                                }
                                area.show(ui, |ui| {
                                        let content_w = (scroll_w - 10.0).clamp(130.0, 640.0);
                                        // 頁面畫在固定寬度的範圍:很窄時放不下的內容(等化器)改為左右捲動,不會把整個設定視窗撐出畫面
                                        let page = Rect::from_min_size(ui.cursor().min, Vec2::new(content_w, scroll_h));
                                        let mut page = ui.new_child(egui::UiBuilder::new().max_rect(page).layout(Layout::top_down(Align::Min)));
                                        {
                                            let ui = &mut page;
                                            let q = self.settings_search.trim().to_string();
                                            if !q.is_empty() {
                                                self.settings_search_results_ui(ui, &q);
                                            } else {
                                                page_transition(ui, egui::Id::unique("settings_page"), self.settings_tab as u64);
                                                match self.settings_tab {
                                                    SettingsTab::Play => self.settings_play(ui),
                                                    SettingsTab::Video => self.settings_video(ui),
                                                    SettingsTab::Audio => self.settings_audio(ui),
                                                    SettingsTab::Subtitles => self.settings_subtitles(ui),
                                                    SettingsTab::Network => self.settings_network(ui),
                                                    SettingsTab::Appearance => self.settings_appearance(ui),
                                                    SettingsTab::Keys => self.settings_keys(ui),
                                                    SettingsTab::Advanced => self.settings_advanced(ui),
                                                }
                                            }
                                            ui.add_space(8.0);
                                        }
                                        ui.advance_cursor_after_rect(Rect::from_min_size(page.min_rect().min, page.min_rect().size().max(Vec2::new(content_w, 0.0))));
                                    });
                            });
                    });
                });
            });

        if !open {
            self.show_settings = false;
        }
        // 二次確認「重設所有外觀設定」對話框
        if self.confirm_reset_appearance {
            match ui_kit::confirm_dialog(
                ctx,
                "confirm_reset_appearance",
                t!("重設所有外觀設定", "Reset all appearance settings"),
                t!(
                    "確定要將主題、顏色、字級、操作面板按鈕與版面配置全部恢復為預設值嗎?其他播放與快捷鍵設定不會受影響。",
                    "Reset theme, colors, text size, control bar buttons and layout back to defaults? Playback and shortcut settings won't be changed."
                ),
                t!("確定重設", "Reset"),
                true,
            ) {
                Some(true) => {
                    self.confirm_reset_appearance = false;
                    self.settings.appearance = theme::Appearance::default();
                    self.settings.ui_scale = 1.0;
                    self.settings.ui_scale_auto = None;
                    self.settings.save();
                    self.osd(t!("已恢復預設外觀設定", "Appearance reset to defaults"));
                }
                Some(false) => {
                    self.confirm_reset_appearance = false;
                }
                None => {}
            }
        }
    }

    fn settings_search_results_ui(&mut self, ui: &mut egui::Ui, q: &str) {
        let hits = match_settings_query(q);
        if hits.is_empty() {
            ui_kit::empty_state(
                ui,
                Icon::Search,
                t!("找不到符合的設定", "No matching settings"),
                &tf!("沒有包含「{q}」的設定項目,試試其他關鍵字。", "Nothing matched '{q}'. Try a different keyword."),
                |_| {},
            );
            return;
        }
        let mut shown_tabs = Vec::new();
        for h in &hits {
            if !shown_tabs.contains(&h.tab) {
                shown_tabs.push(h.tab);
            }
        }
        let def = Settings::default();
        for tab in shown_tabs {
            ui.label(RichText::new(tab.label()).strong().color(theme::palette(ui).accent));
            ui.add_space(4.0);
            let ids: Vec<&str> = hits.iter().filter(|h| h.tab == tab).map(|h| h.id).collect();
            card(ui, None, |ui| {
                for (i, id) in ids.into_iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    self.render_searchable_item(ui, id, &def);
                }
            });
            ui.add_space(12.0);
        }
    }

    fn render_searchable_item(&mut self, ui: &mut egui::Ui, id: &str, def: &Settings) {
        match id {
            "default_volume" => {
                let modified = (self.st.volume - def.volume).abs() > 0.5 || self.st.mute;
                if setting_row(ui, t!("目前音量", "Volume"), t!("播放器的主音量與靜音狀態(滾輪或上下鍵亦可調整)", "Master volume and mute state"), modified, |ui| {
                    ui.horizontal(|ui| {
                        let mut v = self.st.volume as f32;
                        if ui.add(Slider::new(&mut v, 0.0..=100.0).suffix("%")).changed() {
                            self.set_volume(v as f64);
                        }
                        let mut m = self.st.mute;
                        if ui.checkbox(&mut m, t!("靜音", "Mute")).changed() {
                            self.toggle_mute();
                        }
                    });
                }) {
                    if self.st.mute {
                        self.toggle_mute();
                    }
                    self.set_volume(def.volume);
                }
            }
            "audio_norm" => self.row_audio_norm(ui, def),
            "audio_eq" => self.audio_settings_ui(ui),
            "end_action" => self.row_end_action(ui, def),
            "open_mode" => self.row_open_mode(ui, def),
            "chapter_osd" => self.row_chapter_osd(ui, def),
            "music_lyrics" => {
                if ui_kit::secondary_button(ui, t!("前往「播放 → 音樂與歌詞」完整設定", "Open Playback → Music & Lyrics")).clicked() {
                    self.settings_tab = SettingsTab::Play;
                    self.settings_search.clear();
                }
            }
            "hwdec" => self.row_hwdec(ui, def),
            "render_quality" => self.row_render_quality(ui, def),
            "interpolation" => self.row_interpolation(ui, def),
            "screenshot" => self.screenshot_settings_ui(ui),
            "sub_s2twp" => self.row_sub_basic(ui, def),
            "sub_translate" => self.row_sub_tools(ui),
            "stream_quality" => self.row_stream_quality(ui, def),
            "stream_auto_lower" => self.row_stream_auto_lower(ui, def),
            "sponsor" => self.row_sponsor(ui, def),
            "cookies" => {
                if ui_kit::secondary_button(ui, t!("前往「串流與網路」設定登入 Cookies", "Open Streaming & Network sign-in settings")).clicked() {
                    self.settings_tab = SettingsTab::Network;
                    self.settings_search.clear();
                }
            }
            "theme" => self.row_theme_mode(ui),
            "accent" => {
                self.row_accent(ui);
                ui.separator();
                self.row_radius(ui);
            }
            "bar_editor" => {
                if ui_kit::secondary_button(ui, t!("前往「外觀 → 操作面板編輯器」", "Open Appearance → Control bar editor")).clicked() {
                    self.settings_tab = SettingsTab::Appearance;
                    self.settings_search.clear();
                }
            }
            "font_scale" => self.row_font_and_scale(ui, def),
            "layout_dock" => self.row_layout_dock(ui),
            "on_top" => self.row_on_top(ui, def),
            "keep_awake" => self.row_keep_awake(ui, def),
            "mouse" => self.settings_mouse(ui, def),
            "upscaler" => self.row_upscaler(ui, def),
            "app_update" => self.settings_app_update(ui, def),
            "render_backend"
                if ui_kit::secondary_button(ui, t!("前往「進階」設定繪圖後端與維護", "Open Advanced → Rendering backend")).clicked() =>
            {
                self.settings_tab = SettingsTab::Advanced;
                self.settings_search.clear();
            }
            _ => {}
        }
    }

    // ---- 個別可重設設定列(供分頁與搜尋共用) --------------------------------

    fn row_end_action(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut cur = match self.settings.end_action.as_str() {
            "stop" => 0,
            "loop_all" => 2,
            "loop" => 3,
            _ => 1,
        };
        let modified = self.settings.end_action != def.end_action;
        if setting_row(ui, t!("播放完畢後", "When playback ends"), t!("目前檔案播到結尾時的動作", "Action when the current file finishes"), modified, |ui| {
            if segmented(ui, "seg_end_act", &mut cur, &[(0, t!("停止", "Stop")), (1, t!("播放下一個", "Play next")), (2, t!("清單循環", "Loop playlist")), (3, t!("單檔循環", "Loop file"))]) {
                self.settings.end_action = ["stop", "next", "loop_all", "loop"][cur].into();
                self.apply_loop();
                self.settings.save();
            }
        }) {
            self.settings.end_action = def.end_action.clone();
            self.apply_loop();
            self.settings.save();
        }
    }

    fn row_open_mode(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut is_new = self.settings.open_mode == "new_window";
        let modified = self.settings.open_mode != def.open_mode;
        if setting_row(
            ui,
            t!("播放中再開啟其他檔案時", "Opening another file while playing"),
            t!("從檔案總管點兩下影片時的視窗行為(立即生效)", "How files opened from Explorer are handled"),
            modified,
            |ui| {
                if segmented(ui, "seg_open_mode", &mut is_new, &[(false, t!("目前視窗取代", "Replace in window")), (true, t!("開新視窗播放", "Open new window"))]) {
                    self.settings.open_mode = if is_new { "new_window" } else { "replace" }.into();
                    self.settings.single_instance = !is_new;
                    self.settings.save();
                }
            },
        ) {
            self.settings.open_mode = def.open_mode.clone();
            self.settings.single_instance = true;
            self.settings.save();
        }
    }

    fn row_chapter_osd(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut co = self.settings.chapter_osd;
        let modified = co != def.chapter_osd;
        if setting_row(ui, t!("跨章節時顯示名稱", "Show chapter name on change"), t!("播放進入下一章節時於左上角短暫提示章節標題", "Briefly display the chapter title when crossing chapters"), modified, |ui| {
            if toggle(ui, &mut co, t!("跨章節顯示名稱", "Chapter OSD")).changed() {
                self.settings.chapter_osd = co;
                self.settings.save();
            }
        }) {
            self.settings.chapter_osd = def.chapter_osd;
            self.settings.save();
        }
    }

    fn row_hwdec(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut hw = self.settings.hwdec.clone();
        let modified = hw != def.hwdec;
        if setting_row(ui, t!("硬體加速解碼", "Hardware decoding"), &tf!("目前使用:{}", "Currently using: {}", hwdec_label(&self.hwdec_cur)), modified, |ui| {
            ComboBox::from_id_salt("cb_hwdec")
                .selected_text(hwdec_label(&hw))
                .width(ui.available_width().min(220.0))
                .show_ui(ui, |ui| {
                    for (v, label) in [
                        ("auto", t!("自動", "Auto")),
                        ("nvdec", "NVIDIA NVDEC"),
                        ("intel", "Intel Quick Sync (QSV)"),
                        ("d3d11va", t!("AMD / 通用 D3D11VA", "AMD / generic D3D11VA")),
                        ("no", t!("軟體解碼", "Software decoding")),
                    ] {
                        ui.selectable_value(&mut hw, v.to_string(), label);
                    }
                });
        }) {
            hw = def.hwdec.clone();
        }
        if hw != self.settings.hwdec {
            self.settings.hwdec = hw;
            self.apply_hwdec();
            self.settings.save();
        }
        let cur = self.hwdec_cur.as_str();
        if self.st.loaded && self.settings.hwdec != "no" && (cur.is_empty() || cur == "no") {
            warn(ui, t!("這支影片沒有用到硬體解碼:可能是編碼格式或顯示卡不支援。", "This video isn't using hardware decoding."));
        }
    }

    fn row_render_quality(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut idx = match self.settings.render_quality.as_str() {
            "fast" => 0,
            "high" => 2,
            _ => 1,
        };
        let modified = self.settings.render_quality != def.render_quality;
        if setting_row(ui, t!("渲染品質", "Rendering quality"), t!("畫面縮放的演算法,品質越高越耗顯示卡", "Scaling quality; higher uses more GPU"), modified, |ui| {
            if segmented(ui, "seg_rq", &mut idx, &[(0, t!("流暢(省電)", "Smooth")), (1, t!("標準", "Standard")), (2, t!("高品質", "High"))]) {
                self.settings.render_quality = ["fast", "standard", "high"][idx].into();
                self.apply_quality();
                self.settings.save();
            }
        }) {
            self.settings.render_quality = def.render_quality.clone();
            self.apply_quality();
            self.settings.save();
        }
        ui.separator();
        if toggle_row(ui, t!("去色帶", "Deband"), t!("改善天空、暗部等漸層的條紋", "Reduces banding in skies and dark gradients"), &mut self.settings.deband, def.deband) {
            self.apply_quality();
            self.settings.save();
        }
    }

    fn row_interpolation(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut ip = self.settings.interpolation;
        let modified = ip != def.interpolation;
        if setting_row(ui, t!("畫面插幀(實驗性)", "Frame interpolation (experimental)"), t!("混合相鄰畫格以減少高更新率螢幕上的頓挫感", "Blend frames to reduce judder on high-refresh displays"), modified, |ui| {
            if toggle(ui, &mut ip, t!("開啟插幀", "Enable interpolation")).changed() {
                self.settings.interpolation = ip;
                self.apply_interpolation();
                self.settings.save();
            }
        }) {
            self.settings.interpolation = def.interpolation;
            self.apply_interpolation();
            self.settings.save();
        }
        if self.settings.interpolation {
            let mut hz = self.settings.display_hz;
            let auto_label = match self.detected_hz {
                Some(d) => tf!("自動({d:.2} Hz)", "Auto ({d:.2} Hz)"),
                None => t!("自動(60 Hz)", "Auto (60 Hz)").to_string(),
            };
            ui.separator();
            let modified = (hz - def.display_hz).abs() > 1e-4;
            if setting_row(ui, t!("螢幕更新率", "Refresh rate"), t!("自動偵測不正確時可以手動指定", "Set it manually if the detected value is wrong"), modified, |ui| {
                let shown = if hz == 0.0 { auto_label.clone() } else { format!("{hz} Hz") };
                ComboBox::from_id_salt("display_hz").selected_text(shown).width(170.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut hz, 0.0, auto_label);
                    for v in [60.0, 75.0, 90.0, 120.0, 144.0, 165.0, 240.0] {
                        ui.selectable_value(&mut hz, v, format!("{v} Hz"));
                    }
                });
            }) {
                hz = def.display_hz;
            }
            if (hz - self.settings.display_hz).abs() > 1e-6 {
                self.settings.display_hz = hz;
                self.apply_interpolation();
                self.settings.save();
            }
        }
    }

    fn row_audio_norm(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut idx = match self.settings.audio_norm.as_str() {
            "youtube" => 1,
            "night" => 2,
            _ => 0,
        };
        let modified = self.settings.audio_norm != def.audio_norm;
        if setting_row(ui, t!("音量平衡(防止爆音)", "Volume levelling"), t!("自動平衡不同影片之間的響度落差", "Normalize loudness across videos"), modified, |ui| {
            if segmented(ui, "seg_anorm", &mut idx, &[(0, t!("關閉", "Off")), (1, t!("YouTube 標準 (-14 LUFS)", "YouTube (-14 LUFS)")), (2, t!("夜間壓縮", "Night mode"))]) {
                self.settings.audio_norm = ["off", "youtube", "night"][idx].into();
                self.apply_af();
                self.settings.save();
            }
        }) {
            self.settings.audio_norm = def.audio_norm.clone();
            self.apply_af();
            self.settings.save();
        }
    }

    fn row_sub_basic(&mut self, ui: &mut egui::Ui, def: &Settings) {
        if toggle_row(
            ui,
            t!("簡體字幕自動轉成繁體", "Convert Simplified Chinese to Traditional"),
            t!("轉為台灣用語", "Uses Taiwanese vocabulary"),
            &mut self.settings.sub_s2twp,
            def.sub_s2twp,
        ) {
            self.settings.save();
        }
        ui.separator();
        if toggle_row(
            ui,
            t!("雙語字幕", "Bilingual subtitles"),
            t!("有原文時上排繁中、下排原文", "Chinese above, original below, when both exist"),
            &mut self.settings.sub_style.bilingual,
            def.sub_style.bilingual,
        ) {
            self.settings.save();
            self.update_bilingual();
        }
    }

    fn row_sub_tools(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui_kit::secondary_button(ui, t!("字幕字型與樣式…", "Subtitle style…")).clicked() {
                self.show_sub_style = true;
            }
            if ui_kit::secondary_button(ui, t!("字幕自動翻譯設定…", "Translation settings…")).clicked() {
                self.show_trans_settings = true;
            }
            if ui_kit::secondary_button(ui, t!("字幕時間同步調整…", "Subtitle timing…")).clicked() {
                self.sync.open = true;
            }
            if ui_kit::secondary_button(ui, t!("OpenSubtitles 線上搜尋…", "OpenSubtitles search…")).clicked() {
                self.open_subs_search();
            }
            if ui_kit::secondary_button(ui, t!("Bilibili 彈幕設定…", "Danmaku settings…")).clicked() {
                self.show_danmaku_settings = true;
            }
        });
    }

    fn row_stream_quality(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut sq = self.settings.stream_quality.clone();
        let modified = sq != def.stream_quality;
        if setting_row(ui, t!("預設串流畫質上限", "Max stream quality"), t!("開啟 YouTube 等網路影片時的目標解析度", "Target resolution for YouTube and online streams"), modified, |ui| {
            ComboBox::from_id_salt("cb_stream_q")
                .selected_text(crate::netstat::quality_label(&sq))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for (v, l) in [
                        ("best", t!("最佳", "Best")),
                        ("2160", "2160p (4K)"),
                        ("1440", "1440p"),
                        ("1080", "1080p"),
                        ("720", "720p"),
                        ("480", "480p"),
                        ("audio", t!("僅音訊", "Audio only")),
                    ] {
                        ui.selectable_value(&mut sq, v.to_string(), l);
                    }
                });
        }) {
            sq = def.stream_quality.clone();
        }
        if sq != self.settings.stream_quality {
            self.set_user_stream_quality(&sq);
        }
    }

    fn row_stream_auto_lower(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut on = self.settings.stream_auto_lower;
        let modified = on != def.stream_auto_lower;
        if setting_row(
            ui,
            t!("弱網時自動調整畫質", "Auto-adjust quality on slow networks"),
            t!("頻繁緩衝停頓時暫時降級畫質,網速恢復穩定後自動升回原設定", "Temporarily lower resolution when stalling and restore when stable"),
            modified,
            |ui| {
                if toggle(ui, &mut on, t!("自動調整畫質", "Auto-adjust quality")).changed() {
                    self.settings.stream_auto_lower = on;
                    if !on && self.net.quality_override.is_some() {
                        self.net.clear_override();
                        self.apply_stream_quality();
                    }
                    self.settings.save();
                }
            },
        ) {
            self.settings.stream_auto_lower = def.stream_auto_lower;
            self.settings.save();
        }
        if let Some(ovr) = self.net.quality_override.as_deref() {
            warn(ui, tf!("目前因網路不穩暫時改用 {}", "Temporarily using {} due to unstable network", crate::netstat::quality_label(ovr)));
        }
    }

    fn row_sponsor(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut en = self.settings.sponsor_enabled;
        let modified = en != def.sponsor_enabled || !self.settings.sponsor_modes.is_empty();
        if setting_row(ui, t!("SponsorBlock 略過贊助片段", "SponsorBlock segment skipping"), t!("自動略過或標示 YouTube / Bilibili 的工商、片頭與片尾", "Skip or mark sponsors, intros and outros"), modified, |ui| {
            if toggle(ui, &mut en, "SponsorBlock").changed() {
                self.settings.sponsor_enabled = en;
                self.settings.save();
                if let Some(p) = self.cur_path.clone() {
                    self.sponsor_load(&p);
                }
            }
        }) {
            self.settings.sponsor_enabled = def.sponsor_enabled;
            self.settings.sponsor_modes.clear();
            self.settings.save();
        }
    }

    fn row_on_top(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut idx = match self.settings.on_top.as_str() {
            "playing" => 1,
            "always" => 2,
            _ => 0,
        };
        let modified = self.settings.on_top != def.on_top;
        if setting_row(ui, t!("最上層顯示(視窗置頂)", "Always on top"), t!("播放時最上層:播放中置頂,暫停時自動恢復一般視窗", "Keep player above other windows"), modified, |ui| {
            if segmented(ui, "seg_ontop", &mut idx, &[(0, t!("不置頂", "Off")), (1, t!("播放時置頂", "While playing")), (2, t!("永遠置頂", "Always"))]) {
                self.settings.on_top = ["off", "playing", "always"][idx].into();
                self.settings.save();
            }
        }) {
            self.settings.on_top = def.on_top.clone();
            self.settings.save();
        }
    }

    // ---- 外觀頁可重設列(U6) --------------------------------------------------

    fn row_theme_mode(&mut self, ui: &mut egui::Ui) {
        let def = theme::Appearance::default();
        let modes = ["dark", "light", "system", "oled", "hc"];
        let mut idx = modes.iter().position(|&m| m == self.settings.appearance.theme).unwrap_or(0);
        let modified = self.settings.appearance.theme != def.theme;
        if setting_row(
            ui,
            t!("主題模式", "Theme mode"),
            t!("疊在影片上的覆蓋層一律維持深色半透明底,確保淺色主題也清晰可讀", "Video overlays always keep a dark translucent scrim for contrast"),
            modified,
            |ui| {
                if segmented(
                    ui,
                    "seg_theme_mode",
                    &mut idx,
                    &[
                        (0, t!("深色(預設)", "Dark")),
                        (1, t!("淺色", "Light")),
                        (2, t!("跟隨系統", "System")),
                        (3, "OLED"),
                        (4, t!("高對比", "High contrast")),
                    ],
                ) {
                    self.settings.appearance.theme = modes[idx].into();
                    self.settings.save();
                }
            },
        ) {
            self.settings.appearance.theme = def.theme;
            self.settings.save();
        }
    }

    fn row_accent(&mut self, ui: &mut egui::Ui) {
        let def = theme::Appearance::default();
        let is_dark = theme::theme(ui.ctx()).dark;
        let modified = self.settings.appearance.accent != def.accent;
        if setting_row(
            ui,
            t!("強調色", "Accent color"),
            t!("套用於播放主鍵、進度條與啟用標記;文字色依 WCAG 對比自動選黑或白", "Used for primary play button, seekbar and active indicators"),
            modified,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for a in ACCENTS {
                        let c = if is_dark { a.dark } else { a.light };
                        let col = Color32::from_rgb(c[0], c[1], c[2]);
                        let sel = self.settings.appearance.accent == a.id;
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 9.5, col);
                        if sel {
                            ui.painter().circle_stroke(r.center(), 11.0, Stroke::new(2.0, theme::palette(ui).text));
                        }
                        ui_kit::draw_focus_ring(ui, r, 12, &resp);
                        if resp.on_hover_text(a.label()).clicked() {
                            self.settings.appearance.accent = a.id.into();
                            self.settings.save();
                        }
                    }
                    ui.separator();
                    let mut rgb = self.settings.appearance.accent_custom;
                    if ui.color_edit_button_srgb(&mut rgb).on_hover_text(t!("自訂強調色", "Custom accent color")).changed() {
                        self.settings.appearance.accent = "custom".into();
                        self.settings.appearance.accent_custom = rgb;
                        self.settings_dirty = Some(Instant::now());
                    }
                });
            },
        ) {
            self.settings.appearance.accent = def.accent;
            self.settings.appearance.accent_custom = def.accent_custom;
            self.settings.save();
        }
    }

    fn row_radius(&mut self, ui: &mut egui::Ui) {
        let def = theme::Appearance::default();
        let codes = ["sharp", "sm", "md", "lg"];
        let mut idx = codes.iter().position(|&c| c == self.settings.appearance.radius).unwrap_or(2);
        let modified = self.settings.appearance.radius != def.radius;
        if setting_row(ui, t!("圓角", "Corner radius"), t!("按鈕、卡片與視窗的圓角大小", "Rounding of buttons, cards and windows"), modified, |ui| {
            if segmented(ui, "seg_radius", &mut idx, &[(0, t!("無", "Sharp")), (1, t!("小", "Small")), (2, t!("中(預設)", "Medium")), (3, t!("大", "Large"))]) {
                self.settings.appearance.radius = codes[idx].into();
                self.settings.save();
            }
        }) {
            self.settings.appearance.radius = def.radius;
            self.settings.save();
        }
        ui.separator();
        let mut op = (self.settings.appearance.bar_opacity * 100.0).round();
        if slider_row(
            ui,
            t!("覆蓋層不透明度", "Overlay opacity"),
            t!("疊在影片上的控制列與資訊列的背景濃度", "Background strength of bars shown over the video"),
            &mut op,
            (def.bar_opacity * 100.0).round(),
            60.0..=96.0,
            1.0,
            "%",
        ) {
            self.settings.appearance.bar_opacity = op / 100.0;
            self.settings_dirty = Some(Instant::now());
        }
    }

    fn row_font_and_scale(&mut self, ui: &mut egui::Ui, def_s: &Settings) {
        let def = theme::Appearance::default();
        if setting_row(ui, t!("介面字型", "UI font"), t!("選單、設定與播放清單使用的字型", "Used in menus, settings and the playlist"), !self.settings.appearance.ui_font.is_empty(), |ui| {
            let cur_f = if self.settings.appearance.ui_font.is_empty() {
                t!("(系統預設)", "(System default)").to_string()
            } else {
                self.settings.appearance.ui_font.clone()
            };
            let mut f_sel = self.settings.appearance.ui_font.clone();
            ComboBox::from_id_salt("cb_ui_font").selected_text(cur_f).width(ui.available_width().min(210.0)).height(300.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut f_sel, String::new(), t!("(系統預設)", "(System default)"));
                for f in crate::substyle::font_families() {
                    ui.selectable_value(&mut f_sel, f.clone(), f.as_str());
                }
            });
            if f_sel != self.settings.appearance.ui_font {
                self.settings.appearance.ui_font = f_sel;
                self.settings.save();
            }
        }) {
            self.settings.appearance.ui_font.clear();
            self.settings.save();
        }
        ui.separator();
        let sizes = ["sm", "md", "lg", "xl"];
        let mut s_idx = sizes.iter().position(|&c| c == self.settings.appearance.text_size).unwrap_or(1);
        if setting_row(ui, t!("文字大小", "Text size"), t!("只改變文字,按鈕大小不變", "Changes text only, not buttons"), self.settings.appearance.text_size != def.text_size, |ui| {
            if segmented(ui, "seg_text_sz", &mut s_idx, &[(0, t!("小", "Small")), (1, t!("標準", "Standard")), (2, t!("大", "Large")), (3, t!("特大", "Extra large"))]) {
                self.settings.appearance.text_size = sizes[s_idx].into();
                self.settings.save();
            }
        }) {
            self.settings.appearance.text_size = def.text_size;
            self.settings.save();
        }
        ui.separator();
        let modified = (self.settings.ui_scale - def_s.ui_scale).abs() > 1e-3 || !self.settings.ui_scale_is_auto();
        if setting_row(ui, t!("整體縮放", "UI scale"), t!("自動:依螢幕大小與系統 DPI 決定", "Auto: chosen from the screen size and system DPI"), modified, |ui| {
            ui.horizontal_wrapped(|ui| {
                let auto = self.settings.ui_scale_is_auto();
                if ui.selectable_label(auto, t!("自動", "Auto")).clicked() {
                    self.settings.ui_scale_auto = Some(true);
                    self.settings.save();
                }
                for v in [0.75f32, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0] {
                    let on = !auto && (self.settings.ui_scale - v).abs() < 1e-3;
                    if ui.selectable_label(on, format!("{:.0}%", v * 100.0)).clicked() {
                        self.settings.set_manual_ui_scale(v);
                        self.settings.save();
                    }
                }
            });
        }) {
            self.settings.ui_scale = def_s.ui_scale;
            self.settings.ui_scale_auto = None;
            self.settings.save();
        }
    }

    fn row_layout_dock(&mut self, ui: &mut egui::Ui) {
        let def = theme::Appearance::default();
        let pos_codes = ["right", "left", "float"];
        let mut p_idx = pos_codes.iter().position(|&c| c == self.settings.appearance.playlist_pos).unwrap_or(0);
        let mut is_ov = self.settings.appearance.window_bar == "overlay";
        let modified = self.settings.appearance.playlist_pos != def.playlist_pos
            || self.settings.appearance.window_bar != def.window_bar
            || self.settings.appearance.overlay_style != def.overlay_style
            || self.settings.appearance.top_bar != def.top_bar
            || self.settings.appearance.seekbar_style != def.seekbar_style
            || self.settings.appearance.seekbar_chapters != def.seekbar_chapters
            || self.settings.appearance.info_corner != def.info_corner;

        if setting_row(
            ui,
            t!("主畫面版面配置", "Main window layout"),
            t!("設定播放清單停靠方式、視窗控制列模式、進度條與資訊面板位置", "Configure playlist docking, window bar behavior, seekbar and info corner"),
            modified,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(t!("播放清單位置", "Playlist"));
                    if segmented(
                        ui,
                        "seg_pl_pos",
                        &mut p_idx,
                        &[
                            (0, t!("停靠右側(預設)", "Dock right")),
                            (1, t!("停靠左側", "Dock left")),
                            (2, t!("浮動視窗", "Floating")),
                        ],
                    ) {
                        self.settings.appearance.playlist_pos = pos_codes[p_idx].into();
                        self.settings.save();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(t!("視窗模式控制列", "Window bar"));
                    if segmented(
                        ui,
                        "seg_win_bar",
                        &mut is_ov,
                        &[
                            (false, t!("固定在影片下方(預設)", "Fixed below video")),
                            (true, t!("疊加並自動隱藏", "Overlay & autohide")),
                        ],
                    ) {
                        self.settings.appearance.window_bar = if is_ov { "overlay" } else { "fixed" }.into();
                        self.settings.save();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(t!("全螢幕 / 疊加控制列樣式", "Fullscreen / overlay bar style"));
                    let mut fl = self.settings.appearance.overlay_style == "float";
                    if segmented(ui, "seg_overlay_style", &mut fl, &[(false, t!("漸層(預設)", "Gradient")), (true, t!("懸浮面板", "Floating panel"))]) {
                        self.settings.appearance.overlay_style = if fl { "float" } else { "gradient" }.into();
                        self.settings.save();
                    }
                });
                ui.add_space(4.0);
                let mut tb = self.settings.appearance.top_bar;
                if ui.checkbox(&mut tb, t!("顯示頂部媒體資訊列(疊在影片上方,隨滑鼠閒置隱藏)", "Show top media info bar")).changed() {
                    self.settings.appearance.top_bar = tb;
                    self.settings.save();
                }
                ui.horizontal_wrapped(|ui| {
                    let mut bold = self.settings.appearance.seekbar_style == "bold";
                    if ui.checkbox(&mut bold, t!("加粗進度條軌道", "Thicker seekbar")).changed() {
                        self.settings.appearance.seekbar_style = if bold { "bold" } else { "thin" }.into();
                        self.settings.save();
                    }
                    let mut ch = self.settings.appearance.seekbar_chapters;
                    if ui.checkbox(&mut ch, t!("顯示進度條章節刻度", "Show chapter ticks")).changed() {
                        self.settings.appearance.seekbar_chapters = ch;
                        self.settings.save();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(t!("播放資訊角落 (Tab)", "Info overlay corner"));
                    let corners = ["tl", "tr", "bl", "br"];
                    let mut c_idx = corners.iter().position(|&c| c == self.settings.appearance.info_corner).unwrap_or(0);
                    if segmented(ui, "seg_info_corner", &mut c_idx, &[(0, t!("左上", "Top-left")), (1, t!("右上", "Top-right")), (2, t!("左下", "Bottom-left")), (3, t!("右下", "Bottom-right"))]) {
                        self.settings.appearance.info_corner = corners[c_idx].into();
                        self.settings.save();
                    }
                });
            },
        ) {
            self.settings.appearance.playlist_pos = def.playlist_pos;
            self.settings.appearance.window_bar = def.window_bar;
            self.settings.appearance.overlay_style = def.overlay_style;
            self.settings.appearance.top_bar = def.top_bar;
            self.settings.appearance.seekbar_style = def.seekbar_style;
            self.settings.appearance.seekbar_chapters = def.seekbar_chapters;
            self.settings.appearance.info_corner = def.info_corner;
            self.settings.save();
        }
    }

    // ---- 各分頁主體 ---------------------------------------------------------

    fn settings_play(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("基本播放行為", "Playback behavior")), |ui| {
            self.row_end_action(ui, &def);
            ui.separator();
            self.row_open_mode(ui, &def);
            ui.separator();
            self.row_chapter_osd(ui, &def);
            ui.separator();
            self.row_keep_awake(ui, &def);
            ui.separator();
            if toggle_row(
                ui,
                t!("保存清單時記憶上次播放位置", "Remember last playback position for saved playlists"),
                t!("保存的清單重新開啟後從上次的秒數接著播(若在清單個別開啟「記憶播放進度」,則只記已播曲目、一律從頭播放)", "Saved playlists resume from the last timestamp (playlists with per-list 'Remember progress' enabled only track played items and always start from 0:00)"),
                &mut self.settings.pl_history,
                def.pl_history,
            ) {
                self.settings.save();
                self.tabs_dirty = Some(Instant::now());
            }
            ui.separator();
            if toggle_row(
                ui,
                t!("新匯入的 YouTube 清單自動同步", "Auto-sync newly imported YouTube playlists"),
                t!("包含 YouTube Music;每個清單也可以在播放清單視窗上方單獨開關", "Includes YouTube Music; each playlist can also be switched in the playlist window"),
                &mut self.settings.yt_sync_default,
                def.yt_sync_default,
            ) {
                self.settings.save();
            }
        });
        ui.add_space(12.0);
        card(ui, Some(t!("滑鼠操作", "Mouse")), |ui| self.settings_mouse(ui, &def));
        ui.add_space(12.0);
        card(ui, Some(t!("音樂畫面與同步歌詞", "Music view & synced lyrics")), |ui| {
            if toggle_row(
                ui,
                t!("播放音樂時使用音樂畫面", "Music view for music files"),
                t!("顯示封面、歌曲資訊與歌詞", "Shows the cover, song info and lyrics"),
                &mut self.settings.audio_view,
                def.audio_view,
            ) {
                self.settings.save();
            }
            ui.separator();
            if toggle_row(
                ui,
                t!("YouTube Music 使用音樂畫面", "Music view for YouTube Music"),
                t!("YouTube Music 的網址也顯示封面與歌詞", "YouTube Music links also show the cover and lyrics"),
                &mut self.settings.ytmusic_view,
                def.ytmusic_view,
            ) {
                self.settings.save();
                self.redraw.store(true, Ordering::Release);
            }
            ui.separator();
            if toggle_row(
                ui,
                t!("左右邊距自動調整", "Automatic side margins"),
                t!("歌詞右邊距和封面左邊距相同,隨視窗大小縮放;關閉後可以自己設定", "The lyrics' right margin matches the cover's left margin and scales with the window; turn off to set it yourself"),
                &mut self.settings.audio_margin_auto,
                def.audio_margin_auto,
            ) {
                self.settings.save();
                self.redraw.store(true, Ordering::Release);
            }
            if !self.settings.audio_margin_auto {
                ui.separator();
                if slider_row(ui, t!("左右邊距", "Side margin"), t!("佔畫面寬度的比例", "Share of the window width"), &mut self.settings.audio_margin_pct, def.audio_margin_pct, 2.0..=25.0, 0.0, "%") {
                    self.settings_dirty = Some(Instant::now());
                    self.redraw.store(true, Ordering::Release);
                }
            }
            ui.separator();
            if toggle_row(
                ui,
                t!("自動線上找歌詞", "Find lyrics online automatically"),
                t!("沒有 .lrc 檔案時從下面的來源尋找", "Uses the sources below when there's no .lrc file"),
                &mut self.settings.lrclib_auto,
                def.lrclib_auto,
            ) {
                self.settings.save();
            }
            self.settings_lyric_sources(ui);
            self.settings_lyric_style(ui);
            self.settings_music_bg(ui);
        });
    }

    fn settings_video(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("解碼與渲染", "Decoding & rendering")), |ui| {
            self.row_hwdec(ui, &def);
            ui.separator();
            self.row_render_quality(ui, &def);
            ui.separator();
            self.row_upscaler(ui, &def);
            ui.separator();
            let mut cr = self.settings.compat_render;
            if setting_row(ui, t!("相容渲染模式", "Compatibility rendering"), t!("畫面出現破圖、黑畫面或花紋時開啟", "Turn on if the picture shows glitches or black frames"), cr != def.compat_render, |ui| {
                if toggle(ui, &mut cr, t!("相容渲染模式", "Compatibility rendering")).changed() {
                    self.settings.compat_render = cr;
                    let _ = self.mpv.set_str("gpu-dumb-mode", if cr { "yes" } else { "no" });
                    self.redraw.store(true, Ordering::Release);
                    self.settings.save();
                }
            }) {
                self.settings.compat_render = def.compat_render;
                let _ = self.mpv.set_str("gpu-dumb-mode", "no");
                self.settings.save();
            }
        });
        ui.add_space(12.0);
        card(ui, Some(t!("HDR、去交錯與插幀", "HDR, deinterlace & interpolation")), |ui| {
            self.video_opts_ui(ui);
            ui.separator();
            self.row_interpolation(ui, &def);
        });
        ui.add_space(12.0);
        card(ui, Some(t!("截圖", "Screenshots")), |ui| {
            self.screenshot_settings_ui(ui);
        });
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("音量與響度平衡", "Volume & loudness")), |ui| {
            self.render_searchable_item(ui, "default_volume", &def);
            ui.separator();
            self.row_audio_norm(ui, &def);
        });
        ui.add_space(12.0);
        card(ui, Some(t!("等化器與輸出裝置", "Equalizer & output device")), |ui| {
            self.audio_settings_ui(ui);
        });
    }

    fn settings_subtitles(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("字幕顯示與轉換", "Subtitles & conversion")), |ui| {
            self.row_sub_basic(ui, &def);
            ui.separator();
            let mut tr_auto = self.settings.translate_auto;
            if setting_row(
                ui,
                t!("自動翻譯外語字幕", "Auto-translate foreign subtitles"),
                t!("影片沒有中文字幕時,自動把英/日/韓字幕翻譯成繁體中文", "Automatically translate EN/JA/KO subtitles when no Chinese track exists"),
                tr_auto != def.translate_auto,
                |ui| {
                    if toggle(ui, &mut tr_auto, t!("自動翻譯外語字幕", "Auto-translate")).changed() {
                        self.settings.translate_auto = tr_auto;
                        self.settings.save();
                    }
                },
            ) {
                self.settings.translate_auto = def.translate_auto;
                self.settings.save();
            }
        });
        ui.add_space(12.0);
        card(ui, Some(t!("樣式、同步、線上字幕與彈幕", "Style, timing, online search & danmaku")), |ui| {
            note(ui, t!("點選下方按鈕開啟對應的即時調整面板:", "Open dedicated panels for live subtitle adjustments:"));
            self.row_sub_tools(ui);
        });
    }

    fn settings_network(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("串流畫質與弱網保護", "Stream quality & network resilience")), |ui| {
            self.row_stream_quality(ui, &def);
            ui.separator();
            self.row_stream_auto_lower(ui, &def);
            ui.separator();
            let mut am_idx = match self.settings.av1_mode.as_str() {
                "avoid" => 1,
                "allow" => 2,
                _ => 0,
            };
            if setting_row(ui, t!("串流 AV1 編碼策略", "AV1 stream codec"), t!("顯示卡不支援硬體解碼 AV1 時自動避開以節省電力", "Avoid AV1 when GPU lacks hardware decode"), self.settings.av1_mode != def.av1_mode, |ui| {
                if segmented(ui, "seg_av1", &mut am_idx, &[(0, t!("自動", "Auto")), (1, t!("一律避開", "Always avoid")), (2, t!("不避開", "Allow"))]) {
                    let am = ["auto", "avoid", "allow"][am_idx];
                    self.settings.av1_mode = am.into();
                    self.settings.avoid_av1 = am == "avoid";
                    self.apply_stream_quality();
                    self.settings.save();
                }
            }) {
                self.settings.av1_mode = def.av1_mode.clone();
                self.settings.avoid_av1 = false;
                self.apply_stream_quality();
                self.settings.save();
            }
        });
        ui.add_space(12.0);
        card(ui, Some(t!("SponsorBlock 略過片段", "SponsorBlock")), |ui| {
            self.row_sponsor(ui, &def);
            if self.settings.sponsor_enabled {
                egui::Grid::new("sponsor_modes_grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    for c in crate::sponsor::CATS {
                        let (r, g, b) = c.color;
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                            ui.label(c.name());
                        });
                        let modes = crate::sponsor::modes(c.key);
                        let cur = self.sponsor_mode(c.key).to_string();
                        let mut sel = cur.clone();
                        let text = modes.iter().find(|(m, _)| *m == cur).map(|(_, l)| crate::i18n::tr(l)).unwrap_or("");
                        ComboBox::from_id_salt(("sponsor_mode", c.key)).selected_text(text).width(170.0).show_ui(ui, |ui| {
                            for (m, l) in modes {
                                ui.selectable_value(&mut sel, m.to_string(), crate::i18n::tr(l));
                            }
                        });
                        if sel != cur {
                            if sel == c.default_mode {
                                self.settings.sponsor_modes.remove(c.key);
                            } else {
                                self.settings.sponsor_modes.insert(c.key.to_string(), sel);
                            }
                            self.settings.save();
                        }
                        ui.end_row();
                    }
                });
            }
        });
        ui.add_space(12.0);
        card(ui, Some(t!("網站登入狀態 (Cookies)", "Site sign-in (Cookies)")), |ui| {
            let (mut bm, mut bf) = (self.settings.bili_cookies.clone(), self.settings.bili_cookies_file.clone());
            if cookie_row(ui, "bili", t!("Bilibili 登入", "Bilibili sign-in"), t!("1080p 以上畫質與 CC 字幕需要登入", "Needed for 1080p+ and CC subtitles"), t!("不使用(最高 720p)", "Don't use (720p max)"), &mut bm, &mut bf) {
                self.settings.bili_cookies = bm;
                self.settings.bili_cookies_file = bf;
                self.bili_cookie_failed = false;
                self.settings.save();
            }
            ui.separator();
            let (mut ym, mut yf) = (self.settings.yt_cookies.clone(), self.settings.yt_cookies_file.clone());
            if cookie_row(ui, "yt", t!("YouTube 登入", "YouTube sign-in"), t!("遇到機器人驗證時使用", "Use it when YouTube asks to confirm you're not a bot"), t!("不使用", "Don't use"), &mut ym, &mut yf) {
                self.settings.yt_cookies = ym;
                self.settings.yt_cookies_file = yf;
                self.yt_cookie_failed = false;
                self.settings.save();
                self.cancel_prefetch();
            }
            if self.settings.yt_cookies != "off" {
                warn(ui, t!("建議使用次要帳號登入,避免主帳號因 yt-dlp 頻繁讀取被標記。", "Use a secondary account so your main account isn't flagged."));
            }
        });
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui) {
        let def_s = Settings::default();
        card(ui, Some(t!("主題與顏色", "Theme & colors")), |ui| {
            self.row_theme_mode(ui);
            ui.separator();
            self.row_accent(ui);
            ui.separator();
            self.row_radius(ui);
        });
        ui.add_space(12.0);
        card(ui, Some(t!("字型與縮放", "Font & scaling")), |ui| {
            self.row_font_and_scale(ui, &def_s);
        });
        ui.add_space(12.0);
        card(ui, Some(t!("版面配置", "Layout")), |ui| {
            self.row_layout_dock(ui);
        });
        ui.add_space(12.0);
        self.settings_bar_editor_card(ui);
        ui.add_space(12.0);

        // 匯出 / 匯入 JSON 與重設所有外觀
        card(ui, Some(t!("備份與重設外觀", "Backup & reset appearance")), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui_kit::secondary_button(ui, t!("匯出外觀設定 JSON…", "Export appearance JSON…")).clicked() {
                    self.export_appearance_dialog();
                }
                if ui_kit::secondary_button(ui, t!("匯入外觀設定 JSON…", "Import appearance JSON…")).clicked() {
                    self.import_appearance_dialog();
                }
                if ui_kit::danger_button(ui, t!("重設所有外觀設定…", "Reset all appearance…")).clicked() {
                    self.confirm_reset_appearance = true;
                }
            });
        });
    }

    /// 操作面板按鈕編輯器(U6:顯示/隱藏、拖曳與上下排序、換區、按鈕大小、自動隱藏延遲、預設組合、即時預覽)
    fn settings_bar_editor_card(&mut self, ui: &mut egui::Ui) {
        let def = theme::Appearance::default();
        let th = theme::theme(ui.ctx());
        let pal = th.palette;

        card(ui, Some(t!("操作面板按鈕編輯器", "Control bar editor")), |ui| {
            // 1. 預設組合 + 按鈕大小 + 自動隱藏延遲
            let presets = ["minimal", "standard", "full"];
            let mut pr_idx = presets.iter().position(|&p| p == self.settings.appearance.bar_preset).unwrap_or(99);
            if setting_row(
                ui,
                t!("預設組合", "Preset"),
                t!("也可以在下方逐項勾選與拖曳排序,控制列即時更新", "Or pick and drag items below; the bar updates live"),
                self.settings.appearance.bar_preset != def.bar_preset,
                |ui| {
                    if segmented(ui, "seg_bar_preset", &mut pr_idx, &[(0, t!("精簡", "Minimal")), (1, t!("標準", "Standard")), (2, t!("完整", "Full"))]) {
                        let code = presets[pr_idx];
                        self.settings.appearance.bar_preset = code.into();
                        self.settings.appearance.bar_items = theme::bar_preset_entries(code);
                        self.settings.save();
                    }
                },
            ) {
                self.settings.appearance.bar_preset = def.bar_preset;
                self.settings.appearance.bar_items = def.bar_items;
                self.settings.save();
            }
            ui.separator();
            let szs = ["sm", "md", "lg"];
            let mut b_idx = szs.iter().position(|&s| s == self.settings.appearance.button_size).unwrap_or(1);
            if setting_row(ui, t!("按鈕大小", "Button size"), t!("控制列按鈕:32 / 36 / 44 px", "Control bar buttons: 32 / 36 / 44 px"), self.settings.appearance.button_size != def.button_size, |ui| {
                if segmented(ui, "seg_btn_sz", &mut b_idx, &[(0, t!("小", "Small")), (1, t!("中", "Medium")), (2, t!("大", "Large"))]) {
                    self.settings.appearance.button_size = szs[b_idx].into();
                    self.settings.save();
                }
            }) {
                self.settings.appearance.button_size = def.button_size;
                self.settings.save();
            }
            ui.separator();
            let mut hide = self.settings.appearance.autohide_secs != 0.0;
            if toggle_row(ui, t!("自動隱藏疊加的控制列", "Autohide the overlay bar"), t!("滑鼠不動時收起疊在影片上的控制列", "Hides the bar over the video when the mouse is idle"), &mut hide, true) {
                self.settings.appearance.autohide_secs = if hide { def.autohide_secs } else { 0.0 };
                self.settings.save();
            }
            if hide {
                ui.separator();
                let mut secs = self.settings.appearance.autohide_secs;
                if slider_row(ui, t!("自動隱藏延遲", "Autohide delay"), "", &mut secs, def.autohide_secs, 1.0..=10.0, 0.5, " s") {
                    self.settings.appearance.autohide_secs = secs;
                    self.settings_dirty = Some(Instant::now());
                }
            }

            ui.separator();

            // 2. 即時預覽列
            ui.label(RichText::new(t!("即時預覽", "Live preview")).size(th.type_scale[0]).color(pal.text_weak));
            Frame::new()
                .fill(pal.overlay_scrim)
                .corner_radius(CornerRadius::same(th.radius.md))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let w_est = crate::controls::BarWidths::for_hit(th.button_hit, th.play_hit, false, true);
                    let plan = crate::controls::layout_bar(&self.settings.appearance.bar_items, ui.available_width(), &w_est);
                    ui.horizontal_wrapped(|ui| {
                        for it in &plan.left {
                            ui.label(RichText::new(format!("[{}]", it.label())).size(th.type_scale[0]).color(pal.overlay_text));
                        }
                        ui.label(RichText::new("|").color(pal.overlay_text_weak));
                        for it in &plan.center {
                            ui.label(RichText::new(it.label()).size(th.type_scale[0]).color(pal.accent));
                        }
                        ui.label(RichText::new("|").color(pal.overlay_text_weak));
                        for it in &plan.right {
                            ui.label(RichText::new(format!("[{}]", it.label())).size(th.type_scale[0]).color(pal.overlay_text));
                        }
                        if !plan.overflow.is_empty() {
                            ui.label(RichText::new(tf!("⋯(+{} 收合)", "⋯(+{} in More)", plan.overflow.len())).size(th.type_scale[0]).color(pal.warning));
                        }
                    });
                });

            ui.add_space(6.0);
            note(ui, t!("可拖曳左側六點把手調整按鈕順序,或切換按鈕所在區域(左區 / 中區 / 右區):", "Drag the six-dot handle on the left to reorder controls or change their bar zone:"));

            // 3. 可拖曳排序的按鈕清單
            let mut move_op: Option<(usize, usize)> = None;
            let mut changed = false;
            let len = self.settings.appearance.bar_items.len();

            for (idx, item_mut) in self.settings.appearance.bar_items.iter_mut().enumerate() {
                let entry = item_mut.clone();
                let item_id = Id::unique(("bar_editor_dnd", entry.item as u8));
                let (_, dropped) = ui.dnd_drop_zone::<usize, ()>(Frame::NONE, |ui| {
                    Frame::new()
                        .fill(pal.surface_alt)
                        .corner_radius(CornerRadius::same(th.radius.sm))
                        .inner_margin(Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.dnd_drag_source(item_id, idx, |ui| {
                                    let (hr, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                                    ui_kit::paint_icon(ui.painter(), hr, Icon::DragHandle, pal.text_weak);
                                });
                                let mut vis = entry.visible;
                                let lock_vis = entry.item == ControlItem::PlayPause;
                                if ui.add_enabled(!lock_vis, egui::Checkbox::new(&mut vis, entry.item.label())).changed() {
                                    item_mut.visible = vis;
                                    changed = true;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.add_enabled(idx + 1 < len, Button::new("↓").small()).on_hover_text(t!("下移", "Move down")).clicked() {
                                        move_op = Some((idx, idx + 1));
                                    }
                                    if ui.add_enabled(idx > 0, Button::new("↑").small()).on_hover_text(t!("上移", "Move up")).clicked() {
                                        move_op = Some((idx, idx - 1));
                                    }
                                    let mut z = entry.zone;
                                    for (zv, zlbl) in [(BarZone::Right, t!("右", "R")), (BarZone::Center, t!("中", "C")), (BarZone::Left, t!("左", "L"))] {
                                        if ui.selectable_label(z == zv, zlbl).clicked() && z != zv {
                                            z = zv;
                                            item_mut.zone = z;
                                            changed = true;
                                        }
                                    }
                                });
                            });
                        });
                });
                if let Some(from_idx) = dropped {
                    if *from_idx != idx {
                        move_op = Some((*from_idx, idx));
                    }
                }
            }

            if let Some((from, to)) = move_op {
                if from < len && to < len {
                    let e = self.settings.appearance.bar_items.remove(from);
                    self.settings.appearance.bar_items.insert(to, e);
                    changed = true;
                }
            }
            if changed {
                self.settings.appearance.bar_preset = "custom".into();
                self.settings.save();
            }
        });
    }

    pub(crate) fn export_appearance_to_path(&mut self, path: &Path) -> Result<(), String> {
        let json = crate::store::export_appearance_json(&self.settings.appearance, self.settings.ui_scale)?;
        std::fs::write(path, json).map_err(|e| tf!("無法寫入檔案:{e}", "Couldn't write file: {e}"))
    }

    pub(crate) fn import_appearance_from_path(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| tf!("無法讀取檔案:{e}", "Couldn't read file: {e}"))?;
        let (app, sc) = crate::store::import_appearance_json(&text)?;
        self.settings.appearance = app;
        if let Some(s) = sc {
            self.settings.set_manual_ui_scale(s);
        }
        self.settings.save();
        Ok(())
    }

    fn export_appearance_dialog(&mut self) {
        #[cfg(windows)]
        if let Some(path) = rfd::FileDialog::new().set_file_name("simpleplayer-appearance.json").add_filter("JSON", &["json"]).save_file() {
            match self.export_appearance_to_path(&path) {
                Ok(()) => self.osd(t!("已匯出外觀設定", "Appearance settings exported")),
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn import_appearance_dialog(&mut self) {
        #[cfg(windows)]
        if let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
            match self.import_appearance_from_path(&path) {
                Ok(()) => self.osd(t!("已匯入並套用外觀設定", "Appearance settings imported")),
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn settings_advanced(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        card(ui, Some(t!("播放器更新", "Player updates")), |ui| self.settings_app_update(ui, &Settings::default()));
        ui.add_space(12.0);
        card(ui, Some(t!("視窗與系統整合", "Window & system integration")), |ui| {
            let mut lang = self.settings.lang.clone();
            if setting_row(ui, "語言 / Language", t!("介面顯示語言(切換後立即生效)", "Display language"), lang != def.lang, |ui| {
                let mut idx = crate::i18n::LANGS.iter().position(|(v, _)| *v == lang).unwrap_or(0);
                if segmented(ui, "seg_lang", &mut idx, &[0, 1, 2].map(|i| (i, crate::i18n::LANGS[i].1))) {
                    lang = crate::i18n::LANGS[idx].0.to_string();
                }
            }) {
                lang = def.lang.clone();
            }
            if lang != self.settings.lang {
                self.settings.lang = lang;
                crate::i18n::apply(&self.settings.lang);
                self.settings.save();
            }
            ui.separator();
            self.row_on_top(ui, &def);
            ui.separator();
            if toggle_row(ui, t!("全螢幕轉場動畫", "Fullscreen transition"), t!("進入與離開全螢幕時平滑縮放", "Smoothly resizes when entering or leaving fullscreen"), &mut self.settings.fs_animation, def.fs_animation) {
                self.settings.save();
            }
            ui.separator();
            if toggle_row(ui, t!("Windows 系統媒體控制", "System media controls"), t!("媒體鍵、音量浮動視窗與鎖定畫面可以控制播放", "Control playback from media keys, the volume flyout and the lock screen"), &mut self.settings.media_controls, def.media_controls) {
                self.settings.save();
            }
            ui.separator();
            if toggle_row(ui, t!("工作列圖示顯示播放進度", "Playback progress on the taskbar"), "", &mut self.settings.taskbar_progress, def.taskbar_progress) {
                self.settings.save();
            }
        });

        ui.add_space(12.0);
        card(ui, Some(t!("繪圖後端(需重新啟動生效)", "Rendering backend (restart required)")), |ui| {
            let mut rb = self.settings.render_backend.clone();
            let mut gl = rb == "opengl";
            if setting_row(ui, t!("繪圖後端", "Rendering backend"), t!("建議使用 Direct3D 11(ANGLE)", "Direct3D 11 (ANGLE) is recommended"), rb != def.render_backend, |ui| {
                if segmented(ui, "seg_backend", &mut gl, &[(false, "Direct3D 11"), (true, "OpenGL")]) {
                    rb = if gl { "opengl" } else { "d3d11" }.into();
                }
            }) {
                rb = def.render_backend.clone();
            }
            if rb != self.settings.render_backend {
                self.settings.render_backend = rb;
                self.settings.save();
            }
            let now = if self.is_angle {
                "Direct3D 11(ANGLE)"
            } else if self.gl_version.starts_with("OpenGL ES") {
                "OpenGL ES"
            } else {
                "OpenGL"
            };
            note(ui, tf!("目前:{now}\n{}", "Current: {now}\n{}", self.gl_renderer));
            let want_angle = self.settings.render_backend == "d3d11";
            if want_angle && !self.is_angle && cfg!(windows) && !angle_available_cached() {
                warn(ui, t!("找不到 libEGL.dll / libGLESv2.dll(ANGLE),請重新執行 build.bat 下載。", "ANGLE DLLs not found; run build.bat again."));
            } else if gfxplan::used_adapter_fallback() {
                warn(ui, t!("預設的顯示卡無法使用,這次啟動改用上面這張。重新開機通常可以恢復。", "The default GPU isn't available, so the one above is used this time. Restarting the computer usually fixes it."));
            } else if want_angle && !self.is_angle && gfxplan::gpu_vendor(&self.gl_renderer) == gfxplan::GpuVendor::Nvidia {
                note(ui, t!("NVIDIA 顯示卡會自動使用 OpenGL:NVDEC 可以直通,也避免 Direct3D 11(ANGLE)花屏。", "NVIDIA GPUs use OpenGL automatically: NVDEC works without copying, and it avoids corrupted video with Direct3D 11 (ANGLE)."));
            } else if want_angle != self.is_angle {
                warn(ui, t!("變更繪圖後端需要重新啟動播放器才會生效。", "Restart required to switch rendering backend."));
                if ui_kit::primary_button(ui, t!("立即重新啟動以套用", "Restart now to apply")).clicked() {
                    let ctx = ui.ctx().clone();
                    self.restart_app(&ctx);
                }
            }
        });

        ui.add_space(12.0);
        card(ui, Some(t!("擴充功能與維護", "Extensions & maintenance")), |ui| {
            self.mpv_update_ui(ui);
            if cfg!(windows) {
                ui.separator();
                ui.label(RichText::new(t!("瀏覽器擴充功能", "Browser extension")).strong());
                let reg = native_host_is_registered_cached();
                note(ui, if reg { t!("狀態:已啟用", "Status: enabled") } else { t!("狀態:尚未啟用", "Status: not enabled") });
                ui.horizontal_wrapped(|ui| {
                    let label = if reg { t!("重新註冊連結", "Re-register link") } else { t!("啟用瀏覽器擴充功能連結", "Enable browser extension link") };
                    if ui_kit::secondary_button(ui, label).clicked() {
                        match crate::native_host::register() {
                            Ok(_) => self.osd(t!("已啟用瀏覽器擴充功能連結", "Browser extension link enabled")),
                            Err(e) => self.error = Some(e),
                        }
                        invalidate_native_host_reg_cache();
                    }
                    if reg && ui_kit::secondary_button(ui, t!("停用連結", "Disable link")).clicked() {
                        let _ = crate::native_host::unregister();
                        invalidate_native_host_reg_cache();
                        self.osd(t!("已停用瀏覽器擴充功能連結", "Browser extension link disabled"));
                    }
                    if let Some(dir) = extension_dir_cached() {
                        if ui_kit::secondary_button(ui, t!("開啟擴充功能資料夾", "Open extension folder")).clicked() {
                            crate::native_host::open_folder(dir);
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if self.ytdlp.is_some() && ui_kit::secondary_button(ui, t!("更新 yt-dlp", "Update yt-dlp")).clicked() {
                    let ctx = ui.ctx().clone();
                    self.update_ytdlp(&ctx);
                }
                if cfg!(windows) && ui_kit::secondary_button(ui, t!("設為預設播放器…", "Set as default player…")).clicked() {
                    self.make_default();
                }
                if ui_kit::secondary_button(ui, t!("清除續播記錄", "Clear resume history")).clicked() {
                    self.resume.clear();
                    self.forget_last_list();
                    self.osd(t!("已清除續播記錄", "Resume history cleared"));
                }
            });
        });
    }

    /// 歌詞來源:勾選與順序(排在前面的優先)
    fn settings_lyric_sources(&mut self, ui: &mut egui::Ui) {
        use crate::lyrics::Source;
        ui.separator();
        ui.label(t!("歌詞來源(排在前面的優先):", "Lyrics sources (first = preferred):"));
        let enabled = crate::lyrics::sources_from(&self.settings.lyr_sources);
        let mut order = enabled.clone();
        order.extend(Source::ALL.iter().filter(|s| !enabled.contains(s)));
        let mut new_enabled = enabled.clone();
        let mut changed = false;
        for src in &order {
            ui.horizontal_wrapped(|ui| {
                let mut on = enabled.contains(src);
                let label = match src {
                    Source::BetterLyrics => format!("{}  {}", src.name(), t!("(TTML 逐字同步 / Unison)", "(TTML word-synced / Unison)")),
                    Source::Lrclib => format!("{}  (lrclib.net)", src.name()),
                    _ => format!("{}  {}", src.name(), t!("(非官方介面)", "(unofficial API)")),
                };
                if ui.checkbox(&mut on, label).changed() {
                    if on {
                        new_enabled.push(*src);
                    } else {
                        new_enabled.retain(|s| s != src);
                    }
                    changed = true;
                }
                let pos = new_enabled.iter().position(|s| s == src);
                if let Some(p) = pos.filter(|_| on) {
                    if ui.add_enabled(p > 0, egui::Button::new("↑").small()).clicked() {
                        new_enabled.swap(p, p - 1);
                        changed = true;
                    }
                }
            });
        }
        if changed {
            self.settings.lyr_sources = new_enabled.iter().map(|s| s.id().to_string()).collect();
            self.settings.save();
        }
        ui.separator();
        if toggle_row(ui, t!("簡體歌詞轉成繁體顯示", "Show Simplified Chinese lyrics in Traditional"), "", &mut self.settings.lyr_to_trad, Settings::default().lyr_to_trad) {
            self.settings.save();
        }
        // Better Lyrics 進階設定(選填:自訂 API 位址與 API 金鑰)
        if enabled.contains(&Source::BetterLyrics) {
            ui.add_space(4.0);
            egui::CollapsingHeader::new(t!("Better Lyrics API 設定(選填)", "Better Lyrics API settings (optional)"))
                .default_open(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(t!("API 位址", "API URL"));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.settings.bl_api_url)
                                .desired_width(240.0)
                                .hint_text(crate::lyrics::betterlyrics::DEFAULT_API_BASE),
                        );
                        if r.changed() {
                            self.settings_dirty = Some(Instant::now());
                            self.sync_better_lyrics_config();
                        }
                    });
                    ui.horizontal(|ui| {
                        let has_key = !self.settings.bl_api_key.is_empty();
                        ui.label(t!("API 金鑰", "API key"));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.audio.bl_key_input)
                                .password(true)
                                .desired_width(180.0)
                                .hint_text(if has_key { t!("(已加密保存)", "(saved & encrypted)") } else { t!("未快取歌曲才需要", "Only for uncached songs") }),
                        );
                        if ui.small_button(t!("儲存", "Save")).clicked() {
                            if let Some(sealed) = crate::translate::seal_secret(&self.audio.bl_key_input) {
                                self.settings.bl_api_key = sealed;
                                self.audio.bl_key_input.clear();
                                self.settings.save();
                                self.sync_better_lyrics_config();
                                self.osd(t!("已保存 Better Lyrics API 金鑰", "Saved Better Lyrics API key"));
                            } else {
                                self.osd(t!("API 金鑰格式不正確", "Invalid API key format"));
                            }
                        }
                        if has_key && ui.small_button(t!("清除", "Clear")).clicked() {
                            self.settings.bl_api_key.clear();
                            self.settings.save();
                            self.sync_better_lyrics_config();
                            self.osd(t!("已清除 Better Lyrics API 金鑰", "Cleared Better Lyrics API key"));
                        }
                    });
                    crate::ui_kit::note(
                        ui,
                        t!(
                            "預設會查詢 Unison 社群詞庫與 lyrics-api.boidu.dev(已快取歌曲免金鑰)。若有自架 better-lyrics/api 或官方金鑰可填於此;使用金鑰時位址必須是 https://(本機除外)。",
                            "Queries Unison and lyrics-api.boidu.dev by default (cached songs need no key). Optional for self-hosted servers or uncached songs; with a key, the URL must be https:// (except on this computer)."
                        ),
                    );
                });
        }
    }

    /// 歌詞外觀
    fn settings_lyric_style(&mut self, ui: &mut egui::Ui) {
        let pal = theme::palette(ui);
        let def = Settings::default();
        ui.add_space(8.0);
        section(ui, t!("歌詞外觀", "Lyrics appearance"));
        let mut dirty = false;
        let s = &mut self.settings;
        dirty |= slider_row(ui, t!("字級", "Size"), "", &mut s.lyr_size, def.lyr_size, 10.0..=48.0, 1.0, " px");
        dirty |= slider_row(ui, t!("目前這句放大", "Current line scale"), "", &mut s.lyr_scale, def.lyr_scale, 1.0..=2.0, 0.05, "×");
        if setting_row(ui, t!("動畫", "Animation"), "", s.lyr_anim != def.lyr_anim, |ui| {
            ComboBox::from_id_salt("lyr_anim").selected_text(lyr_anim_label(&s.lyr_anim)).width(150.0).show_ui(ui, |ui| {
                for v in ["none", "smooth", "fade", "zoom", "glow"] {
                    dirty |= ui.selectable_value(&mut s.lyr_anim, v.to_string(), lyr_anim_label(v)).changed();
                }
            });
        }) {
            s.lyr_anim = def.lyr_anim.clone();
            dirty = true;
        }
        let mut center = s.lyr_align == "center";
        if setting_row(ui, t!("對齊", "Alignment"), "", s.lyr_align != def.lyr_align, |ui| {
            if segmented(ui, "seg_lyr_align", &mut center, &[(false, t!("靠左", "Left")), (true, t!("置中", "Center"))]) {
                s.lyr_align = if center { "center" } else { "left" }.into();
                dirty = true;
            }
        }) {
            s.lyr_align = def.lyr_align.clone();
            dirty = true;
        }
        if setting_row(ui, t!("歌詞字型", "Lyrics font"), "", s.lyr_font != def.lyr_font, |ui| {
            let cur = if s.lyr_font.is_empty() { t!("(預設)", "(default)").to_string() } else { s.lyr_font.clone() };
            ComboBox::from_id_salt("lyr_font").selected_text(cur).width(ui.available_width().min(210.0)).height(320.0).show_ui(ui, |ui| {
                dirty |= ui.selectable_value(&mut s.lyr_font, String::new(), t!("(預設)", "(default)")).changed();
                for f in crate::substyle::font_families() {
                    dirty |= ui.selectable_value(&mut s.lyr_font, f.clone(), f.as_str()).changed();
                }
            });
        }) {
            s.lyr_font = def.lyr_font.clone();
            dirty = true;
        }
        if setting_row(ui, t!("目前這句的顏色", "Current line color"), "", s.lyr_color != def.lyr_color, |ui| {
            dirty |= ui.color_edit_button_srgb(&mut s.lyr_color).changed();
        }) {
            s.lyr_color = def.lyr_color;
            dirty = true;
        }
        dirty |= toggle_row(ui, t!("顯示翻譯", "Show translation"), t!("歌詞有附翻譯時顯示", "When the lyrics include one"), &mut s.lyr_translation, def.lyr_translation);
        dirty |= toggle_row(ui, t!("自動翻譯外語歌詞", "Auto-translate foreign lyrics"), t!("沒有附翻譯時翻譯成繁體中文", "Into Traditional Chinese when no translation is included"), &mut s.lyr_auto_translate, def.lyr_auto_translate);
        dirty |= toggle_row(ui, t!("顯示羅馬拼音", "Show romanization"), t!("日文、韓文或 TTML 歌詞", "Japanese, Korean or TTML lyrics"), &mut s.lyr_romanize, def.lyr_romanize);
        dirty |= toggle_row(ui, t!("長句換行", "Wrap long lines"), "", &mut s.lyr_wrap, def.lyr_wrap);
        let family = if self.lyr_font_loaded.is_some() { egui::FontFamily::Name("lyrics".into()) } else { egui::FontFamily::Proportional };
        let [r, g, b] = self.settings.lyr_color;
        let (desired, _) = ui.allocate_exact_size(egui::Vec2::new(ui.available_width().min(420.0), self.settings.lyr_size * self.settings.lyr_scale * 2.6 + 16.0), egui::Sense::hover());
        let p = ui.painter_at(desired);
        p.rect_filled(desired, 6.0, pal.overlay_scrim);
        let (x, al) = if self.settings.lyr_align == "center" { (desired.center().x, Align2::CENTER_TOP) } else { (desired.min.x + 10.0, Align2::LEFT_TOP) };
        // 預覽字級量化至 0.5pt,避免拖曳滑桿時產生大量不同字級撐大字型圖集
        let big = (self.settings.lyr_size * self.settings.lyr_scale * 2.0).round() * 0.5;
        let base_q = (self.settings.lyr_size * 2.0).round() * 0.5;
        p.text(Pos2::new(x, desired.min.y + 8.0), al, t!("塞納河畔 左岸的咖啡  Hello", "We're no strangers to love  你好"), egui::FontId::new(big, family.clone()), Color32::from_rgb(r, g, b));
        p.text(Pos2::new(x, desired.min.y + 14.0 + big * 1.3), al, t!("下一句歌詞", "The next line"), egui::FontId::new(base_q, family), pal.overlay_text_weak);
        if dirty {
            self.settings_dirty = Some(Instant::now());
            self.redraw.store(true, Ordering::Release);
        }
    }

    /// 音樂畫面的動態背景
    fn settings_music_bg(&mut self, ui: &mut egui::Ui) {
        let def = Settings::default();
        ui.add_space(8.0);
        section(ui, t!("音樂畫面的背景", "Music view background"));
        let mut dirty = false;
        let old_meter = crate::musicbg::wants_meter(&self.settings);
        let s = &mut self.settings;
        if setting_row(ui, t!("效果", "Effect"), "", s.mbg_effect != def.mbg_effect, |ui| {
            let label = |v: &str| crate::musicbg::EFFECTS.iter().find(|e| e.0 == v).map(|e| if crate::i18n::en() { e.2 } else { e.1 }).unwrap_or("?");
            ComboBox::from_id_salt("mbg_effect").selected_text(label(&s.mbg_effect)).width(170.0).show_ui(ui, |ui| {
                for (v, _, _) in crate::musicbg::EFFECTS {
                    dirty |= ui.selectable_value(&mut s.mbg_effect, v.to_string(), label(v)).changed();
                }
            });
        }) {
            s.mbg_effect = def.mbg_effect.clone();
            dirty = true;
        }
        ui.add_enabled_ui(s.mbg_effect != "off", |ui| {
            let codes = ["cover", "accent", "custom"];
            let mut idx = codes.iter().position(|c| *c == s.mbg_color).unwrap_or(0);
            if setting_row(ui, t!("顏色", "Colors"), "", s.mbg_color != def.mbg_color, |ui| {
                ui.horizontal(|ui| {
                    if s.mbg_color == "custom" {
                        dirty |= ui.color_edit_button_srgb(&mut s.mbg_custom).changed();
                    }
                    if segmented(ui, "seg_mbg_color", &mut idx, &[(0, t!("取自封面", "From cover")), (1, t!("歌詞顏色", "Lyrics color")), (2, t!("自訂", "Custom"))]) {
                        s.mbg_color = codes[idx].into();
                        dirty = true;
                    }
                });
            }) {
                s.mbg_color = def.mbg_color.clone();
                dirty = true;
            }
            for (label, v, d, lo, hi) in [
                (t!("亮度", "Brightness"), &mut s.mbg_brightness, def.mbg_brightness, 0.0, 1.0),
                (t!("飽和度", "Saturation"), &mut s.mbg_saturation, def.mbg_saturation, 0.0, 1.5),
                (t!("模糊 / 柔和", "Blur / softness"), &mut s.mbg_blur, def.mbg_blur, 0.0, 1.0),
                (t!("速度", "Speed"), &mut s.mbg_speed, def.mbg_speed, 0.1, 3.0),
            ] {
                dirty |= slider_row(ui, label, "", v, d, lo..=hi, 0.05, "");
            }
            dirty |= toggle_row(ui, t!("隨音樂律動", "React to the music"), "", &mut s.mbg_reactive, def.mbg_reactive);
        });
        if dirty {
            self.settings_dirty = Some(Instant::now());
            self.redraw.store(true, Ordering::Release);
            if crate::musicbg::wants_meter(&self.settings) != old_meter {
                self.apply_af();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_search_finds_volume_and_appearance() {
        let vol = match_settings_query("音量");
        assert!(!vol.is_empty());
        assert!(vol.iter().any(|s| s.id == "default_volume"));

        let rad = match_settings_query("圓角");
        assert!(rad.iter().any(|s| s.id == "accent"));

        let en = match_settings_query("quality");
        assert!(en.iter().any(|s| s.id == "stream_quality"));
    }

    #[test]
    fn cookie_file_cache_tracks_path_and_invalidation() {
        let p = std::env::temp_dir().join(format!("sp_cookie_cache_{}.txt", std::process::id()));
        let s = p.to_string_lossy().into_owned();
        let _ = std::fs::write(&p, "cookie");
        invalidate_cookie_file_cache("test_cookie_row");
        assert!(cookie_file_exists_cached("test_cookie_row", &s));
        let _ = std::fs::remove_file(&p);
        // Still cached as true within TTL
        assert!(cookie_file_exists_cached("test_cookie_row", &s));
        // Invalidating refreshes immediately
        invalidate_cookie_file_cache("test_cookie_row");
        assert!(!cookie_file_exists_cached("test_cookie_row", &s));
    }
}
