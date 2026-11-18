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
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(&bytes) {
        let (t, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return Some(t.into_owned());
    }
    if let Ok(s) = std::str::from_utf8(&bytes) {
        return Some(s.to_string());
    }
    // 舊式編碼(GBK、Big5、Shift_JIS、EUC-KR…):用 chardetng 判斷。
    // 不能用「哪個解碼沒錯誤」來猜:GBK 的位元組用 Big5 解碼也常常不會出錯,只是變成亂碼
    let mut det = chardetng::EncodingDetector::new();
    det.feed(&bytes, true);
    let enc = det.guess(None, true);
    let (t, _, _) = enc.decode(&bytes);
    Some(t.into_owned())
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

/// 刪除 30 天沒用到的快取
pub fn clean_cache() {
    let Some(d) = cache_dir() else { return };
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|a| a.as_secs() > 30 * 86400).unwrap_or(false);
            if old {
                let _ = std::fs::remove_file(e.path());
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
        let _ = tx.send(SubJobDone { video: video.clone(), src: src.track.clone(), out, title: TITLE.into(), msg, select_src: false });
        wake();
    };
    if localtr::final_path(&src.file, lang).map(|p| !p.is_file()).unwrap_or(true) {
        send(None, Some(format!("本機翻譯{}字幕(第一次啟動翻譯引擎需要一點時間)…", localtr_lang(lang))));
    }
    let t0 = Instant::now();
    let mut partial: Option<PathBuf> = None;
    let mut last_osd = Instant::now();
    let res = localtr::translate_file(&src.file, lang, src.asr, cpu_only, pos, &alive, &mut |u| match u {
        localtr::Update::Partial { path, done, total } => {
            // 第一批:加入字幕軌;之後:重新載入(進度提示每 30 秒最多一次)
            let msg = if partial.is_none() || last_osd.elapsed().as_secs() >= 30 {
                last_osd = Instant::now();
                Some(format!("本機翻譯中:{done} / {total} 句"))
            } else {
                None
            };
            partial = Some(path.clone());
            send(Some(path), msg);
        }
        localtr::Update::Finished { path } => {
            // 已經有翻到一半的字幕軌:內容相同,重新載入就好;否則加入完整的翻譯
            let out = partial.clone().unwrap_or(path);
            send(Some(out), Some("本機翻譯完成".into()));
        }
    });
    dbg_t(&format!("local translate {:?} ({lang}, asr={}): {:?} in {:.1}s", src.file.file_name(), src.asr, res, t0.elapsed().as_secs_f64()));
    // 換片或關閉播放器時中斷的不算失敗
    if let (Err(e), true) = (res, alive()) {
        send(None, Some(format!("本機翻譯失敗:{e}")));
    }
}

fn localtr_lang(lang: &str) -> &'static str {
    match lang {
        "en" => "英文",
        "ja" => "日文",
        "ko" => "韓文",
        _ => "外語",
    }
}

