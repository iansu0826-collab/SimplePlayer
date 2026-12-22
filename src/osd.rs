//! 畫面上的操作提示(OSD):音量、速度、跳轉、播放 / 暫停與一般文字訊息(`docs/plan-v2.0.md` W1)。

use super::*;
use eframe::egui::CornerRadius;

impl App {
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
