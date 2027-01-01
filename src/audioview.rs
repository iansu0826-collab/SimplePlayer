//! 純音訊模式:播放音樂檔(或只有聲音的串流、或使用者關掉畫面)時,
//! 影片區域改成「封面 + 標題 / 演出者 / 專輯 + 歌詞」的畫面。
//!
//! - 封面:檔案內嵌的封面由 mpv 當成影像畫出來;用 `video-margin-ratio-*` 把它縮到左邊(或上方)的方框裡。
//!   沒有封面時畫一個音符圖示。
//! - 歌詞:同資料夾、同檔名的 `.lrc`(掃描資料夾時已當成外部字幕加入 mpv),在背景讀取並解析,
//!   目前這句以強調色顯示並平滑捲動。
//! - 線上歌詞:沒有 .lrc 時可從 Better Lyrics / LRCLIB / 網易雲 / 酷狗查詢(`lyrics/`;自動查詢預設關閉),
//!   支援 TTML 逐字同步、羅馬拼音、自動翻譯,「歌詞來源」視窗列出所有找到的版本,可以換一個並微調時間。
//! - 「只播放聲音」:影片也能把畫面關掉(mpv 的 vid=no),省下解碼與繪圖的資源。

use super::*;
use std::sync::mpsc::{Receiver, Sender};

/// 逐字／逐音節時間軸
#[derive(Debug, PartialEq, Clone)]
pub struct WordSpan {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// 歌詞(依時間排序)。`ends`、`words`、`trans`、`roman` 與 `lines` 一一對應;
/// `synced = false` 是沒有時間標記的純文字歌詞(時間都是 0,不捲動)。
#[derive(Debug, PartialEq, Clone)]
pub struct Lyrics {
    pub lines: Vec<(f64, String)>,
    /// 每句結束時間(秒;0 = 未指定,改用下一句的開始時間)
    pub ends: Vec<f64>,
    /// 每句的逐字時間軸(空的 = 只有逐行同步)
    pub words: Vec<Vec<WordSpan>>,
    pub trans: Vec<String>,
    pub roman: Vec<String>,
    pub synced: bool,
}

impl Default for Lyrics {
    fn default() -> Self {
        Lyrics { lines: Vec::new(), ends: Vec::new(), words: Vec::new(), trans: Vec::new(), roman: Vec::new(), synced: true }
    }
}

impl Lyrics {
    /// 沒有時間標記的歌詞
    pub fn plain(text: &str) -> Option<Lyrics> {
        let lines: Vec<(f64, String)> = text.lines().take(5000).map(|l| (0.0, features::clip_text(l.trim(), 300))).collect();
        let first = lines.iter().position(|(_, s)| !s.is_empty())?;
        let lines = lines[first..].to_vec();
        let n = lines.len();
        Some(Lyrics {
            ends: vec![0.0; n],
            words: vec![Vec::new(); n],
            trans: vec![String::new(); n],
            roman: vec![String::new(); n],
            lines,
            synced: false,
        })
    }

    pub fn has_word_sync(&self) -> bool {
        self.words.iter().any(|w| !w.is_empty())
    }

    pub fn has_translation(&self) -> bool {
        self.trans.iter().any(|t| !t.trim().is_empty())
    }

    /// 沒有內嵌羅馬拼音的日 / 韓文句子,離線補上羅馬拼音
    pub fn fill_romanization(&mut self) {
        if self.roman.len() < self.lines.len() {
            self.roman.resize(self.lines.len(), String::new());
        }
        for (i, (_, text)) in self.lines.iter().enumerate() {
            if self.roman[i].is_empty() {
                self.roman[i] = crate::lyrics::romanize::romanize_line(text);
            }
        }
    }

    /// 簡體歌詞與翻譯轉成繁體
    pub fn localize_trad(&mut self, to_trad: bool) {
        if !to_trad {
            return;
        }
        let sample: String = self.lines.iter().map(|(_, s)| s.as_str()).take(30).collect::<Vec<_>>().join("\n");
        if crate::subs::detect_lang(&sample) == "zh-Hans" {
            for (_, s) in &mut self.lines {
                *s = crate::subs::to_traditional(s);
            }
            for ws in &mut self.words {
                for w in ws {
                    w.text = crate::subs::to_traditional(&w.text);
                }
            }
        }
        let tr_sample: String = self.trans.iter().map(String::as_str).filter(|s| !s.is_empty()).take(30).collect::<Vec<_>>().join("\n");
        if !tr_sample.is_empty() && crate::subs::detect_lang(&tr_sample) == "zh-Hans" {
            for t in &mut self.trans {
                if !t.is_empty() {
                    *t = crate::subs::to_traditional(t);
                }
            }
        }
    }

    /// 把翻譯(另一份 LRC)依時間對到每一句
    pub fn attach_translation(&mut self, tr: &Lyrics) {
        self.trans = self
            .lines
            .iter()
            .map(|(t, s)| {
                if s.is_empty() {
                    return String::new();
                }
                let i = tr.lines.partition_point(|(x, _)| *x < t - 0.15);
                tr.lines.get(i).filter(|(x, ts)| (x - t).abs() <= 0.15 && ts != s && !ts.trim().is_empty()).map(|(_, ts)| ts.clone()).unwrap_or_default()
            })
            .collect();
    }

    /// 時間 t 時正在唱的那一句(還沒到第一句 = None)
    pub fn current(&self, t: f64) -> Option<usize> {
        let n = self.lines.partition_point(|(s, _)| *s <= t + 1e-6);
        n.checked_sub(1)
    }
}

/// "mm:ss"、"mm:ss.xx"、"mm:ss:xx"(少數軟體用冒號分隔百分秒)→ 秒
fn parse_stamp(s: &str) -> Option<f64> {
    let (m, rest) = s.split_once(':')?;
    let m: f64 = m.trim().parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
    let (sec, frac) = match rest.find(['.', ':']) {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    if sec.is_empty() || !sec.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sec: f64 = sec.parse().ok()?;
    let frac: f64 = if frac.is_empty() { 0.0 } else { format!("0.{frac}").parse().ok()? };
    let t = m * 60.0 + sec + frac;
    t.is_finite().then_some(t)
}

/// 時間、整句文字、逐字(時間, 文字)
type LrcEntry = (f64, String, Vec<(f64, String)>);
/// 背景翻譯的結果通道
type TranslateRx = Receiver<Result<Vec<String>, String>>;

/// 解析 LRC 歌詞(支援 Enhanced LRC `<mm:ss.xx>` 逐字時間標記)。沒有任何有時間的句子時回傳 None
pub fn parse_lrc(text: &str) -> Option<Lyrics> {
    const MAX_ENTRIES: usize = 20_000;
    let mut offset = 0.0;
    let mut entries: Vec<LrcEntry> = Vec::new();
    'lines: for raw in text.lines().take(MAX_ENTRIES) {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            let tag = &body[..end];
            if let Some(t) = parse_stamp(tag) {
                if stamps.len() < MAX_ENTRIES {
                    stamps.push(t);
                }
            } else if let Some(v) = tag.strip_prefix("offset:") {
                // 正值 = 歌詞提早出現(毫秒)
                if let Some(ms) = v.trim().parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= 3_600_000.0) {
                    offset = ms / 1000.0;
                }
            }
            rest = &body[end + 1..];
        }
        if stamps.is_empty() {
            continue;
        }
        // 解析逐字時間標記(Enhanced LRC:<mm:ss.xx>)
        let mut full_text = String::with_capacity(rest.len());
        let mut raw_words: Vec<(f64, String)> = Vec::new();
        let mut cur_word_t: Option<f64> = None;
        let mut cur_word_buf = String::new();
        let mut s = rest;
        while let Some(i) = s.find('<') {
            let before = &s[..i];
            full_text.push_str(before);
            if cur_word_t.is_some() {
                cur_word_buf.push_str(before);
            } else if !before.is_empty() {
                // 第一個 <mm:ss.xx> 之前的文字
                cur_word_buf.push_str(before);
            }
            match s[i..].find('>') {
                Some(j) => {
                    if let Some(wt) = parse_stamp(&s[i + 1..i + j]) {
                        if let Some(prev_t) = cur_word_t {
                            if !cur_word_buf.is_empty() {
                                raw_words.push((prev_t, std::mem::take(&mut cur_word_buf)));
                            }
                        } else if !cur_word_buf.is_empty() {
                            raw_words.push((stamps[0], std::mem::take(&mut cur_word_buf)));
                        }
                        cur_word_t = Some(wt);
                        s = &s[i + j + 1..];
                    } else {
                        full_text.push('<');
                        cur_word_buf.push('<');
                        s = &s[i + 1..];
                    }
                }
                None => {
                    full_text.push('<');
                    cur_word_buf.push('<');
                    s = &s[i + 1..];
                }
            }
        }
        full_text.push_str(s);
        if let Some(prev_t) = cur_word_t {
            cur_word_buf.push_str(s);
            let tail = cur_word_buf.trim_end().to_string();
            if !tail.is_empty() {
                raw_words.push((prev_t, tail));
            }
        }
        let text = features::clip_text(full_text.trim(), 300);
        // 只有在單一時間標記時才保留逐字時間(多時間標記重複行不套用單組逐字時間)
        let line_words = if stamps.len() == 1 { raw_words } else { Vec::new() };
        for t in stamps {
            if entries.len() >= MAX_ENTRIES {
                break 'lines;
            }
            entries.push((t, text.clone(), line_words.clone()));
        }
    }
    if entries.is_empty() {
        return None;
    }
    for e in &mut entries {
        e.0 = (e.0 - offset).max(0.0);
        for w in &mut e.2 {
            w.0 = (w.0 - offset).max(0.0);
        }
    }
    entries.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let n = entries.len();
    let mut lines = Vec::with_capacity(n);
    let mut words = Vec::with_capacity(n);
    for i in 0..n {
        let next_line_t = entries.get(i + 1).map(|e| e.0).unwrap_or(entries[i].0 + 5.0);
        let ws: Vec<WordSpan> = entries[i]
            .2
            .iter()
            .enumerate()
            .map(|(wi, (wt, wtxt))| {
                let end = entries[i]
                    .2
                    .get(wi + 1)
                    .map(|(nt, _)| *nt)
                    .unwrap_or_else(|| next_line_t.min(*wt + 3.0))
                    .max(*wt + 0.05);
                WordSpan { start: *wt, end, text: wtxt.clone() }
            })
            .collect();
        lines.push((entries[i].0, entries[i].1.clone()));
        words.push(ws);
    }
    let mut lyr = Lyrics {
        ends: vec![0.0; n],
        words,
        trans: vec![String::new(); n],
        roman: vec![String::new(); n],
        lines,
        synced: true,
    };
    lyr.fill_romanization();
    Some(lyr)
}

/// 歌曲資訊(mpv 的 metadata 屬性;鍵名大小寫不一定)
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Meta {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 網路電台目前的歌名(icy-title)
    pub icy: String,
    /// 上傳者 / 頻道(YouTube)
    pub uploader: String,
}

impl Meta {
    pub fn from_node(v: &mpv::Value) -> Meta {
        let mut m = Meta::default();
        if let mpv::Value::Map(kv) = v {
            for (k, val) in kv.iter().take(200) {
                let Some(s) = val.as_str() else { continue };
                let s = features::clip_text(s.trim(), 200);
                match k.to_ascii_lowercase().as_str() {
                    "title" => m.title = s,
                    "artist" => m.artist = s,
                    "album_artist" | "album artist" | "albumartist" if m.artist.is_empty() => m.artist = s,
                    "album" => m.album = s,
                    "icy-title" => m.icy = s,
                    "uploader" => m.uploader = s,
                    _ => {}
                }
            }
        }
        m
    }
}

/// 歌詞從哪裡來
#[derive(Debug, Clone, PartialEq)]
pub enum LyricSrc {
    File(PathBuf),
    /// 線上(查詢鍵, 來源, 編號)
    Online(String, crate::lyrics::Source, String),
}

