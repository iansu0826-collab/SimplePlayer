//! 選單與說明:控制列「更多(⋯)」選單、影片右鍵選單、快捷鍵說明視窗(`docs/plan-v2.0.md` W3)。

use super::*;
use crate::keymap::Act;
use crate::theme::ControlItem;
use eframe::egui::Slider;

impl App {
    pub(crate) fn more_popup_ui(&mut self, ui: &mut egui::Ui, overflow: &[ControlItem], vol_slider_hidden: bool) {
        ui.set_min_width(224.0);
        let max_h = (ui.ctx().content_rect().height() - 120.0).max(160.0);
        egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
            if !overflow.is_empty() || vol_slider_hidden {
                if vol_slider_hidden || overflow.contains(&ControlItem::Volume) {
                    let mut vol = self.st.volume as f32;
                    if ui.add(Slider::new(&mut vol, 0.0..=100.0).text(t!("音量", "Volume"))).changed() {
                        self.set_volume(vol as f64);
                    }
                }
                for &it in overflow {
                    match it {
                        ControlItem::SubAudio => self.tracks_menu(ui),
                        ControlItem::Quality => self.quality_menu(ui),
                        ControlItem::Speed => {
                            ui.menu_button(tf!("速度 {:.2}x", "Speed {:.2}x", self.st.speed), |ui| {
                                self.speed_popup_ui(ui);
                            });
                        }
                        ControlItem::Chapters => self.chapters_menu(ui),
                        ControlItem::AbLoop => {
                            if ui.button(self.with_key(t!("A-B 循環", "A-B loop"), Act::AbLoop)).clicked() {
                                self.ab_cycle();
                                ui.close();
                            }
                        }
                        ControlItem::Repeat => {
                            ui.menu_button(tf!("重複播放:{}", "Repeat: {}", crate::playback::repeat_label(&self.settings.end_action)), |ui| self.repeat_menu_ui(ui));
                        }
                        ControlItem::SeekStep => {
                            ui.horizontal(|ui| {
                                if ui.button("-10s").clicked() { self.seek_rel(-10.0); }
                                if ui.button("-5s").clicked() { self.seek_rel(-5.0); }
                                if ui.button("+5s").clicked() { self.seek_rel(5.0); }
                                if ui.button("+10s").clicked() { self.seek_rel(10.0); }
                            });
                        }
                        ControlItem::Screenshot => {
                            if ui.button(self.with_key(t!("截圖", "Screenshot"), Act::Screenshot)).clicked() {
                                self.screenshot();
                                ui.close();
                            }
                        }
                        ControlItem::Pin => {
                            if ui.button(tf!("最上層:{}", "On top: {}", crate::settingswin::on_top_label(&self.settings.on_top))).clicked() {
                                self.cycle_on_top();
                                ui.close();
                            }
                        }
                        ControlItem::Mini if ui.button(self.with_key(t!("迷你模式", "Mini mode"), Act::Mini)).clicked() => {
                            let ctx = ui.ctx().clone();
                            self.toggle_mini(&ctx);
                            ui.close();
                        }
                        _ => {}
                    }
                }
                ui.separator();
            }

            if ui.button(RichText::new(self.with_key(t!("指令面板…", "Command palette…"), Act::CommandPalette)).strong()).clicked() {
                ui.close();
                self.toggle_cmd_palette();
            }
            if ui.button(self.with_key(t!("偏好設定…", "Preferences…"), Act::Settings)).clicked() {
                ui.close();
                self.show_settings = true;
            }
            if ui.button(t!("外觀與操作面板自訂…", "Appearance & control bar…")).clicked() {
                ui.close();
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::Appearance;
            }
            ui.separator();
            if ui.button(self.with_key(t!("開啟檔案…", "Open file…"), Act::OpenFile)).clicked() {
                ui.close();
                self.open_dialog();
            }
            if ui.button(self.with_key(t!("開啟網址 / YouTube 清單…", "Open URL / playlist…"), Act::OpenUrl)).clicked() {
                ui.close();
                self.show_url = true;
            }
            if ui.button(self.with_key(t!("開新播放器視窗", "New player window"), Act::NewWindow)).clicked() {
                ui.close();
                self.spawn_new_window();
            }
            ui.separator();
            if ui.button(self.with_key(t!("最近播放…", "Recently played…"), Act::History)).clicked() {
                ui.close();
                self.toggle_history();
            }
            if ui.button(self.with_key(t!("書籤…", "Bookmarks…"), Act::BookmarkList)).clicked() {
                ui.close();
                self.show_bookmarks = true;
            }
            if ui.button(t!("匯出片段…", "Export clip…")).clicked() {
                ui.close();
                self.open_export();
            }
            ui.separator();
            self.sleep_menu(ui);
            let mut ao = self.audio.forced;
            if ui.checkbox(&mut ao, self.with_key(t!("只播放聲音", "Audio only"), Act::AudioOnly)).changed() {
                self.toggle_audio_only();
            }
            let mut ws = self.whisper_active();
            if self.audio_mode().is_none() && ui.checkbox(&mut ws, self.with_key(t!("即時語音字幕(Whisper)", "Live speech subtitles (Whisper)"), Act::WhisperSubs)).changed() {
                self.whisper_toggle();
            }
            if self.audio_mode().is_some() && ui.button(self.with_key(t!("線上找歌詞…", "Find lyrics online…"), Act::FindLyrics)).clicked() {
                ui.close();
                self.audio_online_lyrics(true);
            }
            let remote = if self.remote_ui.running() { t!("手機遙控…(已開啟)", "Phone remote… (on)") } else { t!("手機遙控…", "Phone remote…") };
            if ui.button(remote).clicked() {
                ui.close();
                self.remote_ui.open = true;
            }
            let wt = if self.wt.active() { t!("一起看…(進行中)", "Watch together… (active)") } else { t!("一起看…", "Watch together…") };
            if ui.button(wt).clicked() {
                ui.close();
                self.wt.open = true;
            }
            ui.separator();
            if ui.button(self.with_key(t!("快捷鍵說明", "Keyboard shortcuts"), Act::Help)).clicked() {
                self.show_help = true;
                ui.close();
            }
        });
    }

    /// 影片畫面右鍵情境選單(U2 雅各布定律外部一致性)
    pub(crate) fn video_context_menu_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(216.0);
        let pause_lbl = if self.st.paused { t!("播放", "Play") } else { t!("暫停", "Pause") };
        if ui.button(self.with_key(pause_lbl, Act::PlayPause)).clicked() {
            ui.close();
            self.toggle_pause();
        }
        ui.separator();
        if ui.button(self.with_key(t!("開啟檔案…", "Open file…"), Act::OpenFile)).clicked() {
            ui.close();
            self.open_dialog();
        }
        if ui.button(self.with_key(t!("開啟網址…", "Open URL…"), Act::OpenUrl)).clicked() {
            ui.close();
            self.show_url = true;
        }
        ui.separator();
        self.tracks_menu(ui);
        ui.menu_button(tf!("播放速度 ({:.2}x)", "Speed ({:.2}x)", self.st.speed), |ui| {
            self.speed_popup_ui(ui);
        });
        self.quality_menu(ui);
        if !self.chapters.is_empty() {
            self.chapters_menu(ui);
        }
        ui.separator();
        if ui.button(self.with_key(t!("截圖", "Screenshot"), Act::Screenshot)).clicked() {
            ui.close();
            self.screenshot();
        }
        if ui.button(self.with_key(t!("複製畫面到剪貼簿", "Copy frame to clipboard"), Act::CopyFrame)).clicked() {
            ui.close();
            let ctx = ui.ctx().clone();
            self.copy_frame(&ctx);
        }
        if ui.button(t!("匯出片段…", "Export clip…")).clicked() {
            ui.close();
            self.open_export();
        }
        if ui.button(self.with_key(t!("在此處加入書籤", "Add bookmark here"), Act::BookmarkAdd)).clicked() {
            ui.close();
            self.bookmark_prompt();
        }
        ui.separator();
        if ui.button(self.with_key(t!("播放資訊", "Playback info"), Act::Info)).clicked() {
            ui.close();
            self.toggle_info();
        }
        if ui.button(self.with_key(t!("指令面板…", "Command palette…"), Act::CommandPalette)).clicked() {
            ui.close();
            self.toggle_cmd_palette();
        }
        if ui.button(self.with_key(t!("偏好設定…", "Preferences…"), Act::Settings)).clicked() {
            ui.close();
            self.show_settings = true;
        }
    }

    pub(crate) fn help_window(&mut self, ctx: &egui::Context) {
        if self.show_help {
            let mut open = true;
            let rows = help(&self.keymap);
            let mut edit = false;
            crate::ui_kit::dialog(
                ctx,
                t!("快捷鍵說明", "Keyboard shortcuts"),
                &mut open,
                460.0,
                Some(460.0),
                crate::ui_kit::DialogPos::Center,
                false,
                |ui| {
                    egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 160.0).max(160.0)).show(ui, |ui| {
                        egui::Grid::new("help").num_columns(2).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
                            for (k, v) in rows {
                                ui.label(RichText::new(k).monospace());
                                ui.label(v);
                                ui.end_row();
                            }
                        });
                    });
                    ui.add_space(8.0);
                    if crate::ui_kit::secondary_button(ui, t!("自訂快捷鍵…", "Customize shortcuts…")).clicked() {
                        edit = true;
                    }
                },
            );
            if edit {
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::Keys;
            }
            self.show_help = open;
        }
    }
}

