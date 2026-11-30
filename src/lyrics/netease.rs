//! 網易雲音樂(非官方的公開介面):搜尋 → 歌詞(含中文翻譯)。

use super::{get, Candidate, Found, Query, Source};

pub fn parse_search(json: &str) -> Vec<Candidate> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(songs) = v.pointer("/result/songs").and_then(|s| s.as_array()) else { return Vec::new() };
    songs
        .iter()
        .take(30)
        .filter_map(|s| {
            let id = s.get("id").and_then(|x| x.as_i64())?;
            let artists: Vec<&str> = s.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str())).collect()).unwrap_or_default();
            Some(Candidate {
                source: Some(Source::Netease),
                id: id.to_string(),
                title: s.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                artist: artists.join(" / "),
                album: s.pointer("/album/name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                dur: s.get("duration").and_then(|d| d.as_f64()).map(|ms| ms / 1000.0).unwrap_or(0.0),
                ..Default::default()
            })
        })
        .collect()
}

/// 有沒有時間標記
pub(super) fn has_stamps(lrc: &str) -> bool {
    crate::audioview::parse_lrc(lrc).is_some()
}

pub fn parse_lyric(json: &str) -> Found {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Found::Nothing };
    if v.get("pureMusic").and_then(|b| b.as_bool()) == Some(true) {
        return Found::Instrumental;
    }
    let text = |p: &str| v.pointer(p).and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_string);
    let Some(lrc) = text("/lrc/lyric") else {
        return Found::Nothing;
    };
    if !has_stamps(&lrc) {
        return Found::Plain(lrc);
    }
    // 只有一行「纯音乐,请欣赏」
    let lines = crate::audioview::parse_lrc(&lrc).map(|l| l.lines).unwrap_or_default();
    if lines.len() <= 2 && lines.iter().any(|(_, s)| s.contains("纯音乐")) {
        return Found::Instrumental;
    }
    Found::Synced(lrc, text("/tlyric/lyric").filter(|t| has_stamps(t)))
}

pub fn search(q: &Query) -> Result<Vec<Candidate>, String> {
    let s = format!("{} {}", q.title, q.artist);
    let req = super::agent().get("https://music.163.com/api/search/get/web").query("type", "1").query("limit", "20").query("offset", "0").query("s", s.trim());
    Ok(get(Source::Netease, req)?.map(|b| parse_search(&b)).unwrap_or_default())
}

pub fn fetch(c: &Candidate) -> Result<Found, String> {
    let id: u64 = c.id.parse().map_err(|_| "bad id".to_string())?;
    let req = super::agent().get("https://music.163.com/api/song/lyric").query("id", id.to_string()).query("lv", "1").query("tv", "-1");
    Ok(get(Source::Netease, req)?.map(|b| parse_lyric(&b)).unwrap_or(Found::Nothing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_lyric() {
        let j = r#"{"result":{"songs":[
            {"album":{"name":"Whenever You Need Somebody","id":1},"duration":214018,"artists":[{"name":"Rick Astley","id":1}],"name":"Never Gonna Give You Up","id":18520488},
            {"album":{"name":"X"},"duration":84031,"artists":[{"name":"A"},{"name":"B"}],"name":"告白气球（原版）","id":2742150886},
            {"name":"no id"}
        ],"songCount":2},"code":200}"#;
        let c = parse_search(j);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].id.as_str(), c[0].artist.as_str(), c[0].album.as_str(), c[0].dur), ("18520488", "Rick Astley", "Whenever You Need Somebody", 214.018));
        assert_eq!(c[1].artist, "A / B");
        assert!(parse_search(r#"{"result":{}}"#).is_empty());

        let l = r#"{"lrc":{"version":23,"lyric":"[00:00.000] 作词 : S\n[00:18.684]We're no strangers to love\n"},"tlyric":{"version":1,"lyric":"[00:18.684]我们都是情场老手\n"},"code":200}"#;
        let Found::Synced(lrc, Some(tr)) = parse_lyric(l) else { panic!("{:?}", parse_lyric(l)) };
        assert!(lrc.contains("strangers") && tr.contains("情场"));
        assert_eq!(parse_lyric(r#"{"lrc":{"lyric":"[00:01.00]a"},"tlyric":{"lyric":""}}"#), Found::Synced("[00:01.00]a".into(), None));
        assert_eq!(parse_lyric(r#"{"pureMusic":true,"lrc":{"lyric":"[00:00.00]纯音乐，请欣赏"}}"#), Found::Instrumental);
        assert_eq!(parse_lyric(r#"{"lrc":{"lyric":"[00:00.00]纯音乐，请欣赏"}}"#), Found::Instrumental);
        assert_eq!(parse_lyric(r#"{"lrc":{"lyric":"just words"}}"#), Found::Plain("just words".into()));
        assert_eq!(parse_lyric(r#"{"nolyric":true,"code":200}"#), Found::Nothing);
    }
}
