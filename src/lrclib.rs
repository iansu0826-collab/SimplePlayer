//! LRCLIB(https://lrclib.net)線上歌詞:沒有同名 .lrc 時,用歌名 / 演出者 / 專輯 / 長度查同步歌詞。
//! 免費、不需要金鑰;只採用有時間標記的歌詞(syncedLyrics)。查到的歌詞不存檔。

use crate::audioview::Meta;
use std::path::Path;
use std::time::Duration;

const API: &str = "https://lrclib.net/api";
/// 搜尋結果的長度和這首歌相差超過幾秒就不採用
const MAX_DUR_DIFF: f64 = 5.0;

/// 查詢條件
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 秒;0 = 不知道(網路電台)
    pub dur: f64,
}

/// 查詢結果
#[derive(Debug, PartialEq)]
pub enum Found {
    /// LRC 文字
    Synced(String),
    /// 純音樂(沒有歌詞)
    Instrumental,
    Nothing,
}

/// "演出者 - 歌名" → (演出者, 歌名);沒有分隔時演出者是空的
fn split_artist_title(s: &str) -> (String, String) {
    let s = s.trim();
    for sep in [" - ", " – ", " — "] {
        if let Some((a, t)) = s.split_once(sep) {
            let (a, t) = (a.trim(), t.trim());
            if !a.is_empty() && !t.is_empty() {
                return (a.to_string(), t.to_string());
            }
        }
    }
    (String::new(), s.to_string())
}

/// 檔名開頭的曲目編號("01 "、"01. "、"01 - ")拿掉
fn strip_track_no(s: &str) -> &str {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return s;
    }
    let rest = s[digits..].trim_start_matches(['.', ' ', '-', '_']);
    if rest.len() < s.len() - digits && !rest.is_empty() {
        rest
    } else {
        s
    }
}

/// 影片標題裡和歌名無關的字(括號內含這些字的整段拿掉;標題結尾的這些字也拿掉)
const NOISE: &[&str] = &[
    "official", "video", "mv", "m/v", "audio", "lyric", "visualizer", "remaster", "4k", "hd", "hq", "1080p", "720p", "music video", "官方", "歌詞", "字幕", "中字", "完整版", "高音質", "高畫質", "高画質", "公式", "ミュージックビデオ", "뮤직비디오", "動態",
];

fn is_noise(s: &str) -> bool {
    let l = s.to_lowercase();
    NOISE.iter().any(|k| {
        // 英文字要整個字相符(避免 "Videotape"、"Hdmi" 之類)
        if k.is_ascii() {
            l.split(|c: char| !(c.is_alphanumeric() || c == '/')).any(|w| w == *k || (*k == "lyric" && w == "lyrics") || (*k == "remaster" && w == "remastered") || (*k == "video" && w == "videos"))
                || (k.contains(' ') && l.contains(k))
        } else {
            l.contains(k)
        }
    })
}

/// 成對的括號:(開, 關)
const BRACKETS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('【', '】'), ('（', '）'), ('「', '」'), ('『', '』'), ('〔', '〕')];

/// 標題裡的括號段落:(開始位置, 結束位置(含關括號), 內容)
fn bracket_groups(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if let Some(&(_, close)) = BRACKETS.iter().find(|(o, _)| *o == c) {
            if let Some(j) = s[i + c.len_utf8()..].find(close) {
                let inner_start = i + c.len_utf8();
                let end = inner_start + j + close.len_utf8();
                out.push((i, end, s[inner_start..inner_start + j].trim().to_string()));
                i = end;
                continue;
            }
        }
        i += c.len_utf8();
    }
    out
}

fn tidy(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | '|' | '/' | ':' | '·' | '~')).to_string()
}

