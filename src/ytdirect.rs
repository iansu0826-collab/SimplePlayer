//! 預先解析好的 YouTube 影片(yt-dlp -J 的結果)直接組成 mpv 的 `edl://` 串流清單。
//!
//! 一般開 YouTube 網址時,mpv 的 ytdl hook 要先執行 yt-dlp。即使帶上預先解析的結果
//! (`--load-info-json`),光是 yt-dlp 啟動、讀檔、選格式就要約 1.3 秒(實測)。
//! 這裡照 ytdl hook 的做法自己組出串流網址,開啟時完全不必執行 yt-dlp。
//!
//! 只處理一般的 http(s) 串流(YouTube 的 DASH 影像 + 聲音分開的格式,或單一檔案);
//! 直播、分段格式(HLS / DASH manifest)等其他情況回傳 None,照舊交給 ytdl hook。

use crate::features::mpv_escape;
use serde_json::Value;

/// 組好的開啟方式
#[derive(Debug, Clone, PartialEq)]
pub struct Direct {
    /// 交給 loadfile 的網址(`edl://…` 或單一串流網址)
    pub url: String,
    /// loadfile 的 per-file 選項(已跳脫,用逗號接起來即可)
    pub opts: Vec<String>,
    /// 開檔後要加入的字幕軌(和 ytdl hook 一樣的 edl 格式)
    pub subs: Vec<SubTrack>,
    /// 章節(ffmetadata 格式);沒有章節是 None
    pub chapters: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubTrack {
    pub url: String,
    pub title: String,
    pub lang: String,
}

/// YouTube 串流的請求大小(和 ytdl hook 相同:避免 googlevideo 對大範圍請求限速)
pub(crate) const REQUEST_SIZE: &str = "10485760";

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0)
}

/// 只接受 https 的單一串流(不是分段格式)
fn plain_stream(fmt: &Value) -> bool {
    let proto = s(fmt, "protocol");
    let url = s(fmt, "url");
    matches!(proto, "https" | "http") && url.starts_with("https://") && fmt.get("fragments").is_none() && !url.contains(char::is_whitespace)
}

fn is_video(fmt: &Value) -> bool {
    !matches!(s(fmt, "vcodec"), "" | "none")
}

fn is_audio(fmt: &Value) -> bool {
    !matches!(s(fmt, "acodec"), "" | "none")
}

/// 一條 edl 串流:`!new_stream;!no_clip;!no_chapters;!delay_open,…;!track_meta,…;%長度%網址,length=秒`
fn edl_stream(fmt: &Value, video: bool, default: bool, duration: Option<f64>) -> String {
    let open = if video {
        let mut o = format!("!delay_open,media_type=video,codec={}", mpv_escape(s(fmt, "vcodec")));
        if let (Some(w), Some(h)) = (f(fmt, "width"), f(fmt, "height")) {
            o += &format!(",w={},h={}", w as i64, h as i64);
        }
        if let Some(fps) = f(fmt, "fps") {
            o += &format!(",fps={}", fps.round() as i64);
        }
        o
    } else {
        let mut o = format!("!delay_open,media_type=audio,codec={}", mpv_escape(s(fmt, "acodec")));
        if let Some(sr) = f(fmt, "asr") {
            o += &format!(",samplerate={}", sr as i64);
        }
        o
    };
    let rate = if video { f(fmt, "tbr").or(f(fmt, "vbr")) } else { f(fmt, "abr").or(f(fmt, "tbr")) };
    let mut meta = format!("!track_meta,title={}", mpv_escape(s(fmt, "format")));
    let lang = s(fmt, "language");
    if !lang.is_empty() && lang.len() <= 32 {
        meta += &format!(",lang={}", mpv_escape(lang));
    }
    if let Some(r) = rate {
        meta += &format!(",byterate={}", (r * 125.0).round() as i64);
    }
    if default {
        meta += ",flags=default";
    }
    let mut url = s(fmt, "url").to_string();
    // 測試用:讓聲音的網址失效(YouTube 回 403),檢查「沒有聲音」的偵測與重新連線
    if !video && std::env::var_os("SP_DEBUG_BREAK_AUDIO").is_some() {
        url = url.replacen("expire=", "expire=1&old_expire=", 1);
    }
    let mut seg = mpv_escape(&url);
    if let Some(d) = duration {
        seg += &format!(",length={d}");
    }
    format!("!new_stream;!no_clip;!no_chapters;{open};{meta};{seg}")
}

