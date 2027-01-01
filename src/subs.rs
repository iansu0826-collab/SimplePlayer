//! 字幕:自動選擇繁體中文字幕、簡體字幕檔轉繁體(台灣用語)。
//!
//! 轉換只處理外部的文字字幕檔(SRT / ASS / SSA / VTT / SMI / LRC):
//! 讀檔 → 判斷是不是簡體 → OpenCC s2twp(簡體 → 繁體,台灣用語:软件→軟體、视频→影片)→
//! 寫到快取資料夾 → 以新的字幕軌加入(原本的字幕軌保留)。
//! 影片內嵌的字幕 libmpv 無法整條取出,不在這裡處理。

use super::*;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

/// 字幕檔大小上限(一般字幕不到 1MB)
const MAX_SUB_FILE: u64 = 20 * 1024 * 1024;
/// 漢字中有多少比例會被「簡→繁(只轉字)」改變,就視為簡體
const SIMPLIFIED_RATIO: f64 = 0.05;
const MIN_HAN: usize = 20;
const TEXT_EXTS: &[&str] = &["srt", "ass", "ssa", "vtt", "smi", "sami", "lrc"];

/// OpenCC 轉換器只建一次(載入內建字典約數十毫秒)
fn s2t() -> Option<&'static ferrous_opencc::OpenCC> {
    static C: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    C.get_or_init(|| ferrous_opencc::OpenCC::from_config(ferrous_opencc::config::BuiltinConfig::S2t).ok()).as_ref()
}
/// 簡體字 → 繁體字(不換用語;歌詞用)
pub fn to_traditional(s: &str) -> String {
    s2t().map(|c| c.convert(s)).unwrap_or_else(|| s.to_string())
}

/// 文字轉成繁體台灣用語(字典載入失敗時原樣回傳)
pub fn to_taiwan(s: &str) -> String {
    s2twp().map(|c| c.convert(s)).unwrap_or_else(|| s.to_string())
}

fn s2twp() -> Option<&'static ferrous_opencc::OpenCC> {
    static C: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    C.get_or_init(|| ferrous_opencc::OpenCC::from_config(ferrous_opencc::config::BuiltinConfig::S2twp).ok()).as_ref()
}

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

/// 字幕語言的粗略判斷(本機,不需要網路):回傳 "zh-Hans" / "zh-Hant" / "ja" / "ko" / "en" / ""
pub fn detect_lang(text: &str) -> &'static str {
    let (mut han, mut kana, mut hangul, mut latin) = (0usize, 0usize, 0usize, 0usize);
    for c in text.chars().take(200_000) {
        match c as u32 {
            0x3040..=0x30FF => kana += 1,
            0xAC00..=0xD7AF | 0x1100..=0x11FF => hangul += 1,
            _ if is_han(c) => han += 1,
            _ if c.is_ascii_alphabetic() => latin += 1,
            _ => {}
        }
    }
    if hangul > 20 && hangul * 2 > han {
        return "ko";
    }
    if kana > 20 && kana * 5 > han {
        return "ja";
    }
    if han >= MIN_HAN && han * 4 > latin {
        return if simplified_ratio(text) >= SIMPLIFIED_RATIO { "zh-Hans" } else { "zh-Hant" };
    }
    if latin > 50 {
        return "en";
    }
    ""
}

/// 漢字中有多少比例會被「簡 → 繁(只轉字)」改變
pub fn simplified_ratio(text: &str) -> f64 {
    let Some(c) = s2t() else { return 0.0 };
    let sample: String = text.chars().take(100_000).collect();
    let conv = c.convert(&sample);
    let (mut han, mut changed) = (0usize, 0usize);
    for (a, b) in sample.chars().zip(conv.chars()) {
        if is_han(a) {
            han += 1;
            if a != b {
                changed += 1;
            }
        }
    }
    if han == 0 {
        0.0
    } else {
        changed as f64 / han as f64
    }
}

/// 讀字幕檔並解碼:UTF-8 / UTF-16(看 BOM)/ Big5 / GB18030。回傳 (文字, 原本的編碼名稱)
pub fn read_sub_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_SUB_FILE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(decode_text(&bytes))
}

/// 文字檔解碼:BOM(UTF-8 / UTF-16)→ UTF-8 → 舊式編碼(GBK、Big5、Shift_JIS、EUC-KR…)
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (t, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return t.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // 用 chardetng 判斷。不能用「哪個解碼沒錯誤」來猜:
    // GBK 的位元組用 Big5 解碼也常常不會出錯,只是變成亂碼
    let mut det = chardetng::EncodingDetector::new();
    det.feed(bytes, true);
    let enc = det.guess(None, true);
    let (t, _, _) = enc.decode(bytes);
    t.into_owned()
}

fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_text_sub(p: &Path) -> bool {
    TEXT_EXTS.contains(&ext_of(p).as_str())
}

/// ASS / SSA 的 Dialogue 行:前 9 個逗號之後才是字幕文字
pub fn ass_text_start(line: &str) -> Option<usize> {
    if !line.starts_with("Dialogue:") {
        return None;
    }
    let mut commas = 0;
    for (i, ch) in line.char_indices() {
        if ch == ',' {
            commas += 1;
            if commas == 9 {
                return Some(i + 1);
            }
        }
    }
    None
}

/// 只轉換字幕文字:ASS 只動 Dialogue 的文字部分(樣式名稱、字型名稱不動,否則「微软雅黑」
/// 會變成「微軟雅黑」而找不到字型);其他格式整行轉換(時間碼、標籤是 ASCII,不受影響)。
pub fn convert_text(text: &str, ass: bool, f: &dyn Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if ass {
            match ass_text_start(line) {
                Some(pos) => {
                    out.push_str(&line[..pos]);
                    out.push_str(&f(&line[pos..]));
                }
                None => out.push_str(line),
            }
        } else if line.is_ascii() {
            out.push_str(line);
        } else {
            out.push_str(&f(line));
        }
    }
    out
}

/// 快取資料夾:%LOCALAPPDATA%\SimplePlayer\sub-cache
pub fn cache_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }?;
    let d = base.join(if cfg!(windows) { "SimplePlayer" } else { "simpleplayer" }).join("sub-cache");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// 快取檔名:來源路徑 + 大小 + 修改時間 + 用途 的雜湊(來源改了就重新產生)
pub fn cache_file(src: &Path, kind: &str) -> Option<PathBuf> {
    let meta = std::fs::metadata(src).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    meta.len().hash(&mut h);
    meta.modified().ok().hash(&mut h);
    kind.hash(&mut h);
    let ext = if matches!(ext_of(src).as_str(), "ass" | "ssa") { ext_of(src) } else { "srt".into() };
    let ext = if ext_of(src) == "vtt" { "vtt".to_string() } else { ext };
    Some(cache_dir()?.join(format!("{:016x}.{kind}.{ext}", h.finish())))
}

const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;

