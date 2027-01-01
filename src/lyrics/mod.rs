//! 線上歌詞(多來源):
//! - Better Lyrics(better-lyrics.boidu.dev + Unison 社群詞庫,支援 TTML 逐字同步歌詞)
//! - LRCLIB(lrclib.net,開放的歌詞資料庫)
//! - 網易雲音樂、酷狗:非官方的公開介面,免註冊;隨時可能改版失效,失敗的來源直接略過。
//!
//! 流程:各來源同時搜尋 → 依長度差、歌名 / 演出者相似度、是否有時間標記與使用者排的來源順序評分 →
//! 依分數取歌詞,第一個有同步歌詞的就用。所有候選都保留,讓使用者在「歌詞來源」視窗換一個;
//! 使用者選過的(來源 + 編號 + 時間微調)記在 lyrics_choice.json(最多 2000 首)。
//! 中文歌名會先轉成簡體再查(網易雲 / 酷狗以簡體為主),查到的簡體歌詞可轉回繁體顯示。

pub mod betterlyrics;
mod kugou;
mod lrclib;
mod netease;
mod query;
pub mod romanize;
pub mod ttml;

pub use query::{clean_uploader, Query};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

/// 搜尋結果的長度和這首歌相差超過幾秒就不採用
pub const MAX_DUR_DIFF: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    BetterLyrics,
    Lrclib,
    Netease,
    Kugou,
}

impl Source {
    pub const ALL: [Source; 4] = [Source::BetterLyrics, Source::Lrclib, Source::Netease, Source::Kugou];

    pub fn id(self) -> &'static str {
        match self {
            Source::BetterLyrics => "betterlyrics",
            Source::Lrclib => "lrclib",
            Source::Netease => "netease",
            Source::Kugou => "kugou",
        }
    }

    pub fn from_id(s: &str) -> Option<Source> {
        Source::ALL.into_iter().find(|x| x.id() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::BetterLyrics => "Better Lyrics",
            Source::Lrclib => "LRCLIB",
            Source::Netease => t!("網易雲音樂", "NetEase"),
            Source::Kugou => t!("酷狗", "Kugou"),
        }
    }

    /// 要不要先把歌名轉成簡體
    fn wants_simplified(self) -> bool {
        matches!(self, Source::Netease | Source::Kugou)
    }
}

/// 搜尋到的一首歌
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Candidate {
    pub source: Option<Source>,
    /// 來源裡的編號(酷狗:歌詞編號)
    pub id: String,
    /// 酷狗下載歌詞要的 accesskey
    pub extra: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 秒;0 = 不知道
    pub dur: f64,
    /// Some(true) = 確定有時間標記;Some(false) = 只有純文字;None = 下載後才知道
    pub synced: Option<bool>,
    /// 搜尋結果已經附上歌詞(LRCLIB)
    pub inline: Option<Found>,
}

impl Candidate {
    pub fn src(&self) -> Source {
        self.source.unwrap_or(Source::Lrclib)
    }
}

/// 下載到的歌詞
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// TTML XML(支援逐字同步、內嵌翻譯與羅馬拼音)
    Ttml(String),
    /// LRC 文字與翻譯(LRC)
    Synced(String, Option<String>),
    /// 沒有時間標記的歌詞
    Plain(String),
    /// 純音樂(沒有歌詞)
    Instrumental,
    Nothing,
}

impl Found {
    pub fn is_synced(&self) -> bool {
        matches!(self, Found::Ttml(_) | Found::Synced(..))
    }
}

// ---- 連線 ------------------------------------------------------------------

fn user_agent(src: Source) -> String {
    match src {
        Source::Lrclib | Source::BetterLyrics => format!("SimplePlayer v{} (https://github.com/iansu0826-collab/SimplePlayer)", env!("CARGO_PKG_VERSION")),
        // 這幾個服務會擋看起來不像瀏覽器的請求
        _ => "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36".into(),
    }
}

fn agent() -> ureq::Agent {
    crate::util::agent(Duration::from_secs(10))
}

fn read_body(mut r: ureq::http::Response<ureq::Body>) -> Result<Option<String>, String> {
    match r.status().as_u16() {
        200 => r.body_mut().with_config().limit(1 << 20).read_to_string().map(Some).map_err(|e| e.to_string()),
        404 => Ok(None),
        s => Err(format!("HTTP {s}")),
    }
}

