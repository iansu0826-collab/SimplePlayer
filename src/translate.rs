//! 字幕翻譯(Google Cloud Translation v2):英文 / 日文 / 韓文的外部字幕檔 → 繁體中文(zh-TW)。
//!
//! - 只翻譯外部的文字字幕檔(SRT / VTT / ASS / SSA);內嵌字幕 libmpv 無法整條取出
//! - 簡體中文不送 Google:用本機的 OpenCC 轉換(免費、台灣用語,見 subs.rs)
//! - 結果存快取,同一個字幕檔只翻譯一次(Google 依字數計費)
//! - API 金鑰用 Windows DPAPI 加密存放(只有這台電腦的這個使用者解得開),不寫進記錄,
//!   以 HTTP 標頭 X-goog-api-key 傳送(不放在網址裡)
//! - 字幕文字會送到 Google:設定視窗裡有說明

use super::*;

const ENDPOINT: &str = "https://translation.googleapis.com/language/translate/v2";
/// 每次請求最多幾段、幾個字(Google v2 上限 128 段;字數小一點回應比較快)
const BATCH_SEGMENTS: usize = 100;
const BATCH_CHARS: usize = 10_000;
/// 一個字幕檔最多送多少字(避免異常檔案產生大額費用;一部電影的字幕約 3~8 萬字)
const MAX_TOTAL_CHARS: usize = 300_000;
const MAX_RESPONSE: u64 = 10 * 1024 * 1024;

/// 可以翻譯的來源語言(設定裡可勾選)
pub const SOURCE_LANGS: &[(&str, &str)] = &[("en", "英文"), ("ja", "日文"), ("ko", "韓文")];

// ---- API 金鑰(DPAPI 加密) -------------------------------------------------

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    fn run(input: &[u8], protect: bool) -> Option<Vec<u8>> {
        let inp = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            if protect {
                CryptProtectData(&inp, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&inp, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            }
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as _) };
        Some(v)
    }
    pub fn protect(b: &[u8]) -> Option<Vec<u8>> {
        run(b, true)
    }
    pub fn unprotect(b: &[u8]) -> Option<Vec<u8>> {
        run(b, false)
    }
}

