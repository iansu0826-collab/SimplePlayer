//! Better Lyrics(https://better-lyrics.boidu.dev):
//! - Unison(https://unison.betterlyrics.org/lyrics?v={videoId}):依 YouTube 影片 ID 查詢社群校對的 TTML / LRC 歌詞
//! - Better Lyrics API(預設 https://lyrics-api.boidu.dev/getLyrics):依歌名與演出者查詢 TTML 逐字同步歌詞
//!   (快取中的歌曲免費回傳;未快取的歌曲可在「偏好設定 → 播放」填入 API 金鑰或自訂 API 位址)

use super::{Candidate, Found, Query, Source};
use std::sync::{OnceLock, RwLock};

pub const DEFAULT_API_BASE: &str = "https://lyrics-api.boidu.dev";
const UNISON_API: &str = "https://unison.betterlyrics.org/lyrics";

#[derive(Default, Clone)]
struct Config {
    api_base: String,
    api_key: String,
}

fn config() -> &'static RwLock<Config> {
    static CFG: OnceLock<RwLock<Config>> = OnceLock::new();
    CFG.get_or_init(|| RwLock::new(Config::default()))
}

/// 更新 Better Lyrics API 的自訂位址與 API 金鑰(由設定載入或變更時呼叫)
pub fn set_config(api_base: &str, api_key: &str) {
    if let Ok(mut g) = config().write() {
        g.api_base = api_base.trim().trim_end_matches('/').to_string();
        g.api_key = api_key.trim().to_string();
    }
}

/// 金鑰只能送到 https 或本機的位址
fn key_allowed(base: &str) -> bool {
    base.starts_with("https://") || crate::sites::host_of(base).is_some_and(|h| h == "localhost" || h == "127.0.0.1")
}

fn current_config() -> (String, String) {
    let g = config().read().ok();
    let base = g.as_ref().map(|c| c.api_base.as_str()).unwrap_or("");
    let base = if base.starts_with("https://") || base.starts_with("http://") { base.to_string() } else { DEFAULT_API_BASE.to_string() };
    let key = g.as_ref().map(|c| c.api_key.clone()).unwrap_or_default();
    (base, key)
}

/// 解析 Unison API 的 JSON 回應
pub fn parse_unison(json: &str, fallback_vid: &str) -> Option<Candidate> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    if v.get("success").and_then(|b| b.as_bool()) != Some(true) {
        return None;
    }
    let data = v.get("data")?;
    let raw = data.get("lyrics").and_then(|s| s.as_str())?.trim();
    if raw.is_empty() {
        return None;
    }
    let format = data.get("format").and_then(|s| s.as_str()).unwrap_or("").to_ascii_lowercase();
    let found = if format == "ttml" || raw.starts_with("<?xml") || raw.starts_with("<tt") {
        Found::Ttml(raw.to_string())
    } else if format == "plain" {
        Found::Plain(raw.to_string())
    } else {
        Found::Synced(raw.to_string(), None)
    };
    let vid = data.get("videoId").and_then(|s| s.as_str()).filter(|s| !s.is_empty()).unwrap_or(fallback_vid);
    let title = data.get("song").and_then(|s| s.as_str()).unwrap_or("").to_string();
    let artist = data.get("artist").and_then(|s| s.as_str()).unwrap_or("").to_string();
    let album = data.get("album").and_then(|s| s.as_str()).unwrap_or("").to_string();
    Some(Candidate {
        source: Some(Source::BetterLyrics),
        id: format!("unison:{vid}"),
        title,
        artist,
        album,
        dur: 0.0,
        synced: Some(found.is_synced()),
        inline: Some(found),
        ..Default::default()
    })
}

/// 解析 Better Lyrics API 回應(支援 JSON `{"ttml": "..."}` / `{"lyrics": "..."}` 與原始 XML `<tt>...</tt>`)
pub fn parse_api_body(body: &str) -> Option<Found> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('<') {
        return Some(Found::Ttml(trimmed.to_string()));
    }
    let v: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if let Some(ttml) = v.get("ttml").and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()) {
        return Some(Found::Ttml(ttml.to_string()));
    }
    if let Some(lrc) = v.get("lyrics").and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()) {
        if lrc.trim_start().starts_with('<') {
            return Some(Found::Ttml(lrc.to_string()));
        }
        return Some(Found::Synced(lrc.to_string(), None));
    }
    None
}

fn fetch_unison(video_id: &str) -> Result<Option<Candidate>, String> {
    if video_id.is_empty() {
        return Ok(None);
    }
    let req = super::agent().get(UNISON_API).query("v", video_id);
    let Some(body) = super::get(Source::BetterLyrics, req)? else {
        return Ok(None);
    };
    Ok(parse_unison(&body, video_id))
}

