//! 介面、輸入處理與播放控制。

use super::*;
use eframe::egui::{Button, Frame, Margin, Modifiers, Slider};

// ---------------------------------------------------------------------------
// 圖示按鈕(自己用向量畫,不依賴字型是否含有對應符號)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Icon {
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

fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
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
fn pin_button(ui: &mut egui::Ui, mode: &str, tip: &str) -> egui::Response {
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

fn key(ctx: &egui::Context, m: Modifiers, k: Key) -> bool {
    ctx.input_mut(|i| i.consume_key(m, k))
}

impl App {
    // -----------------------------------------------------------------------
    // 基本操作
    // -----------------------------------------------------------------------

    pub(crate) fn osd(&mut self, text: impl Into<String>) {
        self.osd = Some((text.into(), Instant::now()));
    }

    pub(crate) fn toggle_pause(&mut self) {
        let np = !self.st.paused;
        self.mpv.set_flag("pause", np);
        self.st.paused = np;
        self.osd(if np { "暫停" } else { "播放" });
    }

    pub(crate) fn seek_rel(&mut self, secs: f64) {
        if !self.st.loaded {
            return;
        }
        self.mpv.command_async(&["seek", &format!("{secs}"), "relative+exact"]);
        self.osd(format!("{}{} 秒", if secs > 0.0 { "+" } else { "" }, secs));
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
        if self.st.mute && v > 0.0 {
            self.mpv.set_flag("mute", false);
            self.st.mute = false;
        }
        self.osd(format!("音量 {}%", v.round() as i32));
    }

    pub(crate) fn toggle_mute(&mut self) {
        let m = !self.st.mute;
        self.mpv.set_flag("mute", m);
        self.st.mute = m;
        self.settings.mute = m;
        self.osd(if m { "靜音" } else { "取消靜音" });
    }

    pub(crate) fn set_speed(&mut self, s: f64) {
        let s = s.clamp(0.1, 8.0);
        self.mpv.set_f64("speed", s);
        self.st.speed = s;
        self.osd(format!("速度 {:.2}x", s));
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

    pub(crate) fn screenshot(&mut self) {
        if !self.st.loaded {
            return;
        }
        let dir = pictures_dir();
        let _ = std::fs::create_dir_all(&dir);
        let stem = self
            .cur_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "screenshot".into());
        let safe: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let name = format!("{}_{}_{}.png", safe, fmt_time(self.st.pos).replace(':', "-"), std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 100000).unwrap_or(0));
        let path = dir.join(name);
        match self.mpv.command(&["screenshot-to-file", &path.to_string_lossy(), "video"]) {
            Ok(()) => self.osd(format!("已儲存截圖: {}", path.display())),
            Err(e) => self.osd(format!("截圖失敗: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // 縮放 / 平移
    // -----------------------------------------------------------------------

    pub(crate) fn fit_size(&self, rect: Rect) -> Vec2 {
        if self.st.dw <= 0 || self.st.dh <= 0 {
            return rect.size();
        }
        let (dw, dh) = (self.st.dw as f32, self.st.dh as f32);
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
            self.osd("沒有可播放的影片");
            return;
        }
        self.idx = start.min(list.len() - 1);
        self.playlist = list;
        self.load_current();
    }

    pub(crate) fn save_resume(&mut self) {
        if let Some(p) = &self.cur_path {
            let ps = p.to_string_lossy().into_owned();
            if self.st.loaded && self.st.dur > 30.0 && self.st.pos > 5.0 && self.st.pos < self.st.dur - 10.0 {
                self.resume.set(&ps, self.st.pos);
            } else if self.st.loaded {
                self.resume.remove(&ps);
            }
            self.resume.save();
        }
    }

    pub(crate) fn load_current(&mut self) {
        self.save_resume();
        // 前一部影片的背景翻譯停下來(進度已存檔)
        self.video_gen.fetch_add(1, Ordering::Relaxed);
        self.play_pos.store(0f64.to_bits(), Ordering::Relaxed);
        let Some(path) = self.playlist.get(self.idx).cloned() else { return };
        let ps = path.to_string_lossy().into_owned();
        let mut resumed = None;
        if let Some(sec) = self.resume.get(&ps) {
            if sec > 5.0 {
                self.load_start = format!("{sec:.3}");
                resumed = Some(sec);
            }
        }
        if resumed.is_none() {
            // 前一部的續播位置或串流重連的位置(開啟失敗時不會被清掉)不能帶到這一部
            self.load_start = "none".into();
        }
        // 換了一部:這部的外部字幕要重新檢查(轉換結果有快取,不會重做)
        self.sub_seen.clear();
        self.sub_user_off = false;
        self.sub_autoselected_for = None;
        self.sub_reloading = false;
        self.sub_needs_reload.clear();
        // 換了一部:上一部的串流重連狀態不再適用
        if self.stream_retry.as_ref().map(|(p, ..)| *p != path).unwrap_or(false) {
            self.stream_retry = None;
        }
        self.st.pos = 0.0;
        self.st.dur = 0.0;
        self.st.chapter = -1;
        self.st.loaded = false;
        self.st.dw = 0;
        self.st.dh = 0;
        self.chapters.clear();
        self.chap_osd = None;
        self.reset_zoom();
        self.thumb_cache.clear();
        self.preview_last = None;
        self.danmaku = None;
        self.thumb_order.clear();
        self.last_thumb = None;
        self.last_thumb_req = i64::MIN;
        self.tracks.clear();
        self.last_errors.clear();
        self.ab_clear(false);
        self.agc_reset();
        self.mpv.set_f64("sub-delay", 0.0);
        self.mpv.set_f64("audio-delay", 0.0);
        // 音軌 / 字幕回到自動選擇。執行中選過的音軌編號(例如 YouTube 多語音軌的第 5 條)mpv 會沿用到下一部,
        // 下一部沒有那條音軌就完全沒有聲音(實測)。串流重連、換畫質不經過這裡,使用者的選擇會保留
        self.mpv.set_str("aid", "auto");
        self.mpv.set_str("sid", "auto");
        self.sid = "auto".into();
        self.mpv.set_flag("pause", false);
        self.st.paused = false;
        let net = !is_url_path(&path) && netfs::is_network(&path);
        self.apply_net_profile(net);
        self.subs_added_for = None;
        self.stream_open_url = None;
        if self.advancing.take().as_ref() == Some(&path) {
            // mpv 已經自己接到這部(排好的下一部):不必再開
        } else if self.mpv_next.as_ref() == Some(&path) {
            // 下一部已經排進 mpv 的清單(串流可能已經開好):直接切過去
            self.mpv_next_requested = true;
            self.mpv.command_async(&["playlist-next", "force"]);
        } else if let Err(e) = self.loadfile(&path) {
            self.error = Some(format!("{}\n\n{}", path.display(), e));
        }
        self.cur_path = Some(path.clone());
        self.sponsor_load(&path);
        // 網路串流不做縮圖預覽(每次預覽都要重新連線解析,太慢)
        if is_url_path(&path) {
            self.thumbs.set_source(None);
            self.osd("正在載入網址…");
        } else {
            self.thumbs.set_source(Some(thumb::Source::file(&path)));
        }
        if let Some(sec) = resumed {
            self.osd(format!("從 {} 繼續播放", fmt_time(sec)));
        }
    }

    /// 網路串流的縮圖來源:主播放器實際開啟的串流網址(ytdl hook 或直接開啟組出的 edl://…)
    /// 加上同樣的 user-agent / Referer 等標頭。縮圖用的 mpv 不再執行 yt-dlp,直接向串流伺服器要畫面
    fn set_stream_thumb_source(&mut self) {
        let s = |k: &str| self.mpv.get_string(k).filter(|v| !v.is_empty() && v.len() < 64 * 1024);
        // 直接開啟的(預先解析)path 就是 edl://;經過 ytdl hook 的,用開檔期間觀察到的實際串流網址
        let Some(path) = s("path").filter(|p| p.starts_with("edl://")).or_else(|| self.stream_open_url.clone()).filter(|p| p.starts_with("edl://") || p.starts_with("https://") || p.starts_with("http://")) else {
            dbg_t("stream thumbnails: no resolved stream url");
            return;
        };
        let mut opts = vec!["access-references=yes".to_string()];
        for (prop, key) in [("user-agent", "user-agent"), ("referrer", "referrer"), ("http-header-fields", "http-header-fields")] {
            if let Some(v) = s(prop) {
                opts.push(format!("{key}={}", features::mpv_escape(&v)));
            }
        }
        dbg_t(&format!("stream thumbnails: {} ({} bytes)", if path.starts_with("edl://") { "edl" } else { "url" }, path.len()));
        if crate::dbg_on() {
            for k in ["user-agent", "referrer", "http-header-fields", "file-local-options/http-header-fields", "file-local-options/referrer", "cookies-file", "stream-lavf-o"] {
                eprintln!("thumb src prop {k} = {:?}", s(k).map(|v| v.chars().take(120).collect::<String>()));
            }
        }
        self.thumbs.set_source(Some(thumb::Source { path, opts: opts.join(",") }));
    }

    /// 交給 mpv 播放。
    ///
    /// 全域設定 `access-references=no`:本機檔案不跟隨檔案內的參照(偽裝成影片的播放清單等)。
    /// 但網址播放需要參照:YouTube 的 ytdl hook 會把分開的影像 / 聲音串流組成 `edl://`,
    /// HLS / DASH 串流也要開啟片段網址。所以只對「這一個網址」用 mpv 的 per-file 選項開啟;
    /// mpv 另外會限制來自網路的內容不能開啟本機檔案(stream origin)。
    ///
    /// YouTube 清單的下一部如果已經預先解析好,另外帶上 `ytdl-raw-options=...,load-info-json=<檔案>`,
    /// yt-dlp 就直接讀結果檔,不必再連網解析。
    pub(crate) fn loadfile(&mut self, path: &Path) -> Result<(), String> {
        let ps = path.to_string_lossy().into_owned();
        self.yt_prefetch_used = None;
        // replace 會清掉 mpv 清單裡排好的下一部
        self.mpv_next = None;
        self.mpv_next_requested = false;
        // 開始位置用這個檔案自己的選項(per-file),不設全域的 start:
        // 上一個檔案若帶有 per-file 選項(排好的下一部),它結束時 mpv 會把那些選項還原,蓋掉剛設的全域值(實測)
        let start = format!("start={}", std::mem::replace(&mut self.load_start, "none".into()));
        if is_url_path(path) {
            match self.prefetch_plan(path) {
                Some(features::LoadPlan::Direct { url, opts, subs }) => {
                    dbg_t("loadfile url (prefetched, direct)");
                    self.yt_pending_subs.insert(path.to_path_buf(), subs);
                    self.mpv.command(&["loadfile", &url, "replace", "-1", &format!("{opts},{start}")])
                }
                Some(features::LoadPlan::Hook(opts)) => {
                    dbg_t("loadfile url (prefetched, via yt-dlp)");
                    self.mpv.command(&["loadfile", &ps, "replace", "-1", &format!("{opts},{start}")])
                }
                None => {
                    dbg_t("loadfile url (prefetched: false)");
                    // Bilibili:有設定登入狀態時帶給 yt-dlp(1080p 以上、CC 字幕);只用在 Bilibili 網址
                    let mut opts = format!("access-references=yes,{start}");
                    self.bili_cookie_used = false;
                    self.yt_cookie_used = false;
                    if crate::danmaku::is_bilibili(&ps) && !self.bili_cookie_failed {
                        if let Some(c) = features::bili_cookie_opt(&self.settings) {
                            let raw = format!("{},{c}", features::ytdl_raw_base());
                            opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw)));
                            dbg_t("loadfile: bilibili with login cookies");
                            self.bili_cookie_used = true;
                        }
                    }
                    // YouTube:有設定登入狀態時帶給 yt-dlp(YouTube 要求「確認你不是機器人」時);只用在 YouTube 網址
                    if features::is_youtube(path) && !self.yt_cookie_failed {
                        if let Some(c) = features::yt_cookies(&self.settings) {
                            let raw = format!("{},{}", features::ytdl_raw_base(), c.raw_opt());
                            opts.push_str(&format!(",ytdl-raw-options={}", features::mpv_escape(&raw)));
                            dbg_t("loadfile: youtube with login cookies");
                            self.yt_cookie_used = true;
                        }
                    }
                    self.mpv.command(&["loadfile", &ps, "replace", "-1", &opts])
                }
            }
        } else {
            self.mpv.command(&["loadfile", &ps, "replace", "-1", &start])
        }
    }

    pub(crate) fn play_index(&mut self, i: usize) {
        if i < self.playlist.len() {
            self.idx = i;
            self.load_current();
        }
    }

    pub(crate) fn next_file(&mut self) {
        if self.idx + 1 < self.playlist.len() {
            self.play_index(self.idx + 1);
        } else {
            self.osd("已經是最後一個");
        }
    }

    pub(crate) fn prev_file(&mut self) {
        // 播放超過 3 秒時,「上一個」先回到開頭(與一般播放器行為一致)
        if self.st.pos > 3.0 || self.idx == 0 {
            self.seek_abs(0.0, true);
        } else {
            self.play_index(self.idx - 1);
        }
    }

    pub(crate) fn open_dialog(&mut self) {
        #[cfg(windows)]
        {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("影片", VIDEO_EXTS)
                .add_filter("所有檔案", &["*"])
                .pick_files()
            {
                self.open_paths(files, false);
            }
        }
        #[cfg(not(windows))]
        self.osd("此平台沒有檔案對話框,請把檔案拖進視窗");
    }

    // -----------------------------------------------------------------------
    // 章節
    // -----------------------------------------------------------------------

    /// 從 `chapter-list` 屬性(mpv_node 陣列,隨屬性變更事件送來)建立章節清單。
    pub(crate) fn apply_chapters(&mut self, list: &mpv::Value) {
        self.chapters.clear();
        let items = list.as_array();
        let n = items.len().min(MAX_CHAPTERS);
        for (i, c) in items.iter().take(MAX_CHAPTERS).enumerate() {
            let t = c.get("time").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let title = c
                .get("title")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("章節 {}", i + 1));
            if crate::dbg_on() {
                eprintln!("chapter-list[{i}/{n}] time={t} title={title:?}");
            }
            // 某些 MKV 的第一章時間會是極小的負數(檔案起始時間戳偏移),夾到 0 即可
            if t.is_finite() {
                self.chapters.push(Chapter { time: t.max(0.0), title: features::clip_text(&title, 200) });
            }
        }
        self.chapters.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
        // 少於 2 章沒有意義
        if self.chapters.len() < 2 {
            self.chapters.clear();
        }
    }

    pub(crate) fn chapter_jump(&mut self, i: usize) {
        if let Some(c) = self.chapters.get(i) {
            let (t, title) = (c.time, c.title.clone());
            self.seek_abs(t, true);
            self.chap_osd = Some((title, Instant::now()));
        }
    }

    pub(crate) fn chapter_step(&mut self, dir: i32) {
        if self.chapters.is_empty() {
            return;
        }
        let pos = self.st.pos;
        let cur = self.chapters.iter().rposition(|c| c.time <= pos + 0.05);
        let target = if dir > 0 {
            self.chapters.iter().position(|c| c.time > pos + 0.3)
        } else {
            match cur {
                // 離章節開頭超過 2 秒:先回到本章開頭
                Some(i) if pos - self.chapters[i].time > 2.0 => Some(i),
                Some(i) if i > 0 => Some(i - 1),
                _ => Some(0),
            }
        };
        if let Some(i) = target {
            self.chapter_jump(i);
        }
    }

    // -----------------------------------------------------------------------
    // 設定
    // -----------------------------------------------------------------------

    pub(crate) fn apply_hwdec(&mut self) {
        let v = hwdec_value(&self.settings.hwdec);
        self.mpv.set_str("hwdec", v);
        self.osd(format!("解碼方式: {}", match self.settings.hwdec.as_str() {
            "nvdec" => "NVIDIA NVDEC",
            "intel" => "Intel Quick Sync",
            "d3d11va" => "D3D11VA",
            "no" => "軟體解碼",
            _ => "自動",
        }));
    }

    pub(crate) fn apply_interpolation(&mut self) {
        if self.settings.interpolation {
            self.mpv.set_f64("display-fps-override", self.effective_hz());
            self.mpv.set_str("video-sync", "display-resample");
            self.mpv.set_str("tscale", "oversample");
            self.mpv.set_flag("interpolation", true);
        } else {
            self.mpv.set_flag("interpolation", false);
            self.mpv.set_str("video-sync", "audio");
        }
    }

    /// 插幀使用的螢幕更新率:手動設定優先,否則用偵測值,偵測不到用 60。
    pub(crate) fn effective_hz(&self) -> f64 {
        if self.settings.display_hz > 0.0 {
            self.settings.display_hz
        } else {
            self.detected_hz.unwrap_or(60.0)
        }
    }

    /// 定期偵測視窗所在螢幕的更新率(視窗被拖到另一個螢幕時會跟著更新)。
    pub(crate) fn check_refresh(&mut self, frame: &eframe::Frame) {
        if let Some(t) = self.hz_check {
            if t.elapsed() < Duration::from_secs(3) {
                return;
            }
        }
        self.hz_check = Some(Instant::now());
        let hz = display::refresh_rate(display::hwnd_of(frame));
        if hz.is_some() && hz != self.detected_hz {
            self.detected_hz = hz;
            if self.settings.interpolation && self.settings.display_hz == 0.0 {
                self.apply_interpolation();
            }
        }
    }

    pub(crate) fn apply_loop(&mut self) {
        self.mpv.set_str("loop-file", if self.settings.end_action == "loop" { "inf" } else { "no" });
    }

    // -----------------------------------------------------------------------
    // mpv 事件
    // -----------------------------------------------------------------------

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
                    self.yt_fail_streak = 0;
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
                mpv::EV_GET_PROPERTY_REPLY => {
                    if ud == features::AGC_UD {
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
                        if !txt.is_empty() {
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
                                "讀不到瀏覽器的 Bilibili 登入狀態(Chrome / Edge 會加密),已改用未登入播放(最高 720p)。請在設定改用 Firefox 或 cookies.txt"
                            } else {
                                "使用 Bilibili 登入狀態開啟失敗,已改用未登入播放(最高 720p)"
                            });
                        } else if ef.reason == mpv::END_REASON_ERROR && self.yt_cookie_used && !self.yt_cookie_failed {
                            // 同上(YouTube):讀不到登入狀態時改用未登入重開
                            let why = self.last_errors.iter().any(|e| e.contains("DPAPI") || e.contains("decrypt"));
                            self.yt_cookie_failed = true;
                            self.load_current();
                            self.osd(if why {
                                "讀不到瀏覽器的 YouTube 登入狀態(Chrome / Edge 會加密),已改用未登入播放。請在設定改用 Firefox 或 cookies.txt"
                            } else {
                                "使用 YouTube 登入狀態開啟失敗,已改用未登入播放"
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
                                msg += "\n\n詳細訊息:\n";
                                msg += &self.last_errors.iter().cloned().collect::<Vec<_>>().join("\n");
                            }
                            if is_url_path(Path::new(&name)) && self.ytdlp.is_none() {
                                msg += "\n\n提示:找不到 yt-dlp,YouTube 等網站需要它。請重新執行 build.bat。";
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
                    if ev.data.is_null() {
                        continue; // 屬性目前無值
                    }
                    let name = unsafe { std::ffi::CStr::from_ptr(ev.name) }.to_string_lossy().into_owned();
                    unsafe {
                        match (name.as_str(), ev.format) {
                            ("time-pos", mpv::FMT_DOUBLE) => {
                                self.st.pos = *(ev.data as *const f64);
                                self.pos_at = Instant::now();
                                self.play_pos.store(self.st.pos.to_bits(), Ordering::Relaxed);
                                self.sponsor_on_pos();
                            }
                            ("duration", mpv::FMT_DOUBLE) => self.st.dur = *(ev.data as *const f64),
                            ("pause", mpv::FMT_FLAG) => self.st.paused = *(ev.data as *const i32) != 0,
                            ("volume", mpv::FMT_DOUBLE) => self.st.volume = *(ev.data as *const f64),
                            ("mute", mpv::FMT_FLAG) => self.st.mute = *(ev.data as *const i32) != 0,
                            ("speed", mpv::FMT_DOUBLE) => self.st.speed = *(ev.data as *const f64),
                            ("dwidth", mpv::FMT_INT64) => self.st.dw = *(ev.data as *const i64),
                            ("dheight", mpv::FMT_INT64) => self.st.dh = *(ev.data as *const i64),
                            ("paused-for-cache", mpv::FMT_FLAG) => self.st.buffering = *(ev.data as *const i32) != 0,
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
                                dbg_t(&format!("track-list event: {} tracks", self.tracks.len()));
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
                            ("eof-reached", mpv::FMT_FLAG) => {
                                if *(ev.data as *const i32) != 0 {
                                    self.on_eof();
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        // 視窗標題
        let title = if self.st.title.is_empty() {
            APP_TITLE.to_string()
        } else {
            format!("{} - {}", self.st.title, APP_TITLE)
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    /// 視窗看不到(最小化 / 被遮住)時 `ui` 不會執行,mpv 的畫面沒人取走:
    /// 播放中 mpv 會自己丟格,但檔案結尾會一直等最後一格「顯示」,停在結尾前不動(不會接下一個,
    /// 視窗叫回來時又被當成串流中斷而重連)。這裡把畫面取走但不繪製;重新顯示時再畫一次目前的畫面
    fn skip_hidden_frames(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().visible()) != Some(false) {
            return;
        }
        let st = self.gl.lock().unwrap();
        let Some(render) = st.render.as_ref() else { return };
        if render.update_flags() & mpv::RENDER_UPDATE_FRAME != 0 {
            let _ = render.skip_frame(st.fbo.0.get() as i32, st.size.0, st.size.1);
            self.redraw.store(true, Ordering::Release);
        }
    }

    pub(crate) fn on_eof(&mut self) {
        // 網址播放在還沒播完的地方就「結束」:串流中斷(例如 YouTube 回 HTTP 403、網路斷線、網址過期)。
        // mpv 會把它當成播完,keep-open 又讓畫面停在那裡,使用者看不到任何錯誤;改成自動重連
        if self.stream_interrupted() {
            if self.retry_stream() {
                return;
            }
            // 重試都失敗:清單裡的 YouTube 影片跳下一部,其他顯示錯誤
            dbg_t("stream retries exhausted");
            if self.yt_skip_failed() {
                return;
            }
            let name = self.cur_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            let mut msg = format!("{name}\n\n串流中斷,自動重新連線 2 次仍然失敗。");
            if !self.last_errors.is_empty() {
                msg += "\n\n詳細訊息:\n";
                msg += &self.last_errors.iter().cloned().collect::<Vec<_>>().join("\n");
            }
            self.error = Some(msg);
            return;
        }
        if self.settings.end_action == "next" && self.idx + 1 < self.playlist.len() {
            self.play_index(self.idx + 1);
        }
    }

    /// 串流中斷後的自動重開,自己又在開啟時就失敗(例如又被拒絕):算同一次中斷,繼續重試。
    /// 回傳 true 表示已處理(重試中,或重試用完已顯示錯誤 / 跳下一部)。
    pub(crate) fn retry_after_open_failure(&mut self) -> bool {
        let retrying = matches!(&self.stream_retry,
            Some((p, _, at, _)) if Some(p) == self.cur_path.as_ref() && at.elapsed() < Duration::from_secs(60));
        if !retrying {
            return false;
        }
        if self.retry_stream() {
            return true;
        }
        dbg_t("stream retries exhausted");
        if self.yt_skip_failed() {
            return true;
        }
        let name = self.cur_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let mut msg = format!("{name}\n\n串流中斷,自動重新連線 2 次仍然失敗。");
        if !self.last_errors.is_empty() {
            msg += "\n\n詳細訊息:\n";
            msg += &self.last_errors.iter().cloned().collect::<Vec<_>>().join("\n");
        }
        self.error = Some(msg);
        true
    }

    /// 網址播放時,聲音串流可能開不起來(例如 YouTube 對聲音的網址回 HTTP 403):mpv 會只播畫面、完全沒有聲音,
    /// 也不算錯誤。有音軌、正在播放、畫面往前走了 2 秒以上,但一直沒有聲音輸出 → 從目前位置重新連線(重新解析網址)。
    /// 每秒呼叫一次
    fn audio_watchdog(&mut self) {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        let has_audio = self.aid != "no" && self.tracks.iter().any(|t| t.kind == "audio");
        if !url || !self.st.loaded || self.st.paused || !has_audio {
            self.audio_dead = None;
            return;
        }
        // 聲音的時間(audio-pts)有值 = 有在解碼聲音。不能看 current-ao:接續播放時上一部的音訊輸出會留著
        if self.mpv.get_f64("audio-pts").is_some_and(|t| t.is_finite()) {
            self.audio_dead = None;
            return;
        }
        let (since, pos0) = *self.audio_dead.get_or_insert((Instant::now(), self.st.pos));
        if since.elapsed() < Duration::from_secs(3) || self.st.pos - pos0 < 2.0 {
            return;
        }
        self.audio_dead = None;
        dbg_t(&format!("audio stream not playing at {:.1} s (aid={}): reconnecting", self.st.pos, self.aid));
        if !self.retry_stream() {
            self.osd("無法載入這部影片的聲音(串流被拒絕)。可按「下一部」或稍後再試");
        }
    }

    /// 網址播放、知道影片長度,而且停在離結尾 3 秒以上的地方 → 串流中斷,不是真的播完
    fn stream_interrupted(&self) -> bool {
        let url = self.cur_path.as_deref().map(is_url_path).unwrap_or(false);
        url && self.st.loaded && self.st.dur > 10.0 && self.st.pos < self.st.dur - 3.0
    }

    /// 從中斷的位置重新載入(重新執行 yt-dlp 取得新的串流網址)。同一部最多連續重試 2 次;
    /// 重試後正常播放超過 60 秒才重新計算。回傳 false 表示已經用完重試次數。
    fn retry_stream(&mut self) -> bool {
        let Some(path) = self.cur_path.clone() else { return false };
        // 同一次中斷的後續重試沿用第一次記下的位置(不要每次再往回退)
        let (count, pos) = match &self.stream_retry {
            Some((p, n, at, pos)) if *p == path && at.elapsed() < Duration::from_secs(60) => (*n, *pos),
            _ => (0, (self.st.pos - 2.0).max(0.0)),
        };
        if count >= 2 {
            self.stream_retry = None;
            self.mpv.set_str("start", "none");
            return false;
        }
        dbg_t(&format!("stream interrupted at {:.1}/{:.1} s, retry {} from {pos:.1} s", self.st.pos, self.st.dur, count + 1));
        self.stream_retry = Some((path.clone(), count + 1, Instant::now(), pos));
        self.osd(format!("串流中斷,正在重新連線…({}/2)", count + 1));
        if pos > 1.0 {
            self.load_start = format!("{pos:.3}");
        }
        self.mpv.set_flag("pause", false);
        self.st.loaded = false;
        self.last_errors.clear();
        // 預先解析的串流網址可能就是失效的那組:重新解析
        self.prefetch_mark_bad(&path);
        if let Err(e) = self.loadfile(&path) {
            self.error = Some(format!("{}\n\n{}", path.display(), e));
        }
        true
    }

    /// 實際播放 AV1 時,記下這張顯示卡能不能硬體解碼 AV1(自動模式依此決定串流要不要避開 AV1)。
    /// `hwdec` 是播放開始後非同步讀到的 hwdec-current(這部影片實際用的解碼方式)。
    pub(crate) fn learn_av1_hw(&mut self, hwdec: &str) {
        // 使用者選了「軟體解碼」時看不出顯示卡的能力
        if !self.st.loaded || self.vcodec != "av1" || self.settings.hwdec == "no" {
            return;
        }
        // 「由另一張顯示卡解碼」不算:例如 AMD 內顯繪圖、AV1 卻交給 NVIDIA 獨顯的 NVDEC(nvdec-copy),
        // 會喚醒獨顯、多一次複製,在筆電上比讓內顯直接解碼 VP9 更耗電(實測這台就是這樣)
        let other_gpu = (hwdec.starts_with("nvdec") || hwdec.starts_with("cuda")) && !self.gl_renderer.to_ascii_uppercase().contains("NVIDIA");
        let hw = !hwdec.is_empty() && hwdec != "no" && !other_gpu;
        if self.settings.av1_hw == Some(hw) && self.settings.av1_hw_gpu == self.gl_renderer && self.settings.av1_hw_via == hwdec {
            return;
        }
        let was_avoiding = features::avoid_av1(&self.settings, &self.gl_renderer);
        self.settings.av1_hw = Some(hw);
        self.settings.av1_hw_gpu = self.gl_renderer.clone();
        self.settings.av1_hw_via = features::clip_text(hwdec, 32);
        self.settings.save();
        dbg_t(&format!("AV1 hardware decoding on this GPU: {hw} (hwdec-current={hwdec:?})"));
        let avoiding = features::avoid_av1(&self.settings, &self.gl_renderer);
        if avoiding != was_avoiding {
            // 之後的串流(含預先解析的下一部)改用新的格式;正在播的這部不中斷
            let f = self.ytdl_fmt();
            self.mpv.set_str("ytdl-format", &f);
            self.cancel_prefetch();
            self.start_prefetch_next();
            if avoiding {
                self.osd(if other_gpu {
                    "AV1 只能交給另一張顯示卡解碼(較耗電):之後的串流改用 VP9 / H.264(可在「畫質」選單調整)"
                } else {
                    "這張顯示卡無法硬體解碼 AV1:之後的串流改用 VP9 / H.264(可在「畫質」選單調整)"
                });
            }
        }
    }

    /// 目前設定下給 yt-dlp 的格式
    pub(crate) fn ytdl_fmt(&self) -> String {
        features::ytdl_format(&self.settings.stream_quality, features::avoid_av1(&self.settings, &self.gl_renderer))
    }

    pub(crate) fn poll_thumbs(&mut self, ctx: &egui::Context) {
        while let Ok(t) = self.thumbs.rx.try_recv() {
            dbg_t(&format!("thumbnail ready: {:.1}s {}x{}", t.secs, t.w, t.h));
            if let Some(dir) = std::env::var_os("SP_DEBUG_THUMB_DIR") {
                // 測試用:把縮圖存成 PPM 檢查內容
                let mut data = format!("P6
{} {}
255
", t.w, t.h).into_bytes();
                data.extend(t.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
                let _ = std::fs::write(PathBuf::from(dir).join(format!("thumb-{:.0}.ppm", t.secs)), data);
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([t.w, t.h], &t.rgba);
            let key = (t.secs * 1000.0).round() as i64;
            let tex = ctx.load_texture(format!("thumb{key}"), img, TextureOptions::LINEAR);
            if self.thumb_cache.insert(key, tex.clone()).is_none() {
                self.thumb_order.push_back(key);
            }
            while self.thumb_order.len() > 120 {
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

    pub(crate) fn handle_keys(&mut self, ctx: &egui::Context) {
        // 正在輸入文字(例如網址欄)時不攔截按鍵。
        // 不能用 egui_wants_keyboard_input:點過控制列的按鈕 / 滑桿後它們會保有焦點,所有快捷鍵都會失效
        if ctx.text_edit_focused() {
            return;
        }
        // 播放器不用鍵盤在按鈕間移動焦點:Tab、方向鍵是快捷鍵。拿掉焦點與 egui 的焦點移動
        // (否則按 Tab 會把焦點移到某個按鈕上,出現外框,方向鍵也會在按鈕間跳)
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
            m.move_focus(egui::FocusDirection::None);
        });
        let (n, sh, ct) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND);
        // Ctrl+C(egui 會轉成 Copy 事件)= 複製畫面
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            self.copy_frame(ctx);
        }
        if key(ctx, ct, Key::U) {
            self.show_url = true;
        }
        if key(ctx, ct, Key::Comma) {
            self.show_settings = !self.show_settings;
        }
        if key(ctx, n, Key::A) {
            self.ab_cycle();
        }
        if key(ctx, n, Key::J) {
            self.cycle_track("sub");
        }
        if key(ctx, n, Key::K) {
            self.cycle_track("audio");
        }
        if key(ctx, n, Key::Tab) {
            self.toggle_info();
        }
        if key(ctx, n, Key::D) {
            self.toggle_danmaku();
        }
        if key(ctx, n, Key::G) {
            self.sponsor_key();
        }
        if key(ctx, sh, Key::G) {
            self.sponsor_highlight();
        }
        if key(ctx, n, Key::V) {
            self.toggle_sub_visibility();
        }
        if key(ctx, n, Key::Space) {
            self.toggle_pause();
        }
        // 跳轉:Ctrl ±30 / Shift ±10 / 一般 ±5
        for (m, secs) in [(ct, 30.0), (sh, 10.0), (n, 5.0)] {
            if key(ctx, m, Key::ArrowLeft) {
                self.seek_rel(-secs);
            }
            if key(ctx, m, Key::ArrowRight) {
                self.seek_rel(secs);
            }
        }
        if key(ctx, n, Key::ArrowUp) {
            self.set_volume(self.st.volume + 5.0);
        }
        if key(ctx, n, Key::ArrowDown) {
            self.set_volume(self.st.volume - 5.0);
        }
        if key(ctx, n, Key::M) {
            self.toggle_mute();
        }
        if key(ctx, n, Key::F) || key(ctx, n, Key::F11) {
            self.toggle_fullscreen(ctx);
        }
        if self.fullscreen && key(ctx, n, Key::Escape) {
            self.toggle_fullscreen(ctx);
        }
        if key(ctx, n, Key::Home) {
            self.seek_abs(0.0, true);
        }
        if key(ctx, n, Key::CloseBracket) {
            self.step_speed(1);
        }
        if key(ctx, n, Key::OpenBracket) {
            self.step_speed(-1);
        }
        if key(ctx, n, Key::Backspace) {
            self.set_speed(1.0);
        }
        if key(ctx, n, Key::Comma) {
            self.frame_step(true);
        }
        if key(ctx, n, Key::Period) {
            self.frame_step(false);
        }
        if key(ctx, ct, Key::PageDown) {
            self.chapter_step(1);
        }
        if key(ctx, ct, Key::PageUp) {
            self.chapter_step(-1);
        }
        if key(ctx, n, Key::PageDown) || key(ctx, n, Key::N) {
            self.next_file();
        }
        if key(ctx, n, Key::PageUp) || key(ctx, n, Key::P) {
            self.prev_file();
        }
        if key(ctx, n, Key::L) {
            self.toggle_playlist();
        }
        if key(ctx, n, Key::S) {
            self.screenshot();
        }
        if key(ctx, ct, Key::O) {
            self.open_dialog();
        }
        if key(ctx, ct, Key::N) {
            self.spawn_new_window();
        }
        if key(ctx, n, Key::F1) {
            self.show_help = !self.show_help;
        }
        if key(ctx, n, Key::Z) || key(ctx, ct, Key::Num0) {
            self.reset_zoom();
        }
        let c = self.vrect.center();
        for m in [n, sh] {
            if key(ctx, m, Key::Plus) || key(ctx, m, Key::Equals) {
                self.zoom_at(1.25, c, self.vrect);
            }
        }
        if key(ctx, n, Key::Minus) {
            self.zoom_at(0.8, c, self.vrect);
        }
    }

    pub(crate) fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() {
            return;
        }
        // 字幕檔:載入到目前的影片(只看副檔名,不逐一查詢檔案,網路磁碟也快)
        let (subs, media): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| features::is_sub(p));
        if media.is_empty() {
            for s in &subs {
                self.add_subtitle(s);
            }
            return;
        }
        let append = ctx.input(|i| i.modifiers.shift) && !self.playlist.is_empty();
        // 展開資料夾、排序、去重都在背景執行緒做
        self.open_paths(media, append);
    }

    // -----------------------------------------------------------------------
    // 視訊區域
    // -----------------------------------------------------------------------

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
        if resp.clicked_by(egui::PointerButton::Primary) && !sub_drag {
            self.toggle_pause();
        }
        if resp.double_clicked_by(egui::PointerButton::Primary) {
            let ctx = ui.ctx().clone();
            self.toggle_fullscreen(&ctx);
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
    }

    // -----------------------------------------------------------------------
    // 控制列
    // -----------------------------------------------------------------------

    pub(crate) fn controls_ui(&mut self, ui: &mut egui::Ui) {
        ui.visuals_mut().override_text_color = Some(Color32::from_gray(225));
        ui.add_space(2.0);
        self.seekbar(ui);
        ui.add_space(2.0);
        // 視窗寬度不夠時,依重要性依序收起:跳轉按鈕 → 音量滑桿 → 章節 → 速度 → A-B → 總長度 → 音軌 / 畫質 / 設定。
        // 收起的項目(跳轉按鈕除外,有快捷鍵)放進「⋯」選單,不會變成無法操作
        let w = ui.available_width();
        let long = self.st.dur >= 3600.0;
        let fixed = 3.0 * 34.0 + 14.0 + 4.0 * 34.0 + 24.0; // 上一個 / 暫停 / 下一個、全螢幕 / 清單 / 置頂 / 靜音、間距
        let mut need = fixed + if long { 150.0 } else { 110.0 } + 94.0 + 84.0 + 36.0 + 176.0;
        let has_ch = !self.chapters.is_empty();
        if has_ch {
            need += 46.0;
        }
        let show_seek = w > need + 160.0;
        let mut drop = |cost: f32| -> bool {
            if need > w {
                need -= cost;
                true
            } else {
                false
            }
        };
        let hide_vol = drop(94.0);
        let hide_ch = has_ch && drop(46.0);
        let hide_speed = drop(84.0);
        let hide_ab = drop(36.0);
        let short_time = drop(if long { 70.0 } else { 50.0 });
        // 三個選單收成一個「⋯」(約 34)
        let fold_menus = drop(176.0 - 34.0);
        let overflow = hide_vol || hide_ch || hide_speed || hide_ab || fold_menus;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(ui, Icon::Prev, "上一個 (PageUp / P)").clicked() {
                self.prev_file();
            }
            let (icon, tip) = if self.st.paused { (Icon::Play, "播放 (空白鍵)") } else { (Icon::Pause, "暫停 (空白鍵)") };
            if icon_button(ui, icon, tip).clicked() {
                self.toggle_pause();
            }
            if icon_button(ui, Icon::Next, "下一個 (PageDown / N)").clicked() {
                self.next_file();
            }
            ui.add_space(6.0);
            if show_seek {
                for (label, d) in [("-10", -10.0), ("-5", -5.0), ("+5", 5.0), ("+10", 10.0)] {
                    if ui.add(Button::new(label).min_size(Vec2::new(34.0, 24.0)).frame(false)).clicked() {
                        self.seek_rel(d);
                    }
                }
            }
            ui.add_space(8.0);
            let pos = self.drag_t.unwrap_or(self.st.pos);
            let time = if short_time { fmt_time(pos) } else { format!("{} / {}", fmt_time(pos), fmt_time(self.st.dur)) };
            ui.label(RichText::new(time).monospace()).on_hover_text(format!("{} / {}", fmt_time(pos), fmt_time(self.st.dur)));
            if self.st.buffering && !short_time {
                ui.label(RichText::new("緩衝中…").color(ACCENT));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let fs_icon = if self.fullscreen { Icon::ExitFullscreen } else { Icon::Fullscreen };
                let ctx = ui.ctx().clone();
                if icon_button(ui, fs_icon, "全螢幕 (F / F11 / 雙擊畫面)").clicked() {
                    self.toggle_fullscreen(&ctx);
                }
                if overflow {
                    ui.menu_button("更多", |ui| {
                        ui.set_min_width(180.0);
                        if fold_menus {
                            self.tracks_menu(ui);
                            self.quality_menu(ui);
                            self.settings_menu(ui);
                        }
                        if hide_vol {
                            let mut vol = self.st.volume as f32;
                            if ui.add(Slider::new(&mut vol, 0.0..=100.0).text("音量")).changed() {
                                self.set_volume(vol as f64);
                            }
                        }
                        if hide_speed {
                            ui.menu_button(format!("速度 {:.2}x", self.st.speed), |ui| {
                                for &s in SPEEDS {
                                    if ui.selectable_label((s - self.st.speed).abs() < 1e-6, format!("{s:.2}x")).clicked() {
                                        self.set_speed(s);
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if hide_ch {
                            self.chapters_menu(ui);
                        }
                        if hide_ab && ui.button("A-B 循環 (A)").clicked() {
                            self.ab_cycle();
                        }
                    })
                    .response
                    .on_hover_text("更多");
                } else {
                    self.settings_menu(ui);
                    self.quality_menu(ui);
                    self.tracks_menu(ui);
                }
                if overflow && !fold_menus {
                    self.settings_menu(ui);
                    self.quality_menu(ui);
                    self.tracks_menu(ui);
                }
                if icon_button(ui, Icon::List, "播放清單 (L)").clicked() {
                    self.toggle_playlist();
                }
                let tip = format!("最上層顯示:{}(點一下切換:不置頂 → 播放時 → 永遠)", crate::settingswin::on_top_label(&self.settings.on_top));
                if pin_button(ui, &self.settings.on_top, &tip).clicked() {
                    self.cycle_on_top();
                }
                if !hide_ab {
                    let ab_label = match self.ab {
                        (Some(_), Some(_)) => RichText::new("A-B").color(ACCENT).strong(),
                        (Some(_), None) => RichText::new("A-").color(ACCENT),
                        _ => RichText::new("A-B"),
                    };
                    if ui.add(Button::new(ab_label).frame(false)).on_hover_text("A-B 循環 (A):按一次設 A 點、再按設 B 點、第三次取消").clicked() {
                        self.ab_cycle();
                    }
                }
                if has_ch && !hide_ch {
                    self.chapters_menu(ui);
                }
                if !hide_speed {
                    let mut set = None;
                    egui::ComboBox::from_id_salt("speed")
                        .selected_text(format!("{:.2}x", self.st.speed))
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            for &s in SPEEDS {
                                if ui.selectable_label((s - self.st.speed).abs() < 1e-6, format!("{s:.2}x")).clicked() {
                                    set = Some(s);
                                }
                            }
                        });
                    if let Some(s) = set {
                        self.set_speed(s);
                    }
                }
                if !hide_vol {
                    let mut vol = self.st.volume as f32;
                    ui.spacing_mut().slider_width = 90.0;
                    if ui.add(Slider::new(&mut vol, 0.0..=100.0).show_value(false)).changed() {
                        self.set_volume(vol as f64);
                    }
                }
                let vi = if self.st.mute || self.st.volume <= 0.0 { Icon::VolumeOff } else { Icon::VolumeOn };
                if icon_button(ui, vi, "靜音 (M)").clicked() {
                    self.toggle_mute();
                }
            });
        });
        ui.add_space(2.0);
    }

    /// 章節選單
    fn chapters_menu(&mut self, ui: &mut egui::Ui) {
        let mut jump = None;
        ui.menu_button("章節", |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, c) in self.chapters.iter().enumerate() {
                    let label = format!("{:02}   {}   {}", i + 1, fmt_time(c.time), c.title);
                    if ui.selectable_label(i as i64 == self.st.chapter, label).clicked() {
                        jump = Some(i);
                        ui.close();
                    }
                }
            });
        });
        if let Some(i) = jump {
            self.chapter_jump(i);
        }
    }

    /// 「設定」選單:開啟設定視窗,加上常用的動作(選項都在設定視窗裡,這裡保持很短)
    pub(crate) fn settings_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("設定", |ui| {
            ui.set_min_width(210.0);
            // 視窗很矮時也能捲動到每一項
            let max_h = (ui.ctx().content_rect().height() - 120.0).max(120.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                if ui.button(RichText::new("偏好設定… (Ctrl+,)").strong()).clicked() {
                    ui.close();
                    self.show_settings = true;
                }
                ui.separator();
                if ui.button("開啟檔案… (Ctrl+O)").clicked() {
                    ui.close();
                    self.open_dialog();
                }
                if ui.button("開啟網址… (Ctrl+U)").clicked() {
                    ui.close();
                    self.show_url = true;
                }
                if ui.button("開新播放器視窗 (Ctrl+N)").on_hover_text("另開一個獨立的播放器,可以同時播放不同的影片").clicked() {
                    ui.close();
                    self.spawn_new_window();
                }
                if ui.button("匯入 YouTube 播放清單…").on_hover_text("貼上播放清單網址(含 list=)。從清單中某部影片開的網址,會從那部開始播放").clicked() {
                    ui.close();
                    self.show_url = true;
                }
                if ui.button("載入字幕檔…").clicked() {
                    ui.close();
                    self.open_sub_dialog();
                }
                ui.separator();
                if ui.button("截圖 (S)").clicked() {
                    ui.close();
                    self.screenshot();
                }
                if ui.button("複製畫面到剪貼簿 (Ctrl+C)").clicked() {
                    ui.close();
                    let ctx = ui.ctx().clone();
                    self.copy_frame(&ctx);
                }
                if ui.button("A-B 循環 (A)").clicked() {
                    ui.close();
                    self.ab_cycle();
                }
                if ui.button("播放資訊 (Tab)").clicked() {
                    ui.close();
                    self.toggle_info();
                }
                ui.separator();
                if ui.button("快捷鍵說明 (F1)").clicked() {
                    self.show_help = true;
                    ui.close();
                }
            });
        });
    }

    // -----------------------------------------------------------------------
    // 進度條(章節刻度、點擊跳轉、時間 + 縮圖預覽)
    // -----------------------------------------------------------------------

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
                if let Some(i) = snap(pp.x, &self.chapters) {
                    self.chapter_jump(i);
                } else {
                    self.seek_abs(t_of(pp.x), true);
                }
            }
        }

        // 預覽(出現 / 消失有淡入淡出;滑鼠離開後用最後一次的內容畫完淡出)
        let showing = ptr.is_some() && hovered;
        let alpha = ui.ctx().animate_bool_with_time(Id::new("seek_preview_vis"), showing, 0.14);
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
        egui::Area::new(Id::new("seek_preview"))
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
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("osd")));
        let mut draw = |text: &str, pos: Pos2, align_right: bool, size: f32| {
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

    pub(crate) fn windows_ui(&mut self, ctx: &egui::Context) {
        if self.show_help {
            let mut open = true;
            egui::Window::new("快捷鍵說明").open(&mut open).resizable(false).show(ctx, |ui| {
                egui::Grid::new("help").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                    for (k, v) in HELP {
                        ui.label(RichText::new(*k).monospace());
                        ui.label(*v);
                        ui.end_row();
                    }
                });
            });
            self.show_help = open;
        }
        if let Some(msg) = self.error.clone() {
            let mut close = false;
            egui::Window::new("無法播放")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.add(egui::Label::new(msg).wrap());
                    ui.add_space(8.0);
                    if ui.button("確定").clicked() {
                        close = true;
                    }
                });
            if close {
                self.error = None;
            }
        }
    }
}

