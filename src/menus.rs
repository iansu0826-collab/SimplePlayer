//! 選單與說明:控制列「更多(⋯)」選單、影片右鍵選單、快捷鍵說明視窗。

use super::*;
use crate::keymap::Act;
use crate::theme::ControlItem;
use crate::ui_kit::{self, Icon, MenuItem};
use eframe::egui::{CornerRadius, FontId, Role, ScrollArea, Slider, WidgetInfo};

/// 「工具」項目旁的狀態:只有一個功能在使用時顯示名稱,多個時顯示數量
fn tools_status(active: &[&str]) -> String {
    match active {
        [] => String::new(),
        [one] => format!("● {one}"),
        many => tf!("● {} 項使用中", "● {} active", many.len()),
    }
}

/// 選單內容的高度上限:小視窗時改為捲動
fn menu_scroll(ui: &mut egui::Ui, min_w: f32, reserve: f32, content: impl FnOnce(&mut egui::Ui)) {
    ui.set_min_width(min_w.min(ui.ctx().content_rect().width() - 48.0));
    let max_h = (ui.ctx().content_rect().height() - reserve).max(160.0);
    // egui 的彈出區預設只有 400 高
    ui.set_max_height(max_h);
    // 放不下時一直顯示捲軸,看得出下面還有項目
    ui.spacing_mut().scroll.dormant_handle_opacity = 0.6;
    ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        content(ui);
    });
}

/// 自動化測試用(SP_DEBUG_NAV 的 `open:more` / `open:context`):打開 `resp` 的彈出選單
pub(crate) fn debug_open_menu(resp: &egui::Response, name: &str) {
    let key = Id::unique("sp_debug_menu");
    if resp.ctx.data(|d| d.get_temp::<String>(key)).as_deref() == Some(name) {
        resp.ctx.data_mut(|d| d.remove_temp::<String>(key));
        egui::Popup::open_id(&resp.ctx, egui::Popup::default_response_id(resp));
    }
}

impl App {
    /// 選單裡顯示的快捷鍵:只列第一組,避免選單太寬
    fn menu_key(&self, a: Act) -> String {
        self.keymap.of(a).first().map(|c| c.label()).unwrap_or_default()
    }

    /// 一般的選單項目;按下時關閉整個選單並回傳 `true`
    fn menu_entry(&self, ui: &mut egui::Ui, icon: Icon, label: &str, act: Option<Act>, enabled: bool) -> bool {
        let key = act.map(|a| self.menu_key(a)).unwrap_or_default();
        let clicked = MenuItem::new(icon, label).key(key).enabled(enabled).show(ui).clicked();
        if clicked {
            ui.close();
        }
        clicked
    }

