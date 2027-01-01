//! 截圖選項與片段匯出。
//! - 截圖:格式(PNG / JPG / WebP)、品質、是否包含字幕、存放資料夾
//! - 片段匯出:把 A-B 之間另存成 MP4(H.264 + AAC)或 GIF。用背景執行緒中的第二個 mpv 實例做編碼
//!   (mpv 的 encoding 模式:設定 `o` 之後輸出到檔案而不是螢幕),不影響正在播放的影片。
//!   只支援本機檔案;GIF 最長 30 秒、MP4 最長 10 分鐘。

use super::*;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Receiver};

pub const SHOT_FORMATS: [(&str, &str); 3] = [("png", "PNG(無損)"), ("jpg", "JPG"), ("webp", "WebP")];
pub const GIF_MAX_SECS: f64 = 30.0;
pub const MP4_MAX_SECS: f64 = 600.0;

fn explorer_exe() -> PathBuf {
    std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("explorer.exe")).unwrap_or_else(|| PathBuf::from(r"C:\Windows\explorer.exe"))
}

pub fn valid_shot_format(f: &str) -> bool {
    SHOT_FORMATS.iter().any(|(v, _)| *v == f)
}

/// 檔名裡不能用或不好用的字元換成底線
pub fn safe_stem(stem: &str) -> String {
    let s: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let s: String = s.chars().take(80).collect();
    if s.is_empty() {
        "screenshot".into()
    } else {
        s
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipFmt {
    Mp4,
    Gif,
}

impl ClipFmt {
    pub fn ext(self) -> &'static str {
        match self {
            ClipFmt::Mp4 => "mp4",
            ClipFmt::Gif => "gif",
        }
    }

    pub fn max_secs(self) -> f64 {
        match self {
            ClipFmt::Mp4 => MP4_MAX_SECS,
            ClipFmt::Gif => GIF_MAX_SECS,
        }
    }
}

/// 檢查片段範圍:回傳錯誤訊息
pub fn check_range(a: f64, b: f64, dur: f64, fmt: ClipFmt) -> Result<(), String> {
    if !a.is_finite() || !b.is_finite() || a < 0.0 {
        return Err(t!("起點或終點不正確", "Invalid start or end point").into());
    }
    if b - a < 0.5 {
        return Err(t!("片段至少要 0.5 秒", "The clip must be at least 0.5 s long").into());
    }
    if dur > 0.0 && a >= dur {
        return Err(t!("起點超過影片長度", "The start point is past the end of the video").into());
    }
    if b - a > fmt.max_secs() + 1e-6 {
        return Err(match fmt {
            ClipFmt::Gif => tf!("GIF 最長 {} 秒", "GIF clips can be at most {} s", GIF_MAX_SECS as u32),
            ClipFmt::Mp4 => tf!("MP4 最長 {} 分鐘", "MP4 clips can be at most {} min", (MP4_MAX_SECS / 60.0) as u32),
        });
    }
    Ok(())
}

/// encoder-list(JSON)→(能輸出 MP4, 能輸出 GIF)
pub fn encoders_available(list: &str) -> (bool, bool) {
    let has = |name: &str| list.contains(&format!("\"driver\":\"{name}\""));
    (has("libx264") && has("aac"), has("gif"))
}

/// 編碼用的 mpv 選項
pub fn encode_options(src_fmt: ClipFmt, out: &str, a: f64, b: f64, rotate: i64) -> Vec<(&'static str, String)> {
    let mut o: Vec<(&'static str, String)> = vec![
        ("config", "no".into()),
        ("terminal", "no".into()),
        ("idle", "no".into()),
        ("keep-open", "no".into()),
        ("resume-playback", "no".into()),
        ("load-scripts", "no".into()),
        ("ytdl", "no".into()),
        ("sub-auto", "no".into()),
        ("audio-file-auto", "no".into()),
        ("cover-art-auto", "no".into()),
        ("hwdec", "no".into()),
        ("sid", "no".into()),
        ("o", out.into()),
        ("start", format!("{a:.3}")),
        ("end", format!("{b:.3}")),
    ];
    if rotate.rem_euclid(360) != 0 {
        o.push(("video-rotate", rotate.rem_euclid(360).to_string()));
    }
    match src_fmt {
        ClipFmt::Mp4 => {
            o.push(("of", "mp4".into()));
            o.push(("ovc", "libx264".into()));
            o.push(("ovcopts", "crf=20,preset=veryfast,pix_fmt=yuv420p".into()));
            o.push(("oac", "aac".into()));
            o.push(("oacopts", "b=192k".into()));
            // 片段開頭也要能直接播放
            o.push(("ofopts", "movflags=+faststart".into()));
        }
        ClipFmt::Gif => {
            o.push(("of", "gif".into()));
            o.push(("ovc", "gif".into()));
            o.push(("aid", "no".into()));
            o.push((
                "vf",
                "lavfi=[fps=15,scale=480:-2:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4]".into(),
            ));
        }
    }
    o
}

struct Job {
    out: PathBuf,
    /// 進度 0..1(f64 的位元)
    progress: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    done: Receiver<Result<(), String>>,
}

pub struct ExportState {
    pub open: bool,
    pub fmt: ClipFmt,
    pub a: f64,
    pub b: f64,
    /// (MP4, GIF) 編碼器是否可用;None = 還沒檢查
    pub encoders: Option<(bool, bool)>,
    pub status: String,
    /// 上次匯出成功的檔案(「在資料夾中顯示」)
    last_out: Option<PathBuf>,
    job: Option<Job>,
}

impl ExportState {
    pub(crate) fn running(&self) -> bool {
        self.job.is_some()
    }
}

impl Default for ExportState {
    fn default() -> Self {
        Self { open: false, fmt: ClipFmt::Mp4, a: 0.0, b: 10.0, encoders: None, status: String::new(), last_out: None, job: None }
    }
}

fn encode_worker(api: Arc<mpv::Api>, opts: Vec<(&'static str, String)>, src: String, a: f64, b: f64, progress: Arc<AtomicU64>, cancel: Arc<AtomicBool>) -> Result<(), String> {
    let m = Mpv::new(api)?;
    for (k, v) in &opts {
        m.option(k, v);
    }
    if let Ok(f) = std::env::var("SP_DEBUG_EXPORT_LOG") {
        m.option("log-file", &f);
        m.option("msg-level", "all=v");
    }
    m.initialize()?;
    m.command(&["loadfile", &src])?;
    let len = (b - a).max(0.001);
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = m.command(&["stop"]);
            return Err(t!("已取消", "Cancelled").into());
        }
        let Some(ev) = m.wait_event(0.2) else { continue };
        match ev.event_id {
            mpv::EV_SHUTDOWN => return Err(t!("編碼中斷", "Encoding interrupted").into()),
            mpv::EV_END_FILE => {
                if !ev.data.is_null() {
                    let ef = unsafe { &*(ev.data as *const mpv::EventEndFile) };
                    if ef.reason == mpv::END_REASON_ERROR {
                        return Err(tf!("編碼失敗:{}", "Encoding failed: {}", m.err_str(ef.error)));
                    }
                }
                progress.store(1.0f64.to_bits(), Ordering::Release);
                return Ok(());
            }
            _ => {}
        }
        if let Some(p) = m.get_f64("time-pos").filter(|p| p.is_finite()) {
            progress.store(((p - a) / len).clamp(0.0, 1.0).to_bits(), Ordering::Release);
        }
    }
    // m 在這裡 drop:terminate_destroy 會把檔案收尾寫完
}

