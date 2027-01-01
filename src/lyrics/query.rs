//! 線上歌詞的查詢條件:由歌曲資訊 / 影片標題 / 檔名整理出歌名、演出者、專輯與長度。

use crate::audioview::Meta;
use std::path::Path;

/// 查詢條件
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 秒;0 = 不知道(網路電台)
    pub dur: f64,
    /// YouTube / YouTube Music 影片 ID(用於 Unison 等來源;沒有時為空字串)
    pub video_id: String,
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

/// 影片標題裡和歌名無關的字(括號內含這些字的整段拿掉;標題結尾的這些字也拿掉)
const NOISE: &[&str] = &[
    "official", "video", "mv", "m/v", "audio", "lyric", "visualizer", "remaster", "4k", "hd", "hq", "1080p", "720p", "music video", "官方", "歌詞", "字幕", "中字", "完整版", "高音質", "高畫質", "高画質", "公式", "ミュージックビデオ", "뮤직비디오", "動態",
];

fn is_noise(s: &str) -> bool {
    let l = s.to_lowercase();
    NOISE.iter().any(|k| {
        // 英文字要整個字相符(避免 "Videotape"、"Hdmi" 之類)
        if k.is_ascii() {
            l.split(|c: char| !(c.is_alphanumeric() || c == '/')).any(|w| w == *k || (*k == "lyric" && w == "lyrics") || (*k == "remaster" && w == "remastered") || (*k == "video" && w == "videos"))
                || (k.contains(' ') && l.contains(k))
        } else {
            l.contains(k)
        }
    })
}

/// 成對的括號:(開, 關)
const BRACKETS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('【', '】'), ('（', '）'), ('「', '」'), ('『', '』'), ('〔', '〕')];

/// 標題裡的括號段落:(開始位置, 結束位置(含關括號), 內容)
fn bracket_groups(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if let Some(&(_, close)) = BRACKETS.iter().find(|(o, _)| *o == c) {
            if let Some(j) = s[i + c.len_utf8()..].find(close) {
                let inner_start = i + c.len_utf8();
                let end = inner_start + j + close.len_utf8();
                out.push((i, end, s[inner_start..inner_start + j].trim().to_string()));
                i = end;
                continue;
            }
        }
        i += c.len_utf8();
    }
    out
}

fn tidy(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | '|' | '/' | ':' | '·' | '~')).to_string()
}

/// 影片 / 檔案標題 → 歌名:拿掉「(Official Video)」「[MV]」「【歌詞】」之類的段落與結尾的「Official MV」;
/// 開頭是「演出者 - 」時也拿掉。「演出者【歌名】Official MV」這種寫法取括號裡的歌名。
pub fn clean_title(title: &str, artist: &str) -> String {
    let mut t = title.to_string();
    let groups = bracket_groups(&t);
    // 「周杰倫 Jay Chou【告白氣球 Love Confession】Official MV」:歌名在括號裡
    let wide: Vec<&(usize, usize, String)> = groups.iter().filter(|(st, _, inner)| !inner.is_empty() && !is_noise(inner) && !t[*st..].starts_with('(') && !t[*st..].starts_with('[')).collect();
    if let [g] = wide.as_slice() {
        let outside = format!("{} {}", &t[..g.0], &t[g.1..]);
        if !tidy(&strip_noise_words(&outside)).is_empty() && !t[..g.0].trim().is_empty() {
            return tidy(&strip_noise_words(&g.2));
        }
    }
    for (st, end, inner) in groups.iter().rev() {
        if inner.is_empty() || is_noise(inner) {
            t.replace_range(*st..*end, " ");
        }
    }
    // " | Official Video" 之類
    for sep in [" | ", " / "] {
        if let Some((a, b)) = t.split_once(sep) {
            if is_noise(b) && !a.trim().is_empty() {
                t = a.to_string();
            }
        }
    }
    let mut t = tidy(&strip_noise_words(&t));
    let a = artist.trim();
    if !a.is_empty() {
        if let Some(rest) = strip_artist_prefix(&t, a) {
            let candidate = tidy(rest);
            if !candidate.is_empty() {
                t = candidate;
            }
        }
    }
    t
}

/// 依字元邊界比對並移除開頭的「演出者 - 」前綴(避免 `to_lowercase()` 改變 UTF-8 位元組長度時切片當掉)
fn strip_artist_prefix<'a>(t: &'a str, artist: &str) -> Option<&'a str> {
    let al = artist.to_lowercase();
    let mut acc = String::new();
    for (i, ch) in t.char_indices() {
        for lc in ch.to_lowercase() {
            acc.push(lc);
        }
        if acc.len() >= al.len() {
            if acc == al {
                let rest = t[i + ch.len_utf8()..].trim_start();
                let sep = rest.chars().next()?;
                if matches!(sep, '-' | '–' | '—' | ':' | '|') {
                    return Some(&rest[sep.len_utf8()..]);
                }
            }
            break;
        }
    }
    None
}

/// 結尾的「Official MV」「Music Video」之類的字拿掉
fn strip_noise_words(s: &str) -> String {
    let mut words: Vec<&str> = s.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| is_noise(w) || w.eq_ignore_ascii_case("music")) {
        words.pop();
    }
    words.join(" ")
}