#[cfg(not(windows))]
mod dpapi {
    // 其他平台沒有 DPAPI:原樣存放(設定檔權限由使用者資料夾保護)
    pub fn protect(b: &[u8]) -> Option<Vec<u8>> {
        Some(b.to_vec())
    }
    pub fn unprotect(b: &[u8]) -> Option<Vec<u8>> {
        Some(b.to_vec())
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.len() > 16_384 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// 把金鑰加密成設定檔裡存放的字串
pub fn seal_key(key: &str) -> Option<String> {
    dpapi::protect(key.trim().as_bytes()).map(|b| hex(&b))
}
/// 解開設定檔裡的金鑰
pub fn open_key(sealed: &str) -> Option<String> {
    if sealed.is_empty() {
        return None;
    }
    let k = String::from_utf8(dpapi::unprotect(&unhex(sealed)?)?).ok()?;
    valid_key(&k).then_some(k)
}
/// 通用金鑰加密(DPAPI,用於 Better Lyrics API 等第三方金鑰)
pub fn seal_secret(secret: &str) -> Option<String> {
    let s = secret.trim();
    if s.is_empty() || s.len() > 256 || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    dpapi::protect(s.as_bytes()).map(|b| hex(&b))
}
/// 通用金鑰解密
pub fn open_secret(sealed: &str) -> Option<String> {
    if sealed.is_empty() {
        return None;
    }
    let s = String::from_utf8(dpapi::unprotect(&unhex(sealed)?)?).ok()?;
    (!s.is_empty() && !s.chars().any(|c| c.is_control())).then_some(s)
}
/// Google API 金鑰的格式(英數、- 與 _,長度合理);也避免把換行等字元帶進 HTTP 標頭
pub fn valid_key(k: &str) -> bool {
    (20..=100).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 實際使用的 API 位址。測試用的 SP_TRANSLATE_ENDPOINT 只接受本機位址,
/// 避免被環境變數導到別的主機而把金鑰送出去
fn endpoint() -> String {
    if let Ok(e) = std::env::var("SP_TRANSLATE_ENDPOINT") {
        if e.starts_with("http://127.0.0.1:") || e.starts_with("http://localhost:") {
            return e;
        }
    }
    ENDPOINT.to_string()
}

// ---- 字幕解析 / 重組 -----------------------------------------------------

/// 字幕檔拆成「要翻譯的段落」與重組用的資訊
pub struct Parsed {
    lines: Vec<String>,
    /// 每段:(要替換的行範圍或 ASS 行號, 原文)
    segs: Vec<Seg>,
    ass: bool,
}

struct Seg {
    /// SRT / VTT:文字行的起訖(含);ASS:Dialogue 那一行(start == end)
    start: usize,
    end: usize,
    /// ASS:文字開始的位置與保留的開頭樣式標籤(例如 {\an8} 位置)
    ass_pos: usize,
    ass_prefix: String,
    text: String,
    /// 開始時間(秒);讀不出來是 -1
    start_secs: f64,
}

fn is_timing(line: &str) -> bool {
    line.contains("-->")
}

/// 「hh:mm:ss,mmm」「mm:ss.mmm」「h:mm:ss.cc」→ 秒
fn parse_clock(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut secs = 0.0;
    for part in s.split(':') {
        secs = secs * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    Some(secs)
}

/// SRT / VTT 時間行的開始時間
fn timing_start(line: &str) -> f64 {
    line.split("-->").next().and_then(|a| a.split_whitespace().next()).and_then(parse_clock).unwrap_or(-1.0)
}

/// ASS「Dialogue: 0,0:01:02.50,0:01:05.00,...」的開始時間
fn ass_start(line: &str) -> f64 {
    line.split_once(':').and_then(|(_, rest)| rest.split(',').nth(1)).and_then(parse_clock).unwrap_or(-1.0)
}

/// 去掉 ASS 的樣式標籤 {...},\N \n 換成換行,\h 換成空白
fn ass_plain(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ")
}

pub fn parse(text: &str, ass: bool) -> Parsed {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<String> = text.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
    let mut segs = Vec::new();
    if ass {
        for (i, l) in lines.iter().enumerate() {
            if let Some(pos) = subs::ass_text_start(l) {
                let body = &l[pos..];
                // 保留開頭的樣式區塊(位置、淡入等);其餘標籤在翻譯後丟棄
                let prefix = if body.starts_with('{') { body.find('}').map(|e| body[..=e].to_string()).unwrap_or_default() } else { String::new() };
                let plain = ass_plain(body);
                if !plain.trim().is_empty() {
                    segs.push(Seg { start: i, end: i, ass_pos: pos, ass_prefix: prefix, text: plain, start_secs: ass_start(l) });
                }
            }
        }
    } else {
        // SRT / VTT:時間行之後、空行之前的是字幕文字
        let mut i = 0;
        while i < lines.len() {
            if is_timing(&lines[i]) {
                let s = i + 1;
                let mut e = s;
                while e < lines.len() && !lines[e].trim().is_empty() {
                    e += 1;
                }
                if e > s {
                    let t = lines[s..e].join("\n");
                    segs.push(Seg { start: s, end: e - 1, ass_pos: 0, ass_prefix: String::new(), text: t, start_secs: timing_start(&lines[i]) });
                }
                i = e;
            } else {
                i += 1;
            }
        }
    }
    Parsed { lines, segs, ass }
}

impl Parsed {
    pub fn texts(&self) -> Vec<String> {
        self.segs.iter().map(|s| s.text.clone()).collect()
    }

    /// 每段的開始時間(秒,讀不出來是 -1)
    pub fn starts(&self) -> Vec<f64> {
        self.segs.iter().map(|s| s.start_secs).collect()
    }

    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn total_chars(&self) -> usize {
        self.segs.iter().map(|s| s.text.chars().count()).sum()
    }

    /// 用譯文取代原文,回傳新的字幕檔內容(CRLF 換行)
    pub fn rebuild(&self, translated: &[String]) -> String {
        let mut lines: Vec<Option<String>> = self.lines.iter().cloned().map(Some).collect();
        for (seg, tr) in self.segs.iter().zip(translated) {
            let tr = clean_translation(tr);
            if self.ass {
                let l = &self.lines[seg.start];
                // ASS 文字裡的 { } 是樣式標籤:譯文中的大括號換成全形,換行用 \N
                let body = tr.replace('{', "｛").replace('}', "｝").replace('\n', "\\N");
                lines[seg.start] = Some(format!("{}{}{}", &l[..seg.ass_pos], seg.ass_prefix, body));
            } else {
                // SRT / VTT:譯文中的空行會被當成字幕段落結束,「-->」會被當成時間行
                let body: Vec<String> = tr.split('\n').filter(|x| !x.trim().is_empty()).map(|x| x.replace("-->", "→")).collect();
                let body = if body.is_empty() { vec![" ".to_string()] } else { body };
                lines[seg.start] = Some(body.join("\r\n"));
                for l in &mut lines[seg.start + 1..=seg.end] {
                    *l = None;
                }
            }
        }
        lines.into_iter().flatten().collect::<Vec<_>>().join("\r\n")
    }
}

/// 譯文清理:去掉控制字元(保留換行)、限制長度
fn clean_translation(s: &str) -> String {
    let s: String = s.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    features::clip_text(&s, 2000)
}

// ---- Google Cloud Translation --------------------------------------------

/// 呼叫 Google 翻譯一批文字。回傳譯文(數量與輸入相同)
fn google_batch(agent: &ureq::Agent, key: &str, source: &str, q: &[String]) -> Result<Vec<String>, String> {
    // source 空白:讓 Google 自動偵測來源語言(手動翻譯、語言判斷不出來時)
    let body = if source.is_empty() {
        serde_json::json!({ "q": q, "target": "zh-TW", "format": "text" })
    } else {
        serde_json::json!({ "q": q, "source": source, "target": "zh-TW", "format": "text" })
    };
    let mut resp = agent
        .post(&endpoint())
        .header("X-goog-api-key", key)
        .header("Content-Type", "application/json; charset=utf-8")
        .send(body.to_string())
        .map_err(|e| tf!("無法連線到 Google 翻譯:{e}", "Can't connect to Google Translate: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(MAX_RESPONSE).read_to_string().map_err(|e| tf!("讀取回應失敗:{e}", "Reading the response failed: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| tf!("Google 回應格式錯誤(HTTP {status})", "Invalid response from Google (HTTP {status})"))?;
    if status != 200 {
        let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or(t!("未知錯誤", "Unknown error"));
        let hint = match status {
            400 if msg.contains("API key") => t!("(API 金鑰無效)", " (invalid API key)"),
            403 => t!("(金鑰沒有啟用 Cloud Translation API,或額度用完)", " (the key doesn't have Cloud Translation API enabled, or the quota is used up)"),
            429 => t!("(請求太頻繁或超過額度)", " (too many requests or over quota)"),
            _ => "",
        };
        return Err(tf!("Google 翻譯錯誤 HTTP {status}{hint}:{}", "Google Translate error HTTP {status}{hint}: {}", features::clip_text(msg, 200)));
    }
    let arr = v.pointer("/data/translations").and_then(|a| a.as_array()).ok_or(t!("Google 回應沒有譯文", "Google's response has no translation"))?;
    if arr.len() != q.len() {
        return Err(t!("Google 回應的譯文數量不符", "Google returned the wrong number of translations").into());
    }
    // Google 回傳的是純文字,但會把 & < > ' " 轉成 HTML 實體
    Ok(arr.iter().map(|t| unescape_html(t.get("translatedText").and_then(|s| s.as_str()).unwrap_or(""))).collect())
}

fn unescape_html(s: &str) -> String {
    s.replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// 測試金鑰:翻譯一句話
pub fn test_key(key: &str) -> Result<String, String> {
    let r = google_batch(&agent(), key, "en", &["Hello, this is a subtitle translation test.".to_string()])?;
    Ok(r.into_iter().next().unwrap_or_default())
}

/// 批次翻譯多行文字(供歌詞自動翻譯使用)
pub fn translate_lines(lines: &[String], source: &str, key: &str) -> Result<Vec<String>, String> {
    let agent = agent();
    let mut out = Vec::with_capacity(lines.len());
    let mut batch: Vec<String> = Vec::new();
    let mut chars = 0;
    for t in lines {
        let n = t.chars().count();
        if !batch.is_empty() && (batch.len() >= BATCH_SEGMENTS || chars + n > BATCH_CHARS) {
            out.extend(google_batch(&agent, key, source, &batch)?);
            batch.clear();
            chars = 0;
        }
        chars += n;
        batch.push(t.clone());
    }
    if !batch.is_empty() {
        out.extend(google_batch(&agent, key, source, &batch)?);
    }
    Ok(out)
}

/// 翻譯一個字幕檔,寫到快取並回傳路徑(已有快取就直接用)
pub fn translate_file(src: &Path, source: &str, key: &str) -> Result<PathBuf, String> {
    let out = subs::cache_file(src, &format!("gt-{source}-zhTW")).ok_or(t!("無法建立快取", "Can't create the cache"))?;
    if out.is_file() {
        return Ok(out);
    }
    let text = subs::read_sub_text(src).ok_or(t!("無法讀取字幕檔", "Can't read the subtitle file"))?;
    let ass = matches!(src.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("ass" | "ssa"));
    let parsed = parse(&text, ass);
    let total = parsed.total_chars();
    if parsed.segs.is_empty() {
        return Err(t!("字幕檔裡沒有可以翻譯的文字", "The subtitle file has no text to translate").into());
    }
    if total > MAX_TOTAL_CHARS {
        return Err(tf!("字幕文字太多({total} 字),超過單檔上限 {MAX_TOTAL_CHARS} 字", "The subtitles have too much text ({total} characters), over the per-file limit of {MAX_TOTAL_CHARS}"));
    }
    let agent = agent();
    let texts = parsed.texts();
    let mut translated = Vec::with_capacity(texts.len());
    let mut batch: Vec<String> = Vec::new();
    let mut chars = 0;
    for t in texts {
        let n = t.chars().count();
        if !batch.is_empty() && (batch.len() >= BATCH_SEGMENTS || chars + n > BATCH_CHARS) {
            translated.extend(google_batch(&agent, key, source, &batch)?);
            batch.clear();
            chars = 0;
        }
        chars += n;
        batch.push(t);
    }
    if !batch.is_empty() {
        translated.extend(google_batch(&agent, key, source, &batch)?);
    }
    let result = parsed.rebuild(&translated);
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(result.as_bytes());
    let tmp = out.with_extension("tmp");
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_start_times() {
        let srt = "1\r\n00:01:02,500 --> 00:01:04,000\r\nHi\r\n\r\n2\r\n01:00:00.250 --> 01:00:01.000\r\nBye\r\n";
        assert_eq!(parse(srt, false).starts(), vec![62.5, 3600.25]);
        let ass = "[Events]\nDialogue: 0,0:00:05.50,0:00:07.00,Default,,0,0,0,,Hello\n";
        assert_eq!(parse(ass, true).starts(), vec![5.5]);
    }

    #[test]
    fn srt_round_trip_keeps_structure() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\nHello\r\nworld\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nBye\r\n";
        let p = parse(srt, false);
        assert_eq!(p.texts(), vec!["Hello\nworld", "Bye"]);
        let out = p.rebuild(&["你好\n世界".into(), "再見\n\n-->x".into()]);
        assert!(out.contains("00:00:01,000 --> 00:00:02,000\r\n你好\r\n世界\r\n\r\n2"));
        assert!(out.contains("00:00:03,000 --> 00:00:04,000\r\n再見\r\n→x")); // 空行與 --> 已處理
    }

    #[test]
    fn ass_keeps_styles_and_position_tag() {
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\an8\\fad(100,100)}Hello{\\i1}there\\Nfriend";
        let p = parse(ass, true);
        assert_eq!(p.texts(), vec!["Hellothere\nfriend"]);
        let out = p.rebuild(&["你好{朋友}\n再見".into()]);
        assert!(out.contains("Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\an8\\fad(100,100)}你好｛朋友｝\\N再見"));
        assert!(out.starts_with("[Events]"));
    }

    #[test]
    fn key_format_and_hex() {
        assert!(valid_key("AIzaSyA-1234567890abcdefghijklmnop_xyz"));
        assert!(!valid_key("short"));
        assert!(!valid_key("AIzaSyA-1234567890abcdef\r\nX-Evil: 1"));
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])).unwrap(), vec![0, 1, 254, 255]);
        assert!(unhex("zz").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_round_trip() {
        let k = "AIzaSyA-1234567890abcdefghijklmnop_xyz";
        let sealed = seal_key(k).unwrap();
        assert!(!sealed.contains("AIza")); // 設定檔裡看不到明文
        assert_eq!(open_key(&sealed).unwrap(), k);
    }

    #[test]
    fn endpoint_override_only_local() {
        std::env::set_var("SP_TRANSLATE_ENDPOINT", "https://evil.example/v2");
        assert_eq!(endpoint(), ENDPOINT);
        std::env::set_var("SP_TRANSLATE_ENDPOINT", "http://127.0.0.1:18095/v2");
        assert_eq!(endpoint(), "http://127.0.0.1:18095/v2");
        std::env::remove_var("SP_TRANSLATE_ENDPOINT");
    }
}