    pub(crate) fn more_popup_ui(&mut self, ui: &mut egui::Ui, overflow: &[ControlItem], vol_slider_hidden: bool) {
        menu_scroll(ui, 248.0, 90.0, |ui| {
            if !overflow.is_empty() || vol_slider_hidden {
                if vol_slider_hidden || overflow.contains(&ControlItem::Volume) {
                    let mut vol = self.st.volume as f32;
                    menu_control(ui, Icon::VolumeOn, |ui| {
                        if ui.add(Slider::new(&mut vol, 0.0..=100.0).text(t!("音量", "Volume"))).changed() {
                            self.set_volume(vol as f64);
                        }
                    });
                }
                for &it in overflow {
                    match it {
                        ControlItem::SubAudio => self.tracks_menu(ui),
                        ControlItem::Quality => self.quality_menu(ui),
                        ControlItem::Speed => {
                            MenuItem::new(Icon::Speed, t!("速度", "Speed")).status(self.speed_status()).submenu(ui, |ui| self.speed_popup_ui(ui));
                        }
                        ControlItem::Chapters => self.chapters_menu(ui),
                        ControlItem::AbLoop => {
                            let state = match self.ab {
                                (Some(_), Some(_)) => "A-B",
                                (Some(_), None) => "A-",
                                _ => "",
                            };
                            if MenuItem::new(Icon::AbLoop, t!("A-B 循環", "A-B loop")).key(self.menu_key(Act::AbLoop)).status(state).show(ui).clicked() {
                                self.ab_cycle();
                                ui.close();
                            }
                        }
                        ControlItem::Repeat => {
                            let mode = self.settings.end_action.clone();
                            MenuItem::new(crate::controls::repeat_icon(&mode).0, t!("重複播放", "Repeat"))
                                .status(crate::playback::repeat_label(&mode))
                                .submenu(ui, |ui| self.repeat_menu_ui(ui));
                        }
                        ControlItem::SeekStep => menu_control(ui, Icon::Forward5, |ui| {
                            for (label, s) in [("-10s", -10.0), ("-5s", -5.0), ("+5s", 5.0), ("+10s", 10.0)] {
                                if ui_kit::secondary_button(ui, label).clicked() {
                                    self.seek_rel(s);
                                }
                            }
                        }),
                        ControlItem::Screenshot => {
                            if self.menu_entry(ui, Icon::Screenshot, t!("截圖", "Screenshot"), Some(Act::Screenshot), self.st.loaded) {
                                self.screenshot();
                            }
                        }
                        ControlItem::Pin => {
                            let mode = self.settings.on_top.as_str();
                            let icon = match mode {
                                "always" => Icon::PinAlways,
                                "playing" => Icon::PinPlaying,
                                _ => Icon::PinOff,
                            };
                            let state = match mode {
                                "always" => t!("永遠", "Always"),
                                "playing" => t!("播放時", "While playing"),
                                _ => "",
                            };
                            if MenuItem::new(icon, t!("最上層顯示", "Always on top")).status(state).show(ui).clicked() {
                                self.cycle_on_top();
                                ui.close();
                            }
                        }
                        ControlItem::Mini if self.menu_entry(ui, Icon::Mini, t!("迷你模式", "Mini mode"), Some(Act::Mini), true) => {
                            let ctx = ui.ctx().clone();
                            self.toggle_mini(&ctx);
                        }
                        _ => {}
                    }
                }
                ui.separator();
            }

            if self.menu_entry(ui, Icon::Folder, t!("開啟檔案…", "Open file…"), Some(Act::OpenFile), true) {
                self.open_dialog();
            }
            if self.menu_entry(ui, Icon::Link, t!("開啟網址 / YouTube 清單…", "Open URL / playlist…"), Some(Act::OpenUrl), true) {
                self.show_url = true;
            }
            if self.menu_entry(ui, Icon::History, t!("最近播放…", "Recently played…"), Some(Act::History), true) {
                self.toggle_history();
            }
            if self.menu_entry(ui, Icon::NewWindow, t!("開新播放器視窗", "New player window"), Some(Act::NewWindow), true) {
                self.spawn_new_window();
            }
            ui.separator();
            MenuItem::new(Icon::Tools, t!("工具", "Tools")).status(tools_status(&self.active_tools())).submenu(ui, |ui| self.tools_menu_ui(ui));
            if self.menu_entry(ui, Icon::Command, t!("指令面板…", "Command palette…"), Some(Act::CommandPalette), true) {
                self.toggle_cmd_palette();
            }
            ui.separator();
            if self.menu_entry(ui, Icon::Settings, t!("偏好設定…", "Preferences…"), Some(Act::Settings), true) {
                self.show_settings = true;
            }
            if self.menu_entry(ui, Icon::Appearance, t!("外觀與操作面板…", "Appearance & control bar…"), None, true) {
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::Appearance;
            }
            if self.menu_entry(ui, Icon::Keyboard, t!("快捷鍵說明", "Keyboard shortcuts"), Some(Act::Help), true) {
                self.show_help = true;
            }
        });
    }

    fn speed_status(&self) -> String {
        if (self.st.speed - 1.0).abs() < 1e-6 { String::new() } else { format!("{:.2}x", self.st.speed) }
    }

    /// 「工具」子選單裡正在使用的功能
    fn active_tools(&self) -> Vec<&'static str> {
        [
            (self.sleep.badge().is_some(), t!("睡眠定時", "Sleep timer")),
            (self.audio.forced, t!("只播放聲音", "Audio only")),
            (self.whisper_active(), t!("語音字幕", "Speech subtitles")),
            (self.remote_ui.running(), t!("手機遙控", "Phone remote")),
            (self.wt.active(), t!("一起看", "Watch together")),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }

    fn tools_menu_ui(&mut self, ui: &mut egui::Ui) {
        menu_scroll(ui, 248.0, 40.0, |ui| {
            if self.menu_entry(ui, Icon::Bookmark, t!("書籤…", "Bookmarks…"), Some(Act::BookmarkList), true) {
                self.show_bookmarks = true;
            }
            if self.menu_entry(ui, Icon::Cut, t!("匯出片段…", "Export clip…"), None, true) {
                self.open_export();
            }
            ui.separator();
            self.sleep_menu(ui);
            if MenuItem::new(Icon::AudioTrack, t!("只播放聲音", "Audio only")).key(self.menu_key(Act::AudioOnly)).checked(self.audio.forced).show(ui).clicked() {
                self.toggle_audio_only();
                ui.close();
            }
            if self.audio_mode().is_none() {
                let item = MenuItem::new(Icon::Mic, t!("即時語音字幕(Whisper)", "Live speech subtitles (Whisper)")).key(self.menu_key(Act::WhisperSubs));
                if item.checked(self.whisper_active()).show(ui).clicked() {
                    self.whisper_toggle();
                    ui.close();
                }
            } else if self.menu_entry(ui, Icon::Lyrics, t!("線上找歌詞…", "Find lyrics online…"), Some(Act::FindLyrics), true) {
                self.audio_online_lyrics(true);
            }
            ui.separator();
            let state = if self.remote_ui.running() { t!("已開啟", "On") } else { "" };
            if MenuItem::new(Icon::Remote, t!("手機遙控…", "Phone remote…")).key(self.menu_key(Act::Remote)).status(state).show(ui).clicked() {
                ui.close();
                self.remote_ui.open = true;
            }
            let state = if self.wt.active() { t!("進行中", "Active") } else { "" };
            if MenuItem::new(Icon::WatchTogether, t!("一起看…", "Watch together…")).key(self.menu_key(Act::WatchTogether)).status(state).show(ui).clicked() {
                ui.close();
                self.wt.open = true;
            }
        });
    }

    /// 影片畫面右鍵情境選單(U2 雅各布定律外部一致性)
    pub(crate) fn video_context_menu_ui(&mut self, ui: &mut egui::Ui) {
        menu_scroll(ui, 240.0, 40.0, |ui| {
            let loaded = self.st.loaded;
            let (icon, label) = if self.st.paused { (Icon::Play, t!("播放", "Play")) } else { (Icon::Pause, t!("暫停", "Pause")) };
            if self.menu_entry(ui, icon, label, Some(Act::PlayPause), true) {
                self.toggle_pause();
            }
            ui.separator();
            if self.menu_entry(ui, Icon::Folder, t!("開啟檔案…", "Open file…"), Some(Act::OpenFile), true) {
                self.open_dialog();
            }
            if self.menu_entry(ui, Icon::Link, t!("開啟網址…", "Open URL…"), Some(Act::OpenUrl), true) {
                self.show_url = true;
            }
            ui.separator();
            self.tracks_menu(ui);
            MenuItem::new(Icon::Speed, t!("播放速度", "Speed")).status(self.speed_status()).submenu(ui, |ui| self.speed_popup_ui(ui));
            self.quality_menu(ui);
            if !self.chapters.is_empty() {
                self.chapters_menu(ui);
            }
            ui.separator();
            if self.menu_entry(ui, Icon::Screenshot, t!("截圖", "Screenshot"), Some(Act::Screenshot), loaded) {
                self.screenshot();
            }
            if self.menu_entry(ui, Icon::Copy, t!("複製畫面到剪貼簿", "Copy frame to clipboard"), Some(Act::CopyFrame), loaded) {
                let ctx = ui.ctx().clone();
                self.copy_frame(&ctx);
            }
            if self.menu_entry(ui, Icon::Cut, t!("匯出片段…", "Export clip…"), None, loaded) {
                self.open_export();
            }
            if self.menu_entry(ui, Icon::Bookmark, t!("在此處加入書籤", "Add bookmark here"), Some(Act::BookmarkAdd), loaded) {
                self.bookmark_prompt();
            }
            ui.separator();
            if self.menu_entry(ui, Icon::Info, t!("播放資訊", "Playback info"), Some(Act::Info), true) {
                self.toggle_info();
            }
            if self.menu_entry(ui, Icon::Command, t!("指令面板…", "Command palette…"), Some(Act::CommandPalette), true) {
                self.toggle_cmd_palette();
            }
            if self.menu_entry(ui, Icon::Settings, t!("偏好設定…", "Preferences…"), Some(Act::Settings), true) {
                self.show_settings = true;
            }
        });
    }