/// YouTube 頻道名稱 → 演出者:「Rick Astley - Topic」「RickAstleyVEVO」「XXX Official」
pub fn clean_uploader(u: &str) -> String {
    let mut s = u.trim();
    for suf in [" - Topic", "VEVO", " Official Channel", " Official YouTube Channel", " Official", " 官方頻道", "官方頻道"] {
        if let Some(r) = s.strip_suffix(suf) {
            s = r.trim();
        }
    }
    s.to_string()
}

impl Query {
    /// 由歌曲資訊建立;沒有標籤時用影片標題 / 頻道名稱或檔名猜。連歌名都沒有回傳 None
    pub fn build(meta: &Meta, media_title: &str, path: Option<&Path>, dur: f64) -> Option<Query> {
        let mut q = if !meta.icy.is_empty() {
            // 網路電台:icy-title 通常是「演出者 - 歌名」,長度不準
            let (artist, title) = split_artist_title(&meta.icy);
            Query { title, artist, album: String::new(), dur: 0.0, video_id: String::new() }
        } else if !meta.title.is_empty() && !meta.artist.is_empty() {
            // 有演出者標籤(音樂檔、YouTube Music 的歌曲)
            Query { title: clean_title(&meta.title, &meta.artist), artist: meta.artist.clone(), album: meta.album.clone(), dur, video_id: String::new() }
        } else if !meta.title.is_empty() {
            // 只有標題(YouTube 的 MV):「演出者 - 歌名 (Official Video)」,沒寫演出者時用頻道名稱
            let uploader = clean_uploader(&meta.uploader);
            let t = clean_title(&meta.title, &uploader);
            let (artist, title) = split_artist_title(&t);
            if artist.is_empty() {
                Query { title, artist: uploader, album: meta.album.clone(), dur, video_id: String::new() }
            } else {
                Query { title: clean_title(&title, ""), artist, album: meta.album.clone(), dur, video_id: String::new() }
            }
        } else {
            let stem = path.filter(|p| !crate::features::is_url_path(p)).and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
            let name = stem.unwrap_or_else(|| media_title.to_string());
            let (artist, title) = split_artist_title(&clean_title(strip_track_no(name.trim()), ""));
            Query { title, artist: if artist.is_empty() { meta.artist.clone() } else { artist }, album: meta.album.clone(), dur, video_id: String::new() }
        };
        if let Some(crate::sponsor::Target::Yt(vid)) = path.and_then(crate::sponsor::target) {
            q.video_id = vid;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(t: &str, a: &str, icy: &str) -> Meta {
        Meta { title: t.into(), artist: a.into(), album: String::new(), icy: icy.into(), uploader: String::new() }
    }

    #[test]
    fn youtube_titles() {
        let c = |t: &str, a: &str| clean_title(t, a);
        assert_eq!(c("Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)", "Rick Astley"), "Never Gonna Give You Up");
        assert_eq!(c("Never Gonna Give You Up", "Rick Astley"), "Never Gonna Give You Up");
        assert_eq!(c("周杰倫 Jay Chou【告白氣球 Love Confession】Official MV", ""), "告白氣球 Love Confession");
        assert_eq!(c("米津玄師 MV「Lemon」", ""), "Lemon");
        assert_eq!(c("【MV】Song Name - Artist", ""), "Song Name - Artist");
        assert_eq!(c("Artist - Song [Official Music Video]", ""), "Artist - Song");
        assert_eq!(c("Artist - Song (Lyrics) | Official Audio", ""), "Artist - Song");
        assert_eq!(c("Song (feat. Someone)", ""), "Song (feat. Someone)");
        assert_eq!(c("Video Killed the Radio Star", ""), "Video Killed the Radio Star");
        assert_eq!(c("Song (Live at Wembley)", ""), "Song (Live at Wembley)");
        assert_eq!(clean_uploader("Rick Astley - Topic"), "Rick Astley");
        assert_eq!(clean_uploader("RickAstleyVEVO"), "RickAstley");
        assert_eq!(clean_uploader("五月天 官方頻道"), "五月天");
        // MV:標題有「演出者 - 」→ 用標題裡的演出者;沒有 → 用頻道名稱
        let mv = Meta { title: "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)".into(), uploader: "Rick Astley".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 213.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("Never Gonna Give You Up", "Rick Astley"));
        let mv = Meta { title: "Universal - Song X (Official MV)".into(), uploader: "Label Records".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 1.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("Song X", "Universal"));
        let mv = Meta { title: "告白氣球 (Official MV)".into(), uploader: "周杰倫 Jay Chou".into(), ..Meta::default() };
        let q = Query::build(&mv, "", None, 1.0).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("告白氣球", "周杰倫 Jay Chou"));
        // 大小寫會改變 UTF-8 位元組長度的字元不能當掉
        assert_eq!(c("A - İİİ", "A"), "İİİ");
        assert_eq!(c("A - ẞ中", "A"), "ẞ中");
        assert_eq!(c("İ - Song", "İ"), "Song");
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
        // YouTube Music 網址會帶出 video_id 供 Unison 查詢
        let ytq = Query::build(&meta("Never Gonna Give You Up", "Rick Astley", ""), "", Some(Path::new("https://music.youtube.com/watch?v=dQw4w9WgXcQ")), 213.0).unwrap();
        assert_eq!(ytq.video_id, "dQw4w9WgXcQ");
    }
}