/// 線上歌詞的查詢狀態
#[derive(Default)]
pub enum Online {
    #[default]
    Idle,
    /// 查詢中(查詢鍵, 是否手動, 結果)
    Searching(String, bool, Receiver<crate::lyrics::Outcome>),
    /// 查過了(查詢鍵, 結果):找不到 / 純音樂 / 失敗都不再自動重查
    Done(String, OnlineResult),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OnlineResult {
    Found,
    Nothing,
    Instrumental,
    Failed,
}

type FetchRx = Receiver<Result<crate::lyrics::Found, String>>;

/// 「歌詞來源」視窗
#[derive(Default)]
pub struct Picker {
    pub open: bool,
    /// 這次搜尋的查詢鍵與候選(依分數排序)、失敗的來源
    pub key: String,
    pub cands: Vec<(crate::lyrics::Candidate, f64)>,
    pub errors: Vec<(crate::lyrics::Source, String)>,
    /// 下載過的歌詞(預覽 / 使用),依候選位置
    pub fetched: HashMap<usize, Result<crate::lyrics::Found, String>>,
    /// 下載中(候選位置, 下載完要不要套用)
    pub fetching: Option<(usize, bool, FetchRx)>,
    /// 正在預覽的候選
    pub preview: Option<usize>,
    /// 快取的預覽文字(候選位置, 最多 8 行)
    pub preview_cache: Option<(usize, String)>,
}

#[derive(Default)]
pub struct AudioView {
    /// 使用者按了「只播放聲音」(vid=no)
    pub forced: bool,
    pub meta: Meta,
    /// 快取的 YouTube MV 歌名與演出者猜測(隨 metadata 更新)
    yt_guess: Option<crate::lyrics::Query>,
    /// 目前載入的歌詞(來源檔案, 內容)
    lyrics: Option<(LyricSrc, Arc<Lyrics>)>,
    /// 線上查詢
    online: Online,
    pub picker: Picker,
    /// 使用者選過的來源與時間微調(第一次用到時才讀檔)
    choices: Option<HashMap<String, crate::lyrics::Choice>>,
    /// 目前這首的時間微調(秒;正值 = 歌詞晚一點出現)
    pub offset: f64,
    /// 這一首開始顯示純音訊畫面的時間(等歌曲資訊與長度到齊再自動查詢)
    since: Option<Instant>,
    /// 正在背景讀取的歌詞檔
    loading: Option<(PathBuf, Receiver<Option<Lyrics>>)>,
    /// 設給 mpv 的 video-margin-ratio(左, 右, 上, 下)
    pub(crate) margins: [f64; 4],
    /// 歌詞由這個畫面顯示,mpv 的字幕(同一個 .lrc)暫時隱藏
    subs_hidden: bool,
    /// 動態背景
    pub bg: crate::musicbg::MusicBg,
    /// 這一首已經為了「歌詞來源」視窗搜尋過全部的來源
    picker_searched: bool,
    /// 歌詞捲動的彈簧動畫
    scroll: LyrScroll,
    /// 背景翻譯歌詞(歌詞 Arc 位址, 是否手動, 結果通道)
    translating: Option<(usize, bool, TranslateRx)>,
    /// 已自動翻譯過的歌詞 Arc 位址(避免重複翻譯)
    auto_translated_id: usize,
    /// 設定視窗裡暫存的 Better Lyrics API 金鑰輸入
    pub bl_key_input: String,
}

/// 歌詞捲動:臨界阻尼彈簧(起步與停下都很柔和,中途換句也不會突然轉向)
#[derive(Default)]
pub struct LyrScroll {
    /// 目前捲到第幾句(有小數)與速度(句 / 秒)
    pub x: f32,
    pub v: f32,
    last: Option<Instant>,
    /// 歌詞換了(Arc 位址):直接跳到目標
    lyrics_id: usize,
}

impl LyrScroll {
    /// 往 target 前進一格;回傳 true = 還在動
    pub fn step(&mut self, target: f32, lyrics_id: usize, now: Instant) -> bool {
        let dt = self.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0).min(0.1);
        self.last = Some(now);
        let new = self.lyrics_id != lyrics_id || dt == 0.0;
        if new || (target - self.x).abs() > 6.0 {
            // 換了歌詞:直接到位;跳轉很遠:不要一路捲過去,從附近開始
            self.x = if new { target } else { target - 0.8 * (target - self.x).signum() };
            self.lyrics_id = lyrics_id;
            self.v = 0.0;
        }
        // 臨界阻尼彈簧,ω = 9(約 0.5 秒到位);細分步長讓低幀率時也穩定
        const W: f32 = 9.0;
        let mut t = dt;
        while t > 0.0 {
            let h = t.min(1.0 / 240.0);
            let a = W * W * (target - self.x) - 2.0 * W * self.v;
            self.v += a * h;
            self.x += self.v * h;
            t -= h;
        }
        let moving = (target - self.x).abs() > 0.002 || self.v.abs() > 0.01;
        if !moving {
            self.x = target;
            self.v = 0.0;
        }
        moving
    }
}

/// 候選歌詞的種類:下載過的看內容,還沒下載的看搜尋結果有沒有說是同步的
fn lyrics_badge(fetched: Option<&Result<crate::lyrics::Found, String>>, synced: Option<bool>) -> &'static str {
    use crate::lyrics::Found;
    match (fetched, synced) {
        (Some(Ok(Found::Ttml(_))), _) => t!("逐字同步", "word-synced"),
        (Some(Ok(Found::Synced(_, Some(_)))), _) => t!("同步+翻譯", "synced+translation"),
        (Some(Ok(Found::Synced(..))), _) | (_, Some(true)) => t!("同步", "synced"),
        (Some(Ok(Found::Plain(_))), _) | (_, Some(false)) => t!("純文字", "plain"),
        (Some(Ok(Found::Instrumental)), _) => t!("純音樂", "instrumental"),
        (Some(Ok(Found::Nothing)), _) => t!("沒有歌詞", "no lyrics"),
        (Some(Err(_)), _) => t!("失敗", "failed"),
        _ => "",
    }
}

/// 0..1 的平滑曲線
fn smooth01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl AudioView {
    /// 換了一部:歌曲資訊與歌詞清掉(「只播放聲音」維持)
    /// 測試用:載入的歌詞行數
    pub fn lyrics_len(&self) -> Option<usize> {
        self.lyrics.as_ref().map(|(_, l)| l.lines.len())
    }

    /// 測試用:歌詞來源與行數、線上查詢狀態
    pub fn lyrics_debug(&self) -> String {
        let online = match &self.online {
            Online::Idle => "idle".to_string(),
            Online::Searching(k, ..) => format!("searching({k})"),
            Online::Done(k, r) => format!("done({k}, {r:?})"),
        };
        let trans = self.lyrics.as_ref().map(|(_, l)| l.trans.iter().filter(|t| !t.is_empty()).count());
        let cands: Vec<String> = self.picker.cands.iter().take(12).map(|(c, s)| format!("{}:{}-{}({:.0}s,{s:.0})", c.src().id(), c.title, c.artist, c.dur)).collect();
        let first = self.lyrics.as_ref().and_then(|(_, l)| l.lines.iter().map(|(_, s)| s.clone()).find(|s| !s.is_empty()));
        format!(
            "src={:?} lines={:?} trans={trans:?} offset={} online={online} cands={} {:?} errors={:?} first={first:?}",
            self.lyrics.as_ref().map(|(s, _)| s),
            self.lyrics_len(),
            self.offset,
            self.picker.cands.len(),
            cands,
            self.picker.errors
        )
    }

    pub fn reset(&mut self) {
        self.meta = Meta::default();
        self.yt_guess = None;
        self.lyrics = None;
        self.loading = None;
        self.online = Online::Idle;
        self.since = None;
        self.offset = 0.0;
        self.picker_searched = false;
        self.translating = None;
        self.auto_translated_id = 0;
        let open = self.picker.open;
        self.picker = Picker { open, ..Default::default() };
        self.bg.reset_track();
    }

    fn choices(&mut self) -> &mut HashMap<String, crate::lyrics::Choice> {
        self.choices.get_or_insert_with(crate::lyrics::load_choices)
    }
}

fn spawn_load(path: PathBuf, tx: Sender<Option<Lyrics>>, wake: Arc<dyn Fn() + Send + Sync>) {
    let _ = std::thread::Builder::new().name("lyrics".into()).spawn(move || {
        let ok = std::fs::metadata(&path).map(|m| m.len() <= 2 * 1024 * 1024).unwrap_or(false);
        let res = if ok { std::fs::read(&path).ok().and_then(|b| parse_lrc(&crate::subs::decode_text(&b))) } else { None };
        let _ = tx.send(res);
        wake();
    });
}

/// 簡體歌詞轉成繁體(中文介面、設定開啟,而且歌詞看起來是簡體時)
fn localize(f: crate::lyrics::Found, to_trad: bool) -> crate::lyrics::Found {
    use crate::lyrics::Found;
    let conv = |s: String| if to_trad && crate::subs::detect_lang(&s) == "zh-Hans" { crate::subs::to_traditional(&s) } else { s };
    match f {
        Found::Synced(t, tr) => Found::Synced(conv(t), tr.map(conv)),
        Found::Plain(t) => Found::Plain(conv(t)),
        other => other,
    }
}

/// YouTube 的 MV(只有影片標題與頻道):整理歌名與演出者
fn yt_guess_from_meta(m: &Meta) -> Option<crate::lyrics::Query> {
    (m.artist.is_empty() && m.icy.is_empty() && !m.title.is_empty() && !m.uploader.is_empty())
        .then(|| crate::lyrics::Query::build(m, "", None, 0.0))
        .flatten()
}

/// 預覽用的前 8 行非空歌詞
fn picker_preview_text(l: &Lyrics) -> String {
    l.lines.iter().map(|(_, s)| s.as_str()).filter(|s| !s.is_empty()).take(8).collect::<Vec<_>>().join("\n")
}

impl App {
    /// 介面字型與歌詞字型:設定改了就重新設定 egui 的字型(下一格生效,字型圖集只在切換時重建一次)
    pub(crate) fn lyrics_font_tick(&mut self, ctx: &egui::Context) {
        if let Some((u, l)) = self.fonts_pending.take() {
            self.ui_font_loaded = u;
            self.lyr_font_loaded = l;
        }
        let want_ui = (!self.settings.appearance.ui_font.is_empty()).then_some(self.settings.appearance.ui_font.as_str());
        let want_lyr = (!self.settings.lyr_font.is_empty()).then_some(self.settings.lyr_font.as_str());
        if want_ui == self.ui_font_loaded.as_deref() && want_lyr == self.lyr_font_loaded.as_deref() {
            return;
        }
        let want_ui = want_ui.map(str::to_string);
        let want_lyr = want_lyr.map(str::to_string);
        let ui_file = want_ui.as_deref().and_then(crate::substyle::font_file);
        let lyr_file = want_lyr.as_deref().and_then(crate::substyle::font_file);
        let resolved_ui = if ui_file.is_some() { want_ui } else { None };
        let resolved_lyr = if lyr_file.is_some() { want_lyr } else { None };
        if resolved_ui == self.ui_font_loaded && resolved_lyr == self.lyr_font_loaded {
            return;
        }
        dbg_t(&format!("fonts update: ui={resolved_ui:?} lyr={resolved_lyr:?}"));
        ctx.set_fonts(crate::build_fonts(
            ui_file.as_ref().map(|(p, i)| (p.as_path(), *i)),
            lyr_file.as_ref().map(|(p, i)| (p.as_path(), *i)),
        ));
        self.fonts_pending = Some((resolved_ui, resolved_lyr));
        ctx.request_repaint();
    }

