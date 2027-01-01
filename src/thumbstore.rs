//! 看過的影片的縮圖:離開影片時存一張當下的畫面,給首頁、播放清單與播放記錄使用。
//! - 畫面取自播放器自己的 FBO(已含色調映射與字幕),在繪圖回呼裡縮小後讀回,不必另外解碼也不會卡住 mpv
//! - 播放中另外每 30 秒留一張在記憶體:離開時畫面剛好是黑的(片尾),就改存最近一張不黑的
//! - 存在 %LOCALAPPDATA%\SimplePlayer\thumbs\,檔名是路徑 / 網址的雜湊;只有播放記錄裡的項目會有縮圖,
//!   記錄刪除、清除或超過上限時一起刪除
//! - 檔案格式:"SPT1"、寬、高(u16)、接著 YCbCr 4:2:0(每像素 1.5 位元組)。大小固定,讀取時檢查長度即可
//! - 讀寫檔案、壓縮與解碼都在背景執行緒;材質有數量上限,看不到的先丟掉

use super::*;
use eframe::egui::epaint::RectShape;
use eframe::egui::{ColorImage, CornerRadius};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

const MAGIC: &[u8; 4] = b"SPT1";
const HEAD: usize = 8;
/// 縮圖最大寬高
const MAX_W: usize = 320;
const MAX_H: usize = 240;
const EXT: &str = "spt";
/// 資料夾的上限(平常由播放記錄的 300 筆上限控制,這裡是保險)
const MAX_FILES: usize = 300;
const MAX_BYTES: u64 = 60 * 1024 * 1024;
/// 記憶體裡保留的材質數(這一幀正在顯示的不受限制)
const MAX_TEX: usize = 96;
/// 排隊等待讀取的上限:快速捲動時跳過已經捲過去的
const MAX_QUEUE: usize = 48;
/// 播放中留候選畫面的間隔
const KEEP_EVERY: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// 影像處理(純函式)
// ---------------------------------------------------------------------------

/// 縮圖:RGB,每像素 3 位元組
#[derive(Clone, Debug, PartialEq)]
struct Pic {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

/// 依畫面比例決定縮圖大小(放進 320×240、寬高都是偶數);太扁或太小的畫面不存
fn fit_dims(w: f32, h: f32) -> Option<(usize, usize)> {
    if !(w.is_finite() && h.is_finite()) || w < 16.0 || h < 16.0 {
        return None;
    }
    let s = (MAX_W as f32 / w).min(MAX_H as f32 / h);
    let even = |v: f32, max: usize| (((v / 2.0).round() as usize) * 2).min(max);
    let (tw, th) = (even(w * s, MAX_W), even(h * s, MAX_H));
    (tw >= 16 && th >= 16).then_some((tw, th))
}

/// 兩倍大的 RGBA → 縮圖大小的 RGB(每 2×2 平均)
fn halve(w2: usize, h2: usize, rgba: &[u8]) -> Option<Pic> {
    if rgba.len() != w2 * h2 * 4 || !w2.is_multiple_of(2) || !h2.is_multiple_of(2) {
        return None;
    }
    let (w, h) = (w2 / 2, h2 / 2);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let i = (y * 2 * w2 + x * 2) * 4;
            let j = i + w2 * 4;
            for c in 0..3 {
                let s = rgba[i + c] as u32 + rgba[i + 4 + c] as u32 + rgba[j + c] as u32 + rgba[j + 4 + c] as u32;
                rgb.push(((s + 2) / 4) as u8);
            }
        }
    }
    Some(Pic { w, h, rgb })
}

/// 幾乎全黑(片頭淡入、片尾):亮的像素不到 2%
fn near_black(p: &Pic) -> bool {
    let bright = p.rgb.as_chunks::<3>().0.iter().filter(|c| c[0] as u32 * 2 + c[1] as u32 * 5 + c[2] as u32 > 30 * 8).count();
    bright * 50 < p.w * p.h
}

