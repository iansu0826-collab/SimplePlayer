//! M3U / M3U8 播放清單的匯入與匯出。
//! - 匯入:#EXTINF 的標題、#PLAYLIST 的清單名稱、相對路徑(以清單檔所在資料夾為準)、file:// 網址;
//!   編碼自動判斷(UTF-8 / BOM / Big5 / GBK…)。每個項目都經過和 playlists.json 相同的白名單檢查
//!   (只接受一般路徑與 http / https 等網址,lavfi:// 等 mpv 特殊協定一律丟棄)。
//! - 由播放器自己解析,不交給 mpv 的清單解析器(mpv 會照清單內容開啟任何項目)。
//! - 匯出:UTF-8 的 .m3u8,網址項目帶上標題。

use super::*;

/// 清單檔大小上限
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_ITEMS: usize = 100_000;

pub fn is_playlist_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8")).unwrap_or(false)
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub name: Option<String>,
    pub items: Vec<PathBuf>,
    /// 項目 → #EXTINF 的標題
    pub titles: Vec<(PathBuf, String)>,
    /// 不合格而被丟棄的項目數
    pub rejected: usize,
}

/// 是否為 Windows UNC / 網路共用路徑(`\\server\share`、`\\?\UNC\...`、`//server/share`、混合斜線)
pub(crate) fn is_unc_path(s: &str) -> bool {
    s.as_bytes().get(..2).is_some_and(|b| matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/'))
}

/// file:///C:/a%20b.mp4 → C:\a b.mp4(拒絕含主機名的 file://host/... 以免觸發 SMB/Net-NTLM)
fn file_url_to_path(s: &str) -> Option<PathBuf> {
    let rest = s.get(..8).filter(|h| h.eq_ignore_ascii_case("file:///")).map(|_| &s[8..])?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = hex {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let p = String::from_utf8(out).ok()?;
    let p = if cfg!(windows) { p.replace('/', "\\") } else { format!("/{p}") };
    if is_unc_path(&p) {
        return None;
    }
    Some(PathBuf::from(p))
}

fn clean_title(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    features::clip_text(s.trim(), 200)
}

/// 解析清單文字;相對路徑以 `base` 為準
pub fn parse(text: &str, base: &Path) -> Parsed {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Parsed::default();
    let mut pending_title: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            if let Some(info) = rest.strip_prefix("EXTINF:") {
                // #EXTINF:長度 屬性...,標題(標題在第一個不在引號內的逗號之後)
                let mut in_quote = false;
                let pos = info.char_indices().find(|(_, c)| {
                    if *c == '"' {
                        in_quote = !in_quote;
                    }
                    *c == ',' && !in_quote
                });
                pending_title = pos.map(|(i, _)| clean_title(&info[i + 1..])).filter(|t| !t.is_empty());
            } else if let Some(name) = rest.strip_prefix("PLAYLIST:") {
                let n = clean_title(name);
                if !n.is_empty() {
                    out.name = Some(n);
                }
            }
            continue;
        }
        if out.items.len() >= MAX_ITEMS {
            break;
        }
        let path = if features::is_url(line) {
            Some(PathBuf::from(line))
        } else if line.get(..7).is_some_and(|h| h.eq_ignore_ascii_case("file://")) {
            file_url_to_path(line)
        } else if is_unc_path(line) || playlist::looks_like_scheme(line) {
            None
        } else {
            let p = PathBuf::from(line);
            Some(if p.is_absolute() { p } else { base.join(p) })
        };
        let title = pending_title.take();
        match path.filter(|p| tabs::valid_item(&p.to_string_lossy())) {
            Some(p) => {
                if let Some(t) = title {
                    out.titles.push((p.clone(), t));
                }
                out.items.push(p);
            }
            None => out.rejected += 1,
        }
    }
    out
}