impl App {
    fn shot_dir(&self) -> PathBuf {
        let d = self.settings.shot_dir.trim();
        if d.is_empty() {
            pictures_dir()
        } else {
            PathBuf::from(d)
        }
    }

    fn cur_stem(&self) -> String {
        safe_stem(&self.cur_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    }

    pub(crate) fn screenshot(&mut self) {
        if !self.st.loaded {
            return;
        }
        let dir = self.shot_dir();
        let _ = std::fs::create_dir_all(&dir);
        let fmt = if valid_shot_format(&self.settings.shot_format) { self.settings.shot_format.clone() } else { "png".into() };
        let q = self.settings.shot_quality.clamp(1, 100).to_string();
        self.mpv.set_str("screenshot-jpeg-quality", &q);
        self.mpv.set_str("screenshot-webp-quality", &q);
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 100000).unwrap_or(0);
        let name = format!("{}_{}_{}.{}", self.cur_stem(), fmt_time(self.st.pos).replace(':', "-"), ms, fmt);
        let path = dir.join(name);
        let mode = if self.settings.shot_subs { "subtitles" } else { "video" };
        match self.mpv.command(&["screenshot-to-file", &path.to_string_lossy(), mode]) {
            Ok(()) => self.osd(tf!("已儲存截圖: {}", "Screenshot saved: {}", path.display())),
            Err(e) => self.osd(tf!("截圖失敗: {e}", "Screenshot failed: {e}")),
        }
    }