fn encode(p: &Pic) -> Vec<u8> {
    let (w, h) = (p.w, p.h);
    let mut out = Vec::with_capacity(HEAD + w * h * 3 / 2);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        [p.rgb[i] as f32, p.rgb[i + 1] as f32, p.rgb[i + 2] as f32]
    };
    let q = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = px(x, y);
            out.push(q(0.299 * r + 0.587 * g + 0.114 * b));
        }
    }
    let chroma = |x: usize, y: usize| {
        let mut m = [0.0f32; 3];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            for (a, v) in m.iter_mut().zip(px(x * 2 + dx, y * 2 + dy)) {
                *a += v / 4.0;
            }
        }
        m
    };
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let [r, g, b] = chroma(x, y);
            out.push(q(128.0 - 0.168_736 * r - 0.331_264 * g + 0.5 * b));
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let [r, g, b] = chroma(x, y);
            out.push(q(128.0 + 0.5 * r - 0.418_688 * g - 0.081_312 * b));
        }
    }
    out
}

/// 檔案內容 → 影像。標頭、大小、長度不符(損毀)就回傳 None
fn decode(d: &[u8]) -> Option<ColorImage> {
    if d.len() < HEAD || &d[..4] != MAGIC {
        return None;
    }
    let w = u16::from_le_bytes([d[4], d[5]]) as usize;
    let h = u16::from_le_bytes([d[6], d[7]]) as usize;
    if !(2..=MAX_W).contains(&w) || !(2..=MAX_H).contains(&h) || !w.is_multiple_of(2) || !h.is_multiple_of(2) || d.len() != HEAD + w * h * 3 / 2 {
        return None;
    }
    let (luma, c) = d[HEAD..].split_at(w * h);
    let (cb, cr) = c.split_at(w * h / 4);
    let q = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let l = luma[y * w + x] as f32;
            let i = y / 2 * (w / 2) + x / 2;
            let (b, r) = (cb[i] as f32 - 128.0, cr[i] as f32 - 128.0);
            px.push(Color32::from_rgb(q(l + 1.402 * r), q(l - 0.344_136 * b - 0.714_136 * r), q(l + 1.772 * b)));
        }
    }
    Some(ColorImage::new([w, h], px))
}

// ---------------------------------------------------------------------------
// 檔案(背景執行緒)
// ---------------------------------------------------------------------------

fn dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }?;
    Some(base.join(if cfg!(windows) { "SimplePlayer" } else { "simpleplayer" }).join("thumbs"))
}

/// 路徑 / 網址 → 檔名(只有雜湊,看不出播過什麼)
fn file_name(path: &str) -> String {
    let h = Sha256::digest(path.as_bytes());
    format!("{}.{EXT}", util::hex(&h[..16]))
}

fn read(path: &str) -> Option<ColorImage> {
    let f = dir()?.join(file_name(path));
    let len = std::fs::metadata(&f).ok()?.len();
    if len > (HEAD + MAX_W * MAX_H * 3 / 2) as u64 {
        return None;
    }
    decode(&std::fs::read(&f).ok()?)
}

fn write(path: &str, p: &Pic) -> std::io::Result<()> {
    let d = dir().ok_or(std::io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(&d)?;
    let f = d.join(file_name(path));
    // 暫存檔名含 PID:多個播放器同時寫同一個檔案時不會寫到同一個暫存檔
    let tmp = f.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, encode(p))?;
    std::fs::rename(&tmp, &f).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

struct FileInfo {
    name: String,
    size: u64,
    /// 多久以前寫的(秒)
    age: u64,
}

/// 要刪掉的檔案:不在播放記錄裡的、中斷留下的暫存檔,以及超過上限時最舊的
fn to_delete(mut files: Vec<FileInfo>, live: &HashSet<String>, max_files: usize, max_bytes: u64) -> Vec<String> {
    files.sort_by_key(|f| f.age);
    let (mut n, mut bytes, mut out) = (0usize, 0u64, Vec::new());
    for f in files {
        if f.name.ends_with(".tmp") {
            // 別的播放器可能正在寫
            if f.age > 3600 {
                out.push(f.name);
            }
            continue;
        }
        if !live.contains(&f.name) || n >= max_files || bytes + f.size > max_bytes {
            out.push(f.name);
        } else {
            n += 1;
            bytes += f.size;
        }
    }
    out
}

/// 整理資料夾。先列檔案再讀播放記錄:記錄一定比縮圖先寫入,別的播放器剛存的縮圖不會被當成多餘的
fn sweep() {
    let Some(d) = dir() else { return };
    let Ok(rd) = std::fs::read_dir(&d) else { return };
    let files: Vec<FileInfo> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let age = m.modified().ok().and_then(|t| t.elapsed().ok()).map_or(0, |a| a.as_secs());
            m.is_file().then(|| FileInfo { name: e.file_name().to_string_lossy().into_owned(), size: m.len(), age })
        })
        .collect();
    let live: HashSet<String> = store::with_file_lock("history", || history::HistoryDb::load().items().iter().map(|i| file_name(&i.path)).collect()).unwrap_or_default();
    if live.is_empty() {
        return; // 清除記錄時已經刪過;這裡多半是記錄檔讀不到,不能把縮圖當成多餘的
    }
    let gone = to_delete(files, &live, MAX_FILES, MAX_BYTES);
    dbg_t(&format!("thumbstore: sweep removed {} files", gone.len()));
    for n in gone {
        let _ = std::fs::remove_file(d.join(n));
    }
}

