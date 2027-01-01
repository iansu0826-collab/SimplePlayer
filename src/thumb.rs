//! 進度條縮圖預覽:背景執行緒中的第二個 mpv 實例(無視窗、無音訊),
//! 用關鍵影格 seek 加 `screenshot-raw` 取得縮圖。只處理最新請求。

use crate::mpv::{self, Api, Mpv};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

/// 縮圖預覽在畫面上的基準顯示寬度(點);實際點陣圖寬度依像素密度決定,見 `hires::thumb_px`
pub const THUMB_W: i32 = 200;
/// 來源影片高度達到這個值才嘗試硬解(複製回系統記憶體的安全模式,失敗自動回軟解)
const HW_MIN_HEIGHT: i64 = 1440;
const IDLE_RELEASE: Duration = Duration::from_secs(20);

/// 要產生縮圖的來源:本機檔案,或網路串流已經解析好的串流網址(edl://… 等)加上 loadfile 的 per-file 選項
/// (存取參照、user-agent、Referer 等;和主播放器用的一樣,串流伺服器才會接受)
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: String,
    pub opts: String,
}

impl Source {
    pub fn file(p: &std::path::Path) -> Self {
        Self { path: p.to_string_lossy().into_owned(), opts: String::new() }
    }

    fn is_stream(&self) -> bool {
        !self.opts.is_empty()
    }
}

pub enum Cmd {
    SetSource(Option<Source>),
    Request(f64),
    /// 縮圖點陣圖寬度(像素)改變:丟掉目前的解碼器,下次請求以新寬度重建
    SetWidth(i32),
    Quit,
}

pub struct Thumb {
    /// 請求時的時間點(秒,已 bucket 化),方便 UI 當 cache key
    pub secs: f64,
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

pub struct ThumbWorker {
    tx: Sender<Cmd>,
    pub rx: Receiver<Thumb>,
    join: Option<std::thread::JoinHandle<()>>,
    width: i32,
    quit: Arc<AtomicBool>,
}

impl ThumbWorker {
    pub fn spawn(api: Arc<Api>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (res_tx, rx) = mpsc::channel::<Thumb>();
        let quit = Arc::new(AtomicBool::new(false));
        let quit_w = quit.clone();
        let join = std::thread::Builder::new()
            .name("thumb".into())
            .spawn(move || worker(api, cmd_rx, res_tx, wake, quit_w))
            .ok();
        Self { tx, rx, join, width: THUMB_W, quit }
    }

    pub fn set_source(&self, p: Option<Source>) {
        let _ = self.tx.send(Cmd::SetSource(p));
    }

    /// 設定縮圖點陣圖寬度;有變動回傳 true(呼叫端應清掉舊縮圖快取)
    pub fn ensure_width(&mut self, w: i32) -> bool {
        let w = w.clamp(160, 640);
        if w == self.width {
            return false;
        }
        self.width = w;
        let _ = self.tx.send(Cmd::SetWidth(w));
        true
    }