    pub(crate) fn help_window(&mut self, ctx: &egui::Context) {
        let query_id = Id::unique("sp_help_query");
        if !self.show_help {
            return;
        }
        let mut open = true;
        let mut edit = false;
        let mut query: String = ctx.data(|d| d.get_temp(query_id)).unwrap_or_default();
        let screen = ctx.content_rect().size();
        let width = (screen.x - 60.0).clamp(220.0, 760.0);
        ui_kit::dialog(ctx, t!("快捷鍵說明", "Keyboard shortcuts"), &mut open, width, None, ui_kit::DialogPos::Center, false, |ui| {
            ui.set_width(width);
            ui_kit::search_field(ui, "sp_help_search", &mut query, t!("搜尋按鍵或功能…", "Search keys or actions…"), width);
            ui.add_space(4.0);
            let (rows, groups) = cached_help(&self.keymap, &self.settings, &query);
            let th = crate::theme::theme(ui.ctx());
            let cap_h = ui.painter().layout_no_wrap("Ctrl".into(), FontId::proportional(th.type_scale[0]), th.palette.text).size().y + 4.0;
            // 高度固定:搜尋時視窗大小不會跟著結果跳動
            let h = (screen.y - 200.0).clamp(120.0, 520.0);
            ScrollArea::vertical().max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show(ui, |ui| {
                if groups.is_empty() {
                    ui_kit::empty_state(ui, Icon::Search, t!("找不到符合的快捷鍵", "No matching shortcuts"), "", |_| {});
                } else if width >= 600.0 {
                    let left = left_column(&groups.iter().map(|(_, r)| r.len() + 2).collect::<Vec<_>>());
                    ui.spacing_mut().item_spacing.x = 32.0;
                    ui.columns_const(|[a, b]| {
                        for (i, g) in groups.iter().enumerate() {
                            help_group_ui(if i < left { &mut *a } else { &mut *b }, &th, cap_h, &rows, g);
                        }
                    });
                } else {
                    for g in groups.iter() {
                        help_group_ui(ui, &th, cap_h, &rows, g);
                    }
                }
            });
            ui.add_space(4.0);
            if ui_kit::secondary_button(ui, t!("自訂快捷鍵…", "Customize shortcuts…")).clicked() {
                edit = true;
            }
        });
        if edit {
            self.show_settings = true;
            self.settings_tab = crate::settingswin::SettingsTab::Keys;
        }
        if !open {
            query.clear();
        }
        ctx.data_mut(|d| d.insert_temp(query_id, query));
        self.show_help = open;
    }
}

/// 選單裡的控制項(滑桿、按鈕組):和選單項目對齊的圖示欄 + 內容
fn menu_control(ui: &mut egui::Ui, icon: Icon, content: impl FnOnce(&mut egui::Ui)) {
    let th = crate::theme::theme(ui.ctx());
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(8.0);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(crate::hires::scaled(18.0, th.scale)), Sense::hover());
        ui_kit::paint_icon(ui.painter(), r, icon, th.palette.text_weak);
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding = Vec2::new(8.0, 4.0);
        content(ui);
    });
}

/// 快捷鍵說明的分類(依顯示順序)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HelpCat {
    Playback,
    Seeking,
    AudioSpeed,
    Picture,
    Subtitles,
    Windows,
    Other,
    Mouse,
}

impl HelpCat {
    const ALL: [HelpCat; 8] =
        [HelpCat::Playback, HelpCat::Seeking, HelpCat::AudioSpeed, HelpCat::Picture, HelpCat::Subtitles, HelpCat::Windows, HelpCat::Other, HelpCat::Mouse];

    fn label(self) -> &'static str {
        match self {
            HelpCat::Playback => t!("播放", "Playback"),
            HelpCat::Seeking => t!("跳轉", "Seeking"),
            HelpCat::AudioSpeed => t!("聲音與速度", "Audio & speed"),
            HelpCat::Picture => t!("畫面", "Picture"),
            HelpCat::Subtitles => t!("字幕", "Subtitles"),
            HelpCat::Windows => t!("視窗與面板", "Windows & panels"),
            HelpCat::Other => t!("其他", "Other"),
            HelpCat::Mouse => t!("滑鼠與拖放", "Mouse & drag and drop"),
        }
    }
}

