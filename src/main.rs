#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![allow(clippy::too_many_arguments)]

#[macro_use]
mod i18n;
mod util;
mod localsrv;
mod whisper;
mod assoc;
mod display;
mod hires;
mod gfxplan;
mod features;
mod fontmap;
mod fsanim;
mod ipc;
mod native_host;
mod winstate;
mod danmaku;
mod sponsor;
mod fsoverlay;
mod infoov;
mod settingswin;
mod ytdirect;
mod ytlist;
mod streamfast;
mod tabs;
mod sort;
mod subs;
mod translate;
mod localtr;
mod substyle;
mod netfs;
mod playlist;
mod scan;
mod mpv;
mod store;
mod thumb;
mod ui;
mod playback;
mod events;
mod input;
mod controls;
mod seekbar;
mod tracks;
mod yt;
mod quality;
mod screen;
mod spectrum;
mod png;
mod winhook;
mod smtc;
mod media;
mod taskbar;
mod mini;
mod transform;
mod videoopts;
mod audio;
mod m3u;
mod bookmarks;
mod history;
mod opensubs;
mod subsync;
mod mpvupdate;
mod export;
mod sites;
mod keymap;
mod sleep;
mod audioview;
mod lyrics;
mod musicbg;
mod net;
mod firewall;
mod netstat;
mod remote;
mod together;
mod theme;
mod ui_kit;
mod cmdpalette;
mod home;
mod menus;
mod osd;
mod motion;
mod power;
mod mouse;
mod upscale;
mod appupdate;
mod thumbstore;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Id, Key, LayerId, Layout, Order, Pos2, Rect,
    RichText, Sense, Shape, Stroke, TextureHandle, TextureId, TextureOptions, Vec2,
};
use eframe::{egui_glow, glow};
use glow::HasContext as _;
use mpv::{Mpv, RenderContext};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use store::{ResumeDb, Settings};
use thumb::ThumbWorker;
use features::is_url_path;

const MAX_ZOOM: f32 = 10.0;

#[cfg(feature = "alloc-stats")]
pub(crate) mod alloc_stats {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, Ordering};
    pub static BYTES: AtomicIsize = AtomicIsize::new(0);
    pub static COUNT: AtomicIsize = AtomicIsize::new(0);
    pub struct Counting;
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = System.alloc(l);
            if !p.is_null() {
                BYTES.fetch_add(l.size() as isize, Ordering::Relaxed);
                COUNT.fetch_add(1, Ordering::Relaxed);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            System.dealloc(p, l);
            BYTES.fetch_sub(l.size() as isize, Ordering::Relaxed);
            COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            let q = System.realloc(p, l, n);
            if !q.is_null() {
                BYTES.fetch_add(n as isize - l.size() as isize, Ordering::Relaxed);
            }
            q
        }
    }
    #[global_allocator]
    static GLOBAL: Counting = Counting;
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// 單一視窗:在視窗建立前收到的訊息,要等 egui 啟動後才能喚醒畫面
static IPC_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();

/// 這個程式是同時執行的第幾個播放器(0 = 第一個)。
/// 只有 0 號負責保存播放清單分頁與視窗位置,其他的視窗位置往右下錯開。
/// 0 號視窗關閉後,其他視窗會在 `try_promote` 接手成為 0 號(1.3.0)。
static INSTANCE_SLOT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 佔著號碼的具名 Mutex handle(升格時關閉舊的)
#[cfg(windows)]
static SLOT_HANDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) fn instance_slot() -> usize {
    INSTANCE_SLOT.load(std::sync::atomic::Ordering::Relaxed)
}
pub(crate) fn is_primary() -> bool {
    instance_slot() == 0
}

/// 嘗試佔用號碼 n;成功傳回 Mutex handle(刻意不關閉,整個程式執行期間都佔著這個號碼)
#[cfg(windows)]
fn try_slot(n: usize) -> Option<usize> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = util::wide(format!("Local\\SimplePlayer-slot-{n}"));
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if h.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return None;
        }
        Some(h as usize)
    }
}

/// 取得最小的空號碼。用具名 Mutex(本工作階段內)佔號,程式結束時系統自動釋放。
/// `want`:重新啟動時沿用舊程式的號碼,等它結束後接手。
#[cfg(windows)]
fn acquire_slot(want: Option<usize>) -> usize {
    let set = |n: usize, h: usize| {
        SLOT_HANDLE.store(h, std::sync::atomic::Ordering::Relaxed);
        n
    };
    if let Some(n) = want {
        for _ in 0..50 {
            if let Some(h) = try_slot(n) {
                return set(n, h);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    for n in 0..64 {
        if let Some(h) = try_slot(n) {
            return set(n, h);
        }
    }
    64
}
#[cfg(not(windows))]
fn acquire_slot(want: Option<usize>) -> usize {
    want.unwrap_or(0)
}

/// 不是 0 號的視窗:0 號空出來(第一個視窗關閉)就接手。成功傳回 true。
#[cfg(windows)]
pub(crate) fn try_promote() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if is_primary() {
        return false;
    }
    let Some(h) = try_slot(0) else { return false };
    let old = SLOT_HANDLE.swap(h, Relaxed);
    if old != 0 {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(old as _) };
    }
    INSTANCE_SLOT.store(0, Relaxed);
    true
}
#[cfg(not(windows))]
pub(crate) fn try_promote() -> bool {
    false
}

/// 除錯計時(SP_DEBUG_LOG 開啟時輸出「距程式啟動幾毫秒」)。
pub(crate) fn dbg_t(label: &str) {
    if std::env::var_os("SP_DEBUG_LOG").is_some() {
        let t = START.get_or_init(Instant::now).elapsed();
        eprintln!("[{:>7.1} ms] {label}", t.as_secs_f64() * 1000.0);
    }
}

/// 啟動計時:第幾個 egui 畫面、第一個影片畫面是否已繪製(只用於 SP_DEBUG_LOG)
pub(crate) static DBG_FRAME_NO: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub(crate) static DBG_FIRST_VIDEO: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
pub(crate) fn dbg_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SP_DEBUG_LOG").is_some())
}
/// 播放中每幀 CPU 時間統計(微秒總和、幀數、mpv 實際繪製次數、上次輸出時間)
pub(crate) struct FrameStats {
    pub sum_us: u64,
    pub max_us: u64,
    pub frames: u32,
    pub renders: u32,
    pub since: Option<Instant>,
}
pub(crate) static DBG_STATS: Mutex<FrameStats> =
    Mutex::new(FrameStats { sum_us: 0, max_us: 0, frames: 0, renders: 0, since: None });

/// 從行程建立到現在經過的毫秒數(含 Windows 載入執行檔與靜態相依 DLL 的時間)
#[cfg(windows)]
fn ms_since_process_creation() -> Option<f64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u, mut now) = (z(), z(), z(), z(), z());
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } != 0;
    if !ok {
        return None;
    }
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    let v = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Some(v(&now).saturating_sub(v(&c)) as f64 / 10_000.0)
}
const MAX_CHAPTERS: usize = 2000;
/// 視窗標題的程式名稱
fn app_title() -> &'static str {
    t!("簡易播放器", "SimplePlayer")
}
const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg",
    "3gp", "ogv", "vob", "rmvb",
];
/// 音樂檔(純音訊模式)
const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "ogg", "oga", "opus", "wav", "wma", "ape", "wv", "aif", "aiff", "alac", "dsf", "mka", "mpc", "tta",
];
const SPEEDS: &[f64] = &[0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];

// ============================================================================
// 小工具
// ============================================================================

fn fmt_time(secs: f64) -> String {
    let s = if secs.is_finite() && secs > 0.0 { secs as u64 } else { 0 };
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 影片或音樂檔
fn is_media(p: &Path) -> bool {
    is_video(p) || is_audio(p)
}

fn natural_key(s: &str) -> Vec<(u8, String, u64)> {
    let mut out = Vec::new();
    let mut digits = String::new();
    let mut text = String::new();
    let flush_d = |d: &mut String, out: &mut Vec<(u8, String, u64)>| {
        if !d.is_empty() {
            out.push((0, String::new(), d.parse::<u64>().unwrap_or(u64::MAX)));
            d.clear();
        }
    };
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !text.is_empty() {
                out.push((1, text.to_lowercase(), 0));
                text.clear();
            }
            digits.push(ch);
        } else {
            flush_d(&mut digits, &mut out);
            text.push(ch);
        }
    }
    flush_d(&mut digits, &mut out);
    if !text.is_empty() {
        out.push((1, text.to_lowercase(), 0));
    }
    out
}