pub fn read(path: &Path) -> Result<Parsed, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_FILE {
        return Err(t!("清單檔太大", "The playlist file is too large").into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let base = path.parent().unwrap_or(Path::new("."));
    Ok(parse(&subs::decode_text(&bytes), base))
}

/// 匯出:#EXTM3U + 每個項目(有標題的網址項目加上 #EXTINF)
pub fn export(name: &str, items: &[PathBuf], titles: &HashMap<PathBuf, String>) -> String {
    let mut s = String::from("#EXTM3U\n");
    let name = clean_title(name);
    if !name.is_empty() {
        s.push_str(&format!("#PLAYLIST:{name}\n"));
    }
    for p in items {
        let line = p.to_string_lossy();
        if line.contains(['\n', '\r']) {
            continue;
        }
        if let Some(t) = titles.get(p) {
            s.push_str(&format!("#EXTINF:-1,{}\n", clean_title(t)));
        }
        s.push_str(&line);
        s.push('\n');
    }
    s
}

impl App {
    /// 開啟 / 拖入清單檔:取代播放中的分頁(append = 加到目前清單後面)
    pub(crate) fn open_m3u(&mut self, path: &Path, append: bool) {
        let p = match read(path) {
            Ok(p) => p,
            Err(e) => {
                self.osd(tf!("無法讀取清單:{e}", "Can't read the playlist: {e}"));
                return;
            }
        };
        if p.items.is_empty() {
            self.osd(t!("清單裡沒有可以播放的項目", "The playlist has no playable items"));
            return;
        }
        let n = p.items.len();
        if !append {
            self.prepare_target_tab();
            self.reset_tab_meta();
            self.cancel_yt_import();
            let name = p.name.clone().or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()));
            if let Some(name) = name {
                self.auto_name_play_tab(&name);
            }
        }
        for (k, t) in p.titles {
            self.yt_titles.insert(k, t);
        }
        if append {
            self.playlist.extend(p.items);
            self.pl_dirty = true;
            self.osd(tf!("已加入 {n} 個項目", "Added {n} items"));
        } else {
            self.open_playlist(p.items, 0);
            self.osd(tf!("已開啟清單:{n} 個項目", "Opened playlist: {n} items"));
        }
        if p.rejected > 0 {
            self.osd(tf!("已略過 {} 個不支援的項目", "Skipped {} unsupported items", p.rejected));
        }
    }

    /// 清單視窗的「匯入清單…」:開成一個新分頁(不打斷目前的播放)
    pub(crate) fn import_m3u_dialog(&mut self) {
        #[cfg(windows)]
        if let Some(f) = rfd::FileDialog::new().add_filter(t!("播放清單", "Playlist"), &["m3u8", "m3u"]).pick_file() {
            match read(&f) {
                Ok(p) if !p.items.is_empty() => {
                    self.new_tab();
                    let vt = self.view_tab;
                    if let Some(t) = self.tabs.get_mut(vt) {
                        let name = p.name.clone().or_else(|| f.file_stem().map(|s| s.to_string_lossy().into_owned()));
                        if let Some(n) = name {
                            t.name = features::clip_text(&n, 100);
                            t.custom_name = true;
                        }
                        t.titles = p.titles.into_iter().collect();
                        t.items = p.items;
                        t.idx = 0;
                    }
                    self.pl_dirty = true;
                    let n = self.tabs.get(vt).map(|t| t.items.len()).unwrap_or(0);
                    self.osd(tf!("已匯入 {n} 個項目(點兩下開始播放)", "Imported {n} items (double-click to play)"));
                }
                Ok(_) => self.osd(t!("清單裡沒有可以播放的項目", "The playlist has no playable items")),
                Err(e) => self.osd(tf!("無法讀取清單:{e}", "Can't read the playlist: {e}")),
            }
        }
    }

    /// 清單視窗的「匯出清單…」:匯出正在看的分頁
    pub(crate) fn export_m3u_dialog(&mut self) {
        let (items, titles, _) = self.view_list();
        if items.is_empty() {
            self.osd(t!("清單是空的", "The playlist is empty"));
            return;
        }
        let name = self.tabs.get(self.view_tab).map(|t| t.name.clone()).unwrap_or_default();
        let text = export(&name, items, titles);
        let n = items.len();
        #[cfg(windows)]
        {
            let fname: String = name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect();
            let fname = if fname.trim().is_empty() { t!("播放清單", "Playlist").to_string() } else { fname };
            if let Some(f) = rfd::FileDialog::new().add_filter(t!("播放清單 (UTF-8)", "Playlist (UTF-8)"), &["m3u8"]).set_file_name(format!("{fname}.m3u8")).save_file() {
                match std::fs::write(&f, text.as_bytes()) {
                    Ok(()) => self.osd(tf!("已匯出 {n} 個項目", "Exported {n} items")),
                    Err(e) => self.osd(tf!("匯出失敗:{e}", "Export failed: {e}")),
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (text, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> PathBuf {
        if cfg!(windows) { PathBuf::from(r"C:\lists") } else { PathBuf::from("/lists") }
    }

    #[test]
    fn parses_extended_m3u() {
        let text = "\u{feff}#EXTM3U\r\n#PLAYLIST:我的清單\r\n#EXTINF:123,第一集\r\nep1.mp4\r\n\r\n#EXTINF:-1 tvg-name=\"a,b\",直播\r\nhttps://example.com/live.m3u8\r\nsub/ep2.mkv\r\n";
        let p = parse(text, &base());
        assert_eq!(p.name.as_deref(), Some("我的清單"));
        assert_eq!(p.items, vec![base().join("ep1.mp4"), PathBuf::from("https://example.com/live.m3u8"), base().join("sub/ep2.mkv")]);
        assert_eq!(p.titles, vec![(base().join("ep1.mp4"), "第一集".into()), (PathBuf::from("https://example.com/live.m3u8"), "直播".into())]);
        assert_eq!(p.rejected, 0);
    }

    #[test]
    fn rejects_special_protocols() {
        let text = "lavfi://sine\nav://dshow:video=x\nedl://x\n#EXTINF:1,evil\nmemory://abc\nok.mp4\n";
        let p = parse(text, &base());
        assert_eq!(p.items, vec![base().join("ok.mp4")]);
        assert_eq!(p.rejected, 4);
        assert!(p.titles.is_empty()); // 被丟棄項目的標題不會套到下一個
    }

    /// 第 7 個位元組落在中文字中間時不能當掉
    #[test]
    fn chinese_names() {
        let p = parse("影片檔案.mp4\n第一集.mkv\n影\n", &base());
        assert_eq!(p.items, vec![base().join("影片檔案.mp4"), base().join("第一集.mkv"), base().join("影")]);
    }

    #[test]
    #[cfg(windows)]
    fn file_urls() {
        let p = parse("file:///C:/My%20Videos/a.mp4\nfile://nas/share/b.mkv\n\\\\evil\\share\\c.mp4\n", &base());
        assert_eq!(p.items, vec![PathBuf::from(r"C:\My Videos\a.mp4")]);
        assert_eq!(p.rejected, 2);
    }

    #[test]
    #[cfg(windows)]
    fn rejects_unc_file_url_and_mixed_slash_bypasses() {
        let text = concat!(
            "file:///C:/a%20b.mp4\n",
            "file://///attacker.example/share/a.mp4\n",
            "file:///%2f%2fattacker.example/share/a.mp4\n",
            "file:///%5c%5cattacker.example/share/a.mp4\n",
            "/\\attacker.example\\share\\a.mp4\n",
            "\\/attacker.example/share/a.mp4\n",
        );
        let p = parse(text, &base());
        assert_eq!(p.items, vec![PathBuf::from(r"C:\a b.mp4")]);
        assert_eq!(p.rejected, 5);
    }

    #[test]
    fn export_round_trip() {
        let items = vec![base().join("a.mp4"), PathBuf::from("https://www.youtube.com/watch?v=abcdefghijk")];
        let mut titles = HashMap::new();
        titles.insert(items[1].clone(), "影片\n標題".to_string());
        let text = export("清單 1", &items, &titles);
        assert!(text.starts_with("#EXTM3U\n#PLAYLIST:清單 1\n"));
        assert!(text.contains("#EXTINF:-1,影片標題\nhttps://www.youtube.com/watch?v=abcdefghijk\n"));
        let back = parse(&text, Path::new("/elsewhere"));
        assert_eq!(back.items, items);
        assert_eq!(back.name.as_deref(), Some("清單 1"));
    }

    #[test]
    fn detects_playlist_files() {
        assert!(is_playlist_file(Path::new("a.M3U8")));
        assert!(is_playlist_file(Path::new("a.m3u")));
        assert!(!is_playlist_file(Path::new("a.mp4")));
    }
}
