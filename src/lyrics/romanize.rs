//! 歌詞羅馬拼音(離線內建,免網路、免外部依賴)與歌詞翻譯:
//! - 韓文諺文(Hangul):完整支援修正羅馬字表記法(Revised Romanization of Korean)
//! - 日文假名(平假名 / 片假名):完整支援平文式羅馬字(Hepburn),含拗音、促音(っ/ッ)、長音(ー)
//! - 歌詞自動翻譯:優先使用本機語言模型或 Google Cloud Translation;未設定時可用公開翻譯介面

use std::time::Duration;

// ---- 韓文羅馬拼音(Revised Romanization) -------------------------------------

const KO_INITIAL: [&str; 19] = [
    "g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p", "h",
];
const KO_MEDIAL: [&str; 21] = [
    "a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we", "wi", "yu", "eu", "ui", "i",
];
const KO_FINAL: [&str; 28] = [
    "", "k", "k", "k", "n", "n", "n", "t", "l", "l", "l", "l", "l", "l", "l", "l", "m", "p", "p", "t", "t", "ng", "t", "t", "k", "t", "p", "t",
];
// 連音規則:前一個音節有收音且下一個音節以 ㅇ(空聲母)開頭時,收音唸作聲母
const KO_LIAISON: [&str; 28] = [
    "", "g", "kk", "ks", "n", "nj", "nh", "d", "r", "lg", "lm", "lb", "ls", "lt", "lp", "lh", "m", "b", "bs", "s", "ss", "ng", "j", "ch", "k", "t", "p", "h",
];

fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7A3)
}

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3041..=0x3096 | 0x30A1..=0x30FA | 0x30FC)
}

/// 這一行歌詞是否適合自動產生羅馬拼音(含日文假名或韓文諺文)
pub fn needs_romanize(s: &str) -> bool {
    s.chars().any(|c| is_hangul(c) || is_kana(c))
}

/// 平假名統一轉成片假名以便查表(U+3041..=U+3096 → U+30A1..=U+30F6)
fn to_katakana(c: char) -> char {
    let u = c as u32;
    if (0x3041..=0x3096).contains(&u) {
        char::from_u32(u + 0x60).unwrap_or(c)
    } else {
        c
    }
}

fn kana_digraph(a: char, b: char) -> Option<&'static str> {
    Some(match (a, b) {
        ('キ', 'ャ') => "kya", ('キ', 'ュ') => "kyu", ('キ', 'ョ') => "kyo",
        ('シ', 'ャ') => "sha", ('シ', 'ュ') => "shu", ('シ', 'ョ') => "sho", ('シ', 'ェ') => "she",
        ('チ', 'ャ') => "cha", ('チ', 'ュ') => "chu", ('チ', 'ョ') => "cho", ('チ', 'ェ') => "che",
        ('ニ', 'ャ') => "nya", ('ニ', 'ュ') => "nyu", ('ニ', 'ョ') => "nyo",
        ('ヒ', 'ャ') => "hya", ('ヒ', 'ュ') => "hyu", ('ヒ', 'ョ') => "hyo",
        ('ミ', 'ャ') => "mya", ('ミ', 'ュ') => "myu", ('ミ', 'ョ') => "myo",
        ('リ', 'ャ') => "rya", ('リ', 'ュ') => "ryu", ('リ', 'ョ') => "ryo",
        ('ギ', 'ャ') => "gya", ('ギ', 'ュ') => "gyu", ('ギ', 'ョ') => "gyo",
        ('ジ', 'ャ') => "ja",  ('ジ', 'ュ') => "ju",  ('ジ', 'ョ') => "jo",  ('ジ', 'ェ') => "je",
        ('ビ', 'ャ') => "bya", ('ビ', 'ュ') => "byu", ('ビ', 'ョ') => "byo",
        ('ピ', 'ャ') => "pya", ('ピ', 'ュ') => "pyu", ('ピ', 'ョ') => "pyo",
        ('フ', 'ァ') => "fa",  ('フ', 'ィ') => "fi",  ('フ', 'ェ') => "fe",  ('フ', 'ォ') => "fo",
        ('テ', 'ィ') => "ti",  ('デ', 'ィ') => "di",  ('ト', 'ゥ') => "tu",  ('ド', 'ゥ') => "du",
        ('ウ', 'ィ') => "wi",  ('ウ', 'ェ') => "we",  ('ウ', 'ォ') => "wo",
        ('ヴ', 'ァ') => "va",  ('ヴ', 'ィ') => "vi",  ('ヴ', 'ェ') => "ve",  ('ヴ', 'ォ') => "vo",
        _ => return None,
    })
}