fn pictures_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Pictures"))
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures"))
    };
    base.unwrap_or_else(std::env::temp_dir).join("SimplePlayer")
}

fn setup_fonts(ctx: &egui::Context) {
    ctx.set_fonts(build_fonts(None, None));
}

/// 字型設定:可指定介面字型(`ui_font`)與歌詞字型(`lyrics`),缺字時以系統中文字型與內建字型備援
pub(crate) fn build_fonts(ui_font: Option<(&Path, u32)>, lyrics: Option<(&Path, u32)>) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut cands: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        for n in ["msjh.ttc", "msyh.ttc", "mingliu.ttc", "simsun.ttc", "YuGothM.ttc", "malgun.ttf"] {
            cands.push(win.join("Fonts").join(n));
        }
    } else {
        for n in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        ] {
            cands.push(PathBuf::from(n));
        }
    }
    for p in cands {
        if let Some(map) = fontmap::MappedFile::open(&p) {
            fonts
                .font_data
                .insert("cjk".to_owned(), Arc::new(egui::FontData::from_blob(Arc::new(map), 0)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                if let Some(list) = fonts.families.get_mut(&fam) {
                    list.push("cjk".to_owned());
                }
            }
            break;
        }
    }
    if let Some((p, idx)) = ui_font {
        if let Some(map) = fontmap::MappedFile::open(p) {
            fonts
                .font_data
                .insert("ui_custom".to_owned(), Arc::new(egui::FontData::from_blob(Arc::new(map), idx)));
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                list.insert(0, "ui_custom".to_owned());
            }
        }
    }
    if let Some((p, idx)) = lyrics {
        if let Some(map) = fontmap::MappedFile::open(p) {
            fonts.font_data.insert("lyrics".to_owned(), Arc::new(egui::FontData::from_blob(Arc::new(map), idx)));
            let mut list = vec!["lyrics".to_owned()];
            list.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
            fonts.families.insert(egui::FontFamily::Name("lyrics".into()), list);
        }
    }
    fonts
}

fn make_icon() -> egui::IconData {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = 12.0f32;
            // 圓角方塊
            let dx = (fx - 32.0).abs() - (32.0 - r - 2.0);
            let dy = (fy - 32.0).abs() - (32.0 - r - 2.0);
            let inside = dx.max(0.0).hypot(dy.max(0.0)) <= r && dx.max(dy) <= r;
            if !inside {
                continue;
            }
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[0x22, 0x26, 0x30, 255]);
            // 播放三角形
            let (ax, ay, bx, by, cx, cy) = (24.0f32, 18.0, 24.0, 46.0, 47.0, 32.0);
            let d = |px: f32, py: f32, qx: f32, qy: f32, rx: f32, ry: f32| (px - rx) * (qy - ry) - (qx - rx) * (py - ry);
            let (d1, d2, d3) = (d(fx, fy, ax, ay, bx, by), d(fx, fy, bx, by, cx, cy), d(fx, fy, cx, cy, ax, ay));
            let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
            let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
            if !(neg && pos) {
                rgba[i..i + 4].copy_from_slice(&[0xff, 0x45, 0x45, 255]);
            }
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}

// ============================================================================
// GL 共用狀態(給 paint callback 用)
// ============================================================================

struct GlState {
    render: Option<RenderContext>,
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: (i32, i32),
    dump: Option<PathBuf>,
    fmt: gfxplan::FboFmt,
    /// 最近一次執行 GL 繪製回呼的時間(用來判斷視窗被遮住或背景沒在畫畫面時,主動抽走 mpv 待顯示的最後一格)
    last_paint: Instant,
    /// 離開影片時存縮圖(thumbstore.rs)
    thumb: thumbstore::GlThumb,
}
unsafe impl Send for GlState {}

struct Notifier {
    ctx: egui::Context,
    redraw: Arc<AtomicBool>,
}

unsafe extern "C" fn on_render_update(data: *mut c_void) {
    let n = &*(data as *const Notifier);
    n.redraw.store(true, Ordering::Release);
    n.ctx.request_repaint();
}

unsafe extern "C" fn on_mpv_wakeup(data: *mut c_void) {
    let n = &*(data as *const Notifier);
    n.ctx.request_repaint();
}

fn alloc_texture(gl: &glow::Context, tex: glow::Texture, w: i32, h: i32, fmt: gfxplan::FboFmt) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            fmt.internal() as i32,
            w,
            h,
            0,
            glow::RGBA,
            fmt.pixel_type(),
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);
    }
}

fn dump_fbo(gl: &glow::Context, fbo: glow::Framebuffer, w: i32, h: i32, path: &Path) {
    unsafe {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        // 儲存成 PPM(P6),上下翻轉成一般影像方向(FBO 本身是翻轉的,再翻一次等於原樣)
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for y in 0..h as usize {
            let row = &buf[y * w as usize * 4..(y + 1) * w as usize * 4];
            for x in 0..w as usize {
                out.extend_from_slice(&row[x * 4..x * 4 + 3]);
            }
        }
        let _ = std::fs::write(path, out);
    }
}

// ============================================================================
// 播放狀態
// ============================================================================

#[derive(Default, Clone)]
struct PState {
    pos: f64,
    dur: f64,
    paused: bool,
    volume: f64,
    mute: bool,
    speed: f64,
    dw: i64,
    dh: i64,
    /// 總旋轉角度(順時針)
    rot: i64,
    chapter: i64,
    title: String,
    buffering: bool,
    loaded: bool,
}

impl PState {
    /// 畫面上的影片寬高(套用旋轉後;dwidth / dheight 是旋轉前的大小)
    fn shown(&self) -> (i64, i64) {
        if self.rot.rem_euclid(180) == 90 { (self.dh, self.dw) } else { (self.dw, self.dh) }
    }
}

struct Chapter {
    time: f64,
    title: String,
}

struct App {
    // gl(含 mpv RenderContext)宣告在 mpv 之前,確保就算沒經過 on_exit 也會先釋放 RenderContext 再結束 mpv
    gl: Arc<Mutex<GlState>>,
    mpv: Arc<Mpv>,
    redraw: Arc<AtomicBool>,
    tex_id: Option<TextureId>,
    tex_raw: glow::Texture,

    st: PState,
    settings: Settings,
    resume: ResumeDb,

    playlist: Vec<PathBuf>,
    idx: usize,
    cur_path: Option<PathBuf>,
    chapters: Vec<Chapter>,
    /// 系統整合:媒體鍵、SMTC、工作列
    media: media::MediaState,

    // 縮放 / 平移(單位:egui points,相對於視訊區域中心)
    zoom: f32,
    off: Vec2,
    applied_view: (f64, f64, f64),

    // 介面
    fullscreen: bool,
    /// 迷你模式(進入前的視窗狀態)
    mini: Option<mini::MiniSaved>,
    /// 這一幀的左鍵按壓用在迷你視窗的調整大小
    mini_edge_press: bool,
    /// 畫面幾何(每個檔案重置):旋轉角度、裁切、背景偵測黑邊、比例(video-aspect-override)
    rotate: i64,
    crop: Option<transform::Crop>,
    crop_job: Option<std::sync::mpsc::Receiver<transform::CropResult>>,
    aspect: String,
    /// 書籤、新增書籤的輸入框、書籤視窗
    bookmarks: bookmarks::BookmarkDb,
    bm_prompt: Option<bookmarks::Prompt>,
    show_bookmarks: bool,
    /// 播放記錄(Ctrl+H)與視窗狀態;history_missing 由背景執行緒填入不存在的本機檔案
    history: history::HistoryDb,
    show_history: bool,
    history_filter: String,
    history_missing: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    /// 看過的影片的縮圖;首頁與清單共用的觀看進度等狀態
    thumbstore: thumbstore::Store,
    lib: home::LibState,
    /// 線上搜尋字幕(OpenSubtitles)
    os: opensubs::OsState,
    /// 字幕時間調整視窗與兩點校正
    sync: subsync::SyncState,
    export: export::ExportState,
    /// libmpv 更新
    upd: mpvupdate::UpdState,
    appupd: appupdate::AppUpd,
    last_activity: Instant,
    ctrl_rect: Rect,
    show_playlist: bool,
    show_help: bool,
    error: Option<String>,
    osd: Option<(String, Instant)>,
    chap_osd: Option<(String, Instant)>,
    osd_fx: osd::OsdFx,
    last_title: String,