/// GET:200 → 內容;404 → None;其他 → 錯誤
fn get(src: Source, req: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<Option<String>, String> {
    read_body(req.header("User-Agent", &user_agent(src)).call().map_err(|e| e.to_string())?)
}

// ---- 繁簡 ------------------------------------------------------------------

fn t2s_conv() -> Option<&'static ferrous_opencc::OpenCC> {
    static C: OnceLock<Option<ferrous_opencc::OpenCC>> = OnceLock::new();
    C.get_or_init(|| ferrous_opencc::OpenCC::from_config(ferrous_opencc::config::BuiltinConfig::T2s).ok()).as_ref()
}

/// 繁體 → 簡體(只在有漢字時轉換)
pub fn to_simplified(s: &str) -> String {
    if !s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return s.to_string();
    }
    t2s_conv().map(|c| c.convert(s)).unwrap_or_else(|| s.to_string())
}

// ---- 評分 ------------------------------------------------------------------

/// 比較用:小寫、簡體、去掉括號內容與標點空白
fn norm(s: &str) -> String {
    let s = to_simplified(&s.to_lowercase());
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '(' | '[' | '（' | '【' | '「' | '『' => depth += 1,
            ')' | ']' | '）' | '】' | '」' | '』' => depth = (depth - 1).max(0),
            _ if depth > 0 => {}
            _ if c.is_alphanumeric() => out.push(c),
            _ => {}
        }
    }
    if out.is_empty() {
        // 整個都在括號裡:不去括號
        s.chars().filter(|c| c.is_alphanumeric()).collect()
    } else {
        out
    }
}