    /// 目前是不是純音訊畫面;Some(有封面)
    pub(crate) fn audio_mode(&self) -> Option<bool> {
        if !self.st.loaded {
            return None;
        }
        if self.audio.forced {
            return Some(false);
        }
        let has_audio = self.tracks.iter().any(|t| t.kind == "audio");
        // YouTube Music:歌曲的影像是靜止的封面(MV 則是影片),都縮在封面方框裡
        if has_audio && self.settings.ytmusic_view && self.cur_path.as_deref().is_some_and(is_ytmusic) {
            return Some(self.tracks.iter().any(|t| t.kind == "video" && t.selected));
        }
        let real_video = self.tracks.iter().any(|t| t.kind == "video" && !t.albumart);
        if has_audio && !real_video {
            Some(self.tracks.iter().any(|t| t.kind == "video" && t.albumart && t.selected))
        } else {
            None
        }
    }

    /// 正在顯示音樂畫面(封面 / 歌曲資訊 / 歌詞)
    pub(crate) fn audio_view_active(&self) -> bool {
        self.settings.audio_view && self.audio_mode().is_some()
    }

    pub(crate) fn toggle_audio_only(&mut self) {
        self.audio.forced = !self.audio.forced;
        self.mpv.set_str("vid", if self.audio.forced { "no" } else { "auto" });
        self.redraw.store(true, Ordering::Release);
        self.osd(if self.audio.forced { t!("只播放聲音(畫面已關閉)", "Audio only (video off)") } else { t!("恢復畫面", "Video on") });
    }

    pub(crate) fn on_metadata(&mut self, v: &mpv::Value) {
        let m = Meta::from_node(v);
        self.audio.yt_guess = yt_guess_from_meta(&m);
        self.audio.meta = m;
    }

    /// 音軌清單變了:找同名的 .lrc 歌詞(優先用目前選取的字幕軌)
    pub(crate) fn audio_find_lyrics(&mut self) {
        let is_lrc = |t: &features::Track| t.kind == "sub" && t.external && t.external_filename.to_ascii_lowercase().ends_with(".lrc");
        let pick = self.tracks.iter().filter(|t| is_lrc(t)).max_by_key(|t| t.selected).map(|t| PathBuf::from(&t.external_filename));
        let Some(p) = pick else { return };
        if self.audio.lyrics.as_ref().is_some_and(|(src, _)| matches!(src, LyricSrc::File(lp) if *lp == p)) || self.audio.loading.as_ref().is_some_and(|(lp, _)| *lp == p) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_load(p.clone(), tx, self.wake.clone());
        self.audio.loading = Some((p, rx));
    }

