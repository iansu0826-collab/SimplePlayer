//! 資料驅動操作面板(`layout_bar` 寬度自動收合)、頂部資訊列、影片右鍵選單與未開檔空狀態(對應 `docs/plan-v1.5-ui.md` U2)。

use super::*;
use crate::keymap::Act;
use crate::theme::{BarEntry, BarZone, ControlItem};
use crate::ui_kit::{self, Icon};
use eframe::egui::{Button, CornerRadius, Frame, Margin, Popup, Slider};

/// 各控制項在目前按鈕尺寸下的預估寬度(含相鄰間距)
#[derive(Clone, Copy, Debug)]
pub struct BarWidths {
    pub btn: f32,
    pub play: f32,
    pub seek_pair: f32,
    pub vol_btn: f32,
    pub vol_slider: f32,
    pub time_short: f32,
    pub time_full_extra: f32,
    pub speed_chip: f32,
    pub quality_chip: f32,
    pub ab_chip: f32,
    pub has_chapters: bool,
}

impl BarWidths {
    pub fn for_hit(btn_hit: f32, play_hit: f32, long_video: bool, has_chapters: bool) -> Self {
        Self::for_hit_scaled(btn_hit, play_hit, long_video, has_chapters, 1.0)
    }

    /// `scale` = 高解析度尺寸係數(`theme.scale`);按鈕熱區本身已含係數,這裡把膠囊 / 文字 / 滑桿的固定寬度同步放大
    pub fn for_hit_scaled(btn_hit: f32, play_hit: f32, long_video: bool, has_chapters: bool, scale: f32) -> Self {
        let gap = 4.0;
        let b = btn_hit + gap;
        let sc = |v: f32| (v * scale).round();
        Self {
            btn: b,
            play: play_hit + gap,
            seek_pair: b * 2.0,
            vol_btn: b,
            vol_slider: sc(88.0),
            time_short: sc(if long_video { 66.0 } else { 52.0 }),
            time_full_extra: sc(if long_video { 74.0 } else { 56.0 }),
            speed_chip: sc(56.0),
            quality_chip: sc(58.0),
            ab_chip: sc(44.0),
            has_chapters,
        }
    }

