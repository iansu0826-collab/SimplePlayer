//! 迷你模式:無邊框、永遠最上層的小視窗(預設在螢幕右下角),只顯示影片。
//! - 拖曳畫面移動視窗、拖邊緣調整大小;滑鼠移入時淡入精簡控制列
//! - Ctrl+M、雙擊畫面或 Esc 離開,還原原本的大小、位置與最大化
//! - 迷你視窗的寬度與位置另外記住(高度依影片比例)

use super::*;
use crate::store::{MINI_W_MAX, MINI_W_MIN};
use crate::ui::Icon;
use egui::viewport::ResizeDirection;
use eframe::egui::{Frame, Margin};

/// 進入迷你模式前的視窗狀態
pub struct MiniSaved {
    pos: Option<Pos2>,
    size: Vec2,
    maximized: bool,
}

/// 邊緣這麼近(points)時拖曳 = 調整大小
const EDGE: f32 = 6.0;

/// 迷你視窗的大小:寬度固定,高度依影片比例(沒有影片時 16:9)
pub(crate) fn mini_size(w: f32, dw: i64, dh: i64) -> Vec2 {
    let w = w.clamp(MINI_W_MIN, MINI_W_MAX);
    let aspect = if dw > 0 && dh > 0 { dh as f32 / dw as f32 } else { 9.0 / 16.0 };
    Vec2::new(w, (w * aspect).clamp(MINI_W_MIN * 0.5, MINI_W_MAX))
}

/// 游標在視窗哪個邊緣(拖曳會調整大小)
pub(crate) fn edge_at(p: Pos2, r: Rect, edge: f32) -> Option<ResizeDirection> {
    let (l, rt, t, b) = (p.x - r.min.x < edge, r.max.x - p.x < edge, p.y - r.min.y < edge, r.max.y - p.y < edge);
    Some(match (l, rt, t, b) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::West,
        (_, true, ..) => ResizeDirection::East,
        (_, _, true, _) => ResizeDirection::North,
        (.., true) => ResizeDirection::South,
        _ => return None,
    })
}

fn edge_cursor(d: ResizeDirection) -> CursorIcon {
    match d {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    }
}

impl App {
    pub(crate) fn is_mini(&self) -> bool {
        self.mini.is_some()
    }

    pub(crate) fn toggle_mini(&mut self, ctx: &egui::Context) {
        if self.mini.is_some() {
            self.exit_mini(ctx);
        } else {
            self.enter_mini(ctx);
        }
    }

