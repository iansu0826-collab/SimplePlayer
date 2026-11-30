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

impl Query {
    /// 由歌曲資訊建立;沒有標籤時用檔名(或 mpv 的 media-title)猜。連歌名都沒有回傳 None
    pub fn build(meta: &Meta, media_title: &str, path: Option<&Path>, dur: f64) -> Option<Query> {
        let mut q = if !meta.icy.is_empty() {
            // 網路電台:icy-title 通常是「演出者 - 歌名」,長度不準
            let (artist, title) = split_artist_title(&meta.icy);
            Query { title, artist, album: String::new(), dur: 0.0 }
        } else if !meta.title.is_empty() {
            Query { title: meta.title.clone(), artist: meta.artist.clone(), album: meta.album.clone(), dur }
        } else {
            let stem = path.filter(|p| !crate::features::is_url_path(p)).and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
            let name = stem.unwrap_or_else(|| media_title.to_string());
            let (artist, title) = split_artist_title(strip_track_no(name.trim()));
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
        Meta { title: t.into(), artist: a.into(), album: String::new(), icy: icy.into() }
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