const HELP: &[(&str, &str)] = &[
    ("空白鍵 / 單擊畫面", "播放 / 暫停"),
    ("← →", "跳轉 ±5 秒"),
    ("Shift + ← →", "跳轉 ±10 秒"),
    ("Ctrl + ← →", "跳轉 ±30 秒"),
    ("↑ ↓ / 滾輪 / M", "音量 / 靜音"),
    ("[  ]  Backspace", "速度 / 還原"),
    (",  .", "逐格"),
    ("PageUp / PageDown", "上一個 / 下一個檔案"),
    ("Ctrl + PageUp / PageDown", "上一章 / 下一章"),
    ("L", "播放清單"),
    ("S", "截圖"),
    ("F / F11 / 雙擊 / Esc", "全螢幕"),
    ("觸控板捏合 / Ctrl+滾輪 / + -", "縮放 (1x ~ 10x)"),
    ("雙指滑動 / 左鍵拖曳", "平移(縮放後)"),
    ("Z / Ctrl+0 / 滑鼠中鍵", "重置縮放"),
    ("Ctrl + O / Ctrl + U", "開啟檔案 / 開啟網址"),
    ("Ctrl + N", "開新播放器視窗(獨立播放)"),
    ("Ctrl + V", "貼上網址或檔案路徑直接開啟"),
    ("Ctrl + C", "複製畫面到剪貼簿"),
    ("A", "A-B 循環(設 A → 設 B → 取消)"),
    ("K / J / V", "切換音軌 / 切換字幕 / 顯示隱藏字幕"),
    ("G / Shift + G", "略過片段或復原略過 / 跳到精華(YouTube / Bilibili)"),
    ("拖放", "開啟影片或資料夾 (Shift = 加入清單);字幕檔 = 載入字幕"),
];

