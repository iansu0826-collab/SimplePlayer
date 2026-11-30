//! 支援的影音網站(集中成一張表):瀏覽器擴充功能的白名單、媒體面板的網站名稱、直播判斷都從這裡查。
//! 之後要加網站:在 `SITES` 加一筆,並同步 `browser-extension/url_match.js` 的網址比對。
//! 實際的解析交給 yt-dlp(mpv 的 ytdl hook),所以 yt-dlp 支援的網站都能播放;
//! 這張表只決定擴充功能可以送哪些網址過來,以及介面上怎麼顯示。

pub struct Site {
    pub name: &'static str,
    /// 完整主機名稱(小寫、不含連接埠)
    pub hosts: &'static [&'static str],
}

pub const SITES: &[Site] = &[
    Site {
        name: "YouTube",
        hosts: &["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be", "youtube-nocookie.com", "www.youtube-nocookie.com"],
    },
    Site { name: "Bilibili", hosts: &["bilibili.com", "www.bilibili.com", "m.bilibili.com", "b23.tv", "live.bilibili.com"] },
    Site { name: "Twitch", hosts: &["twitch.tv", "www.twitch.tv", "m.twitch.tv", "clips.twitch.tv"] },
    Site { name: "Niconico", hosts: &["nicovideo.jp", "www.nicovideo.jp", "sp.nicovideo.jp", "nico.ms", "live.nicovideo.jp"] },
];

/// 網址的主機名稱(小寫;去掉帳密與連接埠)。不是 http(s) 網址回傳 None
pub fn host_of(url: &str) -> Option<String> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let auth = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = auth.rsplit('@').next().unwrap_or(auth);
    let host = host.split(':').next().unwrap_or(host).trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_string())
}

pub fn site_of_host(host: &str) -> Option<&'static Site> {
    SITES.iter().find(|s| s.hosts.contains(&host))
}

pub fn site_of(url: &str) -> Option<&'static Site> {
    site_of_host(&host_of(url)?)
}

/// 網址路徑(不含查詢字串),去掉開頭與結尾的斜線
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = &rest[rest.find('/').unwrap_or(rest.len())..];
    rest.split(['?', '#']).next().unwrap_or("").trim_matches('/')
}

/// Twitch 頻道首頁以外、不是頻道名稱的第一層路徑
const TWITCH_RESERVED: &[&str] = &[
    "videos", "directory", "settings", "search", "downloads", "jobs", "turbo", "p", "subscriptions", "inventory", "wallet", "friends",
    "messages", "payments", "prime", "store", "drops", "login", "signup", "u", "moderator", "popout", "embed",
];

/// 是不是直播網址(沒有固定長度:不記續播位置、不預先解析)
pub fn is_live_url(url: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    let path = path_of(url);
    match host.as_str() {
        "live.bilibili.com" | "live.nicovideo.jp" => true,
        "twitch.tv" | "www.twitch.tv" | "m.twitch.tv" => {
            // twitch.tv/<頻道> 是直播;/videos/…(VOD)、/<頻道>/clip/…(剪輯)不是
            let mut seg = path.split('/');
            let first = seg.next().unwrap_or("");
            let second = seg.next();
            second.is_none() && is_twitch_channel(first)
        }
        _ => false,
    }
}

fn is_twitch_channel(s: &str) -> bool {
    (3..=25).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !TWITCH_RESERVED.contains(&s.to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_sites() {
        assert_eq!(host_of("https://WWW.Twitch.tv/videos/1").as_deref(), Some("www.twitch.tv"));
        assert_eq!(host_of("http://user@nico.ms:80/sm9").as_deref(), Some("nico.ms"));
        assert_eq!(host_of("file:///c:/x.mp4"), None);
        assert_eq!(site_of("https://clips.twitch.tv/Slug").map(|s| s.name), Some("Twitch"));
        assert_eq!(site_of("https://sp.nicovideo.jp/watch/sm9").map(|s| s.name), Some("Niconico"));
        assert_eq!(site_of("https://youtu.be/abc").map(|s| s.name), Some("YouTube"));
        assert!(site_of("https://evil.com/twitch.tv").is_none());
        assert!(site_of("https://twitch.tv.evil.com/x").is_none());
        // 同一個主機不能出現在兩個網站
        let mut all: Vec<&str> = SITES.iter().flat_map(|s| s.hosts.iter().copied()).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn live_detection() {
        assert!(is_live_url("https://www.twitch.tv/some_streamer"));
        assert!(is_live_url("https://www.twitch.tv/some_streamer/"));
        assert!(!is_live_url("https://www.twitch.tv/videos/123456789"));
        assert!(!is_live_url("https://www.twitch.tv/some_streamer/clip/FunnySlug-abc"));
        assert!(!is_live_url("https://www.twitch.tv/directory"));
        assert!(is_live_url("https://live.nicovideo.jp/watch/lv123"));
        assert!(!is_live_url("https://www.nicovideo.jp/watch/sm9"));
        assert!(is_live_url("https://live.bilibili.com/123"));
        // YouTube 的 /live/ 也可能是直播結束後的影片:交給 yt-dlp 判斷
        assert!(!is_live_url("https://www.youtube.com/live/abcdefghijk"));
        assert!(!is_live_url("C:\\videos\\a.mp4"));
    }
}
