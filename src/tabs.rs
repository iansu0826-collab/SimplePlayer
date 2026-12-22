//! 播放清單分頁。
//!
//! - 「播放中」的分頁(play_tab)的清單就是 App 原本的 `playlist` / `idx` / `yt_titles`,
//!   所有既有的播放流程(下一個、匯入 YouTube 清單、預先解析)都照舊操作它;
//!   其他分頁的資料存在 `tabs[i]`。切換播放中的分頁時兩邊互換。
//! - 清單視窗顯示的分頁(view_tab)可以和播放中的不同:看別的分頁時影片照常播放,
//!   在那個分頁點了項目才切換過去播。
//! - 勾選「保存」的分頁寫到 %APPDATA%\SimplePlayer\playlists.json,下次開啟時還原;
//!   沒勾的關閉程式就消失。從檔案總管等處開新檔案時取代播放中的分頁,
//!   但已保存的分頁不會被覆蓋,改成另開一個新分頁。

use super::*;
use serde::{Deserialize, Serialize};

pub(crate) const MAX_TABS: usize = 50;
const MAX_ITEMS: usize = 100_000;
const MAX_NAME: usize = 100;
/// playlists.json 上限(幾萬個路徑也夠用)
const MAX_FILE: u64 = 32 * 1024 * 1024;

/// 背景排序的結果
pub struct SortDone {
    pub tab: usize,
    pub key: sort::SortKey,
    /// 排序開始時的內容(用來確認排序期間沒有變更)
    pub original: Vec<PathBuf>,
    pub sorted: Vec<PathBuf>,
}

pub struct Tab {
    pub name: String,
    /// 使用者自己改過名字:之後開新檔案不再自動命名
    pub custom_name: bool,
    pub saved: bool,
    pub items: Vec<PathBuf>,
    /// YouTube 清單項目的標題
    pub titles: HashMap<PathBuf, String>,
    pub idx: usize,
    /// 一起看:鏡像主持人清單的分頁(不存檔;找不到的本機檔案以「只有檔名」的相對路徑佔位)
    pub wt: bool,
    /// 已經播放過的項目(清單裡顯示標記;設定「記憶播放紀錄」時隨清單保存)
    pub played: std::collections::HashSet<PathBuf>,
    /// 目前這一項(idx)上次播到的位置(秒)
    pub last_pos: f64,
    /// 排序 / 手動調整之前的原始順序(「恢復原始排序」用)
    pub orig: Option<Vec<PathBuf>>,
    /// 匯入自 YouTube / YouTube Music 播放清單:(清單 ID, 是不是 YouTube Music)
    pub yt_list: Option<(String, bool)>,
    /// 開啟時自動同步最新內容
    pub yt_sync: bool,
    /// 上次同步的時間(不存檔)
    pub last_sync: Option<Instant>,
}

impl Tab {
    pub fn new(name: String) -> Self {
        Self {
            name,
            custom_name: false,
            saved: false,
            items: Vec::new(),
            titles: HashMap::new(),
            idx: 0,
            wt: false,
            played: Default::default(),
            last_pos: 0.0,
            orig: None,
            yt_list: None,
            yt_sync: false,
            last_sync: None,
        }
    }
}

/// 依原始順序 `orig` 重新排列 `items`:不在 orig 裡的項目接在最後、維持相對順序;重複的項目依出現順序對應
pub(crate) fn restore_order(items: &[PathBuf], orig: &[PathBuf]) -> Vec<PathBuf> {
    let mut pos: HashMap<&PathBuf, Vec<usize>> = HashMap::new();
    for (i, p) in orig.iter().enumerate() {
        pos.entry(p).or_default().push(i);
    }
    let mut used: HashMap<&PathBuf, usize> = HashMap::new();
    let mut keyed: Vec<(usize, usize, &PathBuf)> = items
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let k = used.entry(p).or_insert(0);
            let key = pos.get(p).and_then(|v| v.get(*k).or(v.last())).copied().unwrap_or(usize::MAX);
            *k += 1;
            (key, n, p)
        })
        .collect();
    keyed.sort_by_key(|(k, n, _)| (*k, *n));
    keyed.into_iter().map(|(_, _, p)| p.clone()).collect()
}

/// YouTube 同步:遠端清單 `remote`(順序即最新順序)併進本機清單。
/// 本機順序保留;遠端已經沒有的項目移除;新增的接在最後。回傳 (新清單, 新增數, 移除數)
pub(crate) fn merge_sync(items: &[PathBuf], remote: &[PathBuf]) -> (Vec<PathBuf>, usize, usize) {
    let rset: std::collections::HashSet<&PathBuf> = remote.iter().collect();
    let mut out: Vec<PathBuf> = items.iter().filter(|p| rset.contains(*p)).cloned().collect();
    let removed = items.len() - out.len();
    let have: std::collections::HashSet<PathBuf> = out.iter().cloned().collect();
    let mut added = 0;
    for p in remote {
        if !have.contains(p) {
            out.push(p.clone());
            added += 1;
        }
    }
    (out, added, removed)
}

// ---- 存檔格式 ------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct FileTab {
    name: String,
    custom_name: bool,
    items: Vec<String>,
    /// YouTube watch 網址 → 標題
    titles: Vec<(String, String)>,
    idx: usize,
    /// 播放紀錄:已播放的項目、目前項目的播放位置
    played: Vec<String>,
    pos: f64,
    /// 原始順序(排序前)
    orig: Vec<String>,
    /// YouTube 清單同步
    yt_list: String,
    yt_music: bool,
    yt_sync: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct FileData {
    version: u32,
    /// 上次開著的是第幾個保存的分頁
    active: usize,
    tabs: Vec<FileTab>,
}