impl eframe::App for App {
    /// 和畫面無關的工作:mpv 事件(播完換下一個)、背景執行緒的結果、音量平衡、預先解析等。
    /// eframe 在視窗最小化 / 被遮住時不會呼叫 `ui`,只呼叫 `logic`;放在這裡最小化時才會繼續換下一個檔案。
    /// 視窗看得到時,每一格都會在 `ui` 之前先呼叫這裡。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let ctx = ctx.clone();
        self.poll_events(&ctx);
        self.poll_thumbs(&ctx);
        self.poll_bg_messages();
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
        self.agc_tick();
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

        if !fs {
            let r = egui::Panel::bottom("controls")
                .frame(Frame::new().fill(Color32::from_rgb(28, 30, 36)).inner_margin(Margin::symmetric(10, 4)))
                .show_inside(ui, |ui| self.controls_ui(ui));
            self.ctrl_rect = r.response.rect;
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::BLACK))
            .show_inside(ui, |ui| self.video_ui(ui));
        self.paint_danmaku(&ctx);
        self.info_ui(&ctx);

        if fs {
            let a = ctx.animate_bool_with_time(Id::new("fs_ctrl_vis"), ctrl_visible, 0.25);
            if a > 0.01 {
                let screen = ctx.content_rect();
                let r = egui::Area::new(Id::new("fs_controls"))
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
        self.sub_style_window(&ctx);
        self.settings_window(&ctx);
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
            self.osd(format!("無法開新視窗: {e}"));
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
            self.osd("無法重新啟動");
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
            Err(e) => self.osd(format!("無法重新啟動: {e}")),
        }
    }

    pub(crate) fn make_default(&mut self) {
        match assoc::register() {
            Ok(()) => {
                assoc::open_settings();
                self.osd("已登錄為影片播放器,請在開啟的設定頁中選擇「簡易播放器」");
            }
            Err(e) => self.error = Some(format!("無法登錄為預設播放器:\n{e}")),
        }
    }

    pub(crate) fn default_prompt_ui(&mut self, ctx: &egui::Context) {
        if !self.show_default_prompt {
            return;
        }
        let mut choice = 0;
        egui::Window::new("設為預設播放器")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(430.0);
                ui.label(RichText::new("要把「簡易播放器」設為預設的影片播放器嗎?").strong());
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("Windows 不允許程式自行變更預設值。按「設定…」後會開啟系統的「預設應用程式」頁面,請在其中選擇「簡易播放器」。")
                            .small()
                            .weak(),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("設定…").clicked() {
                        choice = 1;
                    }
                    if ui.button("以後再說").clicked() {
                        choice = 2;
                    }
                    if ui.button("不要再問").clicked() {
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
        let text = if all_subs { "放開以載入字幕" } else { "放開以開啟  (按住 Shift 為加入清單)" };
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drop_overlay")));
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
