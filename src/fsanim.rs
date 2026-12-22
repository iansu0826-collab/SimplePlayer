//! 全螢幕轉場動畫。
//!
//! 不去動畫視窗本身的大小(那在 Windows 上容易和系統的全螢幕切換互相干擾,
//! Python 版的「退出全螢幕後標題列消失」就是這樣來的),而是:
//! - 進入:先切換成全螢幕,再把影像從「原本視窗中的位置」放大到整個螢幕;
//! - 離開:先在全螢幕中把影像縮回「原本視窗中的位置」,再切回視窗模式。
//!
//! 兩個階段都用同一張即時更新的影片紋理,所以動畫中影片持續播放。
//!
//! 音樂畫面(封面 / 歌曲資訊 / 歌詞)不是一張影片紋理:這裡只畫背景,內容由 audioview.rs 依同一份進度
//! (`fs_view`)畫在放大 / 縮小中的方框裡,封面與文字從原本視窗中的位置移到全螢幕的位置。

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

/// 轉場目前的狀態:內容方框從 `from` 移到 `to`,已經走了 t(0..1,含緩動)
#[derive(Clone, Copy)]
pub struct FsView {
    pub from: Rect,
    pub to: Rect,
    pub t: f32,
    /// 背景蓋上多少黑色(0 = 完全是桌面截圖,1 = 全黑)
    pub dark: f32,
}

impl FsView {
    pub fn lerp(&self, a: Rect, b: Rect) -> Rect {
        lerp_rect(a, b, self.t)
    }