/// 在背景執行緒裡呼叫:翻譯並回報結果(開始時先送一個進度訊息)
fn translate_in_background(tx: &std::sync::mpsc::Sender<SubJobDone>, wake: &Arc<dyn Fn() + Send + Sync>, video: PathBuf, src: SubSource, lang: &str, key: &str) {
    let (track, src) = (src.track, src.file);
    let name = match lang {
        "en" => "英文",
        "ja" => "日文",
        "ko" => "韓文",
        _ => "外語",
    };
    let _ = tx.send(SubJobDone { video: video.clone(), src: track.clone(), out: None, title: String::new(), msg: Some(format!("正在翻譯{name}字幕…")), select_src: false });
    wake();
    let t0 = Instant::now();
    let res = translate::translate_file(&src, lang, key);
    dbg_t(&format!("translate {:?} ({lang}): {:?} in {:.0} ms", src.file_name(), res.as_ref().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())), t0.elapsed().as_secs_f64() * 1000.0));
    let done = match res {
        Ok(out) => SubJobDone { video, src: track, out: Some(out), title: "繁體中文(Google 翻譯)".into(), msg: None, select_src: false },
        Err(e) => SubJobDone { video, src: track, out: None, title: String::new(), msg: Some(format!("字幕翻譯失敗:{e}")), select_src: false },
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
    pub out: Option<PathBuf>,
    pub title: String,
    pub msg: Option<String>,
    /// 改選 src 這條字幕軌(YouTube 機器翻譯檢查後的結果)
    pub select_src: bool,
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
    let url = match len {
        Some(n) if n <= url.len() => &url[..n],
        _ => url.split(';').next().unwrap_or(url),
    };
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
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(30))).http_status_as_error(false).build().into();
    let mut r = agent.get(url).call().map_err(|e| format!("無法連線到 YouTube:{e}"))?;
    let status = r.status().as_u16();
    if status != 200 {
        return Err(format!("YouTube 拒絕提供字幕(HTTP {status})"));
    }
    r.body_mut().with_config().limit(MAX_SUB_FILE).read_to_vec().map_err(|e| e.to_string())
}

