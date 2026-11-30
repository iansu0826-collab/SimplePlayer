//! 「設定」視窗(分頁 + 可捲動),取代原本很長、視窗小時選不到的設定選單。
//! 外觀和「字幕樣式」「字幕翻譯設定」一樣用 egui 的視窗,浮在影片上、可拖曳。

use super::*;
use crate::features::clip_text;

fn lyr_anim_label(v: &str) -> &'static str {
    match v {
        "none" => t!("無", "None"),
        "fade" => t!("淡入淡出", "Fade"),
        "zoom" => t!("放大", "Zoom"),
        "glow" => t!("發光(卡拉 OK)", "Glow (karaoke)"),
        _ => t!("平滑捲動", "Smooth scroll"),
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum SettingsTab {
    #[default]
    Play,
    Video,
    Audio,
    Window,
    Keys,
    Advanced,
}

impl SettingsTab {
    pub fn nth(n: usize) -> Self {
        Self::ALL.get(n).copied().unwrap_or_default()
    }

    const ALL: [SettingsTab; 6] = [SettingsTab::Play, SettingsTab::Video, SettingsTab::Audio, SettingsTab::Window, SettingsTab::Keys, SettingsTab::Advanced];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Play => t!("播放", "Playback"),
            SettingsTab::Video => t!("畫面", "Video"),
            SettingsTab::Audio => t!("聲音", "Audio"),
            SettingsTab::Window => t!("視窗", "Window"),
            SettingsTab::Keys => t!("按鍵", "Keys"),
            SettingsTab::Advanced => t!("進階", "Advanced"),
        }
    }
}

/// 換頁的過渡:頁面(key)改變後約 0.18 秒內淡入、由下往上滑一點。回傳後照常畫內容即可
pub(crate) fn page_transition(ui: &mut egui::Ui, id: egui::Id, key: u64) {
    const SECS: f32 = 0.18;
    let now = ui.input(|i| i.time);
    let (last, since) = ui.data(|d| d.get_temp::<(u64, f64)>(id)).unwrap_or((key, f64::NEG_INFINITY));
    let since = if last != key { now } else { since };
    ui.data_mut(|d| d.insert_temp(id, (key, since)));
    let t = ((now - since) as f32 / SECS).clamp(0.0, 1.0);
    if t < 1.0 {
        let e = 1.0 - (1.0 - t).powi(3);
        ui.set_opacity(e);
        ui.add_space((1.0 - e) * 10.0);
        ui.ctx().request_repaint();
    }
}

pub(crate) fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong());
}

pub(crate) fn note(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text.into()).small().weak()).wrap());
}

fn warn(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text.into()).small().color(ACCENT)).wrap());
}

/// 登入狀態的選項(不使用 / 瀏覽器 / cookies.txt);有改變時回傳 true
fn cookie_choice(ui: &mut egui::Ui, id: &str, off_label: &str, mode: &mut String, file: &mut String) -> bool {
    let before = (mode.clone(), file.clone());
    ui.push_id(id, |ui| {
        ui.radio_value(mode, "off".to_string(), off_label);
        ui.radio_value(mode, "firefox".to_string(), t!("讀取 Firefox 的登入狀態", "Read Firefox's sign-in state"));
        ui.radio_value(mode, "edge".to_string(), t!("讀取 Edge 的登入狀態", "Read Edge's sign-in state"));
        ui.radio_value(mode, "chrome".to_string(), t!("讀取 Chrome 的登入狀態", "Read Chrome's sign-in state"));
        ui.radio_value(mode, "file".to_string(), t!("使用 cookies.txt 檔案", "Use a cookies.txt file"));
        if mode == "file" {
            ui.horizontal(|ui| {
                let shown = if file.is_empty() { t!("(尚未選擇)", "(not selected)").to_string() } else { clip_text(file, 40) };
                ui.label(RichText::new(shown).small());
                #[cfg(windows)]
                if ui.button(t!("選擇…", "Choose…")).clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("cookies", &["txt"]).pick_file() {
                        *file = f.to_string_lossy().into_owned();
                    }
                }
            });
            if !file.is_empty() && !Path::new(file.as_str()).is_file() {
                warn(ui, t!("找不到這個檔案。", "File not found."));
            }
        }
        if matches!(mode.as_str(), "chrome" | "edge") {
            note(ui, t!("新版 Chrome / Edge 會加密登入資料,常常讀不到;讀不到時請改用 Firefox,或用瀏覽器擴充功能匯出 cookies.txt。讀取時瀏覽器最好先關閉。", "New Chrome / Edge versions encrypt sign-in data and often can't be read; use Firefox instead, or export cookies.txt with a browser extension. Close the browser before reading."));
        }
    });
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

