//! 進度條(已緩衝區段、章節刻度、A-B 標記、書籤標記、預覽縮圖)與覆蓋層 OSD(對應 `docs/plan-v1.5-ui.md` U2)。

use super::*;
use eframe::egui::{CornerRadius, Frame, Margin};

impl App {
    pub(crate) fn seekbar(&mut self, ui: &mut egui::Ui) {
        let th_cfg = crate::theme::theme(ui.ctx());
        let pal = th_cfg.palette;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, crate::hires::scaled(22.0, th_cfg.scale)), Sense::click_and_drag());
        resp.widget_info(|| {
            egui::WidgetInfo::slider(
                true,
                self.st.pos,
                t!("播放進度", "Playback position"),
            )
        });

        let pad = 8.0;
        let (x0, x1) = (rect.left() + pad, (rect.right() - pad).max(rect.left() + pad + 1.0));
        let cy = rect.center().y;
        let dur = self.st.dur.max(0.0);
        let hovered = resp.hovered() || resp.dragged();
        let x_of = |t: f64| -> f32 { x0 + (x1 - x0) * ((t / dur.max(0.001)).clamp(0.0, 1.0) as f32) };
        let t_of = |x: f32| -> f64 { (((x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64) * dur };

        let bold = self.settings.appearance.seekbar_style == "bold";
        let th = th_cfg.scale
            * match (bold, hovered) {
                (false, false) => 4.0,
                (false, true) => 6.0,
                (true, false) => 6.0,
                (true, true) => 8.0,
            };
        let track = Rect::from_min_max(Pos2::new(x0, cy - th / 2.0), Pos2::new(x1, cy + th / 2.0));
        let shown = self.drag_t.unwrap_or(self.st.pos);
        let px = x_of(shown);
        let p = ui.painter();

        // 1. 軌道底色
        p.rect_filled(track, th / 2.0, Color32::from_rgba_unmultiplied(132, 140, 156, 82));

        // 2. 已緩衝區段(v1.4/v1.5 快取秒數視覺化)
        if dur > 0.0 && self.net.cache_duration > 0.15 {
            let buf_end = (self.st.pos + self.net.cache_duration).clamp(0.0, dur);
            let bx0 = x_of(self.st.pos.clamp(0.0, dur));
            let bx1 = x_of(buf_end);
            if bx1 > bx0 + 0.5 {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(bx0, track.min.y), Pos2::new(bx1, track.max.y)),
                    th / 2.0,
                    Color32::from_rgba_unmultiplied(195, 206, 224, 115),
                );
            }
        }

        // 3. 已播放進度(強調色)
        p.rect_filled(Rect::from_min_max(track.min, Pos2::new(px, track.max.y)), th / 2.0, pal.accent);

        // 4. 略過片段(SponsorBlock):片段畫成色塊,精華時間點畫成較高的刻度
        if dur > 0.0 {
            for (a, b, color, poi) in self.sponsor_marks() {
                let xa = x_of(a);
                let r = if poi {
                    Rect::from_min_max(Pos2::new(xa - 1.5, track.min.y - 3.0), Pos2::new(xa + 1.5, track.max.y + 3.0))
                } else {
                    Rect::from_min_max(Pos2::new(xa, track.min.y), Pos2::new(x_of(b).max(xa + 2.0), track.max.y))
                };
                p.rect_filled(r, 1.0, color.gamma_multiply(0.85));
            }
        }

        // 5. A-B 循環區段
        if let Some(a) = self.ab.0 {
            let xa = x_of(a);
            let xb = self.ab.1.map(&x_of).unwrap_or(xa + 2.0);
            let w_col = pal.warning;
            p.rect_filled(
                Rect::from_min_max(Pos2::new(xa, track.min.y - 3.0), Pos2::new(xb.max(xa + 2.0), track.max.y + 3.0)),
                2.0,
                Color32::from_rgba_unmultiplied(w_col.r(), w_col.g(), w_col.b(), 105),
            );
        }

        // 6. 章節刻度:在軌道上切出細縫(可於外觀設定開關)
        if self.settings.appearance.seekbar_chapters {
            let cut_col = pal.surface;
            for c in self.chapters.iter().skip_while(|c| c.time <= 0.01) {
                let x = x_of(c.time);
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(x - 1.0, track.min.y - 1.0), Pos2::new(x + 1.0, track.max.y + 1.0)),
                    0.0,
                    cut_col,
                );
            }
        }

        // 7. 書籤:軌道上方的小倒三角標記
        if dur > 0.0 {
            let bm_col = pal.focus;
            for m in self.bookmarks_here() {
                let x = x_of(m.t);
                let y = track.min.y - 2.0;
                p.add(egui::Shape::convex_polygon(
                    vec![Pos2::new(x - 4.0, y - 5.0), Pos2::new(x + 4.0, y - 5.0), Pos2::new(x, y)],
                    bm_col,
                    egui::Stroke::NONE,
                ));
            }
        }

        if hovered {
            p.circle_filled(Pos2::new(px, cy), th + 1.0, pal.accent);
            p.circle_stroke(Pos2::new(px, cy), th + 1.0, Stroke::new(1.8, Color32::WHITE));
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        crate::ui_kit::draw_focus_ring(ui, rect.shrink2(Vec2::new(4.0, 2.0)), 4, &resp);

        if dur <= 0.0 {
            return;
        }

        // 滑鼠位置 → 時間(靠近章節刻度時吸附)
        let ptr = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        let snap_enabled = self.settings.appearance.seekbar_chapters;
        let snap = |x: f32, chapters: &[Chapter]| -> Option<usize> {
            if !snap_enabled {
                return None;
            }
            chapters
                .iter()
                .enumerate()
                .map(|(i, c)| (i, (x_of(c.time) - x).abs()))
                .filter(|(_, d)| *d <= 6.0)
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .map(|(i, _)| i)
        };

        if resp.drag_started() || resp.dragged() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let t = t_of(pp.x);
                self.drag_t = Some(t);
                if self.last_drag_seek.elapsed() >= Duration::from_millis(45) && (t - self.last_drag_sent).abs() > 0.05 {
                    self.seek_abs(t, false);
                    self.last_drag_seek = Instant::now();
                    self.last_drag_sent = t;
                }
            }
        } else if resp.drag_stopped() {
            if let Some(t) = self.drag_t.take() {
                self.seek_abs(t, true);
            }
            self.last_drag_sent = -1.0;
        } else if resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let px_secs = dur / (x1 - x0).max(1.0) as f64;
                if let Some(m) = self.bookmark_near(t_of(pp.x), 6.0 * px_secs) {
                    self.seek_abs(m.t, true);
                } else if let Some(i) = snap(pp.x, &self.chapters) {
                    self.chapter_jump(i);
                } else {
                    self.seek_abs(t_of(pp.x), true);
                }
            }
        }

        // 預覽(出現 / 消失有淡入淡出)
        let showing = ptr.is_some() && hovered;
        let alpha = ui.ctx().animate_bool_with_time(Id::unique("seek_preview_vis"), showing, 0.14);
        if let Some(pp) = ptr {
            if hovered {
                let snapped = if self.drag_t.is_some() { None } else { snap(pp.x, &self.chapters) };
                let t = match snapped {
                    Some(i) => self.chapters[i].time,
                    None => t_of(pp.x),
                };
                let title = snapped
                    .map(|i| self.chapters[i].title.clone())
                    .or_else(|| self.chapters.iter().rposition(|c| c.time <= t + 0.05).map(|i| self.chapters[i].title.clone()));
                let px_secs = dur / (x1 - x0).max(1.0) as f64;
                let bm = self.bookmark_near(t_of(pp.x), 6.0 * px_secs).map(|m| {
                    if m.note.is_empty() {
                        t!("書籤", "Bookmark").to_string()
                    } else {
                        tf!("書籤:{}", "Bookmark: {}", m.note)
                    }
                });
                let title = match (bm, title) {
                    (Some(b), Some(c)) => Some(format!("{b} · {c}")),
                    (Some(b), None) => Some(b),
                    (None, c) => c,
                };
                let title = match (title, self.sponsor_label_at(t)) {
                    (Some(c), Some(s)) => Some(format!("{c} · {s}")),
                    (None, Some(s)) => Some(s.to_string()),
                    (c, None) => c,
                };
                let stream = self.cur_path.as_deref().is_some_and(is_url_path);
                let step = if stream { (dur / 150.0).max(2.0) } else { (dur / 600.0).max(0.5) };
                let bucket = ((t / step).round() * step).clamp(0.0, (dur - 0.3).max(0.0));
                let key = (bucket * 1000.0).round() as i64;
                if key != self.last_thumb_req && !self.thumb_cache.contains_key(&key) {
                    self.thumbs.request(bucket);
                }
                self.last_thumb_req = key;
                let tex = self.thumb_cache.get(&key).cloned().or_else(|| self.last_thumb.clone());
                self.preview_last = Some((x_of(t), t, title, tex));
            }
        }
        if alpha > 0.01 {
            if let Some((x, t, title, tex)) = self.preview_last.clone() {
                self.paint_preview(ui.ctx(), rect, x, t, title, tex, alpha);
            }
        } else if !showing {
            self.preview_last = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_preview(&self, ctx: &egui::Context, bar: Rect, x: f32, t: f64, title: Option<String>, tex: Option<TextureHandle>, alpha: f32) {
        let th = crate::theme::theme(ctx);
        let p = th.palette;
        let screen = ctx.content_rect();
        let wpt = thumb::THUMB_W as f32 * th.scale;
        let half = wpt / 2.0 + 8.0;
        let cx = x.clamp(screen.left() + half, (screen.right() - half).max(screen.left() + half));
        egui::Area::new(Id::unique("seek_preview"))
            .order(Order::Tooltip)
            .interactable(false)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(Pos2::new(cx, bar.top() - 4.0 + (1.0 - alpha) * 8.0))
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                Frame::new()
                    .fill(p.overlay_scrim)
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(42)))
                    .corner_radius(CornerRadius::same(th.radius.md))
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_max_width(wpt);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        if let Some(tex) = &tex {
                            let sz = tex.size_vec2();
                            let h = (wpt * sz.y / sz.x.max(1.0)).min(wpt);
                            ui.image(egui::load::SizedTexture::new(tex.id(), Vec2::new(wpt, h)));
                        }
                        if let Some(title) = &title {
                            ui.add(egui::Label::new(RichText::new(title).strong().color(p.overlay_text).size(th.type_scale[1])).truncate());
                        }
                        ui.label(RichText::new(fmt_time(t)).monospace().color(p.overlay_text).size(th.type_scale[1]));
                    });
            });
    }

    pub(crate) fn paint_osd(&mut self, ctx: &egui::Context, area: Rect) {
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let top_pad = if self.settings.appearance.top_bar && !self.is_mini() && self.st.loaded { 48.0 } else { 14.0 } * th.scale;
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("osd")));
        let pad = Vec2::new(12.0, 6.0) * th.scale;
        let draw = |text: &str, pos: Pos2, align_right: bool, size: f32| {
            let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(size), pal.overlay_text);
            let sz = galley.size() + pad * 2.0;
            let min = if align_right { Pos2::new(pos.x - sz.x, pos.y) } else { pos };
            let r = Rect::from_min_size(min, sz);
            painter.rect_filled(r, CornerRadius::same(th.radius.md), pal.overlay_scrim);
            painter.rect_stroke(r, CornerRadius::same(th.radius.md), Stroke::new(1.0, Color32::from_white_alpha(36)), egui::StrokeKind::Inside);
            painter.galley(min + pad, galley, pal.overlay_text);
        };
        if let Some((txt, t0)) = &self.osd {
            if t0.elapsed() < Duration::from_millis(1500) {
                draw(txt, Pos2::new(area.right() - 16.0, area.top() + top_pad), true, th.type_scale[3]);
                ctx.request_repaint_after(Duration::from_millis(200));
            } else {
                self.osd = None;
            }
        }
        if let Some((txt, t0)) = &self.chap_osd {
            if t0.elapsed() < Duration::from_millis(2600) {
                draw(txt, Pos2::new(area.left() + 16.0, area.top() + top_pad), false, th.type_scale[4]);
                ctx.request_repaint_after(Duration::from_millis(200));
            } else {
                self.chap_osd = None;
            }
        }
    }
}
