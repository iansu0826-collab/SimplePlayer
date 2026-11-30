//! 純音訊模式:播放音樂檔(或只有聲音的串流、或使用者關掉畫面)時,
//! 影片區域改成「封面 + 標題 / 演出者 / 專輯 + 歌詞」的畫面。
//!
//! - 封面:檔案內嵌的封面由 mpv 當成影像畫出來;用 `video-margin-ratio-*` 把它縮到左邊(或上方)的方框裡。
//!   沒有封面時畫一個音符圖示。
//! - 歌詞:同資料夾、同檔名的 `.lrc`(掃描資料夾時已當成外部字幕加入 mpv),在背景讀取並解析,
//!   目前這句以強調色顯示並平滑捲動。
//! - 線上歌詞:沒有 .lrc 時可從 LRCLIB 查詢(`lrclib.rs`;自動查詢預設關閉)。
//! - 「只播放聲音」:影片也能把畫面關掉(mpv 的 vid=no),省下解碼與繪圖的資源。

use super::*;
use std::sync::mpsc::{Receiver, Sender};

/// 有時間標記的歌詞(依時間排序)
#[derive(Debug, Default, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<(f64, String)>,
}

impl Lyrics {
    /// 時間 t 時正在唱的那一句(還沒到第一句 = None)
    pub fn current(&self, t: f64) -> Option<usize> {
        let n = self.lines.partition_point(|(s, _)| *s <= t + 1e-6);
        n.checked_sub(1)
    }
}

/// "mm:ss"、"mm:ss.xx"、"mm:ss:xx"(少數軟體用冒號分隔百分秒)→ 秒
fn parse_stamp(s: &str) -> Option<f64> {
    let (m, rest) = s.split_once(':')?;
    let m: f64 = m.trim().parse().ok().filter(|v: &f64| *v >= 0.0)?;
    let (sec, frac) = match rest.find(['.', ':']) {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    if sec.is_empty() || !sec.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sec: f64 = sec.parse().ok()?;
    let frac: f64 = if frac.is_empty() { 0.0 } else { format!("0.{frac}").parse().ok()? };
    Some(m * 60.0 + sec + frac)
}

/// 解析 LRC 歌詞。沒有任何有時間的句子時回傳 None
pub fn parse_lrc(text: &str) -> Option<Lyrics> {
    let mut offset = 0.0;
    let mut lines: Vec<(f64, String)> = Vec::new();
    for raw in text.lines().take(20_000) {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            let tag = &body[..end];
            if let Some(t) = parse_stamp(tag) {
                stamps.push(t);
            } else if let Some(v) = tag.strip_prefix("offset:") {
                // 正值 = 歌詞提早出現(毫秒)
                offset = v.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            }
            rest = &body[end + 1..];
        }
        if stamps.is_empty() {
            continue;
        }
        // 逐字時間標記(Enhanced LRC:<mm:ss.xx>)拿掉
        let mut text = String::with_capacity(rest.len());
        let mut s = rest;
        while let Some(i) = s.find('<') {
            text.push_str(&s[..i]);
            match s[i..].find('>') {
                Some(j) if parse_stamp(&s[i + 1..i + j]).is_some() => s = &s[i + j + 1..],
                _ => {
                    text.push('<');
                    s = &s[i + 1..];
                }
            }
        }
        text.push_str(s);
        let text = features::clip_text(text.trim(), 300);
        for t in stamps {
            lines.push((t, text.clone()));
        }
    }
    if lines.is_empty() {
        return None;
    }
    for l in &mut lines {
        l.0 = (l.0 - offset).max(0.0);
    }
    lines.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Some(Lyrics { lines })
}

/// 歌曲資訊(mpv 的 metadata 屬性;鍵名大小寫不一定)
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Meta {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 網路電台目前的歌名(icy-title)
    pub icy: String,
    /// 上傳者 / 頻道(YouTube)
    pub uploader: String,
}