// ---------------------------------------------------------------------------
// 背景執行緒
// ---------------------------------------------------------------------------

/// 從畫面讀回的影像(縮圖的兩倍大)
struct Shot {
    path: Arc<str>,
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

enum Msg {
    /// 播放中的候選畫面:不黑就留在記憶體
    Keep(Shot),
    /// 離開影片:存檔
    Leave(Shot),
    Load(String),
    Remove(Vec<String>),
    Clear,
    Quit,
}

enum Done {
    Loaded(String, Option<ColorImage>),
    /// 排隊太久先跳過(還看得到的話會再要一次),或檔案有新內容
    Stale(String),
}

fn worker(rx: Receiver<Msg>, tx: Sender<Done>, wake: impl Fn()) {
    let mut kept: Option<(Arc<str>, Pic)> = None;
    let mut queue: Vec<String> = Vec::new();
    let mut swept = false;
    let send = |d: Done| {
        let _ = tx.send(d);
        wake();
    };
    loop {
        // 有東西要讀就不等;第一次閒下來時整理資料夾
        let first = if !queue.is_empty() {
            rx.try_recv().ok()
        } else if swept {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            }
        } else {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => {
                    swept = true;
                    sweep();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        for m in first.into_iter().chain(rx.try_iter()) {
            match m {
                Msg::Keep(s) => {
                    if let Some(p) = halve(s.w, s.h, &s.rgba).filter(|p| !near_black(p)) {
                        kept = Some((s.path, p));
                    }
                }
                Msg::Leave(s) => {
                    let last = kept.take().filter(|(p, _)| *p == s.path).map(|(_, p)| p);
                    let now = halve(s.w, s.h, &s.rgba).filter(|p| !near_black(p));
                    let kind = if now.is_some() { "current" } else { "kept" };
                    if let Some(p) = now.or(last) {
                        let ok = write(&s.path, &p);
                        dbg_t(&format!("thumbstore: saved {kind} {}x{} ok={}", p.w, p.h, ok.is_ok()));
                        send(Done::Stale(s.path.to_string()));
                    } else {
                        dbg_t("thumbstore: black picture not saved");
                    }
                }
                Msg::Load(p) => {
                    queue.push(p);
                    if queue.len() > MAX_QUEUE {
                        send(Done::Stale(queue.remove(0)));
                    }
                }
                Msg::Remove(paths) => {
                    if let Some(d) = dir() {
                        for p in &paths {
                            let _ = std::fs::remove_file(d.join(file_name(p)));
                        }
                        dbg_t(&format!("thumbstore: removed {}", paths.len()));
                    }
                    kept = kept.filter(|(k, _)| !paths.iter().any(|p| **p == **k));
                }
                Msg::Clear => {
                    kept = None;
                    if let Some(rd) = dir().and_then(|d| std::fs::read_dir(d).ok()) {
                        for e in rd.flatten() {
                            if e.path().extension().is_some_and(|x| x == EXT || x == "tmp") {
                                let _ = std::fs::remove_file(e.path());
                            }
                        }
                    }
                    dbg_t("thumbstore: cleared");
                }
                Msg::Quit => return,
            }
        }
        // 最後要求的(正在看的)先讀,一次一張,中間可以處理新的要求
        if let Some(p) = queue.pop() {
            let img = read(&p);
            send(Done::Loaded(p, img));
        }
    }
}

// ---------------------------------------------------------------------------
// 介面端
// ---------------------------------------------------------------------------

struct Entry {
    /// None = 還在讀,或沒有縮圖
    tex: Option<TextureHandle>,
    used: u64,
}

#[derive(Default)]
struct Cache {
    map: HashMap<String, Entry>,
    n: u64,
}

/// 看不到的材質超過上限時,丟掉最久沒用的(順便限制負快取上限)
fn evict(map: &HashMap<String, Entry>, now: u64, max: usize) -> Vec<String> {
    if map.len() <= max {
        return Vec::new();
    }
    let mut v: Vec<(&String, u64)> = map.iter().filter(|(_, e)| e.tex.is_some()).map(|(k, e)| (k, e.used)).collect();
    let mut drop_keys = Vec::new();
    if v.len() > max {
        let over = v.len() - max;
        v.sort_by_key(|(_, u)| *u);
        drop_keys.extend(v.into_iter().take(over).filter(|(_, u)| *u + 1 < now).map(|(k, _)| k.clone()));
    }
    if map.len() > max * 4 {
        let mut neg: Vec<(&String, u64)> = map.iter().filter(|(_, e)| e.tex.is_none()).map(|(k, e)| (k, e.used)).collect();
        if neg.len() > max * 2 {
            let over = neg.len() - max * 2;
            neg.sort_by_key(|(_, u)| *u);
            drop_keys.extend(neg.into_iter().take(over).filter(|(_, u)| *u + 1 < now).map(|(k, _)| k.clone()));
        }
    }
    drop_keys
}

pub(crate) struct Store {
    tx: Sender<Msg>,
    rx: Receiver<Done>,
    join: Option<std::thread::JoinHandle<()>>,
    cache: RefCell<Cache>,
}

impl Store {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx_w) = mpsc::channel();
        let (tx_w, rx) = mpsc::channel();
        let join = std::thread::Builder::new().name("thumbstore".into()).spawn(move || worker(rx_w, tx_w, move || ctx.request_repaint())).ok();
        Self { tx, rx, join, cache: Default::default() }
    }