    // 進度條
    drag_t: Option<f64>,
    last_drag_seek: Instant,
    last_drag_sent: f64,

    // 縮圖預覽
    thumbs: ThumbWorker,
    thumb_cache: HashMap<i64, TextureHandle>,
    thumb_order: VecDeque<i64>,
    last_thumb: Option<TextureHandle>,
    last_thumb_req: i64,

    // 除錯 / 自動測試(環境變數控制,正常使用不會啟用)
    dbg_frames: u32,
    dbg_dump: Option<String>,
    dbg_thumb: Option<f64>,
    dbg_off: Option<(f32, f32, f32)>,
    dbg_ptr: Pos2,
    vrect: Rect,

    // 音軌 / 字幕
    tracks: Vec<features::Track>,
    aid: String,
    sid: String,
    sub_delay: f64,
    audio_delay: f64,
    sub_visible: bool,
    // A-B 循環
    ab: (Option<f64>, Option<f64>),
    // 剪貼簿與背景工作訊息
    clip: Arc<Mutex<Option<arboard::Clipboard>>>,
    clip_tx: std::sync::mpsc::Sender<features::ClipMsg>,
    clip_rx: std::sync::mpsc::Receiver<features::ClipMsg>,
    clip_busy: Arc<AtomicBool>,
    // 網址串流
    show_url: bool,
    url_input: String,
    url_focused: bool,
    ytdlp: Option<PathBuf>,
    last_errors: VecDeque<String>,
    // 畫質
    quality_defaults: Vec<(String, String)>,
    adjust: [f64; 4],
    hwdec_cur: String,
    // 全螢幕轉場
    fs_anim: Option<fsanim::FsAnim>,
    fs_pending: Option<Instant>,
    fs_saved: Option<Rect>,
    fs_inner_before: Option<Rect>,
    /// 離開全螢幕:縮小動畫播完、等系統把視窗縮回來(期間停在縮小後的畫面)
    fs_exiting: Option<(Instant, Rect)>,
    /// 目前視窗內部在螢幕上的位置(畫動畫用)
    fs_inner_now: Option<Rect>,
    /// 視窗大小剛變:這段時間內每一幀都重畫(讓繪圖緩衝區盡快跟上新尺寸)
    fs_settle_until: Option<Instant>,
    /// 全螢幕切換時蓋在最上層的遮罩(視窗改大小的那幾格不會露出舊畫面)與拿掉的時間
    fs_overlay: Option<fsoverlay::Overlay>,
    fs_overlay_drop_at: Option<Instant>,
    /// 進入全螢幕時的螢幕截圖:縮放動畫的背景(桌面淡出成黑色 / 離開時淡回)
    fs_snap: Option<fsoverlay::Snapshot>,
    fs_snap_tex: Option<egui::TextureHandle>,
    /// 下一幀要截圖(進入全螢幕時,遮罩蓋上之後)
    fs_snap_needed: bool,
    /// 主視窗的 HWND(每幀更新)
    hwnd: isize,
    /// 網路串流:播放開始後要設定縮圖來源
    stream_thumb_pending: bool,
    /// 這部影片的彈幕(影片, 排好位置的彈幕)
    danmaku: Option<danmaku::Loaded>,
    /// 略過片段(SponsorBlock)
    sb: sponsor::State,
    show_danmaku_settings: bool,
    /// 最近一次收到 time-pos 的時間(彈幕捲動要推算兩次通知之間的位置)
    pos_at: Instant,
    /// 進度條預覽最後一次的內容(位置、時間、章節名、縮圖):滑鼠離開後淡出時用
    preview_last: Option<(f32, f64, Option<String>, Option<TextureHandle>)>,
    /// 這次開檔時 ytdl hook 設定的實際串流網址
    stream_open_url: Option<String>,
    /// 這次 loadfile 帶了 Bilibili 登入狀態;登入狀態讀取失敗過(這次執行期間改用未登入,改設定後重試)
    bili_cookie_used: bool,
    bili_cookie_failed: bool,
    /// 同上(YouTube)
    yt_cookie_used: bool,
    yt_cookie_failed: bool,
    /// Tab 顯示的播放資訊
    info: infoov::InfoOverlay,
    // 預設播放器詢問
    show_default_prompt: bool,
    // 音量平衡(YouTube 標準)
    agc_gain: f64,
    /// 等化器目前在 mpv 的濾鏡鏈裡(可以用 af-command 即時調整)
    eq_in_chain: bool,
    /// 用 af-command 即時調整過,mpv 的 af 選項還是舊值
    af_stale: bool,
    /// mpv 回報的音訊輸出裝置
    audio_devices: Vec<audio::Device>,
    agc_valid: bool,
    agc_pending: bool,
    agc_last: Instant,
    af_debug_last: Instant,
    ip_debug_last: Instant,
    // 插幀:偵測到的螢幕更新率
    detected_hz: Option<f64>,
    hz_check: Option<Instant>,
    // 背景掃描 / 播放清單
    scan_gen: u64,
    scan_tx: std::sync::mpsc::Sender<scan::ScanResult>,
    scan_rx: std::sync::mpsc::Receiver<scan::ScanResult>,
    wake: Arc<dyn Fn() + Send + Sync>,
    scanning: bool,
    sub_cache: HashMap<PathBuf, Vec<PathBuf>>,
    subs_added_for: Option<PathBuf>,
    pl_filter: String,
    pl_view: Vec<usize>,
    pl_view_len: usize,
    pl_dirty: bool,
    pl_scroll_to_current: bool,
    // 網路磁碟
    cur_is_net: bool,
    net_profile_set: bool,
    net_defaults: Vec<(String, String)>,
    // 單一視窗
    ipc_rx: Option<std::sync::mpsc::Receiver<ipc::Msg>>,
    ipc_last: Option<Instant>,
    ipc_burst: Vec<PathBuf>,
    // 繪圖後端
    is_angle: bool,
    gl_version: String,
    gl_renderer: String,
    // 記住視窗大小 / 位置
    win_fix_done: bool,
    win_settle: Option<Instant>,
    win_dirty: Option<Instant>,
    // YouTube 播放清單匯入
    /// 清單項目(watch 網址)→ 影片標題,給清單視窗顯示
    yt_titles: HashMap<PathBuf, String>,
    yt_gen: u64,
    yt_tx: std::sync::mpsc::Sender<ytlist::Fetched>,
    yt_rx: std::sync::mpsc::Receiver<ytlist::Fetched>,
    yt_cancel: Option<Arc<AtomicBool>>,
    yt_loading: bool,
    whisper: whisper::AppState,
    /// 進行中的 YouTube 清單同步:(讀取代號, 清單 ID)
    yt_sync_job: Option<(u64, String)>,
    /// 清單中連續無法播放的次數(避免整份清單都失敗時無限跳過)
    yt_fail_streak: u32,
    /// 上次跳過之後實際播了幾秒
    yt_ok_secs: u32,
    /// 預先解析的下一部
    /// 預先解析的結果(目前、上一部、下一部)
    yt_prefetch: Vec<features::Prefetch>,
    /// 預先解析資料夾已經清過(啟動後第一次)
    prefetch_dir_cleaned: bool,
    prefetch_tick: Instant,
    /// 直接開的 YouTube 影片:開檔後要加入的字幕軌
    yt_pending_subs: HashMap<PathBuf, Vec<ytdirect::SubTrack>>,
    /// 已經排進 mpv 播放清單的下一部
    mpv_next: Option<PathBuf>,
    /// 「下一部」是使用者按的(程式自己已經切換狀態)
    mpv_next_requested: bool,
    /// mpv 自己接到的下一部:load_current 只同步狀態,不再開檔
    advancing: Option<PathBuf>,
    /// 網址播放時沒有聲音輸出的開始時間與位置(聲音串流開不起來的偵測)
    audio_dead: Option<(Instant, f64)>,
    /// 影像 / 聲音單軌停擺偵測(另一軌還在播,但這一軌的串流被拒絕或中途斷線)
    video_stall: netstat::TrackStall,
    audio_stall: netstat::TrackStall,
    /// 最近一次 FILE_LOADED 的時間、當下位置與換曲啟動自動喚醒次數(防呆:避免自動接下一首時卡在 core-idle / 殘留 pause)
    loaded_at: Option<Instant>,
    /// 本檔 FILE_LOADED 的時間與起始秒數(偵測 EDL !delay_open 失敗瞬間跳到片尾的假 EOF)
    file_loaded_at: Option<Instant>,
    file_start_pos: f64,
    start_kick_pos: f64,
    start_kick_count: u8,
    /// 下一次 loadfile 的開始位置(秒數或 "none"),以 per-file 選項帶給 mpv
    load_start: String,
    /// 目前 mpv 正在播放的 playlist_entry_id(比對 EV_END_FILE,過濾上一首殘留的錯誤事件)
    cur_entry_id: Option<i64>,
    /// YouTube 清單歌曲開檔失敗後的自動重試次數與下次重試時間
    yt_open_retries: u8,
    yt_open_retry_due: Option<(PathBuf, Instant)>,
    /// 目前這部是用預先解析的結果開的(失敗時改用一般方式重開一次)
    yt_prefetch_used: Option<PathBuf>,
    /// 純 Rust 快速直連解析(streamfast)的世代編號、回傳通道與待套用 start 選項
    sf_gen: u64,
    sf_tx: std::sync::mpsc::Sender<streamfast::AsyncResult>,
    sf_rx: std::sync::mpsc::Receiver<streamfast::AsyncResult>,
    sf_pending_start: Option<String>,
    /// 目前影片的視訊編碼(current-tracks/video/codec),偵測 AV1 硬體解碼用
    vcodec: String,
    /// 串流中斷時的自動重連排程(含退避等待)
    stream_retry: Option<netstat::StreamRetry>,
    /// 網路串流統計、動態緩衝門檻、卡住看門狗與自動畫質狀態
    net: netstat::NetState,
    /// 已解析過的 YouTube 影片各畫質階層碼率(bytes/s)
    yt_bitrates: HashMap<PathBuf, netstat::TierBitrates>,
    /// 同一部串流重開(重連 / 換畫質)期間的目標位置:避免重開完成前瞬間的 0 秒狀態影響一起看
    reload_target_pos: Option<f64>,
    /// 已經檢查過 AV1 解碼方式的影片(每部只查一次)
    av1_checked_for: Option<PathBuf>,
    // 播放清單分頁(見 tabs.rs)
    tabs: Vec<tabs::Tab>,
    /// 播放中的分頁:它的清單就是上面的 playlist / idx / yt_titles
    play_tab: usize,
    /// 清單視窗正在看的分頁
    view_tab: usize,
    /// 保存的分頁有變動,等這個時間後寫檔
    tabs_dirty: Option<Instant>,
    /// 沒保存的播放中清單有變動,等這個時間後記到 last_playlist.json
    last_list_dirty: Option<Instant>,
    tabs_sig: (usize, usize, usize),
    /// 不是第一個視窗時:上次檢查能不能接手成為第一個視窗的時間
    promote_check: Instant,
    /// pl_rev 的快取(計算時間、值)
    pl_rev_cache: Option<(Instant, u64)>,
    /// 介面字型與歌詞字型載入狀態
    ui_font_loaded: Option<String>,
    lyr_font_loaded: Option<String>,
    fonts_pending: Option<(Option<String>, Option<String>)>,
    /// 重新命名中的分頁與輸入框內容
    tab_rename: Option<(usize, String, bool)>,
    /// 播放清單多選索引、錨點與復原快照(v1.5 U4)
    pl_selected: std::collections::BTreeSet<usize>,
    pl_select_anchor: Option<usize>,
    pl_undo: Option<playlist::UndoRemoveSnapshot>,
    // 播放清單排序(見 sort.rs)
    sort_tx: std::sync::mpsc::Sender<tabs::SortDone>,
    sort_rx: std::sync::mpsc::Receiver<tabs::SortDone>,
    /// 正在背景讀取檔案時間
    sort_busy: bool,
    // 字幕(見 subs.rs)
    /// 已經自動選過字幕的影片
    sub_autoselected_for: Option<PathBuf>,
    /// 使用者對這部影片手動關閉了字幕(不應再自動選回或被背景轉換 / 翻譯開啟)
    sub_user_off: bool,
    /// 這部影片已經檢查過(要不要轉換 / 翻譯)的外部字幕檔
    sub_seen: std::collections::HashSet<PathBuf>,
    /// 我們產生的字幕檔(不再拿來轉換)
    sub_generated: std::collections::HashSet<PathBuf>,
    /// 產生的字幕檔 → 它的來源字幕檔(雙語字幕用)
    sub_sources: HashMap<PathBuf, PathBuf>,
    /// 我們產生的字幕檔 → 字幕軌標題
    sub_titles: HashMap<PathBuf, String>,
    /// 正在 sub-reload 本機翻譯的字幕(期間 mpv 短暫沒有選字幕)
    sub_reloading: bool,
    /// 背景翻譯已更新檔案、但當時沒被選取的字幕軌 ID(等使用者切換到它時再 sub-reload)
    sub_needs_reload: std::collections::HashSet<i64>,
    /// 本機翻譯:模型下載工作、測試結果
    local_install: Option<Arc<localtr::InstallJob>>,
    local_test_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    local_msg: String,
    /// 目前播放位置(秒,f64 位元):本機翻譯從這裡開始翻
    play_pos: Arc<std::sync::atomic::AtomicU64>,
    /// 每換一部影片加一:背景翻譯用來判斷該不該停
    video_gen: Arc<std::sync::atomic::AtomicU64>,
    sub_tx: std::sync::mpsc::Sender<subs::SubJobDone>,
    sub_rx: std::sync::mpsc::Receiver<subs::SubJobDone>,
    // 字幕翻譯設定視窗
    show_trans_settings: bool,
    /// 輸入中的 API 金鑰(只在視窗開著時存在記憶體,儲存後清空)
    key_input: String,
    key_test_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    key_test_msg: String,
    // 字幕樣式視窗
    show_sub_style: bool,
    /// 設定視窗
    show_settings: bool,
    settings_tab: settingswin::SettingsTab,
    settings_search: String,
    confirm_reset_appearance: bool,
    /// 指令面板(Ctrl+K)、底部 Toast 與錯誤詳細展開狀態(v1.5)
    cmd_palette: cmdpalette::CmdPaletteState,
    toast: Option<ui_kit::Toast>,
    err_details_open: bool,
    sys_theme_dark: bool,
    sys_theme_last_check: Instant,
    /// 目前套用的最上層狀態(None = 還沒套用)
    on_top_applied: Option<bool>,
    /// 目前設給 mpv 的 secondary-sid(雙語字幕的原文,在最下排)
    secondary_sid: String,
    /// 雙語字幕:目前這句原文估計的行數(決定繁中要往上移多少)
    bil_lines: u32,
    /// 目前設給 mpv 的 sub-pos
    sub_pos_set: i64,
    /// 主字幕這一句估計的行數(0 = 畫面上沒有字幕)
    sub_lines: u32,
    /// 長按左鍵拖曳字幕的狀態
    sub_press: Option<substyle::SubPress>,
    /// 滑鼠長按加速、防止睡眠目前的要求、放大著色器
    mouse: mouse::MouseState,
    awake: power::Awake,
    upscale: upscale::UpscaleState,
    /// 設定有變動,稍後存檔(拖動滑桿時不要每一格都寫檔)
    settings_dirty: Option<Instant>,
    /// 快捷鍵(設定檔的自訂值套用後)與「按鍵」設定分頁
    keymap: keymap::Keymap,
    key_editor: keymap::KeyEditor,
    /// 睡眠定時
    sleep: sleep::SleepState,
    /// 純音訊模式(封面、歌詞、只播放聲音)
    audio: audioview::AudioView,
    /// 手機遙控
    remote_ui: remote::RemoteUi,
    /// 一起看
    wt: together::WtState,
    // SP_DEBUG_SORT 測試用
    dbg_sort_step: usize,
    dbg_sort_logged: usize,
    dbg_sort_done: bool,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        api: Arc<mpv::Api>,
        settings: Settings,
        files: Vec<PathBuf>,
        ipc_rx: Option<std::sync::mpsc::Receiver<ipc::Msg>>,
    ) -> Result<Self, String> {
        dbg_t("App::new entered (window + GL ready)");
        let _ = IPC_CTX.set(cc.egui_ctx.clone());
        setup_fonts(&cc.egui_ctx);
        dbg_t("setup_fonts done (file read)");
        let pref = match settings.appearance.theme.as_str() {
            "system" => egui::ThemePreference::System,
            "light" => egui::ThemePreference::Light,
            _ => egui::ThemePreference::Dark,
        };
        cc.egui_ctx.set_theme(pref);
        let sys_theme_dark = theme::system_prefers_dark(Some(&cc.egui_ctx));
        theme::apply(&cc.egui_ctx, &theme::build_theme(&settings.appearance, sys_theme_dark));
        let gl = cc.gl.as_ref().ok_or(t!("目前的繪圖後端沒有提供 OpenGL", "The current rendering backend doesn't provide OpenGL"))?.clone();
        let (gl_version, gl_renderer) = unsafe {
            (gl.get_parameter_string(glow::VERSION), gl.get_parameter_string(glow::RENDERER))
        };
        let is_angle = gl_version.contains("ANGLE") || gl_renderer.contains("ANGLE");
        dbg_t(&format!("GL: {gl_version} | {gl_renderer}"));
        dbg_t(&format!(
            "hwdec interop: {} (zero-copy possible: {}, ANGLE dlls present: {})",
            hwdec_interop(is_angle, &gl_renderer),
            gfxplan::zero_copy_possible(is_angle, &gl_renderer),
            angle_available()
        ));
        let get_proc = cc
            .get_proc_address
            .as_ref()
            .ok_or(t!("無法取得 OpenGL 函式載入器", "Can't get the OpenGL function loader"))?
            .clone();

        // ---- mpv ----
        dbg_t("settings loaded (2nd) + GL strings");
        let mpv = Mpv::new(api.clone())?;
        let hw = hwdec_value(&settings.hwdec);
        for (k, v) in [
            ("config", "no"),
            ("terminal", "no"),
            ("vo", "libmpv"),
            ("hwdec", hw),
            ("keep-open", "yes"),
            // 清單裡排好的下一部(YouTube 清單快播完時才排入)在這部播完前先開好
            ("prefetch-playlist", "yes"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("resume-playback", "no"),
            ("save-position-on-quit", "no"),
            // 不跟隨影片檔內的外部參照(例如 QuickTime 參照影片指向其他檔案或網址)
            ("access-references", "no"),
            ("load-scripts", "no"),
            ("idle", "yes"),
            ("audio-client-name", "SimplePlayer"),
            ("cursor-autohide", "no"),
        ] {
            mpv.option(k, v);
        }
        // 快取大小依螢幕高度(1080p 以下維持 64/24MiB)
        let scr_h = screen::primary_height();
        mpv.option("demuxer-max-bytes", &format!("{}MiB", screen::demuxer_max_mib(scr_h)));
        mpv.option("demuxer-max-back-bytes", &format!("{}MiB", screen::demuxer_back_mib(scr_h)));
        if settings.compat_render {
            mpv.option("gpu-dumb-mode", "yes");
        }
        // 硬體解碼直通用的 interop:預設 mpv 會逐一嘗試全部,其中 CUDA 會呼叫 cuInit,
        // 在雙顯示卡筆電上會喚醒休眠中的 NVIDIA 獨顯,實測讓啟動多花 0.7~1.4 秒,
        // 而且只有「OpenGL 後端 + NVIDIA 負責繪圖」時才可能成功。複製模式不需要 interop。
        mpv.option("gpu-hwdec-interop", hwdec_interop(is_angle, &gl_renderer));
        // shader 快取:config=no 時 mpv 沒有快取資料夾,每次開檔都要重新編譯 shader
        if let Some(dir) = shader_cache_dir() {
            mpv.option("gpu-shader-cache-dir", &dir.to_string_lossy());
        }
        // 排錯用:SP_MPV_OPTS="key=value,key=value" 額外傳給 mpv
        if let Ok(extra) = std::env::var("SP_MPV_OPTS") {
            for kv in extra.split(',') {
                if let Some((k, v)) = kv.split_once('=') {
                    mpv.option(k.trim(), v.trim());
                }
            }
        }
        mpv.option("volume", &format!("{}", settings.volume));
        mpv.option("mute", if settings.mute { "yes" } else { "no" });
        App::init_options(&mpv, &settings, &gl_renderer);
        dbg_t("mpv_create + options set");
        mpv.initialize()?;
        dbg_t("mpv_initialize done");

        let tex_raw;
        let fbo_raw;
        let fbo_fmt;
        unsafe {
            let tex = gl.create_texture().map_err(|e| tf!("建立紋理失敗: {e}", "Creating a texture failed: {e}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::NEAREST),
                (glow::TEXTURE_MAG_FILTER, glow::NEAREST),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            let envfmt = std::env::var("SP_FBO_FORMAT").ok();
            // 依序嘗試格式,FBO 不完整就退回下一個(最後一個一定是 RGBA8)
            let fbo = gl.create_framebuffer().map_err(|e| tf!("建立 FBO 失敗: {e}", "Creating the FBO failed: {e}"))?;
            let mut chosen = None;
            for f in gfxplan::fbo_candidates(8, settings.compat_render, envfmt.as_deref()) {
                alloc_texture(&gl, tex, 16, 16, f);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                if status == glow::FRAMEBUFFER_COMPLETE && gl.get_error() == glow::NO_ERROR {
                    chosen = Some(f);
                    break;
                }
                dbg_t(&format!("FBO format {f:?} unusable (0x{status:x}), falling back"));
            }
            let Some(f) = chosen else {
                return Err(t!("FBO 不完整", "FBO incomplete").into());
            };
            fbo_fmt = f;
            dbg_t(&format!("FBO format {fbo_fmt:?}"));
            tex_raw = Some(tex);
            fbo_raw = Some(fbo);
        }
        let (tex_raw, fbo_raw) = (tex_raw.unwrap(), fbo_raw.unwrap());

        // 載入器留存到程式結束(只配置一次)
        let get_proc: &'static std::sync::Arc<dyn Fn(&std::ffi::CStr) -> *const c_void + Send + Sync> =
            Box::leak(Box::new(get_proc));
        let render = RenderContext::new(&mpv, &**get_proc)?;
        render.set_fbo_format(fbo_fmt.internal());
        dbg_t("mpv render context created");
        let redraw = Arc::new(AtomicBool::new(true));
        // 回呼資料刻意洩漏(程式結束才釋放),避免回呼執行緒讀到已釋放的記憶體
        let notifier: &'static Notifier =
            Box::leak(Box::new(Notifier { ctx: cc.egui_ctx.clone(), redraw: redraw.clone() }));
        unsafe {
            render.set_update_callback(on_render_update, notifier as *const Notifier as *mut c_void);
            mpv.set_wakeup(on_mpv_wakeup, notifier as *const Notifier as *mut c_void);
        }
        let thumbstore = thumbstore::Store::new(cc.egui_ctx.clone());
        let gl_state = Arc::new(Mutex::new(GlState {
            render: Some(render),
            tex: tex_raw,
            fbo: fbo_raw,
            size: (16, 16),
            dump: None,
            fmt: fbo_fmt,
            last_paint: Instant::now(),
            thumb: thumbstore.gl_side(),
        }));

        for (id, name, fmt) in [
            (1u64, "time-pos", mpv::FMT_DOUBLE),
            (2, "duration", mpv::FMT_DOUBLE),
            (3, "pause", mpv::FMT_FLAG),
            (4, "volume", mpv::FMT_DOUBLE),
            (5, "mute", mpv::FMT_FLAG),
            (6, "speed", mpv::FMT_DOUBLE),
            (7, "eof-reached", mpv::FMT_FLAG),
            (8, "dwidth", mpv::FMT_INT64),
            (9, "dheight", mpv::FMT_INT64),
            (10, "chapter", mpv::FMT_INT64),
            (11, "media-title", mpv::FMT_STRING),
            (12, "paused-for-cache", mpv::FMT_FLAG),
            // 整份清單以 mpv_node 隨事件送來,不必在 UI 執行緒逐筆同步讀取
            (13, "track-list", mpv::FMT_NODE),
            (19, "chapter-list", mpv::FMT_NODE),
            (20, "current-tracks/video/codec", mpv::FMT_STRING),
            (14, "aid", mpv::FMT_STRING),
            (15, "sid", mpv::FMT_STRING),
            (16, "hwdec-current", mpv::FMT_STRING),
            (17, "sub-delay", mpv::FMT_DOUBLE),
            (18, "audio-delay", mpv::FMT_DOUBLE),
            (21, "secondary-sub-text", mpv::FMT_STRING),
            (22, "sub-text", mpv::FMT_STRING),
            // ytdl hook 解析後設定的實際串流網址(只在開檔期間存在):網路串流的縮圖要用
            (23, "stream-open-filename", mpv::FMT_STRING),
            // 總旋轉角度(檔案的旋轉資訊 + video-rotate);dwidth / dheight 是旋轉前的大小
            (24, "video-params/rotate", mpv::FMT_INT64),
            (25, "audio-device-list", mpv::FMT_NODE),
            // 歌曲資訊(純音訊模式顯示標題、演出者、專輯;網路電台的目前歌名)
            (26, "metadata", mpv::FMT_NODE),
            // 網路串流緩衝進度百分比(0..=100)
            (27, "cache-buffering-state", mpv::FMT_INT64),
        ] {
            mpv.observe(id, name, fmt);
        }

        let wake_ctx = cc.egui_ctx.clone();
        let thumbs = ThumbWorker::spawn(api, Arc::new(move || wake_ctx.request_repaint()));

        let (clip_tx, clip_rx) = std::sync::mpsc::channel();
        let (scan_tx, scan_rx) = std::sync::mpsc::channel();
        let (yt_tx, yt_rx) = std::sync::mpsc::channel();
        let (sf_tx, sf_rx) = std::sync::mpsc::channel();
        let (sort_tx, sort_rx) = std::sync::mpsc::channel();
        let (sub_tx, sub_rx) = std::sync::mpsc::channel();
        // 30 天沒用到的字幕快取、登錄檔維護與異常結束殘留的預先解析檔:放到背景執行緒不卡首幀
        let _ = std::thread::Builder::new().name("startup-housekeep".into()).spawn(|| {
            subs::clean_cache();
            assoc::refresh_if_registered();
            native_host::refresh_if_registered();
            ytlist::clear_stale_prefetch();
        });
        let wake_ctx2 = cc.egui_ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx2.request_repaint());
        dbg_t("observe + thumb thread spawned");
        let show_default_prompt = settings.default_prompt == "ask" && !assoc::is_default();
        dbg_t("registry checks done");
        let settings_keymap = settings.keymap.clone();
        let mut app = App {
            mpv: Arc::new(mpv),
            gl: gl_state,
            redraw,
            tex_id: None,
            tex_raw,
            st: PState { volume: settings.volume, mute: settings.mute, speed: 1.0, chapter: -1, ..Default::default() },
            settings,
            resume: ResumeDb::load(),
            playlist: Vec::new(),
            idx: 0,
            cur_path: None,
            chapters: Vec::new(),
            media: Default::default(),
            zoom: 1.0,
            off: Vec2::ZERO,
            applied_view: (0.0, 0.0, 0.0),
            fullscreen: false,
            mini: None,
            mini_edge_press: false,
            rotate: 0,
            crop: None,
            crop_job: None,
            aspect: "-1".into(),
            bookmarks: bookmarks::BookmarkDb::load(),
            bm_prompt: None,
            show_bookmarks: false,
            history: history::HistoryDb::load(),
            show_history: false,
            history_filter: String::new(),
            history_missing: Default::default(),
            thumbstore,
            lib: Default::default(),
            os: Default::default(),
            sync: Default::default(),
            export: Default::default(),
            upd: Default::default(),
            appupd: Default::default(),
            last_activity: Instant::now(),
            ctrl_rect: Rect::NOTHING,
            show_playlist: false,
            show_help: false,
            error: None,
            osd: None,
            chap_osd: None,
            osd_fx: Default::default(),
            last_title: String::new(),
            drag_t: None,
            last_drag_seek: Instant::now(),
            last_drag_sent: -1.0,
            thumbs,
            thumb_cache: HashMap::new(),
            thumb_order: VecDeque::new(),
            last_thumb: None,
            last_thumb_req: i64::MIN,
            dbg_frames: 0,
            dbg_dump: std::env::var("SP_DEBUG_DUMP").ok(),
            dbg_thumb: std::env::var("SP_DEBUG_THUMB").ok().and_then(|s| s.parse().ok()),
            dbg_off: None,
            dbg_ptr: Pos2::ZERO,
            vrect: Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 360.0)),
            tracks: Vec::new(),
            aid: "auto".into(),
            sid: "auto".into(),
            sub_delay: 0.0,
            audio_delay: 0.0,
            sub_visible: true,
            ab: (None, None),
            clip: Arc::new(Mutex::new(None)),
            clip_tx,
            clip_rx,
            clip_busy: Arc::new(AtomicBool::new(false)),
            show_url: false,
            url_input: String::new(),
            url_focused: false,
            ytdlp: features::tool_path("yt-dlp"),
            last_errors: VecDeque::new(),
            quality_defaults: Vec::new(),
            adjust: [0.0; 4],
            hwdec_cur: String::new(),
            fs_anim: None,
            fs_pending: None,
            fs_saved: None,
            fs_inner_before: None,
            fs_exiting: None,
            fs_inner_now: None,
            fs_settle_until: None,
            fs_overlay: None,
            fs_overlay_drop_at: None,
            fs_snap: None,
            fs_snap_tex: None,
            fs_snap_needed: false,
            hwnd: 0,
            stream_thumb_pending: false,
            danmaku: None,
            sb: sponsor::State::new(),
            show_danmaku_settings: false,
            pos_at: Instant::now(),
            preview_last: None,
            stream_open_url: None,
            bili_cookie_used: false,
            bili_cookie_failed: false,
            yt_cookie_used: false,
            yt_cookie_failed: false,
            info: Default::default(),
            show_default_prompt,
            agc_gain: 0.0,
            eq_in_chain: false,
            af_stale: false,
            audio_devices: Vec::new(),
            agc_valid: false,
            agc_pending: false,
            agc_last: Instant::now(),
            af_debug_last: Instant::now(),
            ip_debug_last: Instant::now(),
            detected_hz: None,
            hz_check: None,
            scan_gen: 0,
            scan_tx,
            scan_rx,
            wake,
            scanning: false,
            sub_cache: HashMap::new(),
            subs_added_for: None,
            pl_filter: String::new(),
            pl_view: Vec::new(),
            pl_view_len: 0,
            pl_dirty: true,
            pl_scroll_to_current: false,
            cur_is_net: false,
            net_profile_set: false,
            net_defaults: Vec::new(),
            ipc_rx,
            ipc_last: None,
            ipc_burst: Vec::new(),
            is_angle,
            gl_version,
            gl_renderer,
            win_fix_done: false,
            win_settle: None,
            win_dirty: None,
            yt_titles: HashMap::new(),
            yt_gen: 0,
            yt_tx,
            yt_rx,
            yt_cancel: None,
            yt_loading: false,
            whisper: Default::default(),
            yt_sync_job: None,
            yt_fail_streak: 0,
            yt_ok_secs: 0,
            yt_prefetch: Vec::new(),
            prefetch_dir_cleaned: false,
            prefetch_tick: Instant::now(),
            yt_pending_subs: HashMap::new(),
            mpv_next: None,
            mpv_next_requested: false,
            advancing: None,
            audio_dead: None,
            video_stall: Default::default(),
            audio_stall: Default::default(),
            loaded_at: None,
            file_loaded_at: None,
            file_start_pos: 0.0,
            start_kick_pos: 0.0,
            start_kick_count: 0,
            load_start: "none".into(),
            cur_entry_id: None,
            yt_open_retries: 0,
            yt_open_retry_due: None,
            yt_prefetch_used: None,
            sf_gen: 0,
            sf_tx,
            sf_rx,
            sf_pending_start: None,
            vcodec: String::new(),
            stream_retry: None,
            net: Default::default(),
            yt_bitrates: HashMap::new(),
            reload_target_pos: None,
            av1_checked_for: None,
            tabs: Vec::new(),
            play_tab: 0,
            view_tab: 0,
            tabs_dirty: None,
            last_list_dirty: None,
            tabs_sig: (0, 0, 0),
            promote_check: Instant::now(),
            pl_rev_cache: None,
            ui_font_loaded: None,
            lyr_font_loaded: None,
            fonts_pending: None,
            tab_rename: None,
            pl_selected: Default::default(),
            pl_select_anchor: None,
            pl_undo: None,
            sort_tx,
            sort_rx,
            sort_busy: false,
            sub_autoselected_for: None,
            sub_user_off: false,
            sub_seen: Default::default(),
            sub_generated: Default::default(),
            sub_sources: HashMap::new(),
            sub_titles: HashMap::new(),
            sub_reloading: false,
            sub_needs_reload: Default::default(),
            sub_tx,
            sub_rx,
            show_trans_settings: false,
            local_install: None,
            local_test_rx: None,
            local_msg: String::new(),
            play_pos: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            video_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            key_input: String::new(),
            key_test_rx: None,
            key_test_msg: String::new(),
            show_sub_style: false,
            show_settings: false,
            settings_tab: Default::default(),
            settings_search: String::new(),
            confirm_reset_appearance: false,
            cmd_palette: Default::default(),
            toast: None,
            err_details_open: false,
            sys_theme_dark,
            sys_theme_last_check: Instant::now(),
            on_top_applied: None,
            secondary_sid: "no".into(),
            bil_lines: 1,
            sub_pos_set: 100,
            sub_lines: 0,
            sub_press: None,
            mouse: Default::default(),
            awake: Default::default(),
            upscale: Default::default(),
            settings_dirty: None,
            keymap: keymap::Keymap::build(&settings_keymap),
            key_editor: Default::default(),
            sleep: Default::default(),
            audio: Default::default(),
            remote_ui: Default::default(),
            wt: Default::default(),
            dbg_sort_step: 0,
            dbg_sort_logged: 0,
            dbg_sort_done: false,
        };
        // 還原保存的播放清單分頁(要在開啟命令列的檔案之前)
        app.init_tabs();
        dbg_t("App struct built (resume.json, tool_path)");
        app.init_after();
        substyle::apply(&app.mpv, &app.settings.sub_style);
        if app.settings.aspect_lock {
            app.aspect = app.settings.aspect.clone();
        }
        app.init_playlist_support();
        app.remote_init();
        app.apply_interpolation();
        app.apply_loop();
        dbg_t("init_after / playlist support / interpolation done");
        // 「重新啟動」:還原原本的所有分頁,在原本的清單接著播
        let restarted = std::env::var_os("SP_RESTORE_TABS").is_some() && app.restore_restart_tabs(files.first().map(PathBuf::as_path));
        if !restarted && !files.is_empty() {
            app.ipc_burst = files.clone();
            app.ipc_last = Some(Instant::now());
            // 看到一半的檔案就在保存的清單裡:沿用那個清單,不另開分頁
            if !app.continue_on_start(&files) {
                app.open_paths(files, false);
            }
            dbg_t("open_paths returned");
        }
        if let Ok(z) = std::env::var("SP_DEBUG_ZOOM") {
            // "倍率,x偏移比例,y偏移比例"(偏移為視訊區域寬高的比例)
            let v: Vec<f32> = z.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            if v.len() == 3 {
                app.dbg_off = Some((v[0].clamp(1.0, MAX_ZOOM), v[1], v[2]));
            }
        }
        if gfxplan::used_adapter_fallback() {
            let name = gfxplan::adapter_name(&app.gl_renderer).to_string();
            app.osd(tf!("預設的顯示卡無法使用,已改用 {name}", "The default GPU isn't available; using {name} instead"));
        }
        dbg_t("App::new returning");
        Ok(app)
    }
}

