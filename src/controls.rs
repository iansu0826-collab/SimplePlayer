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
            ControlItem::Prev | ControlItem::Next | ControlItem::SubAudio | ControlItem::Repeat | ControlItem::Screenshot | ControlItem::Pin | ControlItem::Mini | ControlItem::Playlist | ControlItem::Fullscreen => self.btn,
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

/// 疊在影片上的控制列 / 頂部資訊的外觀
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum OverlayLook {
    /// 實底(高對比主題的漸層樣式、固定控制列時的頂部資訊)
    Solid,
    Gradient,
    Float,
}

/// 頂部資訊列的 Area(OSD 依它的位置排在下面)
pub const TOP_INFO_ID: &str = "sp_top_info_bar";

/// 懸浮面板離影片邊緣的距離與最大寬度
const FLOAT_MARGIN: f32 = 14.0;
const FLOAT_MAX_W: f32 = 900.0;

fn float_width(avail: f32, scale: f32) -> f32 {
    (avail - FLOAT_MARGIN * 2.0).min(FLOAT_MAX_W * scale).max(160.0)
}

/// 漸層在離影片邊緣 `dist` 處的濃度(1 = 最濃):文字所在的 `solid` 高度內維持最濃,之後平滑淡到 0
fn scrim_strength(dist: f32, solid: f32, fade: f32) -> f32 {
    let t = ((dist - solid) / fade.max(1.0)).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// 漸層最濃處的顏色:沿用設定的不透明度,但至少 72%,全白畫面上的次要文字才有 4.5:1
fn scrim_color(scrim: Color32) -> Color32 {
    const MIN_ALPHA: f32 = 0.72 * 255.0;
    scrim.gamma_multiply((MIN_ALPHA / f32::from(scrim.a()).max(1.0)).max(1.0))
}

/// 從 `area` 的上緣(`top`)或下緣開始的漸層
fn paint_scrim(p: &egui::Painter, area: Rect, top: bool, solid: f32, fade: f32, scrim: Color32) {
    const STEPS: usize = 12;
    let col = scrim_color(scrim);
    let fade = fade.min((area.height() * 0.4 - solid).max(1.0));
    let mut mesh = egui::Mesh::default();
    let mut row = |dist: f32| {
        let y = if top { area.top() + dist } else { area.bottom() - dist };
        let c = col.gamma_multiply(scrim_strength(dist, solid, fade));
        mesh.colored_vertex(Pos2::new(area.left(), y), c);
        mesh.colored_vertex(Pos2::new(area.right(), y), c);
    };
    row(0.0);
    for i in 0..=STEPS {
        row(solid + fade * i as f32 / STEPS as f32);
    }
    for i in 0..=STEPS as u32 {
        mesh.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
        mesh.add_triangle(i * 2 + 1, i * 2 + 3, i * 2 + 2);
    }
    p.with_clip_rect(area).add(egui::Shape::mesh(mesh));
}

/// 懸浮面板的底:圓角、細框與陰影
fn float_frame(th: &crate::theme::Theme) -> Frame {
    Frame::new()
        .fill(th.palette.overlay_scrim)
        .stroke(Stroke::new(1.0, if th.high_contrast { th.palette.border } else { Color32::from_white_alpha(30) }))
        .corner_radius(CornerRadius::same(th.radius.lg))
        .shadow(egui::Shadow { offset: [0, 6], blur: 16, spread: 0, color: Color32::from_black_alpha(92) })
}

/// 重複播放的圖示與是否啟用
pub(crate) fn repeat_icon(mode: &str) -> (Icon, bool) {
    match mode {
        "loop_all" => (Icon::RepeatAll, true),
        "loop" => (Icon::RepeatOne, true),
        _ => (Icon::RepeatOff, false),
    }
}

impl App {
    /// 控制列是不是疊在影片上(全螢幕,或視窗模式設成疊加)
    pub(crate) fn overlay_bar(&self) -> bool {
        self.fs_layout() || self.settings.appearance.window_bar == "overlay"
    }

    pub(crate) fn overlay_look(&self, th: &crate::theme::Theme) -> OverlayLook {
        if !self.overlay_bar() {
            OverlayLook::Solid
        } else if self.settings.appearance.overlay_style == "float" {
            OverlayLook::Float
        } else if th.high_contrast {
            OverlayLook::Solid
        } else {
            OverlayLook::Gradient
        }
    }

    /// 全螢幕 / 視窗疊加的控制列(`alpha` = 淡入淡出)。回傳控制項所在的範圍:
    /// 漸層往上淡出的部分只是畫在外面,不算在內,點下去仍是點影片
    pub(crate) fn overlay_controls_ui(&mut self, ctx: &egui::Context, alpha: f32, fs: bool) -> Rect {
        let th = crate::theme::theme(ctx);
        let target = if fs { ctx.content_rect() } else { self.vrect };
        let look = self.overlay_look(&th);
        // (左右留白, 下方留白, 外框)
        let (w, bottom, frame) = match look {
            OverlayLook::Gradient => (target.width(), 0.0, Frame::new()),
            OverlayLook::Float => (float_width(target.width(), th.scale), FLOAT_MARGIN, float_frame(&th)),
            OverlayLook::Solid if fs => (target.width(), 0.0, Frame::new().fill(th.palette.overlay_scrim)),
            OverlayLook::Solid => (target.width() - 20.0, 10.0, Frame::new().fill(th.palette.overlay_scrim).corner_radius(CornerRadius::same(th.radius.lg))),
        };
        egui::Area::new(Id::unique("fs_controls"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(target.center().x - w / 2.0, target.bottom() - bottom))
            .pivot(Align2::LEFT_BOTTOM)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                if look == OverlayLook::Gradient {
                    // 按鈕列與進度條維持最濃,再往上淡出
                    paint_scrim(ui.painter(), target, false, th.play_hit + 12.0 + 18.0 * th.scale, 90.0 * th.scale, th.palette.overlay_scrim);
                }
                frame.inner_margin(Margin::symmetric(12, 4)).show(ui, |ui| {
                    ui.set_width((w - 24.0).max(160.0));
                    self.controls_ui_mode(ui, true);
                });
            })
            .response
            .rect
    }

    /// 重複播放的四種模式(按鈕右鍵、「更多」選單共用)
    pub(crate) fn repeat_menu_ui(&mut self, ui: &mut egui::Ui) {
        for mode in ["next", "loop_all", "loop", "stop"] {
            if ui_kit::MenuItem::new(repeat_icon(mode).0, crate::playback::repeat_label(mode)).checked(self.settings.end_action == mode).show(ui).clicked() {
                self.set_end_action(mode);
                ui.close();
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn controls_ui(&mut self, ui: &mut egui::Ui) {
        self.controls_ui_mode(ui, false);
    }

    pub(crate) fn controls_ui_mode(&mut self, ui: &mut egui::Ui, on_overlay: bool) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        if on_overlay {
            ui.visuals_mut().override_text_color = Some(pal.overlay_text);
            // 音量滑桿的軌道:主題的底色在深色覆蓋層上看不見(深色)或太刺眼(淺色)
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::from_white_alpha(56);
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
            ControlItem::Repeat => {
                use crate::playback::{next_repeat, repeat_label};
                let mode = self.settings.end_action.as_str();
                let (icon, on) = repeat_icon(mode);
                let text = tf!("重複播放:{}(點一下:{};右鍵:全部選項)", "Repeat: {} (click: {}; right-click: all options)", repeat_label(mode), repeat_label(next_repeat(mode)));
                let tip = self.with_key(&text, Act::Repeat);
                let r = ui_kit::icon_button_ex(ui, icon, 20.0, hit, &tip, on_overlay, on);
                if r.clicked() {
                    self.cycle_repeat();
                }
                r.context_menu(|ui| self.repeat_menu_ui(ui));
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
        crate::menus::debug_open_menu(&r, "more");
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
        ui_kit::MenuItem::new(Icon::Chapters, t!("章節", "Chapters")).submenu(ui, |ui| {
            self.chapters_popup_ui(ui);
        });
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

        let look = self.overlay_look(&th);
        let (w, pos, frame) = match look {
            OverlayLook::Solid => (vr.width(), vr.min, Frame::new().fill(pal.overlay_scrim)),
            OverlayLook::Gradient => (vr.width(), vr.min, Frame::new()),
            OverlayLook::Float => {
                let w = float_width(vr.width(), th.scale);
                (w, Pos2::new(vr.center().x - w / 2.0, vr.top() + FLOAT_MARGIN), float_frame(&th))
            }
        };
        let area = egui::Area::new(Id::unique(TOP_INFO_ID))
            .order(Order::Middle)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                if look == OverlayLook::Gradient {
                    paint_scrim(ui.painter(), vr, true, th.button_hit + 14.0, 80.0 * th.scale, pal.overlay_scrim);
                }
                frame
                    .inner_margin(Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.set_width((w - 28.0).max(80.0));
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
    fn gradient_text_rows_are_readable_on_white_video() {
        use crate::theme::{composite_over, contrast_ratio, Appearance};
        for mode in ["dark", "light", "oled"] {
            for opacity in [0.60, 0.72, 0.85, 0.98] {
                let app = Appearance { theme: mode.into(), bar_opacity: opacity, ..Appearance::default() };
                for tier in [0, 2] {
                    let th = crate::theme::build_theme_hires(&app, true, tier);
                    let p = th.palette;
                    let at = |dist: f32, solid: f32, fade: f32| composite_over(scrim_color(p.overlay_scrim).gamma_multiply(scrim_strength(dist, solid, fade)), Color32::WHITE);
                    // 按鈕列:4px 外距 + 2px 間距 + 按鈕高;時間文字與圖示都在這個高度以內
                    let (solid, fade) = (th.play_hit + 12.0 + 18.0 * th.scale, 90.0 * th.scale);
                    for dist in [0.0, 6.0 + th.play_hit / 2.0, 6.0 + th.play_hit] {
                        let bg = at(dist, solid, fade);
                        for fg in [p.overlay_text, p.overlay_text_weak] {
                            let c = contrast_ratio(fg, bg);
                            assert!(c >= 4.5, "{mode} {opacity} dist {dist}: {c:.2}");
                        }
                    }
                    // 進度條那一列(中心約在按鈕列上方 13px):預設不透明度下已播放的部分至少 3:1(非文字)
                    let c = contrast_ratio(p.accent, at(th.play_hit + 8.0 + 13.0 * th.scale, solid, fade));
                    assert!(c >= 3.0 || opacity < 0.85 || mode == "light", "seekbar row {c:.2}");
                    // 頂部資訊:標題與副標題都在按鈕高度內
                    let c = contrast_ratio(p.overlay_text_weak, at(12.0 + th.button_hit, th.button_hit + 14.0, 80.0));
                    assert!(c >= 4.5, "top info {c:.2}");
                }
            }
        }
    }

    #[test]
    fn gradient_fades_smoothly_to_nothing() {
        let s: Vec<f32> = (0..=200).map(|d| scrim_strength(d as f32, 50.0, 100.0)).collect();
        assert!(s[..=50].iter().all(|v| *v == 1.0));
        assert!(s.windows(2).all(|w| w[1] <= w[0] && w[0] - w[1] < 0.02), "no visible edge");
        assert_eq!(s[150], 0.0);
    }

    #[test]
    fn floating_panel_has_a_width_limit() {
        assert_eq!(float_width(1920.0, 1.0), 900.0);
        assert_eq!(float_width(1920.0, 1.2), 1080.0);
        assert_eq!(float_width(480.0, 1.0), 480.0 - FLOAT_MARGIN * 2.0);
    }

    #[test]
    fn repeat_modes_have_distinct_icons() {
        let icons: Vec<Icon> = ["next", "loop_all", "loop"].iter().map(|m| repeat_icon(m).0).collect();
        assert!(icons[0] != icons[1] && icons[1] != icons[2] && icons[0] != icons[2]);
        assert!(!repeat_icon("stop").1);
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