/// 下載 YouTube 字幕軌到快取(同一部影片、同一種字幕只下載一次;檔案不改寫,翻譯快取才能沿用)
fn fetch_yt_sub(video: &Path, t: &features::Track) -> Result<PathBuf, String> {
    let url = yt_sub_url(&t.external_filename).ok_or("不是 YouTube 字幕網址")?;
    let kind = if t.yt == features::YtSub::Asr { "asr" } else { "human" };
    let lang: String = t.lang.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(16).collect();
    let dest = cache_dir().ok_or("無法建立快取")?.join(format!("yt-{}-{lang}-{kind}.srt", yt_video_key(video)));
    if std::fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dest);
    }
    let data = yt_get(&url)?;
    if data.iter().all(|b| b.is_ascii_whitespace()) {
        return Err("YouTube 字幕是空的".into());
    }
    let tmp = dest.with_extension("tmp");
    std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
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
    let text = read_sub_text(src).ok_or("無法讀取字幕檔")?;
    let lang = detect_lang(&text);
    if crate::dbg_on() {
        let sample: String = text.chars().filter(|c| !c.is_ascii()).take(16).collect();
        dbg_t(&format!("subtitle {:?}: detected {lang:?}, sample {sample:?}", src.file_name()));
    }
    if lang != "zh-Hans" {
        return Ok(None);
    }
    let out = cache_file(src, "s2twp").ok_or("無法建立快取")?;
    if out.is_file() {
        let _ = filetime_touch(&out);
        return Ok(Some(out));
    }
    let conv = s2twp().ok_or("無法載入 OpenCC 字典")?;
    let ass = matches!(ext_of(src).as_str(), "ass" | "ssa");
    let result = convert_text(&text, ass, &|s| conv.convert(s));
    // UTF-8 加 BOM:讓 mpv 與其他播放器都能確定編碼
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(result.as_bytes());
    std::fs::write(&out, data).map_err(|e| e.to_string())?;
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
        "zh-hans" | "zh-cn" | "zh-sg" | "chs" | "zhs" => Some(3),
        "zh" | "chi" | "zho" | "chinese" => Some(if trad_title { 0 } else if simp_title { 3 } else { 2 }),
        "" if trad_title => Some(1),
        _ => None,
    }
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
        if self.sub_autoselected_for.as_ref() == Some(&cur) {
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
                            let _ = tx.send(SubJobDone { video, src, out: Some(out), title: "繁體中文(自動轉換)".into(), msg: None, select_src: false });
                            wake();
                            return;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = tx.send(SubJobDone { video, src, out: None, title: String::new(), msg: Some(format!("簡轉繁失敗:{e}")), select_src: false });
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
        let engine = engine.filter(|_| self.settings.translate_langs.iter().any(|l| *l == lang));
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
                        let _ = tx.send(SubJobDone { video, src: PathBuf::from(&t.external_filename), out: Some(out), title: "繁體中文(自動轉換)".into(), msg: None, select_src: false });
                        wake();
                        return;
                    }
                    Err(e) => dbg_t(&format!("youtube zh-Hans download failed: {e}")),
                }
            }
            // 2. 原文 → 翻譯
            if let (Some(t), Some(engine)) = (&source, engine) {
                match fetch_yt_sub(&video, t) {
                    Ok(file) => {
                        let src = SubSource { file, track: PathBuf::from(&t.external_filename), asr: t.yt == YtSub::Asr };
                        run_translation(&tx, &wake, video, src, &lang, engine);
                        return;
                    }
                    Err(e) => fail(format!("無法取得 YouTube 原文字幕:{e}")),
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
                    _ => fail("YouTube 目前不提供這部影片的中文機器翻譯字幕。可在「字幕翻譯設定」啟用本機翻譯,自動翻譯原文字幕".into()),
                }
            }
        });
    }

    /// 手動翻譯目前選的字幕(外部文字字幕檔)。語言判斷不出來時交給翻譯服務自己判斷。
    pub(crate) fn translate_current_sub(&mut self) {
        let Some(engine) = self.trans_engine() else {
            self.osd(if self.settings.translate_engine == "local" {
                "請先在「字幕翻譯設定」下載本機翻譯模型"
            } else {
                "請先在「字幕翻譯設定」輸入 Google Cloud Translation API 金鑰"
            });
            self.show_trans_settings = true;
            return;
        };
        let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && t.selected) else {
            self.osd("目前沒有選擇字幕");
            return;
        };
        let t = t.clone();
        let src = PathBuf::from(&t.external_filename);
        let youtube = matches!(t.yt, features::YtSub::Human | features::YtSub::Asr);
        if !youtube && (t.external_filename.is_empty() || features::is_url_path(&src) || !is_text_sub(&src)) {
            self.osd(if t.yt == features::YtSub::Mt {
                "這是 YouTube 的機器翻譯字幕;請改選原文字幕(人工或語音辨識)再翻譯"
            } else {
                "只能翻譯外部的文字字幕檔(SRT / ASS / VTT)與 YouTube 字幕;影片內嵌的字幕不支援"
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
                        let _ = tx.send(SubJobDone { video, msg: Some(format!("無法取得 YouTube 字幕:{e}")), ..Default::default() });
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
            // YouTube 機器翻譯確認拿得到:改選它
            if d.select_src {
                if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && PathBuf::from(&t.external_filename) == d.src) {
                    self.mpv.set_str("sid", &t.id.to_string());
                }
                continue;
            }
            let Some(out) = d.out else { continue };
            // 本機翻譯邊翻邊更新:同一條字幕軌重新載入(軌號、選取都不變,畫面不閃)。
            // sub-reload 會丟掉標題與語言:由 sub_sources 認出是我們產生的,標題在 apply_tracks 補回
            if self.sub_generated.contains(&out) {
                if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && PathBuf::from(&t.external_filename) == out) {
                    self.mpv.command_async(&["sub-reload", &t.id.to_string()]);
                    self.sub_reloading = true;
                }
                continue;
            }
            self.sub_titles.insert(out.clone(), d.title.clone());
            self.sub_generated.insert(out.clone());
            self.sub_sources.insert(out.clone(), d.src.clone());
            let src_selected = self
                .tracks
                .iter()
                .any(|t| t.kind == "sub" && t.selected && PathBuf::from(&t.external_filename) == d.src);
            let none_selected = !self.tracks.iter().any(|t| t.kind == "sub" && t.selected);
            let flag = if src_selected || none_selected { "select" } else { "auto" };
            self.mpv.command_async(&["sub-add", &out.to_string_lossy(), flag, &d.title, "zh-Hant"]);
            self.osd(format!("已加入字幕:{}", d.title));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
