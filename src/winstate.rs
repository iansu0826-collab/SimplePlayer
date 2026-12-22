//! 記住視窗大小、位置與最大化狀態。
//!
//! - 最大化時不覆寫「一般視窗」的大小與位置,另外記住「是否最大化」;
//!   下次開啟先套用一般大小再最大化,取消最大化時就會回到原本的大小。
//! - 全螢幕與離開全螢幕的過渡期間不記錄(避免把螢幕尺寸存成視窗大小)。
//! - 視窗調整後停止變動 1.5 秒就寫入設定檔,不必等到關閉程式。
//! - 啟動時若標題列不在任何螢幕上(例如外接螢幕拔掉了),把視窗移回主螢幕。

use super::*;

impl App {
    pub(crate) fn track_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let vp = ctx.input(|i| i.viewport().clone());
        if !self.win_fix_done {
            self.win_fix_done = true;
            self.fix_initial_window(ctx, frame, &vp);
            return;
        }
        if self.fullscreen || self.fs_animating() || vp.fullscreen == Some(true) {
            self.win_settle = Some(Instant::now());
            return;
        }
        if let Some(t) = self.win_settle {
            if t.elapsed() < Duration::from_millis(800) {
                ctx.request_repaint_after(Duration::from_millis(850));
                return;
            }
            self.win_settle = None;
        }
        if vp.minimized == Some(true) {
            return;
        }
        // 迷你模式:另外記住迷你視窗的寬度與位置,不動一般視窗的設定
        if self.is_mini() {
            self.track_mini(&vp);
            self.save_window_when_settled(ctx);
            return;
        }
        let maximized = vp.maximized.unwrap_or(false);
        let mut changed = maximized != self.settings.win_maximized;
        self.settings.win_maximized = maximized;
        if !maximized {
            if let Some(r) = vp.inner_rect {
                if r.width() >= 320.0
                    && r.height() >= 240.0
                    && ((r.width() - self.settings.win_w).abs() > 0.5 || (r.height() - self.settings.win_h).abs() > 0.5)
                {
                    self.settings.win_w = r.width();
                    self.settings.win_h = r.height();
                    changed = true;
                }
            }
            if let Some(o) = vp.outer_rect {
                let (x, y) = (o.min.x, o.min.y);
                let differs = |a: Option<f32>, b: f32| a.map(|a| (a - b).abs() > 0.5).unwrap_or(true);
                if differs(self.settings.win_x, x) || differs(self.settings.win_y, y) {
                    self.settings.win_x = Some(x);
                    self.settings.win_y = Some(y);
                    changed = true;
                }
            }
        }
        if changed {
            self.win_dirty = Some(Instant::now());
        }
        self.save_window_when_settled(ctx);
    }

    /// 視窗停止變動 1.5 秒後寫入設定檔
    fn save_window_when_settled(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.win_dirty {
            if t.elapsed() >= Duration::from_millis(1500) {
                self.settings.save();
                self.win_dirty = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(1600));
            }
        }
    }

    fn fix_initial_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame, vp: &egui::ViewportInfo) {
        // 舊版會把「最大化時的大小」存成一般大小:大小幾乎等於整個螢幕就當成上次是最大化
        if let Some(m) = vp.monitor_size {
            if !self.settings.win_maximized && self.settings.win_w >= m.x - 16.0 && self.settings.win_h >= m.y - 160.0 {
                let (w, h) = ((m.x * 0.7).max(640.0), (m.y * 0.7).max(400.0));
                self.settings.win_w = w;
                self.settings.win_h = h;
                self.settings.win_x = None;
                self.settings.win_y = None;
                self.settings.win_maximized = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w, h)));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                self.settings.save();
                dbg_t("window: migrated old maximized size");
                return;
            }
        }
        // 依所在螢幕的工作區調整最小大小;第一次啟動(沒有記錄過大小與位置)時一併決定預設大小並置中
        if let (Some(m), Some(native)) = (vp.monitor_size, vp.native_pixels_per_point) {
            let (ww, wh) = match display::work_area(display::hwnd_of(frame)) {
                Some((l, t, r, b)) if native > 0.0 => ((r - l) as f32 / native, (b - t) as f32 / native),
                _ => (m.x, m.y * 0.96),
            };
            let (mw, mh) = crate::hires::min_window_size(ww, wh);
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(mw, mh)));
            let first_run = self.settings.win_x.is_none()
                && self.settings.win_y.is_none()
                && !self.settings.win_maximized
                && self.settings.win_w == 1100.0
                && self.settings.win_h == 680.0;
            if first_run {
                let (w, h) = crate::hires::default_window_size(ww, wh);
                self.settings.win_w = w;
                self.settings.win_h = h;
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w, h)));
                if let Some((l, t, _, _)) = display::work_area(display::hwnd_of(frame)) {
                    let (x, y) = (l as f32 / native + (ww - w) / 2.0, t as f32 / native + (wh - h) / 2.0);
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(x, y)));
                }
                dbg_t("window: first-run default size from work area");
            }
        }
        // 建立視窗時帶的「最大化」不一定每個平台都會套用,視窗出現後再送一次
        if self.settings.win_maximized && vp.maximized != Some(true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        // SP_DEBUG_OFFSCREEN:自動截圖時把視窗留在螢幕外,不打擾使用者
        if std::env::var_os("SP_DEBUG_OFFSCREEN").is_none() && display::titlebar_offscreen(display::hwnd_of(frame)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(80.0, 80.0)));
            dbg_t("window: moved back on screen");
        }
    }
}
