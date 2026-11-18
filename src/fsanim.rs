//! 全螢幕轉場動畫。
//!
//! 不去動畫視窗本身的大小(那在 Windows 上容易和系統的全螢幕切換互相干擾,
//! Python 版的「退出全螢幕後標題列消失」就是這樣來的),而是:
//! - 進入:先切換成全螢幕,再把影像從「原本視窗中的位置」放大到整個螢幕;
//! - 離開:先在全螢幕中把影像縮回「原本視窗中的位置」,再切回視窗模式。
//! 兩個階段都用同一張即時更新的影片紋理,所以動畫中影片持續播放。

use super::*;

pub struct FsAnim {
    pub start: Instant,
    pub dur: f32,
    /// None = 目前的視訊區域
    pub from: Option<Rect>,
    pub to: Option<Rect>,
    pub exit: bool,
}

impl FsAnim {
    fn progress(&self) -> f32 {
        (self.start.elapsed().as_secs_f32() / self.dur.max(0.001)).clamp(0.0, 1.0)
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * t, a.max + (b.max - a.max) * t)
}

/// 在 r 中置中、維持長寬比 aspect 的最大矩形。
fn fit_in(r: Rect, aspect: f32) -> Rect {
    if aspect <= 0.0 || r.width() <= 0.0 || r.height() <= 0.0 {
        return r;
    }
    let (w, h) = if r.width() / r.height() > aspect {
        (r.height() * aspect, r.height())
    } else {
        (r.width(), r.width() / aspect)
    };
    Rect::from_center_size(r.center(), Vec2::new(w, h))
}

fn anim_ms(enter: bool) -> f32 {
    if let Some(ms) = std::env::var("SP_DEBUG_FS_MS").ok().and_then(|s| s.parse::<f32>().ok()) {
        return ms / 1000.0;
    }
    if enter {
        0.28
    } else {
        0.22
    }
}

impl App {
    /// 版面是否以全螢幕方式配置(進入全螢幕、系統尚未完成切換前仍維持視窗版面)。
    pub(crate) fn fs_layout(&self) -> bool {
        self.fullscreen && self.fs_pending.is_none()
    }

    pub(crate) fn fs_animating(&self) -> bool {
        self.fs_anim.is_some() || self.fs_pending.is_some()
    }

    pub(crate) fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        if self.fs_animating() {
            return; // 動畫進行中忽略
        }
        let inner = ctx.input(|i| i.viewport().inner_rect);
        self.last_activity = Instant::now();
        if !self.fullscreen {
            self.fullscreen = true;
            if let (true, Some(inner)) = (self.settings.fs_animation, inner) {
                // 記下影片區域在螢幕座標中的位置
                self.fs_saved = Some(self.vrect.translate(inner.min.to_vec2()));
                self.fs_inner_before = Some(inner);
                self.fs_pending = Some(Instant::now());
            } else {
                self.fs_saved = None;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        } else {
            match (self.settings.fs_animation, self.fs_saved, inner) {
                (true, Some(saved), Some(inner)) => {
                    self.fs_anim = Some(FsAnim {
                        start: Instant::now(),
                        dur: anim_ms(false),
                        from: None,
                        to: Some(saved.translate(-inner.min.to_vec2())),
                        exit: true,
                    });
                    ctx.request_repaint();
                }
                _ => {
                    self.fullscreen = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            }
        }
    }

    /// 每一幀在版面配置前呼叫,推進動畫狀態。
    pub(crate) fn fs_update(&mut self, ctx: &egui::Context) {
        if let Some(t0) = self.fs_pending {
            let (fs, inner) = ctx.input(|i| (i.viewport().fullscreen, i.viewport().inner_rect));
            let changed = inner.is_some() && inner != self.fs_inner_before;
            if (fs == Some(true) && changed) || t0.elapsed() > Duration::from_millis(800) {
                self.fs_pending = None;
                if let (Some(saved), Some(inner)) = (self.fs_saved, inner) {
                    self.fs_anim = Some(FsAnim {
                        start: Instant::now(),
                        dur: anim_ms(true),
                        from: Some(saved.translate(-inner.min.to_vec2())),
                        to: None,
                        exit: false,
                    });
                }
            }
            ctx.request_repaint();
        }
        if let Some(a) = &self.fs_anim {
            if a.progress() >= 1.0 {
                let exit = a.exit;
                self.fs_anim = None;
                if exit {
                    self.fullscreen = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
                self.last_activity = Instant::now();
            }
            ctx.request_repaint();
        }
    }

    /// 動畫中由這裡畫影片;回傳 false 表示沒有動畫,照常繪製。
    pub(crate) fn fs_draw(&self, painter: &egui::Painter, rect: Rect, tex: TextureId) -> bool {
        let Some(a) = &self.fs_anim else { return false };
        let t = ease_out_cubic(a.progress());
        let from = a.from.unwrap_or(rect);
        let to = a.to.unwrap_or(rect);
        let win = lerp_rect(from, to, t);
        // 只搬移「真正有影像的部分」,避免黑邊參與縮放造成變形
        let (src, dst) = if self.zoom <= 1.0001 && self.st.dw > 0 && self.st.dh > 0 {
            let aspect = self.st.dw as f32 / self.st.dh as f32;
            (fit_in(rect, aspect), fit_in(win, aspect))
        } else {
            (rect, win)
        };
        let uv = Rect::from_min_max(
            ((src.min - rect.min) / rect.size()).to_pos2(),
            ((src.max - rect.min) / rect.size()).to_pos2(),
        );
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        painter.image(tex, dst, uv, Color32::WHITE);
        true
    }
}