fn file_path() -> PathBuf {
    store::data_dir().join("playlists.json")
}

/// 讀回來的項目只接受:白名單協定的網址,或不像 mpv 特殊協定的絕對路徑。
/// (這些項目之後會直接交給 mpv 播放,不再經過 sanitize_inputs)
pub(crate) fn valid_item(s: &str) -> bool {
    if features::is_url(s) {
        return true;
    }
    !s.is_empty()
        && s.len() <= 32_768
        && !s.contains('\0')
        && !playlist::looks_like_scheme(s)
        && Path::new(s).is_absolute()
}

fn clip_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    features::clip_text(s.trim(), MAX_NAME)
}

/// 解析 playlists.json(另外抽出來方便測試)。不合格的分頁 / 項目丟棄,不讓整份失敗。
pub(crate) fn parse_file(text: &str) -> (Vec<Tab>, usize) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Ok(data) = serde_json::from_str::<FileData>(text) else { return (Vec::new(), 0) };
    let mut tabs = Vec::new();
    for ft in data.tabs.into_iter().take(MAX_TABS) {
        let items: Vec<PathBuf> = ft.items.iter().filter(|s| valid_item(s)).take(MAX_ITEMS).map(PathBuf::from).collect();
        let mut titles = HashMap::new();
        for (u, t) in ft.titles.into_iter().take(MAX_ITEMS) {
            // 標題只保留給清單裡、而且是 YouTube watch 網址的項目
            let is_watch = u
                .strip_prefix("https://www.youtube.com/watch?v=")
                .or_else(|| u.strip_prefix("https://music.youtube.com/watch?v="))
                .map(ytlist::valid_video_id)
                .unwrap_or(false);
            let p = PathBuf::from(&u);
            if is_watch && items.contains(&p) {
                titles.insert(p, features::clip_text(&t, 200));
            }
        }
        let name = clip_name(&ft.name);
        let idx = if items.is_empty() { 0 } else { ft.idx.min(items.len() - 1) };
        let mut tab = Tab {
            name: if name.is_empty() { t!("播放清單", "Playlist").into() } else { name },
            custom_name: ft.custom_name,
            saved: true,
            items,
            titles,
            idx,
            wt: false,
            played: Default::default(),
            last_pos: 0.0,
            orig: None,
            yt_list: None,
            yt_sync: false,
            last_sync: None,
        };
        // 播放紀錄:只留清單裡的項目
        let in_list: std::collections::HashSet<&PathBuf> = tab.items.iter().collect();
        tab.played = ft.played.iter().take(MAX_ITEMS).map(PathBuf::from).filter(|p| in_list.contains(p)).collect();
        tab.last_pos = if ft.pos.is_finite() && ft.pos > 0.0 && ft.pos < 86_400.0 * 7.0 { ft.pos } else { 0.0 };
        if !ft.orig.is_empty() {
            let o: Vec<PathBuf> = ft.orig.iter().filter(|s| valid_item(s)).take(MAX_ITEMS).map(PathBuf::from).collect();
            if !o.is_empty() {
                tab.orig = Some(o);
            }
        }
        if ytlist::valid_list_id(&ft.yt_list) {
            tab.yt_list = Some((ft.yt_list.clone(), ft.yt_music));
            tab.yt_sync = ft.yt_sync;
        }
        tabs.push(tab);
    }
    let active = data.active.min(tabs.len().saturating_sub(1));
    (tabs, active)
}

pub(crate) fn load() -> (Vec<Tab>, usize) {
    let path = file_path();
    let ok = std::fs::metadata(&path).map(|m| m.len() <= MAX_FILE).unwrap_or(false);
    if !ok {
        return (Vec::new(), 0);
    }
    match std::fs::read_to_string(&path) {
        Ok(t) => parse_file(&t),
        Err(_) => (Vec::new(), 0),
    }
}

fn to_file(tabs: &[&Tab], active: usize, keep_history: bool) -> FileData {
    FileData {
        version: 1,
        active,
        tabs: tabs
            .iter()
            .map(|t| FileTab {
                name: t.name.clone(),
                custom_name: t.custom_name,
                items: t.items.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                titles: t.titles.iter().map(|(p, s)| (p.to_string_lossy().into_owned(), s.clone())).collect(),
                idx: t.idx,
                played: if keep_history { t.played.iter().filter(|p| t.items.contains(p)).map(|p| p.to_string_lossy().into_owned()).collect() } else { Vec::new() },
                pos: if keep_history { t.last_pos } else { 0.0 },
                orig: t.orig.as_ref().map(|o| o.iter().map(|p| p.to_string_lossy().into_owned()).collect()).unwrap_or_default(),
                yt_list: t.yt_list.as_ref().map(|(l, _)| l.clone()).unwrap_or_default(),
                yt_music: t.yt_list.as_ref().is_some_and(|(_, m)| *m),
                yt_sync: t.yt_sync && t.yt_list.is_some(),
            })
            .collect(),
    }
}

impl App {
    /// 啟動時:還原保存的分頁;沒有就建一個空的
    pub(crate) fn init_tabs(&mut self) {
        // 保存的分頁只屬於第一個視窗;其他獨立視窗從空清單開始,避免多個視窗互相覆蓋 playlists.json
        let (tabs, active) = if crate::is_primary() { load() } else { (Vec::new(), 0) };
        if tabs.is_empty() {
            self.tabs = vec![Tab::new(t!("播放清單 1", "Playlist 1").into())];
            self.play_tab = 0;
        } else {
            self.tabs = tabs;
            self.play_tab = active;
            // 還原上次的清單,但不自動播放(點清單項目才播)
            let t = &self.tabs[active];
            self.playlist = t.items.clone();
            self.idx = t.idx;
            self.yt_titles = t.titles.clone();
        }
        self.view_tab = self.play_tab;
        self.pl_dirty = true;
        self.tabs_sig = self.tab_signature();
    }

