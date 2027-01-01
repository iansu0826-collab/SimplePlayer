//! 介面:基本播放操作(暫停、跳轉、音量、縮放)、影片區域、視窗、eframe 主迴圈。
//! 其他部分拆在 playback.rs、events.rs、input.rs、controls.rs、seekbar.rs。

use super::*;
use eframe::egui::{Frame, Margin, Modifiers};

// ---------------------------------------------------------------------------
// 圖示按鈕(轉接至 ui_kit::Icon 24×24 向量圖示系統)
// ---------------------------------------------------------------------------

pub(crate) use crate::ui_kit::Icon;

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
        self.cancel_stream_retry("user play/pause");
        let np = !self.st.paused;
        self.mpv.set_flag("pause", np);
        self.st.paused = np;
        if self.st.loaded {
            self.osd_flash(!np);
        } else {
            self.osd(if np { t!("暫停", "Pause") } else { t!("播放", "Play") });
        }
    }

    pub(crate) fn seek_rel(&mut self, secs: f64) {
        if !self.st.loaded {
            return;
        }
        self.net.stalls.on_seek(Instant::now());
        self.mpv.command_async(&["seek", &format!("{secs}"), "relative+exact"]);
        self.osd_seek(secs);
    }

    pub(crate) fn seek_abs(&mut self, t: f64, exact: bool) {
        if !self.st.loaded {
            return;
        }
        self.net.stalls.on_seek(Instant::now());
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
        self.osd_volume();
    }

    pub(crate) fn toggle_mute(&mut self) {
        let m = !self.st.mute;
        self.mpv.set_flag("mute", m);
        self.st.mute = m;
        self.settings.mute = m;
        self.osd_volume();
    }

    pub(crate) fn set_speed(&mut self, s: f64) {
        let s = s.clamp(0.1, 8.0);
        self.mpv.set_f64("speed", s);
        self.st.speed = s;
        self.osd_speed();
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
            if crate::dbg_on() {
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
        if self.play_tab_remembers_progress() {
            return;
        }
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

        if resp.hovered() {
            let (zoom_delta, events, hover) = ui.input(|i| (i.zoom_delta(), i.events.clone(), i.pointer.hover_pos()));
            self.mouse_wheel(&events);
            if (zoom_delta - 1.0).abs() > 1e-4 {
                self.zoom_at(zoom_delta, hover.unwrap_or(rect.center()), rect);
            }
            if self.zoom > 1.0 {
                ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            }
        }
        // 長按左鍵拖曳字幕(這次按壓就不算暫停 / 平移)
        let sub_drag = self.sub_drag_ui(ui, rect, &resp);
        // 長按左鍵加速(放開時也不算單擊)
        let held = self.hold_ui(ui, &resp);
        if resp.dragged_by(egui::PointerButton::Primary) && self.zoom > 1.0 && !sub_drag {
            self.off += resp.drag_delta();
        }
        self.mouse_buttons(&ui.ctx().clone(), &resp);
        // 迷你模式:拖曳畫面 = 移動視窗(縮放後仍是平移)
        let mini = self.is_mini();
        if mini && self.zoom <= 1.0 && !sub_drag && !self.mini_edge_press && resp.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if resp.clicked_by(egui::PointerButton::Primary) && self.settings.click_pause && !sub_drag && !held && !self.mini_edge_press {
            self.toggle_pause();
        }
        if resp.double_clicked_by(egui::PointerButton::Primary) && !held {
            let ctx = ui.ctx().clone();
            if mini {
                self.exit_mini(&ctx);
            } else {
                self.toggle_fullscreen(&ctx);
            }
        }
        if !mini {
            crate::menus::debug_open_menu(&resp, "context");
            let mut menu = egui::Popup::context_menu(&resp);
            static HAS_NAV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *HAS_NAV.get_or_init(|| std::env::var_os("SP_DEBUG_NAV").is_some()) {
                menu = menu.at_position(rect.min + Vec2::splat(24.0));
            }
            menu.show(|ui| self.video_context_menu_ui(ui));
        }
        self.clamp_view(rect);
        self.push_view(rect);

        // 繪製:先在 callback 中把 mpv 畫到 FBO,再把 FBO 紋理貼到畫面上
        let ppp = ui.ctx().pixels_per_point();
        self.upscale_tick(rect, ppp);
        let (pw, ph) = ((rect.width() * ppp).round().max(1.0) as i32, (rect.height() * ppp).round().max(1.0) as i32);
        let gl_state = self.gl.clone();
        let redraw = self.redraw.clone();
        let thumb = self.thumb_frame(rect);
        let cb = egui_glow::CallbackFn::new(move |_info, painter| {
            let gl = painter.gl();
            let mut st = gl_state.lock().unwrap();
            st.last_paint = Instant::now();
            crate::thumbstore::save_pending(gl, &mut st, painter.intermediate_fbo(), Some(&thumb));
            if st.size != (pw, ph) {
                alloc_texture(gl, st.tex, pw, ph, st.fmt);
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
                crate::thumbstore::after_render(gl, &mut st, &thumb);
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
        self.help_window(ctx);
        if let Some(msg) = self.error.clone() {
            self.guided_error_dialog(ctx, &msg);
        }
    }

    /// U5 白話引導式錯誤視窗:標題說明「發生了什麼」+ 建議動作按鈕 + 可展開並可複製的詳細技術訊息
    fn guided_error_dialog(&mut self, ctx: &egui::Context, raw_msg: &str) {
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let is_url = self.cur_path.as_deref().is_some_and(is_url_path)
            || raw_msg.contains("http")
            || raw_msg.contains("yt-dlp")
            || raw_msg.contains("網路")
            || raw_msg.contains("串流")
            || raw_msg.contains("stream");
        let is_json = raw_msg.contains("JSON") || raw_msg.contains("外觀設定檔");

        let headline = if is_json {
            t!("無法匯入外觀設定檔", "Couldn't import appearance file")
        } else if is_url {
            t!("無法開啟這部網路影片", "Couldn't open this online video")
        } else if self.cur_path.is_some() {
            t!("無法播放這個檔案", "Couldn't play this file")
        } else {
            t!("操作未完成", "Operation couldn't complete")
        };

        let hint = if is_json {
            t!(
                "請確認選擇的是由簡易播放器匯出的 .json 外觀檔案,且檔案內容沒有被截斷。",
                "Make sure you selected a .json appearance file exported from SimplePlayer."
            )
        } else if is_url {
            t!(
                "可能是網路連線不穩、影片需要帳號登入權限(年齡或會員限制),或網站格式改版需要更新 yt-dlp。",
                "The connection may have timed out, the video may require sign-in, or yt-dlp may need an update."
            )
        } else {
            t!(
                "請確認檔案仍然存在、網路磁碟已連線,且檔案沒有損毀或格式不支援。",
                "Check that the file still exists, any network drive is connected, and the format is supported."
            )
        };

        let (summary_msg, extra_tech) = raw_msg
            .split_once("\n\n詳細訊息：")
            .or_else(|| raw_msg.split_once("\n\n詳細訊息:"))
            .or_else(|| raw_msg.split_once("\n\nDetails:"))
            .unwrap_or((raw_msg, ""));

        let mut open = true;
        let mut act = 0u8; // 1=close, 2=retry, 3=next, 4=settings
        crate::ui_kit::dialog(ctx, headline, &mut open, 480.0, None, crate::ui_kit::DialogPos::Center, false, |ui| {
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                crate::ui_kit::paint_icon(ui.painter(), ir, Icon::Error, pal.danger);
                ui.add(egui::Label::new(RichText::new(summary_msg.trim()).strong().color(pal.text)).wrap());
            });
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(hint).size(th.type_scale[1]).color(pal.text_weak)).wrap());
            ui.add_space(14.0);

            ui.horizontal_wrapped(|ui| {
                if self.cur_path.is_some() && !is_json && crate::ui_kit::primary_button(ui, t!("重試", "Retry")).clicked() {
                    act = 2;
                }
                if self.playlist.len() > 1 && !is_json && crate::ui_kit::secondary_button(ui, t!("下一部", "Next")).clicked() {
                    act = 3;
                }
                if !is_json && crate::ui_kit::secondary_button(ui, t!("開啟設定…", "Open settings…")).clicked() {
                    act = 4;
                }
                if crate::ui_kit::secondary_button(ui, t!("關閉", "Close")).clicked() {
                    act = 1;
                }
            });

            // 可展開的技術詳細訊息 + 複製
            ui.add_space(8.0);
            ui.separator();
            let toggle_lbl = if self.err_details_open {
                t!("[-] 隱藏詳細訊息", "[-] Hide details")
            } else {
                t!("[+] 顯示詳細訊息", "[+] Show details")
            };
            if ui.add(egui::Button::new(RichText::new(toggle_lbl).size(th.type_scale[1]).color(pal.text_weak)).frame(false)).clicked() {
                self.err_details_open = !self.err_details_open;
            }
            if self.err_details_open {
                let mut detail = format!("Error: {}", summary_msg.trim());
                if !extra_tech.trim().is_empty() {
                    detail.push('\n');
                    detail.push_str(extra_tech.trim());
                }
                if let Some(p) = &self.cur_path {
                    detail.push_str(&format!("\nPath: {}", p.to_string_lossy()));
                }
                if !self.last_errors.is_empty() {
                    detail.push_str("\n--- mpv / yt-dlp log ---");
                    for line in &self.last_errors {
                        detail.push('\n');
                        detail.push_str(line);
                    }
                }
                egui::Frame::new()
                    .fill(pal.surface_alt)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(egui::CornerRadius::same(th.radius.sm))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&detail).monospace().size(th.type_scale[0]).color(pal.text_weak)).wrap());
                        });
                        ui.add_space(4.0);
                        if ui.small_button(t!("複製詳細訊息", "Copy details")).clicked() {
                            ui.ctx().copy_text(detail);
                            self.osd(t!("已複製錯誤詳細訊息", "Error details copied"));
                        }
                    });
            }
        });

        if !open || act != 0 {
            self.error = None;
            self.err_details_open = false;
        }
        match act {
            2 => self.load_current(),
            3 => self.next_file(),
            4 => {
                self.show_settings = true;
                self.settings_tab = if is_url {
                    crate::settingswin::SettingsTab::Network
                } else {
                    crate::settingswin::SettingsTab::Play
                };
            }
            _ => {}
        }
    }
}

