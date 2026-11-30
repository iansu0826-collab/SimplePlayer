//! 介面:基本播放操作(暫停、跳轉、音量、縮放)、影片區域、視窗、eframe 主迴圈。
//! 其他部分拆在 playback.rs、events.rs、input.rs、controls.rs、seekbar.rs。

use super::*;
use eframe::egui::{Frame, Margin, Modifiers};

// ---------------------------------------------------------------------------
// 圖示按鈕(自己用向量畫,不依賴字型是否含有對應符號)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    VolumeOn,
    VolumeOff,
    Fullscreen,
    ExitFullscreen,
    List,
}

pub(crate) fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hov = resp.hovered();
        if hov {
            ui.painter().rect_filled(rect, 4.0, Color32::from_white_alpha(30));
        }
        let col = if hov { Color32::WHITE } else { Color32::from_gray(215) };
        let c = rect.center();
        let p = ui.painter();
        let poly = |p: &egui::Painter, pts: Vec<Pos2>| {
            p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
        };
        let line = |p: &egui::Painter, pts: Vec<Pos2>, w: f32| {
            p.add(Shape::line(pts, Stroke::new(w, col)));
        };
        let pt = |dx: f32, dy: f32| Pos2::new(c.x + dx, c.y + dy);
        match icon {
            Icon::Play => poly(p, vec![pt(-5.0, -8.0), pt(-5.0, 8.0), pt(9.0, 0.0)]),
            Icon::Pause => {
                p.rect_filled(Rect::from_min_max(pt(-6.0, -8.0), pt(-2.0, 8.0)), 1.0, col);
                p.rect_filled(Rect::from_min_max(pt(2.0, -8.0), pt(6.0, 8.0)), 1.0, col);
            }
            Icon::Prev => {
                p.rect_filled(Rect::from_min_max(pt(-8.0, -7.0), pt(-6.0, 7.0)), 0.5, col);
                poly(p, vec![pt(8.0, -7.0), pt(8.0, 7.0), pt(-5.0, 0.0)]);
            }
            Icon::Next => {
                p.rect_filled(Rect::from_min_max(pt(6.0, -7.0), pt(8.0, 7.0)), 0.5, col);
                poly(p, vec![pt(-8.0, -7.0), pt(-8.0, 7.0), pt(5.0, 0.0)]);
            }
            Icon::VolumeOn | Icon::VolumeOff => {
                p.rect_filled(Rect::from_min_max(pt(-9.0, -3.0), pt(-5.0, 3.0)), 0.5, col);
                poly(p, vec![pt(-5.0, -3.0), pt(0.0, -7.0), pt(0.0, 7.0), pt(-5.0, 3.0)]);
                if icon == Icon::VolumeOn {
                    for r in [4.0f32, 7.5] {
                        let pts: Vec<Pos2> = (-5..=5)
                            .map(|i| {
                                let a = i as f32 * 0.1 * std::f32::consts::FRAC_PI_2;
                                pt(1.0 + r * a.cos(), r * a.sin())
                            })
                            .collect();
                        line(p, pts, 1.6);
                    }
                } else {
                    line(p, vec![pt(3.0, -4.0), pt(9.0, 4.0)], 1.8);
                    line(p, vec![pt(3.0, 4.0), pt(9.0, -4.0)], 1.8);
                }
            }
            Icon::Fullscreen => {
                for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    line(
                        p,
                        vec![pt(sx * 4.0, sy * 9.0), pt(sx * 9.0, sy * 9.0), pt(sx * 9.0, sy * 4.0)],
                        1.8,
                    );
                }
            }
            Icon::ExitFullscreen => {
                for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    line(
                        p,
                        vec![pt(sx * 9.0, sy * 4.0), pt(sx * 4.0, sy * 4.0), pt(sx * 4.0, sy * 9.0)],
                        1.8,
                    );
                }
            }
            Icon::List => {
                for dy in [-5.0f32, 0.0, 5.0] {
                    p.rect_filled(Rect::from_min_max(pt(-8.0, dy - 1.0), pt(8.0, dy + 1.0)), 1.0, col);
                }
            }
        }
    }
    resp.on_hover_text(tip)
}

/// 置頂按鈕(圖釘):不置頂是灰色;播放時置頂是強調色加一個小播放符號;永遠置頂是強調色
pub(crate) fn pin_button(ui: &mut egui::Ui, mode: &str, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hov = resp.hovered();
        if hov {
            ui.painter().rect_filled(rect, 4.0, Color32::from_white_alpha(30));
        }
        let on = mode != "off";
        let col = if on { ACCENT } else if hov { Color32::WHITE } else { Color32::from_gray(150) };
        let p = ui.painter();
        let c = rect.center() + Vec2::new(-1.0, 0.0);
        let pt = |x: f32, y: f32| c + Vec2::new(x, y);
        // 圖釘:頭、托盤、針
        p.rect_filled(Rect::from_min_max(pt(-3.5, -9.0), pt(3.5, -2.0)), 1.5, col);
        p.rect_filled(Rect::from_min_max(pt(-6.5, -2.5), pt(6.5, 0.5)), 1.0, col);
        p.line_segment([pt(0.0, 0.5), pt(0.0, 8.5)], Stroke::new(1.6, col));
        if mode == "playing" {
            let b = rect.center() + Vec2::new(8.0, 6.0);
            p.add(Shape::convex_polygon(vec![b + Vec2::new(-3.0, -4.0), b + Vec2::new(4.0, 0.0), b + Vec2::new(-3.0, 4.0)], col, Stroke::NONE));
        }
    }
    resp.on_hover_text(tip)
}

pub(crate) fn key(ctx: &egui::Context, m: Modifiers, k: Key) -> bool {
    ctx.input_mut(|i| i.consume_key(m, k))
}

impl App {
    // -----------------------------------------------------------------------
    // 基本操作
    // -----------------------------------------------------------------------

    pub(crate) fn osd(&mut self, text: impl Into<String>) {
        let text = text.into();
        dbg_t(&format!("osd: {text}"));
        self.osd = Some((text, Instant::now()));
    }

    pub(crate) fn toggle_pause(&mut self) {
        let np = !self.st.paused;
        self.mpv.set_flag("pause", np);
        self.st.paused = np;
        self.osd(if np { t!("暫停", "Pause") } else { t!("播放", "Play") });
    }

    pub(crate) fn seek_rel(&mut self, secs: f64) {
        if !self.st.loaded {
            return;
        }
        self.mpv.command_async(&["seek", &format!("{secs}"), "relative+exact"]);
        self.osd(tf!("{}{} 秒", "{}{} s", if secs > 0.0 { "+" } else { "" }, secs));
    }

    pub(crate) fn seek_abs(&mut self, t: f64, exact: bool) {
        if !self.st.loaded {
            return;
        }
        let t = t.max(0.0);
        let flags = if exact { "absolute+exact" } else { "absolute+keyframes" };
        self.mpv.command_async(&["seek", &format!("{t:.3}"), flags]);
        self.st.pos = t;
    }