fn fetch_api(title: &str, artist: &str, album: &str, dur: f64) -> Result<Option<Found>, String> {
    let (base, key) = current_config();
    if !key.is_empty() && !key_allowed(&base) {
        return Err(t!("自訂的 API 位址要用 https:// 才能使用金鑰", "The custom API URL must use https:// to send the API key").into());
    }
    // 自架的伺服器可以用 http(沒有金鑰時)
    let agent: ureq::Agent = crate::util::http().https_only(base.starts_with("https://")).timeout_global(Some(std::time::Duration::from_secs(10))).build().into();
    let mut req = agent
        .get(format!("{base}/getLyrics"))
        .query("s", title)
        .query("a", artist)
        .header("User-Agent", &super::user_agent(Source::BetterLyrics));
    if !album.is_empty() {
        req = req.query("al", album);
    }
    if dur > 0.0 {
        req = req.query("d", (dur.round() as i64).to_string());
    }
    if !key.is_empty() {
        req = req.header("X-API-Key", &key);
    }
    let mut resp = req.call().map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().with_config().limit(2 << 20).read_to_string().map_err(|e| e.to_string())?;
    match status {
        200 => Ok(parse_api_body(&body)),
        404 => Ok(None),
        401 | 403 => {
            if key.is_empty() && body.contains("API key") {
                Err(t!("未快取的歌曲需在「偏好設定 → 播放」填入 Better Lyrics API 金鑰", "Uncached songs require a Better Lyrics API key in Preferences → Playback").to_string())
            } else {
                Err(format!("HTTP {status}"))
            }
        }
        _ => Err(format!("HTTP {status}")),
    }
}

pub fn search(q: &Query) -> Result<Vec<Candidate>, String> {
    let mut out = Vec::new();
    let mut err: Option<String> = None;

    // 1. 若有 YouTube / YouTube Music 影片 ID,先查 Unison 社群詞庫
    if !q.video_id.is_empty() {
        match fetch_unison(&q.video_id) {
            Ok(Some(mut c)) => {
                if c.title.is_empty() {
                    c.title = q.title.clone();
                }
                if c.artist.is_empty() {
                    c.artist = q.artist.clone();
                }
                out.push(c);
            }
            Ok(None) => {}
            Err(e) => err = Some(e),
        }
    }

    // 2. Better Lyrics API(TTML 逐字歌詞)
    if !q.title.is_empty() && !q.artist.is_empty() {
        match fetch_api(&q.title, &q.artist, &q.album, q.dur) {
            Ok(Some(found)) => {
                out.push(Candidate {
                    source: Some(Source::BetterLyrics),
                    id: format!("api:{}|{}", q.title, q.artist),
                    extra: q.album.clone(),
                    title: q.title.clone(),
                    artist: q.artist.clone(),
                    album: q.album.clone(),
                    dur: q.dur,
                    synced: Some(found.is_synced()),
                    inline: Some(found),
                });
            }
            Ok(None) => {}
            Err(e) => {
                if err.is_none() {
                    err = Some(e);
                }
            }
        }
    }

    if out.is_empty() {
        if let Some(e) = err {
            return Err(e);
        }
    }
    Ok(out)
}

pub fn fetch(c: &Candidate) -> Result<Found, String> {
    if let Some(vid) = c.id.strip_prefix("unison:") {
        return Ok(fetch_unison(vid)?.and_then(|cand| cand.inline).unwrap_or(Found::Nothing));
    }
    if c.id.starts_with("api:") {
        return Ok(fetch_api(&c.title, &c.artist, &c.extra, c.dur)?.unwrap_or(Found::Nothing));
    }
    Ok(Found::Nothing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_only_goes_over_https() {
        for ok in ["https://lyrics.example", "http://localhost:3000", "http://127.0.0.1"] {
            assert!(key_allowed(ok), "{ok}");
        }
        for bad in ["http://lyrics.example", "http://localhost.evil.example", "http://127.0.0.1@evil.example", "http://192.168.1.5"] {
            assert!(!key_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn parses_unison_ttml() {
        let j = r#"{
            "success": true,
            "data": {
                "id": 13529,
                "videoId": "Ugr4KKK_SqY",
                "song": "Explorer",
                "artist": "Justice",
                "album": "Hyperdrama",
                "lyrics": "<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><div><p begin=\"1.0\" end=\"3.0\">Hi</p></div></body></tt>",
                "format": "ttml"
            }
        }"#;
        let c = parse_unison(j, "fallback").unwrap();
        assert_eq!(c.id, "unison:Ugr4KKK_SqY");
        assert_eq!(c.title, "Explorer");
        assert_eq!(c.artist, "Justice");
        assert_eq!(c.synced, Some(true));
        assert!(matches!(c.inline, Some(Found::Ttml(_))));
    }

    #[test]
    fn parses_api_json_and_raw_xml() {
        let j = r#"{"ttml":"<tt><body><div><p begin=\"0:01.000\" end=\"0:02.000\">Hello</p></div></body></tt>"}"#;
        assert!(matches!(parse_api_body(j), Some(Found::Ttml(ref s)) if s.contains("Hello")));
        let xml = r#"<?xml version="1.0"?><tt><body><div><p begin="1.0" end="2.0">World</p></div></body></tt>"#;
        assert!(matches!(parse_api_body(xml), Some(Found::Ttml(ref s)) if s.contains("World")));
        assert!(parse_api_body("{}").is_none());
    }
}