/// 影片 / 檔案標題 → 歌名:拿掉「(Official Video)」「[MV]」「【歌詞】」之類的段落與結尾的「Official MV」;
/// 開頭是「演出者 - 」時也拿掉。「演出者【歌名】Official MV」這種寫法取括號裡的歌名。
pub fn clean_title(title: &str, artist: &str) -> String {
    let mut t = title.to_string();
    let groups = bracket_groups(&t);
    // 「周杰倫 Jay Chou【告白氣球 Love Confession】Official MV」:歌名在括號裡
    let wide: Vec<&(usize, usize, String)> = groups.iter().filter(|(st, _, inner)| !inner.is_empty() && !is_noise(inner) && !t[*st..].starts_with('(') && !t[*st..].starts_with('[')).collect();
    if let [g] = wide.as_slice() {
        let outside = format!("{} {}", &t[..g.0], &t[g.1..]);
        if !tidy(&strip_noise_words(&outside)).is_empty() && !t[..g.0].trim().is_empty() {
            return tidy(&strip_noise_words(&g.2));
        }
    }
    for (st, end, inner) in groups.iter().rev() {
        if inner.is_empty() || is_noise(inner) {
            t.replace_range(*st..*end, " ");
        }
    }
    // " | Official Video" 之類
    for sep in [" | ", " / "] {
        if let Some((a, b)) = t.split_once(sep) {
            if is_noise(b) && !a.trim().is_empty() {
                t = a.to_string();
            }
        }
    }
    let mut t = tidy(&strip_noise_words(&t));
    let a = artist.trim();
    if !a.is_empty() {
        let lower = t.to_lowercase();
        let al = a.to_lowercase();
        if let Some(rest) = lower.strip_prefix(&al) {
            let rest_t = rest.trim_start();
            if rest_t.starts_with(['-', '–', '—', ':', '|']) {
                let cut = t.len() - rest_t.len() + rest_t.chars().next().map(char::len_utf8).unwrap_or(0);
                let candidate = tidy(&t[cut..]);
                if !candidate.is_empty() {
                    t = candidate;
                }
            }
        }
    }
    t
}

/// 結尾的「Official MV」「Music Video」之類的字拿掉
fn strip_noise_words(s: &str) -> String {
    let mut words: Vec<&str> = s.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| is_noise(w) || w.eq_ignore_ascii_case("music")) {
        words.pop();
    }
    words.join(" ")
}

/// YouTube 頻道名稱 → 演出者:「Rick Astley - Topic」「RickAstleyVEVO」「XXX Official」
pub fn clean_uploader(u: &str) -> String {
    let mut s = u.trim();
    for suf in [" - Topic", "VEVO", " Official Channel", " Official YouTube Channel", " Official", " 官方頻道", "官方頻道"] {
        if let Some(r) = s.strip_suffix(suf) {
            s = r.trim();
        }
    }
    s.to_string()
}

impl Query {
    /// 由歌曲資訊建立;沒有標籤時用影片標題 / 頻道名稱或檔名猜。連歌名都沒有回傳 None
    pub fn build(meta: &Meta, media_title: &str, path: Option<&Path>, dur: f64) -> Option<Query> {
        let mut q = if !meta.icy.is_empty() {
            // 網路電台:icy-title 通常是「演出者 - 歌名」,長度不準
            let (artist, title) = split_artist_title(&meta.icy);
            Query { title, artist, album: String::new(), dur: 0.0 }
        } else if !meta.title.is_empty() && !meta.artist.is_empty() {
            // 有演出者標籤(音樂檔、YouTube Music 的歌曲)
            Query { title: clean_title(&meta.title, &meta.artist), artist: meta.artist.clone(), album: meta.album.clone(), dur }
        } else if !meta.title.is_empty() {
            // 只有標題(YouTube 的 MV):「演出者 - 歌名 (Official Video)」,沒寫演出者時用頻道名稱
            let uploader = clean_uploader(&meta.uploader);
            let t = clean_title(&meta.title, &uploader);
            let (artist, title) = split_artist_title(&t);
            if artist.is_empty() {
                Query { title, artist: uploader, album: meta.album.clone(), dur }
            } else {
                Query { title: clean_title(&title, ""), artist, album: meta.album.clone(), dur }
            }
        } else {
            let stem = path.filter(|p| !crate::features::is_url_path(p)).and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
            let name = stem.unwrap_or_else(|| media_title.to_string());
            let (artist, title) = split_artist_title(&clean_title(strip_track_no(name.trim()), ""));
            Query { title, artist: if artist.is_empty() { meta.artist.clone() } else { artist }, album: meta.album.clone(), dur }
        };
        if !(q.dur.is_finite() && q.dur > 0.0) {
            q.dur = 0.0;
        }
        (!q.title.trim().is_empty()).then_some(q)
    }