impl Meta {
    pub fn from_node(v: &mpv::Value) -> Meta {
        let mut m = Meta::default();
        if let mpv::Value::Map(kv) = v {
            for (k, val) in kv.iter().take(200) {
                let Some(s) = val.as_str() else { continue };
                let s = features::clip_text(s.trim(), 200);
                match k.to_ascii_lowercase().as_str() {
                    "title" => m.title = s,
                    "artist" => m.artist = s,
                    "album_artist" | "album artist" | "albumartist" if m.artist.is_empty() => m.artist = s,
                    "album" => m.album = s,
                    "icy-title" => m.icy = s,
                    "uploader" => m.uploader = s,
                    _ => {}
                }
            }
        }
        m
    }
}

/// 歌詞從哪裡來
#[derive(Debug, Clone, PartialEq)]
pub enum LyricSrc {
    File(PathBuf),
    /// LRCLIB(查詢鍵)
    Online(String),
}

/// 線上歌詞的查詢狀態
#[derive(Default)]
pub enum Online {
    #[default]
    Idle,
    /// 查詢中(查詢鍵, 是否手動, 結果)
    Searching(String, bool, Receiver<Result<crate::lrclib::Found, String>>),
    /// 查過了(查詢鍵, 結果):找不到 / 純音樂 / 失敗都不再自動重查
    Done(String, OnlineResult),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OnlineResult {
    Found,
    Nothing,
    Instrumental,
    Failed,
}

#[derive(Default)]
pub struct AudioView {
    /// 使用者按了「只播放聲音」(vid=no)
    pub forced: bool,
    pub meta: Meta,
    /// 目前載入的歌詞(來源檔案, 內容)
    lyrics: Option<(LyricSrc, Arc<Lyrics>)>,
    /// LRCLIB 查詢
    online: Online,
    /// 這一首開始顯示純音訊畫面的時間(等歌曲資訊與長度到齊再自動查詢)
    since: Option<Instant>,
    /// 正在背景讀取的歌詞檔
    loading: Option<(PathBuf, Receiver<Option<Lyrics>>)>,
    /// 設給 mpv 的 video-margin-ratio(左, 右, 上, 下)
    margins: [f64; 4],
    /// 歌詞由這個畫面顯示,mpv 的字幕(同一個 .lrc)暫時隱藏
    subs_hidden: bool,
}

impl AudioView {
    /// 換了一部:歌曲資訊與歌詞清掉(「只播放聲音」維持)
    /// 測試用:載入的歌詞行數
    pub fn lyrics_len(&self) -> Option<usize> {
        self.lyrics.as_ref().map(|(_, l)| l.lines.len())
    }

    /// 測試用:歌詞來源與行數、線上查詢狀態
    pub fn lyrics_debug(&self) -> String {
        let online = match &self.online {
            Online::Idle => "idle".to_string(),
            Online::Searching(k, ..) => format!("searching({k})"),
            Online::Done(k, r) => format!("done({k}, {r:?})"),
        };
        format!("src={:?} lines={:?} online={online}", self.lyrics.as_ref().map(|(s, _)| s), self.lyrics_len())
    }

    pub fn reset(&mut self) {
        self.meta = Meta::default();
        self.lyrics = None;
        self.loading = None;
        self.online = Online::Idle;
        self.since = None;
    }
}

fn spawn_load(path: PathBuf, tx: Sender<Option<Lyrics>>, wake: Arc<dyn Fn() + Send + Sync>) {
    let _ = std::thread::Builder::new().name("lyrics".into()).spawn(move || {
        let ok = std::fs::metadata(&path).map(|m| m.len() <= 2 * 1024 * 1024).unwrap_or(false);
        let res = if ok { std::fs::read(&path).ok().and_then(|b| parse_lrc(&crate::subs::decode_text(&b))) } else { None };
        let _ = tx.send(res);
        wake();
    });
}

impl App {
    /// 目前是不是純音訊畫面;Some(有封面)
    pub(crate) fn audio_mode(&self) -> Option<bool> {
        if !self.st.loaded {
            return None;
        }
        if self.audio.forced {
            return Some(false);
        }
        let has_audio = self.tracks.iter().any(|t| t.kind == "audio");
        // YouTube Music:歌曲的影像是靜止的封面(MV 則是影片),都縮在封面方框裡
        if has_audio && self.settings.ytmusic_view && self.cur_path.as_deref().is_some_and(is_ytmusic) {
            return Some(self.tracks.iter().any(|t| t.kind == "video" && t.selected));
        }
        let real_video = self.tracks.iter().any(|t| t.kind == "video" && !t.albumart);
        if has_audio && !real_video {
            Some(self.tracks.iter().any(|t| t.kind == "video" && t.albumart && t.selected))
        } else {
            None
        }
    }