fn kana_single(c: char) -> Option<&'static str> {
    Some(match c {
        'ア' => "a",  'イ' => "i",   'ウ' => "u",   'エ' => "e",  'オ' => "o",
        'カ' => "ka", 'キ' => "ki",  'ク' => "ku",  'ケ' => "ke", 'コ' => "ko",
        'サ' => "sa", 'シ' => "shi", 'ス' => "su",  'セ' => "se", 'ソ' => "so",
        'タ' => "ta", 'チ' => "chi", 'ツ' => "tsu", 'テ' => "te", 'ト' => "to",
        'ナ' => "na", 'ニ' => "ni",  'ヌ' => "nu",  'ネ' => "ne", 'ノ' => "no",
        'ハ' => "ha", 'ヒ' => "hi",  'フ' => "fu",  'ヘ' => "he", 'ホ' => "ho",
        'マ' => "ma", 'ミ' => "mi",  'ム' => "mu",  'メ' => "me", 'モ' => "mo",
        'ヤ' => "ya", 'ユ' => "yu",  'ヨ' => "yo",
        'ラ' => "ra", 'リ' => "ri",  'ル' => "ru",  'レ' => "re", 'ロ' => "ro",
        'ワ' => "wa", 'ヲ' => "wo",  'ン' => "n",
        'ガ' => "ga", 'ギ' => "gi",  'グ' => "gu",  'ゲ' => "ge", 'ゴ' => "go",
        'ザ' => "za", 'ジ' => "ji",  'ズ' => "zu",  'ゼ' => "ze", 'ゾ' => "zo",
        'ダ' => "da", 'ヂ' => "ji",  'ヅ' => "zu",  'デ' => "de", 'ド' => "do",
        'バ' => "ba", 'ビ' => "bi",  'ブ' => "bu",  'ベ' => "be", 'ボ' => "bo",
        'パ' => "pa", 'ピ' => "pi",  'プ' => "pu",  'ペ' => "pe", 'ポ' => "po",
        'ヴ' => "vu",
        'ァ' => "a",  'ィ' => "i",   'ゥ' => "u",   'ェ' => "e",  'ォ' => "o",
        'ャ' => "ya", 'ュ' => "yu",  'ョ' => "yo",
        _ => return None,
    })
}

/// 將單行歌詞轉成羅馬拼音(沒有日文假名或韓文諺文時回傳空字串)
pub fn romanize_line(s: &str) -> String {
    if !needs_romanize(s) {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() * 2);
    let mut i = 0;
    let mut geminate = false;
    while i < chars.len() {
        let c = chars[i];
        // 韓文諺文音節
        if is_hangul(c) {
            let code = (c as u32) - 0xAC00;
            let ini = (code / 588) as usize;
            let med = ((code % 588) / 28) as usize;
            let fin = (code % 28) as usize;
            out.push_str(KO_INITIAL[ini]);
            out.push_str(KO_MEDIAL[med]);
            if fin != 0 {
                let next_empty_ini = chars
                    .get(i + 1)
                    .copied()
                    .filter(|&nc| is_hangul(nc))
                    .map(|nc| ((nc as u32 - 0xAC00) / 588) == 11)
                    .unwrap_or(false);
                if next_empty_ini {
                    out.push_str(KO_LIAISON[fin]);
                } else {
                    out.push_str(KO_FINAL[fin]);
                }
            }
            i += 1;
            continue;
        }
        // 日文假名
        let k = to_katakana(c);
        if k == 'ッ' {
            geminate = true;
            i += 1;
            continue;
        }
        if k == 'ー' {
            if let Some(v) = out.chars().last().filter(|ch| matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o')) {
                out.push(v);
            }
            i += 1;
            continue;
        }
        let rom = if let Some(&next) = chars.get(i + 1) {
            if let Some(d) = kana_digraph(k, to_katakana(next)) {
                i += 2;
                Some(d)
            } else {
                i += 1;
                kana_single(k)
            }
        } else {
            i += 1;
            kana_single(k)
        };
        if let Some(r) = rom {
            if geminate {
                geminate = false;
                if let Some(first) = r.chars().next().filter(|ch| ch.is_ascii_alphabetic() && !matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o')) {
                    out.push(if first == 'c' { 't' } else { first });
                }
            }
            // 「ん」後接母音或 y 時加撇號避免歧義(如 shin'ai)
            if r == "n" {
                out.push('n');
                if let Some(&nc) = chars.get(i) {
                    if let Some(nr) = kana_single(to_katakana(nc)) {
                        if nr.starts_with(['a', 'i', 'u', 'e', 'o', 'y']) {
                            out.push('\'');
                        }
                    }
                }
            } else {
                out.push_str(r);
            }
        } else {
            geminate = false;
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// 偵測整首歌詞是否需要自動翻譯(英文 / 日文 / 韓文 → Some("en"|"ja"|"ko"),中文 → None)
pub fn detect_foreign_lang(lines: &[(f64, String)]) -> Option<&'static str> {
    let sample: String = lines.iter().map(|(_, s)| s.as_str()).filter(|s| !s.trim().is_empty()).take(40).collect::<Vec<_>>().join("\n");
    if sample.trim().is_empty() {
        return None;
    }
    match crate::subs::detect_lang(&sample) {
        "ja" => Some("ja"),
        "ko" => Some("ko"),
        "en" => Some("en"),
        _ => None,
    }
}

/// 歌詞翻譯後端設定
#[derive(Clone, Debug)]
pub enum LyricsTranslator {
    Local { cpu_only: bool },
    GoogleCloud { api_key: String },
    GoogleFree,
}

/// 翻譯多行歌詞成繁體中文(空行保持空字串;與輸入長度一致)
pub fn translate_lyrics(lines: &[String], lang: &str, backend: &LyricsTranslator) -> Result<Vec<String>, String> {
    let mut non_empty_idx = Vec::new();
    let mut non_empty_txt = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if !t.is_empty() && t != "…" {
            non_empty_idx.push(i);
            non_empty_txt.push(t.to_string());
        }
    }
    if non_empty_txt.is_empty() {
        return Ok(vec![String::new(); lines.len()]);
    }
    let translated = match backend {
        LyricsTranslator::Local { cpu_only } => crate::localtr::translate_lyrics_lines(&non_empty_txt, lang, *cpu_only)?,
        LyricsTranslator::GoogleCloud { api_key } => crate::translate::translate_lines(&non_empty_txt, lang, api_key)?,
        LyricsTranslator::GoogleFree => google_free_translate(&non_empty_txt, lang)?,
    };
    let mut out = vec![String::new(); lines.len()];
    for (idx, tr) in non_empty_idx.into_iter().zip(translated) {
        if tr.trim() != lines[idx].trim() {
            out[idx] = tr;
        }
    }
    Ok(out)
}

/// 依行數與字元上限分批,避免百分比編碼後(特別是中日韓文字)超過網址長度限制
fn chunk_lines(lines: &[String]) -> Vec<&[String]> {
    const MAX_LINES: usize = 25;
    const MAX_CHARS: usize = 400;
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let mut end = start;
        let mut chars = 0usize;
        while end < lines.len() && end - start < MAX_LINES {
            let len = lines[end].chars().count() + usize::from(end > start);
            if end > start && chars + len > MAX_CHARS {
                break;
            }
            chars += len;
            end += 1;
        }
        chunks.push(&lines[start..end]);
        start = end;
    }
    chunks
}