    /// 「設定 → 畫面」裡的截圖選項
    pub(crate) fn screenshot_settings_ui(&mut self, ui: &mut egui::Ui) {
        use crate::settingswin::toggle_row;
        use crate::ui_kit::{segmented, setting_row};
        let def = Settings::default();
        let mut changed = false;
        let mut idx = SHOT_FORMATS.iter().position(|(v, _)| *v == self.settings.shot_format).unwrap_or(0);
        if setting_row(ui, t!("截圖格式", "Screenshot format"), t!("按 S 截圖;Ctrl+C 複製畫面到剪貼簿", "Press S for a screenshot; Ctrl+C copies the frame"), self.settings.shot_format != def.shot_format, |ui| {
            if segmented(ui, "seg_shot_fmt", &mut idx, &[(0, t!("PNG(無損)", "PNG (lossless)")), (1, SHOT_FORMATS[1].1), (2, SHOT_FORMATS[2].1)]) {
                self.settings.shot_format = SHOT_FORMATS[idx].0.into();
                changed = true;
            }
        }) {
            self.settings.shot_format = def.shot_format.clone();
            changed = true;
        }
        ui.separator();
        if self.settings.shot_format != "png" {
            if setting_row(ui, t!("截圖品質", "Screenshot quality"), "", self.settings.shot_quality != def.shot_quality, |ui| {
                changed |= ui.add(egui::Slider::new(&mut self.settings.shot_quality, 50..=100)).changed();
            }) {
                self.settings.shot_quality = def.shot_quality;
                changed = true;
            }
            ui.separator();
        }
        changed |= toggle_row(ui, t!("截圖包含字幕", "Include subtitles"), t!("也畫上目前顯示的字幕", "Also draws the subtitles currently shown"), &mut self.settings.shot_subs, def.shot_subs);
        ui.separator();
        let dir = self.shot_dir();
        ui.horizontal_wrapped(|ui| {
            ui.label(t!("存放位置", "Save to"));
            ui.label(RichText::new(dir.display().to_string()).weak());
        });
        ui.horizontal(|ui| {
            #[cfg(windows)]
            if ui.button(t!("選擇資料夾…", "Choose folder…")).clicked() {
                if let Some(d) = rfd::FileDialog::new().set_directory(&dir).pick_folder() {
                    self.settings.shot_dir = d.to_string_lossy().into_owned();
                    changed = true;
                }
            }
            if !self.settings.shot_dir.is_empty() && ui.button(t!("改回預設", "Reset to default")).clicked() {
                self.settings.shot_dir.clear();
                changed = true;
            }
            if ui.button(t!("開啟資料夾", "Open folder")).clicked() {
                let ds = dir.to_string_lossy();
                if dir.is_absolute() && !crate::m3u::is_unc_path(&ds) && !crate::playlist::looks_like_scheme(&ds) {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new(explorer_exe()).arg(&dir).spawn();
                }
            }
        });
        if changed {
            self.settings.save();
        }
    }