    fn base_cost(&self, item: ControlItem) -> f32 {
        match item {
            ControlItem::PlayPause => self.play,
            ControlItem::Prev | ControlItem::Next | ControlItem::SubAudio | ControlItem::Screenshot | ControlItem::Pin | ControlItem::Mini | ControlItem::Playlist | ControlItem::Fullscreen => self.btn,
            ControlItem::Chapters => if self.has_chapters { self.btn } else { 0.0 },
            ControlItem::SeekStep => self.seek_pair,
            ControlItem::Volume => self.vol_btn,
            ControlItem::Time => self.time_short,
            ControlItem::Speed => self.speed_chip,
            ControlItem::Quality => self.quality_chip,
            ControlItem::AbLoop => self.ab_chip,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarLayout {
    pub left: Vec<ControlItem>,
    pub center: Vec<ControlItem>,
    pub right: Vec<ControlItem>,
    /// 因寬度不足而自動移入「更多 (⋯)」選單的項目(保持優先度高的在前)
    pub overflow: Vec<ControlItem>,
    pub show_vol_slider: bool,
    pub show_full_time: bool,
}

/// 純函式寬度收合演算法:依使用者啟用的項目與可用寬度,從低優先度開始移進 `overflow`,保證最小寬度不重疊
pub fn layout_bar(entries: &[BarEntry], avail_width: f32, w: &BarWidths) -> BarLayout {
    let active: Vec<&BarEntry> = entries
        .iter()
        .filter(|e| e.visible && (e.item != ControlItem::Chapters || w.has_chapters))
        .collect();

    // 預留「更多 (⋯)」按鈕與左右區緩衝間距
    let reserve = w.btn + 20.0;
    let budget = (avail_width - reserve).max(0.0);

    // 先放入必留項目(PlayPause / Prev / Next / Time / Playlist / Fullscreen)
    let mut used: f32 = active
        .iter()
        .filter(|e| e.item.is_mandatory())
        .map(|e| w.base_cost(e.item))
        .sum();

    // 依優先度由高至低嘗試放入可選項目(含「完整總長度文字」與「音量滑桿」兩個附加寬度)
    #[derive(Clone, Copy)]
    enum Cand {
        Item(ControlItem),
        FullTime,
        VolSlider,
    }
    let mut cands: Vec<(u8, usize, Cand, f32)> = Vec::new();
    for (ord, e) in active.iter().enumerate() {
        if !e.item.is_mandatory() {
            cands.push((e.item.priority(), ord, Cand::Item(e.item), w.base_cost(e.item)));
        }
        if e.item == ControlItem::Time {
            cands.push((85, ord, Cand::FullTime, w.time_full_extra));
        }
        if e.item == ControlItem::Volume {
            cands.push((72, ord, Cand::VolSlider, w.vol_slider));
        }
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut accepted = std::collections::HashSet::new();
    for e in &active {
        if e.item.is_mandatory() {
            accepted.insert(e.item);
        }
    }
    let mut show_full_time = false;
    let mut show_vol_slider = false;
    let mut overflow = Vec::new();

    for (_, _, cand, cost) in cands {
        match cand {
            Cand::Item(it) => {
                if used + cost <= budget {
                    used += cost;
                    accepted.insert(it);
                } else {
                    overflow.push(it);
                }
            }
            Cand::FullTime => {
                if used + cost <= budget {
                    used += cost;
                    show_full_time = true;
                }
            }
            Cand::VolSlider => {
                if accepted.contains(&ControlItem::Volume) && used + cost <= budget {
                    used += cost;
                    show_vol_slider = true;
                }
            }
        }
    }

    let mut left = Vec::new();
    let mut center = Vec::new();
    let mut right = Vec::new();
    for e in active {
        if accepted.contains(&e.item) {
            match e.zone {
                BarZone::Left => left.push(e.item),
                BarZone::Center => center.push(e.item),
                BarZone::Right => right.push(e.item),
            }
        }
    }

    BarLayout { left, center, right, overflow, show_vol_slider, show_full_time }
}

impl App {
    #[allow(dead_code)]
    pub(crate) fn controls_ui(&mut self, ui: &mut egui::Ui) {
        self.controls_ui_mode(ui, false);
    }

    pub(crate) fn controls_ui_mode(&mut self, ui: &mut egui::Ui, on_overlay: bool) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        if on_overlay {
            ui.visuals_mut().override_text_color = Some(pal.overlay_text);
        }
        ui.add_space(2.0);
        self.seekbar(ui);
        ui.add_space(2.0);

        let avail_w = ui.available_width();
        let widths = BarWidths::for_hit_scaled(th.button_hit, th.play_hit, self.st.dur >= 3600.0, !self.chapters.is_empty(), th.scale);
        let entries = self.settings.appearance.bar_items.clone();
        let plan = layout_bar(&entries, avail_w, &widths);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // 1. 左區
            for &it in &plan.left {
                self.render_bar_item(ui, it, &plan, on_overlay);
            }

            if !plan.left.is_empty() && !plan.center.is_empty() {
                ui.add_space(4.0);
            }

            // 2. 中區(時間與即時狀態膠囊)
            for &it in &plan.center {
                self.render_bar_item(ui, it, &plan, on_overlay);
            }
            self.render_status_badges(ui, avail_w >= 820.0, on_overlay);

            // 3. 右區(靠右排列:先把最後一項放最右,確保 Fullscreen 在最右角、More 緊鄰在旁)
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let has_fs = plan.right.contains(&ControlItem::Fullscreen);
                if has_fs {
                    self.render_bar_item(ui, ControlItem::Fullscreen, &plan, on_overlay);
                }
                self.render_more_button(ui, &plan.overflow, !plan.show_vol_slider, on_overlay);
                for &it in plan.right.iter().rev() {
                    if it != ControlItem::Fullscreen {
                        self.render_bar_item(ui, it, &plan, on_overlay);
                    }
                }
            });
        });
        ui.add_space(2.0);
    }

    fn render_bar_item(&mut self, ui: &mut egui::Ui, item: ControlItem, plan: &BarLayout, on_overlay: bool) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        let hit = Vec2::splat(th.button_hit);

        match item {
            ControlItem::Prev => {
                let tip = self.with_key(t!("上一個", "Previous"), Act::PrevFile);
                if ui_kit::icon_button_ex(ui, Icon::Prev, 20.0, hit, &tip, on_overlay, false).clicked() {
                    self.prev_file();
                }
            }
            ControlItem::PlayPause => {
                let show_play = !self.st.loaded || self.st.paused;
                let tip = self.with_key(if show_play { t!("播放", "Play") } else { t!("暫停", "Pause") }, Act::PlayPause);
                if ui_kit::play_button(ui, show_play, &tip).clicked() {
                    if !self.st.loaded && !self.playlist.is_empty() {
                        self.play_index(self.idx);
                    } else if !self.st.loaded {
                        self.open_dialog();
                    } else {
                        self.toggle_pause();
                    }
                }
            }
            ControlItem::Next => {
                let tip = self.with_key(t!("下一個", "Next"), Act::NextFile);
                if ui_kit::icon_button_ex(ui, Icon::Next, 20.0, hit, &tip, on_overlay, false).clicked() {
                    self.next_file();
                }
            }
            ControlItem::SeekStep => {
                let tip_b = self.with_key(t!("倒退 5 秒", "Back 5s"), Act::SeekBack5);
                if ui_kit::icon_button_ex(ui, Icon::Rewind5, 20.0, hit, &tip_b, on_overlay, false).clicked() {
                    self.seek_rel(-5.0);
                }
                let tip_f = self.with_key(t!("快轉 5 秒", "Forward 5s"), Act::SeekFwd5);
                if ui_kit::icon_button_ex(ui, Icon::Forward5, 20.0, hit, &tip_f, on_overlay, false).clicked() {
                    self.seek_rel(5.0);
                }
            }
            ControlItem::Volume => {
                let vi = if self.st.mute || self.st.volume <= 0.5 {
                    Icon::VolumeOff
                } else if self.st.volume < 45.0 {
                    Icon::Volume1
                } else {
                    Icon::Volume2
                };
                let tip = self.with_key(&tf!("靜音 ({:.0}%)", "Mute ({:.0}%)", self.st.volume), Act::Mute);
                let r = ui_kit::icon_button_ex(ui, vi, 20.0, hit, &tip, on_overlay, false);
                if r.clicked() {
                    self.toggle_mute();
                }
                if plan.show_vol_slider {
                    let mut vol = if self.st.mute { 0.0 } else { self.st.volume as f32 };
                    ui.spacing_mut().slider_width = 80.0;
                    if ui.add(Slider::new(&mut vol, 0.0..=100.0).show_value(false)).on_hover_text(tf!("音量 {:.0}%", "Volume {:.0}%", self.st.volume)).changed() {
                        if self.st.mute && vol > 0.0 {
                            self.toggle_mute();
                        }
                        self.set_volume(vol as f64);
                    }
                }
            }
            ControlItem::Time => {
                let pos = self.drag_t.unwrap_or(self.st.pos);
                let rem = self.settings.appearance.show_remaining && self.st.dur > 0.0;
                let right_part = if rem {
                    format!("-{}", fmt_time((self.st.dur - pos).max(0.0)))
                } else {
                    fmt_time(self.st.dur)
                };
                let label = if plan.show_full_time {
                    format!("{} / {}", fmt_time(pos), right_part)
                } else {
                    fmt_time(pos)
                };
                let fg = if on_overlay { pal.overlay_text } else { pal.text };
                let r = ui.add(
                    Button::new(RichText::new(label).monospace().color(fg).size(th.type_scale[1]))
                        .frame(false)
                        .min_size(Vec2::new(0.0, 26.0)),
                );
                if r.on_hover_text(t!("點一下切換總長度 / 剩餘時間", "Click to toggle duration / remaining time")).clicked() {
                    self.settings.appearance.show_remaining = !self.settings.appearance.show_remaining;
                    self.settings.save();
                }
            }
            ControlItem::SubAudio => {
                let tip = t!("音軌與字幕", "Audio & subtitles");
                let r = ui_kit::icon_button_ex(ui, Icon::Subtitles, 20.0, hit, tip, on_overlay, false);
                Popup::menu(&r).show(|ui| {
                    self.tracks_popup_ui(ui);
                });
            }
            ControlItem::Speed => {
                let active = (self.st.speed - 1.0).abs() > 1e-4;
                let fg = if active { pal.accent } else if on_overlay { pal.overlay_text } else { pal.text };
                let lbl = format!("{:.2}x", self.st.speed).replace(".00x", ".0x");
                let r = ui.add(
                    Button::new(RichText::new(lbl).color(fg).size(th.type_scale[1]))
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(th.radius.sm))
                        .min_size(Vec2::new(44.0, th.button_hit - 4.0)),
                ).on_hover_text(t!("播放速度 ([ / ])", "Playback speed ([ / ])"));
                ui_kit::draw_focus_ring(ui, r.rect, th.radius.sm, &r);
                Popup::menu(&r).show(|ui| {
                    self.speed_popup_ui(ui);
                });
            }
            ControlItem::Quality => {
                let tip = t!("畫面、比例與串流畫質", "Video, aspect & stream quality");
                let has_ovr = self.net.quality_override.is_some();
                let r = ui_kit::icon_button_ex(ui, Icon::Video, 20.0, hit, tip, on_overlay, has_ovr);
                Popup::menu(&r).show(|ui| {
                    self.quality_popup_ui(ui);
                });
            }
            ControlItem::Chapters => {
                if !self.chapters.is_empty() {
                    let r = ui_kit::icon_button_ex(ui, Icon::Chapters, 20.0, hit, t!("章節選單", "Chapters"), on_overlay, false);
                    Popup::menu(&r).show(|ui| {
                        self.chapters_popup_ui(ui);
                    });
                }
            }
            ControlItem::AbLoop => {
                let (lbl, active) = match self.ab {
                    (Some(_), Some(_)) => ("A-B", true),
                    (Some(_), None) => ("A-", true),
                    _ => ("A-B", false),
                };
                let fg = if active { pal.accent } else if on_overlay { pal.overlay_text } else { pal.text };
                let r = ui.add(
                    Button::new(RichText::new(lbl).color(fg).size(th.type_scale[1]))
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(th.radius.sm))
                        .min_size(Vec2::new(38.0, th.button_hit - 4.0)),
                ).on_hover_text(t!("A-B 循環 (A):按一次設 A 點、再按設 B 點、第三次取消", "A-B loop (A): press once for A, again for B, third time to clear"));
                ui_kit::draw_focus_ring(ui, r.rect, th.radius.sm, &r);
                if r.clicked() {
                    self.ab_cycle();
                }
            }
            ControlItem::Screenshot => {
                let tip = self.with_key(t!("截圖", "Screenshot"), Act::Screenshot);
                if ui_kit::icon_button_ex(ui, Icon::Screenshot, 20.0, hit, &tip, on_overlay, false).clicked() {
                    self.screenshot();
                }
            }
            ControlItem::Pin => {
                let tip = tf!(
                    "最上層顯示:{}(點一下切換:不置頂 → 播放時 → 永遠)",
                    "Always on top: {} (click to cycle: off → while playing → always)",
                    crate::settingswin::on_top_label(&self.settings.on_top)
                );
                if ui_kit::pin_button(ui, &self.settings.on_top, &tip, on_overlay).clicked() {
                    self.cycle_on_top();
                }
            }
            ControlItem::Mini => {
                let tip = self.with_key(t!("迷你模式", "Mini mode"), Act::Mini);
                let ctx = ui.ctx().clone();
                if ui_kit::icon_button_ex(ui, Icon::Mini, 20.0, hit, &tip, on_overlay, false).clicked() {
                    self.toggle_mini(&ctx);
                }
            }
            ControlItem::Playlist => {
                let tip = self.with_key(t!("播放清單", "Playlist"), Act::Playlist);
                if ui_kit::icon_button_ex(ui, Icon::List, 20.0, hit, &tip, on_overlay, self.show_playlist).clicked() {
                    self.toggle_playlist();
                }
            }
            ControlItem::Fullscreen => {
                let fs_icon = if self.fullscreen { Icon::ExitFullscreen } else { Icon::Fullscreen };
                let ctx = ui.ctx().clone();
                let tip = self.with_key(t!("全螢幕(或雙擊畫面)", "Fullscreen (or double-click)"), Act::Fullscreen);
                if ui_kit::icon_button_ex(ui, fs_icon, 20.0, hit, &tip, on_overlay, false).clicked() {
                    self.toggle_fullscreen(&ctx);
                }
            }
        }
    }

    fn render_status_badges(&mut self, ui: &mut egui::Ui, allow_wide: bool, _on_overlay: bool) {
        if !allow_wide {
            return;
        }
        let pal = crate::theme::palette(ui);
        if self.st.buffering {
            let slow = self.cur_path.as_deref().is_some_and(is_url_path) && self.net.is_slow_for_bitrate();
            let label = netstat::format_buffering_label(self.net.buffering_pct, slow);
            ui.label(RichText::new(label).small().color(pal.warning));
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        if let Some(b) = self.sleep.badge() {
            if ui
                .add(Button::new(RichText::new(b).small().color(pal.accent)).frame(false))
                .on_hover_text(t!("睡眠定時(點一下取消)", "Sleep timer (click to cancel)"))
                .clicked()
            {
                self.sleep_set(None);
            }
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        if self.wt.active()
            && ui
                .add(Button::new(RichText::new(t!("● 一起看", "● Together")).small().color(pal.success)).frame(false))
                .on_hover_text(t!("開啟「一起看」視窗", "Open the Watch together window"))
                .clicked()
        {
            self.wt.open = true;
        }
    }

    fn render_more_button(&mut self, ui: &mut egui::Ui, overflow: &[ControlItem], vol_slider_hidden: bool, on_overlay: bool) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        let tip = if overflow.is_empty() {
            t!("更多功能與設定", "More actions & settings").to_string()
        } else {
            tf!("更多功能(已自動收納 {} 個按鈕)", "More ({} controls collapsed)", overflow.len())
        };
        let r = ui_kit::icon_button_ex(ui, Icon::More, 20.0, Vec2::splat(th.button_hit), &tip, on_overlay, false);
        if !overflow.is_empty() {
            ui.painter().circle_filled(Pos2::new(r.rect.right() - 6.0, r.rect.top() + 6.0), 3.0, pal.accent);
        }
        Popup::menu(&r).show(|ui| {
            self.more_popup_ui(ui, overflow, vol_slider_hidden);
        });
    }

    pub(crate) fn speed_popup_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(140.0);
        ui.label(RichText::new(t!("播放速度", "Playback speed")).strong().small());
        for &s in SPEEDS {
            if ui.selectable_label((s - self.st.speed).abs() < 1e-6, format!("{s:.2}x")).clicked() {
                self.set_speed(s);
                ui.close();
            }
        }
    }

    pub(crate) fn chapters_popup_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(220.0);
        let mut jump = None;
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for (i, c) in self.chapters.iter().enumerate() {
                let label = format!("{:02}   {}   {}", i + 1, fmt_time(c.time), c.title);
                if ui.selectable_label(i as i64 == self.st.chapter, label).clicked() {
                    jump = Some(i);
                    ui.close();
                }
            }
        });
        if let Some(i) = jump {
            self.chapter_jump(i);
        }
    }

    pub(crate) fn chapters_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(t!("章節", "Chapters"), |ui| {
            self.chapters_popup_ui(ui);
        });
    }

    fn more_popup_ui(&mut self, ui: &mut egui::Ui, overflow: &[ControlItem], vol_slider_hidden: bool) {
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

    /// 疊在影片頂部的資訊列:顯示標題、來源與快捷圖示(隨閒置自動淡出,可於外觀設定關閉)
    pub(crate) fn top_info_bar_ui(&mut self, ctx: &egui::Context, alpha: f32) -> Rect {
        if !self.st.loaded || !self.settings.appearance.top_bar || self.is_mini() || alpha <= 0.01 {
            return Rect::NOTHING;
        }
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let vr = self.vrect;
        if vr.width() < 120.0 || vr.height() < 80.0 {
            return Rect::NOTHING;
        }
        let title = if !self.st.title.is_empty() {
            self.st.title.clone()
        } else {
            self.cur_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let sub = self.cur_path.as_deref().map(crate::media::media_subtitle).unwrap_or_default();

        let area = egui::Area::new(Id::unique("sp_top_info_bar"))
            .order(Order::Middle)
            .fixed_pos(vr.min)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                Frame::new()
                    .fill(pal.overlay_scrim)
                    .inner_margin(Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.set_width((vr.width() - 28.0).max(80.0));
                        ui.horizontal(|ui| {
                            let right_reserve = 116.0;
                            let text_w = (ui.available_width() - right_reserve).max(60.0);
                            ui.vertical(|ui| {
                                ui.set_max_width(text_w);
                                ui.add(egui::Label::new(RichText::new(title).strong().color(pal.overlay_text).size(th.type_scale[2])).truncate());
                                if !sub.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(sub).color(pal.overlay_text_weak).size(th.type_scale[0])).truncate());
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let mini_tip = self.with_key(t!("迷你模式", "Mini mode"), Act::Mini);
                                if ui_kit::icon_button_ex(ui, Icon::Mini, 18.0, Vec2::splat(32.0), &mini_tip, true, false).clicked() {
                                    let c = ui.ctx().clone();
                                    self.toggle_mini(&c);
                                }
                                let pin_tip = tf!("最上層:{}", "Always on top: {}", crate::settingswin::on_top_label(&self.settings.on_top));
                                if ui_kit::pin_button(ui, &self.settings.on_top, &pin_tip, true).clicked() {
                                    self.cycle_on_top();
                                }
                                let info_tip = self.with_key(t!("播放資訊", "Playback info"), Act::Info);
                                if ui_kit::icon_button_ex(ui, Icon::Info, 18.0, Vec2::splat(32.0), &info_tip, true, self.info.visible).clicked() {
                                    self.toggle_info();
                                }
                            });
                        });
                    });
            });
        area.response.rect
    }

    /// 未開檔時的中央空狀態引導卡 + 長時間載入/解析時的進度與「取消」出口(U2 & U5)
    pub(crate) fn empty_or_loading_ui(&mut self, ctx: &egui::Context) {
        if self.is_mini() || self.vrect.width() < 220.0 || self.vrect.height() < 160.0 {
            return;
        }
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let center = self.vrect.center();

        // 長時間載入狀態(正在解析 YouTube 清單 / 正在掃描大型資料夾 / 尚未解出首張畫面之網路網址)
        let resolving_url = !self.st.loaded && self.cur_path.as_deref().is_some_and(is_url_path) && self.error.is_none();
        if self.yt_loading || self.scanning || resolving_url {
            let mut cancel_clicked = false;
            egui::Area::new(Id::unique("sp_loading_card"))
                .order(Order::Middle)
                .pivot(Align2::CENTER_CENTER)
                .fixed_pos(center)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(pal.overlay_scrim)
                        .stroke(Stroke::new(1.0, Color32::from_white_alpha(40)))
                        .corner_radius(CornerRadius::same(th.radius.lg))
                        .inner_margin(Margin::symmetric(24, 18))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.add_space(8.0);
                                let msg = if self.yt_loading {
                                    t!("正在匯入網路播放清單…", "Importing online playlist…")
                                } else if self.scanning {
                                    t!("正在掃描資料夾媒體…", "Scanning folder for media…")
                                } else if let Some(sr) = &self.stream_retry {
                                    let _ = sr;
                                    t!("連線中斷,正在準備重新連線…", "Connection interrupted; reconnecting…")
                                } else {
                                    t!("正在解析串流網址並建立連線…", "Resolving stream URL and connecting…")
                                };
                                ui.label(RichText::new(msg).color(pal.overlay_text).strong());
                                ui.add_space(10.0);
                                if ui_kit::overlay_secondary_button(ui, t!("取消", "Cancel")).clicked() {
                                    cancel_clicked = true;
                                }
                            });
                        });
                });
            ctx.request_repaint_after(Duration::from_millis(200));
            if cancel_clicked {
                self.cancel_yt_import();
                self.scan_gen += 1;
                self.scanning = false;
                self.stream_retry = None;
                let _ = self.mpv.command(&["stop"]);
                self.cur_path = None;
                self.st.loaded = false;
                self.osd(t!("已取消載入", "Loading cancelled"));
            }
            return;
        }

        if self.st.loaded || self.cur_path.is_some() {
            return;
        }

        let card_w = (self.vrect.width() - 32.0).clamp(240.0, 460.0);
        let recents: Vec<(String, PathBuf, f64, f64)> = self
            .history
            .items()
            .iter()
            .take(3)
            .map(|it| (it.title.clone(), PathBuf::from(&it.path), it.pos, it.dur))
            .collect();
        let mut open_file = false;
        let mut open_url = false;
        let mut play_recent: Option<PathBuf> = None;

        egui::Area::new(Id::unique("sp_empty_state_card"))
            .order(Order::Middle)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(center)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(pal.overlay_scrim)
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(38)))
                    .corner_radius(CornerRadius::same(th.radius.lg))
                    .inner_margin(Margin::same(24))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(card_w);
                            ui.vertical_centered(|ui| {
                                let (ir, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                                ui_kit::paint_icon(ui.painter(), ir, Icon::Play, pal.accent);
                                ui.add_space(8.0);
                                ui.label(RichText::new(t!("準備開始播放", "Ready to play")).size(th.type_scale[4]).strong().color(pal.overlay_text));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(t!(
                                        "拖曳影片、音樂或資料夾到這裡,或按 Ctrl+V 直接貼上網址",
                                        "Drag videos, music or folders here, or press Ctrl+V to paste a URL"
                                    ))
                                    .size(th.type_scale[1])
                                    .color(pal.overlay_text_weak),
                                );
                                ui.add_space(16.0);
                                let btns_id = Id::unique("sp_empty_btns_w");
                                let prev_btns_w = ui.data(|d| d.get_temp::<f32>(btns_id)).unwrap_or(296.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(((card_w - prev_btns_w) * 0.5).max(0.0));
                                    let r1 = ui_kit::primary_button(ui, &self.with_key(t!("開啟檔案…", "Open file…"), Act::OpenFile));
                                    let r2 = ui_kit::overlay_secondary_button(ui, &self.with_key(t!("開啟網址…", "Open URL…"), Act::OpenUrl));
                                    let measured = r2.rect.right() - r1.rect.left();
                                    if (measured - prev_btns_w).abs() > 0.5 {
                                        ui.data_mut(|d| d.insert_temp(btns_id, measured));
                                    }
                                    if r1.clicked() {
                                        open_file = true;
                                    }
                                    if r2.clicked() {
                                        open_url = true;
                                    }
                                });
                            });

                        if !recents.is_empty() && self.vrect.height() >= 340.0 {
                            ui.add_space(16.0);
                            ui.separator();
                            ui.add_space(6.0);
                            ui.label(RichText::new(t!("最近播放(點一下繼續觀看)", "Recently played (click to resume)")).size(th.type_scale[0]).color(pal.overlay_text_weak));
                            ui.add_space(4.0);
                            for (title, path, pos, dur) in recents {
                                let pct = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
                                let row_frame = Frame::new()
                                    .fill(Color32::from_white_alpha(14))
                                    .corner_radius(CornerRadius::same(th.radius.sm))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let tw = (ui.available_width() - 88.0).max(60.0);
                                            ui.add_sized([tw, 18.0], egui::Label::new(RichText::new(&title).color(pal.overlay_text).size(th.type_scale[1])).truncate());
                                            if dur > 0.0 {
                                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                    ui.label(RichText::new(format!("{} / {}", fmt_time(pos), fmt_time(dur))).monospace().size(th.type_scale[0]).color(pal.overlay_text_weak));
                                                });
                                            }
                                        });
                                        if dur > 0.0 {
                                            let (bar_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 2.5), Sense::hover());
                                            ui.painter().rect_filled(bar_r, 1.0, Color32::from_white_alpha(32));
                                            ui.painter().rect_filled(Rect::from_min_size(bar_r.min, Vec2::new(bar_r.width() * pct, bar_r.height())), 1.0, pal.accent);
                                        }
                                    });
                                let ir = ui.interact(row_frame.response.rect, Id::unique(("empty_recent", &path)), Sense::click());
                                if ir.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                if ir.on_hover_text(path.to_string_lossy()).clicked() {
                                    play_recent = Some(path);
                                }
                            }
                        }
                        });
                    });
            });

        if open_file {
            self.open_dialog();
        } else if open_url {
            self.show_url = true;
        } else if let Some(p) = play_recent {
            self.open_paths(vec![p], false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::bar_preset_entries;

    #[test]
    fn layout_bar_collapses_by_priority_without_overlap() {
        let entries = bar_preset_entries("full");
        let w = BarWidths::for_hit(36.0, 40.0, false, true);

        // 1280px 寬視窗:全部展開、無 overflow
        let wide = layout_bar(&entries, 1280.0, &w);
        assert!(wide.overflow.is_empty(), "1280px should fit all items: {:?}", wide.overflow);
        assert!(wide.show_vol_slider);
        assert!(wide.show_full_time);

        // 640px 窄視窗:低優先度(AbLoop 20, Mini 25, Screenshot 30...)先被移進 overflow
        let narrow = layout_bar(&entries, 640.0, &w);
        assert!(!narrow.overflow.is_empty());
        assert!(narrow.overflow.contains(&ControlItem::AbLoop));
        assert!(narrow.left.contains(&ControlItem::PlayPause));
        assert!(narrow.right.contains(&ControlItem::Fullscreen));
        assert!(narrow.right.contains(&ControlItem::Playlist));

        // 480px 極窄視窗:核心必留按鈕依然存在且總寬度不超過預算
        let tiny = layout_bar(&entries, 480.0, &w);
        assert!(tiny.left.contains(&ControlItem::PlayPause));
        assert!(tiny.left.contains(&ControlItem::Prev));
        assert!(tiny.left.contains(&ControlItem::Next));
        assert!(tiny.center.contains(&ControlItem::Time));
        assert!(tiny.right.contains(&ControlItem::Playlist));
        assert!(tiny.right.contains(&ControlItem::Fullscreen));
        assert!(!tiny.show_vol_slider);

        // 驗證任意寬度(360 ..= 1400)下選中項目的總預估寬度不超過可用寬度(360 以上)
        for test_w in [380.0, 480.0, 640.0, 800.0, 1024.0, 1280.0] {
            let res = layout_bar(&entries, test_w, &w);
            let sum: f32 = res
                .left
                .iter()
                .chain(&res.center)
                .chain(&res.right)
                .map(|&it| w.base_cost(it))
                .sum::<f32>()
                + if res.show_vol_slider { w.vol_slider } else { 0.0 }
                + if res.show_full_time { w.time_full_extra } else { 0.0 }
                + w.btn; // More button
            assert!(sum <= test_w + 1.0, "width={test_w} exceeded: sum={sum}");
        }
    }

    #[test]
    fn bar_widths_scale_with_hires_and_never_overflow() {
        let entries = bar_preset_entries("full");
        let base = BarWidths::for_hit(36.0, 40.0, false, true);
        let sc = crate::hires::size_factor(2);
        let hi = BarWidths::for_hit_scaled(crate::hires::scaled(36.0, sc), crate::hires::scaled(40.0, sc), false, true, sc);
        assert!(hi.btn > base.btn && hi.play > base.play && hi.vol_slider > base.vol_slider && hi.time_short > base.time_short);
        // 係數 1.0 與舊函式完全相同
        let same = BarWidths::for_hit_scaled(36.0, 40.0, false, true, 1.0);
        assert_eq!(format!("{same:?}"), format!("{base:?}"));
        // 高解析度的按鈕較大 → 同樣的窄視窗要更早收合,但總寬度仍不超過可用寬度
        let narrow_base = layout_bar(&entries, 640.0, &base);
        let narrow_hi = layout_bar(&entries, 640.0, &hi);
        assert!(narrow_hi.overflow.len() >= narrow_base.overflow.len());
        for test_w in [560.0, 640.0, 800.0, 1024.0, 1280.0, 1920.0] {
            let res = layout_bar(&entries, test_w, &hi);
            let sum: f32 = res.left.iter().chain(&res.center).chain(&res.right).map(|&it| hi.base_cost(it)).sum::<f32>()
                + if res.show_vol_slider { hi.vol_slider } else { 0.0 }
                + if res.show_full_time { hi.time_full_extra } else { 0.0 }
                + hi.btn;
            assert!(sum <= test_w + 1.0, "hires width={test_w} exceeded: sum={sum}");
        }
    }
}
