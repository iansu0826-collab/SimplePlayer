//! 自訂快捷鍵:動作表(含預設按鍵)、設定檔中的自訂值、按鍵比對與「按鍵」設定分頁。
//!
//! 設定檔只存「和預設不同」的動作(`keymap`:動作 ID → 按鍵清單,空清單 = 不使用快捷鍵),
//! 之後的版本改了預設按鍵,沒自訂過的人會自動拿到新的預設。
//!
//! 比對修飾鍵時要求完全相同(Ctrl / Shift / Alt 都要一致),所以 `Shift+B` 和 `B` 不會互相搶。
//! Ctrl+C / Ctrl+X 在 egui 裡不是按鍵事件(會變成 Copy / Cut 事件),這裡把它們換回按鍵;
//! Ctrl+V(貼上網址或路徑)與 Esc(離開全螢幕 / 迷你模式 / 取消)固定不能改。

use super::*;
use eframe::egui::Modifiers;
use std::collections::BTreeMap;

/// 一個按鍵組合
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Chord {
    /// "Ctrl+Shift+Left" 這種格式(按鍵名稱用 egui 的 `Key::name`)
    pub fn parse(s: &str) -> Option<Chord> {
        let s = s.trim();
        if s.is_empty() || s.len() > 64 {
            return None;
        }
        let mut c = Chord { ctrl: false, shift: false, alt: false, key: Key::A };
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        // 「Plus」以外,最後一段是按鍵;"Ctrl++" 這種寫法:最後是空字串
        let (mods, key) = match parts.split_last() {
            Some((k, m)) if !k.is_empty() => (m, *k),
            Some((_, m)) if m.last() == Some(&"") => (&m[..m.len() - 1], "Plus"),
            _ => return None,
        };
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" | "command" => c.ctrl = true,
                "shift" => c.shift = true,
                "alt" => c.alt = true,
                _ => return None,
            }
        }
        c.key = Key::from_name(key)?;
        Some(c)
    }

    /// 存檔用的固定格式
    pub fn to_config(self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(self.key.name());
        s
    }

    /// 顯示用(方向鍵用箭頭、標點用符號)
    pub fn label(self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(key_label(self.key));
        s
    }

    pub fn matches(self, key: Key, m: Modifiers) -> bool {
        self.key == key && self.ctrl == (m.ctrl || m.command) && self.shift == m.shift && self.alt == m.alt
    }

    fn from_event(key: Key, m: Modifiers) -> Chord {
        Chord { ctrl: m.ctrl || m.command, shift: m.shift, alt: m.alt, key }
    }

    /// 不能設定的按鍵(固定用途)
    fn reserved(self) -> bool {
        let plain = !self.ctrl && !self.shift && !self.alt;
        (plain && self.key == Key::Escape) || (self.ctrl && !self.shift && !self.alt && self.key == Key::V)
    }
}

fn key_label(k: Key) -> &'static str {
    match k {
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::Space => t!("空白鍵", "Space"),
        Key::Comma => ",",
        Key::Period => ".",
        Key::Plus => "+",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Slash => "/",
        Key::Backslash => "\\",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Backtick => "`",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        other => other.name(),
    }
}

/// 可以設定快捷鍵的動作
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    PlayPause,
    SeekBack5,
    SeekFwd5,
    SeekBack10,
    SeekFwd10,
    SeekBack30,
    SeekFwd30,
    SeekStart,
    VolUp,
    VolDown,
    Mute,
    SpeedUp,
    SpeedDown,
    SpeedReset,
    FrameBack,
    FrameFwd,
    PrevFile,
    NextFile,
    PrevChapter,
    NextChapter,
    AbLoop,
    Repeat,
    Fullscreen,
    Mini,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    RotateCw,
    RotateCcw,
    AutoCrop,
    CycleAudio,
    CycleSub,
    SubVisible,
    SubAlignPrev,
    SubAlignNext,
    Danmaku,
    SponsorSkip,
    SponsorHighlight,
    Screenshot,
    CopyFrame,
    BookmarkAdd,
    BookmarkList,
    BookmarkNext,
    BookmarkPrev,
    Playlist,
    History,
    Info,
    OpenFile,
    OpenUrl,
    NewWindow,
    Settings,
    Help,
    SleepTimer,
    AudioOnly,
    WhisperSubs,
    FindLyrics,
    Remote,
    WatchTogether,
    CommandPalette,
}