/// `SP_DEBUG_NAV` 的 ptr / click 動作排入的滑鼠事件(每格送一個;不碰系統的滑鼠)
static DBG_PTR: std::sync::Mutex<std::collections::VecDeque<egui::Event>> = std::sync::Mutex::new(std::collections::VecDeque::new());

impl eframe::App for App {
    /// 自動測試用:送入 SP_DEBUG_NAV 要求的滑鼠 / 鍵盤事件
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.debug_inject(raw);
        if let Some(e) = DBG_PTR.lock().ok().and_then(|mut q| q.pop_front()) {
            raw.events.push(e);
            ctx.request_repaint();
        }
        self.lib_debug_input(ctx, raw);
    }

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
        self.poll_streamfast();
        self.poll_sort();
        self.poll_sub_jobs();
        self.sb.poll();
        if let Some(t) = self.settings_dirty {
            match Duration::from_secs(1).checked_sub(t.elapsed()) {
                // 沒有其他重繪時(首頁、暫停)也要醒來存檔
                Some(left) => ctx.request_repaint_after(left + Duration::from_millis(10)),
                None => {
                    self.settings.save();
                    self.settings_dirty = None;
                }
            }
        }
        self.tabs_tick();
        self.whisper_tick();
        self.promote_tick(&ctx);
        self.agc_tick();
        self.sleep_tick(&ctx);
        self.power_tick(&ctx);
        self.hold_tick(&ctx);
        self.app_update_tick(&ctx);
        self.audio_poll_tick();
        self.remote_tick(&ctx);
        self.wt_tick(&ctx);
        self.retry_tick(&ctx);
        // 播放中定期喚醒 logic():視窗被遮住 / 最小化或緩衝時 eframe 可能不跑 ui()/GL 繪製,
        // 仍要定期執行 skip_hidden_frames()、卡住看門狗與預載/接續下一首,避免停在歌曲結尾
        if self.st.loaded && !self.st.paused {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // 每秒:預先解析上一部 / 下一部、把下一部排進 mpv 的清單、串流監控與看門狗
        if self.prefetch_tick.elapsed() >= Duration::from_secs(1) {
            self.prefetch_tick = Instant::now();
            if self.st.loaded {
                self.start_prefetch_next();
                self.sponsor_prefetch_next();
                self.queue_next_tick();
                self.start_stall_watchdog();
                self.audio_watchdog();
                self.track_watchdog();
                self.net_tick();
            }
            if self.yt_bitrates.len() > 256 {
                let cur = self.cur_path.as_ref();
                self.yt_bitrates.retain(|k, _| cur == Some(k));
            }
            if self.sub_generated.len() > 128 || self.sub_sources.len() > 128 || self.sub_titles.len() > 128 {
                let keep: std::collections::HashSet<PathBuf> = self
                    .tracks
                    .iter()
                    .filter(|t| t.kind == "sub" && !t.external_filename.is_empty())
                    .map(|t| PathBuf::from(&t.external_filename))
                    .collect();
                self.sub_generated.retain(|p| keep.contains(p));
                self.sub_sources.retain(|p, _| keep.contains(p));
                self.sub_titles.retain(|p, _| keep.contains(p));
            }
        }
        self.af_debug_tick();
        // SP_DEBUG_SUBTEXT:每秒印出畫面上的字幕(主 / 雙語原文),測試跳轉後字幕有沒有顯示
        static DBG_SUBTEXT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *DBG_SUBTEXT.get_or_init(|| std::env::var_os("SP_DEBUG_SUBTEXT").is_some()) && self.st.loaded && self.ip_debug_last.elapsed() >= Duration::from_secs(1) {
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

        // U1:動態同步主題(含「跟隨系統」自動偵測 Windows 深淺色變更)
        if self.settings.appearance.theme == "system" && self.sys_theme_last_check.elapsed() >= Duration::from_secs(2) {
            self.sys_theme_last_check = Instant::now();
            self.sys_theme_dark = crate::theme::system_prefers_dark(Some(&ctx));
        }
        // 高解析度檔位:依「邏輯高度」(螢幕高度 ÷ UI 縮放)判斷,自動縮放已放大過就不再加大;迷你模式不加大
        let hires_tier = match ctx.input(|i| i.viewport().monitor_size) {
            Some(m) if !self.is_mini() => crate::hires::tier_for_logical_height(m.y / ctx.zoom_factor().max(0.1)),
            _ => 0,
        };
        let active_theme = crate::theme::build_theme_hires(&self.settings.appearance, self.sys_theme_dark, hires_tier);
        crate::theme::apply(&ctx, &active_theme);
        let pal = active_theme.palette;

        self.check_refresh(frame);
        self.hwnd = display::hwnd_of(frame);
        self.fs_update(&ctx);
        self.handle_drops(&ctx);
        self.handle_paste(&ctx);
        self.handle_keys(&ctx);
        self.mini_edge_press = self.mini_edges(&ctx);
        let fs = self.fs_layout();
        let overlay_bar = self.overlay_bar();

        // 控制列與頂部資訊列在全螢幕 / 疊加模式下自動淡出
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
        let autohide_secs = self.settings.appearance.autohide_secs;
        let hide_after = if !fs && autohide_secs <= 0.0 {
            None
        } else {
            Some(Duration::from_secs_f32(if autohide_secs <= 0.0 { 2.5 } else { autohide_secs }))
        };
        let ctrl_visible = !overlay_bar
            || hide_after.is_none_or(|d| idle < d)
            || egui::Popup::is_any_open(&ctx);
        let ctrl_visible = ctrl_visible && !self.fs_animating();

        // 1. 視窗固定底部控制列(預設模式,不遮擋畫面)
        if !overlay_bar && !self.is_mini() {
            let r = egui::Panel::bottom("controls")
                .frame(
                    Frame::new()
                        .fill(pal.surface)
                        .stroke(Stroke::new(1.0, pal.border))
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| self.controls_ui_mode(ui, false));
            self.ctrl_rect = r.response.rect;
        }

        // 2. 停靠播放清單側欄(預設右側停靠,自動縮放 CentralPanel 影片區)
        if !fs && !self.is_mini() {
            self.playlist_side_panel(ui);
        }

        // 3. 中央影片區
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::BLACK))
            .show(ui, |ui| self.video_ui(ui));

        // 4. 影片頂部資訊列與未開檔空狀態 / 載入取消卡
        let top_vis = (idle < hide_after.unwrap_or(Duration::from_millis(2500)) || self.st.paused) && !self.fs_animating();
        let top_alpha = ctx.animate_bool_with_time(Id::unique("sp_top_bar_vis"), top_vis, crate::motion::secs(crate::motion::NORMAL));
        let top_rect = self.top_info_bar_ui(&ctx, top_alpha);
        if hover.is_some_and(|p| top_rect.contains(p)) {
            self.last_activity = now;
        }
        // 只在該淡出的時間點醒來一次;暫停時資訊列一直顯示,不需要重繪
        if top_vis && !self.st.paused && self.st.loaded && self.settings.appearance.top_bar && !self.is_mini() {
            ctx.request_repaint_after(hide_after.unwrap_or(Duration::from_millis(2500)).saturating_sub(idle) + Duration::from_millis(10));
        }
        self.empty_or_loading_ui(&ctx);

        self.paint_danmaku(&ctx);
        self.info_ui(&ctx);

        if self.is_mini() {
            let show = (hover.is_some() && idle < Duration::from_millis(2500)) || egui::Popup::is_any_open(&ctx);
            self.mini_overlay(&ctx, show);
            if show {
                ctx.request_repaint_after(Duration::from_millis(2510).saturating_sub(idle));
            }
        }

        // 5. 全螢幕 / 視窗疊加自動隱藏控制列(樣式見 controls.rs 的 OverlayLook)
        if overlay_bar && !self.is_mini() {
            let a = ctx.animate_bool_with_time(Id::unique("fs_ctrl_vis"), ctrl_visible, crate::motion::secs(crate::motion::NORMAL));
            if a > 0.01 {
                self.ctrl_rect = self.overlay_controls_ui(&ctx, a, fs);
            } else {
                self.ctrl_rect = Rect::NOTHING;
                if fs && self.vrect.contains(hover.unwrap_or(Pos2::ZERO)) {
                    ctx.set_cursor_icon(CursorIcon::None);
                }
            }
            if let Some(d) = hide_after.filter(|_| ctrl_visible) {
                ctx.request_repaint_after(d.saturating_sub(idle) + Duration::from_millis(10));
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
        self.app_update_ui(&ctx);
        self.cmd_palette_ui(&ctx);

        // 底部 Toast 回饋(含播放清單 10 秒復原按鈕)
        let toast_bottom = if self.ctrl_rect.is_positive() {
            (ctx.content_rect().bottom() - self.ctrl_rect.top() + 12.0).max(20.0)
        } else {
            24.0
        };
        if let Some("pl_undo") = crate::ui_kit::show_toast(&ctx, &mut self.toast, toast_bottom) {
            self.undo_playlist_remove();
        }

        self.drop_overlay(&ctx);

        // 記住視窗大小、位置與最大化狀態
        self.track_window(&ctx, frame);

        self.debug_hooks(&ctx);
        if self.show_playlist && crate::dbg_on() {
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
        self.set_awake(Default::default());
        self.save_resume();
        self.bookmarks.flush();
        self.settings.save();
        // 保存的播放清單分頁(含播放中分頁目前的位置)
        if self.tabs.iter().any(|t| t.saved) || self.tabs_dirty.is_some() {
            self.save_tabs();
        }
        self.save_last_list_on_exit();
        // 預先解析的結果檔含有綁定本機 IP 的串流網址,不留下來
        self.cancel_prefetch();
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        crate::ytlist::kill_all();
        crate::ytlist::clear_prefetch_dir(&[]);
        self.video_gen.fetch_add(1, Ordering::Relaxed);
        crate::localtr::stop_server();
        crate::whisper::stop_server();
        if crate::dbg_on() {
            let g = |k: &str| self.mpv.get_i64(k).unwrap_or(-1);
            eprintln!("frame drops at exit: vo={} decoder={} delayed={}", g("frame-drop-count"), g("decoder-frame-drop-count"), g("vo-delayed-frame-count"));
        }
        if let Ok(mut st) = self.gl.lock() {
            st.render = None; // 在 GL context 仍有效時釋放 mpv 的渲染資源
            if let Some(gl) = gl {
                crate::thumbstore::save_pending(gl, &mut st, None, None);
                unsafe {
                    gl.delete_framebuffer(st.fbo);
                    gl.delete_texture(st.tex);
                }
            }
        }
        self.thumbstore.finish();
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
    /// 傳回 false = 新程式沒有啟動,本程式繼續執行。
    pub(crate) fn restart_app(&mut self, ctx: &egui::Context) -> bool {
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
            return false;
        };
        // 所有分頁(含沒保存的)交給新程式;檔案路徑仍放在命令列,交接檔讀不到時至少能接著播這個檔案
        self.save_restart_tabs();
        let mut cmd = std::process::Command::new(exe);
        if let Some(p) = &self.cur_path {
            cmd.arg(p);
        }
        cmd.env("SP_RESTORE_TABS", "1");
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
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                true
            }
            Err(e) => {
                self.osd(tf!("無法重新啟動: {e}", "Can't restart: {e}"));
                false
            }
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
        let mut open = true;
        crate::ui_kit::dialog(
            ctx,
            t!("設為預設播放器", "Set as default player"),
            &mut open,
            430.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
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
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if crate::ui_kit::primary_button(ui, t!("設定…", "Settings…")).clicked() {
                        choice = 1;
                    }
                    if crate::ui_kit::secondary_button(ui, t!("以後再說", "Not now")).clicked() {
                        choice = 2;
                    }
                    if crate::ui_kit::secondary_button(ui, t!("不要再問", "Don't ask again")).clicked() {
                        choice = 3;
                    }
                });
            },
        );
        if !open && choice == 0 {
            choice = 2;
        }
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
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let all_subs = !paths.is_empty() && paths.iter().all(|p| features::is_sub(p));
        let text = if all_subs { t!("放開以載入字幕", "Drop to load subtitles") } else { t!("放開以開啟  (按住 Shift 為加入清單)", "Drop to open  (hold Shift to add to playlist)") };
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop_overlay")));
        let r = ctx.content_rect();
        painter.rect_filled(r, 0.0, pal.overlay_scrim);
        painter.rect_stroke(r.shrink(12.0), f32::from(th.radius.lg), Stroke::new(3.0, pal.accent), egui::StrokeKind::Inside);
        painter.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(th.type_scale[4]), pal.overlay_text);
    }

    /// R1:儲存 request_screenshot 抓到的本視窗 framebuffer PNG(不拍使用者桌面)
    fn save_viewport_shot(name: &str, img: &egui::ColorImage) {
        let dir = std::env::var_os("SP_SHOT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("sp_shots"));
        let _ = std::fs::create_dir_all(&dir);
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
        let out_path = dir.join(format!("{safe}.png"));
        let [w, h] = img.size;
        if let Some(bytes) = crate::png::encode_rgba(w, h, img.as_raw()) {
            if std::fs::write(&out_path, bytes).is_ok() {
                eprintln!("SHOT_SAVED {} {}x{}", out_path.display(), w, h);
            }
        }
    }

    /// 自動化測試用:由環境變數啟動,正常使用不會觸發。
    pub(crate) fn debug_hooks(&mut self, ctx: &egui::Context) {
        static ANY_DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ANY_DEBUG.get_or_init(|| std::env::vars_os().any(|(k, _)| k.to_str().is_some_and(|s| s.starts_with("SP_DEBUG_")))) {
            return;
        }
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
                    } else if let Some((kind, x, y)) = act.split_once(':').and_then(|(k, p)| {
                        let (x, y) = p.split_once(':')?;
                        matches!(k, "ptr" | "press" | "click" | "rclick").then_some((k, x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))
                    }) {
                        // ptr:X:Y = 移動、press:X:Y = 按住、click / rclick:X:Y = 按一下(邏輯座標,負數從右 / 下緣算起)
                        let r = ctx.content_rect();
                        let pos = Pos2::new(if x < 0.0 { r.right() + x } else { x }, if y < 0.0 { r.bottom() + y } else { y });
                        let button = if kind == "rclick" { egui::PointerButton::Secondary } else { egui::PointerButton::Primary };
                        let ev = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
                        if let Ok(mut q) = DBG_PTR.lock() {
                            q.push_back(egui::Event::PointerMoved(pos));
                            if kind != "ptr" {
                                q.push_back(ev(true));
                            }
                            if kind.ends_with("click") {
                                q.push_back(ev(false));
                            }
                        }
                        ctx.request_repaint();
                    } else if let Some(n) = act.strip_prefix("chapters:").and_then(|v| v.parse::<usize>().ok()) {
                        // 測試進度條分段:平均放 N 個假章節
                        self.chapters = (0..n).map(|i| Chapter { time: self.st.dur * i as f64 / n as f64, title: format!("Chapter {}", i + 1) }).collect();
                    } else if let Some(v) = act.strip_prefix("ovstyle:") {
                        self.settings.appearance.overlay_style = v.into();
                    } else if let Some(v) = act.strip_prefix("vol:").and_then(|v| v.parse::<f64>().ok()) {
                        self.set_volume(v);
                    } else if let Some(v) = act.strip_prefix("skip:").and_then(|v| v.parse::<f64>().ok()) {
                        self.seek_rel(v);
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
                        let p: Vec<&str> = v.split(':').collect();
                        if p.len() == 3 && matches!(p[0], "png" | "jpg" | "webp") {
                            // 既有影片截圖測試:shot:格式:品質:字幕(0/1)
                            self.settings.shot_format = p[0].into();
                            self.settings.shot_quality = p[1].parse().unwrap_or(90);
                            self.settings.shot_subs = p[2] == "1";
                            self.screenshot();
                        } else {
                            // R1 視窗介面截圖鉤子:shot:<名稱>(透過 egui 0.37 request_screenshot,不拍使用者桌面)
                            let shot_name = v.to_string();
                            ctx.request_screenshot(move |img| {
                                Self::save_viewport_shot(&shot_name, &img);
                            });
                            ctx.request_repaint();
                        }
                    } else if let Some(m) = act.strip_prefix("theme:") {
                        self.settings.appearance.theme = m.into();
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(a) = act.strip_prefix("accent:") {
                        if let Some(hex) = a.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii()) {
                            if let (Ok(r), Ok(g), Ok(b)) = (u8::from_str_radix(&hex[0..2], 16), u8::from_str_radix(&hex[2..4], 16), u8::from_str_radix(&hex[4..6], 16)) {
                                self.settings.appearance.accent = "custom".into();
                                self.settings.appearance.accent_custom = [r, g, b];
                            }
                        } else {
                            self.settings.appearance.accent = a.into();
                        }
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(r) = act.strip_prefix("radius:") {
                        self.settings.appearance.radius = r.into();
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(sc) = act.strip_prefix("scale:").and_then(|v| v.parse::<f32>().ok()) {
                        self.settings.set_manual_ui_scale(sc);
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(ts) = act.strip_prefix("textsize:") {
                        self.settings.appearance.text_size = ts.into();
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(f) = act.strip_prefix("uifont:") {
                        self.settings.appearance.ui_font = if f == "default" { String::new() } else { f.into() };
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(b) = act.strip_prefix("bar:") {
                        self.settings.appearance.bar_preset = b.into();
                        self.settings.appearance.bar_items = crate::theme::bar_preset_entries(b);
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(wb) = act.strip_prefix("winbar:") {
                        self.settings.appearance.window_bar = wb.into();
                        self.settings.appearance.normalize();
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(pos) = act.strip_prefix("plpos:") {
                        self.settings.appearance.playlist_pos = pos.into();
                        self.settings.appearance.normalize();
                        self.show_playlist = true;
                        self.settings.save();
                        ctx.request_repaint();
                    } else if let Some(sel) = act.strip_prefix("plsel:") {
                        self.pl_selected.clear();
                        for tok in sel.split('+') {
                            if let Ok(idx) = tok.parse::<usize>() {
                                self.pl_selected.insert(idx);
                            }
                        }
                        ctx.request_repaint();
                    } else if *act == "plrmsel" {
                        let v: Vec<usize> = self.pl_selected.iter().copied().collect();
                        self.remove_many_in_tab(self.view_tab, &v);
                        ctx.request_repaint();
                    } else if *act == "plundo" {
                        self.undo_playlist_remove();
                        self.toast = None;
                        ctx.request_repaint();
                    } else if let Some(q) = act.strip_prefix("palette:") {
                        self.open_cmd_palette_with(q);
                        let cmds = crate::cmdpalette::all_commands();
                        let hits = crate::cmdpalette::match_commands(cmds, q, &self.cmd_palette.recent);
                        let top = hits.first().map(|&i| cmds[i].id).unwrap_or("none");
                        eprintln!("PALETTE q={q:?} hits={} top={top}", hits.len());
                        ctx.request_repaint();
                    } else if let Some(q) = act.strip_prefix("setsearch:") {
                        self.show_settings = true;
                        self.settings_search = q.to_string();
                        let hits = crate::settingswin::match_settings_query(q);
                        eprintln!("SETSEARCH q={q:?} hits={}", hits.len());
                        ctx.request_repaint();
                    } else if let Some(w) = act.strip_prefix("open:") {
                        match w {
                            "closeall" => {
                                while self.close_topmost_dialog() {}
                                self.show_playlist = false;
                            }
                            "settings" => {
                                self.show_settings = true;
                                self.settings_search.clear();
                                self.settings_tab = crate::settingswin::SettingsTab::Play;
                            }
                            "appearance" => {
                                self.show_settings = true;
                                self.settings_search.clear();
                                self.settings_tab = crate::settingswin::SettingsTab::Appearance;
                            }
                            "network" => {
                                self.show_settings = true;
                                self.settings_search.clear();
                                self.settings_tab = crate::settingswin::SettingsTab::Network;
                            }
                            "url" => self.show_url = true,
                            "bookmarks" => self.show_bookmarks = true,
                            "history" => self.show_history = true,
                            "opensubs" => self.open_subs_search(),
                            "subsync" => self.sync.open = true,
                            "substyle" => self.show_sub_style = true,
                            "trans" => self.show_trans_settings = true,
                            "export" => self.open_export(),
                            "remote" => self.remote_ui.open = true,
                            "wt" => self.wt.open = true,
                            "danmaku" => self.show_danmaku_settings = true,
                            "help" => self.show_help = true,
                            "more" | "context" => {
                                ctx.data_mut(|d| d.insert_temp(Id::unique("sp_debug_menu"), w.to_string()));
                            }
                            "playlist" => self.show_playlist = true,
                            "error" => {
                                self.error = Some(t!("連線至串流伺服器逾時 (HTTP 504)", "Stream connection timed out (HTTP 504)").into());
                                self.err_details_open = true;
                            }
                            _ => {}
                        }
                        ctx.request_repaint();
                    } else if let Some(p) = act.strip_prefix("appexport:") {
                        let res = self.export_appearance_to_path(Path::new(p));
                        eprintln!("APPEXPORT path={p} ok={}", res.is_ok());
                    } else if let Some(p) = act.strip_prefix("appimport:") {
                        match self.import_appearance_from_path(Path::new(p)) {
                            Ok(()) => eprintln!("APPIMPORT path={p} ok=true"),
                            Err(e) => {
                                eprintln!("APPIMPORT path={p} ok=false err={e}");
                                self.error = Some(e);
                            }
                        }
                        ctx.request_repaint();
                    } else if let Some(dim) = act.strip_prefix("resize:") {
                        if let Some((ws, hs)) = dim.split_once('x') {
                            if let (Ok(w), Ok(h)) = (ws.parse::<f32>(), hs.parse::<f32>()) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w, h)));
                            }
                        }
                    } else if *act == "uistate" {
                        let atlas_sz = ctx.fonts_mut(|f| f.font_image_size());
                        eprintln!(
                            "UISTATE ctrl_rect={:?} theme={} accent={} radius={} scale={} text={} plpos={} winbar={} vrect={:.0}x{:.0} ctrl={:.0}x{:.0} atlas={:?}",
                            self.ctrl_rect,
                            self.settings.appearance.theme,
                            self.settings.appearance.accent,
                            self.settings.appearance.radius,
                            self.settings.ui_scale,
                            self.settings.appearance.text_size,
                            self.settings.appearance.playlist_pos,
                            self.settings.appearance.window_bar,
                            self.vrect.width(),
                            self.vrect.height(),
                            self.ctrl_rect.width(),
                            self.ctrl_rect.height(),
                            atlas_sz,
                        );
                    } else if let Some(v) = act.strip_prefix("lib:") {
                        self.lib_debug(v, ctx);
                    } else if *act == "hist" {
                        self.toggle_history();
                    } else if *act == "bmwin" {
                        self.show_bookmarks = !self.show_bookmarks;
                    } else if *act == "list" {
                        self.toggle_playlist();
                        eprintln!("playlist idx={} items={:?}", self.idx, self.playlist);
                    } else if let Some(a) = act.strip_prefix("appupd:") {
                        self.app_update_debug(a);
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
                    } else if let Some(v) = act.strip_prefix("fssim:") {
                        // fssim:enter|exit:寬比例:高比例:秒數 — 不切換全螢幕,只在目前視窗裡播放轉場動畫(背景測試用)
                        let p: Vec<&str> = v.split(':').collect();
                        if let [dir, w, h, secs] = p[..] {
                            let f = |s: &str| s.parse::<f32>().unwrap_or(0.5);
                            let small = Rect::from_center_size(self.vrect.center(), self.vrect.size() * Vec2::new(f(w), f(h)));
                            let (from, to) = if dir == "exit" { (None, Some(small)) } else { (Some(small), None) };
                            self.fs_anim = Some(crate::fsanim::FsAnim { start: Instant::now(), dur: f(secs), from, to, exit: false });
                        }
                    } else if *act == "restart" {
                        self.restart_app(ctx);
                    } else if let Some(p) = act.strip_prefix("continue:") {
                        // 等同在首頁 / 播放記錄點這個檔案
                        self.continue_path(PathBuf::from(p));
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
                        self.sync_play_tab();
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
                    } else if let Some(v) = act.strip_prefix("ptr:") {
                        // 在影片區域模擬滑鼠(見 mouse.rs 的 debug_pointer)
                        self.debug_pointer(v);
                    } else if let Some(v) = act.strip_prefix("fsr:") {
                        // fsr:off 或 fsr:銳利度(0~1)
                        self.settings.upscaler = if v == "off" { "off" } else { "fsr" }.into();
                        self.settings.upscale_sharp = v.parse().unwrap_or(self.settings.upscale_sharp);
                    } else if let Some(v) = act.strip_prefix("dump:") {
                        // 把 mpv 畫好的畫面(不含介面)存到 SP_SHOT_DIR/<名稱>.ppm
                        if let Some(d) = std::env::var_os("SP_SHOT_DIR") {
                            self.gl.lock().unwrap().dump = Some(PathBuf::from(d).join(format!("{v}.ppm")));
                            self.redraw.store(true, Ordering::Release);
                            ctx.request_repaint();
                        }
                    } else if let Some(v) = act.strip_prefix("min:") {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(v == "1"));
                    } else if let Some(q) = act.strip_prefix("find:") {
                        // 開啟設定並搜尋(截取指定的設定列)
                        self.show_settings = true;
                        self.settings_search = q.into();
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
                    } else if *act == "remote" {
                        self.remote_start();
                    } else if *act == "netinfo" {
                        eprintln!("netinfo {}", self.net_debug_info());
                    } else if let Some(s) = act.strip_prefix("stall:").and_then(|v| v.parse::<f64>().ok()) {
                        self.debug_inject_stall(s);
                    } else if let Some(sc) = act.strip_prefix("nettime:").and_then(|v| v.parse::<f64>().ok()) {
                        if sc.is_finite() && sc > 0.0 {
                            self.net.time_scale = sc;
                            eprintln!("nettime scale={sc}");
                        }
                    } else if *act == "fakeyt" {
                        if !self.net.fakeyt {
                            self.net.fakeyt = true;
                            if self.st.loaded && self.cur_path.as_deref().is_some_and(is_url_path) {
                                self.reload_stream_at(self.st.pos);
                            }
                        }
                        eprintln!("fakeyt enabled");
                    } else if let Some(q) = act.strip_prefix("quality:") {
                        self.set_user_stream_quality(q);
                    } else if let Some(v) = act.strip_prefix("autolower:") {
                        let on = v == "1" || v == "true";
                        self.settings.stream_auto_lower = on;
                        if !on && self.net.quality_override.is_some() {
                            self.net.clear_override();
                            self.apply_stream_quality();
                        }
                        self.settings.save();
                    } else if *act == "pause" {
                        self.toggle_pause();
                    } else if *act == "next" {
                        self.next_file()
                    } else {
                        self.play_index(self.idx.saturating_sub(1))
                    }
                }
                ctx.request_repaint_after(Duration::from_millis(200));
            }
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
        // SP_DEBUG_QUIT_SECS=N:第一個影片畫面出現 N 秒後自動關閉(沒開檔案或純音訊模式時從啟動起算),量測用
        if let Some(n) = std::env::var("SP_DEBUG_QUIT_SECS").ok().and_then(|s| s.parse::<f64>().ok()) {
            let base = match crate::DBG_FIRST_VIDEO.get() {
                Some(t) => Some(*t),
                None if self.cur_path.is_none() || self.audio_mode().is_some() || self.error.is_some() => crate::START.get().copied(),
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