    fn poll_lyrics(&mut self) {
        let Some((p, rx)) = &self.audio.loading else { return };
        match rx.try_recv() {
            Ok(res) => {
                let p = p.clone();
                self.audio.loading = None;
                // 本機 .lrc 讀不到時保留已有的線上歌詞
                if let Some(l) = res {
                    self.audio.lyrics = Some((LyricSrc::File(p), Arc::new(l)));
                    if let Some(k) = self.lyrics_query().map(|q| q.key()) {
                        self.load_offset(&k);
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.audio.loading = None,
            Err(_) => {}
        }
    }

    fn has_local_lyrics(&self) -> bool {
        self.audio.loading.is_some() || matches!(self.audio.lyrics, Some((LyricSrc::File(_), _)))
    }

    /// 這首歌的查詢條件
    fn lyrics_query(&self) -> Option<crate::lyrics::Query> {
        crate::lyrics::Query::build(&self.audio.meta, &self.st.title, self.cur_path.as_deref(), self.st.dur)
    }

    /// 載入歌詞時:套用記住的時間微調
    fn load_offset(&mut self, key: &str) {
        self.audio.offset = self.audio.choices().get(key).map(|c| c.offset).unwrap_or(0.0);
    }

    /// 將設定中的 Better Lyrics API 位址與金鑰同步到查詢模組
    pub(crate) fn sync_better_lyrics_config(&self) {
        let key = crate::translate::open_secret(&self.settings.bl_api_key).unwrap_or_default();
        crate::lyrics::betterlyrics::set_config(&self.settings.bl_api_url, &key);
    }

    /// 線上找歌詞。manual = 使用者手動(不看設定、查過也重查、打開「歌詞來源」視窗)
    pub(crate) fn audio_online_lyrics(&mut self, manual: bool) {
        self.audio_online_lyrics_ex(manual, manual);
    }

    /// 線上找歌詞(供手機遙控呼叫時可不彈出電腦端視窗)
    pub(crate) fn audio_online_lyrics_ex(&mut self, manual: bool, open_picker: bool) {
        self.sync_better_lyrics_config();
        if self.audio_mode().is_none() && open_picker {
            if manual {
                self.osd(t!("只有播放音樂時能找歌詞", "Lyrics search only works while playing music"));
            }
            return;
        }
        if !manual && (!self.settings.lrclib_auto || self.has_local_lyrics()) {
            return;
        }
        let Some(q) = self.lyrics_query() else {
            if manual && open_picker {
                self.osd(t!("不知道歌名,無法找歌詞", "No song title to search for"));
            }
            return;
        };
        let key = q.key();
        match &self.audio.online {
            Online::Searching(k, ..) if *k == key => {
                if open_picker {
                    self.audio.picker.open = true;
                }
                return;
            }
            Online::Done(k, _) if *k == key && !manual => return,
            _ => {}
        }
        if !manual && matches!(&self.audio.lyrics, Some((LyricSrc::Online(k, ..), _)) if *k == key) {
            return;
        }
        let sources = crate::lyrics::sources_from(&self.settings.lyr_sources);
        if sources.is_empty() {
            if manual && open_picker {
                self.osd(t!("沒有啟用任何歌詞來源(偏好設定 → 播放)", "No lyrics sources are enabled (Preferences → Playback)"));
            }
            return;
        }
        // 已經有本機 .lrc:手動找只列出候選,不自動換掉
        let fetch_best = !self.has_local_lyrics();
        let choice = self.audio.choices().get(&key).cloned();
        let remembered = choice.as_ref().and_then(|c| c.candidate()).filter(|_| fetch_best && !manual);
        if open_picker {
            self.audio.picker.open = true;
        }
        dbg_t(&format!("lyrics query {q:?} sources={sources:?} remembered={}", remembered.is_some()));
        let to_trad = self.lyrics_to_trad();
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("lyrics".into()).spawn(move || {
            // 使用者選過的版本:直接下載;失敗再搜尋
            if let Some(c) = remembered {
                if let Ok(f @ (crate::lyrics::Found::Ttml(_) | crate::lyrics::Found::Synced(..) | crate::lyrics::Found::Plain(_))) = crate::lyrics::fetch(&c) {
                    let _ = tx.send(crate::lyrics::Outcome { candidates: vec![(c, 0.0)], errors: Vec::new(), chosen: Some((0, localize(f, to_trad))) });
                    wake();
                    return;
                }
            }
            let mut out = crate::lyrics::search_all(&q, &sources, fetch_best);
            out.chosen = out.chosen.map(|(i, f)| (i, localize(f, to_trad)));
            let _ = tx.send(out);
            wake();
        });
        self.audio.online = Online::Searching(key, manual && open_picker, rx);
    }

    /// 供背景邏輯(含視窗最小化與手機遙控)輪詢歌詞載入、線上搜尋、候選下載與翻譯結果
    pub(crate) fn audio_poll_tick(&mut self) {
        self.poll_lyrics();
        self.poll_online();
        self.poll_lyrics_translate();
        self.poll_picker();
        if self.audio_mode().is_some() {
            // 自動翻譯外語歌詞(來源沒附翻譯且使用者已開啟自動翻譯時)
            if self.settings.lyr_auto_translate && self.settings.lyr_translation && self.audio.lyrics.is_some() {
                self.audio_translate_lyrics(false);
            }
            // 自動查詢:等歌曲資訊與長度到齊(或 1.5 秒後)
            let since = *self.audio.since.get_or_insert_with(Instant::now);
            if self.settings.lrclib_auto && (self.st.dur > 0.0 || since.elapsed() > Duration::from_millis(1500)) {
                self.audio_online_lyrics(false);
            }
        }
    }

    /// 給手機遙控用的歌詞版本簽章(內容、候選、搜尋/翻譯狀態或時間微調任一改變時就會變)
    pub(crate) fn remote_lyrics_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some((src, lyr)) = &self.audio.lyrics {
            (Arc::as_ptr(lyr) as usize).hash(&mut h);
            match src {
                LyricSrc::File(p) => {
                    0u8.hash(&mut h);
                    p.hash(&mut h);
                }
                LyricSrc::Online(k, s, id) => {
                    1u8.hash(&mut h);
                    k.hash(&mut h);
                    s.id().hash(&mut h);
                    id.hash(&mut h);
                }
            }
        }
        (self.audio.offset.to_bits()).hash(&mut h);
        matches!(self.audio.online, Online::Searching(..)).hash(&mut h);
        if let Online::Done(k, r) = &self.audio.online {
            k.hash(&mut h);
            (*r as u8).hash(&mut h);
        }
        self.audio.translating.is_some().hash(&mut h);
        self.audio.picker.cands.len().hash(&mut h);
        self.audio.picker.fetched.len().hash(&mut h);
        self.audio.picker.errors.len().hash(&mut h);
        self.audio.picker.fetching.is_some().hash(&mut h);
        h.finish()
    }

    /// 給手機遙控 /api/{token}/lyrics 的完整歌詞與候選來源 JSON
    pub(crate) fn remote_lyrics_json(&self) -> String {
        let (src_name, src_id, cur_id) = match &self.audio.lyrics {
            Some((LyricSrc::File(_), _)) => (t!("本機 .lrc", "Local .lrc").to_string(), "file".to_string(), String::new()),
            Some((LyricSrc::Online(_, s, id), _)) => (s.name().to_string(), s.id().to_string(), id.clone()),
            None => (String::new(), String::new(), String::new()),
        };
        let searching = matches!(self.audio.online, Online::Searching(..)) || self.audio.picker.fetching.is_some();
        let translating = self.audio.translating.is_some();
        let status = if searching {
            t!("正在線上找歌詞…", "Searching online for lyrics…")
        } else if translating {
            t!("正在翻譯歌詞…", "Translating lyrics…")
        } else {
            match &self.audio.online {
                Online::Done(_, OnlineResult::Nothing) if self.audio.lyrics.is_none() => t!("找不到歌詞", "No lyrics found"),
                Online::Done(_, OnlineResult::Instrumental) if self.audio.lyrics.is_none() => t!("純音樂", "Instrumental"),
                Online::Done(_, OnlineResult::Failed) if self.audio.lyrics.is_none() => t!("無法連線到歌詞網站", "Couldn't reach the lyrics sites"),
                _ => "",
            }
        };
        let (has, synced, word_sync, lines) = match &self.audio.lyrics {
            Some((_, lyr)) => {
                let arr: Vec<serde_json::Value> = lyr
                    .lines
                    .iter()
                    .enumerate()
                    .take(3000)
                    .map(|(i, (t, s))| {
                        let end = lyr.ends.get(i).copied().unwrap_or(0.0);
                        let tr = lyr.trans.get(i).map(String::as_str).unwrap_or("");
                        let rm = lyr.roman.get(i).map(String::as_str).unwrap_or("");
                        let ws = lyr.words.get(i).map(Vec::as_slice).unwrap_or(&[]);
                        let mut obj = serde_json::Map::new();
                        obj.insert("t".into(), serde_json::json!(t));
                        if end > *t {
                            obj.insert("e".into(), serde_json::json!(end));
                        }
                        obj.insert("s".into(), serde_json::json!(s));
                        if !tr.is_empty() {
                            obj.insert("tr".into(), serde_json::json!(tr));
                        }
                        if !rm.is_empty() {
                            obj.insert("rm".into(), serde_json::json!(rm));
                        }
                        if !ws.is_empty() {
                            obj.insert(
                                "w".into(),
                                serde_json::json!(ws.iter().map(|w| serde_json::json!([w.start, w.end, w.text])).collect::<Vec<_>>()),
                            );
                        }
                        serde_json::Value::Object(obj)
                    })
                    .collect();
                (true, lyr.synced, lyr.has_word_sync(), arr)
            }
            None => (false, false, false, Vec::new()),
        };
        let pk = &self.audio.picker;
        let qdur = self.st.dur;
        let cands: Vec<serde_json::Value> = pk
            .cands
            .iter()
            .enumerate()
            .take(40)
            .map(|(i, (c, score))| {
                let in_use = matches!(&self.audio.lyrics, Some((LyricSrc::Online(_, s, id), _)) if *s == c.src() && *id == c.id);
                let badge = lyrics_badge(pk.fetched.get(&i), c.synced);
                let diff = if c.dur > 0.0 && qdur > 0.0 { Some(((c.dur - qdur) * 10.0).round() / 10.0) } else { None };
                serde_json::json!({
                    "i": i,
                    "src": c.src().name(),
                    "srcId": c.src().id(),
                    "id": c.id,
                    "title": c.title,
                    "artist": c.artist,
                    "album": c.album,
                    "diff": diff,
                    "badge": badge,
                    "score": score.round(),
                    "inUse": in_use,
                })
            })
            .collect();
        let errors: Vec<serde_json::Value> = pk.errors.iter().map(|(s, e)| serde_json::json!([s.name(), e])).collect();
        serde_json::json!({
            "has": has,
            "synced": synced,
            "wordSync": word_sync,
            "src": src_name,
            "srcId": src_id,
            "curId": cur_id,
            "offset": self.audio.offset,
            "searching": searching,
            "translating": translating,
            "status": status,
            "lines": lines,
            "cands": cands,
            "errors": errors,
        })
        .to_string()
    }

    /// 供手機遙控套用候選歌詞 i
    pub(crate) fn remote_lyrics_use(&mut self, i: usize) {
        self.picker_fetch(i, true);
    }

    fn lyrics_to_trad(&self) -> bool {
        self.settings.lyr_to_trad && !crate::i18n::en()
    }

    /// 下載到的歌詞 → 顯示用的 Lyrics(含逐字時間軸、翻譯與羅馬拼音)
    fn lyrics_of(&self, f: &crate::lyrics::Found) -> Option<Lyrics> {
        use crate::lyrics::Found;
        let to_trad = self.lyrics_to_trad();
        match f {
            Found::Ttml(xml) => {
                let mut l = crate::lyrics::ttml::parse_ttml(xml)?;
                l.localize_trad(to_trad);
                l.fill_romanization();
                Some(l)
            }
            Found::Synced(text, tr) => {
                let mut l = parse_lrc(text)?;
                if let Some(t) = tr.as_deref().and_then(parse_lrc) {
                    l.attach_translation(&t);
                }
                l.localize_trad(to_trad);
                l.fill_romanization();
                Some(l)
            }
            Found::Plain(text) => {
                let mut l = Lyrics::plain(text)?;
                l.localize_trad(to_trad);
                l.fill_romanization();
                Some(l)
            }
            _ => None,
        }
    }

    /// 翻譯目前的歌詞成繁體中文(背景執行)
    pub(crate) fn audio_translate_lyrics(&mut self, manual: bool) {
        let Some((_, lyr)) = self.audio.lyrics.clone() else {
            if manual {
                self.osd(t!("目前沒有歌詞可翻譯", "No lyrics loaded to translate"));
            }
            return;
        };
        let lyr_id = Arc::as_ptr(&lyr) as usize;
        if self.audio.translating.as_ref().is_some_and(|(id, ..)| *id == lyr_id) {
            return;
        }
        if !manual && (lyr.has_translation() || self.audio.auto_translated_id == lyr_id) {
            return;
        }
        let lang = crate::lyrics::romanize::detect_foreign_lang(&lyr.lines);
        let Some(lang) = lang else {
            if manual {
                self.osd(t!("這首歌詞已經是中文或無法辨識語言", "These lyrics are already in Chinese or language not detected"));
            }
            self.audio.auto_translated_id = lyr_id;
            return;
        };
        self.audio.auto_translated_id = lyr_id;
        let backend = if self.settings.translate_engine == "local" && crate::localtr::installed() {
            crate::lyrics::romanize::LyricsTranslator::Local { cpu_only: self.settings.local_cpu_only }
        } else if let Some(api_key) = crate::translate::open_key(&self.settings.gct_key) {
            crate::lyrics::romanize::LyricsTranslator::GoogleCloud { api_key }
        } else {
            crate::lyrics::romanize::LyricsTranslator::GoogleFree
        };
        let lines: Vec<String> = lyr.lines.iter().map(|(_, s)| s.clone()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.wake.clone();
        if manual {
            self.osd(t!("正在翻譯歌詞…", "Translating lyrics…"));
        }
        let _ = std::thread::Builder::new().name("lyrics-translate".into()).spawn(move || {
            let res = crate::lyrics::romanize::translate_lyrics(&lines, lang, &backend);
            let _ = tx.send(res);
            wake();
        });
        self.audio.translating = Some((lyr_id, manual, rx));
    }

    fn poll_lyrics_translate(&mut self) {
        let Some((lyr_id, manual, rx)) = &self.audio.translating else { return };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(t!("翻譯中斷", "Translation interrupted").to_string()),
        };
        let (lyr_id, manual) = (*lyr_id, *manual);
        self.audio.translating = None;
        match res {
            Ok(tr) => {
                if let Some((src, cur)) = self.audio.lyrics.clone() {
                    if Arc::as_ptr(&cur) as usize == lyr_id && tr.len() == cur.lines.len() {
                        let mut updated = (*cur).clone();
                        updated.trans = tr;
                        let new_arc = Arc::new(updated);
                        self.audio.auto_translated_id = Arc::as_ptr(&new_arc) as usize;
                        self.audio.lyrics = Some((src, new_arc));
                        self.redraw.store(true, Ordering::Release);
                        if manual {
                            self.osd(t!("歌詞翻譯完成", "Lyrics translated"));
                        }
                    }
                }
            }
            Err(e) => {
                dbg_t(&format!("lyrics translate failed: {e}"));
                if manual {
                    self.osd(tf!("歌詞翻譯失敗:{e}", "Lyrics translation failed: {e}"));
                }
            }
        }
    }

    /// 套用線上歌詞(候選 c)
    fn set_online_lyrics(&mut self, key: &str, c: &crate::lyrics::Candidate, l: Lyrics) {
        self.audio.lyrics = Some((LyricSrc::Online(key.to_string(), c.src(), c.id.clone()), Arc::new(l)));
        self.load_offset(key);
        self.redraw.store(true, Ordering::Release);
    }

    fn poll_online(&mut self) {
        let Online::Searching(key, manual, rx) = &self.audio.online else { return };
        let out = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => crate::lyrics::Outcome { errors: vec![(crate::lyrics::Source::Lrclib, t!("查詢中斷", "Search interrupted").to_string())], ..Default::default() },
        };
        let (key, manual) = (key.clone(), *manual);
        use crate::lyrics::Found;
        let mut result = if out.candidates.is_empty() && !out.errors.is_empty() { OnlineResult::Failed } else { OnlineResult::Nothing };
        let mut msg = String::new();
        if let Some((i, f)) = &out.chosen {
            let c = out.candidates[*i].0.clone();
            match self.lyrics_of(f) {
                // 查詢期間讀到本機 .lrc 時以本機為準
                Some(l) if !self.has_local_lyrics() => {
                    let n = l.lines.len();
                    msg = tf!("已從{}載入歌詞({n} 行)", "Loaded lyrics from {} ({n} lines)", c.src().name());
                    self.set_online_lyrics(&key, &c, l);
                    result = OnlineResult::Found;
                }
                Some(_) => result = OnlineResult::Found,
                None if matches!(f, Found::Instrumental) => {
                    result = OnlineResult::Instrumental;
                    msg = t!("這是純音樂", "This is an instrumental").into();
                }
                None => {}
            }
        }
        if result == OnlineResult::Nothing && msg.is_empty() {
            msg = t!("找不到這首歌的同步歌詞", "No synced lyrics found for this song").into();
        } else if result == OnlineResult::Failed {
            msg = t!("無法連線到歌詞網站", "Couldn't reach the lyrics sites").into();
        }
        dbg_t(&format!("lyrics result {result:?}: {} candidates, errors {:?}", out.candidates.len(), out.errors));
        // 「歌詞來源」視窗的內容(用了記住的版本時只有一個候選:視窗打開時再搜尋全部)
        let pk = &mut self.audio.picker;
        pk.key = key.clone();
        pk.cands = out.candidates;
        pk.errors = out.errors;
        pk.fetched.clear();
        pk.fetching = None;
        pk.preview = None;
        pk.preview_cache = None;
        if let Some((i, f)) = out.chosen {
            pk.fetched.insert(i, Ok(f));
        }
        self.audio.online = Online::Done(key, result);
        if manual && !msg.is_empty() {
            self.osd(msg);
        }
        self.redraw.store(true, Ordering::Release);
    }

    fn set_picker_preview(&mut self, i: usize, f: &crate::lyrics::Found) {
        if self.audio.picker.preview_cache.as_ref().is_some_and(|(ci, _)| *ci == i) {
            self.audio.picker.preview = Some(i);
            return;
        }
        let text = self.lyrics_of(f).map(|l| picker_preview_text(&l)).unwrap_or_default();
        self.audio.picker.preview = Some(i);
        self.audio.picker.preview_cache = Some((i, text));
    }

    /// 「歌詞來源」視窗:下載候選 i(apply = 下載完就套用)
    fn picker_fetch(&mut self, i: usize, apply: bool) {
        self.sync_better_lyrics_config();
        let Some((c, _)) = self.audio.picker.cands.get(i).cloned() else { return };
        if let Some(Ok(f)) = self.audio.picker.fetched.get(&i).cloned() {
            if apply {
                self.picker_apply(i, &f);
            } else {
                self.set_picker_preview(i, &f);
            }
            return;
        }
        let to_trad = self.lyrics_to_trad();
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("lyrics-fetch".into()).spawn(move || {
            let _ = tx.send(crate::lyrics::fetch(&c).map(|f| localize(f, to_trad)));
            wake();
        });
        self.audio.picker.fetching = Some((i, apply, rx));
    }

    fn poll_picker(&mut self) {
        let Some((i, apply, rx)) = &self.audio.picker.fetching else { return };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(t!("下載中斷", "Download interrupted").to_string()),
        };
        let (i, apply) = (*i, *apply);
        self.audio.picker.fetching = None;
        self.audio.picker.fetched.insert(i, res.clone());
        match res {
            Ok(f) => {
                self.set_picker_preview(i, &f);
                if apply {
                    self.picker_apply(i, &f);
                }
            }
            Err(e) => {
                self.audio.picker.preview = Some(i);
                self.audio.picker.preview_cache = None;
                if apply {
                    self.osd(tf!("無法下載歌詞:{e}", "Couldn't download the lyrics: {e}"));
                }
            }
        }
    }

    /// 使用候選 i 的歌詞,並記住這首歌用這個版本
    fn picker_apply(&mut self, i: usize, f: &crate::lyrics::Found) {
        let Some((c, _)) = self.audio.picker.cands.get(i).cloned() else { return };
        let Some(l) = self.lyrics_of(f) else {
            self.osd(t!("這個版本沒有歌詞", "This version has no lyrics"));
            return;
        };
        let key = self.audio.picker.key.clone();
        self.set_online_lyrics(&key, &c, l);
        let offset = self.audio.offset;
        let ch = self.audio.choices();
        ch.insert(key, crate::lyrics::Choice { src: c.src().id().into(), id: c.id.clone(), extra: c.extra.clone(), title: c.title.clone(), artist: c.artist.clone(), offset, at: crate::util::now_secs() });
        crate::lyrics::prune_choices(ch);
        crate::lyrics::save_choices(ch);
        self.osd(tf!("歌詞:使用{}的版本", "Lyrics: using the {} version", c.src().name()));
    }