pub struct ActDef {
    pub act: Act,
    /// 設定檔裡的名稱(不能改)
    pub id: &'static str,
    pub(crate) zh: &'static str,
    pub(crate) en: &'static str,
    pub defaults: &'static [&'static str],
}

impl ActDef {
    pub fn label(&self) -> &'static str {
        if crate::i18n::en() { self.en } else { self.zh }
    }
}

macro_rules! acts {
    ($($act:ident, $id:literal, $zh:literal, $en:literal, [$($k:literal),*];)*) => {
        pub const ACTIONS: &[ActDef] = &[$(ActDef { act: Act::$act, id: $id, zh: $zh, en: $en, defaults: &[$($k),*] },)*];
    };
}

acts! {
    PlayPause, "play_pause", "播放 / 暫停", "Play / pause", ["Space"];
    SeekBack5, "seek_back_5", "倒退 5 秒", "Back 5 s", ["Left"];
    SeekFwd5, "seek_fwd_5", "快轉 5 秒", "Forward 5 s", ["Right"];
    SeekBack10, "seek_back_10", "倒退 10 秒", "Back 10 s", ["Shift+Left"];
    SeekFwd10, "seek_fwd_10", "快轉 10 秒", "Forward 10 s", ["Shift+Right"];
    SeekBack30, "seek_back_30", "倒退 30 秒", "Back 30 s", ["Ctrl+Left"];
    SeekFwd30, "seek_fwd_30", "快轉 30 秒", "Forward 30 s", ["Ctrl+Right"];
    SeekStart, "seek_start", "回到開頭", "Go to start", ["Home"];
    VolUp, "volume_up", "音量 +5", "Volume +5", ["Up"];
    VolDown, "volume_down", "音量 -5", "Volume -5", ["Down"];
    Mute, "mute", "靜音", "Mute", ["M"];
    SpeedUp, "speed_up", "加快速度", "Faster", ["]"];
    SpeedDown, "speed_down", "減慢速度", "Slower", ["["];
    SpeedReset, "speed_reset", "速度還原", "Reset speed", ["Backspace"];
    FrameBack, "frame_back", "上一格", "Previous frame", [","];
    FrameFwd, "frame_fwd", "下一格", "Next frame", ["."];
    PrevFile, "prev_file", "上一個檔案", "Previous file", ["PageUp", "P"];
    NextFile, "next_file", "下一個檔案", "Next file", ["PageDown", "N"];
    PrevChapter, "prev_chapter", "上一章", "Previous chapter", ["Ctrl+PageUp"];
    NextChapter, "next_chapter", "下一章", "Next chapter", ["Ctrl+PageDown"];
    AbLoop, "ab_loop", "A-B 循環", "A-B loop", ["A"];
    Repeat, "repeat", "切換重複播放", "Cycle repeat mode", [];
    Fullscreen, "fullscreen", "全螢幕", "Fullscreen", ["F", "F11"];
    Mini, "mini", "迷你模式", "Mini mode", ["Ctrl+M"];
    ZoomIn, "zoom_in", "放大", "Zoom in", ["Plus", "Shift+Plus", "Equals", "Shift+Equals"];
    ZoomOut, "zoom_out", "縮小", "Zoom out", ["Minus"];
    ZoomReset, "zoom_reset", "重置縮放", "Reset zoom", ["Z", "Ctrl+0"];
    RotateCw, "rotate_cw", "順時針旋轉 90°", "Rotate 90° clockwise", ["R"];
    RotateCcw, "rotate_ccw", "逆時針旋轉 90°", "Rotate 90° counter-clockwise", ["Shift+R"];
    AutoCrop, "autocrop", "裁切黑邊", "Crop black bars", ["X"];
    CycleAudio, "cycle_audio", "切換音軌", "Cycle audio track", ["K"];
    CycleSub, "cycle_sub", "切換字幕", "Cycle subtitles", ["J"];
    SubVisible, "sub_visible", "顯示 / 隱藏字幕", "Show / hide subtitles", ["V"];
    SubAlignPrev, "sub_align_prev", "字幕對齊:上一句在現在出現", "Subtitle align: previous line now", ["Ctrl+Shift+Left"];
    SubAlignNext, "sub_align_next", "字幕對齊:下一句在現在出現", "Subtitle align: next line now", ["Ctrl+Shift+Right"];
    Danmaku, "danmaku", "彈幕顯示 / 隱藏", "Show / hide danmaku", ["D"];
    SponsorSkip, "sponsor_skip", "略過片段 / 復原略過", "Skip segment / undo skip", ["G"];
    SponsorHighlight, "sponsor_highlight", "跳到精華", "Jump to highlight", ["Shift+G"];
    Screenshot, "screenshot", "截圖", "Screenshot", ["S"];
    CopyFrame, "copy_frame", "複製畫面到剪貼簿", "Copy frame to clipboard", ["Ctrl+C"];
    BookmarkAdd, "bookmark_add", "加書籤", "Add bookmark", ["B"];
    BookmarkList, "bookmark_list", "書籤清單", "Bookmark list", ["Shift+B"];
    BookmarkNext, "bookmark_next", "下一個書籤", "Next bookmark", ["Ctrl+B"];
    BookmarkPrev, "bookmark_prev", "上一個書籤", "Previous bookmark", ["Ctrl+Shift+B"];
    Playlist, "playlist", "播放清單", "Playlist", ["L"];
    History, "history", "最近播放", "Recently played", ["Ctrl+H"];
    Info, "info", "播放資訊", "Playback info", ["Tab"];
    OpenFile, "open_file", "開啟檔案", "Open file", ["Ctrl+O"];
    OpenUrl, "open_url", "開啟網址", "Open URL", ["Ctrl+U"];
    NewWindow, "new_window", "開新播放器視窗", "New player window", ["Ctrl+N"];
    Settings, "settings", "設定視窗", "Settings window", ["Ctrl+Comma"];
    Help, "help", "快捷鍵說明", "Keyboard shortcuts", ["F1"];
    SleepTimer, "sleep_timer", "睡眠定時(切換時間)", "Sleep timer (cycle)", [];
    AudioOnly, "audio_only", "只播放聲音(關閉畫面)", "Audio only (turn off video)", [];
    WhisperSubs, "whisper_subs", "即時語音字幕(Whisper)開關", "Live speech subtitles (Whisper) on/off", [];
    FindLyrics, "find_lyrics", "線上找歌詞", "Find lyrics online", [];
    Remote, "remote", "手機遙控視窗", "Phone remote window", [];
    WatchTogether, "watch_together", "一起看視窗", "Watch together window", [];
    CommandPalette, "command_palette", "指令面板", "Command palette", ["Ctrl+K"];
}