    // -----------------------------------------------------------------------
    // 片段匯出
    // -----------------------------------------------------------------------

    pub(crate) fn open_export(&mut self) {
        if !self.st.loaded {
            self.osd(t!("請先開啟影片", "Open a video first"));
            return;
        }
        if self.export.job.is_none() {
            let (a, b) = match self.ab {
                (Some(a), Some(b)) => (a, b),
                (Some(a), None) => (a, a + 10.0),
                _ => (self.st.pos, self.st.pos + 10.0),
            };
            let dur = self.st.dur;
            self.export.a = a.max(0.0);
            self.export.b = if dur > 0.0 { b.min(dur) } else { b };
            self.export.status.clear();
        }
        if self.export.encoders.is_none() {
            self.export.encoders = Some(encoders_available(&self.mpv.get_string("encoder-list").unwrap_or_default()));
        }
        if let Some((mp4, gif)) = self.export.encoders {
            if !mp4 && gif {
                self.export.fmt = ClipFmt::Gif;
            }
        }
        self.export.open = true;
    }

    fn export_source(&self) -> Option<PathBuf> {
        self.cur_path.clone().filter(|p| !is_url_path(p))
    }

    /// 開始匯出到 out(已確認範圍)
    pub(crate) fn start_export(&mut self, out: PathBuf) {
        let Some(src) = self.export_source() else {
            self.export.status = t!("只能匯出本機檔案", "Only local files can be exported").into();
            return;
        };
        let (a, b, fmt) = (self.export.a, self.export.b, self.export.fmt);
        if let Err(e) = check_range(a, b, self.st.dur, fmt) {
            self.export.status = e;
            return;
        }
        let rotate = self.mpv.get_i64("video-rotate").unwrap_or(0);
        let opts = encode_options(fmt, &out.to_string_lossy(), a, b, rotate);
        let progress = Arc::new(AtomicU64::new(0f64.to_bits()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let api = self.mpv.api.clone();
        let (p2, c2) = (progress.clone(), cancel.clone());
        let src = src.to_string_lossy().into_owned();
        let spawned = std::thread::Builder::new().name("export".into()).spawn(move || {
            let r = encode_worker(api, opts, src, a, b, p2, c2);
            let _ = tx.send(r);
        });
        if spawned.is_err() {
            self.export.status = t!("無法開始匯出", "Couldn't start the export").into();
            return;
        }
        self.export.status = t!("匯出中…", "Exporting…").into();
        self.export.last_out = None;
        self.export.job = Some(Job { out, progress, cancel, done: rx });
    }

    fn export_dialog(&mut self) {
        let Some(src) = self.export_source() else { return };
        let fmt = self.export.fmt;
        let name = format!("{}_{}-{}.{}", self.cur_stem(), fmt_time(self.export.a).replace(':', "-"), fmt_time(self.export.b).replace(':', "-"), fmt.ext());
        #[cfg(windows)]
        {
            let dir = src.parent().map(Path::to_path_buf).unwrap_or_else(|| self.shot_dir());
            let label = if fmt == ClipFmt::Mp4 { t!("MP4 影片", "MP4 video") } else { t!("GIF 動畫", "GIF animation") };
            if let Some(mut f) = rfd::FileDialog::new().add_filter(label, &[fmt.ext()]).set_directory(dir).set_file_name(name).save_file() {
                if f.extension().map(|e| !e.eq_ignore_ascii_case(fmt.ext())).unwrap_or(true) {
                    f.set_extension(fmt.ext());
                }
                if f == src {
                    self.export.status = t!("不能覆蓋正在播放的檔案", "Can't overwrite the file that's playing").into();
                    return;
                }
                self.start_export(f);
            }
        }
        #[cfg(not(windows))]
        let _ = (src, name);
    }

    pub(crate) fn export_cancel(&mut self) {
        if let Some(j) = self.export.job.as_ref() {
            j.cancel.store(true, Ordering::Release);
        }
    }

    /// 每幀檢查背景匯出是否完成
    fn export_poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.export.job.as_ref() else { return };
        match job.done.try_recv() {
            Ok(r) => {
                let job = self.export.job.take().unwrap();
                match r {
                    Ok(()) => {
                        let size = std::fs::metadata(&job.out).map(|m| m.len()).unwrap_or(0);
                        if size == 0 {
                            let _ = std::fs::remove_file(&job.out);
                            self.export.status = t!("匯出失敗:沒有產生檔案", "Export failed: no file was produced").into();
                        } else {
                            let name = job.out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            self.export.status = tf!("已匯出:{name}({:.1} MB)", "Exported: {name} ({:.1} MB)", size as f64 / 1048576.0);
                            self.export.last_out = Some(job.out.clone());
                            self.osd(t!("片段匯出完成", "Clip export finished"));
                        }
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&job.out);
                        self.export.status = e;
                    }
                }
                if std::env::var_os("SP_DEBUG_NAV").is_some() {
                    eprintln!("export: {}", self.export.status);
                }
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.export.job = None;
                self.export.status = t!("匯出中斷", "Export interrupted").into();
            }
        }
    }