    /// 把播放中分頁的即時資料(App 的 playlist 等)寫回 tabs[play_tab]
    pub(crate) fn sync_play_tab(&mut self) {
        let i = self.play_tab;
        if let Some(t) = self.tabs.get_mut(i) {
            t.items = self.playlist.clone();
            if t.idx != self.idx {
                t.last_pos = 0.0;
            }
            t.idx = self.idx;
            t.titles = self.yt_titles.clone();
            // 目前這一項的播放位置(正在播的就是 idx 那一項才記)
            if self.st.loaded && self.st.dur > 0.0 && self.cur_path.is_some() && self.cur_path.as_ref() == self.playlist.get(self.idx) {
                t.last_pos = if self.st.pos > 5.0 && self.st.pos < self.st.dur - 10.0 { self.st.pos } else { 0.0 };
            }
        }
    }

    /// 寫入 playlists.json(只寫勾了保存的分頁)
    pub(crate) fn save_tabs(&mut self) {
        self.sync_play_tab();
        if !crate::is_primary() {
            self.tabs_dirty = None;
            return;
        }
        let saved: Vec<&Tab> = self.tabs.iter().filter(|t| t.saved).collect();
        // active:播放中的分頁在保存的分頁裡是第幾個(不是保存的就 0)
        let active = self.tabs.iter().take(self.play_tab + 1).filter(|t| t.saved).count().saturating_sub(1);
        let data = to_file(&saved, if self.tabs.get(self.play_tab).map(|t| t.saved).unwrap_or(false) { active } else { 0 }, self.settings.pl_history);
        if let Ok(text) = serde_json::to_string(&data) {
            store::write_atomic(&file_path(), &text);
        }
        self.tabs_dirty = None;
        dbg_t(&format!("playlists saved: {} tabs", saved.len()));
    }

    /// 播放中的分頁內容的粗略指紋(長度、位置、標題數):變了而且是保存的分頁,就排程存檔
    fn tab_signature(&self) -> (usize, usize, usize) {
        (self.playlist.len(), self.idx, self.yt_titles.len())
    }

    /// 不是第一個視窗時,每 1.5 秒檢查一次第一個視窗是否已關閉;是的話接手
    pub(crate) fn promote_tick(&mut self, ctx: &egui::Context) {
        if crate::is_primary() {
            return;
        }
        if self.promote_check.elapsed() < Duration::from_millis(1500) {
            // 閒置時也要醒來檢查(eframe 沒有重繪就不會呼叫 logic)
            ctx.request_repaint_after(Duration::from_millis(1600));
            return;
        }
        self.promote_check = Instant::now();
        ctx.request_repaint_after(Duration::from_millis(1600));
        if crate::try_promote() {
            self.on_promoted();
        }
    }

    /// 成為第一個視窗:把 playlists.json 保存的分頁併進來(不遺失任何已保存的清單),開始手機遙控
    pub(crate) fn on_promoted(&mut self) {
        self.sync_play_tab();
        let (loaded, _) = load();
        let n = loaded.len();
        // 只有一個空白、沒保存的分頁:直接換掉,不留一個多餘的空分頁
        let only_empty = self.tabs.len() == 1 && self.tabs[0].items.is_empty() && !self.tabs[0].saved && self.playlist.is_empty();
        if only_empty && !loaded.is_empty() {
            self.tabs = loaded;
            self.play_tab = 0;
            self.view_tab = 0;
            let t = &self.tabs[0];
            self.playlist = t.items.clone();
            self.idx = t.idx;
            self.yt_titles = t.titles.clone();
        } else {
            let room = MAX_TABS.saturating_sub(self.tabs.len());
            self.tabs.extend(loaded.into_iter().take(room));
        }
        self.pl_dirty = true;
        self.tabs_sig = self.tab_signature();
        self.save_tabs();
        if crate::dbg_on() {
            eprintln!("[dbg] promoted to primary window (merged {n} saved tabs, now {} tabs)", self.tabs.len());
        }
        self.remote_init();
        // 自動截圖同時開很多個播放器,互相接手時不顯示(畫面才會每次一樣)
        if std::env::var_os("SP_DEBUG_OFFSCREEN").is_none() {
            self.osd(t!("此視窗已成為主視窗,可以保存播放清單", "This window is now the main window and can save playlists"));
        }
    }

    /// 每幀呼叫:保存的分頁有變動時,停止變動 2 秒後寫檔
    pub(crate) fn tabs_tick(&mut self) {
        self.track_played();
        self.yt_sync_tick();
        let sig = self.tab_signature();
        if sig != self.tabs_sig {
            self.tabs_sig = sig;
            if self.tabs.get(self.play_tab).map(|t| t.saved).unwrap_or(false) {
                self.tabs_dirty = Some(Instant::now());
            }
        }
        if let Some(t) = self.tabs_dirty {
            if t.elapsed() >= Duration::from_secs(2) {
                self.save_tabs();
            }
        }
    }