pub fn def(a: Act) -> &'static ActDef {
    ACTIONS.iter().find(|d| d.act == a).expect("every Act is in ACTIONS")
}

fn defaults_of(d: &ActDef) -> Vec<Chord> {
    d.defaults.iter().filter_map(|s| Chord::parse(s)).collect()
}

/// 設定檔的自訂值 → 每個動作實際使用的按鍵(和 ACTIONS 同順序)
#[derive(Clone, Default)]
pub struct Keymap {
    pub keys: Vec<Vec<Chord>>,
}

impl Keymap {
    pub fn build(custom: &BTreeMap<String, Vec<String>>) -> Keymap {
        let keys = ACTIONS
            .iter()
            .map(|d| match custom.get(d.id) {
                Some(list) => list.iter().filter_map(|s| Chord::parse(s)).filter(|c| !c.reserved()).collect(),
                None => defaults_of(d),
            })
            .collect();
        Keymap { keys }
    }

    pub fn of(&self, a: Act) -> &[Chord] {
        let i = ACTIONS.iter().position(|d| d.act == a).unwrap_or(0);
        self.keys.get(i).map(Vec::as_slice).unwrap_or(&[])
    }

    /// 這個按鍵對應的動作(同一個按鍵設給多個動作時,表上排前面的優先)
    pub fn lookup(&self, key: Key, m: Modifiers) -> Option<Act> {
        ACTIONS.iter().zip(&self.keys).find(|(_, ks)| ks.iter().any(|c| c.matches(key, m))).map(|(d, _)| d.act)
    }