    pub(crate) fn export_window(&mut self, ctx: &egui::Context) {
        self.export_poll(ctx);
        if !self.export.open {
            return;
        }
        let mut open = true;
        let (mp4_ok, gif_ok) = self.export.encoders.unwrap_or((false, false));
        let dur = self.st.dur;
        let local = self.export_source().is_some();
        let mut act: Option<&str> = None;
        crate::ui_kit::dialog(
            ctx,
            t!("匯出片段", "Export clip"),
            &mut open,
            400.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
                let pal = crate::theme::palette(ui);
                let busy = self.export.job.is_some();
                if !local {
                    ui.label(RichText::new(t!("只能匯出本機檔案(網路串流不支援)", "Only local files can be exported (network streams aren't supported)")).color(pal.warning));
                }
                if !mp4_ok && !gif_ok {
                    ui.label(RichText::new(t!("這個 libmpv 沒有內建需要的編碼器", "This libmpv doesn't include the required encoders")).color(pal.warning));
                }
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(t!("格式", "Format"));
                        if mp4_ok {
                            ui.radio_value(&mut self.export.fmt, ClipFmt::Mp4, "MP4(H.264 + AAC)");
                        }
                        if gif_ok {
                            ui.radio_value(&mut self.export.fmt, ClipFmt::Gif, t!("GIF(寬 480、15 fps、無聲)", "GIF (480 wide, 15 fps, no sound)"));
                        }
                    });
                    let max = if dur > 0.0 { dur } else { f64::MAX };
                    for (label, i) in [(t!("起點", "Start"), 0), (t!("終點", "End"), 1)] {
                        ui.horizontal(|ui| {
                            ui.label(label);
                            let v = if i == 0 { &mut self.export.a } else { &mut self.export.b };
                            ui.add(egui::DragValue::new(v).range(0.0..=max).speed(0.1).max_decimals(2).custom_formatter(|n, _| fmt_time(n)).custom_parser(parse_time));
                            if ui.button(t!("設為目前位置", "Set to current position")).clicked() {
                                *v = self.st.pos;
                            }
                        });
                    }
                    if self.ab.0.is_some() && self.ab.1.is_some() && ui.button(t!("使用 A-B 循環的範圍", "Use the A-B loop range")).clicked() {
                        self.export.a = self.ab.0.unwrap_or(0.0);
                        self.export.b = self.ab.1.unwrap_or(0.0);
                    }
                });
                let len = self.export.b - self.export.a;
                let check = check_range(self.export.a, self.export.b, dur, self.export.fmt);
                ui.label(RichText::new(tf!("長度 {}", "Length {}", fmt_time(len.max(0.0)))).weak());
                if let Err(e) = &check {
                    ui.label(RichText::new(e).color(pal.warning));
                }
                ui.separator();
                if let Some(job) = self.export.job.as_ref() {
                    let p = f64::from_bits(job.progress.load(Ordering::Acquire)) as f32;
                    ui.add(egui::ProgressBar::new(p).show_percentage());
                    if crate::ui_kit::secondary_button(ui, t!("取消", "Cancel")).clicked() {
                        act = Some("cancel");
                    }
                } else {
                    let can = local && check.is_ok() && (mp4_ok || gif_ok);
                    if ui.add_enabled_ui(can, |ui| crate::ui_kit::primary_button(ui, t!("匯出…", "Export…"))).inner.clicked() {
                        act = Some("export");
                    }
                }
                if !self.export.status.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&self.export.status).small());
                        if let Some(f) = self.export.last_out.as_ref() {
                            if ui.small_button(t!("在資料夾中顯示", "Show in folder")).clicked() {
                                let mut arg = std::ffi::OsString::from("/select,");
                                arg.push(f.as_os_str());
                                let _ = std::process::Command::new(explorer_exe()).arg(arg).spawn();
                            }
                        }
                    });
                }
            });
        if !open {
            self.export.open = false;
        }
        match act {
            Some("export") => self.export_dialog(),
            Some("cancel") => self.export_cancel(),
            _ => {}
        }
    }
}

