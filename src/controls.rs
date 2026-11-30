//! 控制列、章節選單、設定選單。

use super::*;
use eframe::egui::{Button, Slider};
use crate::keymap::Act;
use crate::ui::*;

impl App {
    pub(crate) fn controls_ui(&mut self, ui: &mut egui::Ui) {
        ui.visuals_mut().override_text_color = Some(Color32::from_gray(225));
        ui.add_space(2.0);
        self.seekbar(ui);
        ui.add_space(2.0);
        // 視窗寬度不夠時,依重要性依序收起:跳轉按鈕 → 音量滑桿 → 章節 → 速度 → A-B → 總長度 → 音軌 / 畫質 / 設定。
        // 收起的項目(跳轉按鈕除外,有快捷鍵)放進「⋯」選單,不會變成無法操作
        let w = ui.available_width();
        let long = self.st.dur >= 3600.0;
        let fixed = 3.0 * 34.0 + 14.0 + 4.0 * 34.0 + 24.0; // 上一個 / 暫停 / 下一個、全螢幕 / 清單 / 置頂 / 靜音、間距
        // 選單按鈕的寬度依介面語言而不同(英文比中文寬很多):用實際文字量
        let button_w = |ui: &egui::Ui, text: &str| {
            egui::WidgetText::from(text).into_galley(ui, None, f32::INFINITY, egui::TextStyle::Button).size().x + 2.0 * ui.spacing().button_padding.x + 4.0
        };
        let menus_w: f32 = [t!("音軌 / 字幕", "Audio / Subtitles"), t!("畫面", "Video"), t!("設定", "Settings")].iter().map(|s| button_w(ui, s)).sum();
        let more_w = button_w(ui, t!("更多", "More"));
        let mut need = fixed + if long { 150.0 } else { 110.0 } + 94.0 + 84.0 + 36.0 + menus_w;
        let has_ch = !self.chapters.is_empty();
        if has_ch {
            need += 46.0;
        }
        let show_seek = w > need + 160.0;
        let mut drop = |cost: f32| -> bool {
            if need > w {
                need -= cost;
                true
            } else {
                false
            }
        };
        let hide_vol = drop(94.0);
        let hide_ch = has_ch && drop(46.0);
        let hide_speed = drop(84.0);
        let hide_ab = drop(36.0);
        let short_time = drop(if long { 70.0 } else { 50.0 });
        // 三個選單收成一個「更多」
        let fold_menus = drop((menus_w - more_w).max(0.0));
        let overflow = hide_vol || hide_ch || hide_speed || hide_ab || fold_menus;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let tip = self.with_key(t!("上一個", "Previous"), Act::PrevFile);
            if icon_button(ui, Icon::Prev, &tip).clicked() {
                self.prev_file();
            }
            let (icon, tip) = if self.st.paused { (Icon::Play, t!("播放", "Play")) } else { (Icon::Pause, t!("暫停", "Pause")) };
            let tip = self.with_key(tip, Act::PlayPause);
            if icon_button(ui, icon, &tip).clicked() {
                self.toggle_pause();
            }
            let tip = self.with_key(t!("下一個", "Next"), Act::NextFile);
            if icon_button(ui, Icon::Next, &tip).clicked() {
                self.next_file();
            }
            ui.add_space(6.0);
            if show_seek {
                for (label, d) in [("-10", -10.0), ("-5", -5.0), ("+5", 5.0), ("+10", 10.0)] {
                    if ui.add(Button::new(label).min_size(Vec2::new(34.0, 24.0)).frame(false)).clicked() {
                        self.seek_rel(d);
                    }
                }
            }
            ui.add_space(8.0);
            let pos = self.drag_t.unwrap_or(self.st.pos);
            let time = if short_time { fmt_time(pos) } else { format!("{} / {}", fmt_time(pos), fmt_time(self.st.dur)) };
            ui.label(RichText::new(time).monospace()).on_hover_text(format!("{} / {}", fmt_time(pos), fmt_time(self.st.dur)));
            if self.st.buffering && !short_time {
                ui.label(RichText::new(t!("緩衝中…", "Buffering…")).color(ACCENT));
            }
            // 睡眠定時剩下的時間(點一下取消)
            if let Some(b) = self.sleep.badge() {
                if ui.add(Button::new(RichText::new(b).small().color(ACCENT)).frame(false)).on_hover_text(t!("睡眠定時(點一下取消)", "Sleep timer (click to cancel)")).clicked() {
                    self.sleep_set(None);
                }
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
            // 一起看進行中
            if self.wt.active() && ui.add(Button::new(RichText::new(t!("一起看", "Together")).small().color(Color32::from_rgb(110, 200, 120))).frame(false)).on_hover_text(t!("開啟「一起看」視窗", "Open the Watch together window")).clicked() {
                self.wt.open = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let fs_icon = if self.fullscreen { Icon::ExitFullscreen } else { Icon::Fullscreen };
                let ctx = ui.ctx().clone();
                let tip = self.with_key(t!("全螢幕(或雙擊畫面)", "Fullscreen (or double-click)"), Act::Fullscreen);
                if icon_button(ui, fs_icon, &tip).clicked() {
                    self.toggle_fullscreen(&ctx);
                }
                if overflow {
                    ui.menu_button(t!("更多", "More"), |ui| {
                        ui.set_min_width(180.0);
                        if fold_menus {
                            self.tracks_menu(ui);
                            self.quality_menu(ui);
                            self.settings_menu(ui);
                        }
                        if hide_vol {
                            let mut vol = self.st.volume as f32;
                            if ui.add(Slider::new(&mut vol, 0.0..=100.0).text(t!("音量", "Volume"))).changed() {
                                self.set_volume(vol as f64);
                            }
                        }
                        if hide_speed {
                            ui.menu_button(tf!("速度 {:.2}x", "Speed {:.2}x", self.st.speed), |ui| {
                                for &s in SPEEDS {
                                    if ui.selectable_label((s - self.st.speed).abs() < 1e-6, format!("{s:.2}x")).clicked() {
                                        self.set_speed(s);
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if hide_ch {
                            self.chapters_menu(ui);
                        }
                        if hide_ab && ui.button(t!("A-B 循環 (A)", "A-B loop (A)")).clicked() {
                            self.ab_cycle();
                        }
                    })
                    .response
                    .on_hover_text(t!("更多", "More"));
                } else {
                    self.settings_menu(ui);
                    self.quality_menu(ui);
                    self.tracks_menu(ui);
                }
                if overflow && !fold_menus {
                    self.settings_menu(ui);
                    self.quality_menu(ui);
                    self.tracks_menu(ui);
                }
                let tip = self.with_key(t!("播放清單", "Playlist"), Act::Playlist);
                if icon_button(ui, Icon::List, &tip).clicked() {
                    self.toggle_playlist();
                }
                let tip = tf!("最上層顯示:{}(點一下切換:不置頂 → 播放時 → 永遠)", "Always on top: {} (click to cycle: off → while playing → always)", crate::settingswin::on_top_label(&self.settings.on_top));
                if pin_button(ui, &self.settings.on_top, &tip).clicked() {
                    self.cycle_on_top();
                }
                if !hide_ab {
                    let ab_label = match self.ab {
                        (Some(_), Some(_)) => RichText::new("A-B").color(ACCENT).strong(),
                        (Some(_), None) => RichText::new("A-").color(ACCENT),
                        _ => RichText::new("A-B"),
                    };
                    if ui.add(Button::new(ab_label).frame(false)).on_hover_text(t!("A-B 循環 (A):按一次設 A 點、再按設 B 點、第三次取消", "A-B loop (A): press once to set A, again to set B, a third time to clear")).clicked() {
                        self.ab_cycle();
                    }
                }
                if has_ch && !hide_ch {
                    self.chapters_menu(ui);
                }
                if !hide_speed {
                    let mut set = None;
                    egui::ComboBox::from_id_salt("speed")
                        .selected_text(format!("{:.2}x", self.st.speed))
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            for &s in SPEEDS {
                                if ui.selectable_label((s - self.st.speed).abs() < 1e-6, format!("{s:.2}x")).clicked() {
                                    set = Some(s);
                                }
                            }
                        });
                    if let Some(s) = set {
                        self.set_speed(s);
                    }
                }
                if !hide_vol {
                    let mut vol = self.st.volume as f32;
                    ui.spacing_mut().slider_width = 90.0;
                    if ui.add(Slider::new(&mut vol, 0.0..=100.0).show_value(false)).changed() {
                        self.set_volume(vol as f64);
                    }
                }
                let vi = if self.st.mute || self.st.volume <= 0.0 { Icon::VolumeOff } else { Icon::VolumeOn };
                let tip = self.with_key(t!("靜音", "Mute"), Act::Mute);
                if icon_button(ui, vi, &tip).clicked() {
                    self.toggle_mute();
                }
            });
        });
        ui.add_space(2.0);
    }

    /// 章節選單
    pub(crate) fn chapters_menu(&mut self, ui: &mut egui::Ui) {
        let mut jump = None;
        ui.menu_button(t!("章節", "Chapters"), |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, c) in self.chapters.iter().enumerate() {
                    let label = format!("{:02}   {}   {}", i + 1, fmt_time(c.time), c.title);
                    if ui.selectable_label(i as i64 == self.st.chapter, label).clicked() {
                        jump = Some(i);
                        ui.close();
                    }
                }
            });
        });
        if let Some(i) = jump {
            self.chapter_jump(i);
        }
    }

    /// 「設定」選單:開啟設定視窗,加上常用的動作(選項都在設定視窗裡,這裡保持很短)
    pub(crate) fn settings_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(t!("設定", "Settings"), |ui| {
            ui.set_min_width(210.0);
            // 視窗很矮時也能捲動到每一項
            let max_h = (ui.ctx().content_rect().height() - 120.0).max(120.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                if ui.button(RichText::new(self.with_key(t!("偏好設定…", "Preferences…"), Act::Settings)).strong()).clicked() {
                    ui.close();
                    self.show_settings = true;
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
                if ui.button(self.with_key(t!("開新播放器視窗", "New player window"), Act::NewWindow)).on_hover_text(t!("另開一個獨立的播放器,可以同時播放不同的影片", "Open another independent player to play a different video at the same time")).clicked() {
                    ui.close();
                    self.spawn_new_window();
                }
                if ui.button(t!("匯入 YouTube 播放清單…", "Import YouTube playlist…")).on_hover_text(t!("貼上播放清單網址(含 list=)。從清單中某部影片開的網址,會從那部開始播放", "Paste a playlist URL (containing list=). A URL opened from a video in the playlist starts from that video")).clicked() {
                    ui.close();
                    self.show_url = true;
                }
                if ui.button(t!("載入字幕檔…", "Load subtitle file…")).clicked() {
                    ui.close();
                    self.open_sub_dialog();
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
                if ui.button(t!("匯出片段…", "Export clip…")).on_hover_text(t!("把一段影片另存成 MP4 或 GIF(先用 A-B 循環標出範圍最方便)", "Save part of the video as MP4 or GIF (easiest to mark the range with the A-B loop first)")).clicked() {
                    ui.close();
                    self.open_export();
                }
                if ui.button(self.with_key(t!("最近播放…", "Recently played…"), Act::History)).on_hover_text(t!("播放記錄:點兩下從上次的位置繼續", "Playback history: double-click to continue where you left off")).clicked() {
                    ui.close();
                    self.toggle_history();
                }
                if ui.button(self.with_key(t!("書籤…", "Bookmarks…"), Act::BookmarkList)).on_hover_text(t!("在影片裡標記時間點並寫備註;按 B 在目前時間加書籤", "Mark points in the video and add notes; press B to bookmark the current time")).clicked() {
                    ui.close();
                    self.show_bookmarks = true;
                }
                if ui.button(self.with_key(t!("A-B 循環", "A-B loop"), Act::AbLoop)).clicked() {
                    ui.close();
                    self.ab_cycle();
                }
                if ui.button(self.with_key(t!("播放資訊", "Playback info"), Act::Info)).clicked() {
                    ui.close();
                    self.toggle_info();
                }
                if ui.button(self.with_key(t!("迷你模式", "Mini mode"), Act::Mini)).on_hover_text(t!("無邊框的小視窗,永遠在最上層;拖曳畫面移動、拖邊緣調整大小", "Small borderless window that stays on top; drag the video to move it, drag the edges to resize")).clicked() {
                    ui.close();
                    let ctx = ui.ctx().clone();
                    self.toggle_mini(&ctx);
                }
                ui.separator();
                self.sleep_menu(ui);
                let mut ao = self.audio.forced;
                if ui.checkbox(&mut ao, self.with_key(t!("只播放聲音", "Audio only"), Act::AudioOnly)).on_hover_text(t!("關閉畫面、只播放聲音(省電;網址仍會下載影像)", "Turn the picture off and only play sound (saves power; URLs still download the video)")).changed() {
                    self.toggle_audio_only();
                }
                if self.audio_mode().is_some() && ui.button(self.with_key(t!("線上找歌詞…", "Find lyrics online…"), Act::FindLyrics)).on_hover_text(t!("用歌名、演出者與長度到各歌詞網站找同步歌詞,列出所有版本讓你選", "Look up synced lyrics on the lyrics sites by title, artist and length, and list every version to choose from")).clicked() {
                    ui.close();
                    self.audio_online_lyrics(true);
                }
                let remote = if self.remote_ui.running() { t!("手機遙控…(已開啟)", "Phone remote… (on)") } else { t!("手機遙控…", "Phone remote…") };
                if ui.button(remote).on_hover_text(t!("用手機的瀏覽器控制播放(同一個 Wi-Fi)", "Control playback from your phone's browser (same Wi-Fi)")).clicked() {
                    ui.close();
                    self.remote_ui.open = true;
                }
                let wt = if self.wt.active() { t!("一起看…(進行中)", "Watch together… (active)") } else { t!("一起看…", "Watch together…") };
                if ui.button(wt).on_hover_text(t!("和其他電腦同步播放同一部影片", "Play the same video in sync with other computers")).clicked() {
                    ui.close();
                    self.wt.open = true;
                }
                ui.separator();
                if ui.button(self.with_key(t!("快捷鍵說明", "Keyboard shortcuts"), Act::Help)).clicked() {
                    self.show_help = true;
                    ui.close();
                }
            });
        });
    }

    // -----------------------------------------------------------------------
    // 進度條(章節刻度、點擊跳轉、時間 + 縮圖預覽)
    // -----------------------------------------------------------------------
}