/// 設定值 → mpv 的 hwdec 清單(依序嘗試,失敗自動跳到下一個)。
///
/// 本程式用 OpenGL 繪圖;在 Windows 上 d3d11va / qsv 的「直通」模式需要 ANGLE(EGL)
/// 才能和 OpenGL 共用畫面,沒有時 mpv 會直接放棄硬體解碼。所以每個選項後面都接上
/// 對應的 -copy(複製模式:顯示卡解碼後複製回記憶體),確保真的用到顯示卡。
fn hwdec_value(s: &str) -> &'static str {
    match s {
        // 先試各種直通(零複製)模式,都不行再用複製模式:
        // - OpenGL 後端:NVDEC 可直通(CUDA↔OpenGL),D3D11VA / QSV 只能複製
        // - Direct3D 11(ANGLE)後端:D3D11VA 可直通,NVDEC 只能複製
        "nvdec" => "nvdec,d3d11va,nvdec-copy,d3d11va-copy",
        "d3d11va" => "d3d11va,d3d11va-copy",
        // Intel Quick Sync:一定使用 Intel 內顯的解碼單元(雙顯示卡筆電也一樣)
        "intel" => "qsv,d3d11va,qsv-copy,d3d11va-copy",
        "no" => "no",
        _ => "auto-safe",
    }
}