    pub(crate) fn toggle_audio_only(&mut self) {
        self.audio.forced = !self.audio.forced;
        self.mpv.set_str("vid", if self.audio.forced { "no" } else { "auto" });
        self.redraw.store(true, Ordering::Release);
        self.osd(if self.audio.forced { t!("只播放聲音(畫面已關閉)", "Audio only (video off)") } else { t!("恢復畫面", "Video on") });
    }

    pub(crate) fn on_metadata(&mut self, v: &mpv::Value) {
        self.audio.meta = Meta::from_node(v);
    }

    /// 音軌清單變了:找同名的 .lrc 歌詞(優先用目前選取的字幕軌)
    pub(crate) fn audio_find_lyrics(&mut self) {
        let is_lrc = |t: &features::Track| t.kind == "sub" && t.external && t.external_filename.to_ascii_lowercase().ends_with(".lrc");
        let pick = self.tracks.iter().filter(|t| is_lrc(t)).max_by_key(|t| t.selected).map(|t| PathBuf::from(&t.external_filename));
        let Some(p) = pick else { return };
        if self.audio.lyrics.as_ref().is_some_and(|(src, _)| matches!(src, LyricSrc::File(lp) if *lp == p)) || self.audio.loading.as_ref().is_some_and(|(lp, _)| *lp == p) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_load(p.clone(), tx, self.wake.clone());
        self.audio.loading = Some((p, rx));
    }