    pub(crate) fn set_volume(&mut self, v: f64) {
        let v = v.clamp(0.0, 100.0);
        self.mpv.set_f64("volume", v);
        self.st.volume = v;
        self.settings.volume = v;
        // 睡眠定時正在淡出:以新的音量為準繼續淡出
        if self.sleep.fade_from.is_some() {
            self.sleep.fade_from = Some(v);
        }
        if self.st.mute && v > 0.0 {
            self.mpv.set_flag("mute", false);
            self.st.mute = false;
        }
        self.osd(tf!("音量 {}%", "Volume {}%", v.round() as i32));
    }

    pub(crate) fn toggle_mute(&mut self) {
        let m = !self.st.mute;
        self.mpv.set_flag("mute", m);
        self.st.mute = m;
        self.settings.mute = m;
        self.osd(if m { t!("靜音", "Muted") } else { t!("取消靜音", "Unmuted") });
    }

    pub(crate) fn set_speed(&mut self, s: f64) {
        let s = s.clamp(0.1, 8.0);
        self.mpv.set_f64("speed", s);
        self.st.speed = s;
        self.osd(tf!("速度 {:.2}x", "Speed {:.2}x", s));
    }

    pub(crate) fn step_speed(&mut self, dir: i32) {
        let cur = self.st.speed;
        let next = if dir > 0 {
            SPEEDS.iter().copied().find(|&s| s > cur + 1e-6)
        } else {
            SPEEDS.iter().rev().copied().find(|&s| s < cur - 1e-6)
        };
        if let Some(s) = next {
            self.set_speed(s);
        }
    }

    pub(crate) fn frame_step(&mut self, back: bool) {
        if !self.st.loaded {
            return;
        }
        let _ = self.mpv.command(&[if back { "frame-back-step" } else { "frame-step" }]);
        self.st.paused = true;
    }

    // -----------------------------------------------------------------------
    // 縮放 / 平移
    // -----------------------------------------------------------------------

    pub(crate) fn fit_size(&self, rect: Rect) -> Vec2 {
        if self.st.dw <= 0 || self.st.dh <= 0 {
            return rect.size();
        }
        let (dw, dh) = self.st.shown();
        let (dw, dh) = (dw as f32, dh as f32);
        let s = (rect.width() / dw).min(rect.height() / dh);
        Vec2::new(dw * s, dh * s)
    }

    pub(crate) fn clamp_view(&mut self, rect: Rect) {
        let fit = self.fit_size(rect);
        let (sw, sh) = (fit.x * self.zoom, fit.y * self.zoom);
        let mx = ((sw - rect.width()) / 2.0).max(0.0);
        let my = ((sh - rect.height()) / 2.0).max(0.0);
        self.off.x = self.off.x.clamp(-mx, mx);
        self.off.y = self.off.y.clamp(-my, my);
        if self.zoom <= 1.0001 {
            self.zoom = 1.0;
            self.off = Vec2::ZERO;
        }
    }

    /// 以螢幕上的點 `p` 為中心縮放 `factor` 倍。
    pub(crate) fn zoom_at(&mut self, factor: f32, p: Pos2, rect: Rect) {
        let z_new = (self.zoom * factor).clamp(1.0, MAX_ZOOM);
        let ratio = z_new / self.zoom;
        let pr = p - rect.center();
        self.off = pr - (pr - self.off) * ratio;
        self.zoom = z_new;
        self.clamp_view(rect);
    }

    pub(crate) fn reset_zoom(&mut self) {
        self.zoom = 1.0;
        self.off = Vec2::ZERO;
    }

    pub(crate) fn push_view(&mut self, rect: Rect) {
        let fit = self.fit_size(rect);
        let z = self.zoom as f64;
        let px = if fit.x > 0.0 { self.off.x as f64 / (fit.x as f64 * z) } else { 0.0 };
        let py = if fit.y > 0.0 { self.off.y as f64 / (fit.y as f64 * z) } else { 0.0 };
        let want = (z.log2(), px, py);
        let d = |a: f64, b: f64| (a - b).abs() > 1e-7;
        if d(want.0, self.applied_view.0) || d(want.1, self.applied_view.1) || d(want.2, self.applied_view.2) {
            let t0 = Instant::now();
            let r = (
                self.mpv.set_f64_async("video-zoom", want.0),
                self.mpv.set_f64_async("video-pan-x", want.1),
                self.mpv.set_f64_async("video-pan-y", want.2),
            );
            if std::env::var_os("SP_DEBUG_LOG").is_some() {
                eprintln!("push_view set_us={} zoom={:.3} pan=({:.4},{:.4}) ok={:?}", t0.elapsed().as_micros(), want.0, want.1, want.2, r);
            }
            self.applied_view = want;
            self.redraw.store(true, Ordering::Release);
        }
    }

    // -----------------------------------------------------------------------
    // 檔案 / 播放清單
    // -----------------------------------------------------------------------

    pub(crate) fn open_playlist(&mut self, list: Vec<PathBuf>, start: usize) {
        if list.is_empty() {
            self.osd(t!("沒有可播放的影片", "Nothing to play"));
            return;
        }
        self.idx = start.min(list.len() - 1);
        self.playlist = list;
        self.load_current();
    }

    pub(crate) fn save_resume(&mut self) {
        self.record_history();
        if let Some(p) = &self.cur_path {
            let ps = p.to_string_lossy().into_owned();
            if self.st.loaded && self.st.dur > 30.0 && self.st.pos > 5.0 && self.st.pos < self.st.dur - 10.0 && !crate::sites::is_live_url(&ps) {
                self.resume.set(&ps, self.st.pos);
            } else if self.st.loaded {
                self.resume.remove(&ps);
            }
            self.resume.save();
        }
    }