    /// 給 GlState 的那一半
    pub fn gl_side(&self) -> GlThumb {
        GlThumb { tx: self.tx.clone(), tag: None, view: [0.0; 4], leave: false, shots: 0, last: Instant::now(), staged: None }
    }

    /// 這個項目的縮圖;還沒讀好或沒有時為 None(讀好後會自動重畫)。
    /// 只對播放記錄裡有的項目呼叫:其他的一定沒有縮圖
    pub fn tex(&self, ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
        let now = ctx.cumulative_pass_nr();
        let mut c = self.cache.borrow_mut();
        while let Ok(d) = self.rx.try_recv() {
            match d {
                Done::Stale(p) => {
                    c.map.remove(&p);
                }
                Done::Loaded(p, img) => {
                    let Some(e) = c.map.get_mut(&p) else { continue };
                    let opt = TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
                    e.tex = img.map(|i| ctx.load_texture("thumbstore", i, opt));
                }
            }
        }
        if c.n != now {
            c.n = now;
            for k in evict(&c.map, now, MAX_TEX) {
                c.map.remove(&k);
            }
        }
        if let Some(e) = c.map.get_mut(path) {
            e.used = now;
            return e.tex.clone();
        }
        c.map.insert(path.to_string(), Entry { tex: None, used: now });
        let _ = self.tx.send(Msg::Load(path.to_string()));
        None
    }

    /// 重新讀取全部(其他播放器視窗可能存了新的)
    pub fn refresh(&self) {
        self.cache.borrow_mut().map.clear();
    }

    pub fn remove(&self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let mut c = self.cache.borrow_mut();
        for p in &paths {
            c.map.remove(p);
        }
        let _ = self.tx.send(Msg::Remove(paths));
    }

    pub fn clear(&self) {
        self.refresh();
        let _ = self.tx.send(Msg::Clear);
    }