/// 語言相同的音軌(配音)。DRC(動態範圍壓縮版)不列入
fn audio_key(fmt: &Value) -> Option<String> {
    let note = format!("{} {}", s(fmt, "format_note"), s(fmt, "format_id")).to_ascii_lowercase();
    if note.contains("drc") || !plain_stream(fmt) || is_video(fmt) || !is_audio(fmt) {
        return None;
    }
    Some(s(fmt, "language").to_string())
}

/// 章節 → ffmetadata(mpv 的 chapters-file 可以讀)
fn chapters_ffmetadata(v: &Value) -> Option<String> {
    let list = v.get("chapters")?.as_array()?;
    let mut out = String::from(";FFMETADATA1\n");
    let mut n = 0;
    for c in list.iter().take(500) {
        let (Some(start), end) = (c.get("start_time").and_then(Value::as_f64), c.get("end_time").and_then(Value::as_f64)) else { continue };
        if !start.is_finite() || start < 0.0 {
            continue;
        }
        let end = end.filter(|e| e.is_finite() && *e > start).unwrap_or(start + 0.001);
        // ffmetadata 的特殊字元(= ; # \ 換行)要跳脫
        let title: String = s(c, "title").chars().filter(|ch| !ch.is_control()).take(200).collect();
        let mut esc = String::new();
        for ch in title.chars() {
            if matches!(ch, '=' | ';' | '#' | '\\') {
                esc.push('\\');
            }
            esc.push(ch);
        }
        out += &format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n", (start * 1000.0).round() as i64, (end * 1000.0).round() as i64, esc);
        n += 1;
    }
    (n >= 2).then_some(out)
}

fn sub_codec(ext: &str) -> Option<&'static str> {
    match ext {
        "srt" => Some("subrip"),
        "vtt" => Some("webvtt"),
        "ass" | "ssa" => Some("ass"),
        _ => None,
    }
}

/// 歌曲資訊(和 ytdl hook 一樣放進 mpv 的 metadata):`!global_tags,title=…,artist=…;`。沒有資訊時空字串
fn global_tags(v: &Value) -> String {
    let clean = |t: &str| -> String { t.chars().filter(|c| !c.is_control()).take(300).collect::<String>().trim().to_string() };
    let artists = v.get("artists").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(10).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let artist = [s(v, "artist"), artists.as_str(), s(v, "creator")].into_iter().map(clean).find(|a| !a.is_empty()).unwrap_or_default();
    let uploader = [s(v, "uploader"), s(v, "channel")].into_iter().map(clean).find(|a| !a.is_empty()).unwrap_or_default();
    let tags: Vec<String> = [("title", clean(s(v, "title"))), ("artist", artist), ("album", clean(s(v, "album"))), ("uploader", uploader)]
        .into_iter()
        .filter(|(_, val)| !val.is_empty())
        .map(|(k, val)| format!("{k}={}", mpv_escape(&val)))
        .collect();
    if tags.is_empty() {
        String::new()
    } else {
        format!("!global_tags,{};", tags.join(","))
    }
}