/// 動作的分類。刻意列出全部動作:新增動作時編譯器會要求在這裡分類
fn category(a: Act) -> HelpCat {
    use Act::*;
    match a {
        PlayPause | PrevFile | NextFile | AbLoop | Repeat | SleepTimer => HelpCat::Playback,
        SeekBack5 | SeekFwd5 | SeekBack10 | SeekFwd10 | SeekBack30 | SeekFwd30 | SeekStart | FrameBack | FrameFwd | PrevChapter | NextChapter
        | SponsorSkip | SponsorHighlight | BookmarkNext | BookmarkPrev => HelpCat::Seeking,
        VolUp | VolDown | Mute | SpeedUp | SpeedDown | SpeedReset | CycleAudio | AudioOnly | FindLyrics => HelpCat::AudioSpeed,
        Fullscreen | Mini | ZoomIn | ZoomOut | ZoomReset | RotateCw | RotateCcw | AutoCrop | Screenshot | CopyFrame => HelpCat::Picture,
        CycleSub | SubVisible | SubAlignPrev | SubAlignNext | Danmaku | WhisperSubs => HelpCat::Subtitles,
        Playlist | History | Info | BookmarkList | Settings | Help | CommandPalette | Remote | WatchTogether => HelpCat::Windows,
        OpenFile | OpenUrl | NewWindow | BookmarkAdd => HelpCat::Other,
    }
}

/// 說明的一列:按鍵(多組,每組是同時按下的鍵)、中英文名稱
struct HelpRow {
    cat: HelpCat,
    keys: Vec<Vec<String>>,
    zh: String,
    en: String,
}

impl HelpRow {
    fn label(&self) -> &str {
        if crate::i18n::en() { &self.en } else { &self.zh }
    }

    fn key_text(&self) -> String {
        self.keys.iter().map(|k| k.join("+")).collect::<Vec<_>>().join(" / ")
    }

    /// 每個字都要出現在按鍵或中英文名稱裡
    fn matches(&self, query: &str) -> bool {
        let hay = format!("{} {} {}", self.key_text(), self.zh, self.en).to_lowercase();
        query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
    }
}

fn chord_caps(c: &crate::keymap::Chord) -> Vec<String> {
    let mods = [(c.ctrl, "Ctrl"), (c.shift, "Shift"), (c.alt, "Alt")];
    let key = crate::keymap::Chord { ctrl: false, shift: false, alt: false, key: c.key };
    mods.iter().filter(|m| m.0).map(|m| m.1.to_string()).chain([key.label()]).collect()
}

/// 快捷鍵說明:目前設定的按鍵(含自訂)與滑鼠操作
fn help_rows(km: &crate::keymap::Keymap, s: &Settings) -> Vec<HelpRow> {
    let mut out: Vec<HelpRow> = crate::keymap::ACTIONS
        .iter()
        .filter(|d| !km.of(d.act).is_empty())
        .map(|d| HelpRow { cat: category(d.act), keys: km.of(d.act).iter().map(chord_caps).collect(), zh: d.zh.into(), en: d.en.into() })
        .collect();
    let mut add = |cat: HelpCat, keys: &[&[&str]], zh: String, en: String| {
        out.push(HelpRow { cat, keys: keys.iter().map(|k| k.iter().map(|x| x.to_string()).collect()).collect(), zh, en });
    };
    let act = |id: &str| crate::keymap::ACTIONS.iter().find(|d| d.id == id);
    let mouse = HelpCat::Mouse;
    let click = t!("單擊", "Click");
    let dbl = t!("雙擊", "Double-click");
    let wheel = t!("滾輪", "Wheel");
    add(HelpCat::Other, &[&["Ctrl", "V"]], "貼上網址或檔案路徑直接開啟".into(), "Paste a URL or file path to open it".into());
    add(HelpCat::Windows, &[&["Esc"]], "關閉視窗、離開全螢幕或迷你模式".into(), "Close a dialog, leave fullscreen or mini mode".into());
    if s.click_pause {
        add(mouse, &[&[click]], "播放 / 暫停".into(), "Play / pause".into());
    }
    add(mouse, &[&[dbl]], "全螢幕".into(), "Fullscreen".into());
    if s.hold_speed > 0.0 {
        let v = s.hold_speed;
        add(mouse, &[&[t!("長按", "Hold")]], format!("{v} 倍速播放,放開恢復"), format!("Play at {v}x until released"));
    }
    match s.wheel_action.as_str() {
        "volume" => add(mouse, &[&[wheel]], format!("音量 ±{}", s.wheel_volume), format!("Volume ±{}", s.wheel_volume)),
        "seek" => add(mouse, &[&[wheel]], format!("跳轉 ±{} 秒", s.wheel_seek), format!("Seek ±{} s", s.wheel_seek)),
        _ => {}
    }
    for (id, key) in [
        (&s.mouse_middle, t!("中鍵", "Middle button")),
        (&s.mouse_back, t!("側鍵(返回)", "Back button")),
        (&s.mouse_forward, t!("側鍵(前進)", "Forward button")),
    ] {
        if let Some(d) = act(id) {
            add(mouse, &[&[key]], d.zh.into(), d.en.into());
        }
    }
    add(mouse, &[&[t!("觸控板捏合", "Pinch")], &["Ctrl", wheel]], "縮放 (1x ~ 10x)".into(), "Zoom (1x – 10x)".into());
    add(mouse, &[&[t!("左鍵拖曳", "Drag")], &[t!("雙指滑動", "Two-finger swipe")]], "平移(縮放後)".into(), "Pan (when zoomed)".into());
    add(mouse, &[&[t!("右鍵", "Right-click")]], "開啟選單".into(), "Open the menu".into());
    add(mouse, &[&[t!("拖放檔案", "Drop files")]], "開啟影片或資料夾;字幕檔 = 載入字幕".into(), "Open videos or folders; a subtitle file is loaded".into());
    add(mouse, &[&["Shift", t!("拖放檔案", "Drop files")]], "加入播放清單".into(), "Add to the playlist".into());
    out
}