    fn poll_lyrics(&mut self) {
        let Some((p, rx)) = &self.audio.loading else { return };
        match rx.try_recv() {
            Ok(res) => {
                let p = p.clone();
                self.audio.loading = None;
                // 本機 .lrc 讀不到時保留已有的線上歌詞
                if let Some(l) = res {
                    self.audio.lyrics = Some((LyricSrc::File(p), Arc::new(l)));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.audio.loading = None,
            Err(_) => {}
        }
    }

    fn has_local_lyrics(&self) -> bool {
        self.audio.loading.is_some() || matches!(self.audio.lyrics, Some((LyricSrc::File(_), _)))
    }

    /// 從 LRCLIB 找歌詞。manual = 使用者手動(不看設定、查過也重查、結果顯示在 OSD)
    pub(crate) fn audio_online_lyrics(&mut self, manual: bool) {
        if self.audio_mode().is_none() {
            if manual {
                self.osd(t!("只有播放音樂時能找歌詞", "Lyrics search only works while playing music"));
            }
            return;
        }
        if self.has_local_lyrics() {
            if manual {
                self.osd(t!("已經有同名的 .lrc 歌詞", "A matching .lrc file is already loaded"));
            }
            return;
        }
        if !manual && !self.settings.lrclib_auto {
            return;
        }
        let path = self.cur_path.clone();
        let Some(q) = crate::lrclib::Query::build(&self.audio.meta, &self.st.title, path.as_deref(), self.st.dur) else {
            if manual {
                self.osd(t!("不知道歌名,無法找歌詞", "No song title to search for"));
            }
            return;
        };
        let key = q.key();
        match &self.audio.online {
            Online::Searching(k, ..) if *k == key => return,
            Online::Done(k, _) if *k == key && !manual => return,
            _ => {}
        }
        if !manual && matches!(&self.audio.lyrics, Some((LyricSrc::Online(k), _)) if *k == key) {
            return;
        }
        if manual {
            self.osd(t!("正在從 LRCLIB 找歌詞…", "Searching LRCLIB for lyrics…"));
        }
        dbg_t(&format!("lrclib query {q:?}"));
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("lrclib".into()).spawn(move || {
            let _ = tx.send(crate::lrclib::fetch(&q));
            wake();
        });
        self.audio.online = Online::Searching(key, manual, rx);
    }

    fn poll_online(&mut self) {
        let Online::Searching(key, manual, rx) = &self.audio.online else { return };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(t!("查詢中斷", "Search interrupted").to_string()),
        };
        let (key, manual) = (key.clone(), *manual);
        use crate::lrclib::Found;
        let not_found = || t!("LRCLIB 找不到這首歌的同步歌詞", "LRCLIB has no synced lyrics for this song").to_string();
        let (result, msg) = match res {
            Ok(Found::Synced(text)) => match parse_lrc(&text) {
                // 查詢期間讀到本機 .lrc 時以本機為準
                Some(l) if !self.has_local_lyrics() => {
                    let n = l.lines.len();
                    self.audio.lyrics = Some((LyricSrc::Online(key.clone()), Arc::new(l)));
                    (OnlineResult::Found, tf!("已從 LRCLIB 載入歌詞({n} 行)", "Loaded lyrics from LRCLIB ({n} lines)"))
                }
                Some(_) => (OnlineResult::Found, String::new()),
                None => (OnlineResult::Nothing, not_found()),
            },
            Ok(Found::Instrumental) => (OnlineResult::Instrumental, t!("LRCLIB:這是純音樂", "LRCLIB: this is an instrumental").to_string()),
            Ok(Found::Nothing) => (OnlineResult::Nothing, not_found()),
            Err(e) => (OnlineResult::Failed, tf!("LRCLIB 查詢失敗:{e}", "LRCLIB search failed: {e}")),
        };
        dbg_t(&format!("lrclib result {result:?}"));
        self.audio.online = Online::Done(key, result);
        if manual && !msg.is_empty() {
            self.osd(msg);
        }
        self.redraw.store(true, Ordering::Release);
    }

    fn set_subs_hidden(&mut self, hide: bool) {
        if hide == self.audio.subs_hidden {
            return;
        }
        self.audio.subs_hidden = hide;
        let vis = !hide && self.sub_visible;
        self.mpv.set_flag("sub-visibility", vis);
        self.mpv.set_flag("secondary-sub-visibility", vis);
    }

    fn set_margins(&mut self, m: [f64; 4]) {
        if self.audio.margins.iter().zip(&m).all(|(a, b)| (a - b).abs() < 1e-4) {
            return;
        }
        for (k, v) in ["video-margin-ratio-left", "video-margin-ratio-right", "video-margin-ratio-top", "video-margin-ratio-bottom"].iter().zip(m) {
            self.mpv.set_f64_async(k, v);
        }
        self.audio.margins = m;
        self.redraw.store(true, Ordering::Release);
    }

    /// 在影片區域上畫純音訊畫面(不是純音訊時把封面的邊界還原)
    pub(crate) fn audio_view_ui(&mut self, ui: &mut egui::Ui, rect: Rect) {
        self.poll_lyrics();
        self.poll_online();
        let Some(has_cover) = self.audio_mode().filter(|_| self.settings.audio_view) else {
            self.set_margins([0.0; 4]);
            self.set_subs_hidden(false);
            return;
        };
        // 自動查詢:等歌曲資訊與長度到齊(或 1.5 秒後)
        let since = *self.audio.since.get_or_insert_with(Instant::now);
        if self.settings.lrclib_auto {
            if self.st.dur > 0.0 || since.elapsed() > Duration::from_millis(1500) {
                self.audio_online_lyrics(false);
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(300));
            }
        }
        // 歌詞畫在這裡:mpv 不要再把同一個 .lrc 當字幕疊在封面上
        self.set_subs_hidden(matches!(self.audio.lyrics, Some((LyricSrc::File(_), _))));
        let (cover, text) = audio_layout(rect);
        if has_cover {
            let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
            self.set_margins([
                ((cover.min.x - rect.min.x) as f64 / w).clamp(0.0, 1.0),
                ((rect.max.x - cover.max.x) as f64 / w).clamp(0.0, 1.0),
                ((cover.min.y - rect.min.y) as f64 / h).clamp(0.0, 1.0),
                ((rect.max.y - cover.max.y) as f64 / h).clamp(0.0, 1.0),
            ]);
        } else {
            self.set_margins([0.0; 4]);
        }
        let p = ui.painter_at(rect);
        if !has_cover {
            p.rect_filled(rect, 0.0, Color32::from_rgb(14, 15, 19));
            draw_note(&p, cover);
        }
        // 文字
        let m = &self.audio.meta;
        // YouTube 的 MV(只有影片標題與頻道):顯示整理過的歌名與演出者
        let yt_guess = (m.artist.is_empty() && m.icy.is_empty() && !m.title.is_empty() && !m.uploader.is_empty())
            .then(|| crate::lrclib::Query::build(m, "", None, 0.0))
            .flatten();
        let title = if !m.icy.is_empty() {
            m.icy.clone()
        } else if let Some(q) = &yt_guess {
            q.title.clone()
        } else if !m.title.is_empty() {
            m.title.clone()
        } else {
            self.st.title.clone()
        };
        let mut y = text.min.y;
        let wrap = |s: &str, size: f32, col: Color32| p.layout(s.to_string(), FontId::proportional(size), col, text.width());
        let g = wrap(&title, 26.0, Color32::WHITE);
        let gh = g.size().y;
        p.galley(Pos2::new(text.min.x, y), g, Color32::WHITE);
        y += gh + 6.0;
        // 沒有演出者標籤(YouTube 的 MV)時顯示頻道名稱
        let up = match &yt_guess {
            Some(q) => q.artist.clone(),
            None if m.artist.is_empty() => crate::lrclib::clean_uploader(&m.uploader),
            None => String::new(),
        };
        let sub: Vec<&str> = [m.artist.as_str(), up.as_str(), m.album.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
        if !sub.is_empty() {
            let g = wrap(&sub.join("  ·  "), 16.0, Color32::from_gray(170));
            let gh = g.size().y;
            p.galley(Pos2::new(text.min.x, y), g, Color32::from_gray(170));
            y += gh + 4.0;
        }
        if self.audio.forced {
            let hint = match self.keymap.label(keymap::Act::AudioOnly) {
                k if k.is_empty() => t!("畫面已關閉(「設定 → 只播放聲音」可恢復)", "Video is off ('Settings → Audio only' turns it back on)").to_string(),
                k => tf!("畫面已關閉({k} 可恢復)", "Video is off ({k} turns it back on)"),
            };
            p.text(Pos2::new(text.min.x, y + 4.0), Align2::LEFT_TOP, hint, FontId::proportional(13.0), Color32::from_gray(120));
            y += 22.0;
        }
        y += 14.0;
        if self.audio.lyrics.is_none() {
            let status = match &self.audio.online {
                Online::Searching(..) => Some(t!("正在從 LRCLIB 找歌詞…", "Searching LRCLIB for lyrics…")),
                Online::Done(_, OnlineResult::Nothing) => Some(t!("找不到歌詞", "No lyrics found")),
                Online::Done(_, OnlineResult::Instrumental) => Some(t!("純音樂", "Instrumental")),
                Online::Done(_, OnlineResult::Failed) => Some(t!("無法連線到 LRCLIB", "Couldn't reach LRCLIB")),
                _ => None,
            };
            if let Some(s) = status {
                p.text(Pos2::new(text.min.x, y), Align2::LEFT_TOP, s, FontId::proportional(14.0), Color32::from_gray(130));
            }
            return;
        }
        let Some((src, lyr)) = self.audio.lyrics.clone() else { return };
        let area = Rect::from_min_max(Pos2::new(text.min.x, y), Pos2::new(text.max.x, text.max.y.max(y + 60.0).min(rect.max.y - 8.0)));
        if area.height() < 30.0 {
            return;
        }
        // 線上歌詞:最下面標示來源(歌詞區少一行)
        let area = if matches!(src, LyricSrc::Online(_)) {
            p.text(Pos2::new(area.min.x, area.max.y), Align2::LEFT_BOTTOM, t!("歌詞來源:LRCLIB", "Lyrics: LRCLIB"), FontId::proportional(12.0), Color32::from_gray(110));
            Rect::from_min_max(area.min, Pos2::new(area.max.x, area.max.y - 20.0))
        } else {
            area
        };
        let pos = self.st.pos + self.pos_at.elapsed().as_secs_f64().min(0.5) * if self.st.paused { 0.0 } else { self.st.speed };
        let cur = lyr.current(pos);
        let line_h = 30.0f32;
        // 目前這句平滑捲到歌詞區的上方 1/3
        let target = cur.map(|i| i as f32).unwrap_or(-1.0);
        let shown = ui.ctx().animate_value_with_time(egui::Id::unique("lyrics_scroll"), target, 0.25);
        let lp = ui.painter_at(area);
        let anchor = area.min.y + area.height() / 3.0;
        let first = ((shown - anchor / line_h).floor() as i64 - 2).max(0) as usize;
        for (i, (_, s)) in lyr.lines.iter().enumerate().skip(first) {
            let ly = anchor + (i as f32 - shown) * line_h;
            if ly > area.max.y + line_h {
                break;
            }
            if ly < area.min.y - line_h {
                continue;
            }
            let is_cur = Some(i) == cur;
            let dist = ((i as f32 - shown).abs() / 4.0).min(1.0);
            let col = if is_cur { ACCENT } else { Color32::from_gray((200.0 - dist * 110.0) as u8) };
            let size = if is_cur { 19.0 } else { 16.0 };
            let s = if s.is_empty() { "…" } else { s.as_str() };
            let g = lp.layout_no_wrap(s.to_string(), FontId::proportional(size), col);
            lp.galley(Pos2::new(area.min.x, ly - g.size().y / 2.0), g, col);
        }
        if !self.st.paused {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// music.youtube.com 的網址
pub fn is_ytmusic(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let l = s.to_ascii_lowercase();
    l.strip_prefix("https://").or_else(|| l.strip_prefix("http://")).is_some_and(|r| r.split(['/', '?', '#']).next() == Some("music.youtube.com"))
}

/// 封面方框與文字區(寬的視窗左右並排,窄的上下排)
pub fn audio_layout(r: Rect) -> (Rect, Rect) {
    let (w, h) = (r.width(), r.height());
    if w >= h * 1.25 {
        let side = (h * 0.62).min(w * 0.40).max(40.0);
        let text_w = (w * 0.45).clamp(120.0, 560.0);
        let gap = 36.0;
        let x0 = r.center().x - (side + gap + text_w) / 2.0;
        let cover = Rect::from_min_size(Pos2::new(x0, r.center().y - side / 2.0), Vec2::splat(side));
        let text = Rect::from_min_max(Pos2::new(cover.max.x + gap, cover.min.y), Pos2::new(cover.max.x + gap + text_w, r.max.y - 12.0));
        (cover, text)
    } else {
        let side = (w * 0.6).min(h * 0.42).max(40.0);
        let cover = Rect::from_min_size(Pos2::new(r.center().x - side / 2.0, r.min.y + h * 0.06), Vec2::splat(side));
        let tw = (w * 0.86).max(120.0);
        let text = Rect::from_min_max(Pos2::new(r.center().x - tw / 2.0, cover.max.y + 18.0), Pos2::new(r.center().x + tw / 2.0, r.max.y - 8.0));
        (cover, text)
    }
}

/// 沒有封面時的音符圖示
fn draw_note(p: &egui::Painter, r: Rect) {
    p.rect_filled(r, 12.0, Color32::from_rgb(34, 37, 46));
    let s = r.width();
    let c = r.center();
    let col = Color32::from_gray(150);
    let head = c + Vec2::new(-0.10 * s, 0.17 * s);
    let rad = 0.085 * s;
    p.circle_filled(head, rad, col);
    let top = Pos2::new(head.x + rad * 0.92, c.y - 0.24 * s);
    p.line_segment([Pos2::new(head.x + rad * 0.92, head.y), top], Stroke::new((0.025 * s).max(2.0), col));
    p.add(Shape::convex_polygon(
        vec![top, top + Vec2::new(0.16 * s, 0.07 * s), top + Vec2::new(0.16 * s, 0.13 * s), top + Vec2::new(0.0, 0.07 * s)],
        col,
        Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_basic() {
        let l = parse_lrc("[ti:Song]\n[ar:Someone]\n[00:01.50]第一句\n[00:05.00][01:00.00]重複\n\n[00:03]第二句\n").unwrap();
        assert_eq!(l.lines.len(), 4);
        assert_eq!(l.lines[0], (1.5, "第一句".to_string()));
        assert_eq!(l.lines[1], (3.0, "第二句".to_string()));
        assert_eq!(l.lines[2].1, "重複");
        assert_eq!(l.lines[3].0, 60.0);
        assert_eq!(l.current(0.5), None);
        assert_eq!(l.current(1.5), Some(0));
        assert_eq!(l.current(4.0), Some(1));
        assert_eq!(l.current(999.0), Some(3));
    }

    #[test]
    fn lrc_offset_and_enhanced() {
        let l = parse_lrc("[offset:+500]\n[00:10.00]<00:10.00>Hel<00:10.40>lo <b>x</b>\n[00:00.20]a").unwrap();
        assert_eq!(l.lines[0], (0.0, "a".to_string()));
        assert_eq!(l.lines[1], (9.5, "Hello <b>x</b>".to_string()));
    }

    #[test]
    fn lrc_rejects_untimed() {
        assert!(parse_lrc("just some text\n[ar:x]").is_none());
        assert!(parse_lrc("").is_none());
        assert_eq!(parse_stamp("01:02:50"), Some(62.5));
        assert_eq!(parse_stamp("ar:abc"), None);
        assert_eq!(parse_stamp("-1:00"), None);
    }

    #[test]
    fn meta_keys_any_case() {
        let v = mpv::Value::Map(vec![
            ("TITLE".into(), mpv::Value::Str("歌".into())),
            ("Album_Artist".into(), mpv::Value::Str("AA".into())),
            ("ALBUM".into(), mpv::Value::Str("專輯".into())),
            ("icy-title".into(), mpv::Value::Str("Now".into())),
        ]);
        let m = Meta::from_node(&v);
        assert_eq!((m.title.as_str(), m.artist.as_str(), m.album.as_str(), m.icy.as_str()), ("歌", "AA", "專輯", "Now"));
    }

    #[test]
    fn ytmusic_urls() {
        assert!(is_ytmusic(Path::new("https://music.youtube.com/watch?v=lYBUbBu4W08")));
        assert!(is_ytmusic(Path::new("HTTPS://Music.YouTube.com/watch?v=x")));
        assert!(!is_ytmusic(Path::new("https://www.youtube.com/watch?v=lYBUbBu4W08")));
        assert!(!is_ytmusic(Path::new("https://music.youtube.com.evil.example/x")));
        assert!(!is_ytmusic(Path::new(r"C:\music.youtube.com\a.mp3")));
    }

    #[test]
    fn layout_fits() {
        for (w, h) in [(1100.0, 600.0), (480.0, 800.0), (300.0, 200.0)] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let (c, _) = audio_layout(r);
            assert!(c.min.x >= -0.5 && c.max.x <= w + 0.5 && c.min.y >= -0.5 && c.max.y <= h + 0.5, "{w}x{h}: {c:?}");
        }
    }
}