    /// 同一首歌只查一次用的鍵
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.title.to_lowercase(), self.artist.to_lowercase(), self.dur.round())
    }
}

/// 一筆 LRCLIB 結果 → 結果;沒有同步歌詞也不是純音樂時 None
fn found_of(v: &serde_json::Value) -> Option<Found> {
    if v.get("instrumental").and_then(|b| b.as_bool()) == Some(true) {
        return Some(Found::Instrumental);
    }
    let s = v.get("syncedLyrics").and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty())?;
    Some(Found::Synced(s.to_string()))
}

/// /api/get 的回應(單一筆)
pub fn parse_get(json: &str) -> Found {
    serde_json::from_str::<serde_json::Value>(json).ok().as_ref().and_then(found_of).unwrap_or(Found::Nothing)
}

/// /api/search 的回應(陣列)→ 長度最接近的同步歌詞(dur = 0 時不比長度,取第一筆)
pub fn pick_best(json: &str, dur: f64) -> Found {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(json) else { return Found::Nothing };
    let mut best: Option<(f64, Found)> = None;
    for it in items.iter().take(100) {
        let diff = match it.get("duration").and_then(|d| d.as_f64()) {
            Some(d) if dur > 0.0 => (d - dur).abs(),
            _ if dur > 0.0 => continue,
            _ => 0.0,
        };
        if diff > MAX_DUR_DIFF {
            continue;
        }
        let Some(f) = found_of(it) else { continue };
        // 同步歌詞優先於「純音樂」;同類取長度差最小
        let rank = diff + if matches!(f, Found::Instrumental) { 100.0 } else { 0.0 };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, f));
        }
    }
    best.map(|(_, f)| f).unwrap_or(Found::Nothing)
}

fn user_agent() -> String {
    format!("SimplePlayer v{} (https://github.com/iansu0826-collab/SimplePlayer)", env!("CARGO_PKG_VERSION"))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into()
}

/// GET:200 → 內容;404 → None;其他 → 錯誤
fn get(req: ureq::RequestBuilder<ureq::typestate::WithoutBody>) -> Result<Option<String>, String> {
    let mut r = req.header("User-Agent", &user_agent()).call().map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        200 => r.body_mut().with_config().limit(1 << 20).read_to_string().map(Some).map_err(|e| e.to_string()),
        404 => Ok(None),
        s => Err(format!("HTTP {s}")),
    }
}