struct HelpRowsKey {
    en: bool,
    keys: Vec<Vec<crate::keymap::Chord>>,
    click_pause: bool,
    hold_speed: u64,
    wheel_action: String,
    wheel_volume: u64,
    wheel_seek: u64,
    mouse_middle: String,
    mouse_back: String,
    mouse_forward: String,
}

impl HelpRowsKey {
    fn matches(&self, km: &crate::keymap::Keymap, s: &Settings) -> bool {
        self.en == crate::i18n::en()
            && self.keys == km.keys
            && self.click_pause == s.click_pause
            && self.hold_speed == s.hold_speed.to_bits()
            && self.wheel_action == s.wheel_action
            && self.wheel_volume == s.wheel_volume.to_bits()
            && self.wheel_seek == s.wheel_seek.to_bits()
            && self.mouse_middle == s.mouse_middle
            && self.mouse_back == s.mouse_back
            && self.mouse_forward == s.mouse_forward
    }

    fn from(km: &crate::keymap::Keymap, s: &Settings) -> Self {
        Self {
            en: crate::i18n::en(),
            keys: km.keys.clone(),
            click_pause: s.click_pause,
            hold_speed: s.hold_speed.to_bits(),
            wheel_action: s.wheel_action.clone(),
            wheel_volume: s.wheel_volume.to_bits(),
            wheel_seek: s.wheel_seek.to_bits(),
            mouse_middle: s.mouse_middle.clone(),
            mouse_back: s.mouse_back.clone(),
            mouse_forward: s.mouse_forward.clone(),
        }
    }
}

type HelpGroups = Vec<(HelpCat, Vec<usize>)>;

struct HelpCache {
    rows_key: HelpRowsKey,
    rows: Arc<Vec<HelpRow>>,
    query: String,
    groups: Arc<HelpGroups>,
}

static HELP_CACHE: std::sync::Mutex<Option<HelpCache>> = std::sync::Mutex::new(None);

fn cached_help(km: &crate::keymap::Keymap, s: &Settings, query: &str) -> (Arc<Vec<HelpRow>>, Arc<HelpGroups>) {
    let mut guard = HELP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let rows = match guard.as_ref() {
        Some(c) if c.rows_key.matches(km, s) => {
            if c.query == query {
                return (Arc::clone(&c.rows), Arc::clone(&c.groups));
            }
            Arc::clone(&c.rows)
        }
        _ => Arc::new(help_rows(km, s)),
    };
    let groups = Arc::new(
        HelpCat::ALL
            .into_iter()
            .map(|c| (c, rows.iter().enumerate().filter(|(_, r)| r.cat == c && r.matches(query)).map(|(i, _)| i).collect::<Vec<_>>()))
            .filter(|(_, r)| !r.is_empty())
            .collect(),
    );
    *guard = Some(HelpCache {
        rows_key: HelpRowsKey::from(km, s),
        rows: Arc::clone(&rows),
        query: query.to_string(),
        groups: Arc::clone(&groups),
    });
    (rows, groups)
}

