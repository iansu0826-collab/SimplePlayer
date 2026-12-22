//! 沒有開檔案時的首頁,以及長時間載入 / 解析時的進度與「取消」(`docs/plan-v2.0.md` W2)。

use super::*;
use crate::keymap::Act;
use crate::ui_kit::{self, Icon};
use eframe::egui::{CornerRadius, Frame, Margin};

impl App {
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