    /// 播放紀錄:播了 10 秒以上(或看完九成)的項目記為「已播放」;保存的分頁會定期存目前位置
    fn track_played(&mut self) {
        if !self.settings.pl_history || !self.st.loaded || self.st.dur <= 0.0 {
            return;
        }
        let Some(cur) = self.cur_path.clone() else { return };
        if self.playlist.get(self.idx) != Some(&cur) {
            return;
        }
        let Some(t) = self.tabs.get_mut(self.play_tab) else { return };
        if (self.st.pos >= 10.0 || self.st.pos >= self.st.dur * 0.9) && t.played.insert(cur) && t.saved {
            self.tabs_dirty = Some(Instant::now());
        }
        // 保存的分頁:播放中每 30 秒存一次位置(關閉程式時也會存)
        static LAST_POS_SAVE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        if t.saved && !self.st.paused {
            if let Ok(mut l) = LAST_POS_SAVE.lock() {
                if l.map(|x| x.elapsed() >= Duration::from_secs(30)).unwrap_or(true) {
                    *l = Some(Instant::now());
                    self.tabs_dirty.get_or_insert_with(Instant::now);
                }
            }
        }
    }

    /// 開啟這一項時,清單記住的播放位置(只用一次;只有保存的清單還原後的那一項)
    pub(crate) fn take_tab_pos(&mut self, path: &Path) -> Option<f64> {
        if !self.settings.pl_history {
            return None;
        }
        let t = self.tabs.get_mut(self.play_tab)?;
        if t.last_pos > 5.0 && t.items.get(t.idx).map(|p| p.as_path()) == Some(path) {
            let v = t.last_pos;
            t.last_pos = 0.0;
            return Some(v);
        }
        None
    }