/// 快捷鍵說明:目前設定的按鍵(含自訂),加上滑鼠操作等固定的項目
pub(crate) fn help(km: &crate::keymap::Keymap) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = crate::keymap::ACTIONS
        .iter()
        .filter_map(|d| {
            let k = km.label(d.act);
            (!k.is_empty()).then(|| (k, d.label().to_string()))
        })
        .collect();
    for (k, v) in [
        (t!("單擊畫面", "Click the video"), t!("播放 / 暫停", "Play / pause")),
        (t!("雙擊畫面 / Esc", "Double-click / Esc"), t!("全螢幕 / 離開全螢幕或迷你模式", "Fullscreen / leave fullscreen or mini mode")),
        (t!("滾輪", "Wheel"), t!("音量", "Volume")),
        (t!("觸控板捏合 / Ctrl+滾輪", "Touchpad pinch / Ctrl+wheel"), t!("縮放 (1x ~ 10x)", "Zoom (1x – 10x)")),
        (t!("雙指滑動 / 左鍵拖曳", "Two-finger swipe / left-drag"), t!("平移(縮放後)", "Pan (when zoomed)")),
        (t!("滑鼠中鍵", "Middle click"), t!("重置縮放", "Reset zoom")),
        ("Ctrl+V", t!("貼上網址或檔案路徑直接開啟", "Paste a URL or file path to open it")),
        (t!("右鍵點擊畫面", "Right-click the video"), t!("開啟情境選單", "Open context menu")),
        (t!("拖放", "Drag and drop"), t!("開啟影片或資料夾 (Shift = 加入清單);字幕檔 = 載入字幕", "Open videos or folders (Shift = add to playlist); subtitle file = load subtitles")),
    ] {
        out.push((k.to_string(), v.to_string()));
    }
    out
}
