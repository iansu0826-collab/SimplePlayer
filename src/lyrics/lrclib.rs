//! LRCLIB(https://lrclib.net):開放的歌詞資料庫,免費、不需要金鑰。搜尋結果直接附上歌詞。

use super::{get, Candidate, Found, Query, Source};

const API: &str = "https://lrclib.net/api";

/// 一筆 LRCLIB 結果 → 歌詞
fn found_of(v: &serde_json::Value) -> Found {
    if v.get("instrumental").and_then(|b| b.as_bool()) == Some(true) {
        return Found::Instrumental;
    }
    let text = |k: &str| v.get(k).and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_string);
    match (text("syncedLyrics"), text("plainLyrics")) {
        (Some(s), _) => Found::Synced(s, None),
        (None, Some(p)) => Found::Plain(p),
        _ => Found::Nothing,
    }
}

fn candidate_of(v: &serde_json::Value) -> Option<Candidate> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let id = v.get("id").and_then(|x| x.as_i64())?;
    let found = found_of(v);
    Some(Candidate {
        source: Some(Source::Lrclib),
        id: id.to_string(),
        title: s("trackName"),
        artist: s("artistName"),
        album: s("albumName"),
        dur: v.get("duration").and_then(|d| d.as_f64()).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(0.0),
        synced: Some(found.is_synced()),
        inline: Some(found),
        ..Default::default()
    })
}

/// /api/get(單一筆)或 /api/search(陣列)的回應 → 候選
pub fn parse(json: &str) -> Vec<Candidate> {
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::Array(items)) => items.iter().take(100).filter_map(candidate_of).collect(),
        Ok(v @ serde_json::Value::Object(_)) => candidate_of(&v).into_iter().collect(),
        _ => Vec::new(),
    }
}

pub fn search(q: &Query) -> Result<Vec<Candidate>, String> {
    let a = super::agent();
    let mut out = Vec::new();
    // 長度已知:先用精確比對(歌名 + 演出者 + 長度)
    if q.dur > 0.0 && !q.artist.is_empty() {
        let mut req = a.get(format!("{API}/get")).query("track_name", &q.title).query("artist_name", &q.artist).query("duration", (q.dur.round() as i64).to_string());
        if !q.album.is_empty() {
            req = req.query("album_name", &q.album);
        }
        if let Some(body) = get(Source::Lrclib, req)? {
            out = parse(&body);
        }
    }
    let mut req = a.get(format!("{API}/search")).query("track_name", &q.title);
    if !q.artist.is_empty() {
        req = req.query("artist_name", &q.artist);
    }
    if let Some(body) = get(Source::Lrclib, req)? {
        for c in parse(&body) {
            if !out.iter().any(|o| o.id == c.id) {
                out.push(c);
            }
        }
    }
    Ok(out)
}

pub fn fetch(c: &Candidate) -> Result<Found, String> {
    let id: u64 = c.id.parse().map_err(|_| "bad id".to_string())?;
    let body = get(Source::Lrclib, super::agent().get(format!("{API}/get/{id}")))?;
    Ok(body.map(|b| parse(&b)).and_then(|v| v.into_iter().next()).and_then(|c| c.inline).unwrap_or(Found::Nothing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_response() {
        let j = r#"[
            {"id":1,"trackName":"Never Gonna Give You Up","artistName":"Rick Astley","albumName":"Whenever","duration":214,"instrumental":false,"syncedLyrics":"[00:18.84] We're no strangers to love","plainLyrics":"x"},
            {"id":2,"trackName":"T","artistName":"A","duration":214,"instrumental":false,"syncedLyrics":null,"plainLyrics":"plain only"},
            {"id":3,"trackName":"Inst","duration":213.5,"instrumental":true,"syncedLyrics":null},
            {"trackName":"no id"}
        ]"#;
        let c = parse(j);
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].id.as_str(), c[0].title.as_str(), c[0].artist.as_str(), c[0].dur, c[0].synced), ("1", "Never Gonna Give You Up", "Rick Astley", 214.0, Some(true)));
        assert_eq!(c[0].inline, Some(Found::Synced("[00:18.84] We're no strangers to love".into(), None)));
        assert_eq!(c[1].inline, Some(Found::Plain("plain only".into())));
        assert_eq!(c[2].inline, Some(Found::Instrumental));
        // /api/get:單一筆
        let one = parse(r#"{"id":9,"trackName":"T","duration":200.0,"instrumental":false,"syncedLyrics":"[00:01.00]a"}"#);
        assert_eq!(one.len(), 1);
        assert!(parse("not json").is_empty() && parse("{}").is_empty());
    }
}