/// yt-dlp -J 的結果 → 開啟方式。無法直接開(直播、分段格式等)回傳 None。
pub fn build(json: &[u8]) -> Option<Direct> {
    let v: Value = serde_json::from_slice(json).ok()?;
    if v.get("is_live").and_then(Value::as_bool).unwrap_or(false) || s(&v, "live_status") == "is_live" || s(&v, "live_status") == "is_upcoming" {
        return None;
    }
    let duration = f(&v, "duration");
    let requested: Vec<&Value> = v.get("requested_formats").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let (url, ua_src) = if requested.is_empty() {
        // 單一格式(影像聲音在同一個檔、或只有聲音)
        if !plain_stream(&v) {
            return None;
        }
        // 也包成 edl://:ytdl hook 不處理 edl 網址(不能用 per-file 的 ytdl=no,見下方)
        let mut seg = mpv_escape(s(&v, "url"));
        if let Some(d) = duration {
            seg += &format!(",length={d}");
        }
        (format!("edl://{}{seg}", global_tags(&v)), &v)
    } else {
        if requested.len() > 2 || !requested.iter().all(|fmt| plain_stream(fmt)) {
            return None;
        }
        let video = requested.iter().copied().find(|fmt| is_video(fmt));
        let audio = requested.iter().copied().find(|fmt| !is_video(fmt) && is_audio(fmt));
        let mut parts = Vec::new();
        if let Some(vf) = video {
            parts.push(edl_stream(vf, true, true, duration));
        }
        if let Some(af) = audio {
            parts.push(edl_stream(af, false, true, duration));
            // 其他語言的配音:每種語言一條,用和選中的音軌相同的格式(副檔名)中位元率最高的
            let chosen = audio_key(af);
            let mut best: Vec<(String, &Value)> = Vec::new();
            for fmt in v.get("formats").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
                let Some(lang) = audio_key(fmt) else { continue };
                if lang.is_empty() || Some(&lang) == chosen.as_ref() || s(fmt, "ext") != s(af, "ext") {
                    continue;
                }
                let rate = f(fmt, "abr").unwrap_or(0.0);
                match best.iter_mut().find(|(l, _)| *l == lang) {
                    Some((_, b)) if f(b, "abr").unwrap_or(0.0) >= rate => {}
                    Some(slot) => slot.1 = fmt,
                    None => best.push((lang, fmt)),
                }
            }
            for (_, fmt) in best.iter().take(40) {
                parts.push(edl_stream(fmt, false, false, duration));
            }
        }
        if parts.is_empty() {
            return None;
        }
        (format!("edl://{}{}", global_tags(&v), parts.join(";")), video.or(audio)?)
    };
    // 不設 per-file 的 ytdl=no:mpv 會因此卸載 ytdl hook,這部播完才重新載入;
    // 剛好接著用 yt-dlp 開下一部時 hook 還沒載入,網址會被當成一般檔案開而失敗(實測)。
    // edl:// 網址 ytdl hook 本來就不處理
    let mut opts = vec![
        format!("curl-max-request-size={REQUEST_SIZE}"),
        format!("stream-lavf-o={}", mpv_escape(&crate::features::lavf_opts(&[("request_size", REQUEST_SIZE)]))),
    ];
    let title = s(&v, "title");
    if !title.is_empty() {
        let t: String = title.chars().filter(|c| !c.is_control()).take(300).collect();
        opts.push(format!("force-media-title={}", mpv_escape(&t)));
    }
    let ua = ua_src.get("http_headers").map(|h| s(h, "User-Agent")).unwrap_or("");
    if !ua.is_empty() && ua.len() < 512 && !ua.contains(char::is_control) {
        opts.push(format!("user-agent={}", mpv_escape(ua)));
    }
    let mut subs = Vec::new();
    if let Some(map) = v.get("requested_subtitles").and_then(Value::as_object) {
        for (lang, sub) in map.iter().take(40) {
            let u = s(sub, "url");
            let Some(codec) = sub_codec(s(sub, "ext")) else { continue };
            if !u.starts_with("https://") || u.contains(char::is_whitespace) || lang.len() > 32 {
                continue;
            }
            let name = s(sub, "name");
            subs.push(SubTrack {
                url: format!("edl://!no_clip;!delay_open,media_type=sub,codec={codec};{}", mpv_escape(u)),
                title: if name.is_empty() { lang.clone() } else { name.chars().take(100).collect() },
                lang: lang.clone(),
            });
        }
    }
    Some(Direct { url, opts, subs, chapters: chapters_ffmetadata(&v) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> serde_json::Value {
        serde_json::json!({
            "id": "abcdefghijk", "title": "Test, video", "duration": 68,
            "requested_formats": [
                {"format_id": "399", "format": "399 - 1920x1080 (1080p)", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?a=1",
                 "vcodec": "av01.0.08M.08", "acodec": "none", "width": 1920, "height": 1080, "fps": 24, "tbr": 762, "ext": "mp4",
                 "http_headers": {"User-Agent": "Mozilla/5.0 Test"}},
                {"format_id": "251-20", "format": "251-20 - audio only (English original)", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?b=2",
                 "vcodec": "none", "acodec": "opus", "asr": 48000, "abr": 137, "ext": "webm", "language": "en"}
            ],
            "formats": [
                {"format_id": "251-19", "format": "251-19 - audio only (Russian)", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?c=3", "vcodec": "none", "acodec": "opus", "abr": 134, "ext": "webm", "language": "ru"},
                {"format_id": "250-19", "format": "250-19 - audio only (Russian, low)", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?d=4", "vcodec": "none", "acodec": "opus", "abr": 70, "ext": "webm", "language": "ru"},
                {"format_id": "251-drc", "format": "251-drc", "format_note": "DRC", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?e=5", "vcodec": "none", "acodec": "opus", "abr": 140, "ext": "webm", "language": "de"},
                {"format_id": "140-18", "format": "140-18 (Italian)", "protocol": "https", "url": "https://rr1.googlevideo.com/videoplayback?f=6", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129, "ext": "m4a", "language": "it"}
            ],
            "requested_subtitles": {
                "en": {"ext": "srt", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en&fmt=srt", "name": "English"},
                "xx": {"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=xx", "name": "skip"}
            },
            "chapters": [
                {"start_time": 0.0, "end_time": 30.5, "title": "Intro; a=b"},
                {"start_time": 30.5, "end_time": 68.0, "title": "Main"}
            ]
        })
    }

    #[test]
    fn builds_edl_with_dubbed_audio_and_subtitles() {
        let d = build(sample().to_string().as_bytes()).unwrap();
        assert!(d.url.starts_with("edl://!global_tags,title=%11%Test, video;!new_stream;!no_clip;!no_chapters;!delay_open,media_type=video,codec=%13%av01.0.08M.08,w=1920,h=1080,fps=24;"));
        let u = "https://rr1.googlevideo.com/videoplayback?a=1";
        assert!(d.url.contains(&format!(";!track_meta,title=%23%399 - 1920x1080 (1080p),byterate=95250,flags=default;%{}%{u},length=68;", u.len())), "{}", d.url);
        // 選中的音軌(預設)+ 俄語配音一條(最高位元率);DRC、不同格式的義大利語不列入
        assert_eq!(d.url.matches("media_type=audio").count(), 2);
        assert!(d.url.contains("lang=%2%ru"));
        assert!(d.url.contains("videoplayback?c=3"));
        assert!(!d.url.contains("videoplayback?d=4") && !d.url.contains("videoplayback?e=5") && !d.url.contains("videoplayback?f=6"));
        assert!(d.opts.contains(&"force-media-title=%11%Test, video".to_string()));
        assert!(d.opts.contains(&"user-agent=%16%Mozilla/5.0 Test".to_string()));
        assert!(d.opts.iter().any(|o| o.starts_with("stream-lavf-o=") && o.contains("reconnect=1") && o.contains("request_size=10485760")));
        assert!(!d.opts.iter().any(|o| o.starts_with("ytdl")));
        // 字幕:和 ytdl hook 相同的格式(字幕功能靠它辨認 YouTube 字幕)
        assert_eq!(d.subs.len(), 1);
        assert_eq!(crate::subs::yt_sub_url(&d.subs[0].url).as_deref(), Some("https://www.youtube.com/api/timedtext?v=abc&lang=en&fmt=srt"));
        let ch = d.chapters.unwrap();
        assert!(ch.contains("START=30500\nEND=68000\ntitle=Main"));
        assert!(ch.contains("title=Intro\\; a\\=b"));
    }

    #[test]
    fn unsupported_results_fall_back_to_ytdl_hook() {
        let mut live = sample();
        live["is_live"] = serde_json::json!(true);
        assert_eq!(build(live.to_string().as_bytes()), None);
        let mut hls = sample();
        hls["requested_formats"][0]["protocol"] = serde_json::json!("m3u8_native");
        assert_eq!(build(hls.to_string().as_bytes()), None);
        assert_eq!(build(b"not json"), None);
        // 單一格式(只有聲音):直接用串流網址
        let single = serde_json::json!({"title": "a", "protocol": "https", "url": "https://rr1.googlevideo.com/x", "vcodec": "none", "acodec": "opus"});
        assert_eq!(build(single.to_string().as_bytes()).unwrap().url, "edl://!global_tags,title=%1%a;%29%https://rr1.googlevideo.com/x");
        // YouTube Music 的歌曲:演出者 / 專輯 / 上傳者進 metadata
        let song = serde_json::json!({"title": "Song", "track": "Song", "artists": ["A", "B"], "album": "Al
bum", "uploader": "A - Topic", "protocol": "https", "url": "https://rr1.googlevideo.com/x", "vcodec": "none", "acodec": "opus"});
        assert!(build(song.to_string().as_bytes()).unwrap().url.starts_with("edl://!global_tags,title=%4%Song,artist=%4%A, B,album=%5%Album,uploader=%9%A - Topic;"));
    }
}