    /// 關閉程式:等最後一張寫完
    pub fn finish(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        if let Some(j) = self.join.take() {
            let t = Instant::now();
            let _ = j.join();
            dbg_t(&format!("thumbstore: finished in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0));
        }
    }

    pub fn debug(&self) -> String {
        let c = self.cache.borrow();
        format!("entries={} textures={}", c.map.len(), c.map.values().filter(|e| e.tex.is_some()).count())
    }
}

// ---------------------------------------------------------------------------
// 從畫面擷取(在 GL context 有效的地方呼叫)
// ---------------------------------------------------------------------------

pub(crate) struct GlThumb {
    tx: Sender<Msg>,
    /// FBO 裡的畫面是哪個檔案的,以及影片在 FBO 裡的範圍(左、上、右、下,0..1)
    tag: Option<Arc<str>>,
    view: [f32; 4],
    /// 離開影片了:下一次重畫之前先把 FBO 裡的畫面存起來
    leave: bool,
    shots: u32,
    last: Instant,
    /// 已經縮小、還沒讀回的候選畫面
    staged: Option<Staged>,
}

/// 縮小後複製到緩衝區(PBO)的畫面
struct Staged {
    path: Arc<str>,
    buf: glow::Buffer,
    w: usize,
    h: usize,
    renders: u32,
}

/// 這一幀畫的是什麼(`App::thumb_frame`)
pub(crate) struct FrameInfo {
    path: Option<Arc<str>>,
    view: [f32; 4],
    keep: bool,
}

/// 把 FBO 裡的影片範圍縮成縮圖的兩倍大,請顯示卡複製到緩衝區(不等它完成)
fn stage(gl: &glow::Context, st: &GlState) -> Option<Staged> {
    if gl.version().major < 3 {
        return None; // 沒有 glBlitFramebuffer
    }
    let path = st.thumb.tag.clone()?;
    let (fw, fh) = (st.size.0 as f32, st.size.1 as f32);
    let [x0, y0, x1, y1] = st.thumb.view;
    let (sx0, sy0, sx1, sy1) = ((x0 * fw) as i32, (y0 * fh) as i32, (x1 * fw) as i32, (y1 * fh) as i32);
    let (tw, th) = fit_dims((sx1 - sx0) as f32, (sy1 - sy0) as f32)?;
    let (w, h) = (tw * 2, th * 2);
    unsafe {
        let tex = gl.create_texture().ok()?;
        let Ok(fbo) = gl.create_framebuffer() else {
            gl.delete_texture(tex);
            return None;
        };
        alloc_texture(gl, tex, w as i32, h as i32, gfxplan::FboFmt::Rgba8);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(st.fbo));
        gl.blit_framebuffer(sx0, sy0, sx1, sy1, 0, 0, w as i32, h as i32, glow::COLOR_BUFFER_BIT, glow::LINEAR);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
        let buf = gl.create_buffer().ok();
        if buf.is_some() {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, buf);
            gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, (w * h * 4) as i32, glow::STREAM_READ);
            gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::BufferOffset(0));
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.delete_framebuffer(fbo);
        gl.delete_texture(tex);
        Some(Staged { path, buf: buf?, w, h, renders: 0 })
    }
}

/// 讀回縮小後的畫面並釋放緩衝區
fn read_back(gl: &glow::Context, s: Staged) -> Option<Shot> {
    let t = Instant::now();
    let n = s.w * s.h * 4;
    let rgba = unsafe {
        // 任何一步失敗都放棄這一張
        let mut ok = true;
        while gl.get_error() != glow::NO_ERROR {
            ok = false;
        }
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(s.buf));
        let p = gl.map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, n as i32, glow::MAP_READ_BIT);
        let v = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n).to_vec() };
        if !p.is_null() {
            gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
        }
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.delete_buffer(s.buf);
        Some(v).filter(|v| ok && v.len() == n)
    };
    dbg_t(&format!("thumbstore: read back {}x{} ok={} in {:.2} ms", s.w, s.h, rgba.is_some(), t.elapsed().as_secs_f64() * 1000.0));
    Some(Shot { path: s.path, w: s.w, h: s.h, rgba: rgba? })
}

/// 繪圖回呼一開始(FBO 還是上一個畫面)與關閉程式(`f` = None)時呼叫
pub(crate) fn save_pending(gl: &glow::Context, st: &mut GlState, back: Option<glow::Framebuffer>, f: Option<&FrameInfo>) {
    if !std::mem::take(&mut st.thumb.leave) {
        if f.is_none() {
            if let Some(s) = st.thumb.staged.take() {
                unsafe { gl.delete_buffer(s.buf); }
            }
        } else if let Some(f) = f.filter(|f| f.path == st.thumb.tag) {
            // 封面的邊界、縮放等是非同步套用的:畫面沒有重畫時也要跟上最新的範圍
            st.thumb.view = f.view;
        }
        return;
    }
    if let Some(s) = st.thumb.staged.take().and_then(|s| read_back(gl, s)) {
        let _ = st.thumb.tx.send(Msg::Keep(s));
    }
    if let Some(s) = stage(gl, st).and_then(|s| read_back(gl, s)) {
        let _ = st.thumb.tx.send(Msg::Leave(s));
    }
    st.thumb.tag = None;
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, back);
        gl.enable(glow::SCISSOR_TEST);
    }
}