/// 依分類分組並套用搜尋(沒有結果的分類不列出)
#[cfg(test)]
fn help_groups<'a>(rows: &'a [HelpRow], query: &str) -> Vec<(HelpCat, Vec<&'a HelpRow>)> {
    HelpCat::ALL
        .into_iter()
        .map(|c| (c, rows.iter().filter(|r| r.cat == c && r.matches(query)).collect::<Vec<_>>()))
        .filter(|(_, r)| !r.is_empty())
        .collect()
}

/// 分成兩欄時左欄要放幾組,讓兩欄的高度最接近(保持順序)
fn left_column(sizes: &[usize]) -> usize {
    let total: usize = sizes.iter().sum();
    let height = |n: usize| {
        let l: usize = sizes[..n].iter().sum();
        l.max(total - l)
    };
    (1..=sizes.len()).rev().min_by_key(|&n| height(n)).unwrap_or(0)
}

/// 依序排成多行:每行的寬度不超過 `max`(一個就超過時單獨一行)
fn flow_lines(widths: &[f32], gap: f32, max: f32) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut w) = (0, 0.0);
    for (i, &x) in widths.iter().enumerate() {
        if i > start && w + gap + x > max {
            lines.push(start..i);
            (start, w) = (i, x);
        } else {
            w += if i > start { gap + x } else { x };
        }
    }
    if start < widths.len() {
        lines.push(start..widths.len());
    }
    lines
}

fn help_group_ui(ui: &mut egui::Ui, th: &crate::theme::Theme, cap_h: f32, rows: &[HelpRow], (cat, idxs): &(HelpCat, Vec<usize>)) {
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(8.0);
    ui.label(RichText::new(cat.label()).size(th.type_scale[1]).strong().color(th.palette.accent));
    ui.add_space(4.0);
    for &i in idxs {
        help_row_ui(ui, th, cap_h, &rows[i]);
    }
    ui.add_space(8.0);
}