    /// 顯示用:這個動作的按鍵(多個用「 / 」分開;沒有 = 空字串)
    pub fn label(&self, a: Act) -> String {
        self.of(a).iter().map(|c| c.label()).collect::<Vec<_>>().join(" / ")
    }

    /// 和預設不同的部分(寫進設定檔)
    pub fn to_custom(&self) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for (d, ks) in ACTIONS.iter().zip(&self.keys) {
            if *ks != defaults_of(d) {
                out.insert(d.id.to_string(), ks.iter().map(|c| c.to_config()).collect());
            }
        }
        out
    }
}

/// 設定檔讀入後的檢查:未知的動作、壞掉的按鍵拿掉
pub fn sanitize(custom: &mut BTreeMap<String, Vec<String>>) {
    custom.retain(|k, _| ACTIONS.iter().any(|d| d.id == k));
    for v in custom.values_mut() {
        v.retain(|s| Chord::parse(s).is_some_and(|c| !c.reserved()));
        v.truncate(8);
        v.dedup();
    }
}

/// 「按鍵」設定分頁的狀態
#[derive(Default)]
pub struct KeyEditor {
    /// 正在等使用者按下按鍵的動作
    pub capture: Option<Act>,
    pub filter: String,
    pub msg: String,
}

impl KeyEditor {
    /// 設定視窗關閉或切離「按鍵」分頁時清除殘留的按鍵擷取
    pub(crate) fn active_capture(&mut self, show_settings: bool, on_keys_tab: bool) -> Option<Act> {
        if !show_settings || !on_keys_tab {
            self.capture = None;
            return None;
        }
        self.capture
    }
}

impl App {
    /// 把動作的按鍵加在文字後面:「播放 (空白鍵)」;沒設定快捷鍵就只有文字
    pub(crate) fn with_key(&self, text: &str, a: Act) -> String {
        let k = self.keymap.label(a);
        if k.is_empty() { text.to_string() } else { format!("{text} ({k})") }
    }