    pub fn request(&self, secs: f64) {
        let _ = self.tx.send(Cmd::Request(secs));
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Quit);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn make_mpv(api: &Arc<Api>, width: i32) -> Option<Mpv> {
    let m = Mpv::new(api.clone()).ok()?;
    let vf = format!("scale={}:-2", width);
    for (k, v) in [
        ("config", "no"),
        ("terminal", "no"),
        ("vo", "null"),
        ("ao", "null"),
        ("aid", "no"),
        ("sid", "no"),
        ("pause", "yes"),
        ("keep-open", "yes"),
        ("hr-seek", "no"),
        ("cache", "no"),
        ("demuxer-max-bytes", "8MiB"),
        ("demuxer-max-back-bytes", "1MiB"),
        ("demuxer-readahead-secs", "1"),
        ("vd-lavc-fast", "yes"),
        ("vd-lavc-skiploopfilter", "all"),
        ("vd-lavc-threads", "2"),
        ("hwdec", "no"),
        ("vf", vf.as_str()),
        ("resume-playback", "no"),
        ("access-references", "no"),
        // 縮圖不需要外部字幕 / 音訊 / 封面,也就不必每次掃描資料夾(網路磁碟上很慢)
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("cover-art-auto", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
    ] {
        m.option(k, v);
    }
    // 測試用:縮圖 mpv 的記錄
    if let Ok(f) = std::env::var("SP_DEBUG_THUMB_LOG") {
        m.option("log-file", &f);
        m.option("msg-level", "all=v");
    }
    m.initialize().ok()?;
    Some(m)
}

fn wait_for_loop(total: Duration, quit: &AtomicBool, mut poll: impl FnMut(f64) -> Option<bool>) -> bool {
    let deadline = std::time::Instant::now() + total;
    loop {
        if quit.load(Ordering::Acquire) {
            return false;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        if let Some(done) = poll(left.as_secs_f64().min(0.25)) {
            return done;
        }
    }
}

/// 等待特定事件,逾時或收到退出旗標時回傳 false。
fn wait_for(m: &Mpv, want: i32, total: Duration, quit: &AtomicBool) -> bool {
    wait_for_loop(total, quit, |slice| {
        let ev = m.wait_event(slice)?;
        match ev.event_id {
            id if id == want => Some(true),
            mpv::EV_SHUTDOWN => Some(false),
            mpv::EV_END_FILE => {
                // 載入失敗時會收到 end-file(reason = error)
                let err = !ev.data.is_null() && unsafe { (*(ev.data as *const mpv::EventEndFile)).reason == mpv::END_REASON_ERROR };
                if want == mpv::EV_FILE_LOADED || err { Some(false) } else { None }
            }
            _ => None,
        }
    })
}

fn worker(api: Arc<Api>, rx: Receiver<Cmd>, tx: Sender<Thumb>, wake: Arc<dyn Fn() + Send + Sync>, quit: Arc<AtomicBool>) {
    let mut width = THUMB_W;
    let mut hw_on = false; // 目前這個檔案已啟用硬解
    let mut mpv: Option<Mpv> = None;
    let mut path: Option<Source> = None;
    let mut loaded = false;
    let mut dead = false; // 目前這個檔案無法產生縮圖
    let mut pending: Option<f64> = None;

    loop {
        // 取一個命令(閒置逾時就釋放解碼器)
        let first = match rx.recv_timeout(IDLE_RELEASE) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => {
                if mpv.is_some() {
                    mpv = None; // 釋放檔案、解碼器與記憶體
                    loaded = false;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let mut cmds = vec![first.unwrap()];
        while let Ok(c) = rx.try_recv() {
            cmds.push(c);
        }
        for c in cmds {
            match c {
                Cmd::Quit => return,
                Cmd::SetSource(p) => {
                    path = p;
                    loaded = false;
                    dead = false;
                    pending = None;
                    mpv = None;
                    hw_on = false;
                }
                Cmd::Request(t) => pending = Some(t),
                Cmd::SetWidth(w) => {
                    width = w;
                    loaded = false;
                    dead = false;
                    mpv = None;
                    hw_on = false;
                }
            }
        }
        let (Some(t), Some(p)) = (pending.take(), path.clone()) else { continue };
        if dead {
            continue;
        }
        if mpv.is_none() {
            mpv = make_mpv(&api, width);
            loaded = false;
            hw_on = false;
        }
        let Some(m) = mpv.as_ref() else {
            dead = true;
            continue;
        };
        if !loaded {
            let res = if p.is_stream() { m.command(&["loadfile", &p.path, "replace", "-1", &p.opts]) } else { m.command(&["loadfile", &p.path]) };
            let timeout = Duration::from_secs(if p.is_stream() { 15 } else { 8 });
            if res.is_err() || !wait_for(m, mpv::EV_FILE_LOADED, timeout, &quit) {
                if quit.load(Ordering::Acquire) {
                    return;
                }
                dead = true;
                continue;
            }
            loaded = true;
            // 4K 等高解析來源軟解很慢:改用 auto-copy-safe(只選安全的硬解、解完複製回系統記憶體,
            // 才能給 screenshot-raw 用);硬解初始化失敗時 mpv 自己會退回軟解
            let src_h = m.get_i64("video-params/h").or_else(|| m.get_i64("height")).unwrap_or(0);
            if src_h >= HW_MIN_HEIGHT && m.set_str("hwdec", "auto-copy-safe") {
                hw_on = true;
            }
        }
        let ts = format!("{:.3}", t.max(0.0));
        if m.command(&["seek", &ts, "absolute+keyframes"]).is_err() {
            continue;
        }
        wait_for(m, mpv::EV_PLAYBACK_RESTART, Duration::from_secs(if p.is_stream() { 6 } else { 3 }), &quit);
        if quit.load(Ordering::Acquire) {
            return;
        }
        match m.screenshot_raw() {
            Ok((w, h, rgba)) => {
                if tx.send(Thumb { secs: t, w, h, rgba }).is_err() {
                    return;
                }
                wake();
            }
            Err(_) => {
                // 單次失敗不要放棄,但連續失敗由下次 SetSource 重置。
                // 若啟用了硬解,先關掉硬解改回軟解,下一次請求再試
                if hw_on {
                    m.set_str("hwdec", "no");
                    hw_on = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_aborts_immediately_when_quit_set() {
        let quit = AtomicBool::new(true);
        let mut polls = 0usize;
        let t0 = std::time::Instant::now();
        let ok = wait_for_loop(Duration::from_secs(15), &quit, |_| {
            polls += 1;
            None
        });
        assert!(!ok);
        assert_eq!(polls, 0);
        assert!(t0.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn wait_for_aborts_promptly_when_quit_signaled_mid_wait() {
        let quit = AtomicBool::new(false);
        let mut polls = 0usize;
        let t0 = std::time::Instant::now();
        let ok = wait_for_loop(Duration::from_secs(15), &quit, |slice| {
            assert!(slice <= 0.25);
            polls += 1;
            quit.store(true, Ordering::Release);
            None
        });
        assert!(!ok);
        assert_eq!(polls, 1);
        assert!(t0.elapsed() < Duration::from_millis(100));
    }
}
