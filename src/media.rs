//! 系統整合:媒體鍵(視窗訊息)、系統媒體控制(SMTC)。
//! 每幀在 `logic` 呼叫 `media_tick`:取出掛鉤與 SMTC 的事件,並把播放狀態同步給系統。

use super::*;
use crate::smtc::{Smtc, SmtcEvent, Status, Thumbnail};
use crate::taskbar::{Progress, Taskbar};
use crate::winhook::{HookMsg, MediaCmd};
use std::sync::mpsc;

/// 同一個媒體指令從兩個來源(SMTC 與視窗訊息)進來時,這段時間內只處理一次
const DEDUPE: Duration = Duration::from_millis(400);
/// 時間軸沒有跳動時,多久同步一次
const TIMELINE_EVERY: Duration = Duration::from_secs(5);

pub struct MediaState {
    hooked: bool,
    smtc: Option<Smtc>,
    smtc_failed: bool,
    tx: mpsc::Sender<SmtcEvent>,
    rx: mpsc::Receiver<SmtcEvent>,
    last_cmd: Option<(MediaCmd, Instant)>,
    status: Option<Status>,
    nav: Option<(bool, bool)>,
    meta_key: String,
    meta: (String, String),
    /// 上次同步的時間軸:何時、位置、長度、是否暫停
    timeline: Option<(Instant, f64, f64, bool)>,
    /// 等待中的縮圖(影片中的秒數)、上次要求的時間、已要求次數
    thumb_secs: Option<f64>,
    thumb_asked: Option<Instant>,
    thumb_tries: u8,
    /// 背景 PNG 編碼的代號與結果通道(換檔 / 重設時遞增,丟棄過時結果)
    thumb_gen: u64,
    thumb_tx: mpsc::Sender<(u64, usize, usize, Vec<u8>)>,
    thumb_rx: mpsc::Receiver<(u64, usize, usize, Vec<u8>)>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    taskbar: Option<Taskbar>,
    taskbar_failed: bool,
}

impl Default for MediaState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let (thumb_tx, thumb_rx) = mpsc::channel();
        Self {
            hooked: false,
            smtc: None,
            smtc_failed: false,
            tx,
            rx,
            last_cmd: None,
            status: None,
            nav: None,
            meta_key: String::new(),
            meta: Default::default(),
            timeline: None,
            thumb_secs: None,
            thumb_asked: None,
            thumb_tries: 0,
            thumb_gen: 0,
            thumb_tx,
            thumb_rx,
            wake: None,
            taskbar: None,
            taskbar_failed: false,
        }
    }
}

impl MediaState {
    fn reset_sync(&mut self) {
        self.status = None;
        self.nav = None;
        self.meta_key.clear();
        self.timeline = None;
        self.thumb_secs = None;
        self.thumb_gen = self.thumb_gen.wrapping_add(1);
    }
}