/// 0..1:相同 1、包含 0.8,其他依共同字元比例
fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (norm(a), norm(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    if a.contains(&b) || b.contains(&a) {
        return 0.8;
    }
    let bc: Vec<char> = b.chars().collect();
    let common = a.chars().filter(|c| bc.contains(c)).count();
    0.6 * common as f64 / a.chars().count().max(bc.len()) as f64
}

/// 候選的分數;None = 不採用(長度差太多、歌名不像)。`rank` = 來源在使用者排序中的位置
pub fn score(q: &Query, c: &Candidate, rank: usize) -> Option<f64> {
    let mut s = 0.0;
    if q.dur > 0.0 && c.dur > 0.0 {
        let diff = (q.dur - c.dur).abs();
        if diff > MAX_DUR_DIFF {
            return None;
        }
        s += (MAX_DUR_DIFF - diff) * 4.0;
    }
    let ts = similarity(&q.title, &c.title);
    if ts < 0.3 {
        return None;
    }
    s += ts * 40.0;
    if !q.artist.is_empty() && !c.artist.is_empty() {
        s += similarity(&q.artist, &c.artist) * 20.0;
    }
    s += match c.synced {
        Some(true) => 10.0,
        Some(false) => -15.0,
        None => 0.0,
    };
    if matches!(c.inline, Some(Found::Instrumental)) {
        s -= 20.0;
    }
    s += (Source::ALL.len().saturating_sub(rank)) as f64 * 3.0;
    Some(s)
}

// ---- 搜尋 / 下載 -----------------------------------------------------------

/// 搜尋一個來源
pub fn search(src: Source, q: &Query) -> Result<Vec<Candidate>, String> {
    let q = if src.wants_simplified() {
        Query { title: to_simplified(&q.title), artist: to_simplified(&q.artist), album: to_simplified(&q.album), dur: q.dur, video_id: q.video_id.clone() }
    } else {
        q.clone()
    };
    let mut list = match src {
        Source::BetterLyrics => betterlyrics::search(&q),
        Source::Lrclib => lrclib::search(&q),
        Source::Netease => netease::search(&q),
        Source::Kugou => kugou::search(&q),
    }?;
    list.truncate(30);
    for c in &mut list {
        c.source = Some(src);
    }
    Ok(list)
}

/// 下載一個候選的歌詞
pub fn fetch(c: &Candidate) -> Result<Found, String> {
    if let Some(f) = &c.inline {
        return Ok(f.clone());
    }
    match c.src() {
        Source::BetterLyrics => betterlyrics::fetch(c),
        Source::Lrclib => lrclib::fetch(c),
        Source::Netease => netease::fetch(c),
        Source::Kugou => kugou::fetch(c),
    }
}

/// 一次搜尋的結果:依分數排序的候選、每個來源的錯誤、選到的歌詞(候選的位置, 歌詞)
#[derive(Debug, Default)]
pub struct Outcome {
    pub candidates: Vec<(Candidate, f64)>,
    pub errors: Vec<(Source, String)>,
    pub chosen: Option<(usize, Found)>,
}

/// 所有來源同時搜尋、評分;`fetch_best` 時依分數下載,第一個有同步歌詞的就用(最多試 4 個)
pub fn search_all(q: &Query, sources: &[Source], fetch_best: bool) -> Outcome {
    let handles: Vec<_> = sources
        .iter()
        .map(|&s| {
            let q = q.clone();
            (s, std::thread::Builder::new().name("lyrics-search".into()).spawn(move || search(s, &q)))
        })
        .collect();
    let mut out = Outcome::default();
    for (src, h) in handles {
        let res = match h {
            Ok(h) => h.join().unwrap_or_else(|_| Err("thread".into())),
            Err(e) => Err(e.to_string()),
        };
        match res {
            Ok(list) => {
                let rank = sources.iter().position(|s| *s == src).unwrap_or(sources.len());
                out.candidates.extend(list.into_iter().filter_map(|c| score(q, &c, rank).map(|s| (c, s))));
            }
            Err(e) => out.errors.push((src, e)),
        }
    }
    out.candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    if fetch_best {
        let mut instrumental = None;
        for (i, (c, _)) in out.candidates.iter().enumerate().take(4) {
            match fetch(c) {
                Ok(f @ (Found::Ttml(_) | Found::Synced(..))) => {
                    out.chosen = Some((i, f));
                    break;
                }
                Ok(Found::Instrumental) if instrumental.is_none() => instrumental = Some(i),
                Ok(_) => {}
                Err(e) => out.errors.push((c.src(), e)),
            }
        }
        if out.chosen.is_none() {
            out.chosen = instrumental.map(|i| (i, Found::Instrumental));
        }
    }
    out
}

// ---- 記住使用者的選擇 --------------------------------------------------------

/// 一首歌選定的來源與時間微調
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Choice {
    /// 來源 id(空的 = 只記時間微調)
    pub src: String,
    pub id: String,
    pub extra: String,
    pub title: String,
    pub artist: String,
    /// 秒;正值 = 歌詞晚一點出現
    pub offset: f64,
    pub at: u64,
}

impl Choice {
    pub fn candidate(&self) -> Option<Candidate> {
        let source = Source::from_id(&self.src)?;
        Some(Candidate { source: Some(source), id: self.id.clone(), extra: self.extra.clone(), title: self.title.clone(), artist: self.artist.clone(), ..Default::default() })
    }
}

const MAX_CHOICES: usize = 2000;

fn choices_path() -> std::path::PathBuf {
    crate::store::data_dir().join("lyrics_choice.json")
}

fn parse_choices(text: Option<&str>) -> HashMap<String, Choice> {
    let mut m: HashMap<String, Choice> = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    m.retain(|k, c| k.len() <= 1024 && c.id.len() <= 200 && c.extra.len() <= 200 && c.offset.is_finite() && c.offset.abs() <= 60.0 && (c.src.is_empty() || Source::from_id(&c.src).is_some()));
    m
}

pub fn load_choices() -> HashMap<String, Choice> {
    parse_choices(crate::store::read_data(&choices_path(), 4 * 1024 * 1024).ok().flatten().as_deref())
}

/// 只留最近用過的 MAX_CHOICES 首
pub fn prune_choices(m: &mut HashMap<String, Choice>) {
    if m.len() <= MAX_CHOICES {
        return;
    }
    let mut ats: Vec<u64> = m.values().map(|c| c.at).collect();
    ats.sort_unstable_by(|a, b| b.cmp(a));
    let cut = ats[MAX_CHOICES - 1];
    m.retain(|_, c| c.at >= cut);
    while m.len() > MAX_CHOICES {
        let Some(k) = m.iter().min_by_key(|(_, c)| c.at).map(|(k, _)| k.clone()) else { break };
        m.remove(&k);
    }
}

fn merge_choices(disk_text: Option<&str>, local: &HashMap<String, Choice>) -> HashMap<String, Choice> {
    let mut merged = parse_choices(disk_text);
    for (k, c) in local {
        if merged.get(k).is_none_or(|old| c.at >= old.at) {
            merged.insert(k.clone(), c.clone());
        }
    }
    prune_choices(&mut merged);
    merged
}

pub fn save_choices(m: &HashMap<String, Choice>) {
    crate::store::update_file("lyrics_choice", &choices_path(), |text| merge_choices(text, m));
}

/// 設定裡的來源清單 → 來源(去掉不認得的與重複的)
pub fn sources_from(ids: &[String]) -> Vec<Source> {
    let mut out = Vec::new();
    for s in ids.iter().filter_map(|s| Source::from_id(s)) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// HTML / XML 實體解碼
pub(crate) fn unescape_html(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let ent = &after[..e];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => ent
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            }?;
            Some((c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(t: &str, a: &str, d: f64) -> Query {
        Query { title: t.into(), artist: a.into(), album: String::new(), dur: d, video_id: String::new() }
    }
    fn c(src: Source, t: &str, a: &str, d: f64, synced: Option<bool>) -> Candidate {
        Candidate { source: Some(src), title: t.into(), artist: a.into(), dur: d, synced, ..Default::default() }
    }

    #[test]
    fn simplified_and_similarity() {
        assert_eq!(to_simplified("告白氣球 周杰倫"), "告白气球 周杰伦");
        assert_eq!(to_simplified("Lemon"), "Lemon");
        assert_eq!(similarity("告白氣球", "告白气球"), 1.0);
        assert_eq!(similarity("Never Gonna Give You Up (Remastered 2022)", "never gonna give you up"), 1.0);
        assert!(similarity("Hello", "Goodbye") < 0.3);
        assert_eq!(norm("(Intro)"), "intro");
    }

    #[test]
    fn ranking() {
        let query = q("告白氣球", "周杰倫", 215.0);
        let good = c(Source::Kugou, "告白气球", "周杰伦", 215.0, None);
        let live = c(Source::BetterLyrics, "告白气球", "周杰伦", 264.0, Some(true));
        let cover = c(Source::Netease, "告白气球（原版）", "沈幼楚", 214.0, None);
        let other = c(Source::Netease, "晴天", "周杰伦", 215.0, None);
        assert!(score(&query, &live, 0).is_none(), "duration too different");
        assert!(score(&query, &other, 0).is_none(), "different song");
        assert!(score(&query, &good, 3).unwrap() > score(&query, &cover, 1).unwrap());
        // 同一首:使用者排在前面的來源分數較高
        let a = score(&query, &c(Source::Lrclib, "告白氣球", "周杰倫", 215.0, Some(true)), 0).unwrap();
        let b = score(&query, &c(Source::BetterLyrics, "告白氣球", "周杰倫", 215.0, Some(true)), 2).unwrap();
        assert!(a > b);
        // 純文字的扣分
        assert!(score(&query, &c(Source::Lrclib, "告白氣球", "周杰倫", 215.0, Some(false)), 0).unwrap() < b);
        // 不知道長度(網路電台):不比長度
        assert!(score(&q("告白氣球", "", 0.0), &live, 0).is_some());
    }

    #[test]
    fn choices_prune_keeps_recent() {
        let mut m: HashMap<String, Choice> = (0..MAX_CHOICES as u64 + 50).map(|i| (format!("k{i}"), Choice { at: i, ..Default::default() })).collect();
        prune_choices(&mut m);
        assert_eq!(m.len(), MAX_CHOICES);
        assert!(m.contains_key(&format!("k{}", MAX_CHOICES + 49)) && !m.contains_key("k0"));
        let ch = Choice { src: "kugou".into(), id: "1".into(), extra: "AK".into(), ..Default::default() };
        assert_eq!(ch.candidate().unwrap().src(), Source::Kugou);
        assert!(Choice { src: "nope".into(), ..Default::default() }.candidate().is_none());
        // 舊版設定裡的 qq 已移除,應被自動忽略
        assert_eq!(sources_from(&["betterlyrics".into(), "qq".into(), "x".into(), "betterlyrics".into(), "lrclib".into()]), vec![Source::BetterLyrics, Source::Lrclib]);
        assert!(Source::from_id("qq").is_none());
    }

    /// 連網測試(cargo test live_lookup -- --ignored --nocapture)
    #[test]
    #[ignore]
    fn live_lookup() {
        for (t, a, d) in [("告白氣球", "周杰倫", 215.0), ("Never Gonna Give You Up", "Rick Astley", 213.0), ("Lemon", "米津玄師", 255.0), ("小幸運", "田馥甄", 265.0)] {
            let q = q(t, a, d);
            for src in Source::ALL {
                match search(src, &q) {
                    Ok(list) => {
                        let mut ranked: Vec<(Candidate, f64)> = list.into_iter().filter_map(|c| score(&q, &c, 0).map(|s| (c, s))).collect();
                        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
                        let top = ranked.first().map(|(c, s)| {
                            let f = fetch(c);
                            let kind = match &f {
                                Ok(Found::Synced(l, tr)) => format!("synced {} lines, trans={}", l.lines().count(), tr.is_some()),
                                Ok(other) => format!("{other:?}").chars().take(40).collect(),
                                Err(e) => format!("ERR {e}"),
                            };
                            format!("{} - {} ({:.0}s, score {s:.0}) -> {kind}", c.title, c.artist, c.dur)
                        });
                        println!("{t} | {:?}: {} ranked, top = {top:?}", src, ranked.len());
                    }
                    Err(e) => println!("{t} | {src:?}: ERROR {e}"),
                }
            }
            let out = search_all(&q, &Source::ALL, true);
            println!("{t} | search_all: {} cands, chosen={:?}, errors={:?}", out.candidates.len(), out.chosen.as_ref().map(|(i, f)| (out.candidates[*i].0.src(), f.is_synced())), out.errors);
        }
    }

    #[test]
    fn choices_merge_preserves_other_window_entries() {
        let d = std::env::temp_dir().join(format!("sp-lyrics-merge-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("lyrics_choice.json");
        let ch = |src: &str, id: &str, offset: f64, at: u64| Choice { src: src.into(), id: id.into(), offset, at, ..Default::default() };

        // Window A saves song1 (t=100) and song2 (t=200)
        let mut win_a = HashMap::new();
        win_a.insert("song1".into(), ch("lrclib", "1", 0.5, 200));
        win_a.insert("song2".into(), ch("netease", "2", -0.3, 200));
        assert!(crate::store::update_file("sp-lyrics-test", &f, |t| merge_choices(t, &win_a)).is_some());

        // Window B had stale song1 (t=100) and adds song3 (t=205)
        let mut win_b = HashMap::new();
        win_b.insert("song1".into(), ch("lrclib", "1", 0.0, 100));
        win_b.insert("song3".into(), ch("kugou", "3", 1.2, 205));
        let merged = crate::store::update_file("sp-lyrics-test", &f, |t| merge_choices(t, &win_b)).unwrap();

        assert_eq!(merged.len(), 3);
        // Window A's newer song1 (at=200) is not overwritten by Window B's stale song1 (at=100)
        assert_eq!(merged["song1"].offset, 0.5);
        // Window A's song2 is preserved
        assert_eq!(merged["song2"].id, "2");
        // Window B's song3 is added
        assert_eq!(merged["song3"].offset, 1.2);

        // Same-second update (at=205) overrides existing entry
        let mut win_b2 = HashMap::new();
        win_b2.insert("song3".into(), ch("kugou", "3", 1.5, 205));
        let merged2 = crate::store::update_file("sp-lyrics-test", &f, |t| merge_choices(t, &win_b2)).unwrap();
        assert_eq!(merged2["song3"].offset, 1.5);

        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn html_entities() {
        assert_eq!(unescape_html("I&apos;m &amp; you&#58; &#x4F60;"), "I'm & you: 你");
        assert_eq!(unescape_html("a & b &zz"), "a & b &zz");
    }
}
