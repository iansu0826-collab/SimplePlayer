//! 酷狗(非官方的歌詞介面):依「演出者 - 歌名」與長度搜尋歌詞,下載的內容是 base64 的 LRC。

use super::{get, Candidate, Found, Query, Source};

pub fn parse_search(json: &str) -> Vec<Candidate> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(list) = v.get("candidates").and_then(|s| s.as_array()) else { return Vec::new() };
    list.iter()
        .take(30)
        .filter_map(|c| {
            let s = |k: &str| c.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let (id, key) = (s("id"), s("accesskey"));
            if id.is_empty() || key.is_empty() || id.len() > 40 || key.len() > 100 || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            Some(Candidate {
                source: Some(Source::Kugou),
                id,
                extra: key,
                title: s("song"),
                artist: s("singer"),
                dur: c.get("duration").and_then(|d| d.as_f64()).map(|ms| ms / 1000.0).unwrap_or(0.0),
                synced: Some(true),
                ..Default::default()
            })
        })
        .collect()
}

/// 標準 base64(容許換行與缺少的 =)
pub fn b64decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn parse_download(json: &str) -> Found {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Found::Nothing };
    let Some(content) = v.get("content").and_then(|s| s.as_str()).filter(|s| !s.is_empty()) else { return Found::Nothing };
    let Some(bytes) = b64decode(content) else { return Found::Nothing };
    let text = String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string();
    if super::netease::has_stamps(&text) {
        Found::Synced(text, None)
    } else if text.trim().is_empty() {
        Found::Nothing
    } else {
        Found::Plain(text)
    }
}

pub fn search(q: &Query) -> Result<Vec<Candidate>, String> {
    let kw = if q.artist.is_empty() { q.title.clone() } else { format!("{} - {}", q.artist, q.title) };
    let mut req = super::agent().get("https://lyrics.kugou.com/search").query("ver", "1").query("man", "yes").query("client", "pc").query("keyword", &kw);
    if q.dur > 0.0 {
        req = req.query("duration", ((q.dur * 1000.0).round() as i64).to_string());
    }
    Ok(get(Source::Kugou, req)?.map(|b| parse_search(&b)).unwrap_or_default())
}

pub fn fetch(c: &Candidate) -> Result<Found, String> {
    let req = super::agent()
        .get("https://lyrics.kugou.com/download")
        .query("ver", "1")
        .query("client", "pc")
        .query("id", &c.id)
        .query("accesskey", &c.extra)
        .query("fmt", "lrc")
        .query("charset", "utf8");
    Ok(get(Source::Kugou, req)?.map(|b| parse_download(&b)).unwrap_or(Found::Nothing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64() {
        assert_eq!(b64decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(b64decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(b64decode("5ZGo\n5p2w5Lym").unwrap(), "周杰伦".as_bytes());
        assert!(b64decode("@@").is_none());
    }

    #[test]
    fn search_and_download() {
        let j = r#"{"status":200,"candidates":[
            {"id":"39118600","accesskey":"5C0AB2CCA1E9D786A5BEC0A2947F25BE","singer":"周杰伦","song":"告白气球","duration":215000,"score":60},
            {"id":"1","accesskey":"../evil","singer":"x","song":"y","duration":1},
            {"id":"2","singer":"no key"}
        ]}"#;
        let c = parse_search(j);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].id.as_str(), c[0].extra.as_str(), c[0].title.as_str(), c[0].artist.as_str(), c[0].dur), ("39118600", "5C0AB2CCA1E9D786A5BEC0A2947F25BE", "告白气球", "周杰伦", 215.0));
        assert!(parse_search(r#"{"candidates":[]}"#).is_empty());
        // "\u{feff}[00:23.59]塞纳河畔\n" 的 base64
        let lrc = "\u{feff}[ar:周杰伦]\n[00:23.59]塞纳河畔\n";
        let enc = {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let b = lrc.as_bytes();
            let mut s = String::new();
            for ch in b.chunks(3) {
                let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
                for k in 0..=ch.len() {
                    s.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
                }
            }
            s
        };
        let d = format!(r#"{{"status":200,"info":"OK","fmt":"lrc","charset":"utf8","content":"{enc}"}}"#);
        assert_eq!(parse_download(&d), Found::Synced("[ar:周杰伦]\n[00:23.59]塞纳河畔\n".into(), None));
        assert_eq!(parse_download(r#"{"status":404,"content":""}"#), Found::Nothing);
    }
}