    /// 這一幀的按鍵 → 動作。回傳要執行的動作(已從事件中移除,egui 的元件不會再處理)
    pub(crate) fn collect_key_actions(&mut self, ctx: &egui::Context) -> Vec<Act> {
        let km = &self.keymap;
        let mut fired = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                let hit = match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => km.lookup(*key, *modifiers),
                    // Ctrl+C / Ctrl+X 在 egui 是 Copy / Cut 事件
                    egui::Event::Copy => km.lookup(Key::C, Modifiers::COMMAND),
                    egui::Event::Cut => km.lookup(Key::X, Modifiers::COMMAND),
                    _ => None,
                };
                if let Some(a) = hit {
                    fired.push(a);
                    false
                } else {
                    true
                }
            });
            // 觸發了快捷鍵:這一幀的文字輸入(例如按 B 的「b」)不要打進馬上出現的輸入框
            if !fired.is_empty() {
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            }
        });
        fired
    }

    /// 等待設定按鍵時:取得按下的按鍵。回傳 true = 這一幀的按鍵已被拿去設定(不要再執行快捷鍵)
    pub(crate) fn capture_key(&mut self, ctx: &egui::Context) -> bool {
        let on_keys = self.settings_tab == crate::settingswin::SettingsTab::Keys;
        let Some(act) = self.key_editor.active_capture(self.show_settings, on_keys) else { return false };
        let got = ctx.input_mut(|i| {
            let mut got = None;
            i.events.retain(|e| {
                if got.is_some() {
                    return true;
                }
                let c = match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some(Chord::from_event(*key, *modifiers)),
                    egui::Event::Copy => Some(Chord { ctrl: true, shift: false, alt: false, key: Key::C }),
                    egui::Event::Cut => Some(Chord { ctrl: true, shift: false, alt: false, key: Key::X }),
                    egui::Event::Paste(_) => Some(Chord { ctrl: true, shift: false, alt: false, key: Key::V }),
                    _ => None,
                };
                if c.is_some() {
                    got = c;
                    false
                } else {
                    !matches!(e, egui::Event::Text(_))
                }
            });
            got
        });
        let Some(c) = got else { return true };
        self.key_editor.capture = None;
        if c.key == Key::Escape && !c.ctrl && !c.shift && !c.alt {
            self.key_editor.msg.clear();
            return true;
        }
        if c.reserved() {
            self.key_editor.msg = tf!("{} 是固定用途,不能設定", "{} is reserved and can't be assigned", c.label());
            return true;
        }
        self.assign_key(act, c);
        true
    }

    fn assign_key(&mut self, act: Act, c: Chord) {
        let mut km = self.keymap.clone();
        let mut moved = Vec::new();
        for (d, ks) in ACTIONS.iter().zip(km.keys.iter_mut()) {
            if d.act != act && ks.contains(&c) {
                ks.retain(|x| *x != c);
                moved.push(d.label());
            }
        }
        let i = ACTIONS.iter().position(|d| d.act == act).unwrap_or(0);
        if !km.keys[i].contains(&c) {
            km.keys[i].push(c);
        }
        self.key_editor.msg = if moved.is_empty() {
            tf!("{} → {}", "{} → {}", c.label(), def(act).label())
        } else {
            tf!("{} 改給「{}」(已從「{}」移除)", "{} now does '{}' (removed from '{}')", c.label(), def(act).label(), moved.join("、"))
        };
        self.set_keymap(km);
    }

    fn set_keymap(&mut self, km: Keymap) {
        self.settings.keymap = km.to_custom();
        self.keymap = km;
        self.settings.save();
    }

    /// 執行快捷鍵的動作(遙控與選單也用這裡)
    pub(crate) fn run_action(&mut self, a: Act, ctx: &egui::Context) {
        match a {
            Act::PlayPause => self.toggle_pause(),
            Act::SeekBack5 => self.seek_rel(-5.0),
            Act::SeekFwd5 => self.seek_rel(5.0),
            Act::SeekBack10 => self.seek_rel(-10.0),
            Act::SeekFwd10 => self.seek_rel(10.0),
            Act::SeekBack30 => self.seek_rel(-30.0),
            Act::SeekFwd30 => self.seek_rel(30.0),
            Act::SeekStart => self.seek_abs(0.0, true),
            Act::VolUp => self.set_volume(self.st.volume + 5.0),
            Act::VolDown => self.set_volume(self.st.volume - 5.0),
            Act::Mute => self.toggle_mute(),
            Act::SpeedUp => self.step_speed(1),
            Act::SpeedDown => self.step_speed(-1),
            Act::SpeedReset => self.set_speed(1.0),
            Act::FrameBack => self.frame_step(true),
            Act::FrameFwd => self.frame_step(false),
            Act::PrevFile => self.prev_file(),
            Act::NextFile => self.next_file(),
            Act::PrevChapter => self.chapter_step(-1),
            Act::NextChapter => self.chapter_step(1),
            Act::AbLoop => self.ab_cycle(),
            Act::Repeat => self.cycle_repeat(),
            Act::Fullscreen => self.toggle_fullscreen(ctx),
            Act::Mini => self.toggle_mini(ctx),
            Act::ZoomIn => {
                let c = self.vrect.center();
                self.zoom_at(1.25, c, self.vrect);
            }
            Act::ZoomOut => {
                let c = self.vrect.center();
                self.zoom_at(0.8, c, self.vrect);
            }
            Act::ZoomReset => self.reset_zoom(),
            Act::RotateCw => self.rotate_by(90),
            Act::RotateCcw => self.rotate_by(-90),
            Act::AutoCrop => self.toggle_autocrop(),
            Act::CycleAudio => self.cycle_track("audio"),
            Act::CycleSub => self.cycle_track("sub"),
            Act::SubVisible => self.toggle_sub_visibility(),
            Act::SubAlignPrev => self.sub_step_align(-1),
            Act::SubAlignNext => self.sub_step_align(1),
            Act::Danmaku => self.toggle_danmaku(),
            Act::SponsorSkip => self.sponsor_key(),
            Act::SponsorHighlight => self.sponsor_highlight(),
            Act::Screenshot => self.screenshot(),
            Act::CopyFrame => self.copy_frame(ctx),
            Act::BookmarkAdd => self.bookmark_prompt(),
            Act::BookmarkList => self.show_bookmarks = !self.show_bookmarks,
            Act::BookmarkNext => self.bookmark_step(1),
            Act::BookmarkPrev => self.bookmark_step(-1),
            Act::Playlist => self.toggle_playlist(),
            Act::History => self.toggle_history(),
            Act::Info => self.toggle_info(),
            Act::OpenFile => self.open_dialog(),
            Act::OpenUrl => self.show_url = true,
            Act::NewWindow => self.spawn_new_window(),
            Act::Settings => self.show_settings = !self.show_settings,
            Act::Help => self.show_help = !self.show_help,
            Act::SleepTimer => self.sleep_cycle(),
            Act::AudioOnly => self.toggle_audio_only(),
            Act::WhisperSubs => self.whisper_toggle(),
            Act::FindLyrics => self.audio_online_lyrics(true),
            Act::Remote => self.remote_ui.open = !self.remote_ui.open,
            Act::WatchTogether => self.wt.open = !self.wt.open,
            Act::CommandPalette => self.toggle_cmd_palette(),
        }
    }

    /// 設定視窗的「按鍵」分頁
    pub(crate) fn settings_keys(&mut self, ui: &mut egui::Ui) {
        use crate::ui_kit::note;
        let pal = crate::theme::palette(ui);
        note(ui, t!("按「+」後按下想要的按鍵(可以搭配 Ctrl / Shift / Alt)。同一個按鍵只能給一個動作,設給新的動作時會從原本的動作拿掉。Esc 與 Ctrl+V(貼上網址)固定不能改。", "Press '+' and then the key you want (Ctrl / Shift / Alt combinations work). A key can only do one thing; assigning it to a new action removes it from the old one. Esc and Ctrl+V (paste a URL) are fixed."));
        ui.horizontal(|ui| {
            crate::ui_kit::search_field(ui, "keymap_search", &mut self.key_editor.filter, t!("搜尋動作或按鍵…", "Search actions or keys…"), 220.0);
            if crate::ui_kit::secondary_button(ui, t!("全部還原預設", "Reset all")).clicked() {
                self.key_editor.capture = None;
                self.key_editor.msg = t!("已還原全部預設按鍵", "All keys reset to defaults").into();
                self.set_keymap(Keymap::build(&BTreeMap::new()));
            }
        });
        if !self.key_editor.msg.is_empty() {
            ui.label(RichText::new(&self.key_editor.msg).small().color(pal.accent));
        }
        ui.add_space(4.0);
        let filter = self.key_editor.filter.trim().to_lowercase();
        let mut remove: Option<(usize, Chord)> = None;
        let mut capture: Option<Act> = None;
        let mut reset: Option<usize> = None;
        egui::Grid::new("keymap_grid").num_columns(2).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for (i, d) in ACTIONS.iter().enumerate() {
                let keys = &self.keymap.keys[i];
                if !filter.is_empty() {
                    let hay = format!("{} {}", d.label(), keys.iter().map(|c| c.label()).collect::<Vec<_>>().join(" ")).to_lowercase();
                    if !hay.contains(&filter) {
                        continue;
                    }
                }
                let custom = *keys != defaults_of(d);
                let name = if custom { RichText::new(d.label()).strong() } else { RichText::new(d.label()) };
                ui.label(name);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for c in keys {
                        if ui.small_button(format!("{} ×", c.label())).on_hover_text(t!("移除這個按鍵", "Remove this key")).clicked() {
                            remove = Some((i, *c));
                        }
                    }
                    if self.key_editor.capture == Some(d.act) {
                        ui.label(RichText::new(t!("請按下按鍵…(Esc 取消)", "Press a key… (Esc to cancel)")).color(pal.accent));
                        ui.ctx().request_repaint_after(Duration::from_millis(200));
                    } else if ui.small_button("+").on_hover_text(t!("新增按鍵", "Add a key")).clicked() {
                        capture = Some(d.act);
                    }
                    if custom && ui.small_button(t!("預設", "Default")).on_hover_text(t!("還原預設按鍵", "Reset to the default keys")).clicked() {
                        reset = Some(i);
                    }
                });
                ui.end_row();
            }
        });
        if let Some(a) = capture {
            self.key_editor.capture = Some(a);
            self.key_editor.msg.clear();
        }
        if let Some((i, c)) = remove {
            let mut km = self.keymap.clone();
            km.keys[i].retain(|x| *x != c);
            self.set_keymap(km);
        }
        if let Some(i) = reset {
            let mut km = self.keymap.clone();
            let defs = defaults_of(&ACTIONS[i]);
            // 預設按鍵現在被別的動作用著:從那邊拿掉,避免衝突
            for (j, ks) in km.keys.iter_mut().enumerate() {
                if j != i {
                    ks.retain(|c| !defs.contains(c));
                }
            }
            km.keys[i] = defs;
            self.set_keymap(km);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_and_do_not_conflict() {
        let km = Keymap::build(&BTreeMap::new());
        for (d, ks) in ACTIONS.iter().zip(&km.keys) {
            assert_eq!(ks.len(), d.defaults.len(), "default of {} doesn't parse", d.id);
        }
        let mut seen: Vec<(Chord, &str)> = Vec::new();
        for (d, ks) in ACTIONS.iter().zip(&km.keys) {
            for c in ks {
                assert!(!seen.iter().any(|(x, _)| x == c), "{} used twice ({})", c.to_config(), d.id);
                seen.push((*c, d.id));
            }
        }
        // 每個動作都在表上,而且 ID 不重複
        let mut ids: Vec<&str> = ACTIONS.iter().map(|d| d.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ACTIONS.len());
    }

    #[test]
    fn chord_round_trip() {
        for s in ["Ctrl+Shift+Left", "Space", "Alt+F4", "Shift+Plus", "Ctrl+Comma", "F11", "Ctrl+0"] {
            let c = Chord::parse(s).unwrap();
            assert_eq!(Chord::parse(&c.to_config()), Some(c), "{s}");
        }
        assert_eq!(Chord::parse("ctrl+b").map(|c| (c.ctrl, c.key)), Some((true, Key::B)));
        assert!(Chord::parse("Hyper+B").is_none());
        assert!(Chord::parse("").is_none());
        assert!(Chord::parse("Ctrl+").is_none());
    }

    #[test]
    fn exact_modifiers() {
        let km = Keymap::build(&BTreeMap::new());
        assert_eq!(km.lookup(Key::B, Modifiers::NONE), Some(Act::BookmarkAdd));
        assert_eq!(km.lookup(Key::B, Modifiers::SHIFT), Some(Act::BookmarkList));
        assert_eq!(km.lookup(Key::B, Modifiers::COMMAND), Some(Act::BookmarkNext));
        assert_eq!(km.lookup(Key::B, Modifiers::COMMAND | Modifiers::SHIFT), Some(Act::BookmarkPrev));
        assert_eq!(km.lookup(Key::ArrowLeft, Modifiers::COMMAND | Modifiers::SHIFT), Some(Act::SubAlignPrev));
        assert_eq!(km.lookup(Key::B, Modifiers::ALT), None);
    }

    #[test]
    fn custom_overrides_and_sanitize() {
        let mut custom = BTreeMap::new();
        custom.insert("play_pause".to_string(), vec!["K".to_string(), "Escape".to_string(), "bogus".to_string()]);
        custom.insert("unknown_action".to_string(), vec!["Q".to_string()]);
        custom.insert("mute".to_string(), vec![]);
        sanitize(&mut custom);
        assert!(!custom.contains_key("unknown_action"));
        assert_eq!(custom["play_pause"], vec!["K".to_string()]);
        let km = Keymap::build(&custom);
        assert_eq!(km.of(Act::PlayPause), &[Chord::parse("K").unwrap()]);
        assert!(km.of(Act::Mute).is_empty());
        // 只存和預設不同的
        let back = km.to_custom();
        assert_eq!(back.len(), 2);
        assert!(back.contains_key("play_pause") && back.contains_key("mute"));
    }

    #[test]
    fn active_capture_clears_when_settings_closed_or_tab_switched() {
        let mut ed = KeyEditor { capture: Some(Act::PlayPause), ..Default::default() };
        assert_eq!(ed.active_capture(true, true), Some(Act::PlayPause));
        assert_eq!(ed.capture, Some(Act::PlayPause));

        // 切換分頁應清除 capture
        assert_eq!(ed.active_capture(true, false), None);
        assert_eq!(ed.capture, None);

        // 關閉設定視窗也應清除 capture
        ed.capture = Some(Act::Mute);
        assert_eq!(ed.active_capture(false, true), None);
        assert_eq!(ed.capture, None);
    }
}