/// 使用公開翻譯介面(與 Better Lyrics 相同的 translate.googleapis.com/translate_a/single 端點)批次翻譯歌詞
fn google_free_translate(lines: &[String], lang: &str) -> Result<Vec<String>, String> {
    let agent = crate::util::agent(Duration::from_secs(20));
    let sl = if lang.is_empty() { "auto" } else { lang };
    let mut out = Vec::with_capacity(lines.len());
    for chunk in chunk_lines(lines) {
        let joined = chunk.join("\n");
        let mut resp = agent
            .get("https://translate.googleapis.com/translate_a/single")
            .query("client", "gtx")
            .query("sl", sl)
            .query("tl", "zh-TW")
            .query("dt", "t")
            .query("q", &joined)
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
            .call()
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        let body = resp.body_mut().with_config().limit(2 << 20).read_to_string().map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let mut full = String::new();
        if let Some(segs) = v.get(0).and_then(|x| x.as_array()) {
            for seg in segs {
                if let Some(part) = seg.get(0).and_then(|s| s.as_str()) {
                    full.push_str(part);
                }
            }
        }
        let parts: Vec<String> = full.split('\n').map(|s| s.trim().to_string()).collect();
        if parts.len() == chunk.len() {
            out.extend(parts);
        } else {
            for i in 0..chunk.len() {
                out.push(parts.get(i).cloned().unwrap_or_default());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn romanizes_japanese_kana() {
        assert_eq!(romanize_line("こんにちは"), "konnichiha");
        assert_eq!(romanize_line("ありがとう"), "arigatou");
        assert_eq!(romanize_line("ちょっとまって"), "chottomatte");
        assert_eq!(romanize_line("ラーメン"), "raamen");
        assert_eq!(romanize_line("しゃしゅしょ"), "shashusho");
        assert_eq!(romanize_line("しんあい"), "shin'ai");
    }

    #[test]
    fn romanizes_korean_hangul() {
        assert_eq!(romanize_line("사랑해"), "saranghae");
        assert_eq!(romanize_line("안녕하세요"), "annyeonghaseyo");
        assert_eq!(romanize_line("한국어"), "hangugeo");
    }

    #[test]
    fn skips_latin_and_chinese() {
        assert_eq!(romanize_line("Never gonna give you up"), "");
        assert_eq!(romanize_line("塞納河畔 左岸的咖啡"), "");
    }

    #[test]
    fn chunks_by_line_and_char_budget() {
        let short: Vec<String> = (0..30).map(|_| "abc".into()).collect();
        let c = chunk_lines(&short);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].len(), c[1].len()), (25, 5));

        let long: Vec<String> = (0..5).map(|_| "あ".repeat(250)).collect();
        let c = chunk_lines(&long);
        assert_eq!(c.len(), 5);

        let huge = vec!["あ".repeat(500), "い".into()];
        let c = chunk_lines(&huge);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].len(), c[1].len()), (1, 1));
    }
}