/// 依繪圖後端決定要載入的 hwdec interop(mpv 的 gpu-hwdec-interop)。
/// - ANGLE:只有 d3d11-egl 能用(D3D11VA / QSV 直通)
/// - OpenGL 且由 NVIDIA 繪圖:cuda(NVDEC 直通)
/// - 其他 OpenGL:沒有可用的直通方式,只用複製模式
fn hwdec_interop(is_angle: bool, gl_renderer: &str) -> &'static str {
    gfxplan::hwdec_interop(is_angle, gl_renderer)
}

/// mpv shader 快取資料夾(%LOCALAPPDATA%\SimplePlayer\shader-cache)。建立失敗就不使用快取。
fn shader_cache_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }?;
    let dir = base.join(if cfg!(windows) { "SimplePlayer" } else { "simpleplayer" }).join("shader-cache");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// ANGLE(libEGL.dll + libGLESv2.dll)是否和執行檔放在一起
pub(crate) fn angle_available() -> bool {
    if !cfg!(windows) {
        // 其他平台沒有 ANGLE;測試時可用環境變數模擬「EGL 優先」
        return std::env::var_os("SP_DEBUG_PREFER_EGL").is_some();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("libEGL.dll").is_file() && d.join("libGLESv2.dll").is_file()))
        .unwrap_or(false)
}