/// 媒體面板的副標題:網站名稱或資料夾名稱
pub(crate) fn media_subtitle(path: &Path) -> String {
    if is_url_path(path) {
        let s = path.to_string_lossy();
        return match crate::sites::site_of(&s) {
            Some(site) => site.name.into(),
            None => crate::sites::host_of(&s).unwrap_or_default().trim_start_matches("www.").to_string(),
        };
    }
    path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl App {
    pub(crate) fn media_tick(&mut self, ctx: &egui::Context) {
        if !self.media.hooked && self.hwnd != 0 {
            self.media.hooked = winhook::install(self.hwnd, ctx);
            dbg_t(&format!("winhook installed: {}", self.media.hooked));
        }
        if self.media.hooked && self.media.taskbar.is_none() && !self.media.taskbar_failed {
            match Taskbar::new(self.hwnd) {
                Ok(t) => self.media.taskbar = Some(t),
                Err(e) => {
                    dbg_t(&format!("taskbar: unavailable: {e}"));
                    self.media.taskbar_failed = true;
                }
            }
        }
        for m in winhook::drain() {
            match m {
                HookMsg::Media(cmd) => self.media_cmd(cmd, "appcommand"),
                HookMsg::ThumbButton(id) => match id {
                    crate::taskbar::BTN_PREV => self.media_cmd(MediaCmd::Prev, "taskbar"),
                    crate::taskbar::BTN_PLAY => self.media_cmd(MediaCmd::PlayPause, "taskbar"),
                    crate::taskbar::BTN_NEXT => self.media_cmd(MediaCmd::Next, "taskbar"),
                    _ => {}
                },
                HookMsg::TaskbarCreated => {
                    dbg_t("taskbar: button (re)created");
                    if let Some(t) = self.media.taskbar.as_mut() {
                        t.recreated();
                    }
                }
            }
        }
        self.taskbar_sync();

        // SMTC 的建立 / 關閉
        let want = self.settings.media_controls && self.hwnd != 0;
        if want && self.media.smtc.is_none() && !self.media.smtc_failed {
            let c = ctx.clone();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
            match Smtc::new(self.hwnd, self.media.tx.clone(), wake.clone()) {
                Ok(s) => {
                    dbg_t("smtc: ready");
                    self.media.smtc = Some(s);
                    self.media.wake = Some(wake);
                    self.media.reset_sync();
                }
                Err(e) => {
                    dbg_t(&format!("smtc: unavailable: {e}"));
                    self.media.smtc_failed = true;
                }
            }
        } else if !want && self.media.smtc.is_some() {
            self.media.smtc = None;
            self.media.reset_sync();
        }
        while let Ok(ev) = self.media.rx.try_recv() {
            match ev {
                SmtcEvent::Cmd(cmd) => self.media_cmd(cmd, "smtc"),
                SmtcEvent::Seek(secs) => {
                    self.seek_abs(secs.min(self.st.dur.max(0.0)), true);
                    self.media.timeline = None;
                }
            }
        }
        if self.media.smtc.is_some() {
            self.smtc_sync();
        }
        while let Ok((g, w, h, png)) = self.media.thumb_rx.try_recv() {
            if g == self.media.thumb_gen {
                if let Some(smtc) = self.media.smtc.as_ref() {
                    dbg_t(&format!("smtc: thumbnail {w}x{h} ({} bytes)", png.len()));
                    smtc.set_meta(&self.media.meta.0, &self.media.meta.1, Thumbnail::Png(&png));
                }
            }
        }
    }

    /// 媒體鍵 / 媒體面板的按鈕
    pub(crate) fn media_cmd(&mut self, cmd: MediaCmd, source: &str) {
        let now = Instant::now();
        if matches!(self.media.last_cmd, Some((c, t)) if c == cmd && now.duration_since(t) < DEDUPE) {
            dbg_t(&format!("media cmd {cmd:?} from {source}: duplicate, ignored"));
            return;
        }
        self.media.last_cmd = Some((cmd, now));
        dbg_t(&format!("media cmd {cmd:?} from {source}"));
        match cmd {
            MediaCmd::PlayPause => {
                if self.st.loaded {
                    self.toggle_pause();
                }
            }
            MediaCmd::Play => {
                if self.st.loaded && self.st.paused {
                    self.toggle_pause();
                }
            }
            MediaCmd::Pause | MediaCmd::Stop => {
                if self.st.loaded && !self.st.paused {
                    self.toggle_pause();
                }
            }
            MediaCmd::Next => self.next_file(),
            MediaCmd::Prev => self.prev_file(),
        }
    }

    /// 上一個 / 下一個能不能按(和「上一個」的行為一致:播放超過 3 秒時是回到開頭)
    fn nav_enabled(&self) -> (bool, bool) {
        (!self.playlist.is_empty() && (self.idx > 0 || self.st.pos > 3.0), self.next_index().is_some())
    }

    fn taskbar_sync(&mut self) {
        let nav = self.nav_enabled();
        let playing = self.st.loaded && !self.st.paused;
        let progress = if !self.settings.taskbar_progress || self.cur_path.is_none() {
            Progress::None
        } else if self.error.is_some() {
            Progress::Error
        } else if !self.st.loaded || self.st.buffering {
            Progress::Indeterminate
        } else if self.st.dur <= 0.0 {
            Progress::None // 直播:沒有長度
        } else if self.st.paused {
            Progress::Paused
        } else {
            Progress::Normal
        };
        let frac = if self.st.dur > 0.0 { self.st.pos / self.st.dur } else { 0.0 };
        if let Some(t) = self.media.taskbar.as_mut() {
            t.update_buttons(playing, nav.0, nav.1);
            t.set_progress(progress, if self.error.is_some() { 1.0 } else { frac });
        }
    }

    fn smtc_sync(&mut self) {
        let Some(smtc) = self.media.smtc.as_ref() else { return };
        let status = match (&self.cur_path, self.st.loaded, self.st.paused) {
            (None, _, _) => Status::Closed,
            (Some(_), true, false) => Status::Playing,
            (Some(_), true, true) => Status::Paused,
            // 載入中:維持原狀態,避免面板閃爍
            (Some(_), false, _) => self.media.status.unwrap_or(Status::Paused),
        };
        if self.media.status != Some(status) {
            smtc.set_status(status);
            self.media.status = Some(status);
            self.media.timeline = None;
        }
        let nav = self.nav_enabled();
        if self.media.nav != Some(nav) {
            smtc.set_nav(nav.0, nav.1);
            self.media.nav = Some(nav);
        }

        // 標題 / 副標題 / 縮圖(換檔或標題改變時)
        if let Some(path) = self.cur_path.clone() {
            let title = if self.st.title.is_empty() {
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
            } else {
                self.st.title.clone()
            };
            let key = format!("{}\n{}", path.display(), title);
            if key != self.media.meta_key {
                let sub = media_subtitle(&path);
                let yt_thumb = match crate::sponsor::target(&path) {
                    Some(crate::sponsor::Target::Yt(id)) => Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                    _ => None,
                };
                let same_file = self.media.meta_key.split('\n').next() == Some(&path.display().to_string());
                match &yt_thumb {
                    Some(u) => smtc.set_meta(&title, &sub, Thumbnail::Url(u)),
                    None => smtc.set_meta(&title, &sub, Thumbnail::None),
                }
                if !same_file {
                    // 本機檔案與其他串流:用縮圖執行緒取一張畫面(長度知道後才要求)
                    self.media.thumb_secs = None;
                    self.media.thumb_tries = if yt_thumb.is_some() { u8::MAX } else { 0 };
                    self.media.thumb_gen = self.media.thumb_gen.wrapping_add(1);
                }
                self.media.meta = (title, sub);
                self.media.meta_key = key;
            }
            if self.media.thumb_tries < 3 && self.st.loaded && self.st.dur > 0.0 {
                let due = self.media.thumb_asked.map(|t| t.elapsed() > Duration::from_secs(4)).unwrap_or(true);
                if self.media.thumb_secs.is_none() || due {
                    let secs = (self.st.dur * 0.1).clamp(0.0, 120.0).floor();
                    self.media.thumb_secs = Some(secs);
                    self.media.thumb_asked = Some(Instant::now());
                    self.media.thumb_tries += 1;
                    self.thumbs.request(secs);
                }
            }
        }

        // 時間軸:狀態改變、長度改變、跳轉(位置和推算的不同)時立即同步,否則每 5 秒
        if self.st.loaded && self.st.dur > 0.0 {
            let need = match self.media.timeline {
                None => true,
                Some((at, pos, dur, paused)) => {
                    let expect = if paused { pos } else { pos + at.elapsed().as_secs_f64() * self.st.speed };
                    (dur - self.st.dur).abs() > 0.5
                        || paused != self.st.paused
                        || (expect - self.st.pos).abs() > 1.5
                        || at.elapsed() >= TIMELINE_EVERY
                }
            };
            if need {
                smtc.set_timeline(self.st.pos, self.st.dur);
                self.media.timeline = Some((Instant::now(), self.st.pos, self.st.dur, self.st.paused));
            }
        }
    }

    /// 縮圖執行緒送來的畫面:是 SMTC 要的那一張就交給背景執行緒壓成 PNG 再送給媒體面板
    pub(crate) fn media_on_thumb(&mut self, t: &thumb::Thumb) {
        let Some(want) = self.media.thumb_secs else { return };
        if (t.secs - want).abs() > 0.05 || self.media.thumb_tries == u8::MAX {
            return;
        }
        self.media.thumb_tries = u8::MAX; // 完成
        if self.media.smtc.is_none() {
            return;
        }
        let (g, w, h, rgba) = (self.media.thumb_gen, t.w, t.h, t.rgba.clone());
        let tx = self.media.thumb_tx.clone();
        let wake = self.media.wake.clone();
        let _ = std::thread::Builder::new().name("smtc-png".into()).spawn(move || {
            if let Some(png) = crate::png::encode_rgba(w, h, &rgba) {
                if tx.send((g, w, h, png)).is_ok() {
                    if let Some(wake) = wake {
                        wake();
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles() {
        assert_eq!(media_subtitle(Path::new("https://www.youtube.com/watch?v=abc")), "YouTube");
        assert_eq!(media_subtitle(Path::new("https://youtu.be/abc")), "YouTube");
        assert_eq!(media_subtitle(Path::new("https://m.bilibili.com/video/BV1")), "Bilibili");
        assert_eq!(media_subtitle(Path::new("https://user@cdn.example.com:8080/a.mp4")), "cdn.example.com");
        assert_eq!(media_subtitle(Path::new("https://www.twitch.tv/videos/1")), "Twitch");
        assert_eq!(media_subtitle(Path::new("https://nico.ms/sm9")), "Niconico");
        assert_eq!(media_subtitle(Path::new("/movies/Series A/ep1.mkv")), "Series A");
    }
}