    fn enter_mini(&mut self, ctx: &egui::Context) {
        if self.fullscreen || self.fs_animating() {
            self.osd(t!("請先離開全螢幕", "Leave fullscreen first"));
            return;
        }
        let vp = ctx.input(|i| i.viewport().clone());
        let Some(inner) = vp.inner_rect else { return };
        self.mini = Some(MiniSaved { pos: vp.outer_rect.map(|r| r.min), size: inner.size(), maximized: vp.maximized.unwrap_or(false) });
        let size = mini_size(self.settings.mini_w, self.st.shown().0, self.st.shown().1);
        let ppp = ctx.pixels_per_point();
        // 記住的位置還在某個螢幕上就用它,否則放在目前螢幕工作區的右下角
        let saved = match (self.settings.mini_x, self.settings.mini_y) {
            (Some(x), Some(y)) if display::point_on_screen(((x + 20.0) * ppp) as i32, ((y + 20.0) * ppp) as i32) => Some(Pos2::new(x, y)),
            _ => None,
        };
        let pos = saved.or_else(|| {
            display::work_area(self.hwnd).map(|(_, _, r, b)| Pos2::new(r as f32 / ppp - size.x - 16.0, b as f32 / ppp - size.y - 16.0))
        });
        if vp.maximized == Some(true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if let Some(p) = pos {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
        }
        self.on_top_applied = None;
        self.win_settle = Some(Instant::now());
        self.show_playlist = false;
        dbg_t(&format!("mini: enter size={size:?} pos={pos:?}"));
    }

    pub(crate) fn exit_mini(&mut self, ctx: &egui::Context) {
        let Some(s) = self.mini.take() else { return };
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(s.size));
        if let Some(p) = s.pos {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p));
        }
        if s.maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        self.on_top_applied = None;
        self.win_settle = Some(Instant::now());
        dbg_t("mini: exit");
    }

    /// 迷你模式下記住寬度與位置(由 track_window 呼叫,視窗穩定後)
    pub(crate) fn track_mini(&mut self, vp: &egui::ViewportInfo) {
        let (Some(inner), Some(outer)) = (vp.inner_rect, vp.outer_rect) else { return };
        let w = inner.width().clamp(MINI_W_MIN, MINI_W_MAX);
        let differs = |a: Option<f32>, b: f32| a.map(|a| (a - b).abs() > 0.5).unwrap_or(true);
        if (w - self.settings.mini_w).abs() > 0.5 || differs(self.settings.mini_x, outer.min.x) || differs(self.settings.mini_y, outer.min.y) {
            self.settings.mini_w = w;
            self.settings.mini_x = Some(outer.min.x);
            self.settings.mini_y = Some(outer.min.y);
            self.win_dirty = Some(Instant::now());
        }
    }

    /// 每幀(畫面元件之前):游標在邊緣時顯示調整大小的游標,按下就交給系統調整大小。
    /// 回傳 true = 這次按壓用在調整大小,影片區域不要再處理(不暫停)。
    pub(crate) fn mini_edges(&mut self, ctx: &egui::Context) -> bool {
        if self.mini.is_none() {
            return false;
        }
        let screen = ctx.content_rect();
        let (hover, pressed) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed()));
        let Some(dir) = hover.and_then(|p| edge_at(p, screen, EDGE)) else { return false };
        ctx.set_cursor_icon(edge_cursor(dir));
        if pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            return true;
        }
        false
    }

    /// 迷你模式的精簡控制列(滑鼠在視窗內時淡入)
    pub(crate) fn mini_overlay(&mut self, ctx: &egui::Context, show: bool) {
        let a = ctx.animate_bool_with_time(Id::unique("mini_ctrl_vis"), show, crate::motion::secs(crate::motion::NORMAL));
        if a <= 0.01 {
            self.ctrl_rect = Rect::NOTHING;
            return;
        }
        let th = crate::theme::theme(ctx);
        let p = th.palette;
        let screen = ctx.content_rect();
        let r = egui::Area::new(Id::unique("mini_controls"))
            .order(Order::Foreground)
            .anchor(Align2::LEFT_BOTTOM, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_opacity(a);
                Frame::new().fill(p.overlay_scrim).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                    ui.set_width(screen.width() - 16.0);
                    ui.horizontal(|ui| {
                        let playing = self.st.loaded && !self.st.paused;
                        if crate::ui_kit::icon_button_ex(
                            ui,
                            if playing { Icon::Pause } else { Icon::Play },
                            20.0,
                            Vec2::splat(32.0),
                            if playing { t!("暫停", "Pause") } else { t!("播放", "Play") },
                            true,
                            false,
                        )
                        .clicked()
                        {
                            self.toggle_pause();
                        }
                        if crate::ui_kit::icon_button_ex(ui, Icon::ExitFullscreen, 20.0, Vec2::splat(32.0), t!("離開迷你模式 (Ctrl+M)", "Leave mini mode (Ctrl+M)"), true, false).clicked() {
                            let ctx = ui.ctx().clone();
                            self.exit_mini(&ctx);
                        }
                        ui.label(RichText::new(fmt_time(self.st.pos)).small().color(p.overlay_text_weak));
                    });
                    self.seekbar(ui);
                });
            });
        self.ctrl_rect = r.response.rect;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_follows_aspect() {
        assert_eq!(mini_size(480.0, 1920, 1080), Vec2::new(480.0, 270.0));
        assert_eq!(mini_size(480.0, 0, 0), Vec2::new(480.0, 270.0));
        assert_eq!(mini_size(400.0, 1080, 1920).x, 400.0); // 直式影片
        assert!(mini_size(400.0, 1080, 1920).y > 700.0);
        assert_eq!(mini_size(50.0, 1920, 1080).x, MINI_W_MIN);
        assert!(mini_size(480.0, 10, 10_000).y <= MINI_W_MAX);
    }

    #[test]
    fn edges() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        assert_eq!(edge_at(Pos2::new(200.0, 150.0), r, 6.0), None);
        assert_eq!(edge_at(Pos2::new(2.0, 2.0), r, 6.0), Some(ResizeDirection::NorthWest));
        assert_eq!(edge_at(Pos2::new(398.0, 299.0), r, 6.0), Some(ResizeDirection::SouthEast));
        assert_eq!(edge_at(Pos2::new(200.0, 298.0), r, 6.0), Some(ResizeDirection::South));
        assert_eq!(edge_at(Pos2::new(1.0, 150.0), r, 6.0), Some(ResizeDirection::West));
    }
}