/// 連網查詢(在背景執行緒呼叫)
pub fn fetch(q: &Query) -> Result<Found, String> {
    let a = agent();
    if q.dur > 0.0 {
        let mut req = a.get(format!("{API}/get")).query("track_name", &q.title).query("artist_name", &q.artist).query("duration", (q.dur.round() as i64).to_string());
        if !q.album.is_empty() {
            req = req.query("album_name", &q.album);
        }
        if let Some(body) = get(req)? {
            let f = parse_get(&body);
            if f != Found::Nothing {
                return Ok(f);
            }
        }
    }
    let mut req = a.get(format!("{API}/search")).query("track_name", &q.title);
    if !q.artist.is_empty() {
        req = req.query("artist_name", &q.artist);
    }
    Ok(get(req)?.map(|b| pick_best(&b, q.dur)).unwrap_or(Found::Nothing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(t: &str, a: &str, icy: &str) -> Meta {
        Meta { title: t.into(), artist: a.into(), album: String::new(), icy: icy.into(), uploader: String::new() }
    }

    #[test]
    fn youtube_titles() {
        let c = |t: &str, a: &str| clean_title(t, a);
        assert_eq!(c("Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)", "Rick Astley"), "Never Gonna Give You Up");
        assert_eq!(c("Never Gonna Give You Up", "Rick Astley"), "Never Gonna Give You Up");
        assert_eq!(c("周杰倫 Jay Chou【告白氣球 Love Confession】Official MV", ""), "告白氣球 Love Confession");
        assert_eq!(c("米津玄師 MV「Lemon」", ""), "Lemon");
        assert_eq!(c("【MV】Song Name - Artist", ""), "Song Name - Artist");
        assert_eq!(c("Artist - Song [Official Music Video]", ""), "Artist - Song");
        assert_eq!(c("Artist - Song (Lyrics) | Official Audio", ""), "Artist - Song");
        assert_eq!(c("Song (feat. Someone)", ""), "Song (feat. Someone)");
        assert_eq!(c("Video Killed the Radio Star", ""), "Video Killed the Radio Star");
        assert_eq!(c("Song (Live at Wembley)", ""), "Song (Live at Wembley)");
        assert_eq!(clean_uploader("Rick Astley - Topic"), "Rick Astley");
        assert_eq!(clean_uploader("RickAstleyVEVO"), "RickAstley");
        assert_eq!(clean_uploader("五月天 官方頻道"), "五月天");
        // MV:標題有「演出者 - 」→ 用標題裡的演出者;沒有 → 用頻道名稱
        let mv = Meta { title: "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)".into(), uploader: "Rick Astley".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 213.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("Never Gonna Give You Up", "Rick Astley"));
        let mv = Meta { title: "Universal - Song X (Official MV)".into(), uploader: "Label Records".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 1.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("Song X", "Universal"));
        let mv = Meta { title: "告白氣球 (Official MV)".into(), uploader: "周杰倫 Jay Chou".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 1.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("告白氣球", "周杰倫 Jay Chou"));
    }

    #[test]
    fn query_from_tags_and_names() {
        let q = Query::build(&meta("歌", "人", ""), "", None, 213.4).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str(), q.dur), ("歌", "人", 213.4));
        let q = Query::build(&meta("", "", ""), "", Some(Path::new("C:\\m\\03. Rick Astley - Never Gonna Give You Up.flac")), 0.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("Never Gonna Give You Up", "Rick Astley"));
        let q = Query::build(&meta("", "AA", ""), "", Some(Path::new("/m/Song.mp3")), f64::NAN).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str(), q.dur), ("Song", "AA", 0.0));
        let q = Query::build(&meta("Station", "", "Band – Tune"), "", None, 99.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str(), q.dur), ("Tune", "Band", 0.0));
        assert!(Query::build(&meta("", "", ""), "  ", None, 1.0).is_none());
        assert_eq!(strip_track_no("1999"), "1999");
        assert_eq!(strip_track_no("07 - x"), "x");
        assert_eq!(Query::build(&meta("A", "B", ""), "", None, 10.4).unwrap().key(), "a|b|10");
    }

    #[test]
    fn pick_closest_synced() {
        let j = r#"[
            {"duration":300,"instrumental":false,"syncedLyrics":"[00:01.00]far"},
            {"duration":214,"instrumental":false,"syncedLyrics":null,"plainLyrics":"plain only"},
            {"duration":216,"instrumental":false,"syncedLyrics":"[00:01.00]near"},
            {"duration":213.5,"instrumental":true,"syncedLyrics":null},
            {"duration":215,"instrumental":false,"syncedLyrics":"[00:01.00]best"}
        ]"#;
        assert_eq!(pick_best(j, 214.0), Found::Synced("[00:01.00]best".into()));
        assert_eq!(pick_best(j, 0.0), Found::Synced("[00:01.00]far".into()));
        assert_eq!(pick_best(j, 50.0), Found::Nothing);
        assert_eq!(pick_best(r#"[{"duration":100,"instrumental":true}]"#, 101.0), Found::Instrumental);
        assert_eq!(pick_best("{}", 1.0), Found::Nothing);
        assert_eq!(pick_best("not json", 1.0), Found::Nothing);
    }

    #[test]
    fn get_response_to_lyrics() {
        let j = r#"{"id":1,"trackName":"T","duration":214.0,"instrumental":false,"plainLyrics":"a\nb","syncedLyrics":"[00:18.84] We're no strangers to love\n[00:22.80] You know the rules\n[00:27.00] "}"#;
        let Found::Synced(s) = parse_get(j) else { panic!() };
        let l = crate::audioview::parse_lrc(&s).unwrap();
        assert_eq!(l.lines.len(), 3);
        assert_eq!(l.lines[0], (18.84, "We're no strangers to love".to_string()));
        assert_eq!(parse_get(r#"{"instrumental":true,"syncedLyrics":null}"#), Found::Instrumental);
        assert_eq!(parse_get(r#"{"syncedLyrics":"  "}"#), Found::Nothing);
    }
}