/// mpv 回報的 hwdec-current → 顯示用名稱
pub(crate) fn hwdec_label(cur: &str) -> String {
    if cur.is_empty() || cur == "no" {
        return t!("軟體解碼(CPU)", "Software decoding (CPU)").into();
    }
    let (base, copy) = match cur.strip_suffix("-copy") {
        Some(b) => (b, true),
        None => (cur, false),
    };
    let name = match base {
        "nvdec" | "cuda" => "NVIDIA NVDEC",
        "d3d11va" => "D3D11VA",
        "d3d12va" => "D3D12VA",
        "qsv" => "Intel Quick Sync",
        "dxva2" => "DXVA2",
        "vaapi" => "VA-API",
        "vulkan" => "Vulkan",
        other => other,
    };
    if copy {
        tf!("{name}(複製模式)", "{name} (copy mode)")
    } else {
        name.to_string()
    }
}

/// 命令列的相對路徑轉成絕對路徑(要在切換工作目錄之前做)。
/// 含 `:` 的不動:網址、mpv 協定(交給 sanitize_inputs 判斷是否拒絕)、`C:\...` 本來就是絕對路徑。
fn absolute_if_relative(p: PathBuf) -> PathBuf {
    if p.is_relative() && !p.to_string_lossy().contains(':') {
        std::path::absolute(&p).unwrap_or(p)
    } else {
        p
    }
}