/// 寫到同目錄的唯一暫存檔再改名，避免併發寫入互相覆寫或留下半成品
pub(crate) fn write_atomic_bytes(dest: &Path, data: &[u8]) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stem = dest.file_stem().and_then(|n| n.to_str()).unwrap_or("tmp");
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dest.with_file_name(format!("{stem}.{}-{seq}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, data) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// 刪除超過 30 天或超出總容量上限(LRU)的快取檔(涵蓋 sub-cache 與 opensubs 的 subs)
pub fn clean_cache() {
    let mut dirs = Vec::new();
    if let Some(d) = cache_dir() {
        dirs.push(d);
    }
    let os_dir = opensubs::sub_dir();
    if os_dir.is_dir() && !dirs.contains(&os_dir) {
        dirs.push(os_dir);
    }
    clean_dirs(&dirs, 30 * 86400, MAX_CACHE_BYTES);
}

fn clean_dirs(dirs: &[PathBuf], max_age_secs: u64, max_bytes: u64) {
    let mut kept: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if mtime.elapsed().map(|a| a.as_secs() > max_age_secs).unwrap_or(false) {
                let _ = std::fs::remove_file(e.path());
            } else {
                let len = meta.len();
                total = total.saturating_add(len);
                kept.push((mtime, len, e.path()));
            }
        }
    }
    if total > max_bytes {
        kept.sort_by_key(|(t, _, _)| *t);
        for (_, len, p) in kept {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

/// Google 翻譯明確指定的來源語言(其他交給 Google 自動偵測)
const SOURCE_OK: &[&str] = &["en", "ja", "ko"];

/// 翻譯方式
#[derive(Clone)]
pub enum Engine {
    Google(String),
    Local { cpu_only: bool, pos: Arc<std::sync::atomic::AtomicU64>, gen: Arc<std::sync::atomic::AtomicU64> },
}

/// 要翻譯的字幕
pub struct SubSource {
    /// 要讀取的字幕檔(YouTube 字幕是下載到快取的檔案)
    pub file: PathBuf,
    /// 對應的字幕軌(外部字幕檔的路徑,或 YouTube 字幕軌的網址);回報結果時用它找原文
    pub track: PathBuf,
    /// 語音辨識字幕(YouTube 自動字幕)
    pub asr: bool,
}

impl SubSource {
    fn file(p: PathBuf) -> Self {
        Self { track: p.clone(), file: p, asr: false }
    }

    /// 整理過的原文字幕檔(YouTube 下載的);外部字幕檔直接用原本的字幕軌
    fn cleaned(&self) -> Option<PathBuf> {
        (self.file != self.track).then(|| self.file.clone())
    }
}

/// 在背景執行緒裡呼叫:依翻譯方式翻譯並回報結果
fn run_translation(tx: &std::sync::mpsc::Sender<SubJobDone>, wake: &Arc<dyn Fn() + Send + Sync>, video: PathBuf, src: SubSource, lang: &str, engine: Engine) {
    match engine {
        Engine::Google(key) => translate_in_background(tx, wake, video, src, lang, &key),
        Engine::Local { cpu_only, pos, gen } => local_in_background(tx, wake, video, src, lang, cpu_only, &pos, &gen),
    }
}

/// 本機翻譯:從播放位置開始邊翻邊更新;換片就停(進度保留)
#[allow(clippy::too_many_arguments)]
fn local_in_background(
    tx: &std::sync::mpsc::Sender<SubJobDone>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    video: PathBuf,
    src: SubSource,
    lang: &str,
    cpu_only: bool,
    pos: &std::sync::atomic::AtomicU64,
    gen: &std::sync::atomic::AtomicU64,
) {
    use std::sync::atomic::Ordering;
    const TITLE: &str = "繁體中文(本機翻譯)";
    let my_gen = gen.load(Ordering::Relaxed);
    let alive = || gen.load(Ordering::Relaxed) == my_gen;
    let send = |out: Option<PathBuf>, msg: Option<String>| {
        let _ = tx.send(SubJobDone { video: video.clone(), src: src.track.clone(), src_file: src.cleaned(), out, title: TITLE.into(), msg, ..Default::default() });
        wake();
    };
    if localtr::final_path(&src.file, lang).map(|p| !p.is_file()).unwrap_or(true) {
        send(None, Some(tf!("本機翻譯{}字幕(第一次啟動翻譯引擎需要一點時間)…", "Translating {} subtitles locally (the translation engine takes a moment to start the first time)…", localtr_lang(lang))));
    }
    let t0 = Instant::now();
    let mut partial: Option<PathBuf> = None;
    let mut last_osd = Instant::now();
    let res = localtr::translate_file(&src.file, lang, src.asr, cpu_only, pos, &alive, &mut |u| match u {
        localtr::Update::Partial { path, done, total } => {
            // 第一批:加入字幕軌;之後:重新載入(進度提示每 30 秒最多一次)
            let msg = if partial.is_none() || last_osd.elapsed().as_secs() >= 30 {
                last_osd = Instant::now();
                Some(tf!("本機翻譯中:{done} / {total} 句", "Translating locally: {done} / {total} lines"))
            } else {
                None
            };
            partial = Some(path.clone());
            send(Some(path), msg);
        }
        localtr::Update::Finished { path } => {
            // 已經有翻到一半的字幕軌:內容相同,重新載入就好;否則加入完整的翻譯
            let out = partial.clone().unwrap_or(path);
            send(Some(out), Some(t!("本機翻譯完成", "Local translation finished").into()));
        }
    });
    dbg_t(&format!("local translate {:?} ({lang}, asr={}): {:?} in {:.1}s", src.file.file_name(), src.asr, res, t0.elapsed().as_secs_f64()));
    // 換片或關閉播放器時中斷的不算失敗
    if let (Err(e), true) = (res, alive()) {
        send(None, Some(tf!("本機翻譯失敗:{e}", "Local translation failed: {e}")));
    }
}

fn localtr_lang(lang: &str) -> &'static str {
    match lang {
        "en" => t!("英文", "English"),
        "ja" => t!("日文", "Japanese"),
        "ko" => t!("韓文", "Korean"),
        _ => t!("外語", "foreign-language"),
    }
}

/// 在背景執行緒裡呼叫:翻譯並回報結果(開始時先送一個進度訊息)
fn translate_in_background(tx: &std::sync::mpsc::Sender<SubJobDone>, wake: &Arc<dyn Fn() + Send + Sync>, video: PathBuf, src: SubSource, lang: &str, key: &str) {
    let src_file = src.cleaned();
    let (track, src) = (src.track, src.file);
    let name = localtr_lang(lang);
    let _ = tx.send(SubJobDone { video: video.clone(), src: track.clone(), src_file: src_file.clone(), msg: Some(tf!("正在翻譯{name}字幕…", "Translating {name} subtitles…")), ..Default::default() });
    wake();
    let t0 = Instant::now();
    let res = translate::translate_file(&src, lang, key);
    dbg_t(&format!("translate {:?} ({lang}): {:?} in {:.0} ms", src.file_name(), res.as_ref().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())), t0.elapsed().as_secs_f64() * 1000.0));
    let done = match res {
        Ok(out) => SubJobDone { video, src: track, src_file, out: Some(out), title: "繁體中文(Google 翻譯)".into(), ..Default::default() },
        Err(e) => SubJobDone { video, src: track, msg: Some(tf!("字幕翻譯失敗:{e}", "Subtitle translation failed: {e}")), ..Default::default() },
    };
    let _ = tx.send(done);
    wake();
}

/// 背景工作完成的結果
#[derive(Default)]
pub struct SubJobDone {
    /// 開始時正在播的影片(換片了就不加入)
    pub video: PathBuf,
    pub src: PathBuf,
    /// 整理過的原文字幕檔(YouTube 語音辨識字幕的片段合併、去掉重疊):雙語時用它當下排原文
    pub src_file: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub title: String,
    pub msg: Option<String>,
    /// 改選 src 這條字幕軌(YouTube 機器翻譯檢查後的結果)
    pub select_src: bool,
    /// 字幕軌語言(空白 = 預設 zh-Hant)
    pub lang: String,
    /// 原樣加入的字幕軌(Whisper 即時字幕):不當成翻譯結果、不再自動翻譯
    pub raw: bool,
    /// Bilibili 彈幕(排好位置的;由播放器畫在影片上,不佔用字幕軌)
    pub danmaku: Option<Arc<Vec<crate::danmaku::Comment>>>,
}

// ---------------------------------------------------------------------------
// YouTube 字幕
// ---------------------------------------------------------------------------

/// ytdl_hook 加入的字幕軌網址(edl://...;%長度%https://www.youtube.com/api/timedtext?...)取出實際網址。
/// 只接受 YouTube 的 timedtext 網址。
pub fn yt_sub_url(edl: &str) -> Option<String> {
    let i = edl.find("https://")?;
    let url = &edl[i..];
    // 長度前綴「%384%」:取剛好那麼長(後面可能還接其他 EDL 參數)
    let len = edl[..i].strip_suffix('%').and_then(|h| h.rsplit('%').next()).and_then(|n| n.parse::<usize>().ok());
    let url = len.and_then(|n| url.get(..n)).unwrap_or_else(|| url.split(';').next().unwrap_or(url));
    (url.starts_with("https://www.youtube.com/api/timedtext?") && url.len() < 4096 && !url.contains(char::is_whitespace)).then(|| url.to_string())
}