/// mpv 剛畫好一格之後呼叫:記下這是誰的畫面,並定期留一張候選。呼叫端之後會重設 FBO 與 scissor
pub(crate) fn after_render(gl: &glow::Context, st: &mut GlState, f: &FrameInfo) {
    if st.thumb.tag != f.path {
        st.thumb.tag = f.path.clone();
        st.thumb.shots = 0;
        st.thumb.last = Instant::now();
    }
    st.thumb.view = f.view;
    // 縮小後隔幾格才讀回:顯示卡已經畫完,不會為了等它而掉格
    if let Some(s) = st.thumb.staged.as_mut() {
        s.renders += 1;
        if s.renders >= 4 {
            if let Some(s) = st.thumb.staged.take().and_then(|s| read_back(gl, s)) {
                let _ = st.thumb.tx.send(Msg::Keep(s));
            }
        }
        return;
    }
    // 開始後 1 秒、再 5 秒、之後每 30 秒
    let wait = [Duration::from_secs(1), Duration::from_secs(5)].get(st.thumb.shots as usize).copied().unwrap_or(KEEP_EVERY);
    if f.keep && st.thumb.tag.is_some() && st.thumb.last.elapsed() >= wait {
        st.thumb.shots += 1;
        st.thumb.last = Instant::now();
        let t = Instant::now();
        st.thumb.staged = stage(gl, st);
        dbg_t(&format!("thumbstore: staged in {:.2} ms", t.elapsed().as_secs_f64() * 1000.0));
    }
}

/// 影片在畫面上的範圍(0..1);`margins` 是純音訊畫面把封面縮到一邊的留白(左、右、上、下)
fn video_part(rect: Rect, margins: [f64; 4], shown: (i64, i64), zoom: f32, off: Vec2) -> [f32; 4] {
    let (rw, rh) = (rect.width(), rect.height());
    if rw < 1.0 || rh < 1.0 {
        return [0.0; 4];
    }
    let m = margins.map(|v| v as f32);
    let inner = Rect::from_min_max(
        Pos2::new(rect.min.x + rw * m[0], rect.min.y + rh * m[2]),
        Pos2::new(rect.max.x - rw * m[1], rect.max.y - rh * m[3]),
    );
    let size = if shown.0 > 0 && shown.1 > 0 {
        let (dw, dh) = (shown.0 as f32, shown.1 as f32);
        Vec2::new(dw, dh) * (inner.width() / dw).min(inner.height() / dh)
    } else {
        inner.size()
    };
    let v = Rect::from_center_size(inner.center() + off, size * zoom).intersect(rect);
    [(v.min.x - rect.min.x) / rw, (v.min.y - rect.min.y) / rh, (v.max.x - rect.min.x) / rw, (v.max.y - rect.min.y) / rh].map(|a| a.clamp(0.0, 1.0))
}

impl App {
    /// 給繪圖回呼:這一幀畫的是哪個檔案、影片在畫面上的哪裡
    pub(crate) fn thumb_frame(&self, rect: Rect) -> FrameInfo {
        // 只播聲音(沒有封面)時沒有畫面可存
        let audio = self.audio_mode();
        let on = self.st.loaded && audio != Some(false);
        let path = self.cur_path.as_ref().filter(|_| on).map(|p| Arc::from(&*p.to_string_lossy()));
        let margins = if audio.is_some() { self.audio.margins } else { [0.0; 4] };
        FrameInfo { path, view: video_part(rect, margins, self.st.shown(), self.zoom, self.off), keep: self.settings.history_enabled && audio.is_none() }
    }

    /// 離開影片(已記入播放記錄之後呼叫):要求把還在 FBO 裡的畫面存起來。
    /// 視窗縮小時換了檔案,FBO 裡是更早的影片,標記不同就不存
    pub(crate) fn thumb_leave(&self) {
        // 剛開就關的不算播過,畫面也可能還沒出來(loaded_at 在確定開始播放後會清掉)
        if self.loaded_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let Some(p) = self.cur_path.as_ref() else { return };
        if let Ok(mut st) = self.gl.lock() {
            st.thumb.leave |= st.thumb.tag.as_deref() == Some(&*p.to_string_lossy());
        }
    }
}

