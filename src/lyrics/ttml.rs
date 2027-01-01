//! TTML(Timed Text Markup Language)歌詞解析器:
//! 支援 Apple Music / Better Lyrics / AMLL 格式的 TTML:
//! - `<p begin="..." end="..." itunes:key="L1">` 逐行時間
//! - `<span begin="..." end="...">` 逐字／逐音節時間(保留相鄰 span 之間的空白)
//! - `<span ttm:role="x-bg">` 和聲／背景人聲
//! - `<iTunesMetadata>` 內的 `<translations>` 與 `<transliterations>`(以 `for="L1"` 對應)
//! - AMLL 格式內嵌於 `<p>` 內的 `<span ttm:role="x-translation">` 與 `<span ttm:role="x-roman">`

use crate::audioview::{Lyrics, WordSpan};
use std::collections::HashMap;

/// 解析 TTML 時間字串 → 秒:
/// 支援 `ss.fff`、`mm:ss.fff`、`hh:mm:ss.fff`、`12.3s`、`1234ms`
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(ms) = s.strip_suffix("ms") {
        let v: f64 = ms.trim().parse().ok()?;
        return (v.is_finite() && v >= 0.0).then_some(v / 1000.0);
    }
    if let Some(sec) = s.strip_suffix('s') {
        let v: f64 = sec.trim().parse().ok()?;
        return (v.is_finite() && v >= 0.0).then_some(v);
    }
    let parts: Vec<&str> = s.split(':').collect();
    let val = match parts.as_slice() {
        [sec] => sec.parse::<f64>().ok()?,
        [m, sec] => m.parse::<f64>().ok()? * 60.0 + sec.parse::<f64>().ok()?,
        [h, m, sec] => h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + sec.parse::<f64>().ok()?,
        _ => return None,
    };
    (val.is_finite() && val >= 0.0).then_some(val)
}

#[derive(Debug)]
enum Token<'a> {
    Open { name: &'a str, attrs: Vec<(&'a str, String)>, self_closing: bool },
    Close(&'a str),
    Text(String),
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map(|(_, r)| r).unwrap_or(name)
}

fn attr<'a>(attrs: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| *k == key || local_name(k) == key).map(|(_, v)| v.as_str())
}

fn tokenize(xml: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // 註解 <!-- ... -->
            if xml[i..].starts_with("<!--") {
                i = xml[i + 4..].find("-->").map(|j| i + 4 + j + 3).unwrap_or(bytes.len());
                continue;
            }
            // CDATA <![CDATA[ ... ]]>
            if xml[i..].starts_with("<![CDATA[") {
                if let Some(j) = xml[i + 9..].find("]]>") {
                    out.push(Token::Text(xml[i + 9..i + 9 + j].to_string()));
                    i = i + 9 + j + 3;
                } else {
                    break;
                }
                continue;
            }
            // 處理指令 <?...?> 或 <!DOCTYPE ...>
            if xml[i..].starts_with("<?") || xml[i..].starts_with("<!") {
                i = xml[i..].find('>').map(|j| i + j + 1).unwrap_or(bytes.len());
                continue;
            }
            // 找到標籤結尾 `>`(略過引號內的 `>`)
            let mut j = i + 1;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            let inner = xml[i + 1..j].trim();
            i = j + 1;
            if inner.is_empty() {
                continue;
            }
            if let Some(rest) = inner.strip_prefix('/') {
                let name = rest.split_whitespace().next().unwrap_or("");
                if !name.is_empty() {
                    out.push(Token::Close(name));
                }
                continue;
            }
            let (inner, self_closing) = match inner.strip_suffix('/') {
                Some(r) => (r.trim_end(), true),
                None => (inner, false),
            };
            let name_end = inner.find(|c: char| c.is_whitespace()).unwrap_or(inner.len());
            let name = &inner[..name_end];
            let mut attrs = Vec::new();
            let mut rest = inner[name_end..].trim_start();
            while !rest.is_empty() {
                let eq = match rest.find('=') {
                    Some(e) => e,
                    None => break,
                };
                let k = rest[..eq].trim();
                rest = rest[eq + 1..].trim_start();
                let (val, after) = if let Some(q) = rest.chars().next().filter(|&c| c == '"' || c == '\'') {
                    let body = &rest[1..];
                    match body.find(q) {
                        Some(end) => (&body[..end], &body[end + 1..]),
                        None => (body, ""),
                    }
                } else {
                    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
                    (&rest[..end], &rest[end..])
                };
                if !k.is_empty() {
                    attrs.push((k, super::unescape_html(val)));
                }
                rest = after.trim_start();
            }
            out.push(Token::Open { name, attrs, self_closing });
        } else {
            let next = xml[i..].find('<').map(|j| i + j).unwrap_or(bytes.len());
            out.push(Token::Text(super::unescape_html(&xml[i..next])));
            i = next;
        }
    }
    out
}

