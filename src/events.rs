//! mpv 事件處理(屬性變化、檔案開始 / 結束)與進度條縮圖。

use super::*;

impl App {
    fn set_video_height(&mut self, h: i64) {
        if h != self.st.dh {
            self.st.dh = h;
            // 「標準」畫質的濾鏡依影片高度自動挑選
            if self.settings.render_quality == "standard" {
                self.apply_quality();
            }
        }
    }

    pub(crate) fn poll_events(&mut self, ctx: &egui::Context) {
        for _ in 0..200 {
            let (id, data, err, ud) = {
                let e = self.mpv.wait_event(0.0);
                (e.event_id, e.data, e.error, e.reply_userdata)
            };
            match id {
                mpv::EV_NONE | mpv::EV_SHUTDOWN => break,
                mpv::EV_START_FILE => {
                    // 排好的下一部被 mpv 接上了(播完自動接,或按了「下一部」)
                    if self.mpv_next.is_some() {
                        if let Some(pos) = self.mpv.get_i64("playlist-pos") {
                            self.on_playlist_pos(pos);
                        }
                    }
                }
                mpv::EV_FILE_LOADED => {
                    dbg_t("FILE_LOADED");
                    // 非同步:這時 mpv 核心正在初始化解碼器,同步呼叫會卡住 UI 與第一個畫面。
                    // 音軌、章節由 track-list / chapter-list 的屬性變更事件帶入。
                    self.mpv.set_str_async("start", "none");
                    self.st.loaded = true;
                    self.loaded_at = Some(Instant::now());
                    self.start_kick_pos = self.st.pos;
                    self.start_kick_count = 0;
                    // 若前一首因 keep-open=yes 留下殘留 pause,在非暫停狀態下強制解除
                    // 這裡刻意用同步查詢:它會等到解碼器初始化完(約 0.15 秒)才讓介面畫下一格。改成非同步時,
                    // 介面和解碼器會搶同一個顯示卡裝置,第一個影片畫面反而晚約 0.15 秒(tools/perf.py start 量測)
                    if !self.st.paused && self.mpv.get_flag("pause") == Some(true) {
                        dbg_t("FILE_LOADED: clearing stale mpv pause");
                        self.mpv.set_flag("pause", false);
                    }
                    self.stream_thumb_pending = self.cur_path.as_deref().is_some_and(is_url_path);
                    self.add_cached_subs();
                    // 若 track-list 在 FILE_LOADED 之前就已送達,這時才補跑自動選字幕與背景轉換
                    self.after_tracks_changed();
                    // 直接開的 YouTube 影片:字幕軌(ytdl hook 平常會做的事)
                    if let Some(subs) = self.cur_path.as_ref().and_then(|c| self.yt_pending_subs.remove(c)) {
                        for t in subs {
                            self.mpv.command_async(&["sub-add", &t.url, "auto", &t.title, &t.lang]);
                        }
                    }
                    self.yt_pending_subs.clear();
                    // 這部開始播了:背景預先解析清單的下一部(不和這部自己的解析搶網路)
                    self.start_prefetch_next();
                    dbg_t("FILE_LOADED handled");
                }
                mpv::EV_PLAYBACK_RESTART => {
                    self.reload_target_pos = None;
                    // 和上一部尺寸相同時 mpv 不會再送 dwidth / dheight 的變更事件(換片時已歸零):自己問一次
                    if self.st.dw <= 0 || self.st.dh <= 0 {
                        self.mpv.get_string_async("dwidth", features::DW_UD);
                        self.mpv.get_string_async("dheight", features::DH_UD);
                    }
                    if self.cur_path.as_deref().is_some_and(is_url_path) {
                        self.net.stalls.on_playback_restart_at(Instant::now(), self.st.pos);
                    }
                    self.wt_on_playback_restart();
                    // 網路串流:播放開始後(解碼器已初始化,同步讀屬性不會卡住)把解析好的串流網址交給縮圖
                    if self.stream_thumb_pending {
                        self.stream_thumb_pending = false;
                        self.set_stream_thumb_source();
                    }
                    // 解碼器已經初始化:播 AV1 時非同步讀取這部實際用的解碼方式(每部只查一次)
                    if self.st.loaded && self.vcodec == "av1" && self.av1_checked_for != self.cur_path {
                        self.av1_checked_for = self.cur_path.clone();
                        self.mpv.get_string_async("hwdec-current", features::AV1_UD);
                    }
                }
                mpv::EV_GET_PROPERTY_REPLY if ud == features::AV1_UD => {
                    if err >= 0 && !data.is_null() {
                        let ev = unsafe { &*(data as *const mpv::EventProperty) };
                        if ev.format == mpv::FMT_STRING && !ev.data.is_null() {
                            let p = unsafe { *(ev.data as *const *const std::ffi::c_char) };
                            if !p.is_null() {
                                let v = unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned();
                                self.learn_av1_hw(&v);
                            }
                        }
                    }
                }
                mpv::EV_GET_PROPERTY_REPLY if ud == features::DW_UD || ud == features::DH_UD => {
                    if err >= 0 && !data.is_null() {
                        let ev = unsafe { &*(data as *const mpv::EventProperty) };
                        if ev.format == mpv::FMT_STRING && !ev.data.is_null() {
                            let p = unsafe { *(ev.data as *const *const std::ffi::c_char) };
                            let v = (!p.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().parse::<i64>().ok()).flatten();
                            match v {
                                Some(w) if ud == features::DW_UD => self.st.dw = w,
                                Some(h) => self.set_video_height(h),
                                None => {}
                            }
                        }
                    }
                }
                mpv::EV_GET_PROPERTY_REPLY => {
                    if ud == features::VIZ_UD {
                        let mut json = None;
                        if err >= 0 && !data.is_null() {
                            let ev = unsafe { &*(data as *const mpv::EventProperty) };
                            if ev.format == mpv::FMT_STRING && !ev.data.is_null() {
                                let p = unsafe { *(ev.data as *const *const std::ffi::c_char) };
                                if !p.is_null() {
                                    json = Some(unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned());
                                }
                            }
                        }
                        self.audio.bg.on_meta(json.as_deref());
                    } else if ud == features::AGC_UD {
                        let mut json = None;
                        if err >= 0 && !data.is_null() {
                            let ev = unsafe { &*(data as *const mpv::EventProperty) };
                            if ev.format == mpv::FMT_STRING && !ev.data.is_null() {
                                let p = unsafe { *(ev.data as *const *const std::ffi::c_char) };
                                if !p.is_null() {
                                    json = Some(unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned());
                                }
                            }
                        }
                        match json {
                            Some(j) => self.agc_on_reply(&j),
                            None => self.agc_pending = false,
                        }
                    }
                }
                mpv::EV_LOG_MESSAGE => {
                    if !data.is_null() {
                        let m = unsafe { &*(data as *const mpv::EventLogMessage) };
                        let (pre, txt) = unsafe {
                            (
                                std::ffi::CStr::from_ptr(m.prefix).to_string_lossy().into_owned(),
                                std::ffi::CStr::from_ptr(m.text).to_string_lossy().trim().to_string(),
                            )
                        };
                        // 除錯記錄開啟時額外收 warn 以上的訊息(串流被拒絕 / 中斷的原因),只印出,不進錯誤清單
                        let is_err = m.log_level <= 20;
                        if crate::dbg_on() && !is_err && !txt.is_empty() {
                            crate::dbg_t(&format!("mpv[{pre}] {}", txt.chars().take(200).collect::<String>()));
                        }
                        if !txt.is_empty() && is_err && !self.upscale_on_log(&txt) {
                            self.last_errors.push_back(format!("[{pre}] {}", txt.chars().take(300).collect::<String>()));
                            while self.last_errors.len() > 4 {
                                self.last_errors.pop_front();
                            }
                        }
                    }
                }
                mpv::EV_END_FILE => {
                    if !data.is_null() {
                        let ef = unsafe { &*(data as *const mpv::EventEndFile) };
                        if ef.reason == mpv::END_REASON_ERROR && self.retry_after_open_failure() {
                            // 串流中斷後的重開又失敗:已在 retry_after_open_failure 處理
                        } else if ef.reason == mpv::END_REASON_ERROR && self.yt_prefetch_used.is_some() && self.yt_prefetch_used == self.cur_path {
                            // 用預先解析的結果開失敗(例如串流網址已失效):改用一般方式重開一次
                            dbg_t("yt prefetch result failed, reloading normally");
                            if let Some(p) = self.yt_prefetch_used.take() {
                                self.prefetch_mark_bad(&p);
                            }
                            self.load_current();
                        } else if ef.reason == mpv::END_REASON_ERROR && self.bili_cookie_used && !self.bili_cookie_failed {
                            // 讀不到瀏覽器的登入狀態(新版 Chrome / Edge 加密)等:改用未登入重開
                            let why = self.last_errors.iter().any(|e| e.contains("DPAPI") || e.contains("decrypt"));
                            self.bili_cookie_failed = true;
                            self.load_current();
                            self.osd(if why {
                                t!("讀不到瀏覽器的 Bilibili 登入狀態(Chrome / Edge 會加密),已改用未登入播放(最高 720p)。請在設定改用 Firefox 或 cookies.txt", "Couldn't read the browser's Bilibili sign-in state (Chrome / Edge encrypt it); playing signed out (up to 720p). Switch to Firefox or cookies.txt in Settings")
                            } else {
                                t!("使用 Bilibili 登入狀態開啟失敗,已改用未登入播放(最高 720p)", "Opening with the Bilibili sign-in state failed; playing signed out (up to 720p)")
                            });
                        } else if ef.reason == mpv::END_REASON_ERROR && self.yt_cookie_used && !self.yt_cookie_failed {
                            // 同上(YouTube):讀不到登入狀態時改用未登入重開
                            let why = self.last_errors.iter().any(|e| e.contains("DPAPI") || e.contains("decrypt"));
                            self.yt_cookie_failed = true;
                            self.load_current();
                            self.osd(if why {
                                t!("讀不到瀏覽器的 YouTube 登入狀態(Chrome / Edge 會加密),已改用未登入播放。請在設定改用 Firefox 或 cookies.txt", "Couldn't read the browser's YouTube sign-in state (Chrome / Edge encrypt it); playing signed out. Switch to Firefox or cookies.txt in Settings")
                            } else {
                                t!("使用 YouTube 登入狀態開啟失敗,已改用未登入播放", "Opening with the YouTube sign-in state failed; playing signed out")
                            });
                        } else if ef.reason == mpv::END_REASON_ERROR && self.yt_skip_failed() {
                            // YouTube 清單裡的影片無法播放(私人、地區限制等):已自動跳到下一部
                        } else if ef.reason == mpv::END_REASON_ERROR {
                            let name = self
                                .cur_path
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            let mut msg = format!("{}\n\n{}", name, self.mpv.err_str(ef.error));
                            if !self.last_errors.is_empty() {
                                msg += t!("\n\n詳細訊息:\n", "\n\nDetails:\n");
                                msg += &self.last_errors.iter().cloned().collect::<Vec<_>>().join("\n");
                            }
                            if is_url_path(Path::new(&name)) && self.ytdlp.is_none() {
                                msg += t!("\n\n提示:找不到 yt-dlp,YouTube 等網站需要它。請重新執行 build.bat。", "\n\nTip: yt-dlp wasn't found; YouTube and other sites need it. Run build.bat again.");
                            }
                            self.error = Some(msg);
                            self.st.loaded = false;
                        }
                    }
                }
                mpv::EV_PROPERTY_CHANGE => {
                    if data.is_null() {
                        continue;
                    }
                    let ev = unsafe { &*(data as *const mpv::EventProperty) };
                    let name = unsafe { std::ffi::CStr::from_ptr(ev.name) }.to_string_lossy().into_owned();
                    if ev.data.is_null() {
                        if name == "cache-buffering-state" {
                            self.net.buffering_pct = None;
                        }
                        continue; // 屬性目前無值
                    }
                    unsafe {
                        match (name.as_str(), ev.format) {
                            ("time-pos", mpv::FMT_DOUBLE) => {
                                let p = *(ev.data as *const f64);
                                if self.reload_target_pos.is_some_and(|t| t > 2.0) && p < 1.0 {
                                    continue;
                                }
                                self.st.pos = p;
                                self.pos_at = Instant::now();
                                self.play_pos.store(self.st.pos.to_bits(), Ordering::Relaxed);
                                if self.cur_path.as_deref().is_some_and(is_url_path) {
                                    self.net.stalls.on_pos(p);
                                }
                                self.sponsor_on_pos();
                            }
                            ("duration", mpv::FMT_DOUBLE) => self.st.dur = *(ev.data as *const f64),
                            ("pause", mpv::FMT_FLAG) => self.st.paused = *(ev.data as *const i32) != 0,
                            ("volume", mpv::FMT_DOUBLE) => self.st.volume = *(ev.data as *const f64),
                            ("mute", mpv::FMT_FLAG) => self.st.mute = *(ev.data as *const i32) != 0,
                            ("speed", mpv::FMT_DOUBLE) => self.st.speed = *(ev.data as *const f64),
                            ("dwidth", mpv::FMT_INT64) => self.st.dw = *(ev.data as *const i64),
                            ("dheight", mpv::FMT_INT64) => self.set_video_height(*(ev.data as *const i64)),
                            ("video-params/rotate", mpv::FMT_INT64) => self.st.rot = *(ev.data as *const i64),
                            ("paused-for-cache", mpv::FMT_FLAG) => {
                                let b = *(ev.data as *const i32) != 0;
                                self.st.buffering = b;
                                if !b {
                                    self.net.buffering_pct = None;
                                }
                                self.on_stream_buffering(b);
                            }
                            ("cache-buffering-state", mpv::FMT_INT64) => {
                                let v = *(ev.data as *const i64);
                                self.net.buffering_pct = (0..=100).contains(&v).then_some(v as u8);
                            }
                            ("chapter", mpv::FMT_INT64) => {
                                let c = *(ev.data as *const i64);
                                if c != self.st.chapter {
                                    if std::env::var_os("SP_DEBUG_LOG").is_some() {
                                        eprintln!("chapter -> {c} at pos {:.2} (chapters={})", self.st.pos, self.chapters.len());
                                    }
                                    self.st.chapter = c;
                                    if self.settings.chapter_osd && c >= 0 {
                                        if let Some(ch) = self.chapters.get(c as usize) {
                                            self.chap_osd = Some((ch.title.clone(), Instant::now()));
                                        }
                                    }
                                    if self.net.pending_raise_chapter.is_some() {
                                        self.net_quality_step(Instant::now());
                                    }
                                }
                            }
                            ("media-title", mpv::FMT_STRING) => {
                                let p = *(ev.data as *const *const std::ffi::c_char);
                                if !p.is_null() {
                                    self.st.title = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                                }
                            }
                            ("track-list", mpv::FMT_NODE) => {
                                let v = mpv::node_from_ptr(ev.data);
                                self.apply_tracks(&v);
                                self.audio_find_lyrics();
                                dbg_t(&format!("track-list event: {} tracks", self.tracks.len()));
                            }
                            ("metadata", mpv::FMT_NODE) => {
                                let v = mpv::node_from_ptr(ev.data);
                                self.on_metadata(&v);
                            }
                            ("audio-device-list", mpv::FMT_NODE) => {
                                let v = mpv::node_from_ptr(ev.data);
                                self.on_audio_devices(crate::audio::parse_devices(&v));
                                dbg_t(&format!("audio-device-list: {} devices", self.audio_devices.len()));
                            }
                            ("chapter-list", mpv::FMT_NODE) => {
                                let v = mpv::node_from_ptr(ev.data);
                                self.apply_chapters(&v);
                                dbg_t(&format!("chapter-list event: {} chapters", self.chapters.len()));
                            }
                            ("aid", mpv::FMT_STRING)
                            | ("sid", mpv::FMT_STRING)
                            | ("hwdec-current", mpv::FMT_STRING)
                            | ("current-tracks/video/codec", mpv::FMT_STRING) => {
                                let p = *(ev.data as *const *const std::ffi::c_char);
                                if !p.is_null() {
                                    let v = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                                    match name.as_str() {
                                        "aid" => self.aid = v,
                                        "sid" => {
                                            if self.sub_user_off && v != "no" {
                                                dbg_t(&format!("blocked unexpected sid={v} while sub_user_off=true"));
                                                self.mpv.set_str("sid", "no");
                                                self.sid = "no".into();
                                            } else {
                                                self.sid = v;
                                            }
                                            self.update_bilingual();
                                        }
                                        "hwdec-current" => self.hwdec_cur = v,
                                        _ => self.vcodec = features::clip_text(&v, 32),
                                    }
                                }
                            }
                            ("stream-open-filename", mpv::FMT_STRING) => {
                                let p = *(ev.data as *const *const std::ffi::c_char);
                                if !p.is_null() {
                                    let v = std::ffi::CStr::from_ptr(p).to_string_lossy();
                                    if (v.starts_with("edl://") || v.starts_with("https://")) && v.len() < 256 * 1024 {
                                        self.stream_open_url = Some(v.into_owned());
                                    }
                                }
                            }
                            ("secondary-sub-text", mpv::FMT_STRING) => {
                                let p = *(ev.data as *const *const std::ffi::c_char);
                                if !p.is_null() {
                                    let t = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                                    self.on_secondary_text(&t);
                                }
                            }
                            ("sub-text", mpv::FMT_STRING) => {
                                let p = *(ev.data as *const *const std::ffi::c_char);
                                if !p.is_null() {
                                    let t = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
                                    self.on_sub_text(&t);
                                }
                            }
                            ("sub-delay", mpv::FMT_DOUBLE) => self.sub_delay = *(ev.data as *const f64),
                            ("audio-delay", mpv::FMT_DOUBLE) => self.audio_delay = *(ev.data as *const f64),
                            ("eof-reached", mpv::FMT_FLAG) if *(ev.data as *const i32) != 0 => self.on_eof(),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        // 視窗標題
        let title = if self.st.title.is_empty() {
            app_title().to_string()
        } else {
            format!("{} - {}", self.st.title, app_title())
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    /// 視窗看不到(最小化 / 被遮住 / 背景未執行 GL 繪製)時 `ui` 或繪製回呼不會執行,mpv 的畫面沒人取走:
    /// 播放中 mpv 會自己丟格,但檔案結尾會一直等最後一格「顯示」,停在結尾前不動(不會接下一個,
    /// 視窗叫回來時才繼續或被當成串流中斷而重連)。這裡把畫面取走但不繪製;重新顯示時再畫一次目前的畫面
    pub(crate) fn skip_hidden_frames(&mut self, ctx: &egui::Context) {
        let hidden = ctx.input(|i| {
            let vp = i.viewport();
            vp.visible() == Some(false) || vp.minimized == Some(true) || vp.occluded == Some(true)
        });
        let st = self.gl.lock().unwrap();
        if !hidden && st.last_paint.elapsed() < Duration::from_millis(250) {
            return;
        }
        let Some(render) = st.render.as_ref() else { return };
        if render.update_flags() & mpv::RENDER_UPDATE_FRAME != 0 {
            let _ = render.skip_frame(st.fbo.0.get() as i32, st.size.0, st.size.1);
            self.redraw.store(true, Ordering::Release);
        }
    }

    pub(crate) fn poll_thumbs(&mut self, ctx: &egui::Context) {
        // 縮圖解析度跟著畫面像素密度(320–480px);變動時丟掉舊的小圖快取
        if self.thumbs.ensure_width(crate::hires::thumb_px(ctx.pixels_per_point())) {
            self.thumb_cache.clear();
            self.thumb_order.clear();
            self.last_thumb = None;
        }
        while let Ok(t) = self.thumbs.rx.try_recv() {
            dbg_t(&format!("thumbnail ready: {:.1}s {}x{}", t.secs, t.w, t.h));
            self.media_on_thumb(&t);
            if let Some(dir) = std::env::var_os("SP_DEBUG_THUMB_DIR") {
                // 測試用:把縮圖存成 PPM 檢查內容
                let mut data = format!("P6
{} {}
255
", t.w, t.h).into_bytes();
                data.extend(t.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]));
                let _ = std::fs::write(PathBuf::from(dir).join(format!("thumb-{:.0}.ppm", t.secs)), data);
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([t.w, t.h], &t.rgba);
            let key = (t.secs * 1000.0).round() as i64;
            let tex = ctx.load_texture(format!("thumb{key}"), img, TextureOptions::LINEAR);
            if self.thumb_cache.insert(key, tex.clone()).is_none() {
                self.thumb_order.push_back(key);
            }
            // 圖越大,保留的張數越少(記憶體約維持在 ≤ 30MB)
            let cap = if t.w > 400 { 60 } else if t.w > 320 { 80 } else { 120 };
            while self.thumb_order.len() > cap {
                if let Some(old) = self.thumb_order.pop_front() {
                    self.thumb_cache.remove(&old);
                }
            }
            self.last_thumb = Some(tex);
        }
    }

    // -----------------------------------------------------------------------
    // 鍵盤 / 拖放
    // -----------------------------------------------------------------------
}