// ---------------------------------------------------------------------------
// 繪製(首頁、播放清單、播放記錄共用)
// ---------------------------------------------------------------------------

/// 沒有縮圖時的圖示
pub(crate) fn placeholder_icon(p: &Path) -> ui_kit::Icon {
    if is_audio(p) {
        ui_kit::Icon::Lyrics
    } else if is_url_path(p) {
        ui_kit::Icon::Link
    } else {
        ui_kit::Icon::Video
    }
}

/// 縮圖:寬的填滿裁切,直的 / 方的完整顯示在深色底上;`frac` = 下緣的觀看進度
pub(crate) fn paint_picture(p: &egui::Painter, th: &crate::theme::Theme, rect: Rect, tex: Option<&TextureHandle>, icon: ui_kit::Icon, dim: bool, frac: Option<f32>) {
    let pal = th.palette;
    let radius = CornerRadius::same(th.radius.sm);
    let tint = if dim { Color32::from_gray(90) } else { Color32::WHITE };
    match tex {
        Some(t) => {
            let s = t.size_vec2();
            let (ta, ra) = (s.x / s.y.max(1.0), rect.width() / rect.height().max(1.0));
            if ta >= 1.3 {
                let (u, v) = if ta > ra { (ra / ta, 1.0) } else { (1.0, ta / ra) };
                let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), Vec2::new(u, v));
                p.add(RectShape::filled(rect, radius, tint).with_texture(t.id(), uv));
            } else {
                p.rect_filled(rect, radius, Color32::from_gray(16));
                let r = Rect::from_center_size(rect.center(), Vec2::new((rect.height() * ta).min(rect.width()), rect.height()));
                p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
            }
        }
        None => {
            p.rect_filled(rect, radius, pal.surface_alt);
            let ir = Rect::from_center_size(rect.center(), Vec2::splat((rect.height() * 0.38).clamp(16.0, 44.0)));
            ui_kit::paint_icon(p, ir, icon, pal.text_weak.gamma_multiply(if dim { 0.35 } else { 0.6 }));
        }
    }
    if let Some(f) = frac.filter(|f| *f > 0.0) {
        let bh = (rect.height() * 0.035).clamp(3.0, 5.0);
        let track = Rect::from_min_max(Pos2::new(rect.left() + 5.0, rect.bottom() - bh - 4.0), Pos2::new(rect.right() - 5.0, rect.bottom() - 4.0));
        p.rect_filled(track.expand(1.0), bh, Color32::from_black_alpha(120));
        p.rect_filled(track, bh, Color32::from_white_alpha(110));
        p.rect_filled(Rect::from_min_size(track.min, Vec2::new((track.width() * f).max(bh), bh)), bh, pal.accent);
    }
}

/// 最多 `rows` 行、放不下時以「…」結尾的文字
pub(crate) fn elided(ui: &egui::Ui, text: &str, size: f32, col: Color32, width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(size), col, width);
    job.wrap = wrap(width, rows);
    ui.fonts_mut(|f| f.layout_job(job))
}

pub(crate) fn wrap(width: f32, rows: usize) -> egui::text::TextWrapping {
    egui::text::TextWrapping { max_width: width.max(16.0), max_rows: rows, break_anywhere: rows == 1, overflow_character: Some('…') }
}