    /// 清除目前正在看的分頁的播放紀錄
    pub(crate) fn clear_played(&mut self, tab: usize) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.played.clear();
            t.last_pos = 0.0;
            if t.saved {
                self.tabs_dirty = Some(Instant::now());
            }
            self.osd(t!("已清除播放紀錄", "Play history cleared"));
        }
    }

    /// 播放中的分頁換成全新的內容(開新檔案、資料夾、M3U、YouTube 清單):原始順序、播放紀錄、同步設定一併重置
    pub(crate) fn reset_tab_meta(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.play_tab) {
            t.orig = None;
            t.played.clear();
            t.last_pos = 0.0;
            t.yt_list = None;
            t.yt_sync = false;
        }
    }

    /// 還沒有原始順序時,把排序 / 手動調整之前的內容記下來
    fn ensure_orig(&mut self, tab: usize, items: &[PathBuf]) {
        if let Some(t) = self.tabs.get_mut(tab) {
            if t.orig.is_none() && items.len() > 1 {
                t.orig = Some(items.to_vec());
            }
        }
    }

    /// 恢復原始排序(排序、隨機、反轉、手動拖曳之前的順序;之後新增的項目接在最後)
    pub(crate) fn restore_original_order(&mut self, tab: usize) {
        let Some(orig) = self.tabs.get(tab).and_then(|t| t.orig.clone()) else {
            self.osd(t!("這個清單沒有可恢復的原始排序", "There is no original order to restore"));
            return;
        };
        let playing = tab == self.play_tab;
        let items: Vec<PathBuf> = if playing { self.playlist.clone() } else { self.tabs[tab].items.clone() };
        let sorted = restore_order(&items, &orig);
        if sorted == items {
            self.osd(t!("已經是原始排序", "Already in the original order"));
            return;
        }
        if playing {
            let cur = self.cur_path.clone().filter(|c| self.playlist.contains(c)).or_else(|| self.playlist.get(self.idx).cloned());
            self.playlist = sorted;
            self.idx = cur.and_then(|c| self.playlist.iter().position(|p| *p == c)).unwrap_or(0);
            self.start_prefetch_next();
        } else if let Some(t) = self.tabs.get_mut(tab) {
            let cur = t.items.get(t.idx).cloned();
            t.items = sorted;
            t.idx = cur.and_then(|c| t.items.iter().position(|p| *p == c)).unwrap_or(0);
        }
        self.pl_touched();
        self.pl_scroll_to_current = true;
        if self.tabs.get(tab).is_some_and(|t| t.saved) {
            self.tabs_dirty = Some(Instant::now());
        }
        self.osd(t!("已恢復原始排序", "Original order restored"));
    }

    // ---- YouTube 清單同步 ----

    /// 開始同步分頁 `tab` 的 YouTube 清單(背景讀取最新內容,讀完由 apply_yt_sync 併入)
    pub(crate) fn start_yt_sync(&mut self, tab: usize, manual: bool) {
        let Some((list, music)) = self.tabs.get(tab).and_then(|t| t.yt_list.clone()) else { return };
        if self.yt_sync_job.is_some() {
            if manual {
                self.osd(t!("正在同步,請稍候", "Already syncing, please wait"));
            }
            return;
        }
        let Some(ytdlp) = self.ytdlp.clone() else {
            if manual {
                self.osd(t!("同步 YouTube 清單需要 yt-dlp", "Syncing a YouTube playlist needs yt-dlp"));
            }
            return;
        };
        self.tabs[tab].last_sync = Some(Instant::now());
        static SYNC_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);
        let gen = SYNC_GEN.fetch_add(1, Ordering::Relaxed);
        self.yt_sync_job = Some((gen, list.clone()));
        dbg_t(&format!("yt sync start: tab {tab} list {list}"));
        let lr = ytlist::ListRef { list, video: None, music };
        ytlist::spawn_fetch(gen, lr, ytdlp, crate::features::tool_path("deno"), self.yt_cookie_args(), Arc::new(AtomicBool::new(false)), self.yt_tx.clone(), self.wake.clone());
        if manual {
            self.osd(t!("正在同步 YouTube 清單…", "Syncing the YouTube playlist…"));
        }
    }

    /// 開啟 / 切換到設定了自動同步的分頁時同步一次(之後每 30 分鐘最多一次)
    fn yt_sync_tick(&mut self) {
        if self.yt_sync_job.is_some() || self.ytdlp.is_none() || self.yt_loading {
            return;
        }
        for tab in [self.play_tab, self.view_tab] {
            let due = self.tabs.get(tab).is_some_and(|t| t.yt_list.is_some() && t.yt_sync && t.last_sync.map(|x| x.elapsed() >= Duration::from_secs(1800)).unwrap_or(true));
            if due {
                self.start_yt_sync(tab, false);
                return;
            }
        }
    }

    /// 同步結果:遠端沒有的項目移除、新增的接在最後,本機順序保留;原始順序更新成遠端的順序
    pub(crate) fn apply_yt_sync(&mut self, r: ytlist::Fetched) {
        if r.partial {
            return; // 第一頁:等完整清單
        }
        self.yt_sync_job = None;
        if let Some(e) = r.error {
            dbg_t(&format!("yt sync failed: {e}"));
            self.osd(tf!("同步 YouTube 清單失敗:{e}", "Syncing the YouTube playlist failed: {e}"));
            return;
        }
        if r.entries.is_empty() {
            return; // 讀到空的:不要把清單清掉
        }
        let Some(tab) = self.tabs.iter().position(|t| t.yt_list.as_ref().is_some_and(|(l, m)| *l == r.list.list && *m == r.list.music)) else { return };
        let remote: Vec<PathBuf> = r.entries.iter().map(|e| PathBuf::from(r.list.watch(&e.id))).collect();
        let playing = tab == self.play_tab;
        let items: Vec<PathBuf> = if playing { self.playlist.clone() } else { self.tabs[tab].items.clone() };
        let (merged, added, removed) = merge_sync(&items, &remote);
        let titles: HashMap<PathBuf, String> = r.entries.iter().map(|e| (PathBuf::from(r.list.watch(&e.id)), e.title.clone())).collect();
        dbg_t(&format!("yt sync done: +{added} -{removed} (remote {})", remote.len()));
        self.tabs[tab].orig = Some(remote);
        if added > 0 || removed > 0 {
            if playing {
                let cur = self.cur_path.clone().filter(|c| merged.contains(c)).or_else(|| self.playlist.get(self.idx).cloned());
                self.playlist = merged;
                self.yt_titles = titles;
                self.idx = cur.and_then(|c| self.playlist.iter().position(|p| *p == c)).unwrap_or(self.idx.min(self.playlist.len().saturating_sub(1)));
                self.start_prefetch_next();
            } else {
                let t = &mut self.tabs[tab];
                let cur = t.items.get(t.idx).cloned();
                t.items = merged;
                t.titles = titles;
                t.idx = cur.and_then(|c| t.items.iter().position(|p| *p == c)).unwrap_or(0);
            }
            self.pl_touched();
            if self.tabs[tab].saved {
                self.tabs_dirty = Some(Instant::now());
            }
            self.osd(tf!("已同步:新增 {added} 部、移除 {removed} 部", "Synced: {added} added, {removed} removed"));
        } else {
            // 標題可能改了
            if playing {
                self.yt_titles = titles;
            } else {
                self.tabs[tab].titles = titles;
            }
            self.pl_touched();
            if self.tabs[tab].saved {
                self.tabs_dirty = Some(Instant::now());
            }
            self.osd(t!("播放清單已是最新", "The playlist is up to date"));
        }
    }

    /// 開新檔案(取代播放中分頁)之前呼叫:播放中的分頁已保存時,改成另開一個新分頁播放,
    /// 不覆蓋使用者保存的清單。
    pub(crate) fn prepare_target_tab(&mut self) {
        if !self.tabs.get(self.play_tab).map(|t| t.saved).unwrap_or(false) {
            return;
        }
        if self.tabs.len() >= MAX_TABS {
            // 分頁太多:找一個沒保存的來用,都保存了就只好取代(不新增)
            if let Some(i) = self.tabs.iter().position(|t| !t.saved) {
                self.switch_play_tab(i);
            }
            return;
        }
        self.sync_play_tab();
        let n = self.tabs.len() + 1;
        self.tabs.push(Tab::new(tf!("播放清單 {n}", "Playlist {n}")));
        self.play_tab = self.tabs.len() - 1;
        self.view_tab = self.play_tab;
        self.playlist.clear();
        self.idx = 0;
        self.yt_titles.clear();
        self.pl_dirty = true;
        dbg_t(&format!("saved tab protected: opened new tab {}", self.play_tab));
    }

    /// 播放中分頁還沒被使用者命名時,依開啟的內容自動命名(資料夾名稱、YouTube 清單標題)
    pub(crate) fn auto_name_play_tab(&mut self, name: &str) {
        let name = clip_name(name);
        if let Some(t) = self.tabs.get_mut(self.play_tab) {
            if !t.custom_name && !name.is_empty() {
                t.name = name;
            }
        }
    }

    /// 換一個分頁當「播放中」:目前的清單寫回原分頁,載入新分頁的清單(不自動播放)
    pub(crate) fn switch_play_tab(&mut self, i: usize) {
        if i >= self.tabs.len() || i == self.play_tab {
            return;
        }
        self.sync_play_tab();
        // 原分頁還在讀取的 YouTube 清單不要寫進新的分頁
        self.cancel_yt_import();
        self.play_tab = i;
        let t = &self.tabs[i];
        self.playlist = t.items.clone();
        self.idx = t.idx.min(self.playlist.len().saturating_sub(1));
        self.yt_titles = t.titles.clone();
        self.pl_dirty = true;
        self.tabs_sig = self.tab_signature();
    }

    pub(crate) fn new_tab(&mut self) {
        if self.tabs.len() >= MAX_TABS {
            self.osd(tf!("分頁最多 {MAX_TABS} 個", "At most {MAX_TABS} tabs"));
            return;
        }
        let n = self.tabs.len() + 1;
        self.tabs.push(Tab::new(tf!("播放清單 {n}", "Playlist {n}")));
        self.view_tab = self.tabs.len() - 1;
        self.pl_dirty = true;
    }

    pub(crate) fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let was_saved = self.tabs[i].saved;
        if self.tabs.len() == 1 {
            // 最後一個分頁:清空,不刪除
            self.tabs[0] = Tab::new(t!("播放清單 1", "Playlist 1").into());
            if self.play_tab == 0 {
                self.playlist.clear();
                self.idx = 0;
                self.yt_titles.clear();
            }
        } else if i == self.play_tab {
            // 關閉播放中的分頁:正在播的影片繼續播,清單改用相鄰的分頁
            self.tabs.remove(i);
            self.play_tab = i.min(self.tabs.len() - 1);
            let t = &self.tabs[self.play_tab];
            self.playlist = t.items.clone();
            self.yt_titles = t.titles.clone();
            self.idx = self.cur_path.as_ref().and_then(|c| self.playlist.iter().position(|p| p == c)).unwrap_or(t.idx);
            self.cancel_prefetch();
        } else {
            self.tabs.remove(i);
            if self.play_tab > i {
                self.play_tab -= 1;
            }
        }
        self.view_tab = self.view_tab.min(self.tabs.len() - 1);
        if self.view_tab == i && i != self.play_tab {
            self.view_tab = self.play_tab;
        }
        self.pl_dirty = true;
        self.tabs_sig = self.tab_signature();
        if was_saved {
            self.save_tabs();
        }
    }

    pub(crate) fn set_tab_saved(&mut self, i: usize, saved: bool) {
        if !crate::is_primary() {
            self.osd(t!("只有第一個播放器視窗可以保存播放清單", "Only the first player window can save playlists"));
            return;
        }
        if let Some(t) = self.tabs.get_mut(i) {
            t.saved = saved;
        }
        self.save_tabs();
        self.osd(if saved { t!("已保存這個播放清單,下次開啟時會還原", "This playlist is saved and will be restored next time") } else { t!("已取消保存這個播放清單", "This playlist is no longer saved") });
    }

    pub(crate) fn rename_tab(&mut self, i: usize, name: &str) {
        let name = clip_name(name);
        if name.is_empty() {
            return;
        }
        let saved = match self.tabs.get_mut(i) {
            Some(t) => {
                t.name = name;
                t.custom_name = true;
                t.saved
            }
            None => return,
        };
        if saved {
            self.save_tabs();
        }
    }

    /// 清單視窗顯示的分頁的內容:(項目, 標題, 播放中的索引——只有顯示的就是播放中分頁時才有)
    pub(crate) fn view_list(&self) -> (&[PathBuf], &HashMap<PathBuf, String>, Option<usize>) {
        if self.view_tab == self.play_tab {
            (&self.playlist, &self.yt_titles, Some(self.idx))
        } else {
            let t = &self.tabs[self.view_tab];
            (&t.items, &t.titles, None)
        }
    }

    /// 排序清單視窗正在看的分頁。時間排序在背景讀檔案時間,完成後由 poll_sort 套用。
    pub(crate) fn sort_view_tab(&mut self, key: sort::SortKey) {
        let tab = self.view_tab;
        let (items, titles, _) = self.view_list();
        if items.len() < 2 {
            return;
        }
        let (items, titles) = (items.to_vec(), titles.clone());
        if !key.needs_io() {
            let sorted = sort::sort_items(items.clone(), &titles, key, &HashMap::new(), sort::seed());
            self.apply_sort(SortDone { tab, key, original: items, sorted });
            return;
        }
        if self.sort_busy {
            return; // 上一次還在讀
        }
        self.sort_busy = true;
        self.osd(t!("正在讀取檔案時間…", "Reading file times…"));
        let (tx, wake) = (self.sort_tx.clone(), self.wake.clone());
        let _ = std::thread::Builder::new().name("sort".into()).spawn(move || {
            let t0 = Instant::now();
            let times = sort::collect_times(&items);
            let sorted = sort::sort_items(items.clone(), &titles, key, &times, 0);
            dbg_t(&format!("sort by {:?}: {} items, times read in {:.0} ms", key, items.len(), t0.elapsed().as_secs_f64() * 1000.0));
            let _ = tx.send(SortDone { tab, key, original: items, sorted });
            wake();
        });
    }

    pub(crate) fn poll_sort(&mut self) {
        while let Ok(d) = self.sort_rx.try_recv() {
            self.sort_busy = false;
            self.apply_sort(d);
        }
    }

    /// 套用排序結果:分頁內容在排序期間沒變才套用;正在播 / 記住的那一項跟著移到新位置
    fn apply_sort(&mut self, d: SortDone) {
        let unchanged = if d.tab == self.play_tab {
            self.playlist == d.original
        } else {
            self.tabs.get(d.tab).map(|t| t.items == d.original).unwrap_or(false)
        };
        if !unchanged {
            self.osd(t!("清單在排序期間有變更,已取消排序", "The list changed while sorting; sorting cancelled"));
            return;
        }
        self.ensure_orig(d.tab, &d.original);
        if d.tab == self.play_tab {
            // 正在播的那一項(沒在播就用清單記住的位置)
            let cur = self.cur_path.clone().filter(|c| self.playlist.contains(c)).or_else(|| self.playlist.get(self.idx).cloned());
            self.playlist = d.sorted;
            self.idx = cur.and_then(|c| self.playlist.iter().position(|p| *p == c)).unwrap_or(0);
            // 「下一部」換了:重新預先解析
            self.start_prefetch_next();
        } else if let Some(t) = self.tabs.get_mut(d.tab) {
            let cur = t.items.get(t.idx).cloned();
            t.items = d.sorted;
            t.idx = cur.and_then(|c| t.items.iter().position(|p| *p == c)).unwrap_or(0);
        }
        self.pl_dirty = true;
        self.pl_scroll_to_current = true;
        if self.tabs.get(d.tab).map(|t| t.saved).unwrap_or(false) {
            self.tabs_dirty = Some(Instant::now());
        }
        self.osd(match d.key {
            sort::SortKey::Random => t!("已隨機排序", "Shuffled").to_string(),
            sort::SortKey::Reverse => t!("已反轉順序", "Order reversed").to_string(),
            k => tf!("已依{}排序", "Sorted by {}", k.label()),
        });
    }

    /// 在清單視窗點了某分頁的第 i 項
    /// 播放中清單的版本號:分頁、清單內容(含順序)、標題數的雜湊。最多每 0.5 秒重算一次。
    /// 手機遙控與一起看用它判斷清單有沒有變(1.3.0)。
    pub(crate) fn pl_rev(&mut self) -> u64 {
        use std::hash::{Hash, Hasher};
        if let Some((t, v)) = self.pl_rev_cache {
            if t.elapsed() < Duration::from_millis(500) {
                return v;
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.play_tab.hash(&mut h);
        self.playlist.hash(&mut h);
        self.yt_titles.len().hash(&mut h);
        let v = h.finish();
        self.pl_rev_cache = Some((Instant::now(), v));
        v
    }

    /// 清單被改過:下次 pl_rev 立刻重算
    pub(crate) fn pl_touched(&mut self) {
        self.pl_rev_cache = None;
        self.pl_dirty = true;
    }

    /// 刪除分頁 `tab` 的第 i 項。播放中的項目被刪除時繼續播放,「下一個」接原本的下一項。
    pub(crate) fn tab_remove(&mut self, tab: usize, i: usize) -> bool {
        let playing = tab == self.play_tab;
        let (items, idx, titles) = if playing {
            (&mut self.playlist, &mut self.idx, &mut self.yt_titles)
        } else {
            match self.tabs.get_mut(tab) {
                Some(t) => (&mut t.items, &mut t.idx, &mut t.titles),
                None => return false,
            }
        };
        let Some(p) = vec_remove(items, idx, i, playing) else { return false };
        if !items.contains(&p) {
            titles.remove(&p);
        }
        self.after_tab_edit(tab);
        true
    }

    /// 把分頁 `tab` 的第 from 項移到第 to 項的位置
    pub(crate) fn tab_move(&mut self, tab: usize, from: usize, to: usize) -> bool {
        let snapshot: Vec<PathBuf> = if tab == self.play_tab { self.playlist.clone() } else { self.tabs.get(tab).map(|t| t.items.clone()).unwrap_or_default() };
        self.ensure_orig(tab, &snapshot);
        let (items, idx) = if tab == self.play_tab {
            (&mut self.playlist, &mut self.idx)
        } else {
            match self.tabs.get_mut(tab) {
                Some(t) => (&mut t.items, &mut t.idx),
                None => return false,
            }
        };
        if !vec_move(items, idx, from, to) {
            return false;
        }
        self.after_tab_edit(tab);
        true
    }

    fn after_tab_edit(&mut self, tab: usize) {
        if self.tabs.get(tab).is_some_and(|t| t.saved) {
            self.tabs_dirty = Some(Instant::now());
        }
        self.pl_touched();
    }

    pub(crate) fn play_from_view(&mut self, i: usize) {
        // 一起看的鏡像分頁:請主持人播放
        if self.wt_intercept_play(self.view_tab, i) {
            return;
        }
        if self.view_tab != self.play_tab {
            let v = self.view_tab;
            self.switch_play_tab(v);
        }
        self.play_index(i);
    }
}

/// 刪除第 i 項並調整目前位置 idx。`playing`:idx 是正在播放的項目,刪掉它時 idx 退一格,
/// 讓「下一個」接原本的下一項。
pub(crate) fn vec_remove<T>(items: &mut Vec<T>, idx: &mut usize, i: usize, playing: bool) -> Option<T> {
    if i >= items.len() {
        return None;
    }
    let p = items.remove(i);
    if i < *idx || (playing && i == *idx && i > 0) {
        *idx -= 1;
    }
    *idx = (*idx).min(items.len().saturating_sub(1));
    Some(p)
}

/// 第 from 項移到第 to 項的位置,idx 跟著原本的項目
pub(crate) fn vec_move<T>(items: &mut Vec<T>, idx: &mut usize, from: usize, to: usize) -> bool {
    let n = items.len();
    if from >= n || to >= n || from == to {
        return false;
    }
    let p = items.remove(from);
    items.insert(to, p);
    *idx = moved_index(*idx, from, to);
    true
}

/// 第 from 項移到 to 之後,原本在 i 的項目現在在哪裡
pub(crate) fn moved_index(i: usize, from: usize, to: usize) -> usize {
    if i == from {
        to
    } else if from < i && i <= to {
        i - 1
    } else if to <= i && i < from {
        i + 1
    } else {
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_index_follows_item() {
        // [a b c d e],播放 c(2)
        assert_eq!(moved_index(2, 2, 4), 4);
        assert_eq!(moved_index(2, 0, 3), 1); // a 移到 c 之後
        assert_eq!(moved_index(2, 4, 0), 3); // e 移到最前面
        assert_eq!(moved_index(2, 3, 4), 2);
        let mut v = vec!['a', 'b', 'c', 'd', 'e'];
        for (from, to) in [(0, 3), (4, 1), (2, 2), (1, 0)] {
            let cur = 2;
            let x = v[cur];
            let p = v.remove(from);
            v.insert(to, p);
            assert_eq!(v[moved_index(cur, from, to)], x);
        }
    }

    #[test]
    fn saved_items_are_validated() {
        assert!(valid_item(r"C:\Videos\a.mp4"));
        assert!(valid_item(r"\\server\share\a.mkv"));
        assert!(valid_item("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(!valid_item("av://dshow:video=cam"));
        assert!(!valid_item("lavfi://testsrc"));
        assert!(!valid_item("edl://C:/a.mp4,0,10"));
        assert!(!valid_item("file:///C:/a.mp4"));
        assert!(!valid_item("relative\\a.mp4"));
        assert!(!valid_item(""));
        assert!(!valid_item("C:\\a\0b.mp4"));
    }

    #[test]
    fn parse_drops_bad_entries_and_clamps() {
        let json = r#"{"version":1,"active":9,"tabs":[
            {"name":"My list\u0007","custom_name":true,
             "items":["C:\\v\\a.mp4","lavfi://x","https://www.youtube.com/watch?v=dQw4w9WgXcQ","https://music.youtube.com/watch?v=lYBUbBu4W08","rel.mp4"],
             "titles":[["https://www.youtube.com/watch?v=dQw4w9WgXcQ","Song"],
                       ["https://music.youtube.com/watch?v=lYBUbBu4W08","Music"],
                       ["https://evil.example/watch?v=dQw4w9WgXcQ","Bad"],
                       ["https://www.youtube.com/watch?v=aaaaaaaaaaa","Not in list"]],
             "idx":99},
            {"name":"","items":[]}
        ]}"#;
        let (tabs, active) = parse_file(json);
        assert_eq!(tabs.len(), 2);
        assert_eq!(active, 1); // 夾到範圍內
        let t = &tabs[0];
        assert_eq!(t.name, "My list"); // 控制字元移除
        assert!(t.custom_name && t.saved);
        assert_eq!(t.items.len(), 3); // lavfi:// 與相對路徑丟棄
        assert_eq!(t.idx, 2); // 夾到範圍內
        assert_eq!(t.titles.len(), 2); // 只留清單裡的 YouTube / YouTube Music 標題
        assert_eq!(tabs[1].name, "播放清單"); // 空名稱補預設
        // 壞檔、BOM
        assert!(parse_file("not json").0.is_empty());
        assert_eq!(parse_file("\u{feff}{\"tabs\":[{\"name\":\"x\"}]}").0.len(), 1);
    }

    #[test]
    fn round_trip() {
        let mut t = Tab::new("A".into());
        t.saved = true;
        t.items = vec![PathBuf::from(r"C:\v\1.mp4"), PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ")];
        t.titles.insert(PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), "Song".into());
        t.idx = 1;
        let text = serde_json::to_string(&to_file(&[&t], 0, true)).unwrap();
        let (back, _) = parse_file(&text);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].items, t.items);
        assert_eq!(back[0].idx, 1);
        assert_eq!(back[0].titles.len(), 1);
    }

    #[test]
    fn restore_order_puts_new_items_last() {
        let p = |s: &str| PathBuf::from(format!("C:/v/{s}.mp4"));
        let orig = vec![p("a"), p("b"), p("c"), p("d")];
        // 排序後 + 新增 e
        let now = vec![p("d"), p("b"), p("e"), p("a"), p("c")];
        assert_eq!(restore_order(&now, &orig), vec![p("a"), p("b"), p("c"), p("d"), p("e")]);
        // 刪掉的項目不會跑回來;重複項目維持兩份
        let now = vec![p("c"), p("a"), p("c")];
        assert_eq!(restore_order(&now, &orig), vec![p("a"), p("c"), p("c")]);
    }

    #[test]
    fn sync_merge_keeps_local_order() {
        let p = |s: &str| PathBuf::from(s);
        let items = vec![p("c"), p("a"), p("x"), p("b")];
        let remote = vec![p("a"), p("b"), p("c"), p("n1"), p("n2")];
        let (m, add, rem) = merge_sync(&items, &remote);
        assert_eq!(m, vec![p("c"), p("a"), p("b"), p("n1"), p("n2")]);
        assert_eq!((add, rem), (2, 1));
        assert_eq!(merge_sync(&remote, &remote), (remote.clone(), 0, 0));
    }

    #[test]
    fn history_round_trip() {
        let mk = |n: &str| PathBuf::from(format!("C:/v/{n}.mp4"));
        let mut t = Tab::new("A".into());
        t.saved = true;
        t.items = vec![mk("1"), mk("2")];
        t.played.insert(mk("1"));
        t.played.insert(mk("gone")); // 不在清單裡:不保存
        t.last_pos = 123.5;
        t.idx = 1;
        t.orig = Some(vec![mk("2"), mk("1")]);
        t.yt_list = Some(("PLabcdefghij".into(), true));
        t.yt_sync = true;
        let text = serde_json::to_string(&to_file(&[&t], 0, true)).unwrap();
        let (back, _) = parse_file(&text);
        let b = &back[0];
        assert_eq!(b.played.len(), 1);
        assert_eq!(b.last_pos, 123.5);
        assert_eq!(b.orig.as_ref().unwrap().len(), 2);
        assert_eq!(b.yt_list, Some(("PLabcdefghij".into(), true)));
        assert!(b.yt_sync);
        // 關閉「記憶播放紀錄」:不保存
        let off = serde_json::to_string(&to_file(&[&t], 0, false)).unwrap();
        let (back, _) = parse_file(&off);
        assert!(back[0].played.is_empty() && back[0].last_pos == 0.0);
    }
}