fn fatal(msg: &str) {
    eprintln!("{msg}");
    #[cfg(windows)]
    {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(app_title())
            .set_description(msg)
            .show();
    }
}

/// Windows:限制 DLL 只從執行檔資料夾與系統資料夾載入,
/// 不再搜尋目前工作目錄與 PATH(防止 DLL 植入)。必須在載入任何 DLL 之前呼叫。
#[cfg(windows)]
fn harden_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, SetDllDirectoryW, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
        let empty: [u16; 1] = [0];
        SetDllDirectoryW(empty.as_ptr());
    }
}

fn main() {
    #[cfg(windows)]
    harden_dll_search();
    START.get_or_init(Instant::now);
    #[cfg(windows)]
    if std::env::var_os("SP_DEBUG_LOG").is_some() {
        if let Some(ms) = ms_since_process_creation() {
            eprintln!("[startup] process creation -> main(): {ms:.1} ms");
        }
    }
    dbg_t("main() entered");
    // 瀏覽器擴充功能 Native Messaging / 登錄命令:不載入 libmpv 與 GUI,處理完立刻結束
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if native_host::is_native_host_invocation(&raw_args) {
        native_host::run();
        return;
    }
    if raw_args.first().and_then(|a| a.to_str()) == Some("--register-browser-ext") {
        if let Err(e) = native_host::register() {
            fatal(&tf!("無法登錄瀏覽器擴充功能橋接:\n{e}", "Couldn't register the browser extension bridge:\n{e}"));
            std::process::exit(1);
        }
        return;
    }
    if raw_args.first().and_then(|a| a.to_str()) == Some("--unregister-browser-ext") {
        let _ = native_host::unregister();
        return;
    }
    // 更新播放器時,替換檔案之前先執行解開的新版做自我檢查
    if raw_args.first().and_then(|a| a.to_str()) == Some(appupdate::SELFTEST_ARG) {
        std::process::exit(appupdate::run_selftest());
    }
    // 手機遙控視窗的「允許連線」以系統管理員身分執行:只加防火牆規則就結束
    #[cfg(windows)]
    if matches!(raw_args.first().and_then(|a| a.to_str()), Some(firewall::ARG) | Some(firewall::ARG_PUBLIC)) {
        let include_public = raw_args.first().and_then(|a| a.to_str()) == Some(firewall::ARG_PUBLIC);
        if let Err(e) = firewall::apply(include_public) {
            fatal(&tf!("無法加入防火牆規則:\n{e}", "Couldn't add the firewall rule:\n{e}"));
            std::process::exit(1);
        }
        return;
    }
    #[cfg(feature = "alloc-stats")]
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(10));
        use std::sync::atomic::Ordering;
        eprintln!(
            "ALLOC rust_bytes={} rust_blocks={}",
            alloc_stats::BYTES.load(Ordering::Relaxed),
            alloc_stats::COUNT.load(Ordering::Relaxed)
        );
    });
    // --new / SP_INDEPENDENT:開一個完全獨立的播放器(不轉交、也不接收其他程式的檔案)
    let mut independent = std::env::var_os("SP_INDEPENDENT").is_some();
    let mut files: Vec<PathBuf> = Vec::new();
    for a in std::env::args_os().skip(1) {
        if a == "--new" {
            independent = true;
        } else {
            files.push(absolute_if_relative(PathBuf::from(a)));
        }
    }
    // 工作目錄改到執行檔所在資料夾。從檔案總管開啟時,工作目錄通常是影片所在的資料夾;
    // yt-dlp 找不到 deno 時會搜尋工作目錄(實測會執行那裡的 deno.exe),
    // 所以不能讓工作目錄停在來路不明的下載資料夾。相對路徑已在上一行轉成絕對路徑。
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let _ = std::env::set_current_dir(dir);
    }
    // 上次更新中斷或新版無法正常執行:還原(要在載入任何 DLL 之前)
    if appupdate::swap::on_start() {
        return;
    }
    let settings = Settings::load();
    i18n::apply(&settings.lang);
    dbg_t("settings loaded (1st)");

    // 繪圖後端:Direct3D 11(ANGLE)需要 libEGL.dll / libGLESv2.dll 和執行檔放在一起;
    // 找不到時 eframe 會自動用 OpenGL。要在建立任何執行緒之前設定環境變數。
    // 預設顯示卡是 NVIDIA 時也用 OpenGL(原因見 prefer_egl)。
    let want_d3d11 = settings.render_backend == "d3d11" && angle_available();
    let nvidia = want_d3d11 && gfxplan::default_gpu_is_nvidia();
    if gfxplan::prefer_egl(&settings.render_backend, angle_available(), nvidia) {
        std::env::set_var("EFRAME_GL_PREFER_EGL", "1");
    } else {
        // 「立即重新啟動」會繼承上一個程式的環境變數
        std::env::remove_var("EFRAME_GL_PREFER_EGL");
    }
    dbg_t(&format!("rendering backend chosen (default GPU is NVIDIA: {nvidia})"));
    #[cfg(windows)]
    gfxplan::install_adapter_fallback();

    // 已經有播放器在執行時,依設定決定「交給它播放(取代)」或「開新視窗」。
    // 檔案總管一次開啟多個檔案時會同時啟動很多個程式,所以「誰負責接收」要在
    // 載入 libmpv、建立視窗之前就決定;搶輸的就重試轉交。
    // 設定由新啟動的程式讀取,所以切換後立即生效,不必重新啟動已開著的播放器。
    let (tx, rx) = std::sync::mpsc::channel();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {
        if let Some(c) = IPC_CTX.get() {
            c.request_repaint();
        }
    });
    // 「重新啟動」時新程式不轉交給(正在結束的)舊程式,而是等它結束後接手
    let no_forward = std::env::var_os("SP_NO_FORWARD").is_some();
    // 取代模式用一直開著的 Main 通道;開新視窗模式用短暫的 Burst 通道,
    // 只合併「同一次多選開啟」的檔案,之後再開檔案就是另一個新視窗
    let (first, idle) = if settings.open_mode == "new_window" {
        (ipc::Channel::Burst, Some(Duration::from_millis(2000)))
    } else {
        (ipc::Channel::Main, None)
    };
    let mut served = false;
    // 開新視窗模式不再順便接下 Main 通道:每個視窗各自獨立,不會有「主視窗」接走別人的檔案
    for _ in 0..30 {
        if independent {
            break;
        }
        if !no_forward && ipc::try_forward(first, &files) {
            dbg_t("forwarded to running instance");
            return;
        }
        match ipc::serve(first, tx.clone(), wake.clone(), idle) {
            ipc::Serve::Ok => {
                served = true;
                break;
            }
            ipc::Serve::Failed => break, // 無法建立:照常啟動,只是不接收轉交
            ipc::Serve::Busy => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    dbg_t(&format!("ipc setup done (mode {}, independent: {independent}, receiving: {served})", settings.open_mode));
    let ipc_rx = served.then_some(rx);

    // 轉交出去的程式在上面就結束了,只有真的要開視窗的才佔號碼
    let want_slot = std::env::var("SP_SLOT").ok().and_then(|s| s.parse().ok());
    let slot = acquire_slot(want_slot);
    INSTANCE_SLOT.store(slot, std::sync::atomic::Ordering::Relaxed);
    dbg_t(&format!("single-instance check done (slot {slot})"));
    let startup_bili_cookies = features::bili_cookies(&settings);
    // 若設定了 Bilibili 瀏覽器 Cookies，背景預先載入一份到記憶體（絕不落地快取）供直連解析即時使用
    if let Some(c) = startup_bili_cookies.clone() {
        streamfast::warm_bili_cookies(c);
    }
    // 冷啟動並行加速:若是單一 YouTube / Bilibili 網址,在載入 libmpv 與建立視窗前立刻於背景啟動直連解析
    if files.len() == 1 && features::is_url_path(&files[0]) {
        let avoid = features::avoid_av1(&settings, &settings.av1_hw_gpu);
        streamfast::spawn_prefetch(files[0].clone(), settings.stream_quality.clone(), avoid, startup_bili_cookies);
    }
    // 上次下載好的新版 libmpv:載入之前換上
    mpvupdate::apply_pending();
    let api = match mpv::load_api() {
        Ok(a) => a,
        Err(e) => {
            if !appupdate::swap::trial_failed() {
                fatal(&e);
            }
            return;
        }
    };
    dbg_t("libmpv loaded (load_api)");
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(app_title())
        .with_inner_size([settings.win_w, settings.win_h])
        .with_maximized(settings.win_maximized);
    if let (Some(x), Some(y)) = (settings.win_x, settings.win_y) {
        // 第 2 個以後的視窗往右下錯開,不要整個疊在第一個上面(沒記錄位置時由系統自動錯開)
        let off = (slot % 10) as f32 * 32.0;
        viewport = viewport.with_position([x + off, y + off]);
    }
    let opts = eframe::NativeOptions {
        viewport: viewport
            .with_min_inner_size([480.0, 320.0])
            .with_icon(make_icon())
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    dbg_t("calling run_native (window + GL creation)");
    let res = eframe::run_native(
        "SimplePlayer",
        opts,
        Box::new(move |cc| match App::new(cc, api, settings, files, ipc_rx) {
            Ok(app) => Ok(Box::new(app) as Box<dyn eframe::App>),
            Err(e) => Err(e.into()),
        }),
    );
    if let Err(e) = res {
        if appupdate::swap::trial_failed() {
            return;
        }
        fatal(&tf!(
            "程式啟動失敗:\n{e}\n\n如果是顯示卡或 OpenGL 的錯誤,請先重新開機,再更新顯示卡驅動程式。",
            "The program failed to start:\n{e}\n\nIf this is a graphics or OpenGL error, restart the computer first, then update the graphics driver."
        ));
    } else {
        // 更新後第一次執行,在確認之前就正常關閉:也算能正常執行
        appupdate::swap::confirm();
    }
}