/// 影片的固定代號(快取檔名用):watch?v=<ID>,否則整個網址的雜湊
fn yt_video_key(video: &Path) -> String {
    let s = video.to_string_lossy();
    if let Some(i) = s.find("v=") {
        let id: String = s[i + 2..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if id.len() == 11 {
            return id;
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn yt_get(url: &str) -> Result<Vec<u8>, String> {
    let agent = crate::util::agent(Duration::from_secs(30));
    let mut r = agent.get(url).call().map_err(|e| tf!("無法連線到 YouTube:{e}", "Can't connect to YouTube: {e}"))?;
    let status = r.status().as_u16();
    if status != 200 {
        return Err(tf!("YouTube 拒絕提供字幕(HTTP {status})", "YouTube refused to provide subtitles (HTTP {status})"));
    }
    r.body_mut().with_config().limit(MAX_SUB_FILE).read_to_vec().map_err(|e| e.to_string())
}

/// 下載 YouTube 字幕軌到快取(同一部影片、同一種字幕只下載一次;檔案不改寫,翻譯快取才能沿用)
fn fetch_yt_sub(video: &Path, t: &features::Track) -> Result<PathBuf, String> {
    let url = yt_sub_url(&t.external_filename).ok_or(t!("不是 YouTube 字幕網址", "Not a YouTube subtitle URL"))?;
    let kind = if t.yt == features::YtSub::Asr { "asr" } else { "human" };
    let lang: String = t.lang.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(16).collect();
    // 「-c1」:整理過的版本(舊版快取是 YouTube 的原始檔,不沿用)
    let dest = cache_dir().ok_or(t!("無法建立快取", "Can't create the cache"))?.join(format!("yt-{}-{lang}-{kind}-c1.srt", yt_video_key(video)));
    if std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }
    let data = yt_get(&url)?;
    if data.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(t!("YouTube 字幕是空的", "The YouTube subtitles are empty").into());
    }
    let cues = tidy_cues(parse_srt_cues(&String::from_utf8_lossy(&data)), t.yt == features::YtSub::Asr);
    let data = if cues.is_empty() { data } else { write_srt(&cues).into_bytes() };
    write_atomic_bytes(&dest, &data).map_err(|e| e.to_string())?;
    Ok(dest)
}

// ---- 字幕整理:一次只顯示一句、盡量一行 ---------------------------------------

/// 一句字幕
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// 「00:00:02,120」「00:02.120」→ 秒
pub(crate) fn srt_clock(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut t = 0.0;
    for p in s.split(':') {
        t = t * 60.0 + p.trim().parse::<f64>().ok()?;
    }
    t.is_finite().then_some(t)
}

fn fmt_clock(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// SRT / VTT → 字幕句(依開始時間排序)
pub fn parse_srt_cues(text: &str) -> Vec<Cue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((a, b)) = lines[i].split_once("-->") else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        let mut body = Vec::new();
        while j < lines.len() && !lines[j].trim().is_empty() {
            body.push(lines[j].trim());
            j += 1;
        }
        if let (Some(start), Some(end)) = (srt_clock(a), b.split_whitespace().next().and_then(srt_clock)) {
            let text = body.join("\n");
            if end > start && !text.trim().is_empty() {
                out.push(Cue { start, end, text });
            }
        }
        i = j.max(i + 1);
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// 接成一行:中日韓文字之間不加空白
fn join_text(a: &str, b: &str) -> String {
    let (a, b) = (a.trim_end(), b.trim_start());
    if a.is_empty() || b.is_empty() {
        return format!("{a}{b}");
    }
    let cjk = a.chars().last().is_some_and(is_cjk) && b.chars().next().is_some_and(is_cjk);
    if cjk { format!("{a}{b}") } else { format!("{a} {b}") }
}

/// 一句裡的多行併成一行(對話「- 甲 / - 乙」保留分行)
fn one_line(t: &str) -> String {
    let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() > 1 && lines.iter().filter(|l| l.starts_with('-')).count() >= 2 {
        return lines.join("\n");
    }
    lines.iter().fold(String::new(), |acc, l| join_text(&acc, l))
}

/// 大約幾個字寬(中日韓 1、其他約 0.55)
fn em_width(t: &str) -> f32 {
    t.chars().map(|c| if is_cjk(c) { 1.0 } else { 0.55 }).sum()
}

/// 合併後一句最多幾個字寬(預設字型大小下,畫面一行約 26 個中文字寬)
const MAX_EM: f32 = 24.0;

/// 整理字幕:一句一行、同一時間只有一句。
/// 語音辨識字幕(YouTube 自動字幕)是「滾動式」:每段約 2 秒的片段、彼此重疊,mpv 會同時顯示兩段、輪流更新。
/// 這裡把太短的片段併成一句(句尾、停頓、換人說話、太長就斷開),再去掉重疊。
pub fn tidy_cues(cues: Vec<Cue>, asr: bool) -> Vec<Cue> {
    let mut cues: Vec<Cue> = cues.into_iter().map(|c| Cue { text: one_line(&c.text).replace("-->", "→"), ..c }).filter(|c| !c.text.is_empty()).collect();
    // 同時開始的(多人對話分成兩段)併成一句
    let mut merged: Vec<Cue> = Vec::with_capacity(cues.len());
    for c in cues.drain(..) {
        match merged.last_mut() {
            Some(k) if (c.start - k.start).abs() < 0.05 => {
                k.text = format!("{}\n{}", k.text, c.text);
                k.end = k.end.max(c.end);
            }
            _ => merged.push(c),
        }
    }
    let mut out: Vec<Cue> = Vec::with_capacity(merged.len());
    if asr {
        let mut last_end = f64::NEG_INFINITY;
        for mut c in merged {
            // 「>>」是換人說話的記號
            let speaker = c.text.starts_with(">>");
            c.text = c.text.trim_start_matches(">>").trim_start().to_string();
            if let Some(k) = out.last_mut() {
                let ends = |t: &str| t.trim_end().ends_with(['.', '?', '!', '。', '？', '！', '…']);
                // 上一句沒講完、這段開頭就是句尾(「…but it is for」+「me. These…」):把句尾移到上一句
                if !speaker && !ends(&k.text) && c.start - last_end <= 0.8 {
                    let chars: Vec<(usize, char)> = c.text.char_indices().collect();
                    let cut = chars.iter().enumerate().find_map(|(n, &(i, ch))| {
                        let term = matches!(ch, '.' | '?' | '!' | '。' | '？' | '！');
                        let next_space = chars.get(n + 1).is_some_and(|&(_, nc)| nc.is_whitespace());
                        (term && (next_space || is_cjk(ch))).then_some(i + ch.len_utf8())
                    });
                    if let Some(cut) = cut {
                        let (tail, rest) = (c.text[..cut].trim().to_string(), c.text[cut..].trim().to_string());
                        if !rest.is_empty() && em_width(&tail) * 3.0 <= em_width(&c.text) && em_width(&join_text(&k.text, &tail)) <= MAX_EM + 3.0 {
                            k.text = join_text(&k.text, &tail);
                            // 語音辨識的片段約有一半時間和下一段重疊:依字數估計句尾講完的時間
                            let frac = (em_width(&tail) / em_width(&c.text)) as f64;
                            c.start = ((c.start + (c.end - c.start) * 0.5 * frac) * 1000.0).round() / 1000.0;
                            c.text = rest;
                        }
                    }
                }
                let sentence_end = ends(&k.text) && em_width(&k.text) >= 8.0;
                let sound = |t: &str| t.starts_with('[') || t.ends_with(']');
                let brk = speaker
                    || sentence_end
                    || sound(&k.text)
                    || sound(&c.text)
                    || c.start - last_end > 0.8
                    || c.start - k.start > 7.0
                    || em_width(&join_text(&k.text, &c.text)) > MAX_EM;
                if !brk {
                    k.text = join_text(&k.text, &c.text);
                    k.end = c.end;
                    last_end = c.end;
                    continue;
                }
            }
            last_end = c.end;
            if !c.text.is_empty() {
                out.push(c);
            }
        }
    } else {
        out = merged;
    }
    // 去掉重疊:每句最晚在下一句開始時結束
    for i in 1..out.len() {
        let next = out[i].start;
        if out[i - 1].end > next {
            out[i - 1].end = next;
        }
    }
    out.retain(|c| c.end - c.start >= 0.05);
    out
}

pub fn write_srt(cues: &[Cue]) -> String {
    let mut s = String::from("\u{feff}");
    for (i, c) in cues.iter().enumerate() {
        s.push_str(&format!("{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, fmt_clock(c.start), fmt_clock(c.end), c.text.replace('\n', "\r\n")));
    }
    s
}

/// 字幕內容直接放在網址裡的字幕軌(Bilibili:yt-dlp 把 CC / AI 字幕轉成 SRT 文字交給 mpv,
/// ytdl hook 以 `data://text/plain,<SRT>` 加入,外面再包一層
/// `edl://!no_clip;!delay_open,media_type=sub,codec=subrip;%長度%data://text/plain,<SRT>`)。回傳其中的字幕文字
pub fn inline_sub_text(external: &str) -> Option<&str> {
    let body = if let Some(rest) = external.strip_prefix("edl://") {
        // EDL:最後一段是 %長度%<內容>;依長度取出(SRT 裡的 ; 或 % 不會被誤切)
        let i = rest.find("%data://text/plain,").or_else(|| rest.find("%data:text/plain,"))?;
        let (head, tail) = rest.split_at(i);
        let len_start = head.rfind(';').map(|j| j + 1)?;
        let len: usize = head[len_start..].strip_prefix('%')?.parse().ok()?;
        let tail = &tail[1..];
        let inner = tail.get(..len).unwrap_or(tail);
        return inline_sub_text(inner);
    } else {
        external.strip_prefix("data://text/plain,").or_else(|| external.strip_prefix("data:text/plain,"))?
    };
    (body.contains("-->") && body.len() <= MAX_SUB_FILE as usize).then_some(body)
}

/// 把內嵌在網址裡的字幕存成快取裡的 .srt 檔(同一部影片、同一種語言只寫一次;內容不變就沿用,翻譯快取才能沿用)
fn materialize_inline_sub(video: &Path, t: &features::Track) -> Option<PathBuf> {
    let text = inline_sub_text(&t.external_filename)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    video.hash(&mut h);
    t.lang.hash(&mut h);
    text.len().hash(&mut h);
    let dest = cache_dir()?.join(format!("inline-{:016x}.srt", h.finish()));
    if !dest.is_file() {
        let cues = parse_srt_cues(text);
        let data = if cues.is_empty() { text.to_string() } else { write_srt(&cues) };
        write_atomic_bytes(&dest, data.as_bytes()).ok()?;
    }
    Some(dest)
}

/// 中文字幕的優先順序(數字越小越好);YouTube 機器翻譯不列入(常常載入失敗,另外檢查)
fn sub_rank(t: &features::Track, generated: bool) -> Option<u8> {
    if generated {
        return Some(1);
    }
    if t.yt == features::YtSub::Mt {
        return None;
    }
    zh_rank(&t.lang, &t.title).map(|r| if r == 0 { 0 } else { r + 1 })
}

/// 簡體字幕檔 → 繁體(台灣用語)。不是簡體就回傳 Ok(None)。
pub fn convert_file_s2twp(src: &Path) -> Result<Option<PathBuf>, String> {
    convert_file_s2twp_hint(src, false)
}

/// 同上;`simplified_hint` = 字幕軌本身標示為簡體(例如 Bilibili 的 zh-CN、ai-zh),
/// 內容判斷不出簡繁(太短、簡繁同形的字多)時也照樣轉換
pub fn convert_file_s2twp_hint(src: &Path, simplified_hint: bool) -> Result<Option<PathBuf>, String> {
    let text = read_sub_text(src).ok_or(t!("無法讀取字幕檔", "Can't read the subtitle file"))?;
    let detected = detect_lang(&text);
    let lang = if simplified_hint && matches!(detected, "zh-Hant" | "") && text.chars().any(is_han) { "zh-Hans" } else { detected };
    if crate::dbg_on() {
        let sample: String = text.chars().filter(|c| !c.is_ascii()).take(16).collect();
        dbg_t(&format!("subtitle {:?}: detected {lang:?}, sample {sample:?}", src.file_name()));
    }
    if lang != "zh-Hans" {
        return Ok(None);
    }
    let out = cache_file(src, "s2twp").ok_or(t!("無法建立快取", "Can't create the cache"))?;
    if out.is_file() {
        let _ = filetime_touch(&out);
        return Ok(Some(out));
    }
    let conv = s2twp().ok_or(t!("無法載入 OpenCC 字典", "Can't load the OpenCC dictionary"))?;
    let ass = matches!(ext_of(src).as_str(), "ass" | "ssa");
    let result = convert_text(&text, ass, &|s| conv.convert(s));
    // UTF-8 加 BOM:讓 mpv 與其他播放器都能確定編碼
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(result.as_bytes());
    write_atomic_bytes(&out, &data).map_err(|e| e.to_string())?;
    Ok(Some(out))
}

/// 更新快取檔的修改時間(30 天清理的依據)
fn filetime_touch(p: &Path) -> std::io::Result<()> {
    std::fs::File::options().append(true).open(p)?.set_modified(std::time::SystemTime::now())
}

/// 繁中字幕軌的優先順序(數字越小越優先);不是中文回傳 None
pub fn zh_rank(lang: &str, title: &str) -> Option<u8> {
    let l = lang.to_ascii_lowercase();
    let t = title.to_lowercase();
    let trad_title = t.contains('繁') || t.contains("traditional") || t.contains("cht");
    let simp_title = t.contains('简') || t.contains('簡') || t.contains("simplified") || t.contains("chs");
    match l.as_str() {
        "zh-hant" | "zh-tw" | "zh-hk" | "zht" | "cht" => Some(0),
        "zh-hans" | "zh-cn" | "zh-sg" | "chs" | "zhs" | "ai-zh" => Some(3),
        "zh" | "chi" | "zho" | "chinese" => Some(if trad_title { 0 } else if simp_title { 3 } else { 2 }),
        "" if trad_title => Some(1),
        _ => None,
    }
}

/// 新加入的字幕軌(轉換 / 翻譯 / 整理過的原文)要用 select 還是 auto。
/// 使用者已經手動關閉字幕時,一律用 auto,不要幫使用者重新打開。
pub(crate) fn sub_add_flag(user_off: bool, src_selected: bool, none_selected: bool) -> &'static str {
    if !user_off && (src_selected || none_selected) { "select" } else { "auto" }
}

/// 內嵌字幕(例如 Bilibili CC / AI 字幕)清單裡是否已經有中文(含繁中、已產生的字幕、或同批正要簡轉繁的簡中):
/// 已經有中文時就不再另外把外語字幕送去翻譯。
pub(crate) fn inline_has_chinese(tracks: &[features::Track], sub_generated: &std::collections::HashSet<PathBuf>) -> bool {
    tracks.iter().any(|t| {
        t.kind == "sub"
            && (zh_rank(&t.lang, &t.title).is_some()
                || sub_generated.contains(&PathBuf::from(&t.external_filename)))
    })
}

impl App {
    /// 目前可用的翻譯方式(Google 要有金鑰;本機要已下載模型)
    pub(crate) fn trans_engine(&self) -> Option<Engine> {
        if self.settings.translate_engine == "local" {
            localtr::installed().then(|| Engine::Local { cpu_only: self.settings.local_cpu_only, pos: self.play_pos.clone(), gen: self.video_gen.clone() })
        } else {
            translate::open_key(&self.settings.gct_key).map(Engine::Google)
        }
    }

    /// 字幕軌更新後呼叫:自動選繁中字幕、簡體字幕檔轉繁體
    pub(crate) fn after_tracks_changed(&mut self) {
        if !self.st.loaded {
            return;
        }
        self.auto_select_sub();
        self.queue_sub_conversions();
        self.update_bilingual();
    }

    /// 這部影片還沒選字幕時,依偏好選一條(每部只自動選一次,之後尊重使用者的選擇)
    fn auto_select_sub(&mut self) {
        let Some(cur) = self.cur_path.clone() else { return };
        if self.sub_user_off || self.sub_autoselected_for.as_ref() == Some(&cur) {
            return;
        }
        let subs: Vec<&features::Track> = self.tracks.iter().filter(|t| t.kind == "sub").collect();
        if subs.is_empty() {
            return; // 字幕可能還沒載入(YouTube 的字幕會稍後加入)
        }
        // 目前的主字幕;YouTube 機器翻譯(常常載入失敗、畫面上沒有字)不算數
        let primary = self.sid.parse::<i64>().ok().and_then(|id| subs.iter().find(|t| t.id == id)).map(|t| t.yt);
        if matches!(primary, Some(y) if y != features::YtSub::Mt) {
            self.sub_autoselected_for = Some(cur);
            return; // mpv 已經依偏好或檔案的預設選了,或使用者自己選的
        }
        let best = subs.iter().filter_map(|t| sub_rank(t, self.sub_generated.contains(&PathBuf::from(&t.external_filename))).map(|r| (r, t.id))).min();
        // 沒有可用的中文:YouTube 先顯示原文(之後翻譯好的字幕會取代它)
        let pick = best.map(|(_, id)| id).or_else(|| self.yt_source_track().map(|t| t.id));
        let youtube = subs.iter().any(|t| t.yt != features::YtSub::None);
        if let Some(id) = pick {
            dbg_t(&format!("auto-selected subtitle track {id}"));
            // 要選的正是目前的雙語原文(secondary)時,mpv 會把兩條對調:先清掉 secondary
            if self.secondary_sid == id.to_string() {
                self.mpv.set_str("secondary-sid", "no");
                self.secondary_sid = "no".into();
            }
            self.mpv.set_str("sid", &id.to_string());
            self.sub_autoselected_for = Some(cur);
        } else if !youtube {
            self.sub_autoselected_for = Some(cur);
        }
        // YouTube 的字幕軌是一條一條加入的:還沒找到合適的就等下一次清單更新再判斷
    }

    /// YouTube 影片的原文字幕:原始語言(xx-orig 的 xx)的人工字幕 → 語音辨識 → 其他人工的英 / 日 / 韓文
    pub(crate) fn yt_source_track(&self) -> Option<&features::Track> {
        use features::YtSub;
        let yt: Vec<&features::Track> = self.tracks.iter().filter(|t| t.kind == "sub" && matches!(t.yt, YtSub::Human | YtSub::Asr) && zh_rank(&t.lang, &t.title).is_none()).collect();
        let asr = yt.iter().find(|t| t.yt == YtSub::Asr).copied();
        let orig_lang = asr.map(|t| t.lang.trim_end_matches("-orig").to_string());
        let human = |t: &&&features::Track| t.yt == YtSub::Human;
        orig_lang
            .as_ref()
            .and_then(|l| yt.iter().filter(human).find(|t| &t.lang == l || t.lang.starts_with(&format!("{l}-"))).copied())
            .or(asr)
            .or_else(|| yt.iter().filter(human).find(|t| matches!(t.lang.as_str(), "en" | "ja" | "ko") || t.lang.starts_with("en-")).copied())
    }

    /// 外部字幕檔:簡體 → 繁體(台灣用語,本機);英 / 日 / 韓 → Google 翻譯成繁中(沒有中文字幕時)
    fn queue_sub_conversions(&mut self) {
        let engine = if self.settings.translate_auto { self.trans_engine() } else { None };
        let auto_translate = engine.is_some();
        let Some(video) = self.cur_path.clone() else { return };
        self.queue_youtube_sub(&video, engine.clone());
        self.queue_danmaku(&video);
        self.queue_inline_subs(&video, engine.clone());
        // 已經有中文字幕(含我們產生的)就不花錢翻譯
        let has_chinese = self.tracks.iter().any(|t| t.kind == "sub" && zh_rank(&t.lang, &t.title).is_some());
        let langs = self.settings.translate_langs.clone();
        let s2twp_on = self.settings.sub_s2twp;
        let jobs: Vec<PathBuf> = self
            .tracks
            .iter()
            .filter(|t| t.kind == "sub" && t.external)
            .filter_map(|t| {
                let p = PathBuf::from(&t.external_filename);
                // 本機的文字字幕檔、不是我們自己產生的、還沒處理過
                let ok = !t.external_filename.is_empty()
                    && !features::is_url_path(&p)
                    && p.is_absolute()
                    && is_text_sub(&p)
                    && !self.sub_generated.contains(&p);
                ok.then_some(p)
            })
            .filter(|p| self.sub_seen.insert(p.clone()))
            .collect();
        for src in jobs {
            let (tx, wake, video) = (self.sub_tx.clone(), self.wake.clone(), video.clone());
            let (engine, langs) = (engine.clone(), langs.clone());
            let _ = std::thread::Builder::new().name("sub-job".into()).spawn(move || {
                let t0 = Instant::now();
                // 簡體:本機轉換
                if !s2twp_on && !auto_translate {
                    return;
                }
                if s2twp_on {
                    let res = convert_file_s2twp(&src);
                    dbg_t(&format!("s2twp check {:?}: {:?} in {:.0} ms", src.file_name(), res.as_ref().map(|o| o.is_some()), t0.elapsed().as_secs_f64() * 1000.0));
                    match res {
                        Ok(Some(out)) => {
                            let _ = tx.send(SubJobDone { video, src, out: Some(out), title: "繁體中文(自動轉換)".into(), msg: None, ..Default::default() });
                            wake();
                            return;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = tx.send(SubJobDone { video, src, out: None, title: String::new(), msg: Some(tf!("簡轉繁失敗:{e}", "Simplified-to-Traditional conversion failed: {e}")), ..Default::default() });
                            wake();
                            return;
                        }
                    }
                }
                // 外語:沒有中文字幕、而且是設定要翻譯的語言時才翻譯
                let Some(engine) = engine.filter(|_| auto_translate && !has_chinese) else { return };
                let Some(text) = read_sub_text(&src) else { return };
                let lang = detect_lang(&text);
                if !langs.iter().any(|l| l == lang) {
                    return;
                }
                run_translation(&tx, &wake, video, SubSource::file(src), lang, engine);
            });
        }
    }

    /// 內嵌在網址裡的字幕(Bilibili 的 CC / AI 字幕,登入後才有):
    /// 簡體 → 轉成繁體(台灣用語);英 / 日 / 韓 → 用設定的翻譯方式(本機語言模型或 Google)翻成繁中。每條字幕軌處理一次
    fn queue_inline_subs(&mut self, video: &Path, engine: Option<Engine>) {
        let tracks: Vec<features::Track> = self
            .tracks
            .iter()
            .filter(|t| t.kind == "sub" && t.lang != "danmaku" && inline_sub_text(&t.external_filename).is_some())
            .cloned()
            .collect();
        if tracks.is_empty() {
            return;
        }
        // 已經有中文(人工繁中、我們產生的、或同批正要簡轉繁的簡中)就不再翻譯外語字幕
        let has_zh = inline_has_chinese(&self.tracks, &self.sub_generated);
        let langs = self.settings.translate_langs.clone();
        let s2twp_on = self.settings.sub_s2twp;
        for t in tracks {
            // 每條字幕軌只處理一次(標記用語言 + 長度,不把整段字幕當成 key)
            let marker = PathBuf::from(format!("inline:{}:{}:{}", video.display(), t.lang, t.external_filename.len()));
            if !self.sub_seen.insert(marker) {
                continue;
            }
            let (tx, wake, video) = (self.sub_tx.clone(), self.wake.clone(), video.to_path_buf());
            let (engine, langs) = (engine.clone(), langs.clone());
            let _ = std::thread::Builder::new().name("inline-sub".into()).spawn(move || {
                let Some(file) = materialize_inline_sub(&video, &t) else { return };
                let track = PathBuf::from(&t.external_filename);
                let Some(text) = read_sub_text(&file) else { return };
                let lang = detect_lang(&text);
                // 字幕軌標示的語言:Bilibili 的簡體中文是 zh-CN / zh-Hans / ai-zh(AI 字幕)
                let tag = t.lang.to_ascii_lowercase();
                let simp_tag = matches!(tag.as_str(), "zh-cn" | "zh-hans" | "zh-sg" | "ai-zh" | "zh");
                dbg_t(&format!("inline subtitle {} ({} bytes): detected {lang}", t.lang, text.len()));
                if lang == "zh-Hans" || (simp_tag && matches!(lang, "zh-Hant" | "")) {
                    if s2twp_on {
                        if let Ok(Some(out)) = convert_file_s2twp_hint(&file, simp_tag) {
                            // 簡轉繁不需要另外顯示原文(同樣是中文):不加「原文(整理)」字幕軌
                            let _ = tx.send(SubJobDone { video, src: track, out: Some(out), title: "繁體中文(自動轉換)".into(), ..Default::default() });
                            wake();
                        }
                    }
                    return;
                }
                if has_zh || !langs.iter().any(|l| l == lang) {
                    return;
                }
                let Some(engine) = engine else { return };
                run_translation(&tx, &wake, video, SubSource { file, track, asr: t.lang.starts_with("ai-") }, lang, engine);
            });
        }
    }

    /// Bilibili:下載彈幕並轉成 ASS,加成「彈幕」字幕軌(每部影片一次)
    fn queue_danmaku(&mut self, video: &Path) {
        let url = video.to_string_lossy().into_owned();
        if !crate::danmaku::is_bilibili(&url) {
            return;
        }
        if !self.sub_seen.insert(PathBuf::from(format!("danmaku:{url}"))) {
            return;
        }
        let (Some(ytdlp), Some(cache)) = (self.ytdlp.clone(), cache_dir()) else { return };
        let deno = features::tool_path("deno");
        let to_trad = self.settings.sub_s2twp;
        let (tx, wake, video) = (self.sub_tx.clone(), self.wake.clone(), video.to_path_buf());
        let _ = std::thread::Builder::new().name("danmaku".into()).spawn(move || {
            let t0 = Instant::now();
            let conv = |s: &str| if to_trad { to_taiwan(s) } else { s.to_string() };
            let res = crate::danmaku::fetch(&ytdlp, deno.as_deref(), &url, &cache, &conv);
            dbg_t(&format!("danmaku: {:?} in {:.1}s", res.as_ref().map(|l| l.len()), t0.elapsed().as_secs_f64()));
            if let Ok(list) = res {
                let _ = tx.send(SubJobDone { video, danmaku: Some(Arc::new(list)), ..Default::default() });
                wake();
            }
        });
    }

    /// YouTube 影片沒有人工繁中字幕時(每部影片判斷一次):
    /// 人工簡中 → 下載並轉成繁體;否則原文字幕 → 下載並翻譯(本機 / Google);
    /// 都不行時才用 YouTube 機器翻譯,而且先確認下載得到(實測常被 HTTP 429 拒絕,選了畫面上也沒有字)
    fn queue_youtube_sub(&mut self, video: &Path, engine: Option<Engine>) {
        use features::YtSub;
        if !self.tracks.iter().any(|t| t.kind == "sub" && t.yt != YtSub::None) {
            return;
        }
        let marker = PathBuf::from(format!("youtube-subs:{}", video.display()));
        if !self.sub_seen.insert(marker) {
            return;
        }
        let subs: Vec<&features::Track> = self.tracks.iter().filter(|t| t.kind == "sub").collect();
        if subs.iter().any(|t| t.yt != YtSub::Mt && zh_rank(&t.lang, &t.title) == Some(0)) {
            return; // 有人工繁中
        }
        let (tx, wake, video) = (self.sub_tx.clone(), self.wake.clone(), video.to_path_buf());
        let simp = subs.iter().find(|t| t.yt == YtSub::Human && zh_rank(&t.lang, &t.title).is_some()).map(|t| (*t).clone());
        let source = self.yt_source_track().cloned();
        let lang = source.as_ref().map(|t| t.lang.trim_end_matches("-orig").split('-').next().unwrap_or("").to_string()).unwrap_or_default();
        let engine = engine.filter(|_| self.settings.translate_langs.contains(&lang));
        let mt = subs.iter().find(|t| t.yt == YtSub::Mt && zh_rank(&t.lang, &t.title) == Some(0)).map(|t| (*t).clone());
        let s2twp_on = self.settings.sub_s2twp;
        dbg_t(&format!(
            "youtube subs: simp={:?} source={:?} lang={lang} engine={} mt={:?}",
            simp.as_ref().map(|t| &t.lang),
            source.as_ref().map(|t| (&t.lang, t.yt)),
            engine.is_some(),
            mt.as_ref().map(|t| &t.lang)
        ));
        let _ = std::thread::Builder::new().name("yt-sub".into()).spawn(move || {
            let fail = |msg: String| {
                let _ = tx.send(SubJobDone { video: video.clone(), msg: Some(msg), ..Default::default() });
                wake();
            };
            // 1. 人工簡中 → 繁體(台灣用語)
            if let (Some(t), true) = (&simp, s2twp_on) {
                match fetch_yt_sub(&video, t).and_then(|f| convert_file_s2twp(&f).map(|o| o.unwrap_or(f))) {
                    Ok(out) => {
                        let _ = tx.send(SubJobDone { video, src: PathBuf::from(&t.external_filename), out: Some(out), title: "繁體中文(自動轉換)".into(), msg: None, ..Default::default() });
                        wake();
                        return;
                    }
                    Err(e) => dbg_t(&format!("youtube zh-Hans download failed: {e}")),
                }
            }
            // 2. 原文:下載並整理(一句一行、不重疊),先顯示整理過的原文;能翻譯就翻譯
            if let Some(t) = &source {
                match fetch_yt_sub(&video, t) {
                    Ok(file) => {
                        let track = PathBuf::from(&t.external_filename);
                        let _ = tx.send(SubJobDone { video: video.clone(), src: track.clone(), src_file: Some(file.clone()), ..Default::default() });
                        wake();
                        if let Some(engine) = engine {
                            run_translation(&tx, &wake, video, SubSource { file, track, asr: t.yt == YtSub::Asr }, &lang, engine);
                            return;
                        }
                    }
                    Err(e) if engine.is_some() => fail(tf!("無法取得 YouTube 原文字幕:{e}", "Can't get the original YouTube subtitles: {e}")),
                    Err(e) => dbg_t(&format!("youtube source download failed: {e}")),
                }
            }
            // 3. YouTube 機器翻譯:先確認拿得到
            if let Some(t) = &mt {
                let ok = yt_sub_url(&t.external_filename).map(|u| yt_get(&u).map(|d| !d.is_empty())).unwrap_or(Ok(false));
                dbg_t(&format!("youtube machine translation probe: {ok:?}"));
                match ok {
                    Ok(true) => {
                        let _ = tx.send(SubJobDone { video, src: PathBuf::from(&t.external_filename), select_src: true, ..Default::default() });
                        wake();
                    }
                    _ => fail(t!("YouTube 目前不提供這部影片的中文機器翻譯字幕。可在「字幕翻譯設定」啟用本機翻譯,自動翻譯原文字幕", "YouTube doesn't currently provide Chinese machine-translated subtitles for this video. Enable local translation in 'Subtitle translation settings' to translate the original subtitles automatically").into()),
                }
            }
        });
    }

    /// 手動翻譯目前選的字幕(外部文字字幕檔)。語言判斷不出來時交給翻譯服務自己判斷。
    pub(crate) fn translate_current_sub(&mut self) {
        let Some(engine) = self.trans_engine() else {
            self.osd(if self.settings.translate_engine == "local" {
                t!("請先在「字幕翻譯設定」下載本機翻譯模型", "Download the local translation model in 'Subtitle translation settings' first")
            } else {
                t!("請先在「字幕翻譯設定」輸入 Google Cloud Translation API 金鑰", "Enter a Google Cloud Translation API key in 'Subtitle translation settings' first")
            });
            self.show_trans_settings = true;
            return;
        };
        let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && t.selected) else {
            self.osd(t!("目前沒有選擇字幕", "No subtitle is selected"));
            return;
        };
        let t = t.clone();
        let src = PathBuf::from(&t.external_filename);
        let youtube = matches!(t.yt, features::YtSub::Human | features::YtSub::Asr);
        let inline = inline_sub_text(&t.external_filename).is_some();
        if !youtube && !inline && (t.external_filename.is_empty() || features::is_url_path(&src) || !is_text_sub(&src)) {
            self.osd(if t.yt == features::YtSub::Mt {
                t!("這是 YouTube 的機器翻譯字幕;請改選原文字幕(人工或語音辨識)再翻譯", "These are YouTube's machine-translated subtitles; select the original subtitles (human or speech-recognized) to translate")
            } else {
                t!("只能翻譯外部的文字字幕檔(SRT / ASS / VTT)與 YouTube / Bilibili 字幕;影片內嵌的字幕不支援", "Only external text subtitle files (SRT / ASS / VTT) and YouTube / Bilibili subtitles can be translated; subtitles embedded in the video aren't supported")
            });
            return;
        }
        let Some(video) = self.cur_path.clone() else { return };
        let (tx, wake) = (self.sub_tx.clone(), self.wake.clone());
        let _ = std::thread::Builder::new().name("sub-translate".into()).spawn(move || {
            let source = if youtube {
                match fetch_yt_sub(&video, &t) {
                    Ok(file) => SubSource { file, track: src.clone(), asr: t.yt == features::YtSub::Asr },
                    Err(e) => {
                        let _ = tx.send(SubJobDone { video, msg: Some(tf!("無法取得 YouTube 字幕:{e}", "Can't get the YouTube subtitles: {e}")), ..Default::default() });
                        wake();
                        return;
                    }
                }
            } else if inline {
                match materialize_inline_sub(&video, &t) {
                    Some(file) => SubSource { file, track: src.clone(), asr: t.lang.starts_with("ai-") },
                    None => {
                        let _ = tx.send(SubJobDone { video, msg: Some(t!("無法讀取這條字幕", "Can't read this subtitle track").into()), ..Default::default() });
                        wake();
                        return;
                    }
                }
            } else {
                SubSource::file(src)
            };
            let lang = read_sub_text(&source.file).map(|t| detect_lang(&t)).unwrap_or("");
            let lang = if SOURCE_OK.contains(&lang) { lang } else { "" };
            run_translation(&tx, &wake, video, source, lang, engine);
        });
    }

    /// 背景工作完成:加入產生的字幕軌。原本選的是來源字幕(或沒選)時改選新的。
    pub(crate) fn poll_sub_jobs(&mut self) {
        while let Ok(d) = self.sub_rx.try_recv() {
            if self.cur_path.as_ref() != Some(&d.video) {
                continue;
            }
            if let Some(m) = d.msg {
                self.osd(m);
            }
            // YouTube 機器翻譯確認拿得到:改選它(使用者已手動關閉字幕時不重開)
            if d.select_src {
                if !self.sub_user_off {
                    if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && std::path::Path::new(&t.external_filename) == d.src) {
                        self.mpv.set_str("sid", &t.id.to_string());
                    }
                }
                continue;
            }
            let selected = |t: &features::Track, p: &Path| t.kind == "sub" && t.selected && Path::new(&t.external_filename) == p;
            // 主字幕是來源字幕(或整理過的原文),或還沒選字幕(且非使用者手動關閉):新加入的字幕軌要選起來
            let src_selected = self.tracks.iter().any(|t| selected(t, &d.src) || d.src_file.as_deref().is_some_and(|f| selected(t, f)));
            let none_selected = !self.tracks.iter().any(|t| t.kind == "sub" && t.selected);
            // YouTube / Bilibili 原文:第一次拿到整理過的版本時加入(取代滾動式的語音辨識字幕顯示)
            if let Some(f) = d.src_file.clone() {
                if self.sub_seen.insert(f.clone()) {
                    let lang = self.tracks.iter().find(|t| t.kind == "sub" && Path::new(&t.external_filename) == d.src).map(|t| t.lang.trim_end_matches("-orig").to_string()).unwrap_or_default();
                    // 字幕軌標題是資料(substyle 用「原文(整理)」結尾辨識),和其他字幕軌標題一樣固定用中文
                    let zh_lang = match lang.split('-').next().unwrap_or("") {
                        "en" => r"英文",
                        "ja" => r"日文",
                        "ko" => r"韓文",
                        _ => r"外語",
                    };
                    let title = format!("{zh_lang}原文(整理)");
                    let flag = if d.out.is_none() { sub_add_flag(self.sub_user_off, src_selected, none_selected) } else { "auto" };
                    self.sub_titles.insert(f.clone(), title.clone());
                    self.mpv.command_async(&["sub-add", &f.to_string_lossy(), flag, &title, &lang]);
                }
            }
            if let Some(list) = d.danmaku {
                let n = list.len();
                let params = crate::danmaku::Params { size: self.settings.danmaku_size, secs: self.settings.danmaku_secs as f64, area: self.settings.danmaku_area };
                let placed = crate::danmaku::layout(&list, params);
                let galleys = vec![None; placed.len()];
                self.danmaku = Some(crate::danmaku::Loaded { video: d.video.clone(), comments: list, params, placed, galleys });
                self.osd(tf!("已載入 {n} 則彈幕{}(D 鍵開關)", "Loaded {n} danmaku comments{} (D to toggle)", if self.settings.danmaku_show { "" } else { t!(",目前隱藏", ", currently hidden") }));
                continue;
            }
            let Some(out) = d.out else { continue };
            // 本機翻譯邊翻邊更新:同一條字幕軌重新載入(軌號、選取都不變,畫面不閃)。
            // sub-reload 會丟掉標題與語言:由 sub_sources 認出是我們產生的,標題在 apply_tracks 補回
            // 這部影片已經加入過(sub_seen 換片時清空;同一部重開要再加入一次)
            let added = PathBuf::from(format!("added:{}", out.display()));
            if self.sub_seen.contains(&added) {
                if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && std::path::Path::new(&t.external_filename) == out) {
                    let is_primary = !self.sub_user_off && t.selected && self.sid == t.id.to_string();
                    if is_primary {
                        self.mpv.command_async(&["sub-reload", &t.id.to_string()]);
                        self.sub_reloading = true;
                    } else {
                        // mpv 的 sub-reload 會把該字幕軌重新選起來:目前沒在看這條軌時先記著,等使用者切過去再重載
                        self.sub_needs_reload.insert(t.id);
                    }
                }
                continue;
            }
            self.sub_seen.insert(added);
            self.sub_titles.insert(out.clone(), d.title.clone());
            let lang = if d.lang.is_empty() { "zh-Hant".to_string() } else { d.lang.clone() };
            if d.raw {
                // 即時字幕:不是翻譯結果;記下檔案避免被當成外部字幕檔再翻譯一次
                self.sub_seen.insert(out.clone());
                let flag = sub_add_flag(self.sub_user_off, false, none_selected);
                self.mpv.command_async(&["sub-add", &out.to_string_lossy(), flag, &d.title, &lang]);
                self.osd(tf!("已加入字幕:{}", "Subtitle added: {}", d.title));
                continue;
            }
            self.sub_generated.insert(out.clone());
            // 雙語的下排原文:有整理過的版本就用它(和譯文的時間完全一致,兩行同時更新)
            self.sub_sources.insert(out.clone(), d.src_file.clone().unwrap_or_else(|| d.src.clone()));
            let flag = sub_add_flag(self.sub_user_off, src_selected, none_selected);
            self.mpv.command_async(&["sub-add", &out.to_string_lossy(), flag, &d.title, &lang]);
            self.osd(tf!("已加入字幕:{}", "Subtitle added: {}", d.title));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilibili_inline_subs_in_edl() {
        let srt = "1\n00:00:01,000 --> 00:00:02,000\n这是;字幕 50%\n\n";
        let inner = format!("data://text/plain,{srt}");
        let edl = format!("edl://!no_clip;!delay_open,media_type=sub,codec=subrip;%{}%{inner}", inner.len());
        assert_eq!(inline_sub_text(&edl), Some(srt));
        assert_eq!(inline_sub_text(&inner), Some(srt));
        assert_eq!(inline_sub_text("edl://!no_clip;%10%https://x"), None);
        assert_eq!(zh_rank("ai-zh", "srt"), Some(3));
    }

    #[test]
    fn sub_add_flag_respects_user_off() {
        // 使用者手動關閉字幕後,即使目前沒有選取任何字幕(none_selected=true),也不能強制 select 開回來
        assert_eq!(sub_add_flag(true, false, true), "auto");
        assert_eq!(sub_add_flag(true, true, false), "auto");
        assert_eq!(sub_add_flag(true, false, false), "auto");
        // 未手動關閉時維持原本行為:來源被選或尚未選字幕時 select,選了其他軌時 auto
        assert_eq!(sub_add_flag(false, true, false), "select");
        assert_eq!(sub_add_flag(false, false, true), "select");
        assert_eq!(sub_add_flag(false, false, false), "auto");
    }

    #[test]
    fn inline_has_chinese_detects_simplified_bilibili_track() {
        let mk = |id, lang: &str, ext: &str| features::Track {
            id,
            kind: "sub".into(),
            title: "srt".into(),
            lang: lang.into(),
            codec: "subrip".into(),
            external: true,
            default: false,
            channels: 0,
            external_filename: ext.into(),
            selected: false,
            albumart: false,
            yt: features::YtSub::None,
        };
        let empty = std::collections::HashSet::new();
        // Bilibili 同時有 ai-zh 與 ai-en 時,視為已有中文(不應再把 ai-en 送去翻譯)
        assert!(inline_has_chinese(&[mk(1, "ai-zh", "edl://zh"), mk(2, "ai-en", "edl://en")], &empty));
        assert!(inline_has_chinese(&[mk(1, "zh-CN", "edl://zh"), mk(2, "en-US", "edl://en")], &empty));
        // 只有外語字幕時才需要翻譯
        assert!(!inline_has_chinese(&[mk(1, "en-US", "edl://en")], &empty));
        // 已有我們產生的字幕時也視為已有中文
        let mut gen = std::collections::HashSet::new();
        gen.insert(PathBuf::from(r"C:\cache\out.srt"));
        assert!(inline_has_chinese(&[mk(1, "en-US", "edl://en"), mk(2, "", r"C:\cache\out.srt")], &gen));
    }

    #[test]
    fn youtube_subtitle_urls() {
        let u = "https://www.youtube.com/api/timedtext?v=abc&lang=en&kind=asr&fmt=srt";
        let edl = format!("edl://!no_clip;!delay_open,media_type=sub,codec=subrip;%{}%{u}", u.len());
        assert_eq!(yt_sub_url(&edl).as_deref(), Some(u));
        assert_eq!(features::YtSub::classify(&edl), features::YtSub::Asr);
        assert_eq!(features::YtSub::classify("edl://;%60%https://www.youtube.com/api/timedtext?lang=en&tlang=zh-Hant&kind=asr"), features::YtSub::Mt);
        assert_eq!(features::YtSub::classify("edl://;%50%https://www.youtube.com/api/timedtext?lang=zh-TW&fmt=srt"), features::YtSub::Human);
        assert_eq!(features::YtSub::classify(r"C:\subs\movie.srt"), features::YtSub::None);
        // 其他主機、非 timedtext 一律拒絕
        assert_eq!(yt_sub_url("edl://;%30%https://evil.example/api/timedtext?x"), None);
        assert_eq!(yt_sub_url("edl://;%40%https://www.youtube.com/watch?v=abcdefghijk"), None);
        assert_eq!(yt_video_key(Path::new("https://www.youtube.com/watch?v=-moW9jvvMr4&t=5")), "-moW9jvvMr4");
    }

    #[test]
    fn rolling_asr_captions_become_one_line_at_a_time() {
        // YouTube 語音辨識字幕的實際格式:片段彼此重疊約 2 秒
        let srt = "1\n00:00:00,000 --> 00:00:05,080\nGood morning, guys. It's Sid, and\n\n2\n00:00:02,120 --> 00:00:05,080\nwelcome back.\n\n3\n00:00:05,600 --> 00:00:10,535\nI like I got to extend the arms.\n\n4\n00:00:08,515 --> 00:00:10,535\n>> [music]\n\n5\n00:00:13,400 --> 00:00:17,400\n>> Happy Monday. I don't know if that's the\n\n6\n00:00:15,160 --> 00:00:19,360\nday you're watching this, but it is for\n\n7\n00:00:17,400 --> 00:00:21,360\nme. These week in the life vlogs feel a\n";
        let cues = tidy_cues(parse_srt_cues(srt), true);
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                // 合併後超過一行的寬度:不合併
                "Good morning, guys. It's Sid, and",
                "welcome back.",
                "I like I got to extend the arms.",
                "[music]",
                "Happy Monday. I don't know if that's the",
                // 下一段開頭的句尾「me.」移到這一句
                "day you're watching this, but it is for me.",
                "These week in the life vlogs feel a"
            ]
        );
        // 同一時間只有一句
        for w in cues.windows(2) {
            assert!(w[0].end <= w[1].start, "{w:?}");
        }
        assert_eq!(cues[0].end, 2.12);
        assert_eq!(cues[4].end, 15.16);
        // 寫出再讀回一樣
        assert_eq!(parse_srt_cues(&write_srt(&cues)), cues);
    }

    #[test]
    fn human_subtitles_are_joined_into_one_line() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nThis is the first line\nand its second half\n\n2\n00:00:03,500 --> 00:00:06,000\n- Who?\n- Me.\n\n3\n00:00:07,000 --> 00:00:08,000\n日本語の\n字幕です\n";
        let cues = tidy_cues(parse_srt_cues(srt), false);
        assert_eq!(cues[0].text, "This is the first line and its second half");
        assert_eq!(cues[0].end, 3.5);
        assert_eq!(cues[1].text, "- Who?\n- Me.");
        assert_eq!(cues[2].text, "日本語の字幕です");
    }

    #[test]
    fn inline_bilibili_subtitles() {
        let srt = "1
00:00:01,000 --> 00:00:02,000
Hello
";
        let ext = format!("data://text/plain,{srt}");
        assert_eq!(inline_sub_text(&ext), Some(srt));
        assert_eq!(inline_sub_text("data://text/plain,not a subtitle"), None);
        assert_eq!(inline_sub_text("https://example.com/a.srt"), None);
    }

    #[test]
    fn s2twp_uses_taiwan_phrases() {
        let c = s2twp().unwrap();
        let out = c.convert("这个软件的视频信息");
        assert_eq!(out, "這個軟體的影片資訊");
    }

    #[test]
    fn detects_languages() {
        let simp = "这是一个简体中文字幕。我们今天要讨论软件开发的问题,还有视频的处理方式。".repeat(3);
        let trad = "這是一個繁體中文字幕。我們今天要討論軟體開發的問題,還有影片的處理方式。".repeat(3);
        assert_eq!(detect_lang(&simp), "zh-Hans");
        assert_eq!(detect_lang(&trad), "zh-Hant");
        assert_eq!(detect_lang(&"これは日本語の字幕です。今日はソフトウェアについて話します。".repeat(3)), "ja");
        assert_eq!(detect_lang(&"이것은 한국어 자막입니다. 오늘은 소프트웨어에 대해 이야기합니다.".repeat(3)), "ko");
        assert_eq!(detect_lang(&"This is an English subtitle about software development and video.".repeat(3)), "en");
    }

    #[test]
    fn ass_only_dialogue_text_is_converted() {
        let ass = "[V4+ Styles]\nStyle: Default,微软雅黑,20\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\b1}软件视频\\N第二行";
        let c = s2twp().unwrap();
        let out = convert_text(ass, true, &|s| c.convert(s));
        assert!(out.contains("Style: Default,微软雅黑,20")); // 字型名稱不動
        assert!(out.contains(",,{\\b1}軟體影片\\N第二行")); // 只轉文字,標籤保留
    }

    #[test]
    fn srt_conversion_keeps_timecodes() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\n这个软件\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nHello\r\n";
        let c = s2twp().unwrap();
        let out = convert_text(srt, false, &|s| c.convert(s));
        assert!(out.contains("00:00:01,000 --> 00:00:02,000\r\n這個軟體\r\n"));
        assert!(out.contains("Hello"));
    }

    #[test]
    fn rank_prefers_traditional() {
        assert_eq!(zh_rank("zh-Hant", ""), Some(0));
        assert_eq!(zh_rank("chi", "繁體中文"), Some(0));
        assert_eq!(zh_rank("chi", ""), Some(2));
        assert_eq!(zh_rank("zh-Hans", ""), Some(3));
        assert_eq!(zh_rank("en", "English"), None);
    }

    #[test]
    fn decodes_gbk_and_big5() {
        let dir = std::env::temp_dir().join(format!("sp-sub-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 字幕檔通常有好幾行;太短的文字任何偵測器都猜不準
        let simp = "1\r\n00:00:01,000 --> 00:00:02,000\r\n这个软件的视频信息非常重要,我们今天来讨论一下。\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n请大家注意这个问题,谢谢。\r\n";
        let trad = "1\r\n00:00:01,000 --> 00:00:02,000\r\n這個軟體的影片資訊非常重要,我們今天來討論一下。\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n請大家注意這個問題,謝謝。\r\n";
        let (gbk, _, _) = encoding_rs::GBK.encode(simp);
        std::fs::write(dir.join("a.srt"), &gbk).unwrap();
        assert_eq!(read_sub_text(&dir.join("a.srt")).unwrap(), simp);
        let (b5, _, _) = encoding_rs::BIG5.encode(trad);
        std::fs::write(dir.join("b.srt"), &b5).unwrap();
        assert_eq!(read_sub_text(&dir.join("b.srt")).unwrap(), trad);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_dirs_enforces_lru_byte_cap() {
        let dir = std::env::temp_dir().join(format!("sp-clean-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now();
        let old = dir.join("old.srt");
        let mid = dir.join("mid.srt");
        let fresh = dir.join("fresh.srt");
        for (p, secs_ago) in [(&old, 300u64), (&mid, 200), (&fresh, 100)] {
            std::fs::write(p, [b'x'; 10]).unwrap();
            let _ = std::fs::File::options().append(true).open(p).unwrap().set_modified(now - Duration::from_secs(secs_ago));
        }
        clean_dirs(std::slice::from_ref(&dir), 30 * 86400, 20);
        assert!(!old.exists());
        assert!(mid.exists());
        assert!(fresh.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