    pub(crate) fn video_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.vrect = rect;
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);

        if self.st.dw > 0 && self.st.pos > 0.5 {
            if let Some((z, fx, fy)) = self.dbg_off.take() {
                self.zoom = z;
                self.off = Vec2::new(fx * rect.width(), fy * rect.height());
            }
        }

        let (zoom_delta, events, hover) = ui.input(|i| (i.zoom_delta(), i.events.clone(), i.pointer.hover_pos()));
        if resp.hovered() {
            for ev in &events {
                if let egui::Event::MouseWheel { unit, delta, modifiers, .. } = ev {
                    if modifiers.ctrl || modifiers.command {
                        continue; // Ctrl+滾輪 = 觸控板捏合,由 zoom_delta 處理
                    }
                    match unit {
                        egui::MouseWheelUnit::Point => self.off += *delta,
                        _ => {
                            // 整數格 = 一般滑鼠滾輪(調音量);帶小數 = 觸控板雙指滑動(平移)
                            let y = delta.y;
                            if y.abs() >= 0.99 && (y - y.round()).abs() < 0.01 {
                                self.set_volume(self.st.volume + 5.0 * y.round() as f64);
                            } else {
                                self.off += *delta * 40.0;
                            }
                        }
                    }
                }
            }
            if (zoom_delta - 1.0).abs() > 1e-4 {
                self.zoom_at(zoom_delta, hover.unwrap_or(rect.center()), rect);
            }
            if self.zoom > 1.0 {
                ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            }
        }
        // 長按左鍵拖曳字幕(這次按壓就不算暫停 / 平移)
        let sub_drag = self.sub_drag_ui(ui, rect, &resp);
        if resp.dragged_by(egui::PointerButton::Primary) && self.zoom > 1.0 && !sub_drag {
            self.off += resp.drag_delta();
        }
        if resp.clicked_by(egui::PointerButton::Middle) {
            self.reset_zoom();
        }
        // 迷你模式:拖曳畫面 = 移動視窗(縮放後仍是平移)
        let mini = self.is_mini();
        if mini && self.zoom <= 1.0 && !sub_drag && !self.mini_edge_press && resp.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if resp.clicked_by(egui::PointerButton::Primary) && !sub_drag && !self.mini_edge_press {
            self.toggle_pause();
        }
        if resp.double_clicked_by(egui::PointerButton::Primary) {
            let ctx = ui.ctx().clone();
            if mini {
                self.exit_mini(&ctx);
            } else {
                self.toggle_fullscreen(&ctx);
            }
        }
        self.clamp_view(rect);
        self.push_view(rect);

        // 繪製:先在 callback 中把 mpv 畫到 FBO,再把 FBO 紋理貼到畫面上
        let ppp = ui.ctx().pixels_per_point();
        let (pw, ph) = ((rect.width() * ppp).round().max(1.0) as i32, (rect.height() * ppp).round().max(1.0) as i32);
        let gl_state = self.gl.clone();
        let redraw = self.redraw.clone();
        let cb = egui_glow::CallbackFn::new(move |_info, painter| {
            let gl = painter.gl();
            let mut st = gl_state.lock().unwrap();
            if st.size != (pw, ph) {
                alloc_texture(gl, st.tex, pw, ph);
                st.size = (pw, ph);
                redraw.store(true, Ordering::Release);
            }
            let (fbo, dump) = (st.fbo, st.dump.clone());
            let Some(render) = st.render.as_ref() else { return };
            let flags = render.update_flags();
            let need = redraw.swap(false, Ordering::AcqRel) || (flags & mpv::RENDER_UPDATE_FRAME) != 0;
            if !need {
                return;
            }
            unsafe {
                gl.disable(glow::SCISSOR_TEST);
                let _ = render.render(fbo.0.get() as i32, pw, ph);
                if crate::dbg_on() {
                    crate::DBG_STATS.lock().unwrap().renders += 1;
                    if (flags & mpv::RENDER_UPDATE_FRAME) != 0 && crate::DBG_FIRST_VIDEO.get().is_none() {
                        let _ = crate::DBG_FIRST_VIDEO.set(Instant::now());
                        dbg_t(&format!("first mpv video frame rendered ({pw}x{ph})"));
                    }
                }
                // 讓整張紋理的 alpha 都是 1,避免黑邊或影像被當成半透明
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.color_mask(false, false, false, true);
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
                gl.color_mask(true, true, true, true);
                gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
                gl.enable(glow::SCISSOR_TEST);
            }
            if let Some(path) = dump {
                dump_fbo(gl, fbo, pw, ph, &path);
                st.dump = None;
            }
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        if let Some(id) = self.tex_id {
            if !self.fs_draw(ui.painter(), rect, id) {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
        }
        // 純音訊:封面 / 歌曲資訊 / 歌詞
        self.audio_view_ui(ui, rect);
    }

    // -----------------------------------------------------------------------
    // 控制列
    // -----------------------------------------------------------------------

    pub(crate) fn windows_ui(&mut self, ctx: &egui::Context) {
        if self.show_help {
            let mut open = true;
            let rows = help(&self.keymap);
            let mut edit = false;
            egui::Window::new(t!("快捷鍵說明", "Keyboard shortcuts")).open(&mut open).resizable(false).show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 140.0).max(160.0)).show(ui, |ui| {
                    egui::Grid::new("help").num_columns(2).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
                        for (k, v) in rows {
                            ui.label(RichText::new(k).monospace());
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(4.0);
                if ui.button(t!("自訂快捷鍵…", "Customize shortcuts…")).clicked() {
                    edit = true;
                }
            });
            if edit {
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::Keys;
            }
            self.show_help = open;
        }
        if let Some(msg) = self.error.clone() {
            let mut close = false;
            egui::Window::new(t!("無法播放", "Can't play"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.add(egui::Label::new(msg).wrap());
                    ui.add_space(8.0);
                    if ui.button(t!("確定", "OK")).clicked() {
                        close = true;
                    }
                });
            if close {
                self.error = None;
            }
        }
    }
}

/// 快捷鍵說明:目前設定的按鍵(含自訂),加上滑鼠操作等固定的項目
pub(crate) fn help(km: &crate::keymap::Keymap) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = crate::keymap::ACTIONS
        .iter()
        .filter_map(|d| {
            let k = km.label(d.act);
            (!k.is_empty()).then(|| (k, d.label().to_string()))
        })
        .collect();
    for (k, v) in [
        (t!("單擊畫面", "Click the video"), t!("播放 / 暫停", "Play / pause")),
        (t!("雙擊畫面 / Esc", "Double-click / Esc"), t!("全螢幕 / 離開全螢幕或迷你模式", "Fullscreen / leave fullscreen or mini mode")),
        (t!("滾輪", "Wheel"), t!("音量", "Volume")),
        (t!("觸控板捏合 / Ctrl+滾輪", "Touchpad pinch / Ctrl+wheel"), t!("縮放 (1x ~ 10x)", "Zoom (1x – 10x)")),
        (t!("雙指滑動 / 左鍵拖曳", "Two-finger swipe / left-drag"), t!("平移(縮放後)", "Pan (when zoomed)")),
        (t!("滑鼠中鍵", "Middle click"), t!("重置縮放", "Reset zoom")),
        ("Ctrl+V", t!("貼上網址或檔案路徑直接開啟", "Paste a URL or file path to open it")),
        (t!("拖放", "Drag and drop"), t!("開啟影片或資料夾 (Shift = 加入清單);字幕檔 = 載入字幕", "Open videos or folders (Shift = add to playlist); subtitle file = load subtitles")),
    ] {
        out.push((k.to_string(), v.to_string()));
    }
    out
}