/// 優先挑繁體中文翻譯(zh-Hant / zh-TW / zh-HK),其次簡體中文,最後任一語言
fn lang_priority(lang: &str) -> u8 {
    let l = lang.to_ascii_lowercase();
    if l.contains("hant") || l == "zh-tw" || l == "zh-hk" || l == "zh-mo" {
        3
    } else if l.starts_with("zh") {
        2
    } else {
        1
    }
}

/// 解析 TTML XML 成 `Lyrics`。沒有任何有效句子時回傳 None
pub fn parse_ttml(xml: &str) -> Option<Lyrics> {
    const MAX_LINES: usize = 5_000;
    const MAX_SPAN_DEPTH: usize = 32;
    const MAX_HEAD_META: usize = 5_000;
    let tokens = tokenize(xml);

    // 1. 解析 <head> 中的 <translations> 與 <transliterations>(對應 itunes:key="L1")
    let mut head_trans: HashMap<String, (u8, String)> = HashMap::new();
    let mut head_roman: HashMap<String, String> = HashMap::new();

    // 2. 解析 <body> 中的 <p> 與 <span>
    struct RawLine {
        start: f64,
        end: f64,
        key: String,
        text: String,
        words: Vec<WordSpan>,
        inline_trans: String,
        inline_roman: String,
    }
    let mut raw_lines: Vec<RawLine> = Vec::new();

    #[derive(Clone, Copy, PartialEq)]
    enum MetaKind {
        None,
        Translation(u8),
        Transliteration,
    }
    let mut meta_kind = MetaKind::None;
    let mut meta_for: Option<String> = None;
    let mut meta_buf = String::new();

    // <p> 解析狀態
    let mut in_body = false;
    let mut in_p = false;
    let mut p_start = 0.0;
    let mut p_end = 0.0;
    let mut p_key = String::new();
    let mut p_plain = String::new();
    let mut p_words: Vec<WordSpan> = Vec::new();
    let mut p_trans = String::new();
    let mut p_roman = String::new();

    // <span> 堆疊(支援巢狀 span,例如 x-bg 裡面包逐字 span)
    #[derive(Clone)]
    struct SpanCtx {
        role: SpanRole,
        start: Option<f64>,
        end: Option<f64>,
        buf: String,
        has_timed_child: bool,
    }
    #[derive(Clone, Copy, PartialEq)]
    enum SpanRole {
        Normal,
        Bg,
        Trans,
        Roman,
    }
    let mut spans: Vec<SpanCtx> = Vec::new();
    let mut skipped_spans: usize = 0;
    let mut pending_space = false;

    for tok in tokens {
        match tok {
            Token::Open { name, attrs, self_closing } => {
                let ln = local_name(name);
                if ln == "body" && !self_closing {
                    in_body = true;
                } else if !in_body {
                    match ln {
                        "translation" if !self_closing => {
                            let lang = attr(&attrs, "lang").unwrap_or("");
                            meta_kind = MetaKind::Translation(lang_priority(lang));
                        }
                        "transliteration" if !self_closing => {
                            meta_kind = MetaKind::Transliteration;
                        }
                        "text" if !self_closing && meta_kind != MetaKind::None => {
                            meta_for = attr(&attrs, "for").map(str::to_string);
                            meta_buf.clear();
                        }
                        _ => {}
                    }
                } else if ln == "p" && !self_closing {
                    in_p = true;
                    p_start = attr(&attrs, "begin").and_then(parse_time).unwrap_or(-1.0);
                    p_end = attr(&attrs, "end").and_then(parse_time).unwrap_or(0.0);
                    p_key = attr(&attrs, "key").unwrap_or("").to_string();
                    p_plain.clear();
                    p_words.clear();
                    p_trans.clear();
                    p_roman.clear();
                    spans.clear();
                    skipped_spans = 0;
                    pending_space = false;
                } else if in_p && ln == "span" && !self_closing {
                    if spans.len() >= MAX_SPAN_DEPTH {
                        skipped_spans += 1;
                    } else {
                        let role = match attr(&attrs, "role") {
                            Some("x-translation") => SpanRole::Trans,
                            Some("x-roman") => SpanRole::Roman,
                            Some("x-bg") => SpanRole::Bg,
                            _ => SpanRole::Normal,
                        };
                        let start = attr(&attrs, "begin").and_then(parse_time);
                        let end = attr(&attrs, "end").and_then(parse_time);
                        if start.is_some() {
                            if let Some(parent) = spans.last_mut() {
                                parent.has_timed_child = true;
                            }
                        }
                        spans.push(SpanCtx { role, start, end, buf: String::new(), has_timed_child: false });
                    }
                } else if in_p && ln == "br" {
                    pending_space = true;
                }
            }
            Token::Text(t) => {
                if !in_body {
                    if meta_for.is_some() {
                        meta_buf.push_str(&t);
                    }
                } else if in_p && skipped_spans == 0 {
                    if let Some(sp) = spans.last_mut() {
                        if sp.role == SpanRole::Trans || sp.role == SpanRole::Roman || sp.start.is_some() || !t.trim().is_empty() {
                            sp.buf.push_str(&t);
                        } else if t.chars().any(char::is_whitespace) && !p_words.is_empty() {
                            pending_space = true;
                        }
                    } else if t.trim().is_empty() {
                        if t.chars().any(char::is_whitespace) && !p_words.is_empty() {
                            pending_space = true;
                        }
                    } else {
                        if pending_space && !p_plain.is_empty() && !p_plain.ends_with(' ') {
                            p_plain.push(' ');
                        }
                        pending_space = false;
                        p_plain.push_str(&t);
                    }
                }
            }
            Token::Close(name) => {
                let ln = local_name(name);
                if ln == "body" {
                    in_body = false;
                } else if !in_body {
                    match ln {
                        "text" => {
                            if let Some(for_key) = meta_for.take() {
                                let val = crate::features::clip_text(&collapse_ws(&meta_buf), 300);
                                if !val.is_empty() {
                                    match meta_kind {
                                        MetaKind::Translation(prio) => {
                                            let replace = head_trans.get(&for_key).map(|(p, _)| prio > *p).unwrap_or(head_trans.len() < MAX_HEAD_META);
                                            if replace {
                                                head_trans.insert(for_key, (prio, val));
                                            }
                                        }
                                        MetaKind::Transliteration => {
                                            if head_roman.len() < MAX_HEAD_META {
                                                head_roman.entry(for_key).or_insert(val);
                                            }
                                        }
                                        MetaKind::None => {}
                                    }
                                }
                            }
                            meta_buf.clear();
                        }
                        "translation" | "transliteration" => {
                            meta_kind = MetaKind::None;
                        }
                        _ => {}
                    }
                } else if in_p && ln == "span" {
                    if skipped_spans > 0 {
                        skipped_spans -= 1;
                    } else if let Some(sp) = spans.pop() {
                        match sp.role {
                            SpanRole::Trans => {
                                let s = collapse_ws(&sp.buf);
                                if !s.is_empty() {
                                    if !p_trans.is_empty() {
                                        p_trans.push(' ');
                                    }
                                    p_trans.push_str(&s);
                                }
                            }
                            SpanRole::Roman => {
                                let s = collapse_ws(&sp.buf);
                                if !s.is_empty() {
                                    if !p_roman.is_empty() {
                                        p_roman.push(' ');
                                    }
                                    p_roman.push_str(&s);
                                }
                            }
                            SpanRole::Normal | SpanRole::Bg => {
                                if !sp.has_timed_child {
                                    let txt = sp.buf;
                                    if let Some(st) = sp.start {
                                        if !txt.is_empty() {
                                            if pending_space {
                                                if let Some(last) = p_words.last_mut() {
                                                    if !last.text.ends_with(' ') && !txt.starts_with(' ') {
                                                        last.text.push(' ');
                                                    }
                                                }
                                                pending_space = false;
                                            }
                                            let en = sp.end.unwrap_or(st + 0.3).max(st);
                                            p_words.push(WordSpan { start: st, end: en, text: crate::features::clip_text(&txt, 300) });
                                        }
                                    } else if !txt.trim().is_empty() {
                                        if !p_plain.is_empty() && !p_plain.ends_with(' ') {
                                            p_plain.push(' ');
                                        }
                                        p_plain.push_str(txt.trim());
                                    }
                                }
                            }
                        }
                    }
                } else if in_p && ln == "p" {
                    in_p = false;
                    let text = if !p_words.is_empty() {
                        let joined: String = p_words.iter().map(|w| w.text.as_str()).collect();
                        joined.trim().to_string()
                    } else {
                        collapse_ws(&p_plain)
                    };
                    if text.is_empty() {
                        continue;
                    }
                    let start = if p_start >= 0.0 {
                        p_start
                    } else if let Some(first) = p_words.first() {
                        first.start
                    } else {
                        continue;
                    };
                    let end = if p_end > start {
                        p_end
                    } else if let Some(last) = p_words.last() {
                        last.end.max(start)
                    } else {
                        0.0
                    };
                    // 去掉尾端多餘空白以保持與 text 一致
                    if let Some(last) = p_words.last_mut() {
                        let t = last.text.trim_end().to_string();
                        last.text = t;
                    }
                    if let Some(first) = p_words.first_mut() {
                        let t = first.text.trim_start().to_string();
                        first.text = t;
                    }
                    p_words.retain(|w| !w.text.is_empty());
                    raw_lines.push(RawLine {
                        start,
                        end,
                        key: p_key.clone(),
                        text: crate::features::clip_text(&text, 300),
                        words: std::mem::take(&mut p_words),
                        inline_trans: std::mem::take(&mut p_trans),
                        inline_roman: std::mem::take(&mut p_roman),
                    });
                    if raw_lines.len() >= MAX_LINES {
                        break;
                    }
                }
            }
        }
    }

    if raw_lines.is_empty() {
        return None;
    }
    raw_lines.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));

    let n = raw_lines.len();
    let mut lines = Vec::with_capacity(n);
    let mut ends = Vec::with_capacity(n);
    let mut words = Vec::with_capacity(n);
    let mut trans = Vec::with_capacity(n);
    let mut roman = Vec::with_capacity(n);

    for r in raw_lines {
        let tr = if !r.inline_trans.is_empty() {
            r.inline_trans
        } else if !r.key.is_empty() {
            head_trans.get(&r.key).map(|(_, s)| s.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let rm = if !r.inline_roman.is_empty() {
            r.inline_roman
        } else if !r.key.is_empty() {
            head_roman.get(&r.key).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        lines.push((r.start, r.text));
        ends.push(r.end);
        words.push(r.words);
        trans.push(crate::features::clip_text(&tr, 300));
        roman.push(crate::features::clip_text(&rm, 300));
    }

    Some(Lyrics { lines, ends, words, trans, roman, synced: true })
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_time_formats() {
        assert_eq!(parse_time("19.773"), Some(19.773));
        assert_eq!(parse_time("3:33.107"), Some(213.107));
        assert_eq!(parse_time("01:02:03.500"), Some(3723.5));
        assert_eq!(parse_time("12.5s"), Some(12.5));
        assert_eq!(parse_time("1500ms"), Some(1.5));
        assert_eq!(parse_time(""), None);
    }

    #[test]
    fn parses_word_synced_ttml_with_spaces_and_metadata() {
        let xml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
            <head><metadata>
                <iTunesMetadata>
                    <translations>
                        <translation xml:lang="zh-Hant"><text for="L1">我們對愛並不陌生</text></translation>
                    </translations>
                    <transliterations>
                        <transliteration><text for="L2">konnichiwa</text></transliteration>
                    </transliterations>
                </iTunesMetadata>
            </metadata></head>
            <body>
                <div>
                    <p begin="19.773" end="23.108" itunes:key="L1">
                        <span begin="19.773" end="20.135">We&apos;re</span> <span begin="20.135" end="20.418">no</span> <span begin="20.418" end="23.108">strangers</span>
                    </p>
                    <p begin="24.000" end="26.500" itunes:key="L2">こんにちは</p>
                </div>
            </body>
        </tt>"#;
        let lyr = parse_ttml(xml).unwrap();
        assert_eq!(lyr.lines.len(), 2);
        assert_eq!(lyr.lines[0].1, "We're no strangers");
        assert_eq!(lyr.words[0].len(), 3);
        assert_eq!(lyr.words[0][0].text, "We're ");
        assert_eq!(lyr.words[0][1].text, "no ");
        assert_eq!(lyr.words[0][2].text, "strangers");
        assert_eq!(lyr.trans[0], "我們對愛並不陌生");
        assert_eq!(lyr.lines[1].1, "こんにちは");
        assert!(lyr.words[1].is_empty());
        assert_eq!(lyr.roman[1], "konnichiwa");
        assert!(lyr.has_word_sync());
    }

    #[test]
    fn parses_amll_inline_translation_and_roman() {
        let xml = r#"<tt><body><div>
            <p begin="00:01.000" end="00:04.000">
                <span begin="00:01.000" end="00:02.000">愛</span><span begin="00:02.000" end="00:04.000">してる</span>
                <span ttm:role="x-translation">我愛你</span>
                <span ttm:role="x-roman">aishiteru</span>
            </p>
        </div></body></tt>"#;
        let lyr = parse_ttml(xml).unwrap();
        assert_eq!(lyr.lines[0].1, "愛してる");
        assert_eq!(lyr.trans[0], "我愛你");
        assert_eq!(lyr.roman[0], "aishiteru");
        assert_eq!(lyr.words[0].len(), 2);
    }

    #[test]
    fn caps_lines_depth_and_field_lengths() {
        let long = "a".repeat(500);
        let deep_open = "<span>".repeat(100);
        let deep_close = "</span>".repeat(100);
        let mut xml = String::from("<tt><body><div>");
        xml.push_str(&format!(
            "<p begin=\"0.0\" end=\"1.0\"><span begin=\"0.0\" end=\"1.0\">{long}</span>{deep_open}deep{deep_close}<span ttm:role=\"x-translation\">{long}</span><span ttm:role=\"x-roman\">{long}</span></p>"
        ));
        for i in 1..6_000 {
            xml.push_str(&format!("<p begin=\"{i}.0\" end=\"{}.0\">L{i}</p>", i + 1));
        }
        xml.push_str("</div></body></tt>");
        let lyr = parse_ttml(&xml).unwrap();
        assert_eq!(lyr.lines.len(), 5_000);
        assert!(lyr.words[0][0].text.chars().count() <= 301);
        assert!(lyr.trans[0].chars().count() <= 301);
        assert!(lyr.roman[0].chars().count() <= 301);
    }
}
