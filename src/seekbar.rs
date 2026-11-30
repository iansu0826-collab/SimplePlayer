//! 進度條(刻度、預覽縮圖)與 OSD。

use super::*;
use eframe::egui::{Frame, Margin};

impl App {
    pub(crate) fn seekbar(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click_and_drag());
        let pad = 8.0;
        let (x0, x1) = (rect.left() + pad, rect.right() - pad);
        let cy = rect.center().y;
        let dur = self.st.dur.max(0.0);
        let hovered = resp.hovered() || resp.dragged();
        let x_of = |t: f64| -> f32 { x0 + (x1 - x0) * ((t / dur.max(0.001)).clamp(0.0, 1.0) as f32) };
        let t_of = |x: f32| -> f64 { (((x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64) * dur };

        let th = if hovered { 6.0 } else { 4.0 };
        let track = Rect::from_min_max(Pos2::new(x0, cy - th / 2.0), Pos2::new(x1, cy + th / 2.0));
        let shown = self.drag_t.unwrap_or(self.st.pos);
        let px = x_of(shown);
        let p = ui.painter();
        p.rect_filled(track, th / 2.0, Color32::from_gray(70));
        p.rect_filled(Rect::from_min_max(track.min, Pos2::new(px, track.max.y)), th / 2.0, ACCENT);
        // 略過片段(SponsorBlock):片段畫成色塊,精華時間點畫成較高的刻度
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
        // A-B 循環區段
        if let Some(a) = self.ab.0 {
            let xa = x_of(a);
            let xb = self.ab.1.map(&x_of).unwrap_or(xa + 2.0);
            p.rect_filled(
                Rect::from_min_max(Pos2::new(xa, track.min.y - 3.0), Pos2::new(xb.max(xa + 2.0), track.max.y + 3.0)),
                2.0,
                Color32::from_rgba_unmultiplied(255, 210, 60, 110),
            );
        }
        // 章節刻度:在軌道上切出細縫
        for c in self.chapters.iter().skip_while(|c| c.time <= 0.01) {
            let x = x_of(c.time);
            p.rect_filled(
                Rect::from_min_max(Pos2::new(x - 1.0, track.min.y - 1.0), Pos2::new(x + 1.0, track.max.y + 1.0)),
                0.0,
                Color32::from_rgb(28, 30, 36),
            );
        }
        // 書籤:軌道上方的青色小三角形
        if dur > 0.0 {
            let color = Color32::from_rgb(80, 210, 230);
            for m in self.bookmarks_here() {
                let x = x_of(m.t);
                let y = track.min.y - 2.0;
                p.add(egui::Shape::convex_polygon(
                    vec![Pos2::new(x - 4.0, y - 5.0), Pos2::new(x + 4.0, y - 5.0), Pos2::new(x, y)],
                    color,
                    egui::Stroke::NONE,
                ));
            }
        }
        if hovered {
            p.circle_filled(Pos2::new(px, cy), 6.5, Color32::WHITE);
        }
        if dur <= 0.0 {
            return;
        }

        // 滑鼠位置 → 時間(靠近章節刻度時吸附)
        let ptr = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        let snap = |x: f32, chapters: &[Chapter]| -> Option<usize> {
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
                // 拖曳中以關鍵影格即時 seek(節流),放開後再精確 seek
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
                // 點在書籤附近:跳到書籤的時間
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

        // 預覽(出現 / 消失有淡入淡出;滑鼠離開後用最後一次的內容畫完淡出)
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
                // 游標在書籤附近:預覽顯示書籤備註
                let px_secs = dur / (x1 - x0).max(1.0) as f64;
                let bm = self.bookmark_near(t_of(pp.x), 6.0 * px_secs).map(|m| if m.note.is_empty() { t!("書籤", "Bookmarks").to_string() } else { tf!("書籤:{}", "Bookmark: {}", m.note) });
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
                // 網路串流:每個縮圖都要向伺服器要一段資料,間隔放寬一點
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
        let screen = ctx.content_rect();
        let half = 108.0;
        let cx = x.clamp(screen.left() + half, screen.right() - half);
        egui::Area::new(Id::unique("seek_preview"))
            .order(Order::Tooltip)
            .interactable(false)
            .pivot(Align2::CENTER_BOTTOM)
            // 出現時由下往上浮起一點,消失時反過來
            .fixed_pos(Pos2::new(cx, bar.top() - 4.0 + (1.0 - alpha) * 8.0))
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                Frame::popup(ui.style()).inner_margin(Margin::same(6)).show(ui, |ui| {
                    ui.set_max_width(thumb::THUMB_W as f32);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if let Some(tex) = &tex {
                        let sz = tex.size_vec2();
                        let wpt = thumb::THUMB_W as f32;
                        let h = (wpt * sz.y / sz.x.max(1.0)).min(wpt);
                        ui.image(egui::load::SizedTexture::new(tex.id(), Vec2::new(wpt, h)));
                    }
                    if let Some(title) = &title {
                        ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    }
                    ui.label(RichText::new(fmt_time(t)).monospace());
                });
            });
    }

    // -----------------------------------------------------------------------
    // 疊加層
    // -----------------------------------------------------------------------

    pub(crate) fn paint_osd(&mut self, ctx: &egui::Context, area: Rect) {
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("osd")));
        let draw = |text: &str, pos: Pos2, align_right: bool, size: f32| {
            let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE);
            let sz = galley.size() + Vec2::new(24.0, 12.0);
            let min = if align_right { Pos2::new(pos.x - sz.x, pos.y) } else { pos };
            painter.rect_filled(Rect::from_min_size(min, sz), 8.0, Color32::from_black_alpha(165));
            painter.galley(min + Vec2::new(12.0, 6.0), galley, Color32::WHITE);
        };
        if let Some((txt, t0)) = &self.osd {
            if t0.elapsed() < Duration::from_millis(1400) {
                draw(txt, Pos2::new(area.right() - 14.0, area.top() + 14.0), true, 18.0);
                ctx.request_repaint_after(Duration::from_millis(200));
            } else {
                self.osd = None;
            }
        }
        if let Some((txt, t0)) = &self.chap_osd {
            if t0.elapsed() < Duration::from_millis(2600) {
                draw(txt, Pos2::new(area.left() + 14.0, area.top() + 14.0), false, 22.0);
                ctx.request_repaint_after(Duration::from_millis(200));
            } else {
                self.chap_osd = None;
            }
        }
    }
}