impl eframe::App for App {
    /// 和畫面無關的工作:mpv 事件(播完換下一個)、背景執行緒的結果、音量平衡、預先解析等。
    /// eframe 在視窗最小化 / 被遮住時不會呼叫 `ui`,只呼叫 `logic`;放在這裡最小化時才會繼續換下一個檔案。
    /// 視窗看得到時,每一格都會在 `ui` 之前先呼叫這裡。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let ctx = ctx.clone();
        self.poll_events(&ctx);
        self.media_tick(&ctx);
        self.poll_thumbs(&ctx);
        self.poll_bg_messages();
        self.poll_crop();
        self.poll_opensubs();
        self.poll_mpv_update();
        self.poll_scan();
        self.poll_ipc(&ctx);
        self.poll_yt();
        self.poll_sort();
        self.poll_sub_jobs();
        self.sb.poll();
        if self.settings_dirty.map(|t| t.elapsed() > Duration::from_secs(1)).unwrap_or(false) {
            self.settings.save();
            self.settings_dirty = None;
        }
        self.tabs_tick();
        self.promote_tick(&ctx);
        self.agc_tick();
        self.sleep_tick(&ctx);
        self.remote_tick(&ctx);
        self.wt_tick(&ctx);
        // 每秒:預先解析上一部 / 下一部、把下一部排進 mpv 的清單
        if self.prefetch_tick.elapsed() >= Duration::from_secs(1) {
            self.prefetch_tick = Instant::now();
            if self.st.loaded {
                self.start_prefetch_next();
                self.sponsor_prefetch_next();
                self.queue_next_tick();
                self.audio_watchdog();
            }
        }
        self.af_debug_tick();
        // SP_DEBUG_SUBTEXT:每秒印出畫面上的字幕(主 / 雙語原文),測試跳轉後字幕有沒有顯示
        if std::env::var_os("SP_DEBUG_SUBTEXT").is_some() && self.st.loaded && self.ip_debug_last.elapsed() >= Duration::from_secs(1) {
            self.ip_debug_last = Instant::now();
            let g = |k: &str| self.mpv.get_string(k).unwrap_or_default().replace('\n', " ");
            eprintln!("subtext pos={:.1} sid={} sec={} main={:?} second={:?}", self.st.pos, self.sid, self.secondary_sid, g("sub-text"), g("secondary-sub-text"));
        }
        self.ip_debug_tick();
        self.skip_hidden_frames(&ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let frame_t0 = Instant::now();
        let frame_no = crate::DBG_FRAME_NO.fetch_add(1, Ordering::Relaxed) + 1;
        if frame_no <= 3 {
            dbg_t(&format!("egui frame #{frame_no} begin"));
        }
        let ctx = ui.ctx().clone();
        if self.tex_id.is_none() {
            self.tex_id = Some(frame.register_native_glow_texture(self.tex_raw));
        }

        self.check_refresh(frame);
        self.hwnd = display::hwnd_of(frame);
        self.fs_update(&ctx);
        self.handle_drops(&ctx);
        self.handle_paste(&ctx);
        self.handle_keys(&ctx);
        self.mini_edge_press = self.mini_edges(&ctx);
        let fs = self.fs_layout();

        // 控制列在全螢幕時自動淡出
        let now = Instant::now();
        let active = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::MouseWheel { .. }
                )
            })
        });
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let over_ctrl = hover.map(|p| self.ctrl_rect.contains(p)).unwrap_or(false);
        if active || over_ctrl || egui::Popup::is_any_open(&ctx) {
            self.last_activity = now;
        }
        let idle = now.duration_since(self.last_activity);
        let ctrl_visible = !fs || (idle < Duration::from_millis(2500) && !self.fs_animating());

        if !fs && !self.is_mini() {
            let r = egui::Panel::bottom("controls")
                .frame(Frame::new().fill(Color32::from_rgb(28, 30, 36)).inner_margin(Margin::symmetric(10, 4)))
                .show(ui, |ui| self.controls_ui(ui));
            self.ctrl_rect = r.response.rect;
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::BLACK))
            .show(ui, |ui| self.video_ui(ui));
        self.paint_danmaku(&ctx);
        self.info_ui(&ctx);

        if self.is_mini() {
            let show = (hover.is_some() && idle < Duration::from_millis(2500)) || egui::Popup::is_any_open(&ctx);
            self.mini_overlay(&ctx, show);
            if show {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        if fs {
            let a = ctx.animate_bool_with_time(Id::unique("fs_ctrl_vis"), ctrl_visible, 0.25);
            if a > 0.01 {
                let screen = ctx.content_rect();
                let r = egui::Area::new(Id::unique("fs_controls"))
                    .order(Order::Foreground)
                    .anchor(Align2::LEFT_BOTTOM, Vec2::ZERO)
                    .show(&ctx, |ui| {
                        ui.set_opacity(a);
                        Frame::new()
                            .fill(Color32::from_black_alpha(205))
                            .inner_margin(Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.set_width(screen.width() - 20.0);
                                self.controls_ui(ui);
                            });
                    });
                self.ctrl_rect = r.response.rect;
            } else {
                self.ctrl_rect = Rect::NOTHING;
                if self.vrect.contains(hover.unwrap_or(Pos2::ZERO)) {
                    ctx.set_cursor_icon(CursorIcon::None);
                }
            }
            if ctrl_visible {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }

        let vr = self.vrect;
        self.paint_osd(&ctx, vr);
        self.sponsor_skip_ui(&ctx);
        self.windows_ui(&ctx);
        self.playlist_window(&ctx);
        self.bookmarks_window(&ctx);
        self.history_window(&ctx);
        self.opensubs_window(&ctx);
        self.sub_sync_window(&ctx);
        self.export_window(&ctx);
        self.bookmark_prompt_ui(&ctx);
        self.sub_style_window(&ctx);
        self.settings_window(&ctx);
        self.remote_window(&ctx);
        self.wt_window(&ctx);
        self.lyrics_picker_window(&ctx);
        self.lyrics_font_tick(&ctx);
        self.danmaku_settings_window(&ctx);
        self.apply_on_top(&ctx);
        self.apply_ui_scale(&ctx);
        self.trans_settings_window(&ctx);
        self.url_window(&ctx);
        self.default_prompt_ui(&ctx);
        self.drop_overlay(&ctx);

        // 記住視窗大小、位置與最大化狀態
        self.track_window(&ctx, frame);

        self.debug_hooks(&ctx);
        if self.show_playlist && std::env::var_os("SP_DEBUG_LOG").is_some() {
            eprintln!("frame_ms {:.2}", frame_t0.elapsed().as_secs_f64() * 1000.0);
        }
        if frame_no <= 3 {
            dbg_t(&format!("egui frame #{frame_no} ui() end ({:.1} ms)", frame_t0.elapsed().as_secs_f64() * 1000.0));
        }
        if crate::dbg_on() {
            let us = frame_t0.elapsed().as_micros() as u64;
            let mut s = crate::DBG_STATS.lock().unwrap();
            s.sum_us += us;
            s.max_us = s.max_us.max(us);
            s.frames += 1;
            let since = *s.since.get_or_insert_with(Instant::now);
            let el = since.elapsed().as_secs_f64();
            if el >= 5.0 {
                eprintln!(
                    "[stats] {:.1}s: ui() frames={} ({:.1}/s) avg={:.2} ms max={:.2} ms | mpv renders={} ({:.1}/s) | paused={}",
                    el,
                    s.frames,
                    s.frames as f64 / el,
                    s.sum_us as f64 / s.frames.max(1) as f64 / 1000.0,
                    s.max_us as f64 / 1000.0,
                    s.renders,
                    s.renders as f64 / el,
                    self.st.paused
                );
                *s = crate::FrameStats { sum_us: 0, max_us: 0, frames: 0, renders: 0, since: Some(Instant::now()) };
            }
        }
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        self.save_resume();
        self.settings.save();
        // 保存的播放清單分頁(含播放中分頁目前的位置)
        if self.tabs.iter().any(|t| t.saved) || self.tabs_dirty.is_some() {
            self.save_tabs();
        }
        // 預先解析的結果檔含有綁定本機 IP 的串流網址,不留下來
        self.cancel_prefetch();
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        crate::ytlist::kill_all();
        crate::ytlist::clear_prefetch_dir(&[]);
        self.video_gen.fetch_add(1, Ordering::Relaxed);
        crate::localtr::stop_server();
        if crate::dbg_on() {
            let g = |k: &str| self.mpv.get_i64(k).unwrap_or(-1);
            eprintln!("frame drops at exit: vo={} decoder={} delayed={}", g("frame-drop-count"), g("decoder-frame-drop-count"), g("vo-delayed-frame-count"));
        }
        if let Ok(mut st) = self.gl.lock() {
            st.render = None; // 在 GL context 仍有效時釋放 mpv 的渲染資源
            if let Some(gl) = gl {
                unsafe {
                    gl.delete_framebuffer(st.fbo);
                    gl.delete_texture(st.tex);
                }
            }
        }
    }
}

