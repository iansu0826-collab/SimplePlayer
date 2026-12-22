//! 進度條(已緩衝區段、章節刻度、A-B 標記、書籤標記、預覽縮圖)(對應 `docs/plan-v1.5-ui.md` U2)。

use super::*;
use eframe::egui::{CornerRadius, Frame, Margin};

/// 分段之間的縫隙,以及每段最少看得到的寬度(太密的章節合併成一段)
const SEG_GAP: f32 = 2.0;
const SEG_MIN: f32 = 3.0;

/// 把 `x0..x1` 在每個章節位置(由小到大)切開;會切出小於 `SEG_MIN` 的段就不切
fn split_segments(cuts: impl Iterator<Item = f32>, x0: f32, x1: f32, gap: f32) -> Vec<(f32, f32)> {
    let half = gap / 2.0;
    let mut out = Vec::new();
    let mut left = x0;
    for x in cuts {
        if x - half - left >= SEG_MIN && x1 - x - half >= SEG_MIN {
            out.push((left, x - half));
            left = x + half;
        }
    }
    out.push((left, x1));
    out
}

/// 進度條的一段
struct Seg {
    l: f32,
    r: f32,
    /// 目前的粗細
    h: f32,
}

/// `a..b` 落在各段裡的部分:(矩形, 左端圓角, 右端圓角)。段和段相接的那一端只留 1px 圓角
fn clip_to_segments(segs: &[Seg], cy: f32, a: f32, b: f32) -> impl Iterator<Item = (Rect, u8, u8)> + '_ {
    let last = segs.len() - 1;
    let from = segs.partition_point(|s| s.r <= a);
    segs.iter().enumerate().skip(from).take_while(move |(_, s)| s.l < b).filter_map(move |(i, s)| {
        let (l, r) = (a.max(s.l), b.min(s.r));
        let round = (s.h / 2.0).round() as u8;
        let left = if i > 0 && l == s.l { 1 } else { round };
        let right = if i < last && r == s.r { 1 } else { round };
        (r > l).then(|| (Rect::from_min_max(Pos2::new(l, cy - s.h / 2.0), Pos2::new(r, cy + s.h / 2.0)), left, right))
    })
}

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

        // 粗細:平常 / 滑過 / 滑過的那一章(有章節時)
        let (rest, over, focus) = if self.settings.appearance.seekbar_style == "bold" { (6.0, 8.0, 11.0) } else { (4.0, 6.0, 9.0) };
        let hv = ui.ctx().animate_bool_with_time(resp.id.with("thick"), hovered, crate::motion::secs(crate::motion::NORMAL));
        let th = th_cfg.scale * egui::lerp(rest..=over, hv);

        // 有章節時分段顯示(可於外觀設定關閉);沒有章節就是一整段
        let split = dur > 0.0 && self.settings.appearance.seekbar_chapters;
        let cuts = self.chapters.iter().filter(|c| split && c.time > 0.01).map(|c| x_of(c.time));
        let spans = split_segments(cuts, x0, x1, SEG_GAP * th_cfg.scale);
        let ptr_x = resp.hover_pos().or_else(|| resp.interact_pointer_pos()).filter(|_| hovered).map(|p| p.x.clamp(x0, x1));
        let animate = spans.len() > 1 && hv > 0.0;
        let hot = ptr_x.map(|x| spans.partition_point(|s| s.1 < x));
        let segs: Vec<Seg> = spans
            .iter()
            .enumerate()
            .map(|(i, &(l, r))| {
                let k = if animate { ui.ctx().animate_bool_with_time(resp.id.with(("seg", i)), hot == Some(i), crate::motion::secs(crate::motion::FAST)) } else { 0.0 };
                Seg { l, r, h: th + (focus - over) * th_cfg.scale * k.min(hv) }
            })
            .collect();
        // x 所在那一段的半高(標記畫在軌道外緣)
        let half_at = |x: f32| segs[segs.partition_point(|s| s.r < x).min(segs.len() - 1)].h / 2.0;

        let shown = self.drag_t.unwrap_or(self.st.pos);
        let px = x_of(shown);
        let p = ui.painter();
        let fill = |a: f32, b: f32, col: Color32| {
            for (r, left, right) in clip_to_segments(&segs, cy, a, b) {
                p.rect_filled(r, CornerRadius { nw: left, sw: left, ne: right, se: right }, col);
            }
        };

        // 1. 軌道底色
        fill(x0, x1, Color32::from_rgba_unmultiplied(132, 140, 156, 82));

        // 2. 已緩衝區段(v1.4/v1.5 快取秒數視覺化)
        if dur > 0.0 && self.net.cache_duration > 0.15 {
            let buf_end = (self.st.pos + self.net.cache_duration).clamp(0.0, dur);
            let bx0 = x_of(self.st.pos.clamp(0.0, dur));
            let bx1 = x_of(buf_end);
            if bx1 > bx0 + 0.5 {
                fill(bx0, bx1, Color32::from_rgba_unmultiplied(195, 206, 224, 115));
            }
        }

        // 3. 已播放進度(強調色)
        fill(x0, px, pal.accent);

        // 4. 略過片段(SponsorBlock):片段畫成色塊,精華時間點畫成較高的刻度
        if dur > 0.0 {
            for (a, b, color, poi) in self.sponsor_marks() {
                let xa = x_of(a);
                let col = color.gamma_multiply(0.85);
                if poi {
                    let h = half_at(xa) + 3.0;
                    p.rect_filled(Rect::from_min_max(Pos2::new(xa - 1.5, cy - h), Pos2::new(xa + 1.5, cy + h)), 1.0, col);
                } else {
                    for (r, ..) in clip_to_segments(&segs, cy, xa, x_of(b).max(xa + 2.0)) {
                        p.rect_filled(r, 1.0, col);
                    }
                }
            }
        }

        // 5. A-B 循環區段
        if let Some(a) = self.ab.0 {
            let xa = x_of(a);
            let xb = self.ab.1.map(&x_of).unwrap_or(xa + 2.0);
            let w_col = pal.warning;
            let h = th / 2.0 + 3.0;
            p.rect_filled(
                Rect::from_min_max(Pos2::new(xa, cy - h), Pos2::new(xb.max(xa + 2.0), cy + h)),
                2.0,
                Color32::from_rgba_unmultiplied(w_col.r(), w_col.g(), w_col.b(), 105),
            );
        }

        // 6. 書籤:軌道上方的小倒三角標記
        if dur > 0.0 {
            let bm_col = pal.focus;
            for m in self.bookmarks_here() {
                let x = x_of(m.t);
                let y = cy - half_at(x) - 2.0;
                p.add(egui::Shape::convex_polygon(
                    vec![Pos2::new(x - 4.0, y - 5.0), Pos2::new(x + 4.0, y - 5.0), Pos2::new(x, y)],
                    bm_col,
                    egui::Stroke::NONE,
                ));
            }
        }

        if hv > 0.0 {
            let r = (over * th_cfg.scale + 1.0) * hv;
            p.circle_filled(Pos2::new(px, cy), r, pal.accent);
            p.circle_stroke(Pos2::new(px, cy), r, Stroke::new(1.8 * hv, Color32::WHITE));
        }
        if hovered {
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
        let alpha = ui.ctx().animate_bool_with_time(Id::unique("seek_preview_vis"), showing, crate::motion::secs(crate::motion::FAST));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_chapters_is_one_segment() {
        assert_eq!(split_segments(std::iter::empty(), 8.0, 500.0, 2.0), vec![(8.0, 500.0)]);
    }

    #[test]
    fn chapters_split_with_gaps() {
        let s = split_segments([100.0, 300.0].into_iter(), 0.0, 500.0, 2.0);
        assert_eq!(s, vec![(0.0, 99.0), (101.0, 299.0), (301.0, 500.0)]);
        // 靠近頭尾、或彼此太近的章節不另外切
        let s = split_segments([2.0, 100.0, 102.0, 499.0].into_iter(), 0.0, 500.0, 2.0);
        assert_eq!(s, vec![(0.0, 99.0), (101.0, 500.0)]);
    }

    #[test]
    fn many_chapters_stay_readable() {
        for (n, w) in [(200, 900.0), (1000, 900.0), (5000, 450.0)] {
            let s = split_segments((1..n).map(|i| w * i as f32 / n as f32), 0.0, w, 2.0);
            assert!(s.len() > 1 && s.len() as f32 <= w / (SEG_MIN + 2.0) + 1.0, "{n}: {}", s.len());
            assert!(s.iter().all(|(l, r)| r - l >= SEG_MIN - 0.01));
            assert!(s.windows(2).all(|p| (p[1].0 - p[0].1 - 2.0).abs() < 0.01), "gaps are even");
            assert_eq!((s[0].0, s.last().unwrap().1), (0.0, w));
        }
    }

    #[test]
    fn marks_follow_the_segments() {
        let segs: Vec<Seg> = [(0.0, 99.0), (101.0, 299.0), (301.0, 500.0)].map(|(l, r)| Seg { l, r, h: 4.0 }).into();
        let parts = |a, b| clip_to_segments(&segs, 10.0, a, b).map(|(r, x, y)| (r.left(), r.right(), x, y)).collect::<Vec<_>>();
        // 進度停在第二段中間:跨過縫隙,只有外側和目前位置是圓的
        assert_eq!(parts(0.0, 200.0), vec![(0.0, 99.0, 2, 1), (101.0, 200.0, 1, 2)]);
        assert_eq!(parts(0.0, 500.0).len(), 3);
        // 目前位置剛好在縫隙裡 / 完全在縫隙裡的範圍
        assert_eq!(parts(0.0, 100.0), vec![(0.0, 99.0, 2, 1)]);
        assert!(parts(99.5, 100.5).is_empty());
        assert!(parts(0.0, 0.0).is_empty());
        assert_eq!(parts(350.0, 400.0), vec![(350.0, 400.0, 2, 2)]);
    }
}