/// 名稱在左、鍵帽靠右;鍵帽太多時換行
fn help_row_ui(ui: &mut egui::Ui, th: &crate::theme::Theme, cap_h: f32, row: &HelpRow) {
    const PAD: f32 = 6.0;
    const CAP_GAP: f32 = 3.0;
    const CHORD_GAP: f32 = 10.0;
    let p = th.palette;
    let width = ui.available_width();
    let font = FontId::proportional(th.type_scale[0]);
    let caps: Vec<Vec<_>> = row.keys.iter().map(|k| k.iter().map(|c| ui.painter().layout_no_wrap(c.clone(), font.clone(), p.text)).collect()).collect();
    let cap_w = |g: &Arc<egui::Galley>| (g.size().x + PAD * 2.0).max(cap_h);
    let chord_w: Vec<f32> = caps.iter().map(|c| c.iter().map(cap_w).sum::<f32>() + CAP_GAP * (c.len() as f32 - 1.0)).collect();
    let lines = flow_lines(&chord_w, CHORD_GAP, width * 0.55);
    let line_w = |l: &std::ops::Range<usize>| chord_w[l.clone()].iter().sum::<f32>() + CHORD_GAP * (l.len() as f32 - 1.0);
    let keys_w = lines.iter().map(line_w).fold(0.0, f32::max);
    let text = ui.painter().layout(row.label().to_string(), FontId::proportional(th.type_scale[1]), p.text, (width - keys_w - 16.0).max(60.0));
    let line_h = cap_h + 4.0;
    let h = text.size().y.max(line_h * lines.len() as f32) + 6.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{}: {}", row.label(), row.key_text())));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.border.gamma_multiply(0.5)));
    painter.galley(Pos2::new(rect.left(), rect.center().y - text.size().y * 0.5), text, p.text);
    let mut y = rect.center().y - line_h * lines.len() as f32 * 0.5 + 2.0;
    for l in &lines {
        let mut x = rect.right() - line_w(l);
        for (n, chord) in caps[l.clone()].iter().enumerate() {
            if n > 0 {
                x += CHORD_GAP - CAP_GAP;
            }
            for g in chord {
                let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cap_w(g), cap_h));
                // 鍵帽:底部稍厚的邊,看起來像按鍵
                painter.rect_filled(r.translate(Vec2::new(0.0, 1.0)), CornerRadius::same(4), p.border);
                painter.rect(r, CornerRadius::same(4), p.surface_alt, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
                painter.galley(r.center() - g.size() * 0.5, g.clone(), p.text);
                x += r.width() + CAP_GAP;
            }
        }
        y += line_h;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn rows() -> Vec<HelpRow> {
        help_rows(&crate::keymap::Keymap::build(&BTreeMap::new()), &Settings::default())
    }

    #[test]
    fn help_lists_every_assigned_action_once() {
        let rows = rows();
        let keyed = crate::keymap::ACTIONS.iter().filter(|d| !d.defaults.is_empty()).count();
        let in_groups: usize = help_groups(&rows, "").iter().map(|(_, r)| r.len()).sum();
        assert_eq!(in_groups, rows.len());
        assert_eq!(rows.iter().filter(|r| crate::keymap::ACTIONS.iter().any(|d| d.zh == r.zh && r.cat != HelpCat::Mouse)).count(), keyed);
    }

    #[test]
    fn help_search_matches_keys_and_both_languages() {
        let rows = rows();
        let find = |q: &str| help_groups(&rows, q).into_iter().flat_map(|(_, r)| r).map(|r| r.en.clone()).collect::<Vec<_>>();
        assert_eq!(find("ctrl+k"), ["Command palette"]);
        assert_eq!(find("指令面板"), ["Command palette"]);
        assert_eq!(find("COMMAND pal"), ["Command palette"]);
        assert!(find("滾輪").iter().any(|r| r.starts_with("Volume")));
        assert!(find("no such thing").is_empty());
    }

    #[test]
    fn help_mouse_follows_settings() {
        let km = crate::keymap::Keymap::build(&BTreeMap::new());
        let mut s = Settings::default();
        (s.click_pause, s.hold_speed, s.wheel_action, s.wheel_seek) = (false, 0.0, "seek".into(), 10.0);
        (s.mouse_middle, s.mouse_back) = (String::new(), "prev_file".into());
        let rows = help_rows(&km, &s);
        let mouse: Vec<&str> = rows.iter().filter(|r| r.cat == HelpCat::Mouse).map(|r| r.en.as_str()).collect();
        assert!(!mouse.contains(&"Play / pause") && !mouse.contains(&"Reset zoom"));
        assert!(mouse.contains(&"Seek ±10 s") && mouse.contains(&"Previous file"));
        assert!(!mouse.iter().any(|m| m.contains("until released")));
    }

    #[test]
    fn caps_split_plus_key() {
        let c = crate::keymap::Chord::parse("Ctrl+Shift+Plus").unwrap();
        assert_eq!(chord_caps(&c), ["Ctrl", "Shift", "+"]);
    }

    #[test]
    fn columns_and_lines() {
        assert_eq!(left_column(&[10, 10, 5, 5]), 2);
        assert_eq!(left_column(&[3]), 1);
        assert_eq!(left_column(&[]), 0);
        assert_eq!(flow_lines(&[50.0, 50.0, 50.0], 10.0, 120.0), [0..2, 2..3]);
        assert_eq!(flow_lines(&[200.0], 10.0, 120.0), vec![0..1]);
        assert!(flow_lines(&[], 10.0, 120.0).is_empty());
    }

    #[test]
    fn tools_status_names_one_and_counts_many() {
        assert_eq!(tools_status(&[]), "");
        assert_eq!(tools_status(&["手機遙控"]), "● 手機遙控");
        assert_eq!(tools_status(&["a", "b"]), "● 2 項使用中");
    }

    #[test]
    fn help_cache_reuses_rows_and_updates_on_query() {
        let km = crate::keymap::Keymap::build(&BTreeMap::new());
        let s = Settings::default();
        let (r1, g1) = cached_help(&km, &s, "");
        let (r2, g2) = cached_help(&km, &s, "");
        assert!(Arc::ptr_eq(&r1, &r2) && Arc::ptr_eq(&g1, &g2));
        let (r3, g3) = cached_help(&km, &s, "ctrl+k");
        assert!(Arc::ptr_eq(&r1, &r3) && !Arc::ptr_eq(&g1, &g3));
        assert_eq!(g3.iter().map(|(_, v)| v.len()).sum::<usize>(), 1);
    }
}