impl App {
    /// 最上層顯示:依設定與播放狀態,只在需要改變時通知系統
    /// 介面大小:和設定不同時套用(egui 的縮放倍率)
    pub(crate) fn apply_ui_scale(&mut self, ctx: &egui::Context) {
        let want = self.settings.ui_scale;
        if (ctx.zoom_factor() - want).abs() > 1e-4 {
            // Ctrl + / - 是影片縮放,不讓 egui 拿去縮放介面
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            ctx.set_zoom_factor(want);
        }
    }

    pub(crate) fn apply_on_top(&mut self, ctx: &egui::Context) {
        // 迷你模式一律最上層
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

    /// 控制列的置頂按鈕:不置頂 → 播放時 → 永遠 → 不置頂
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
        let screen = ctx.content_rect();
        egui::Window::new(t!("設定", "Settings"))
            .open(&mut open)
            // 第一次開啟時出現在右上角(之後記得使用者拖到的位置)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(screen.right_top() + Vec2::new(-12.0, 40.0))
            .resizable(true)
            .collapsible(false)
            .default_width(380.0)
            .default_height(460.0_f32.min(screen.height() - 80.0))
            .max_height((screen.height() - 40.0).max(160.0))
            .max_width((screen.width() - 24.0).max(240.0))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for tab in SettingsTab::ALL {
                        ui.selectable_value(&mut self.settings_tab, tab, tab.label());
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    ui.set_min_width(260.0);
                    page_transition(ui, egui::Id::unique("settings_page"), self.settings_tab as u64);
                    match self.settings_tab {
                        SettingsTab::Play => self.settings_play(ui),
                        SettingsTab::Video => self.settings_video(ui),
                        SettingsTab::Audio => self.settings_audio(ui),
                        SettingsTab::Window => self.settings_windowing(ui),
                        SettingsTab::Keys => self.settings_keys(ui),
                        SettingsTab::Advanced => self.settings_advanced(ui),
                    }
                    ui.add_space(4.0);
                });
            });
        if !open {
            self.show_settings = false;
        }
    }

    /// 歌詞來源:勾選與順序(排在前面的優先)
    fn settings_lyric_sources(&mut self, ui: &mut egui::Ui) {
        use crate::lyrics::Source;
        ui.add_space(4.0);
        ui.label(t!("歌詞來源(排在前面的優先):", "Lyrics sources (first = preferred):"));
        let enabled = crate::lyrics::sources_from(&self.settings.lyr_sources);
        // 顯示順序:啟用的依使用者順序,再接沒啟用的
        let mut order = enabled.clone();
        order.extend(Source::ALL.iter().filter(|s| !enabled.contains(s)));
        let mut new_enabled = enabled.clone();
        let mut changed = false;
        for (i, src) in order.iter().enumerate() {
            ui.horizontal(|ui| {
                let mut on = enabled.contains(src);
                let label = match src {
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
                    if ui.add_enabled(p > 0, egui::Button::new("↑").small()).on_hover_text(t!("提高優先順序", "Higher priority")).clicked() {
                        new_enabled.swap(p, p - 1);
                        changed = true;
                    }
                }
                let _ = i;
            });
        }
        if changed {
            self.settings.lyr_sources = new_enabled.iter().map(|s| s.id().to_string()).collect();
            self.settings.save();
        }
        let mut tt = self.settings.lyr_to_trad;
        if ui.checkbox(&mut tt, t!("簡體歌詞轉成繁體顯示", "Show Simplified Chinese lyrics in Traditional")).changed() {
            self.settings.lyr_to_trad = tt;
            self.settings.save();
        }
        note(ui, t!("網易雲音樂、QQ 音樂與酷狗不需要註冊,但不是官方開放的介面,可能隨時失效;失效的來源會自動略過。", "NetEase, QQ Music and Kugou need no account but aren't official public APIs and may stop working at any time; failing sources are skipped."));
    }

    /// 歌詞外觀
    fn settings_lyric_style(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new(t!("歌詞外觀", "Lyrics appearance")).strong());
        let mut dirty = false;
        egui::Grid::new("lyr_style").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(t!("字級", "Size"));
            dirty |= ui.add(egui::Slider::new(&mut self.settings.lyr_size, 10.0..=48.0).step_by(1.0).suffix(" px")).changed();
            ui.end_row();
            ui.label(t!("目前這句放大", "Current line scale"));
            dirty |= ui.add(egui::Slider::new(&mut self.settings.lyr_scale, 1.0..=2.0).step_by(0.05).suffix("×")).changed();
            ui.end_row();
            ui.label(t!("動畫", "Animation"));
            egui::ComboBox::from_id_salt("lyr_anim")
                .selected_text(lyr_anim_label(&self.settings.lyr_anim))
                .show_ui(ui, |ui| {
                    for v in ["none", "smooth", "fade", "zoom", "glow"] {
                        dirty |= ui.selectable_value(&mut self.settings.lyr_anim, v.to_string(), lyr_anim_label(v)).changed();
                    }
                });
            ui.end_row();
            ui.label(t!("對齊", "Alignment"));
            ui.horizontal(|ui| {
                dirty |= ui.radio_value(&mut self.settings.lyr_align, "left".to_string(), t!("靠左", "Left")).changed();
                dirty |= ui.radio_value(&mut self.settings.lyr_align, "center".to_string(), t!("置中", "Center")).changed();
            });
            ui.end_row();
            ui.label(t!("字型", "Font"));
            let cur = if self.settings.lyr_font.is_empty() { t!("(預設)", "(default)").to_string() } else { self.settings.lyr_font.clone() };
            egui::ComboBox::from_id_salt("lyr_font").selected_text(cur).width(220.0).height(320.0).show_ui(ui, |ui| {
                dirty |= ui.selectable_value(&mut self.settings.lyr_font, String::new(), t!("(預設)", "(default)")).changed();
                for f in crate::substyle::font_families() {
                    dirty |= ui.selectable_value(&mut self.settings.lyr_font, f.clone(), f.as_str()).changed();
                }
            });
            ui.end_row();
            ui.label(t!("目前這句的顏色", "Current line color"));
            ui.horizontal(|ui| {
                dirty |= ui.color_edit_button_srgb(&mut self.settings.lyr_color).changed();
                if ui.small_button(t!("預設", "Default")).clicked() {
                    self.settings.lyr_color = [0xff, 0x45, 0x45];
                    dirty = true;
                }
            });
            ui.end_row();
        });
        ui.horizontal(|ui| {
            dirty |= ui.checkbox(&mut self.settings.lyr_translation, t!("顯示翻譯(有的話)", "Show translation (when available)")).changed();
            dirty |= ui.checkbox(&mut self.settings.lyr_wrap, t!("長句換行", "Wrap long lines")).changed();
        });
        // 預覽
        let family = if self.lyr_font_loaded.is_some() { egui::FontFamily::Name("lyrics".into()) } else { egui::FontFamily::Proportional };
        let [r, g, b] = self.settings.lyr_color;
        let (desired, _) = ui.allocate_exact_size(egui::Vec2::new(ui.available_width().min(420.0), self.settings.lyr_size * self.settings.lyr_scale * 2.6 + 16.0), egui::Sense::hover());
        let p = ui.painter_at(desired);
        p.rect_filled(desired, 6.0, Color32::from_rgb(20, 22, 28));
        let (x, al) = if self.settings.lyr_align == "center" { (desired.center().x, Align2::CENTER_TOP) } else { (desired.min.x + 10.0, Align2::LEFT_TOP) };
        let big = self.settings.lyr_size * self.settings.lyr_scale;
        p.text(Pos2::new(x, desired.min.y + 8.0), al, t!("塞納河畔 左岸的咖啡  Hello", "We're no strangers to love  你好"), egui::FontId::new(big, family.clone()), Color32::from_rgb(r, g, b));
        p.text(Pos2::new(x, desired.min.y + 14.0 + big * 1.3), al, t!("下一句歌詞", "The next line"), egui::FontId::new(self.settings.lyr_size, family), Color32::from_gray(170));
        if dirty {
            self.settings_dirty = Some(Instant::now());
            self.redraw.store(true, Ordering::Release);
        }
    }

    /// 音樂畫面的動態背景
    fn settings_music_bg(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new(t!("音樂畫面的背景", "Music view background")).strong());
        let mut dirty = false;
        let old_meter = crate::musicbg::wants_meter(&self.settings);
        egui::Grid::new("mbg").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(t!("效果", "Effect"));
            let label = |v: &str| crate::musicbg::EFFECTS.iter().find(|e| e.0 == v).map(|e| if crate::i18n::en() { e.2 } else { e.1 }).unwrap_or("?");
            egui::ComboBox::from_id_salt("mbg_effect").selected_text(label(&self.settings.mbg_effect)).show_ui(ui, |ui| {
                for (v, _, _) in crate::musicbg::EFFECTS {
                    dirty |= ui.selectable_value(&mut self.settings.mbg_effect, v.to_string(), label(v)).changed();
                }
            });
            ui.end_row();
            let on = self.settings.mbg_effect != "off";
            ui.label(t!("顏色", "Colors"));
            ui.add_enabled_ui(on, |ui| {
                ui.horizontal(|ui| {
                    dirty |= ui.radio_value(&mut self.settings.mbg_color, "cover".to_string(), t!("取自封面", "From cover")).changed();
                    dirty |= ui.radio_value(&mut self.settings.mbg_color, "accent".to_string(), t!("歌詞顏色", "Lyrics color")).changed();
                    dirty |= ui.radio_value(&mut self.settings.mbg_color, "custom".to_string(), t!("自訂", "Custom")).changed();
                    if self.settings.mbg_color == "custom" {
                        dirty |= ui.color_edit_button_srgb(&mut self.settings.mbg_custom).changed();
                    }
                });
            });
            ui.end_row();
            for (label, v, lo, hi) in [
                (t!("亮度", "Brightness"), 0usize, 0.0f32, 1.0f32),
                (t!("飽和度", "Saturation"), 1, 0.0, 1.5),
                (t!("模糊 / 柔和", "Blur / softness"), 2, 0.0, 1.0),
                (t!("速度", "Speed"), 3, 0.1, 3.0),
            ] {
                ui.label(label);
                let val = match v {
                    0 => &mut self.settings.mbg_brightness,
                    1 => &mut self.settings.mbg_saturation,
                    2 => &mut self.settings.mbg_blur,
                    _ => &mut self.settings.mbg_speed,
                };
                dirty |= ui.add_enabled(on, egui::Slider::new(val, lo..=hi).step_by(0.05)).changed();
                ui.end_row();
            }
        });
        dirty |= ui
            .add_enabled(self.settings.mbg_effect != "off", egui::Checkbox::new(&mut self.settings.mbg_reactive, t!("隨音樂律動", "React to the music")))
            .on_hover_text(t!("量測播放中的音量讓背景跟著節奏變化(在音訊濾鏡最後加一個量測器,不改變聲音)", "Measures the playing volume so the background follows the beat (adds a meter at the end of the audio filters; the sound isn't changed)"))
            .changed();
        if dirty {
            self.settings_dirty = Some(Instant::now());
            self.redraw.store(true, Ordering::Release);
            if crate::musicbg::wants_meter(&self.settings) != old_meter {
                self.apply_af();
            }
        }
    }

    fn settings_play(&mut self, ui: &mut egui::Ui) {
        section(ui, t!("播放完畢後", "When playback ends"));
        let mut ea = self.settings.end_action.clone();
        for (v, label) in [("stop", t!("停止", "Stop")), ("next", t!("播放下一個", "Play next")), ("loop", t!("單檔循環", "Loop this file"))] {
            ui.radio_value(&mut ea, v.to_string(), label);
        }
        if ea != self.settings.end_action {
            self.settings.end_action = ea;
            self.apply_loop();
            self.settings.save();
        }

        section(ui, t!("播放中再開啟其他檔案時", "Opening another file while playing"));
        let mut om = self.settings.open_mode.clone();
        ui.radio_value(&mut om, "replace".to_string(), t!("在目前視窗播放(取代)", "Play in this window (replace)")).on_hover_text(t!("交給已經開著的播放器,停止原本的影片改播新的", "Hand it to the open player: stop the current video and play the new one"));
        ui.radio_value(&mut om, "new_window".to_string(), t!("開新視窗播放", "Play in a new window"))
            .on_hover_text(t!("每次另開一個視窗;一次選取多個檔案開啟時,合併在同一個新視窗。\n每個視窗約多用 100~300 MB 記憶體", "Open a new window each time; files opened together share one new window.\nEach window uses about 100–300 MB more memory"));
        if om != self.settings.open_mode {
            self.settings.single_instance = om == "replace";
            self.settings.open_mode = om;
            self.settings.save();
        }
        note(ui, t!("從檔案總管點兩下影片、或「開啟檔案」時,如果已經有播放器開著。切換後立即生效。", "When you double-click a video in File Explorer or use 'Open file' while a player is already open. Takes effect immediately."));

        section(ui, t!("音樂", "Music"));
        let mut av = self.settings.audio_view;
        if ui.checkbox(&mut av, t!("播放音樂時顯示封面、歌曲資訊與歌詞", "Show cover, song info and lyrics when playing music")).changed() {
            self.settings.audio_view = av;
            self.settings.save();
        }
        note(ui, t!("歌詞:和音樂檔同資料夾、同檔名的 .lrc 檔。", "Lyrics: a .lrc file with the same name in the same folder as the music file."));
        let mut ym = self.settings.ytmusic_view;
        if ui.checkbox(&mut ym, t!("YouTube Music 的網址也使用音樂畫面", "Use the music view for YouTube Music links")).changed() {
            self.settings.ytmusic_view = ym;
            self.settings.save();
            self.redraw.store(true, Ordering::Release);
        }
        note(ui, t!("music.youtube.com 的歌曲顯示封面、歌曲資訊與歌詞;MV 的影像縮小在封面的位置。", "Songs from music.youtube.com show the cover, song info and lyrics; music videos play small in the cover box."));
        let mut la = self.settings.lrclib_auto;
        if ui.checkbox(&mut la, t!("沒有 .lrc 時,自動線上找歌詞", "Find lyrics online automatically when there's no .lrc file")).changed() {
            self.settings.lrclib_auto = la;
            self.settings.save();
        }
        note(ui, t!("會把歌名、演出者、專輯與長度傳給下面勾選的歌詞網站。找到的歌詞不會存檔(只記住你選了哪個版本)。沒勾選時也能從「設定 → 線上找歌詞」或音樂畫面的「找歌詞…」手動找。", "Sends the title, artist, album and length to the lyrics sites checked below. Found lyrics aren't saved (only which version you picked). When off, you can still search by hand from 'Settings → Find lyrics online' or 'Find lyrics…' in the music view."));
        self.settings_lyric_sources(ui);
        self.settings_lyric_style(ui);
        self.settings_music_bg(ui);

        section(ui, t!("章節", "Chapters"));
        let mut co = self.settings.chapter_osd;
        if ui.checkbox(&mut co, t!("播放跨過章節時顯示名稱", "Show the chapter name when playback crosses a chapter")).changed() {
            self.settings.chapter_osd = co;
            self.settings.save();
        }

        section(ui, t!("略過片段(YouTube / Bilibili,SponsorBlock)", "Skip segments (YouTube / Bilibili, SponsorBlock)"));
        let mut en = self.settings.sponsor_enabled;
        if ui.checkbox(&mut en, t!("略過贊助、開頭、結尾等片段", "Skip sponsors, intros, outros and similar segments")).changed() {
            self.settings.sponsor_enabled = en;
            self.settings.save();
            // 立即套用到正在播放的影片
            if let Some(p) = self.cur_path.clone() {
                self.sponsor_load(&p);
            }
        }
        if en {
            egui::Grid::new("sponsor_modes").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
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
                    egui::ComboBox::from_id_salt(("sponsor_mode", c.key)).selected_text(text).width(170.0).show_ui(ui, |ui| {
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
            note(ui, t!("G:略過目前片段 / 復原剛才的自動略過;Shift+G:跳到精華。片段由 SponsorBlock(YouTube)與 BilibiliSponsorBlock 社群提交,查詢時只送出影片 ID 雜湊的前 4 碼;Bilibili 有片段時另外向 Bilibili 查詢分 P 資訊。也支援 yt-dlp 下載、檔名含 [影片ID] 的本機檔案(長度相符才略過)。Bilibili 的資料量比 YouTube 少很多。", "G: skip the current segment / undo the last auto-skip; Shift+G: jump to the highlight. Segments are submitted by the SponsorBlock (YouTube) and BilibiliSponsorBlock communities; lookups only send the first 4 characters of a hash of the video ID. For Bilibili videos with segments, part info is also fetched from Bilibili. Local files downloaded with yt-dlp whose names contain [video ID] also work (skipped only when the length matches). Bilibili has far less data than YouTube."));
        }
    }

    fn settings_video(&mut self, ui: &mut egui::Ui) {
        section(ui, t!("解碼方式", "Decoding"));
        let mut hw = self.settings.hwdec.clone();
        for (v, label) in [("auto", t!("自動", "Auto")), ("nvdec", "NVIDIA NVDEC"), ("intel", "Intel Quick Sync (QSV)"), ("d3d11va", t!("AMD / 通用 D3D11VA", "AMD / generic D3D11VA")), ("no", t!("軟體解碼", "Software decoding"))] {
            ui.radio_value(&mut hw, v.to_string(), label);
        }
        if hw != self.settings.hwdec {
            self.settings.hwdec = hw;
            self.apply_hwdec();
            self.settings.save();
        }
        let cur = self.hwdec_cur.clone();
        note(ui, tf!("目前使用:{}", "Currently using: {}", hwdec_label(&cur)));
        if self.st.loaded && self.settings.hwdec != "no" && (cur.is_empty() || cur == "no") {
            warn(ui, t!("這支影片沒有用到硬體解碼:可能是編碼格式或顯示卡不支援,或驅動程式過舊。", "This video isn't using hardware decoding: the codec or graphics card may not be supported, or the driver is too old."));
        }

        self.video_opts_ui(ui);
        self.screenshot_settings_ui(ui);

        section(ui, t!("畫面插幀(實驗性)", "Frame interpolation (experimental)"));
        let mut ip = self.settings.interpolation;
        if ui.checkbox(&mut ip, t!("開啟插幀", "Enable interpolation")).on_hover_text(t!("以 display-resample + 幀混合平滑 24/30fps 影片", "Smooths 24/30 fps video with display-resample and frame blending")).changed() {
            self.settings.interpolation = ip;
            self.apply_interpolation();
            self.settings.save();
        }
        note(ui, t!("把相鄰畫格混合,讓 24 / 30 fps 影片在高更新率螢幕上的節奏均勻(減少一頓一頓);不會產生新的動作畫面。", "Blends neighbouring frames so 24 / 30 fps video moves evenly on high-refresh screens (less judder); it doesn't create new motion frames."));
        if self.settings.interpolation {
            let mut hz = self.settings.display_hz;
            let auto_label = match self.detected_hz {
                Some(d) => tf!("自動({d:.2} Hz)", "Auto ({d:.2} Hz)"),
                None => t!("自動(偵測不到,用 60 Hz)", "Auto (not detected, using 60 Hz)").to_string(),
            };
            ui.horizontal(|ui| {
                ui.label(t!("螢幕更新率", "Display refresh rate"));
                let shown = if hz == 0.0 { auto_label.clone() } else { format!("{hz} Hz") };
                egui::ComboBox::from_id_salt("display_hz").selected_text(shown).width(170.0).height(300.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut hz, 0.0, auto_label.clone());
                    for v in [48.0, 50.0, 59.94, 60.0, 72.0, 75.0, 80.0, 85.0, 90.0, 100.0, 119.88, 120.0, 144.0, 155.0, 165.0, 170.0, 175.0, 180.0, 200.0, 240.0, 280.0, 300.0, 360.0, 480.0] {
                        ui.selectable_value(&mut hz, v, format!("{v} Hz"));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(t!("自訂", "Custom"));
                let mut custom = if hz > 0.0 { hz } else { self.effective_hz() };
                if ui.add(egui::DragValue::new(&mut custom).range(24.0..=500.0).speed(0.5).max_decimals(3).suffix(" Hz")).on_hover_text(t!("拖曳或點兩下輸入數值", "Drag, or double-click to type a value")).changed() {
                    hz = custom;
                }
            });
            if (hz - self.settings.display_hz).abs() > 1e-6 {
                self.settings.display_hz = hz;
                self.apply_interpolation();
                self.settings.save();
            }
            note(ui, tf!("目前使用 {:.2} Hz;請設成與螢幕實際更新率相同(建議用「自動」)", "Using {:.2} Hz; set it to your display's actual refresh rate ('Auto' is recommended)", self.effective_hz()));
        }

        section(ui, t!("相容性", "Compatibility"));
        let mut cr = self.settings.compat_render;
        if ui.checkbox(&mut cr, t!("相容渲染模式", "Compatibility rendering")).on_hover_text(t!("畫面出現破圖、黑畫面或花紋時開啟(關閉進階縮放演算法)", "Turn on if the picture shows glitches, black frames or patterns (disables advanced scaling)")).changed() {
            self.settings.compat_render = cr;
            if self.mpv.set_str("gpu-dumb-mode", if cr { "yes" } else { "no" }) {
                self.redraw.store(true, Ordering::Release);
                self.osd(if cr { t!("相容渲染模式: 開", "Compatibility rendering: on") } else { t!("相容渲染模式: 關", "Compatibility rendering: off") });
            } else {
                self.osd(t!("此設定重新啟動後生效", "This setting takes effect after a restart"));
            }
            self.settings.save();
        }
        note(ui, t!("畫面出現破圖、黑畫面或花紋時開啟。", "Turn on if the picture shows glitches, black frames or patterns."));
    }

    fn settings_audio(&mut self, ui: &mut egui::Ui) {
        section(ui, t!("音量平衡", "Volume levelling"));
        let mut an = self.settings.audio_norm.clone();
        ui.radio_value(&mut an, "off".to_string(), t!("關閉", "Off"));
        ui.radio_value(&mut an, "youtube".to_string(), t!("YouTube 標準音量(-14 LUFS)", "YouTube standard loudness (-14 LUFS)")).on_hover_text(t!("即時響度正規化,讓不同影片的音量接近 YouTube 的標準", "Real-time loudness normalization so different videos sound close to YouTube's standard"));
        ui.radio_value(&mut an, "night".to_string(), t!("夜間模式(縮小大小聲差距)", "Night mode (narrower loud/quiet range)"));
        if an != self.settings.audio_norm {
            self.settings.audio_norm = an;
            self.apply_af();
            self.settings.save();
            let label = match self.settings.audio_norm.as_str() {
                "youtube" => t!("YouTube 標準音量", "YouTube standard loudness"),
                "night" => t!("夜間模式", "Night mode"),
                _ => t!("關閉", "Off"),
            };
            self.osd(tf!("音量平衡: {label}", "Volume levelling: {label}"));
        }
        note(ui, t!("YouTube 標準音量:依影片的整體響度自動調整,不同影片聽起來差不多大聲。", "YouTube standard loudness: adjusts to each video's overall loudness so different videos sound about equally loud."));
        self.audio_settings_ui(ui);
    }

    fn settings_windowing(&mut self, ui: &mut egui::Ui) {
        section(ui, "語言 / Language");
        let mut lang = self.settings.lang.clone();
        ui.horizontal(|ui| {
            for (v, label) in crate::i18n::LANGS {
                ui.radio_value(&mut lang, v.to_string(), label);
            }
        });
        if lang != self.settings.lang {
            self.settings.lang = lang;
            crate::i18n::apply(&self.settings.lang);
            self.settings.save();
        }
        note(ui, t!("大部分介面立即切換;少數文字(例如視窗標題)在下一部影片或重新開啟後更新。", "Most of the interface switches right away; a few texts (such as the window title) update with the next video or after reopening."));

        section(ui, t!("介面大小", "Interface size"));
        let mut sc = self.settings.ui_scale;
        ui.horizontal_wrapped(|ui| {
            for v in [0.9f32, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0] {
                ui.selectable_value(&mut sc, v, format!("{:.0}%", v * 100.0));
            }
        });
        if (sc - self.settings.ui_scale).abs() > 1e-4 {
            self.settings.ui_scale = sc;
            self.settings.save();
        }
        note(ui, t!("控制列、選單、設定視窗等文字與按鈕的大小(不影響字幕;字幕大小在「字幕樣式」調整)。", "Size of text and buttons in the control bar, menus and settings window (not subtitles; subtitle size is under 'Subtitle style')."));

        section(ui, t!("最上層顯示", "Always on top"));
        let mut ot = self.settings.on_top.clone();
        for v in ["off", "playing", "always"] {
            ui.radio_value(&mut ot, v.to_string(), on_top_label(v));
        }
        if ot != self.settings.on_top {
            self.settings.on_top = ot;
            self.settings.save();
        }
        note(ui, t!("播放時最上層:播放中蓋在其他視窗上面,暫停或停止後恢復一般。控制列的圖釘按鈕也能切換。", "On top while playing: stays above other windows while playing, back to normal when paused or stopped. The pin button on the control bar also toggles it."));

        section(ui, t!("全螢幕", "Fullscreen"));
        let mut fa = self.settings.fs_animation;
        if ui.checkbox(&mut fa, t!("全螢幕轉場動畫", "Fullscreen transition animation")).changed() {
            self.settings.fs_animation = fa;
            self.settings.save();
        }

        section(ui, t!("系統整合", "System integration"));
        let mut mc = self.settings.media_controls;
        if ui.checkbox(&mut mc, t!("系統媒體控制", "System media controls")).changed() {
            self.settings.media_controls = mc;
            self.settings.save();
        }
        note(ui, t!("在 Windows 的媒體面板(音量浮動視窗、Win11 快速設定)與鎖定畫面顯示標題、縮圖與進度;播放器在背景時,鍵盤與耳機的媒體鍵也能控制。關閉後媒體鍵只在播放器視窗在前景時有效。", "Shows the title, thumbnail and progress in the Windows media flyout (volume flyout, Win11 quick settings) and on the lock screen; keyboard and headset media keys work while the player is in the background. When off, media keys only work while the player window is in front."));
        let mut tp = self.settings.taskbar_progress;
        if ui.checkbox(&mut tp, t!("工作列圖示顯示播放進度", "Show playback progress on the taskbar icon")).changed() {
            self.settings.taskbar_progress = tp;
            self.settings.save();
        }
        note(ui, t!("播放中為綠色、暫停為黃色、載入中為跑馬燈、出錯為紅色。滑鼠移到工作列圖示上時,縮圖下方另有上一個 / 播放暫停 / 下一個按鈕。", "Green while playing, yellow when paused, marquee while loading, red on errors. Hover the taskbar icon for previous / play-pause / next buttons under the thumbnail."));
    }

    fn settings_advanced(&mut self, ui: &mut egui::Ui) {
        section(ui, t!("繪圖後端(重新啟動後生效)", "Rendering backend (takes effect after restart)"));
        let mut rb = self.settings.render_backend.clone();
        ui.radio_value(&mut rb, "d3d11".to_string(), t!("Direct3D 11(ANGLE,建議)", "Direct3D 11 (ANGLE, recommended)")).on_hover_text(t!("AMD / Intel 顯示卡可以直通硬體解碼,效率最好", "AMD / Intel graphics can pass hardware decoding straight through; most efficient"));
        ui.radio_value(&mut rb, "opengl".to_string(), "OpenGL").on_hover_text(t!("Direct3D 11 有問題時使用;NVIDIA 在此模式也能直通硬體解碼", "Use if Direct3D 11 has problems; NVIDIA can also pass hardware decoding through in this mode"));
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
        if want_angle && !self.is_angle && cfg!(windows) && !angle_available() {
            warn(ui, t!("找不到 libEGL.dll / libGLESv2.dll(ANGLE),請重新執行 build.bat 下載。", "libEGL.dll / libGLESv2.dll (ANGLE) not found; run build.bat again to download them."));
        } else if want_angle != self.is_angle && ui.button(t!("立即重新啟動以套用", "Restart now to apply")).clicked() {
            let ctx = ui.ctx().clone();
            self.restart_app(&ctx);
        }

        self.mpv_update_ui(ui);

        section(ui, t!("Bilibili 登入", "Bilibili sign-in"));
        let (mut m, mut f) = (self.settings.bili_cookies.clone(), self.settings.bili_cookies_file.clone());
        if cookie_choice(ui, "bili", t!("不使用(最高 720p、沒有 CC 字幕)", "Don't use (up to 720p, no CC subtitles)"), &mut m, &mut f) {
            self.settings.bili_cookies = m;
            self.settings.bili_cookies_file = f;
            self.bili_cookie_failed = false;
            self.settings.save();
        }
        note(ui, t!("只用在 Bilibili 網址:登入後可播放 1080p 以上(大會員可再更高)與 CC / AI 字幕。播放器會把登入狀態交給 yt-dlp 讀取,不會另外儲存或傳送到其他地方。", "Only used for Bilibili URLs: signed in you can play 1080p and above (higher for premium members) and CC / AI subtitles. The player hands the sign-in state to yt-dlp; it isn't stored or sent anywhere else."));
        note(ui, t!("下一部影片開始生效(正在播的請重新開啟)。", "Takes effect from the next video (reopen the current one)."));

        section(ui, t!("YouTube 登入", "YouTube sign-in"));
        let (mut m, mut f) = (self.settings.yt_cookies.clone(), self.settings.yt_cookies_file.clone());
        if cookie_choice(ui, "yt", t!("不使用", "Don't use"), &mut m, &mut f) {
            self.settings.yt_cookies = m;
            self.settings.yt_cookies_file = f;
            self.yt_cookie_failed = false;
            self.settings.save();
            self.cancel_prefetch(); // 預先解析的結果是用舊設定取得的
        }
        note(ui, t!("只用在 YouTube 網址(含 YouTube Music 與播放清單匯入):YouTube 顯示「Sign in to confirm you're not a bot」而無法播放時使用。播放器會把登入狀態交給 yt-dlp 讀取,不會另外儲存或傳送到其他地方。", "Only used for YouTube URLs (including YouTube Music and playlist import): use it when YouTube shows 'Sign in to confirm you're not a bot' and won't play. The player hands the sign-in state to yt-dlp; it isn't stored or sent anywhere else."));
        if self.settings.yt_cookies != "off" {
            warn(ui, t!("yt-dlp 官方提醒:用帳號的登入狀態讀取 YouTube,帳號有可能被 YouTube 標記。建議用不重要的帳號登入。", "yt-dlp warns: reading YouTube with your account's sign-in state may get the account flagged by YouTube. Use an account you don't care about."));
        }
        note(ui, t!("下一部影片開始生效(正在播的請重新開啟)。", "Takes effect from the next video (reopen the current one)."));

        if cfg!(windows) {
            section(ui, t!("瀏覽器擴充功能", "Browser extension"));
            let reg = crate::native_host::is_registered();
            note(
                ui,
                if reg {
                    t!("狀態:已啟用(支援 Chrome / Edge / Brave 等 Chromium 瀏覽器)", "Status: enabled (Chrome / Edge / Brave and other Chromium browsers)")
                } else {
                    t!("狀態:尚未啟用", "Status: not enabled")
                },
            );
            ui.horizontal_wrapped(|ui| {
                let label = if reg { t!("重新註冊連結", "Re-register link") } else { t!("啟用瀏覽器擴充功能連結", "Enable browser extension link") };
                if ui.button(label).clicked() {
                    match crate::native_host::register() {
                        Ok(_) => self.osd(t!("已啟用瀏覽器擴充功能連結", "Browser extension link enabled")),
                        Err(e) => self.error = Some(e),
                    }
                }
                if reg && ui.button(t!("停用連結", "Disable link")).clicked() {
                    let _ = crate::native_host::unregister();
                    self.osd(t!("已停用瀏覽器擴充功能連結", "Browser extension link disabled"));
                }
                if let Some(dir) = crate::native_host::extension_dir() {
                    if ui.button(t!("開啟擴充功能資料夾", "Open extension folder")).on_hover_text(t!("在檔案總管開啟 browser-extension 資料夾,供瀏覽器載入未封裝項目", "Opens the browser-extension folder in File Explorer, to load it as an unpacked extension")).clicked() {
                        crate::native_host::open_folder(&dir);
                    }
                }
            });
            note(ui, t!("在瀏覽器載入 browser-extension 擴充功能並啟用連結後,對著 YouTube、Bilibili、Twitch 或 Niconico 影片按右鍵即可直接於本播放器開啟。", "After loading the browser-extension extension in your browser and enabling the link, right-click a YouTube, Bilibili, Twitch or Niconico video to open it in this player."));
        }

        section(ui, t!("維護", "Maintenance"));
        if self.ytdlp.is_some() && ui.button(t!("更新 yt-dlp", "Update yt-dlp")).on_hover_text(t!("YouTube 改版導致無法播放時使用", "Use when a YouTube change breaks playback")).clicked() {
            let ctx = ui.ctx().clone();
            self.update_ytdlp(&ctx);
        }
        if cfg!(windows) && ui.button(t!("設為預設播放器…", "Set as default player…")).clicked() {
            self.make_default();
        }
        if ui.button(t!("清除續播記錄", "Clear resume history")).clicked() {
            self.resume.clear();
            self.osd(t!("已清除續播記錄", "Resume history cleared"));
        }
    }
}
