//! 按 Tab 顯示的即時資訊(媒體、編解碼、資源使用率),畫在影片上層。
//! 顯示時每 0.5 秒讀一次 mpv 屬性與本程式的 CPU / 記憶體;沒顯示時完全不讀。

use super::*;
use crate::features::{clip_text, is_url_path};
use egui::{Frame, Margin};

#[derive(Default)]
pub struct InfoOverlay {
    pub visible: bool,
    last: Option<Instant>,
    /// (區塊標題, [(項目, 值)])
    rows: Vec<(&'static str, Vec<(&'static str, String)>)>,
    /// 上次讀到的(時間, 本程式累計 CPU 時間 100ns)
    cpu_prev: Option<(Instant, u64)>,
    cpu_pct: Option<f64>,
    /// 介面每秒更新次數
    frames: u32,
    fps_t0: Option<Instant>,
    ui_fps: f64,
}

fn human_bytes(b: f64) -> String {
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{b:.0} B")
    }
}

fn human_bits(bps: f64) -> String {
    if bps >= 1e6 {
        format!("{:.2} Mbps", bps / 1e6)
    } else {
        format!("{:.0} kbps", bps / 1e3)
    }
}

/// 本程式累計使用的 CPU 時間(100ns)與工作集記憶體(位元組)
#[cfg(windows)]
fn process_usage() -> (Option<u64>, Option<u64>) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let h = GetCurrentProcess();
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        let cpu = (GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0).then(|| ft(k) + ft(u));
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let mem = (GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0).then_some(pmc.WorkingSetSize as u64);
        (cpu, mem)
    }
}

#[cfg(not(windows))]
fn process_usage() -> (Option<u64>, Option<u64>) {
    (None, None)
}

impl App {
    pub(crate) fn toggle_info(&mut self) {
        self.info.visible = !self.info.visible;
        self.info.last = None;
        self.info.cpu_prev = None;
        self.info.cpu_pct = None;
    }