/// 縮圖列的高度:兩行標題 + 一行說明,至少 64
pub(crate) fn row_height(th: &crate::theme::Theme) -> f32 {
    (th.type_scale[1] * 2.7 + th.type_scale[0] * 1.4 + 12.0).max(64.0).ceil()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Pic {
        let rgb = (0..w * h).flat_map(|i| f(i % w, i / w)).collect();
        Pic { w, h, rgb }
    }

    #[test]
    fn dims_fit_and_are_even() {
        assert_eq!(fit_dims(1920.0, 1080.0), Some((320, 180)));
        assert_eq!(fit_dims(1080.0, 1920.0), Some((136, 240)));
        assert_eq!(fit_dims(1920.0, 803.0), Some((320, 134)));
        assert_eq!(fit_dims(64.0, 64.0), Some((240, 240)));
        for (w, h) in [(4000.0, 20.0), (0.0, 100.0), (f32::NAN, 100.0), (8.0, 8.0)] {
            assert_eq!(fit_dims(w, h), None, "{w}x{h}");
        }
    }

    #[test]
    fn round_trip_keeps_colours() {
        let cols = [[250, 20, 30], [10, 200, 40], [20, 40, 240], [255, 255, 255], [0, 0, 0], [128, 128, 128]];
        let p = pic(48, 32, |x, _| cols[x / 8]);
        let d = encode(&p);
        assert_eq!(d.len(), HEAD + 48 * 32 * 3 / 2);
        let img = decode(&d).unwrap();
        assert_eq!(img.size, [48, 32]);
        for (i, c) in cols.iter().enumerate() {
            let got = img.pixels[16 * 48 + i * 8 + 3];
            for (a, b) in [got.r(), got.g(), got.b()].iter().zip(c) {
                assert!(a.abs_diff(*b) <= 3, "{got:?} {c:?}");
            }
        }
    }

    #[test]
    fn corrupt_files_are_rejected() {
        let good = encode(&pic(32, 16, |_, _| [9, 9, 9]));
        assert!(decode(&good).is_some());
        for n in 0..good.len() {
            assert!(decode(&good[..n]).is_none());
        }
        let mut long = good.clone();
        long.push(0);
        assert!(decode(&long).is_none());
        for (w, h) in [(0u16, 0u16), (0, 16), (65535, 65535), (33, 16), (32, 15), (322, 2), (2, 242)] {
            let mut d = good.clone();
            d[4..6].copy_from_slice(&w.to_le_bytes());
            d[6..8].copy_from_slice(&h.to_le_bytes());
            assert!(decode(&d).is_none(), "{w}x{h}");
        }
        assert!(decode(b"\x89PNG\r\n\x1a\n").is_none());
    }

    #[test]
    fn halving_averages() {
        let rgba: Vec<u8> = [0u8, 100, 200, 255, 100, 100, 200, 255, 0, 100, 200, 255, 100, 100, 200, 255].to_vec();
        assert_eq!(halve(2, 2, &rgba).unwrap().rgb, vec![50, 100, 200]);
        assert!(halve(2, 2, &rgba[..12]).is_none());
        assert!(halve(3, 2, &[0; 24]).is_none());
    }

    #[test]
    fn black_detection() {
        assert!(near_black(&pic(320, 180, |_, _| [6, 6, 8])));
        // 黑底上一小行字幕仍然算黑
        assert!(near_black(&pic(320, 180, |x, y| if y == 160 && x < 200 { [255; 3] } else { [0; 3] })));
        assert!(!near_black(&pic(320, 180, |x, _| if x < 40 { [90, 60, 40] } else { [0; 3] })));
        assert!(!near_black(&pic(320, 180, |_, _| [255; 3])));
    }

    #[test]
    fn names_are_stable_hashes() {
        let a = file_name(r"C:\v\a.mp4");
        assert_eq!(a, file_name(r"C:\v\a.mp4"));
        assert_ne!(a, file_name(r"C:\v\b.mp4"));
        assert_eq!(a.len(), 32 + 1 + EXT.len());
    }

    #[test]
    fn sweep_rules() {
        let f = |n: &str, size, age| FileInfo { name: n.into(), size, age };
        let live: HashSet<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let files = || vec![f("a", 10, 5), f("b", 10, 1), f("c", 10, 9), f("orphan", 10, 0), f("x.1.tmp", 1, 4000), f("y.2.tmp", 1, 3)];
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        assert_eq!(sorted(to_delete(files(), &live, 10, 100)), ["orphan", "x.1.tmp"]);
        assert_eq!(sorted(to_delete(files(), &live, 2, 100)), ["c", "orphan", "x.1.tmp"]);
        assert_eq!(sorted(to_delete(files(), &live, 10, 15)), ["a", "c", "orphan", "x.1.tmp"]);
    }

    #[test]
    fn video_area_excludes_bars() {
        let r = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(1000.0, 1000.0));
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        // 16:9 放進正方形:上下黑邊
        assert!(near(video_part(r, [0.0; 4], (1600, 900), 1.0, Vec2::ZERO), [0.0, 0.21875, 1.0, 0.78125]));
        // 放大後超出畫面的部分不算
        assert!(near(video_part(r, [0.0; 4], (1600, 900), 4.0, Vec2::ZERO), [0.0, 0.0, 1.0, 1.0]));
        // 封面縮在左邊
        assert!(near(video_part(r, [0.1, 0.5, 0.3, 0.3], (500, 500), 1.0, Vec2::ZERO), [0.1, 0.3, 0.5, 0.7]));
    }
}