/// 「1:23」「1:02:03」「83.5」→ 秒
fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let mut total = 0.0;
    for part in s.split(':') {
        let v: f64 = part.trim().parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_limits() {
        assert!(check_range(10.0, 20.0, 100.0, ClipFmt::Gif).is_ok());
        assert!(check_range(10.0, 41.0, 100.0, ClipFmt::Gif).is_err());
        assert!(check_range(10.0, 41.0, 100.0, ClipFmt::Mp4).is_ok());
        assert!(check_range(0.0, 601.0, 1000.0, ClipFmt::Mp4).is_err());
        assert!(check_range(20.0, 10.0, 100.0, ClipFmt::Mp4).is_err());
        assert!(check_range(120.0, 130.0, 100.0, ClipFmt::Mp4).is_err());
        assert!(check_range(f64::NAN, 1.0, 100.0, ClipFmt::Mp4).is_err());
    }

    #[test]
    fn encoder_detection() {
        let l = r#"[{"driver":"libx264","codec":"h264"},{"driver":"aac","codec":"aac"},{"driver":"gif","codec":"gif"}]"#;
        assert_eq!(encoders_available(l), (true, true));
        assert_eq!(encoders_available(r#"[{"driver":"gif"}]"#), (false, true));
        assert_eq!(encoders_available(""), (false, false));
    }

    #[test]
    fn options() {
        let o = encode_options(ClipFmt::Gif, "x.gif", 1.0, 3.5, 90);
        let get = |k: &str| o.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("of").as_deref(), Some("gif"));
        assert_eq!(get("aid").as_deref(), Some("no"));
        assert_eq!(get("start").as_deref(), Some("1.000"));
        assert_eq!(get("end").as_deref(), Some("3.500"));
        assert_eq!(get("video-rotate").as_deref(), Some("90"));
        let o = encode_options(ClipFmt::Mp4, "x.mp4", 0.0, 1.0, 360);
        assert!(!o.iter().any(|(n, _)| *n == "video-rotate"));
        assert!(o.iter().any(|(n, v)| *n == "ovc" && v == "libx264"));
    }

    #[test]
    fn time_parse_and_names() {
        assert_eq!(parse_time("1:23"), Some(83.0));
        assert_eq!(parse_time("1:02:03.5"), Some(3723.5));
        assert_eq!(parse_time("12.5"), Some(12.5));
        assert_eq!(parse_time("a:1"), None);
        assert_eq!(safe_stem("我的 影片 (1)"), "我的_影片__1_");
        assert_eq!(safe_stem(""), "screenshot");
        assert!(valid_shot_format("webp") && !valid_shot_format("bmp"));
    }
}