    /// 讀取要顯示的資訊(顯示中每 0.5 秒一次)
    fn info_refresh(&mut self) {
        let m = &self.mpv;
        let s = |k: &str| m.get_string(k).filter(|v| !v.is_empty());
        let f = |k: &str| m.get_f64(k).filter(|v| v.is_finite());
        let i = |k: &str| m.get_i64(k);
        let mut rows = Vec::new();

        // 檔案
        let mut file = Vec::new();
        if let Some(t) = s("media-title") {
            file.push((t!("標題", "Title"), clip_text(&t, 80)));
        }
        if let Some(p) = &self.cur_path {
            file.push((t!("來源", "Source"), clip_text(&p.to_string_lossy(), 80)));
        }
        if let Some(v) = s("file-format") {
            file.push((t!("容器", "Container"), v));
        }
        if let Some(v) = i("file-size").filter(|v| *v > 0) {
            file.push((t!("大小", "Size"), human_bytes(v as f64)));
        }
        if self.st.dur > 0.0 {
            file.push((t!("位置", "Location"), format!("{} / {}", fmt_time(self.st.pos), fmt_time(self.st.dur))));
        }
        rows.push((t!("檔案", "File"), file));

        // 影像
        let mut video = Vec::new();
        if let Some(c) = s("video-codec") {
            video.push((t!("編碼", "Codec"), clip_text(&c, 60)));
        }
        if let (Some(w), Some(h)) = (i("video-params/w"), i("video-params/h")) {
            let disp = match (i("dwidth"), i("dheight")) {
                (Some(dw), Some(dh)) if (dw, dh) != (w, h) => tf!("(顯示 {dw}×{dh})", " (displayed {dw}×{dh})"),
                _ => String::new(),
            };
            video.push((t!("解析度", "Resolution"), format!("{w}×{h} {disp}")));
        }
        let fps = f("container-fps");
        let est = f("estimated-vf-fps");
        match (fps, est) {
            (Some(a), Some(b)) => video.push((t!("幀率", "Frame rate"), tf!("{a:.3}(實際 {b:.2})", "{a:.3} (actual {b:.2})"))),
            (Some(a), None) => video.push((t!("幀率", "Frame rate"), format!("{a:.3}"))),
            (None, Some(b)) => video.push((t!("幀率", "Frame rate"), tf!("實際 {b:.2}", "actual {b:.2}"))),
            _ => {}
        }
        if let Some(b) = f("video-bitrate").filter(|b| *b > 0.0) {
            video.push((t!("位元率", "Bitrate"), human_bits(b)));
        }
        // 硬體解碼時 pixelformat 是 GPU 表面的種類(d3d11 等),實際格式在 hw-pixelformat
        if let Some(pf) = s("video-params/hw-pixelformat").or_else(|| s("video-params/pixelformat")) {
            video.push((t!("像素格式", "Pixel format"), pf));
        }
        let gamma = s("video-params/gamma").unwrap_or_default();
        let prim = s("video-params/primaries").unwrap_or_default();
        if !gamma.is_empty() || !prim.is_empty() {
            let hdr = match gamma.as_str() {
                "pq" => "HDR10(PQ)",
                "hlg" => "HDR(HLG)",
                _ => "SDR",
            };
            video.push((t!("色彩", "Color"), format!("{hdr}  {prim} / {gamma}")));
            video.extend(self.video_opts_info(matches!(gamma.as_str(), "pq" | "hlg")));
        }
        let hw = s("hwdec-current").unwrap_or_else(|| "no".into());
        video.push((t!("解碼", "Decoding"), if hw == "no" { t!("軟體解碼", "Software decoding").to_string() } else { tf!("硬體({hw})", "hardware ({hw})") }));
        let drop = i("frame-drop-count").unwrap_or(0);
        let ddrop = i("decoder-frame-drop-count").unwrap_or(0);
        video.push((t!("掉幀", "Dropped frames"), tf!("輸出 {drop}  解碼 {ddrop}", "output {drop}  decoder {ddrop}")));
        if let Some(a) = f("avsync") {
            video.push((t!("影音同步", "A/V sync"), format!("{:+.1} ms", a * 1000.0)));
        }
        if video.len() > 2 {
            rows.push((t!("影像", "Video"), video));
        }

        // 聲音
        let mut audio = Vec::new();
        if let Some(c) = s("audio-codec") {
            audio.push((t!("編碼", "Codec"), clip_text(&c, 60)));
        }
        if let Some(sr) = i("audio-params/samplerate") {
            let ch = i("audio-params/channel-count").map(|c| tf!("  {c} 聲道", "  {c} ch")).unwrap_or_default();
            audio.push((t!("取樣", "Sample"), format!("{:.1} kHz{ch}", sr as f64 / 1000.0)));
        }
        if let Some(b) = f("audio-bitrate").filter(|b| *b > 0.0) {
            audio.push((t!("位元率", "Bitrate"), human_bits(b)));
        }
        if let Some(ao) = s("current-ao") {
            audio.push((t!("輸出", "Output"), ao));
        }
        let norm = match self.settings.audio_norm.as_str() {
            "youtube" => tf!("YouTube 標準音量(增益 {:+.1} dB)", "YouTube standard loudness (gain {:+.1} dB)", self.agc_gain),
            "night" => t!("夜間模式", "Night mode").to_string(),
            _ => t!("關閉", "Off").to_string(),
        };
        audio.push((t!("音量平衡", "Volume levelling"), norm));
        if audio.len() > 1 {
            rows.push((t!("聲音", "Audio"), audio));
        }

        // 字幕
        if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && t.selected) {
            let mut sub = vec![(t!("主字幕", "Main subtitle"), clip_text(&t.label(), 60))];
            if let Some(t2) = self.tracks.iter().find(|t2| t2.kind == "sub" && t2.id.to_string() == self.secondary_sid) {
                sub.push((t!("雙語原文", "Bilingual original"), clip_text(&t2.label(), 60)));
            }
            rows.push((t!("字幕", "Subtitles"), sub));
        }