    /// 內容方框目前的位置
    pub fn win(&self) -> Rect {
        self.lerp(self.from, self.to)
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

/// 遮罩在主視窗改好大小、畫好新畫面之後再留多久
const OVERLAY_HOLD: Duration = Duration::from_millis(35);

impl App {
    /// 蓋上遮罩:黑底 + `video`(螢幕座標,egui 的點)這一塊目前的畫面
    fn fs_cover(&mut self, ctx: &egui::Context, video: Rect) {
        let ppp = ctx.pixels_per_point();
        let r = (
            (video.min.x * ppp).round() as i32,
            (video.min.y * ppp).round() as i32,
            (video.width() * ppp).round() as i32,
            (video.height() * ppp).round() as i32,
        );
        let t0 = Instant::now();
        self.fs_overlay = crate::fsoverlay::show(self.hwnd, r, self.fs_snap.as_ref());
        self.fs_overlay_drop_at = None;
        dbg_t(&format!("fs overlay: {} in {:.1} ms", self.fs_overlay.is_some(), t0.elapsed().as_secs_f64() * 1000.0));
    }

    /// 版面是否以全螢幕方式配置(進入全螢幕、系統尚未完成切換前仍維持視窗版面)。
    pub(crate) fn fs_layout(&self) -> bool {
        self.fullscreen && self.fs_pending.is_none()
    }

    pub(crate) fn fs_animating(&self) -> bool {
        self.fs_anim.is_some() || self.fs_pending.is_some() || self.fs_exiting.is_some()
    }

    pub(crate) fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        if self.fs_animating() {
            return; // 動畫進行中忽略
        }
        // 迷你模式中按全螢幕:先回到一般視窗
        if self.is_mini() {
            self.exit_mini(ctx);
            return;
        }
        let inner = ctx.input(|i| i.viewport().inner_rect);
        self.last_activity = Instant::now();
        if !self.fullscreen {
            self.fullscreen = true;
            if let (true, Some(inner)) = (self.settings.fs_animation, inner) {
                // 記下影片區域在螢幕座標中的位置
                let saved = self.vrect.translate(inner.min.to_vec2());
                self.fs_saved = Some(saved);
                // 遮罩直接複製整個螢幕(和按下前一模一樣;螢幕對螢幕的複製很快),馬上請系統切換全螢幕。
                // 動畫背景要用的截圖(轉換、上傳成貼圖比較慢)下一幀才做:那時遮罩蓋著,截到的是同一張畫面,
                // 而且是在系統切換全螢幕的同時進行,不會拖慢進入
                self.fs_snap = None;
                self.fs_snap_tex = None;
                self.fs_snap_needed = true;
                self.fs_inner_before = Some(inner);
                self.fs_pending = Some(Instant::now());
                let t0 = Instant::now();
                self.fs_overlay = crate::fsoverlay::show(self.hwnd, (-1_000_000_000, -1_000_000_000, 2_000_000_000, 2_000_000_000), None);
                self.fs_overlay_drop_at = None;
                dbg_t(&format!("fs overlay (screen copy): {} in {:.1} ms", self.fs_overlay.is_some(), t0.elapsed().as_secs_f64() * 1000.0));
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
    ///
    /// Windows 切換全螢幕、改視窗大小是非同步的;在系統真的改好之前,版面、視窗大小、繪圖緩衝區三者對不上。
    /// 所以進入時先停在動畫起點(影片在原本視窗的位置)等視窗變大,離開時停在動畫終點等視窗縮回來,
    /// 都確認之後才開始動畫 / 換回視窗版面,不會多出一格大小不對的畫面。
    pub(crate) fn fs_update(&mut self, ctx: &egui::Context) {
        let (fs_now, inner) = ctx.input(|i| (i.viewport().fullscreen, i.viewport().inner_rect));
        if inner != self.fs_inner_now {
            // 視窗大小 / 位置變了:接下來一小段時間每幀都重畫,讓畫面盡快以新尺寸畫好
            if self.fs_inner_now.is_some() {
                self.fs_settle_until = Some(Instant::now() + Duration::from_millis(300));
            }
            self.fs_inner_now = inner;
        }
        if self.fs_snap_needed {
            self.fs_snap_needed = false;
            let t0 = Instant::now();
            self.fs_snap = crate::fsoverlay::capture(self.hwnd);
            self.fs_snap_tex = self.fs_snap.as_ref().map(|s| {
                let img = egui::ColorImage::from_rgba_unmultiplied([s.w as usize, s.h as usize], &s.rgba);
                ctx.load_texture("fs_snapshot", img, egui::TextureOptions::LINEAR)
            });
            dbg_t(&format!("fs snapshot: {} in {:.1} ms", self.fs_snap.is_some(), t0.elapsed().as_secs_f64() * 1000.0));
        }
        if let Some(t0) = self.fs_pending {
            let changed = inner.is_some() && inner != self.fs_inner_before;
            if (fs_now == Some(true) && changed) || t0.elapsed() > Duration::from_millis(800) {
                self.fs_pending = None;
                // 有遮罩:等它拿掉才開始放大(動畫起點和遮罩的畫面相同)
                let start = if self.fs_overlay.is_some() {
                    let at = Instant::now() + OVERLAY_HOLD;
                    self.fs_overlay_drop_at = Some(at);
                    at
                } else {
                    Instant::now()
                };
                if let (Some(saved), Some(inner)) = (self.fs_saved, inner) {
                    self.fs_anim = Some(FsAnim {
                        start,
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
                let (exit, to) = (a.exit, a.to);
                self.fs_anim = None;
                if exit {
                    // 先蓋上遮罩(畫面和動畫終點相同),再請系統離開全螢幕;版面等視窗真的縮回來才換
                    if let (Some(to), Some(inner)) = (to, inner) {
                        self.fs_cover(ctx, to.translate(inner.min.to_vec2()));
                    }
                    self.fs_exiting = Some((Instant::now(), to.unwrap_or(Rect::NOTHING)));
                    self.fs_inner_before = inner;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
                self.last_activity = Instant::now();
            }
            ctx.request_repaint();
        }
        if let Some((t0, _)) = self.fs_exiting {
            let changed = inner.is_some() && inner != self.fs_inner_before;
            if (fs_now == Some(false) && changed) || t0.elapsed() > Duration::from_millis(800) {
                self.fs_exiting = None;
                self.fullscreen = false;
                if self.fs_overlay.is_some() {
                    self.fs_overlay_drop_at = Some(Instant::now() + OVERLAY_HOLD);
                }
            }
            ctx.request_repaint();
        }
        // 遮罩:主視窗改好、畫好之後拿掉;萬一一直沒等到,1.5 秒後也拿掉
        if self.fs_overlay.is_some() {
            let due = self.fs_overlay_drop_at.is_some_and(|t| Instant::now() >= t);
            let stuck = !self.fs_animating() && self.fs_overlay_drop_at.is_none();
            if due || stuck {
                self.fs_overlay = None;
                self.fs_overlay_drop_at = None;
                dbg_t("fs overlay removed");
            }
            ctx.request_repaint();
        }
        // 回到視窗模式:截圖用完了
        if !self.fullscreen && self.fs_overlay.is_none() && self.fs_snap.is_some() {
            self.fs_snap = None;
            self.fs_snap_tex = None;
        }
        if let Some(t) = self.fs_settle_until {
            if Instant::now() < t {
                ctx.request_repaint();
            } else {
                self.fs_settle_until = None;
            }
        }
    }

    /// 轉場進行到哪裡(`rect` = 目前的視訊區域);沒有轉場時為 None。
    /// 等待視窗切換的期間:進入時停在起點(原本視窗中的位置),離開時停在終點
    pub(crate) fn fs_view(&self, rect: Rect) -> Option<FsView> {
        if let Some(a) = &self.fs_anim {
            let t = ease_out_cubic(a.progress());
            Some(FsView { from: a.from.unwrap_or(rect), to: a.to.unwrap_or(rect), t, dark: if a.exit { 1.0 - t } else { t } })
        } else if let (Some(_), Some(saved), Some(inner)) = (self.fs_pending, self.fs_saved, self.fs_inner_now) {
            let r = saved.translate(-inner.min.to_vec2());
            Some(FsView { from: r, to: r, t: 0.0, dark: 0.0 })
        } else {
            self.fs_exiting.filter(|(_, r)| r.is_positive()).map(|(_, r)| FsView { from: r, to: r, t: 0.0, dark: 0.0 })
        }
    }

    /// 動畫中由這裡畫影片;回傳 false 表示沒有動畫,照常繪製。
    pub(crate) fn fs_draw(&self, painter: &egui::Painter, rect: Rect, tex: TextureId) -> bool {
        let Some(view) = self.fs_view(rect) else { return false };
        let (win, dark) = (view.win(), view.dark);
        // 只搬移「真正有影像的部分」,避免黑邊參與縮放造成變形
        let (src, dst) = if self.zoom <= 1.0001 && self.st.shown().0 > 0 && self.st.shown().1 > 0 {
            let aspect = self.st.shown().0 as f32 / self.st.shown().1 as f32;
            (fit_in(rect, aspect), fit_in(win, aspect))
        } else {
            (rect, win)
        };
        let uv = Rect::from_min_max(
            ((src.min - rect.min) / rect.size()).to_pos2(),
            ((src.max - rect.min) / rect.size()).to_pos2(),
        );
        // 背景:桌面截圖(只有視窗剛好蓋滿截圖的螢幕時,也就是全螢幕版面)再疊上漸深的黑色
        let ppp = painter.ctx().pixels_per_point();
        let snap = self.fs_snap.as_ref().zip(self.fs_snap_tex.as_ref()).filter(|(s, _)| {
            (rect.width() * ppp - s.w as f32).abs() < 2.0 && (rect.height() * ppp - s.h as f32).abs() < 2.0
        });
        if let Some((_, t)) = snap {
            painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha((dark.clamp(0.0, 1.0) * 255.0).round() as u8));
        } else {
            painter.rect_filled(rect, 0.0, Color32::BLACK);
        }
        // 音樂畫面:內容由 audio_view_ui 畫在 win 裡
        if !self.audio_view_active() {
            painter.image(tex, dst, uv, Color32::WHITE);
        }
        true
    }
}