    /// 測試用(SP_DEBUG_NAV):使用「歌詞來源」視窗的第 i 個候選
    pub(crate) fn lyrics_debug_use(&mut self, i: usize) {
        self.picker_fetch(i, true);
    }

    /// 時間微調(記在這首歌上)
    pub(crate) fn lyrics_nudge(&mut self, d: f64) {
        let Some(key) = self.lyrics_query().map(|q| q.key()) else { return };
        self.audio.offset = if d == 0.0 { 0.0 } else { ((self.audio.offset + d) * 10.0).round() / 10.0 }.clamp(-60.0, 60.0);
        let offset = self.audio.offset;
        let ch = self.audio.choices();
        let e = ch.entry(key).or_default();
        e.offset = offset;
        e.at = crate::util::now_secs();
        crate::lyrics::prune_choices(ch);
        crate::lyrics::save_choices(ch);
        self.osd(tf!("歌詞時間 {offset:+.1} 秒", "Lyrics timing {offset:+.1} s"));
    }

    /// 「歌詞來源」視窗
    pub(crate) fn lyrics_picker_window(&mut self, ctx: &egui::Context) {
        if !self.audio.picker.open {
            return;
        }
        if self.audio_mode().is_none() {
            self.audio.picker.open = false;
            return;
        }
        let mut open = true;
        let mut act: Option<(usize, bool)> = None;
        let mut research = false;
        let mut do_translate = false;
        let mut nudge = None;
        crate::ui_kit::dialog(ctx, t!("歌詞來源", "Lyrics sources"), &mut open, 480.0, Some(480.0), crate::ui_kit::DialogPos::Center, true, |ui| {
            let pal = crate::theme::palette(ui);
            let searching = matches!(self.audio.online, Online::Searching(..));
            let translating = self.audio.translating.is_some();
            let cur = match &self.audio.lyrics {
                Some((LyricSrc::File(p), _)) => tf!("本機檔案 {}", "Local file {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                Some((LyricSrc::Online(_, s, _), _)) => s.name().to_string(),
                None => t!("(沒有)", "(none)").to_string(),
            };
            ui.horizontal(|ui| {
                ui.label(tf!("目前的歌詞:{cur}", "Current lyrics: {cur}"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!searching, egui::Button::new(t!("重新搜尋", "Search again"))).clicked() {
                        research = true;
                    }
                    if self.audio.lyrics.is_some() && ui.add_enabled(!translating, egui::Button::new(t!("翻譯歌詞", "Translate"))).clicked() {
                        do_translate = true;
                    }
                    if searching || translating {
                        ui.spinner();
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(t!("時間微調", "Timing"));
                if ui.small_button("−0.5").on_hover_text(t!("歌詞提早出現", "Show lyrics earlier")).clicked() {
                    nudge = Some(-0.5);
                }
                if ui.small_button("−0.1").clicked() {
                    nudge = Some(-0.1);
                }
                ui.label(RichText::new(format!("{:+.1} s", self.audio.offset)).monospace());
                if ui.small_button("+0.1").clicked() {
                    nudge = Some(0.1);
                }
                if ui.small_button("+0.5").on_hover_text(t!("歌詞晚一點出現", "Show lyrics later")).clicked() {
                    nudge = Some(0.5);
                }
                if ui.small_button(t!("重設", "Reset")).clicked() {
                    nudge = Some(0.0);
                }
            });
            ui.separator();
            let pk = &self.audio.picker;
            if pk.cands.is_empty() && !searching {
                ui.label(RichText::new(t!("沒有找到候選的歌詞。可以按「重新搜尋」,或在「偏好設定 → 播放」啟用更多來源。", "No candidates found. Press 'Search again', or enable more sources in Preferences → Playback.")).weak());
            }
            let qdur = self.st.dur;
            egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                for src in crate::lyrics::sources_from(&self.settings.lyr_sources) {
                    let rows: Vec<usize> = (0..pk.cands.len()).filter(|&i| pk.cands[i].0.src() == src).collect();
                    let err = pk.errors.iter().find(|(s, _)| *s == src).map(|(_, e)| e.clone());
                    if rows.is_empty() && err.is_none() {
                        continue;
                    }
                    ui.label(RichText::new(src.name()).strong());
                    if let Some(e) = err {
                        ui.label(RichText::new(tf!("無法查詢:{e}", "Search failed: {e}")).small().color(pal.danger));
                    }
                    for i in rows {
                        let (c, score) = &pk.cands[i];
                        let in_use = matches!(&self.audio.lyrics, Some((LyricSrc::Online(_, s, id), _)) if *s == c.src() && *id == c.id);
                        ui.horizontal(|ui| {
                            let mut info = vec![c.artist.clone()];
                            if !c.album.is_empty() {
                                info.push(c.album.clone());
                            }
                            if c.dur > 0.0 && qdur > 0.0 {
                                info.push(format!("{:+.1}s", c.dur - qdur));
                            }
                            let badge = lyrics_badge(pk.fetched.get(&i), c.synced);
                            let text = format!("{}  —  {}", c.title, info.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "));
                            let busy = pk.fetching.as_ref().is_some_and(|(f, ..)| *f == i);
                            if ui.add_enabled(!in_use, egui::Button::new(if in_use { t!("使用中", "In use") } else { t!("使用", "Use") }).small()).clicked() {
                                act = Some((i, true));
                            }
                            if ui.small_button(t!("預覽", "Preview")).clicked() {
                                act = Some((i, false));
                            }
                            if busy {
                                ui.spinner();
                            }
                            if !badge.is_empty() {
                                ui.label(RichText::new(badge).small().color(pal.success));
                            }
                            ui.label(RichText::new(text).small()).on_hover_text(tf!("分數 {score:.0}", "Score {score:.0}"));
                        });
                    }
                    ui.add_space(4.0);
                }
            });
            if let Some(i) = pk.preview {
                ui.separator();
                match pk.fetched.get(&i) {
                    Some(Ok(_)) => {
                        let text = pk.preview_cache.as_ref().filter(|(ci, _)| *ci == i).map(|(_, s)| s.as_str()).unwrap_or("");
                        if text.is_empty() {
                            ui.label(RichText::new(t!("(沒有歌詞)", "(no lyrics)")).weak());
                        } else {
                            ui.label(RichText::new(text).small());
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(pal.danger));
                    }
                    None => {}
                }
            }
            ui.separator();
            crate::ui_kit::note(ui, t!("Better Lyrics 支援 TTML 逐字同步歌詞;網易雲音樂與酷狗是非官方的公開介面,可能隨時失效。選好的版本與時間微調會記住,下次播放這首歌時自動使用。", "Better Lyrics supports TTML word-synced lyrics. NetEase and Kugou are unofficial public APIs and may stop working at any time. Your choice and timing are remembered for this song."));
        });
        if !open {
            self.audio.picker.open = false;
        }
        if research {
            self.audio.online = Online::Idle;
            self.audio_online_lyrics(true);
        }
        if do_translate {
            self.audio_translate_lyrics(true);
        }
        if let Some(d) = nudge {
            self.lyrics_nudge(d);
        }
        if let Some((i, apply)) = act {
            self.picker_fetch(i, apply);
        }
        // 用了記住的版本:打開視窗時才搜尋全部的候選
        if self.audio.picker.open && self.audio.picker.cands.len() <= 1 && matches!(self.audio.online, Online::Done(..)) && !self.audio.picker.key.is_empty() && self.audio.picker.errors.is_empty() && !self.audio.picker_searched {
            self.audio.picker_searched = true;
            self.audio.online = Online::Idle;
            self.audio_online_lyrics(true);
        }
    }

    fn set_subs_hidden(&mut self, hide: bool) {
        if hide == self.audio.subs_hidden {
            return;
        }
        self.audio.subs_hidden = hide;
        let vis = !hide && self.sub_visible;
        self.mpv.set_flag("sub-visibility", vis);
        self.mpv.set_flag("secondary-sub-visibility", vis);
    }

    fn set_margins(&mut self, m: [f64; 4]) {
        if self.audio.margins.iter().zip(&m).all(|(a, b)| (a - b).abs() < 1e-4) {
            return;
        }
        for (k, v) in ["video-margin-ratio-left", "video-margin-ratio-right", "video-margin-ratio-top", "video-margin-ratio-bottom"].iter().zip(m) {
            self.mpv.set_f64_async(k, v);
        }
        self.audio.margins = m;
        self.redraw.store(true, Ordering::Release);
    }

    /// 在影片區域上畫純音訊畫面(不是純音訊時把封面的邊界還原)
    pub(crate) fn audio_view_ui(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(has_cover) = self.audio_mode().filter(|_| self.settings.audio_view) else {
            self.set_margins([0.0; 4]);
            self.set_subs_hidden(false);
            self.audio.bg.stop_spectrum();
            return;
        };
        // 歌詞畫在這裡:mpv 不要再把同一個 .lrc 當字幕疊在封面上
        self.set_subs_hidden(matches!(self.audio.lyrics, Some((LyricSrc::File(_), _))));
        let mini = self.is_mini();
        let margin_pct = (!self.settings.audio_margin_auto).then_some(self.settings.audio_margin_pct);
        let layout = |r: Rect| if mini { audio_layout_mini(r) } else { audio_layout(r, margin_pct) };
        let (cover, text) = layout(rect);
        // mpv 一律把封面畫在整個視訊區域的版面位置;全螢幕轉場時再從貼圖的這一塊搬到動畫中的位置
        let cover_uv = Rect::from_min_max(
            Pos2::new((cover.min.x - rect.min.x) / rect.width().max(1.0), (cover.min.y - rect.min.y) / rect.height().max(1.0)),
            Pos2::new((cover.max.x - rect.min.x) / rect.width().max(1.0), (cover.max.y - rect.min.y) / rect.height().max(1.0)),
        );
        if has_cover {
            let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
            self.set_margins([
                ((cover.min.x - rect.min.x) as f64 / w).clamp(0.0, 1.0),
                ((rect.max.x - cover.max.x) as f64 / w).clamp(0.0, 1.0),
                ((cover.min.y - rect.min.y) as f64 / h).clamp(0.0, 1.0),
                ((rect.max.y - cover.max.y) as f64 / h).clamp(0.0, 1.0),
            ]);
        } else {
            self.set_margins([0.0; 4]);
        }
        // 全螢幕轉場中:整個音樂畫面畫在放大 / 縮小中的方框裡,封面與文字從一種版面平順移到另一種
        // (兩端的版面各自算好再內插,直的視窗切到橫的螢幕時才不會中途跳一下)
        let fs = self.fs_view(rect);
        let (rect, cover, (text, text_alpha)) = match &fs {
            Some(v) => {
                let (a, b) = (layout(v.from), layout(v.to));
                (v.win(), v.lerp(a.0, b.0), move_text(a, b, v))
            }
            None => (rect, cover, (text, 1.0)),
        };
        // 背景(動態效果;有封面時把封面重畫在上面)
        let animate = self.music_bg(ui, rect, has_cover.then_some((cover, cover_uv)), fs.is_some());
        let p = ui.painter_at(rect);
        if !has_cover {
            draw_note(&p, cover, crate::theme::palette(ui).surface_alt);
        }
        if animate {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else if !self.st.paused && self.audio.lyrics.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        // 文字(這個 ui 之後不再畫別的東西,不必還原透明度)
        ui.multiply_opacity(text_alpha);
        let p = ui.painter_at(rect);
        let m = &self.audio.meta;
        let yt_guess = self.audio.yt_guess.as_ref();
        let title = if !m.icy.is_empty() {
            m.icy.clone()
        } else if let Some(q) = yt_guess {
            q.title.clone()
        } else if !m.title.is_empty() {
            m.title.clone()
        } else {
            self.st.title.clone()
        };
        // 次要文字走主題字級階梯(高解析度 / 使用者字級設定會一併套用)
        let ts = crate::theme::theme(ui.ctx()).type_scale;
        let mut y = text.min.y;
        let wrap = |s: &str, size: f32, col: Color32| p.layout(s.to_string(), FontId::proportional(size), col, text.width());
        let title_sz = if mini { 14.5 } else { 26.0 };
        let title_txt = if mini { features::clip_text(&title, 40) } else { title };
        let g = wrap(&title_txt, title_sz, Color32::WHITE);
        let gh = g.size().y;
        p.galley(Pos2::new(text.min.x, y), g, Color32::WHITE);
        y += gh + if mini { 2.0 } else { 6.0 };
        // 沒有演出者標籤(YouTube 的 MV)時顯示頻道名稱
        let up = match yt_guess {
            Some(q) => q.artist.clone(),
            None if m.artist.is_empty() => crate::lyrics::clean_uploader(&m.uploader),
            None => String::new(),
        };
        let sub: Vec<&str> = if mini {
            [m.artist.as_str(), up.as_str()].into_iter().filter(|s| !s.is_empty()).take(1).collect()
        } else {
            [m.artist.as_str(), up.as_str(), m.album.as_str()].into_iter().filter(|s| !s.is_empty()).collect()
        };
        if !sub.is_empty() {
            let sub_sz = if mini { 11.5 } else { 16.0 };
            let g = wrap(&sub.join("  ·  "), sub_sz, Color32::from_gray(190));
            let gh = g.size().y;
            p.galley(Pos2::new(text.min.x, y), g, Color32::from_gray(190));
            y += gh + if mini { 2.0 } else { 4.0 };
        }
        if self.audio.forced && !mini {
            let hint = match self.keymap.label(keymap::Act::AudioOnly) {
                k if k.is_empty() => t!("畫面已關閉(「更多 → 工具 → 只播放聲音」可恢復)", "Video is off ('More → Tools → Audio only' turns it back on)").to_string(),
                k => tf!("畫面已關閉({k} 可恢復)", "Video is off ({k} turns it back on)"),
            };
            p.text(Pos2::new(text.min.x, y + 4.0), Align2::LEFT_TOP, hint, FontId::proportional(ts[1]), Color32::from_gray(140));
            y += 22.0;
        }
        y += if mini { 6.0 } else { 14.0 };
        // 最下面:歌詞來源與「換一個」(迷你模式隱藏,把空間完整留給歌詞)
        let src_label = if mini {
            None
        } else {
            match &self.audio.lyrics {
                Some((LyricSrc::File(_), _)) => Some(t!("歌詞:本機 .lrc  ·  線上找…", "Lyrics: local .lrc  ·  Search online…").to_string()),
                Some((LyricSrc::Online(_, s, _), _)) => Some(tf!("歌詞來源:{}  ·  換一個…", "Lyrics: {}  ·  Choose another…", s.name())),
                None => match &self.audio.online {
                    Online::Done(..) => Some(t!("找歌詞…", "Find lyrics…").to_string()),
                    _ => None,
                },
            }
        };
        let bottom = text.max.y.min(rect.max.y - 8.0);
        let lyr_bottom = if let Some(label) = src_label {
            let g = p.layout_no_wrap(label, FontId::proportional(ts[0]), Color32::from_gray(150));
            let r = Rect::from_min_size(Pos2::new(text.min.x, bottom - g.size().y), g.size());
            let resp = ui.interact(r, egui::Id::unique("lyrics_src_link"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let col = if resp.hovered() { Color32::WHITE } else { Color32::from_gray(150) };
            p.galley(r.min, g, col);
            if resp.clicked() {
                self.audio_online_lyrics(true);
                self.audio.picker.open = true;
            }
            bottom - 22.0
        } else {
            bottom
        };
        if self.audio.lyrics.is_none() {
            let status = match &self.audio.online {
                Online::Searching(..) => Some(t!("正在線上找歌詞…", "Searching online for lyrics…")),
                Online::Done(_, OnlineResult::Nothing) => Some(t!("找不到歌詞", "No lyrics found")),
                Online::Done(_, OnlineResult::Instrumental) => Some(t!("純音樂", "Instrumental")),
                Online::Done(_, OnlineResult::Failed) => Some(t!("無法連線到歌詞網站", "Couldn't reach the lyrics sites")),
                _ => None,
            };
            if let Some(s) = status {
                p.text(Pos2::new(text.min.x, y), Align2::LEFT_TOP, s, FontId::proportional(ts[2]), Color32::from_gray(150));
            }
            return;
        }
        let Some((_, lyr)) = self.audio.lyrics.clone() else { return };
        let area = Rect::from_min_max(Pos2::new(text.min.x, y), Pos2::new(text.max.x, lyr_bottom.max(y + 60.0).min(rect.max.y - 8.0)));
        if area.height() < 30.0 {
            return;
        }
        let pos = self.st.pos + self.pos_at.elapsed().as_secs_f64().min(0.5) * if self.st.paused { 0.0 } else { self.st.speed };
        self.draw_lyrics(ui, area, &lyr, pos - self.audio.offset);
    }

    /// 歌詞:依設定的字級、字型、對齊、動畫畫在 area 裡
    fn draw_lyrics(&mut self, ui: &egui::Ui, area: Rect, lyr: &Lyrics, pos: f64) {
        let s = &self.settings;
        let mini = self.is_mini();
        let anim = s.lyr_anim.clone();
        let anim = anim.as_str();
        let [r, g, b] = s.lyr_color;
        let hi = Color32::from_rgb(r, g, b);
        let family = if self.lyr_font_loaded.is_some() { egui::FontFamily::Name("lyrics".into()) } else { egui::FontFamily::Proportional };
        let center = s.lyr_align == "center";
        let show_tr = s.lyr_translation;
        let show_roman = s.lyr_romanize;
        // 迷你模式一律開啟換行,避免歌詞超出小視窗右邊界
        let wrap_w = if mini || s.lyr_wrap { area.width() } else { f32::INFINITY };
        let n = lyr.lines.len();
        let has_words = lyr.has_word_sync();
        // 目前這句;純文字歌詞依播放進度慢慢往下捲
        let (cur, target) = if lyr.synced {
            let c = lyr.current(pos);
            (c, c.map(|i| i as f32).unwrap_or(-1.0))
        } else {
            let f = if self.st.dur > 0.0 { (pos / self.st.dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
            (None, f * n.saturating_sub(1) as f32)
        };
        // 迷你模式自適應字級:盡量單行完整容納目前這句歌詞,長句則允許 2 行換行且不小於清晰可讀下限
        let (base, big) = if mini {
            let cur_txt = cur.and_then(|i| lyr.lines.get(i)).map(|(_, t)| t.as_str()).unwrap_or("");
            let next_txt = cur.and_then(|i| lyr.lines.get(i + 1)).map(|(_, t)| t.as_str()).unwrap_or("");
            mini_lyric_sizes(area, cur_txt, next_txt, s.lyr_size, s.lyr_scale)
        } else {
            (s.lyr_size, s.lyr_size * s.lyr_scale)
        };
        let ctx = ui.ctx();
        let shown = if anim == "none" {
            target
        } else {
            let id = lyr as *const Lyrics as usize;
            if self.audio.scroll.step(target, id, Instant::now()) {
                // 動畫進行中:每一格都重畫,才會順
                ctx.request_repaint();
            }
            self.audio.scroll.x
        };
        // 每一句的強調程度(0..1)直接由捲動位置決定:前一句淡出、下一句淡入和捲動完全同步
        let emph = |i: usize| -> f32 {
            if anim == "none" || !lyr.synced {
                return (Some(i) == cur) as u8 as f32;
            }
            if cur.is_none() {
                return 0.0;
            }
            smooth01(1.0 - (i as f32 - shown).abs())
        };
        if (anim == "glow" || (has_words && anim != "none")) && lyr.synced && !self.st.paused {
            // 卡拉 OK / 逐字同步跟著播放進度以 60fps 重畫
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        let layout = |text: &str, size: f32, col: Color32| {
            let mut job = egui::text::LayoutJob::simple(text.to_string(), FontId::new(size, family.clone()), col, wrap_w);
            if center {
                job.halign = egui::Align::Center;
            }
            ui.painter().layout_job(job)
        };
        let layout_words = |ws: &[WordSpan], size: f32, col_fn: &dyn Fn(&WordSpan) -> Color32| {
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = wrap_w;
            if center {
                job.halign = egui::Align::Center;
            }
            let fid = FontId::new(size, family.clone());
            for w in ws {
                job.append(&w.text, 0.0, egui::TextFormat::simple(fid.clone(), col_fn(w)));
            }
            ui.painter().layout_job(job)
        };
        if n == 0 {
            return;
        }
        let gap = base * if mini { 0.38 } else { 0.55 };
        let roman_size = ((base * 0.76).max(9.0) * 2.0).round() / 2.0;
        let tr_size = ((base * 0.82).max(9.0) * 2.0).round() / 2.0;
        struct Row {
            main: Arc<egui::Galley>,
            size: f32,
            roman: Option<Arc<egui::Galley>>,
            tr: Option<Arc<egui::Galley>>,
            h: f32,
            e: f32,
        }
        let make_row = |i: usize| -> Row {
            let (_, text) = &lyr.lines[i];
            let e = emph(i);
            // 字級也連續變化(版面不會在換句時突然跳動);「放大」動畫放得更大一些
            let top_size = if anim == "zoom" { big * 1.15 } else { big };
            // 取到 0.5 pt:egui 每個不同字級都會重新點陣化字形放進字型圖集,連續字級會讓圖集
            // 一路長到 16K×16K(約 1 GB,GPU 端再一份),記憶體衝到 3 GB 左右
            let size = ((base + (top_size - base) * e) * 2.0).round() / 2.0;
            let txt = if text.is_empty() { "…" } else { text.as_str() };
            // PLACEHOLDER:畫的時候才決定顏色(painter.galley 的顏色只套用在 PLACEHOLDER 的文字上)
            let main = layout(txt, size, Color32::PLACEHOLDER);
            let roman = lyr.roman.get(i).filter(|r| show_roman && !r.is_empty()).map(|r| layout(r, roman_size, Color32::PLACEHOLDER));
            let tr = lyr.trans.get(i).filter(|t| show_tr && !t.is_empty()).map(|t| layout(t, tr_size, Color32::PLACEHOLDER));
            let h = main.size().y
                + roman.as_ref().map(|g| g.size().y + 2.0).unwrap_or(0.0)
                + tr.as_ref().map(|g| g.size().y + 2.0).unwrap_or(0.0)
                + gap;
            Row { main, size, roman, tr, h, e }
        };
        // 只從目前這句向外排版到超出可視區為止(原本每幀硬排 80 行)
        let lo = (shown.floor() as i64 - 40).max(0) as usize;
        let hi_i = ((shown.ceil() as i64) + 40).clamp(0, n as i64) as usize;
        let anchor = area.min.y + area.height() * if mini { 0.36 } else { 1.0 / 3.0 };
        let fi = (shown.max(lo as f32).floor() as usize).clamp(lo, hi_i - 1);
        let frac = (shown - fi as f32).clamp(0.0, 1.0);
        let row_k = make_row(fi);
        let row_next = (fi + 1 < hi_i).then(|| make_row(fi + 1));
        let half_k = row_k.main.size().y / 2.0;
        let half_next = row_next.as_ref().map(|r| r.main.size().y / 2.0).unwrap_or(half_k);
        let top_k = anchor - ((1.0 - frac) * half_k + frac * (row_k.h + half_next));
        let mut vis: Vec<(usize, f32, Row)> = Vec::with_capacity(24);
        let mut next_top = top_k + row_k.h;
        vis.push((fi, top_k, row_k));
        if let Some(rn) = row_next {
            let h = rn.h;
            vis.push((fi + 1, next_top, rn));
            next_top += h;
        }
        for i in (fi + 2)..hi_i {
            if next_top > area.max.y {
                break;
            }
            let r = make_row(i);
            let h = r.h;
            vis.push((i, next_top, r));
            next_top += h;
        }
        let mut prev_bottom = top_k;
        for i in (lo..fi).rev() {
            if prev_bottom < area.min.y {
                break;
            }
            let r = make_row(i);
            prev_bottom -= r.h;
            vis.push((i, prev_bottom, r));
        }
        let lp = ui.painter_at(area);
        let x = if center { area.center().x } else { area.min.x };
        for (i, top, row) in vis.iter() {
            let (i, top) = (*i, *top);
            if top > area.max.y || top + row.h < area.min.y {
                continue;
            }
            let d = (i as f32 - shown).abs();
            let dist = smooth01(d / 4.0);
            let rest = Color32::from_gray((215.0 - dist * 110.0) as u8);
            let fade_rest = if anim == "fade" { 1.0 - 0.82 * smooth01(d / 3.0) } else { 1.0 };
            let col = lerp_color(with_a(rest, fade_rest), hi, row.e);
            let pos2 = Pos2::new(x, top);
            let line_words = lyr.words.get(i).map(Vec::as_slice).unwrap_or(&[]);
            if !line_words.is_empty() && row.e > 0.01 && lyr.synced && anim != "none" {
                // 逐字同步(TTML / Enhanced LRC):每個字依起訖時間平滑填色,完整支援換行與置中對齊
                let unsung = lerp_color(with_a(rest, fade_rest), with_a(Color32::from_gray(225), 0.52), row.e);
                let word_prog = |w: &WordSpan| -> f32 {
                    if pos <= w.start {
                        0.0
                    } else if pos >= w.end {
                        1.0
                    } else {
                        ((pos - w.start) / (w.end - w.start).max(0.05)).clamp(0.0, 1.0) as f32
                    }
                };
                if anim == "glow" {
                    let glow_g = layout_words(line_words, row.size, &|w| {
                        let wp = smooth01(word_prog(w));
                        if wp <= 0.01 { Color32::TRANSPARENT } else { with_a(hi, 0.24 * wp * row.e) }
                    });
                    for (dx, dy) in [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5), (-1.0, -1.0), (1.0, 1.0)] {
                        lp.galley(pos2 + Vec2::new(dx, dy), glow_g.clone(), Color32::WHITE);
                    }
                }
                let word_g = layout_words(line_words, row.size, &|w| {
                    let wp = smooth01(word_prog(w));
                    lerp_color(unsung, hi, wp * row.e)
                });
                lp.galley(pos2, word_g, Color32::WHITE);
            } else if anim == "glow" && row.e > 0.01 && lyr.synced {
                // 逐行發光卡拉 OK:同一句用半透明的強調色疊幾次,再依這句的進度由左到右填上強調色
                for (dx, dy) in [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5), (-1.0, -1.0), (1.0, 1.0)] {
                    lp.galley(pos2 + Vec2::new(dx, dy), row.main.clone(), with_a(hi, 0.22 * row.e));
                }
                lp.galley(pos2, row.main.clone(), with_a(Color32::from_gray(215), 1.0));
                let t0 = lyr.lines[i].0;
                let end_t = lyr.ends.get(i).copied().filter(|&e| e > t0);
                let t1 = end_t.unwrap_or_else(|| lyr.lines.get(i + 1).map(|l| l.0).unwrap_or(t0 + 5.0)).max(t0 + 0.1);
                let prog = if Some(i) == cur { ((pos - t0) / (t1 - t0)).clamp(0.0, 1.0) as f32 } else if cur.is_some_and(|c| i < c) { 1.0 } else { 0.0 };
                let gr = row.main.rect.translate(pos2.to_vec2());
                let clip = Rect::from_min_max(gr.min, Pos2::new(gr.min.x + gr.width() * prog, gr.max.y)).intersect(area);
                lp.with_clip_rect(clip).galley(pos2, row.main.clone(), hi);
            } else {
                lp.galley(pos2, row.main.clone(), col);
            }
            let mut sub_y = top + row.main.size().y + 2.0;
            if let Some(rm) = &row.roman {
                let rc = lerp_color(with_a(rest, 0.65 * fade_rest), with_a(Color32::from_gray(225), 0.78), row.e * 0.85);
                lp.galley(Pos2::new(x, sub_y), rm.clone(), rc);
                sub_y += rm.size().y + 2.0;
            }
            if let Some(tr) = &row.tr {
                let tc = lerp_color(with_a(rest, 0.8 * fade_rest), with_a(hi, 0.85), row.e * 0.8);
                lp.galley(Pos2::new(x, sub_y), tr.clone(), tc);
            }
        }
    }
}

fn with_a(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * a.clamp(0.0, 1.0)) as u8)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// music.youtube.com 的網址
pub fn is_ytmusic(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let l = s.to_ascii_lowercase();
    l.strip_prefix("https://").or_else(|| l.strip_prefix("http://")).is_some_and(|r| r.split(['/', '?', '#']).next() == Some("music.youtube.com"))
}

/// 全螢幕轉場中的文字區與不透明度。兩端都是左右並排(或都是上下排)時直接移過去;
/// 一種換成另一種時,直接移會壓到封面,所以在原位淡出、到新位置淡入
fn move_text(a: (Rect, Rect), b: (Rect, Rect), v: &crate::fsanim::FsView) -> (Rect, f32) {
    let beside = |l: (Rect, Rect)| l.0.max.x <= l.1.min.x;
    if beside(a) == beside(b) {
        (v.lerp(a.1, b.1), 1.0)
    } else if v.t < 0.5 {
        (a.1, 1.0 - 2.0 * v.t)
    } else {
        (b.1, 2.0 * v.t - 1.0)
    }
}

/// 封面方框與文字區(寬的視窗左右並排,窄的上下排)
pub fn audio_layout(r: Rect, margin_pct: Option<f32>) -> (Rect, Rect) {
    let (w, h) = (r.width(), r.height());
    if w >= h * 1.25 {
        let side = (h * 0.62).min(w * 0.40).max(40.0);
        let (cover, text_x, text_w);
        match margin_pct {
            None => {
                // 自動:封面與歌詞的位置和以前一樣,歌詞右邊距 = 封面左邊距(左右對稱,隨視窗縮放)
                let tw0 = (w * 0.45).clamp(120.0, 560.0);
                // 文字的位置不變(封面 + 36 px + 文字置中時的位置);封面往左移,和歌詞之間留寬一點的間距
                // (視窗寬的 8%,36~160 px;左邊至少留 16 px)
                let tx = r.center().x + (side + 36.0 - tw0) / 2.0;
                let gap = (w * 0.08).clamp(36.0, 160.0).min(tx - side - (r.min.x + 16.0)).max(36.0);
                cover = Rect::from_min_size(Pos2::new(tx - gap - side, r.center().y - side / 2.0), Vec2::splat(side));
                let margin = (cover.min.x - r.min.x).max(8.0);
                text_x = tx;
                text_w = (r.max.x - margin - tx).max(120.0);
            }
            Some(pct) => {
                // 手動:左右各留 pct% 的寬度,中間依序放封面、間距、歌詞
                let margin = (w * pct / 100.0).clamp(8.0, w * 0.3);
                let gap = (w * 0.08).clamp(36.0, 160.0);
                let avail = (w - 2.0 * margin).max(160.0);
                let mut side = side.min(avail * 0.5).max(40.0);
                let mut tw = avail - side - gap;
                if tw < 120.0 {
                    side = (avail - gap - 120.0).max(40.0);
                    tw = (avail - side - gap).max(60.0);
                }
                cover = Rect::from_min_size(Pos2::new(r.min.x + margin, r.center().y - side / 2.0), Vec2::splat(side));
                text_x = cover.max.x + gap;
                text_w = tw;
            }
        }
        let text = Rect::from_min_max(Pos2::new(text_x, cover.min.y), Pos2::new(text_x + text_w, r.max.y - 12.0));
        (cover, text)
    } else {
        let side = (w * 0.6).min(h * 0.42).max(40.0);
        let cover = Rect::from_min_size(Pos2::new(r.center().x - side / 2.0, r.min.y + h * 0.06), Vec2::splat(side));
        let frac = margin_pct.map(|p| (1.0 - 2.0 * p / 100.0).clamp(0.4, 1.0)).unwrap_or(0.86);
        let tw = (w * frac).max(120.0);
        let text = Rect::from_min_max(Pos2::new(r.center().x - tw / 2.0, cover.max.y + 18.0), Pos2::new(r.center().x + tw / 2.0, r.max.y - 8.0));
        (cover, text)
    }
}

/// 迷你模式的精簡版面:縮小留白與封面佔比,把寬度與高度盡量留給歌詞
pub fn audio_layout_mini(r: Rect) -> (Rect, Rect) {
    let (w, h) = (r.width(), r.height());
    if w >= h * 1.15 {
        let margin = 12.0f32.min(w * 0.04);
        let gap = 14.0f32.min(w * 0.04);
        let side = (h * 0.62).min(w * 0.28).max(40.0);
        let cover = Rect::from_min_size(Pos2::new(r.min.x + margin, r.center().y - side / 2.0), Vec2::splat(side));
        let text_x = cover.max.x + gap;
        let text_w = (r.max.x - margin - text_x).max(100.0);
        let text = Rect::from_min_max(Pos2::new(text_x, r.min.y + 10.0), Pos2::new(text_x + text_w, r.max.y - 10.0));
        (cover, text)
    } else {
        let side = (w * 0.38).min(h * 0.30).max(40.0);
        let cover = Rect::from_min_size(Pos2::new(r.center().x - side / 2.0, r.min.y + 8.0), Vec2::splat(side));
        let margin = 10.0f32;
        let text = Rect::from_min_max(Pos2::new(r.min.x + margin, cover.max.y + 8.0), Pos2::new(r.max.x - margin, r.max.y - 8.0));
        (cover, text)
    }
}

/// 估算一行歌詞的視覺寬度(以全形 em 為單位)
fn est_line_ems(s: &str) -> f32 {
    s.chars()
        .map(|c| {
            if c.is_ascii_whitespace() {
                0.35
            } else if c.is_ascii() {
                0.56
            } else {
                1.0
            }
        })
        .sum()
}

/// 迷你模式自適應歌詞字級(回傳 `(base, big)`,量化至 0.5 pt):
/// - 依目前與下一句歌詞長度、歌詞區寬高動態調整,盡量單行完整容納目前這句
/// - 很長的句子允許換成 2 行,絕不小於清晰可讀下限(`big >= 13.0 px`, `base >= 11.5 px`)
pub fn mini_lyric_sizes(area: Rect, cur_txt: &str, next_txt: &str, user_base: f32, user_scale: f32) -> (f32, f32) {
    const MIN_ACTIVE: f32 = 13.0;
    const MIN_BASE: f32 = 11.5;
    let scale = user_scale.clamp(1.0, 1.25);
    let max_active = (user_base * user_scale).min((area.height() * 0.28).clamp(15.0, 22.0)).max(MIN_ACTIVE);
    let ems = est_line_ems(cur_txt).max(est_line_ems(next_txt) * 0.85).max(4.0);
    let w = area.width().max(80.0);
    // 優先單行完整容納;若單行會小於 MIN_ACTIVE,改以 2 行換行空間計算並維持 >= MIN_ACTIVE
    let one_line = (w * 0.94) / ems;
    let fitted = if one_line >= MIN_ACTIVE {
        one_line
    } else {
        ((w * 1.85) / ems).max(MIN_ACTIVE)
    };
    let big = ((fitted.clamp(MIN_ACTIVE, max_active)) * 2.0).round() / 2.0;
    let base = (((big / scale).clamp(MIN_BASE, big)) * 2.0).round() / 2.0;
    (base, big)
}

/// 沒有封面時的音符圖示
fn draw_note(p: &egui::Painter, r: Rect, box_bg: Color32) {
    p.rect_filled(r, 12.0, box_bg);
    let s = r.width();
    let c = r.center();
    let col = Color32::from_gray(150);
    let head = c + Vec2::new(-0.10 * s, 0.17 * s);
    let rad = 0.085 * s;
    p.circle_filled(head, rad, col);
    let top = Pos2::new(head.x + rad * 0.92, c.y - 0.24 * s);
    p.line_segment([Pos2::new(head.x + rad * 0.92, head.y), top], Stroke::new((0.025 * s).max(2.0), col));
    p.add(Shape::convex_polygon(
        vec![top, top + Vec2::new(0.16 * s, 0.07 * s), top + Vec2::new(0.16 * s, 0.13 * s), top + Vec2::new(0.0, 0.07 * s)],
        col,
        Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_spring_is_smooth() {
        let mut sc = LyrScroll::default();
        let t0 = Instant::now();
        sc.step(0.0, 1, t0);
        // 換到下一句:一開始慢、中間快、最後慢慢停下,不會衝過頭
        let mut xs = Vec::new();
        for f in 1..=60 {
            sc.step(1.0, 1, t0 + Duration::from_millis(f * 16));
            xs.push(sc.x);
        }
        assert!(xs[0] < 0.05, "gentle start: {}", xs[0]);
        assert!(xs.windows(2).all(|w| w[1] >= w[0] - 1e-6), "monotonic");
        assert!(xs.iter().all(|x| *x <= 1.0 + 1e-4), "no overshoot");
        assert!((xs[59] - 1.0).abs() < 0.01, "settled after ~1 s: {}", xs[59]);
        // 跳轉很遠:從目標附近開始
        sc.step(30.0, 1, t0 + Duration::from_millis(2000));
        assert!(sc.x > 28.0);
        // 換了歌詞:直接到位
        sc.step(3.0, 2, t0 + Duration::from_millis(2016));
        assert_eq!(sc.x, 3.0);
        assert_eq!(smooth01(0.5), 0.5);
    }

    #[test]
    fn lrc_basic() {
        let l = parse_lrc("[ti:Song]\n[ar:Someone]\n[00:01.50]第一句\n[00:05.00][01:00.00]重複\n\n[00:03]第二句\n").unwrap();
        assert_eq!(l.lines.len(), 4);
        assert_eq!(l.lines[0], (1.5, "第一句".to_string()));
        assert_eq!(l.lines[1], (3.0, "第二句".to_string()));
        assert_eq!(l.lines[2].1, "重複");
        assert_eq!(l.lines[3].0, 60.0);
        assert_eq!(l.current(0.5), None);
        assert_eq!(l.current(1.5), Some(0));
        assert_eq!(l.current(4.0), Some(1));
        assert_eq!(l.current(999.0), Some(3));
    }

    #[test]
    fn lrc_offset_and_enhanced() {
        let l = parse_lrc("[offset:+500]\n[00:10.00]<00:10.00>Hel<00:10.40>lo <b>x</b>\n[00:00.20]a").unwrap();
        assert_eq!(l.lines[0], (0.0, "a".to_string()));
        assert_eq!(l.lines[1], (9.5, "Hello <b>x</b>".to_string()));
        assert!(l.has_word_sync());
        assert_eq!(l.words[1].len(), 2);
        assert_eq!(l.words[1][0].text, "Hel");
        assert!((l.words[1][0].start - 9.5).abs() < 1e-6);
        assert!((l.words[1][0].end - 9.9).abs() < 1e-6);
        assert_eq!(l.words[1][1].text, "lo <b>x</b>");
    }

    #[test]
    fn lrc_rejects_untimed() {
        assert!(parse_lrc("just some text\n[ar:x]").is_none());
        assert!(parse_lrc("").is_none());
        assert_eq!(parse_stamp("01:02:50"), Some(62.5));
        assert_eq!(parse_stamp("ar:abc"), None);
        assert_eq!(parse_stamp("-1:00"), None);
    }

    #[test]
    fn lrc_caps_amplification_and_rejects_nonfinite() {
        assert_eq!(parse_stamp("inf:00.00"), None);
        assert_eq!(parse_stamp("NaN:00.00"), None);
        assert_eq!(parse_stamp("1e308:00.00"), None);
        let l = parse_lrc("[offset:NaN]\n[offset:inf]\n[offset:999999999]\n[inf:00.00]bad\n[00:10.00]ok\n").unwrap();
        assert_eq!(l.lines, vec![(10.0, "ok".to_string())]);
        // 500 行 × 每行 100 個時間標記 = 50,000 筆 → 上限 20,000
        let stamps: String = (0..100).map(|i| format!("[00:{:02}.00]", i % 60)).collect();
        let line = format!("{stamps}boom\n");
        let bomb = line.repeat(500);
        let capped = parse_lrc(&bomb).unwrap();
        assert_eq!(capped.lines.len(), 20_000);
    }

    #[test]
    fn meta_keys_any_case() {
        let v = mpv::Value::Map(vec![
            ("TITLE".into(), mpv::Value::Str("歌".into())),
            ("Album_Artist".into(), mpv::Value::Str("AA".into())),
            ("ALBUM".into(), mpv::Value::Str("專輯".into())),
            ("icy-title".into(), mpv::Value::Str("Now".into())),
        ]);
        let m = Meta::from_node(&v);
        assert_eq!((m.title.as_str(), m.artist.as_str(), m.album.as_str(), m.icy.as_str()), ("歌", "AA", "專輯", "Now"));
    }

    #[test]
    fn ytmusic_urls() {
        assert!(is_ytmusic(Path::new("https://music.youtube.com/watch?v=lYBUbBu4W08")));
        assert!(is_ytmusic(Path::new("HTTPS://Music.YouTube.com/watch?v=x")));
        assert!(!is_ytmusic(Path::new("https://www.youtube.com/watch?v=lYBUbBu4W08")));
        assert!(!is_ytmusic(Path::new("https://music.youtube.com.evil.example/x")));
        assert!(!is_ytmusic(Path::new(r"C:\music.youtube.com\a.mp3")));
    }

    #[test]
    fn fullscreen_text_never_covers_art() {
        let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
        let screen = r(0.0, 0.0, 1920.0, 1080.0);
        for win in [r(300.0, 200.0, 1100.0, 640.0), r(700.0, 100.0, 480.0, 860.0)] {
            let (a, b) = (audio_layout(win, None), audio_layout(screen, None));
            for i in 0..=20 {
                let v = crate::fsanim::FsView { from: win, to: screen, t: i as f32 / 20.0, dark: 0.0 };
                let (text, alpha) = move_text(a, b, &v);
                let cover = v.lerp(a.0, b.0);
                // 並排版面直接移動時,文字一直在封面右邊
                if alpha == 1.0 && i > 0 && i < 20 {
                    assert!(text.min.x > cover.max.x, "{win:?} {i}");
                }
                // 兩端和一般的版面完全相同
                if i == 0 || i == 20 {
                    assert_eq!((cover, text, alpha), if i == 0 { (a.0, a.1, 1.0) } else { (b.0, b.1, 1.0) });
                }
            }
        }
    }

    #[test]
    fn layout_cover_gap() {
        // 1920×1080:文字仍從 1033 開始,封面往左移到約 209(間距約 154 px)
        let (c, t) = audio_layout(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0)), None);
        assert!((t.min.x - 1033.0).abs() < 1.0, "{t:?}");
        assert!((c.min.x - 209.4).abs() < 1.0 && (t.min.x - c.max.x - 153.6).abs() < 0.5, "{c:?}");
        // 小視窗:間距不小於 36,封面不超出左邊
        for w in [500.0, 760.0, 1100.0, 2560.0, 3840.0] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, w * 0.55));
            let (c, t) = audio_layout(r, None);
            assert!(t.min.x - c.max.x >= 36.0 - 1e-3 && c.min.x >= 0.0, "{w}: {c:?} {t:?}");
        }
    }

    #[test]
    fn layout_fits() {
        for (w, h) in [(1100.0, 600.0), (480.0, 800.0), (300.0, 200.0)] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let (c, _) = audio_layout(r, None);
            let (c2, _) = audio_layout(r, Some(10.0));
            assert!(c2.min.x >= -0.5 && c2.max.x <= w + 0.5, "{w}x{h}: {c2:?}");
            assert!(c.min.x >= -0.5 && c.max.x <= w + 0.5 && c.min.y >= -0.5 && c.max.y <= h + 0.5, "{w}x{h}: {c:?}");
        }
    }

    #[test]
    fn layout_margins_are_symmetric() {
        // 自動:歌詞右邊距 = 封面左邊距
        for (w, h) in [(1920.0, 1080.0), (1100.0, 600.0), (2560.0, 1000.0)] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let (c, t) = audio_layout(r, None);
            assert!(((w - t.max.x) - c.min.x).abs() < 1.0 || t.width() <= 120.5, "{w}: {c:?} {t:?}");
        }
        // 手動:左右各 10%
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 800.0));
        let (c, t) = audio_layout(r, Some(10.0));
        assert!((c.min.x - 160.0).abs() < 0.5 && (1600.0 - t.max.x - 160.0).abs() < 0.5, "{c:?} {t:?}");
    }

    #[test]
    fn mini_lyrics_adaptive_size_and_floor() {
        let small = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 140.0));
        // 短句 / 中等句:單行可容納且清晰可讀
        let (b1, big1) = mini_lyric_sizes(small, "告白氣球飄在空中", "下一句", 24.0, 1.3);
        assert!((13.0..=22.0).contains(&big1) && b1 >= 11.5 && b1 <= big1, "b1={b1} big1={big1}");
        // 超長句:不縮到看不見,維持 >= 13.0 px 可讀下限
        let (b2, big2) = mini_lyric_sizes(small, "這是一句非常非常非常非常長到不可能單行塞進迷你視窗的歌詞句子", "", 24.0, 1.3);
        assert!(big2 >= 13.0 && b2 >= 11.5, "b2={b2} big2={big2}");
        // 較大的迷你視窗允許更大字級
        let larger = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 240.0));
        let (_, big_lg) = mini_lyric_sizes(larger, "We're no strangers to love", "", 24.0, 1.3);
        assert!(big_lg >= big1, "big_lg={big_lg} big1={big1}");
        // 迷你版面封面與文字區都在視窗範圍內
        let (c, t) = audio_layout_mini(Rect::from_min_size(Pos2::ZERO, Vec2::new(480.0, 270.0)));
        assert!(c.min.x >= 0.0 && t.max.x <= 480.0 && t.width() > 260.0, "c={c:?} t={t:?}");
    }

    #[test]
    fn picker_preview_and_yt_guess_helpers() {
        let l = parse_lrc("[00:01] \n[00:02]a\n[00:03]b\n[00:04]c\n[00:05]d\n[00:06]e\n[00:07]f\n[00:08]g\n[00:09]h\n[00:10]i").unwrap();
        assert_eq!(picker_preview_text(&l), "a\nb\nc\nd\ne\nf\ng\nh");
        let mv = Meta { title: "Artist - Song (Official MV)".into(), uploader: "Artist Official".into(), ..Default::default() };
        let q = yt_guess_from_meta(&mv).unwrap();
        assert_eq!((q.artist.as_str(), q.title.as_str()), ("Artist", "Song"));
        let tagged = Meta { artist: "Artist".into(), ..mv };
        assert!(yt_guess_from_meta(&tagged).is_none());
    }
}