        // 串流 / 快取
        if self.cur_path.as_deref().is_some_and(is_url_path) {
            let mut net = Vec::new();
            if let Some(d) = f("demuxer-cache-duration") {
                net.push((t!("已緩衝", "Buffered"), tf!("{d:.1} 秒", "{d:.1} s")));
            }
            if let Some(sp) = f("cache-speed") {
                net.push((t!("下載速度", "Download speed"), human_bits(sp * 8.0)));
            }
            if !net.is_empty() {
                rows.push((t!("串流", "Stream"), net));
            }
        }

        // 資源
        let mut res = Vec::new();
        let (cpu, mem) = process_usage();
        let now = Instant::now();
        if let (Some(c), Some((t0, c0))) = (cpu, self.info.cpu_prev) {
            let wall = now.duration_since(t0).as_secs_f64();
            let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
            if wall > 0.05 {
                self.info.cpu_pct = Some((c.saturating_sub(c0) as f64 / 1e7) / wall / cores * 100.0);
            }
        }
        if let Some(c) = cpu {
            self.info.cpu_prev = Some((now, c));
        }
        if let Some(p) = self.info.cpu_pct {
            res.push(("CPU", tf!("{p:.1}%(全部核心)", "{p:.1}% (all cores)")));
        }
        if let Some(b) = mem {
            res.push((t!("記憶體", "Memory"), human_bytes(b as f64)));
        }
        if !self.gl_renderer.is_empty() {
            res.push((t!("顯示卡", "GPU"), clip_text(&self.gl_renderer, 70)));
        }
        res.push((t!("介面更新", "UI updates"), tf!("{:.0} 次/秒", "{:.0} /s", self.info.ui_fps)));
        if let Some(d) = f("display-fps") {
            res.push((t!("螢幕更新率", "Display refresh rate"), format!("{d:.2} Hz")));
        }
        rows.push((t!("資源", "Resources"), res));

        self.info.rows = rows;
    }

    /// 每幀呼叫:顯示中就畫在影片左上角
    pub(crate) fn info_ui(&mut self, ctx: &egui::Context) {
        if !self.info.visible {
            return;
        }
        // 介面每秒更新次數
        self.info.frames += 1;
        let t0 = *self.info.fps_t0.get_or_insert_with(Instant::now);
        if t0.elapsed() >= Duration::from_secs(1) {
            self.info.ui_fps = self.info.frames as f64 / t0.elapsed().as_secs_f64();
            self.info.frames = 0;
            self.info.fps_t0 = Some(Instant::now());
        }
        if self.info.last.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
            self.info.last = Some(Instant::now());
            self.info_refresh();
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let at = self.vrect.min + Vec2::new(10.0, 10.0);
        egui::Area::new(Id::unique("info_overlay"))
            .order(Order::Foreground)
            .fixed_pos(at)
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_black_alpha(185))
                    .corner_radius(6.0)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width((self.vrect.width() - 40.0).clamp(220.0, 560.0));
                        ui.visuals_mut().override_text_color = Some(Color32::from_gray(230));
                        ui.label(RichText::new(t!("播放資訊(Tab 關閉)", "Playback info (Tab to close)")).strong().color(ACCENT));
                        for (title, items) in &self.info.rows {
                            ui.add_space(4.0);
                            ui.label(RichText::new(*title).strong());
                            egui::Grid::new(("info", *title)).num_columns(2).spacing(Vec2::new(12.0, 1.0)).show(ui, |ui| {
                                for (k, v) in items {
                                    ui.label(RichText::new(*k).color(Color32::from_gray(160)).size(12.5));
                                    ui.add(egui::Label::new(RichText::new(v).size(12.5)).truncate());
                                    ui.end_row();
                                }
                            });
                        }
                    });
            });
    }
}