impl App {
    /// 另開一個完全獨立的播放器視窗(不接收也不轉交其他程式開啟的檔案)
    pub(crate) fn spawn_new_window(&mut self) {
        // 先存設定,新視窗才會用到目前的設定
        self.settings.save();
        let res = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--new").spawn());
        if let Err(e) = res {
            self.osd(tf!("無法開新視窗: {e}", "Can't open a new window: {e}"));
        }
    }

    /// 重新啟動程式(切換繪圖後端用),會從目前位置繼續播放。
    pub(crate) fn restart_app(&mut self, ctx: &egui::Context) {
        // 先寫入續播位置與設定,新程式啟動時才讀得到
        let pos = self.st.pos;
        if let Some(p) = self.cur_path.clone() {
            if self.st.loaded && pos > 1.0 {
                self.resume.set(&p.to_string_lossy(), pos);
            }
        }
        self.resume.save();
        self.settings.save();
        let Ok(exe) = std::env::current_exe() else {
            self.osd(t!("無法重新啟動", "Can't restart"));
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        if let Some(p) = &self.cur_path {
            cmd.arg(p);
        }
        cmd.env("SP_NO_FORWARD", "1");
        // 沿用同一個號碼(等舊程式結束後接手);原本就是獨立視窗的,重新啟動後也維持獨立
        cmd.env("SP_SLOT", crate::instance_slot().to_string());
        if self.ipc_rx.is_none() {
            cmd.env("SP_INDEPENDENT", "1");
        }
        match cmd.spawn() {
            Ok(_) => {
                // 關閉時不要再寫入續播記錄(避免蓋掉剛存的位置)
                self.cur_path = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            }
            Err(e) => self.osd(tf!("無法重新啟動: {e}", "Can't restart: {e}")),
        }
    }

    pub(crate) fn make_default(&mut self) {
        match assoc::register() {
            Ok(()) => {
                assoc::open_settings();
                self.osd(t!("已登錄為影片播放器,請在開啟的設定頁中選擇「簡易播放器」", "Registered as a video player; choose '簡易播放器' (SimplePlayer) on the settings page that opened"));
            }
            Err(e) => self.error = Some(tf!("無法登錄為預設播放器:\n{e}", "Couldn't register as the default player:\n{e}")),
        }
    }

    pub(crate) fn default_prompt_ui(&mut self, ctx: &egui::Context) {
        if !self.show_default_prompt {
            return;
        }
        let mut choice = 0;
        egui::Window::new(t!("設為預設播放器", "Set as default player"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(430.0);
                ui.label(RichText::new(t!("要把「簡易播放器」設為預設的影片播放器嗎?", "Make SimplePlayer your default video player?")).strong());
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(t!("Windows 不允許程式自行變更預設值。按「設定…」後會開啟系統的「預設應用程式」頁面,請在其中選擇「簡易播放器」。", "Windows doesn't let programs change defaults themselves. 'Settings…' opens the system 'Default apps' page; choose '簡易播放器' (SimplePlayer) there."))
                            .small()
                            .weak(),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(t!("設定…", "Settings…")).clicked() {
                        choice = 1;
                    }
                    if ui.button(t!("以後再說", "Not now")).clicked() {
                        choice = 2;
                    }
                    if ui.button(t!("不要再問", "Don't ask again")).clicked() {
                        choice = 3;
                    }
                });
            });
        match choice {
            1 => {
                self.show_default_prompt = false;
                self.make_default();
            }
            2 => self.show_default_prompt = false,
            3 => {
                self.show_default_prompt = false;
                self.settings.default_prompt = "never".into();
                self.settings.save();
            }
            _ => {}
        }
    }

    /// 從檔案總管拖曳到視窗上方時的提示。
    pub(crate) fn drop_overlay(&self, ctx: &egui::Context) {
        let (any, paths): (bool, Vec<PathBuf>) =
            ctx.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).collect()));
        if !any {
            return;
        }
        let all_subs = !paths.is_empty() && paths.iter().all(|p| features::is_sub(p));
        let text = if all_subs { t!("放開以載入字幕", "Drop to load subtitles") } else { t!("放開以開啟  (按住 Shift 為加入清單)", "Drop to open  (hold Shift to add to playlist)") };
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop_overlay")));
        let r = ctx.content_rect();
        painter.rect_filled(r, 0.0, Color32::from_black_alpha(150));
        painter.rect_stroke(r.shrink(12.0), 12.0, Stroke::new(3.0, ACCENT), egui::StrokeKind::Inside);
        painter.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(26.0), Color32::WHITE);
        ctx.request_repaint();
    }

    /// 自動化測試用:由環境變數啟動,正常使用不會觸發。
    pub(crate) fn debug_hooks(&mut self, ctx: &egui::Context) {
        // SP_DEBUG_SUBADD=<srt 檔>:播放開始後用 data:// 加入這個字幕(模擬 Bilibili 的 CC 字幕)
        if let (Ok(f), true) = (std::env::var("SP_DEBUG_SUBADD"), self.st.loaded && self.st.pos > 1.0) {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DONE.swap(true, Ordering::Relaxed) {
                if let Ok(text) = std::fs::read_to_string(&f) {
                    // 和 mpv 的 ytdl hook 加 Bilibili 字幕的方式一樣:data:// 外面再包一層 edl://
                    let inner = format!("data://text/plain,{text}");
                    let url = format!("edl://!no_clip;!delay_open,media_type=sub,codec=subrip;%{}%{inner}", inner.len());
                    let lang = std::env::var("SP_DEBUG_SUBADD_LANG").unwrap_or_else(|_| "en-US".into());
                    self.mpv.command_async(&["sub-add", &url, "auto", &lang, &lang]);
                    dbg_t("debug: added data:// subtitle");
                }
            }
        }
        // SP_DEBUG_PREVIEW=10,30,50:播放開始幾秒後依序要這些時間點的縮圖(測試串流預覽用)
        if let (Ok(spec), true) = (std::env::var("SP_DEBUG_PREVIEW"), self.st.loaded && self.st.pos > 3.0) {
            static DONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
            let ts: Vec<f64> = spec.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let i = DONE.load(Ordering::Relaxed);
            let mut last = LAST.lock().unwrap();
            if i < ts.len() && last.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                *last = Some(Instant::now());
                DONE.store(i + 1, Ordering::Relaxed);
                dbg_t(&format!("debug preview request {:.1}s", ts[i]));
                self.thumbs.request(ts[i]);
            }
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        // SP_DEBUG_SETTINGS=dm:啟動時開啟彈幕設定視窗(截圖測試用)
        if std::env::var("SP_DEBUG_SETTINGS").as_deref() == Ok("dm") {
            self.show_danmaku_settings = true;
        }
        // SP_DEBUG_SETTINGS=0..4:啟動時開啟設定視窗的第幾個分頁(截圖測試用)
        if let Some(n) = std::env::var("SP_DEBUG_SETTINGS").ok().and_then(|v| v.parse::<usize>().ok()) {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DONE.swap(true, Ordering::Relaxed) {
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::nth(n);
            }
        }
        // SP_DEBUG_NAV=next@25,prev@40:啟動後第幾秒按「下一部」/「上一部」(測試清單切換用)
        if let Ok(spec) = std::env::var("SP_DEBUG_NAV") {
            static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            static DONE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
            let steps: Vec<(&str, f64)> = spec.split(',').filter_map(|x| x.split_once('@')).filter_map(|(a, s)| s.parse().ok().map(|s| (a, s))).collect();
            let i = DONE.load(Ordering::Relaxed);
            if let Some((act, at)) = steps.get(i) {
                if t >= *at {
                    DONE.store(i + 1, Ordering::Relaxed);
                    dbg_t(&format!("debug nav: {act} (idx {})", self.idx));
                    // 「上一部」在播放超過 3 秒時會先回到開頭:測試時直接切到上一部
                    // seek:N = 跳到第 N 秒(測試跳轉後的字幕);suboff = 關閉字幕
                    if let Some(sec) = act.strip_prefix("seek:").and_then(|v| v.parse::<f64>().ok()) {
                        self.seek_abs(sec, true);
                    } else if *act == "suboff" {
                        self.select_track("sub", None);
                    } else if *act == "subvis" {
                        self.toggle_sub_visibility();
                    } else if *act == "mini" {
                        self.toggle_mini(ctx);
                    } else if let Some((band, db)) = act.strip_prefix("eq:").and_then(|v| v.split_once(':')) {
                        // eq:頻段索引:增益 — 即時調整等化器(測試 af-command)
                        if let (Ok(b), Ok(d)) = (band.parse::<usize>(), db.parse::<f32>()) {
                            let mut g = crate::audio::effective_gains(&self.settings);
                            if b < g.len() {
                                g[b] = d;
                                self.settings.eq_enabled = true;
                                self.settings.eq_preset = "custom".into();
                                self.settings.eq_gains = g;
                                self.update_eq();
                                eprintln!("eq now af={:?} in_chain={}", self.mpv.get_string("af"), self.eq_in_chain);
                            }
                        }
                    } else if *act == "devices" {
                        for d in &self.audio_devices {
                            eprintln!("device {:?} = {:?}", d.name, d.desc);
                        }
                    } else if let Some((t, note)) = act.strip_prefix("bm:").and_then(|v| v.split_once(':')) {
                        if let Ok(t) = t.parse::<f64>() {
                            self.bookmark_add(t, note);
                        }
                    } else if *act == "bmnext" {
                        self.bookmark_step(1);
                        eprintln!("bmnext -> pos {:.1}", self.st.pos);
                    } else if let Some(v) = act.strip_prefix("sync:") {
                        // 字幕校正測試:step+ / step- / cur / mark0 / mark1 / apply / nudge+2
                        match v {
                            "step+" => self.sub_step_align(1),
                            "step-" => self.sub_step_align(-1),
                            "cur" => self.sub_align_current(),
                            "mark0" => self.sub_mark_point(0),
                            "mark1" => self.sub_mark_point(1),
                            "apply" => self.sub_apply_two_point(),
                            "nudge+2" => self.nudge_sub_delay(2.0),
                            _ => {}
                        }
                        eprintln!(
                            "sync {v}: pos={:.2} sub-start={:?} delay={:?} speed={:?} secondary={:?} points={:?}",
                            self.st.pos,
                            self.mpv.get_f64("sub-start"),
                            self.mpv.get_f64("sub-delay"),
                            self.mpv.get_f64("sub-speed"),
                            self.mpv.get_f64("secondary-sub-delay"),
                            self.sync.points
                        );
                    } else if *act == "mpvcheck" {
                        self.mpv_check_update();
                    } else if *act == "mpvforce" {
                        // 測試用:把目前版本當成舊版,下載最新版
                        if let Ok(rel) = crate::mpvupdate::fetch_latest() {
                            eprintln!("mpvupdate: latest {} sha256={:?} size={}", rel.asset_name, rel.sha256, rel.size);
                            self.upd.release = Some(rel);
                            self.mpv_download_update();
                        }
                    } else if *act == "os" {
                        self.open_subs_search();
                    } else if let Some(k) = act.strip_prefix("oskey:") {
                        // 測試用:直接設定 OpenSubtitles 金鑰並搜尋
                        if let Some(sealed) = crate::translate::seal_key(k) {
                            self.settings.opensubs_key = sealed;
                        }
                        self.open_subs_search();
                        self.os_start_search();
                    } else if let Some(v) = act.strip_prefix("export:") {
                        // 片段匯出測試:export:mp4|gif:起點:終點:輸出檔
                        let p: Vec<&str> = v.splitn(4, ':').collect();
                        if p.len() == 4 {
                            self.open_export();
                            self.export.fmt = if p[0] == "gif" { crate::export::ClipFmt::Gif } else { crate::export::ClipFmt::Mp4 };
                            self.export.a = p[1].parse().unwrap_or(0.0);
                            self.export.b = p[2].parse().unwrap_or(0.0);
                            eprintln!("export encoders={:?}", self.export.encoders);
                            self.start_export(PathBuf::from(p[3]));
                            eprintln!("export start: {}", self.export.status);
                        }
                    } else if *act == "exportcancel" {
                        self.export.open = true;
                        eprintln!("export cancel requested");
                        self.export_cancel();
                    } else if let Some(v) = act.strip_prefix("shot:") {
                        // 截圖測試:shot:格式:品質:字幕(0/1)
                        let p: Vec<&str> = v.split(':').collect();
                        if p.len() == 3 {
                            self.settings.shot_format = p[0].into();
                            self.settings.shot_quality = p[1].parse().unwrap_or(90);
                            self.settings.shot_subs = p[2] == "1";
                        }
                        self.screenshot();
                    } else if *act == "hist" {
                        self.toggle_history();
                    } else if *act == "bmwin" {
                        self.show_bookmarks = !self.show_bookmarks;
                    } else if *act == "list" {
                        self.toggle_playlist();
                        eprintln!("playlist idx={} items={:?}", self.idx, self.playlist);
                    } else if *act == "updstatus" {
                        eprintln!("mpvupdate status: {} ready={} version={:?}", self.upd.status, self.upd.ready, self.mpv.get_string("mpv-version"));
                    } else if *act == "info" {
                        self.toggle_info();
                    } else if *act == "props" {
                        for k in ["tone-mapping", "target-peak", "hdr-compute-peak", "deinterlace", "deinterlace-active", "video-params/gamma", "video-params/primaries", "af", "audio-device", "screenshot-format"] {
                            eprintln!("prop {k} = {:?}", self.mpv.get_string(k));
                        }
                    } else if *act == "rot" {
                        self.rotate_by(90);
                    } else if *act == "crop" {
                        self.toggle_autocrop();
                    } else if let Some(a) = act.strip_prefix("aspect:") {
                        self.set_aspect(a);
                    } else if *act == "dims" {
                        let g = |k: &str| self.mpv.get_i64(k).unwrap_or(-1);
                        eprintln!(
                            "dims dw={} dh={} rotate={} crop={:?} aspect={} out={}x{} out_rot={} params_rot={}",
                            self.st.dw,
                            self.st.dh,
                            self.rotate,
                            self.crop,
                            self.aspect,
                            g("video-out-params/dw"),
                            g("video-out-params/dh"),
                            g("video-out-params/rotate"),
                            g("video-params/rotate")
                        );
                    } else if let Some(n) = act.strip_prefix("sleepsec:").and_then(|v| v.parse::<u64>().ok()) {
                        // 睡眠定時測試:N 秒後
                        self.sleep_set(Some(crate::sleep::SleepMode::At { deadline: Instant::now() + Duration::from_secs(n), minutes: 1 }));
                    } else if *act == "sleepeof" {
                        self.sleep_set(Some(crate::sleep::SleepMode::EndOfFile));
                    } else if *act == "audioonly" {
                        self.toggle_audio_only();
                    } else if *act == "lyrics_online" {
                        self.audio_online_lyrics(true);
                    } else if *act == "lyricsrc" {
                        eprintln!("lyricsrc {} path={:?}", self.audio.lyrics_debug(), self.cur_path);
                    } else if *act == "audiostate" {
                        eprintln!("audio mode={:?} forced={} lyrics={:?} meta={:?} vid={:?} margins_left={:?} subvis={:?}", self.audio_mode(), self.audio.forced, self.audio.lyrics_len(), self.audio.meta, self.mpv.get_string("vid"), self.mpv.get_f64("video-margin-ratio-left"), self.mpv.get_string("sub-visibility"));
                    } else if *act == "state" {
                        eprintln!("state pos={:.2} paused={} speed={} vol={} title={:?} idx={}/{}", self.st.pos, self.st.paused, self.st.speed, self.st.volume, self.st.title, self.idx, self.playlist.len());
                    } else if *act == "wthost" {
                        self.wt_host();
                        self.wt.open = true;
                        eprintln!("wt: {}", self.wt_debug());
                    } else if let Some(v) = act.strip_prefix("wtjoin:") {
                        // wtjoin:位址:連接埠:代碼
                        if let Some((addr, code)) = v.rsplit_once(':') {
                            self.wt_debug_join(addr, code);
                        }
                    } else if *act == "rename" {
                        // 1.3.0 測試:打開重新命名視窗
                        self.show_playlist = true;
                        let i = self.view_tab;
                        self.apply_tab_action(crate::playlist::TabAction::StartRename(i));
                    } else if *act == "tabs" {
                        let t: Vec<String> = self.tabs.iter().map(|t| format!("{}(saved={},wt={},n={})", t.name, t.saved, t.wt, t.items.len())).collect();
                        eprintln!("tabs primary={} slot={} play_tab={} {:?} rename={:?}", crate::is_primary(), crate::instance_slot(), self.play_tab, t, self.tab_rename.as_ref().map(|r| (&r.1, r.2)));
                    } else if let Some(n) = act.strip_prefix("save:").and_then(|v| v.parse::<usize>().ok()) {
                        self.set_tab_saved(n, true);
                    } else if let Some(i) = act.strip_prefix("rm:").and_then(|v| v.parse::<usize>().ok()) {
                        self.row_edit(self.play_tab, crate::playlist::RowEdit::Remove(i));
                    } else if let Some((a, b)) = act.strip_prefix("mv:").and_then(|v| v.split_once(':')) {
                        if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                            self.row_edit(self.play_tab, crate::playlist::RowEdit::Move(a, b));
                        }
                    } else if let Some(i) = act.strip_prefix("playv:").and_then(|v| v.parse::<usize>().ok()) {
                        self.view_tab = self.play_tab;
                        self.play_from_view(i);
                    } else if let Some(p) = act.strip_prefix("add:") {
                        self.open_paths(vec![PathBuf::from(p)], true);
                    } else if let Some(v) = act.strip_prefix("mbg:") {
                        let old = crate::musicbg::wants_meter(&self.settings);
                        match v {
                            "reactive" => self.settings.mbg_reactive = !self.settings.mbg_reactive,
                            e => self.settings.mbg_effect = e.to_string(),
                        }
                        if crate::musicbg::wants_meter(&self.settings) != old {
                            self.apply_af();
                        }
                        eprintln!("mbg effect={} reactive={} af={:?}", self.settings.mbg_effect, self.settings.mbg_reactive, self.mpv.get_string("af"));
                    } else if *act == "mbginfo" {
                        eprintln!("mbg {} af={:?} viz={:?}", self.audio.bg.debug(), self.mpv.get_string("af"), self.mpv.get_string("af-metadata/viz"));
                    } else if let Some((k, v)) = act.strip_prefix("lyr:").and_then(|v| v.split_once('=')) {
                        match k {
                            "anim" => self.settings.lyr_anim = v.into(),
                            "size" => self.settings.lyr_size = v.parse().unwrap_or(16.0),
                            "scale" => self.settings.lyr_scale = v.parse().unwrap_or(1.2),
                            "align" => self.settings.lyr_align = v.into(),
                            "font" => self.settings.lyr_font = v.into(),
                            "trans" => self.settings.lyr_translation = v == "1",
                            "src" => self.settings.lyr_sources = v.split('+').map(str::to_string).collect(),
                            _ => {}
                        }
                        eprintln!("lyr {k}={v} font_loaded={:?}", self.lyr_font_loaded);
                    } else if *act == "lyrpick" {
                        self.audio_online_lyrics(true);
                    } else if let Some(i) = act.strip_prefix("lyruse:").and_then(|v| v.parse::<usize>().ok()) {
                        self.lyrics_debug_use(i);
                    } else if let Some(d) = act.strip_prefix("lyrnudge:").and_then(|v| v.parse::<f64>().ok()) {
                        self.lyrics_nudge(d);
                    } else if let Some(id) = act.strip_prefix("act:") {
                        // 任何快捷鍵動作(依 keymap 的 id)
                        if let Some(d) = crate::keymap::ACTIONS.iter().find(|d| d.id == id) {
                            self.run_action(d.act, ctx);
                        }
                    } else if *act == "coverdbg" {
                        let g = |k: &str| self.mpv.get_string(k);
                        eprintln!(
                            "coverdbg margins={:?} osd={:?}x{:?} dwidth={:?} dheight={:?} align={:?}/{:?} pan={:?}/{:?} zoom={:?} panscan={:?} aspect={:?} keepaspect={:?} vf={:?}",
                            [g("video-margin-ratio-left"), g("video-margin-ratio-right"), g("video-margin-ratio-top"), g("video-margin-ratio-bottom")],
                            g("osd-width"), g("osd-height"), g("dwidth"), g("dheight"), g("video-align-x"), g("video-align-y"),
                            g("video-pan-x"), g("video-pan-y"), g("video-zoom"), g("panscan"), g("video-aspect-override"), g("keepaspect"), g("vf")
                        );
                    } else if *act == "wtleave" {
                        self.wt_leave();
                    } else if *act == "wtinfo" {
                        eprintln!("wt: {}", self.wt_debug());
                    } else if *act == "pause" {
                        self.toggle_pause();
                    } else if *act == "next" {
                        self.next_file()
                    } else {
                        self.play_index(self.idx.saturating_sub(1))
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        // SP_DEBUG_LOCAL_INSTALL=1:啟動後下載本機翻譯模型,進度與結果印到 stderr(測試用)
        if std::env::var_os("SP_DEBUG_LOCAL_INSTALL").is_some() {
            static JOB: std::sync::OnceLock<Arc<crate::localtr::InstallJob>> = std::sync::OnceLock::new();
            let job = JOB.get_or_init(|| {
                let j = crate::localtr::spawn_install(self.wake.clone());
                self.local_install = Some(j.clone());
                j
            });
            {
                if let Ok(s) = job.state.lock() {
                    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
                    let line = format!("{} err={:?} finished={}", s.phase, s.error, s.finished);
                    if let Ok(mut l) = LAST.lock() {
                        if *l != line {
                            eprintln!("INSTALL {line} done={} total={}", s.done, s.total);
                            *l = line;
                        }
                    }
                }
            }
        }
        // SP_DEBUG_SORT=name|created|modified|random|reverse(可用逗號串接):清單建好後依序排序,測試用
        if !self.dbg_sort_done && !self.scanning && self.playlist.len() > 1 && !self.sort_busy {
            if let Ok(spec) = std::env::var("SP_DEBUG_SORT") {
                use crate::sort::SortKey;
                let keys: Vec<SortKey> = spec
                    .split(',')
                    .filter_map(|s| match s.trim() {
                        "name" => Some(SortKey::Name),
                        "created" => Some(SortKey::Created),
                        "modified" => Some(SortKey::Modified),
                        "random" => Some(SortKey::Random),
                        "reverse" => Some(SortKey::Reverse),
                        _ => None,
                    })
                    .collect();
                if let Some(k) = keys.get(self.dbg_sort_step) {
                    self.sort_view_tab(*k);
                    let names: Vec<String> = self.playlist.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                    if !k.needs_io() {
                        eprintln!("SORT {k:?} idx={} cur={:?} -> {}", self.idx, self.cur_path.as_ref().and_then(|p| p.file_name()), names.join(" | "));
                    }
                    self.dbg_sort_step += 1;
                } else {
                    self.dbg_sort_done = true;
                }
            }
        }
        if self.dbg_sort_logged != self.dbg_sort_step && !self.sort_busy && std::env::var_os("SP_DEBUG_SORT").is_some() {
            // 背景排序(時間)完成後印出結果
            let names: Vec<String> = self.playlist.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
            eprintln!("SORTED step {} idx={} cur={:?} -> {}", self.dbg_sort_step, self.idx, self.cur_path.as_ref().and_then(|p| p.file_name()), names.join(" | "));
            self.dbg_sort_logged = self.dbg_sort_step;
        }
        // SP_DEBUG_QUIT_SECS=N:第一個影片畫面出現 N 秒後自動關閉(沒開檔案時從啟動起算),量測用
        if let Some(n) = std::env::var("SP_DEBUG_QUIT_SECS").ok().and_then(|s| s.parse::<f64>().ok()) {
            let base = match crate::DBG_FIRST_VIDEO.get() {
                Some(t) => Some(*t),
                None if self.cur_path.is_none() => crate::START.get().copied(),
                None => None,
            };
            if let Some(b) = base {
                if b.elapsed().as_secs_f64() >= n {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(prefix) = self.dbg_dump.clone() {
            if self.st.pos > 1.0 && self.dbg_frames == 0 {
                self.gl.lock().unwrap().dump = Some(PathBuf::from(format!("{prefix}.ppm")));
                self.redraw.store(true, Ordering::Release);
                self.dbg_frames = 1;
                ctx.request_repaint();
            } else if self.dbg_frames > 0 {
                self.dbg_frames += 1;
                if self.dbg_frames > 6 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    ctx.request_repaint();
                }
            }
        }
        if let Some(t) = self.dbg_thumb {
            if self.st.loaded && self.last_thumb_req == i64::MIN {
                self.thumbs.request(t);
                self.last_thumb_req = 0;
            }
            if let Some(tex) = &self.last_thumb {
                let s = tex.size();
                eprintln!("THUMB_OK {}x{}", s[0], s[1]);
                self.dbg_thumb = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}
