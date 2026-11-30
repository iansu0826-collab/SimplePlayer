//! QQ 音樂(非官方的公開介面):musicu.fcg 搜尋 → fcg_query_lyric_new 取歌詞(含翻譯)。
//! (舊的 client_search_cp 搜尋介面已經不能用了。)

use super::{get, post_json, unescape_html, Candidate, Found, Query, Source};

pub fn parse_search(json: &str) -> Vec<Candidate> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(list) = v.pointer("/req/data/body/song/list").and_then(|s| s.as_array()) else { return Vec::new() };
    list.iter()
        .take(30)
        .filter_map(|s| {
            let mid = s.get("mid").and_then(|x| x.as_str())?;
            if mid.is_empty() || mid.len() > 40 || !mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            let singers: Vec<&str> = s.get("singer").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str())).collect()).unwrap_or_default();
            Some(Candidate {
                source: Some(Source::Qq),
                id: mid.to_string(),
                title: s.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                artist: singers.join(" / "),
                album: s.pointer("/album/name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                dur: s.get("interval").and_then(|d| d.as_f64()).unwrap_or(0.0),
                ..Default::default()
            })
        })
        .collect()
}

pub fn parse_lyric(json: &str) -> Found {
    // 有時候包成 JSONP:MusicJsonCallback(...)
    let json = json.trim();
    let json = json.find('(').filter(|_| !json.starts_with('{')).and_then(|i| json[i + 1..].strip_suffix(')')).unwrap_or(json);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Found::Nothing };
    if v.get("retcode").and_then(|c| c.as_i64()).unwrap_or(0) != 0 {
        return Found::Nothing;
    }
    let text = |k: &str| v.get(k).and_then(|s| s.as_str()).map(unescape_html).filter(|s| !s.trim().is_empty());
    let Some(lrc) = text("lyric") else { return Found::Nothing };
    if !super::netease::has_stamps(&lrc) {
        return Found::Plain(lrc);
    }
    let lines = crate::audioview::parse_lrc(&lrc).map(|l| l.lines).unwrap_or_default();
    if lines.len() <= 2 && lines.iter().any(|(_, s)| s.contains("纯音乐") || s.contains("此歌曲为没有填词")) {
        return Found::Instrumental;
    }
    Found::Synced(lrc, text("trans").filter(|t| super::netease::has_stamps(t)))
}

pub fn search(q: &Query) -> Result<Vec<Candidate>, String> {
    let body = serde_json::json!({
        "req": {
            "method": "DoSearchForQQMusicDesktop",
            "module": "music.search.SearchCgiService",
            "param": { "num_per_page": 20, "page_num": 1, "query": format!("{} {}", q.title, q.artist).trim(), "search_type": 0 }
        }
    })
    .to_string();
    let req = super::agent().post("https://u.y.qq.com/cgi-bin/musicu.fcg").header("Referer", "https://y.qq.com/");
    let Some(b) = post_json(Source::Qq, req, &body)? else { return Ok(Vec::new()) };
    search_code(&b)?;
    Ok(parse_search(&b))
}

/// 搜尋介面的狀態碼:不是 0 時(例如 2001 = 暫時拒絕查詢)當作失敗,不要誤當成「找不到」
pub fn search_code(json: &str) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    match v.pointer("/req/code").and_then(|c| c.as_i64()) {
        Some(0) | None => Ok(()),
        Some(c) => Err(tf!("QQ 音樂暫時拒絕查詢(代碼 {c})", "QQ Music refused the search for now (code {c})")),
    }
}

pub fn fetch(c: &Candidate) -> Result<Found, String> {
    let req = super::agent()
        .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
        .header("Referer", "https://y.qq.com/")
        .query("songmid", &c.id)
        .query("format", "json")
        .query("nobase64", "1")
        .query("g_tk", "5381");
    Ok(get(Source::Qq, req)?.map(|b| parse_lyric(&b)).unwrap_or(Found::Nothing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_lyric() {
        let j = r#"{"code":0,"req":{"code":0,"data":{"body":{"song":{"list":[
            {"mid":"003OUlho2HcRHC","name":"告白气球","singer":[{"name":"周杰伦"}],"album":{"name":"周杰伦的床边故事"},"interval":215},
            {"mid":"bad/mid","name":"x","interval":1},
            {"name":"no mid"}
        ]}}}}}"#;
        let c = parse_search(j);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].id.as_str(), c[0].title.as_str(), c[0].artist.as_str(), c[0].album.as_str(), c[0].dur), ("003OUlho2HcRHC", "告白气球", "周杰伦", "周杰伦的床边故事", 215.0));
        assert!(parse_search(r#"{"code":0,"req":{"code":2001}}"#).is_empty());
        assert!(search_code(r#"{"code":0,"req":{"code":2001,"data":{}}}"#).is_err());
        assert!(search_code(j).is_ok());

        let l = r#"{"retcode":0,"code":0,"subcode":0,"lyric":"[ti:告白气球]\n[00:23.59]塞纳河畔 左岸的咖啡\n[00:26.16]I&apos;m here","trans":""}"#;
        assert_eq!(parse_lyric(l), Found::Synced("[ti:告白气球]\n[00:23.59]塞纳河畔 左岸的咖啡\n[00:26.16]I'm here".into(), None));
        let jsonp = r#"MusicJsonCallback({"retcode":0,"lyric":"[00:01.00]a","trans":"[00:01.00]甲"})"#;
        assert_eq!(parse_lyric(jsonp), Found::Synced("[00:01.00]a".into(), Some("[00:01.00]甲".into())));
        assert_eq!(parse_lyric(r#"{"retcode":-1901,"code":-1901}"#), Found::Nothing);
        assert_eq!(parse_lyric(r#"{"retcode":0,"lyric":"[00:00.00]此歌曲为没有填词的纯音乐，请您欣赏"}"#), Found::Instrumental);
    }
}
