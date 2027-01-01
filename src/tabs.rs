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
//! - 接續播放(首頁 / 播放記錄、冷啟動時開啟看到一半的檔案)沿用原本就有這個檔案的分頁,不另開分頁
//!   (`continue_path`)。沒保存的清單關閉程式後從分頁列消失,但最近播放的那一份另外記在 last_playlist.json,
//!   從它裡面的檔案接續播放時整份還原。重新啟動程式則由 restart-<號碼>.json 原樣交接所有分頁。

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

/// YouTube 播放清單同步時的排序方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YtSyncOrder {
    /// 保留本機順序,新歌依 YouTube 清單中的位置插入
    #[default]
    InsertByPosition,
    /// 完全依 YouTube 清單最新順序排列
    Remote,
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
    /// 已經播放過的項目(清單裡顯示標記;開啟「記憶播放進度」時隨清單保存)
    pub played: std::collections::HashSet<PathBuf>,
    /// 此清單獨立設定:是否記憶已播歌曲(開啟時只記曲目、不記單首秒數,點選歌曲一律從頭播放)
    pub remember_progress: bool,
    /// 此清單獨立設定:自動播放時是否跳過已播過的歌曲(僅 remember_progress 開啟時生效)
    pub skip_played: bool,
    /// 目前這一項(idx)上次播到的位置(秒;remember_progress 開啟時不使用)
    pub last_pos: f64,
    /// 排序 / 手動調整之前的原始順序(「恢復原始排序」用)
    pub orig: Option<Vec<PathBuf>>,
    /// 匯入自 YouTube / YouTube Music 播放清單:(清單 ID, 是不是 YouTube Music)
    pub yt_list: Option<(String, bool)>,
    /// 開啟時自動同步最新內容
    pub yt_sync: bool,
    /// 同步時的排序方式
    pub yt_sync_order: YtSyncOrder,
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
            remember_progress: false,
            skip_played: false,
            last_pos: 0.0,
            orig: None,
            yt_list: None,
            yt_sync: false,
            yt_sync_order: YtSyncOrder::default(),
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
/// - `YtSyncOrder::Remote`:直接依遠端順序排列
/// - `YtSyncOrder::InsertByPosition`:保留既有項目的本機順序,移除遠端已沒有的項目,
///   新加入的項目依其在遠端的位置插入(排在所有舊曲之前就插最上面、最後就接最底下、中間則接在前一首舊曲之後)
///
/// 回傳 (新清單, 新增數, 移除數)
pub(crate) fn merge_sync(items: &[PathBuf], remote: &[PathBuf], order: YtSyncOrder) -> (Vec<PathBuf>, usize, usize) {
    let rset: std::collections::HashSet<&PathBuf> = remote.iter().collect();
    let mut out: Vec<PathBuf> = items.iter().filter(|p| rset.contains(*p)).cloned().collect();
    let removed = items.len() - out.len();
    let have: std::collections::HashSet<PathBuf> = out.iter().cloned().collect();
    if order == YtSyncOrder::Remote {
        let added = remote.iter().filter(|p| !have.contains(*p)).count();
        return (remote.to_vec(), added, removed);
    }
    if out.is_empty() {
        return (remote.to_vec(), remote.len(), removed);
    }
    let last_existing = remote.iter().rposition(|p| have.contains(p)).unwrap_or(0);
    let mut added = 0usize;
    let mut seen_new: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut anchor: Option<&PathBuf> = None;
    let mut i = 0usize;
    while i < remote.len() {
        if have.contains(&remote[i]) {
            anchor = Some(&remote[i]);
            i += 1;
            continue;
        }
        // 收集這一段連續的新歌(依遠端順序維持相對排列)
        let mut run = Vec::new();
        let mut j = i;
        while j < remote.len() && !have.contains(&remote[j]) {
            if seen_new.insert(remote[j].clone()) {
                run.push(remote[j].clone());
            }
            j += 1;
        }
        added += run.len();
        if !run.is_empty() {
            if anchor.is_none() {
                // 位於遠端所有既有項目之前(例如網頁版加在最上面)→ 插到最前面
                out.splice(0..0, run);
            } else if i > last_existing {
                // 位於遠端所有既有項目之後 → 接在最後面
                out.extend(run);
            } else if let Some(pos) = anchor.and_then(|a| out.iter().position(|x| x == a)) {
                out.splice(pos + 1..pos + 1, run);
            } else {
                out.extend(run);
            }
        }
        i = j;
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
    /// 播放紀錄:已播放的項目、目前項目的播放位置、各清單獨立記憶進度與自動跳過已播設定
    played: Vec<String>,
    remember_progress: Option<bool>,
    skip_played: bool,
    pos: f64,
    /// 原始順序(排序前)
    orig: Vec<String>,
    /// YouTube 清單同步
    yt_list: String,
    yt_music: bool,
    yt_sync: bool,
    yt_sync_order: YtSyncOrder,
    /// 沒有勾選保存的分頁(只出現在重新啟動交接檔與 last_playlist.json)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unsaved: bool,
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

/// 重新啟動時交給新程式的分頁(每個視窗號碼各一份,讀完就刪)
fn restart_path() -> PathBuf {
    store::data_dir().join(format!("restart-{}.json", crate::instance_slot()))
}

/// 最近播放的、沒有保存的清單
fn last_list_path() -> PathBuf {
    store::data_dir().join("last_playlist.json")
}

/// `p` 在清單裡的位置;重複出現時優先用清單記住的那一項
fn index_in(items: &[PathBuf], idx: usize, p: &Path) -> Option<usize> {
    if items.get(idx).is_some_and(|x| x == p) {
        return Some(idx);
    }
    items.iter().position(|x| x == p)
}

/// 清單就是「某個資料夾裡的檔案」(沒有重新排序過):重新開啟其中一個檔案就會得到最新的同一份清單,不必另外記
fn is_folder_listing(t: &Tab) -> bool {
    let dir = t.items.first().and_then(|p| p.parent());
    t.orig.is_none() && t.items.iter().all(|p| !is_url_path(p) && p.parent() == dir)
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
        let in_list: std::collections::HashSet<&PathBuf> = items.iter().collect();
        for (u, t) in ft.titles.into_iter().take(MAX_ITEMS) {
            // 標題只保留給清單裡、而且是 YouTube watch 網址的項目
            let is_watch = u
                .strip_prefix("https://www.youtube.com/watch?v=")
                .or_else(|| u.strip_prefix("https://music.youtube.com/watch?v="))
                .map(ytlist::valid_video_id)
                .unwrap_or(false);
            let p = PathBuf::from(&u);
            if is_watch && in_list.contains(&p) {
                titles.insert(p, features::clip_text(&t, 200));
            }
        }
        let name = clip_name(&ft.name);
        let idx = if items.is_empty() { 0 } else { ft.idx.min(items.len() - 1) };
        let mut tab = Tab {
            name: if name.is_empty() { t!("播放清單", "Playlist").into() } else { name },
            custom_name: ft.custom_name,
            saved: !ft.unsaved,
            items,
            titles,
            idx,
            wt: false,
            played: Default::default(),
            remember_progress: false,
            skip_played: false,
            last_pos: 0.0,
            orig: None,
            yt_list: None,
            yt_sync: false,
            yt_sync_order: YtSyncOrder::default(),
            last_sync: None,
        };
        // 播放紀錄:只留清單裡的項目
        let in_list: std::collections::HashSet<&PathBuf> = tab.items.iter().collect();
        tab.played = ft.played.iter().take(MAX_ITEMS).map(PathBuf::from).filter(|p| in_list.contains(p)).collect();
        // 舊檔沒有 remember_progress 欄位時,若原本就有已播紀錄則推斷為開啟,否則關閉
        tab.remember_progress = ft.remember_progress.unwrap_or(!tab.played.is_empty());
        tab.skip_played = ft.skip_played && tab.remember_progress;
        tab.last_pos = if !tab.remember_progress && ft.pos.is_finite() && ft.pos > 0.0 && ft.pos < 86_400.0 * 7.0 { ft.pos } else { 0.0 };
        if !ft.orig.is_empty() {
            let o: Vec<PathBuf> = ft.orig.iter().filter(|s| valid_item(s)).take(MAX_ITEMS).map(PathBuf::from).collect();
            if !o.is_empty() {
                tab.orig = Some(o);
            }
        }
        if ytlist::valid_list_id(&ft.yt_list) {
            tab.yt_list = Some((ft.yt_list.clone(), ft.yt_music));
            tab.yt_sync = ft.yt_sync;
            tab.yt_sync_order = ft.yt_sync_order;
        }
        tabs.push(tab);
    }
    let active = data.active.min(tabs.len().saturating_sub(1));
    (tabs, active)
}

/// playlists.json 在,但讀不到或看不懂:第一次覆寫之前先留一份
static KEEP_OLD: AtomicBool = AtomicBool::new(false);

pub(crate) fn load() -> (Vec<Tab>, usize) {
    let path = file_path();
    let text = store::read_data(&path, MAX_FILE).ok().flatten();
    let bad = !text.as_deref().is_some_and(|t| serde_json::from_str::<FileData>(t).is_ok()) && path.exists();
    KEEP_OLD.store(bad, Ordering::Relaxed);
    text.map(|t| parse_file(&t)).unwrap_or_default()
}

fn load_from(path: &Path) -> (Vec<Tab>, usize) {
    store::read_data(path, MAX_FILE).ok().flatten().map(|t| parse_file(&t)).unwrap_or_default()
}

fn tab_to_file(
    t: &Tab,
    items: &[PathBuf],
    idx: usize,
    titles: &HashMap<PathBuf, String>,
    last_pos: f64,
    keep_history: bool,
) -> FileTab {
    let in_list: std::collections::HashSet<&PathBuf> = if t.remember_progress {
        items.iter().collect()
    } else {
        Default::default()
    };
    FileTab {
        name: t.name.clone(),
        custom_name: t.custom_name,
        items: items.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        titles: titles.iter().map(|(p, s)| (p.to_string_lossy().into_owned(), s.clone())).collect(),
        idx,
        played: if t.remember_progress { t.played.iter().filter(|p| in_list.contains(p)).map(|p| p.to_string_lossy().into_owned()).collect() } else { Vec::new() },
        remember_progress: Some(t.remember_progress),
        skip_played: t.skip_played && t.remember_progress,
        pos: if t.remember_progress || !keep_history { 0.0 } else { last_pos },
        orig: t.orig.as_ref().map(|o| o.iter().map(|p| p.to_string_lossy().into_owned()).collect()).unwrap_or_default(),
        yt_list: t.yt_list.as_ref().map(|(l, _)| l.clone()).unwrap_or_default(),
        yt_music: t.yt_list.as_ref().is_some_and(|(_, m)| *m),
        yt_sync: t.yt_sync && t.yt_list.is_some(),
        yt_sync_order: t.yt_sync_order,
        unsaved: !t.saved,
    }
}

fn to_file(tabs: &[&Tab], active: usize, keep_history: bool) -> FileData {
    FileData {
        version: 1,
        active,
        tabs: tabs.iter().map(|t| tab_to_file(t, &t.items, t.idx, &t.titles, t.last_pos, keep_history)).collect(),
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

    /// 把 tabs[play_tab] 的內容載入成播放中的清單(不自動播放)
    fn load_play_tab(&mut self) {
        let t = &self.tabs[self.play_tab];
        self.playlist = t.items.clone();
        self.idx = t.idx.min(self.playlist.len().saturating_sub(1));
        self.yt_titles = t.titles.clone();
        self.pl_dirty = true;
        self.pl_scroll_to_current = true;
        self.tabs_sig = self.tab_signature();
    }

    // ---- 接續播放:沿用原本的清單 ----

    /// 重新啟動之前:把所有分頁(含沒保存的)寫成交接檔。「一起看」的鏡像分頁不寫
    pub(crate) fn save_restart_tabs(&mut self) {
        self.sync_play_tab();
        let path = restart_path();
        if self.tabs.get(self.play_tab).is_none_or(|t| t.wt) {
            let _ = std::fs::remove_file(path);
            return;
        }
        let tabs: Vec<&Tab> = self.tabs.iter().filter(|t| !t.wt).collect();
        let active = self.tabs[..self.play_tab].iter().filter(|t| !t.wt).count();
        if let Ok(text) = serde_json::to_string(&to_file(&tabs, active, true)) {
            store::write_atomic(&path, &text);
        }
    }

    /// 重新啟動之後:還原交接檔裡的分頁,並接著播 `file`(重新啟動前正在播的)。
    /// 傳回 false = `file` 不在還原的清單裡(或沒有交接檔),由呼叫端照一般方式開啟
    pub(crate) fn restore_restart_tabs(&mut self, file: Option<&Path>) -> bool {
        let path = restart_path();
        let (mut tabs, active) = load_from(&path);
        let _ = std::fs::remove_file(&path);
        if tabs.is_empty() {
            return false;
        }
        // 沒有接手到第一個視窗的號碼:不能寫 playlists.json,當成沒保存的分頁
        if !crate::is_primary() {
            tabs.iter_mut().for_each(|t| t.saved = false);
        }
        self.tabs = tabs;
        self.play_tab = active;
        self.view_tab = active;
        self.load_play_tab();
        dbg_t(&format!("restart: restored {} tabs, playing tab {active} ({} items)", self.tabs.len(), self.playlist.len()));
        let Some(p) = file else { return true };
        match index_in(&self.playlist, self.idx, p) {
            Some(i) => {
                self.play_index(i);
                true
            }
            None => false,
        }
    }

    /// 有 `p` 的分頁:(分頁, 第幾項)。播放中的分頁優先,其次是記住的位置就是 `p` 的分頁
    fn find_in_tabs(&self, p: &Path) -> Option<(usize, usize)> {
        if let Some(i) = index_in(&self.playlist, self.idx, p) {
            return Some((self.play_tab, i));
        }
        let others = || self.tabs.iter().enumerate().filter(|(n, t)| *n != self.play_tab && !t.wt);
        others()
            .find(|(_, t)| t.items.get(t.idx).is_some_and(|x| x == p))
            .or_else(|| others().find(|(_, t)| t.items.iter().any(|x| x == p)))
            .and_then(|(n, t)| Some((n, index_in(&t.items, t.idx, p)?)))
    }

    fn play_in_tab(&mut self, tab: usize, i: usize) {
        if tab != self.play_tab {
            // 正在背景建立的資料夾清單屬於原本的分頁
            self.scan_gen += 1;
            self.scanning = false;
            self.switch_play_tab(tab);
        }
        self.view_tab = tab;
        self.pl_scroll_to_current = true;
        dbg_t(&format!("continue in tab {tab}, item {i}"));
        self.play_index(i);
    }

    /// 從首頁 / 播放記錄接續播放:沿用原本就有這個檔案的分頁,其次是上次沒保存的清單;都沒有才照一般方式開啟
    pub(crate) fn continue_path(&mut self, p: PathBuf) {
        // 一起看(加入的人):照舊請主持人加入
        if self.tabs.get(self.play_tab).is_some_and(|t| t.wt) {
            self.open_paths(vec![p], false);
            return;
        }
        if let Some((tab, i)) = self.find_in_tabs(&p) {
            self.play_in_tab(tab, i);
            return;
        }
        if let Some(t) = load_from(&last_list_path()).0.into_iter().next().filter(|t| t.items.contains(&p)) {
            self.prepare_target_tab();
            // 分頁全滿而且都保存了:不能覆蓋
            if self.tabs.get(self.play_tab).is_some_and(|t| !t.saved) {
                self.cancel_yt_import();
                self.scan_gen += 1;
                self.scanning = false;
                let i = index_in(&t.items, t.idx, &p).unwrap_or(0);
                self.tabs[self.play_tab] = Tab { saved: false, ..t };
                self.load_play_tab();
                self.play_in_tab(self.play_tab, i);
                return;
            }
        }
        self.open_paths(vec![p], false);
    }

    /// 冷啟動時命令列只有一個檔案(檔案總管點兩下):它是某個保存的清單播到一半的項目,就在那個清單接著播。
    /// 傳回 false = 不是接續播放,照一般方式開啟
    pub(crate) fn continue_on_start(&mut self, files: &[PathBuf]) -> bool {
        let [p] = files else { return false };
        let Some((tab, i)) = self.find_in_tabs(p) else { return false };
        let current = self.tabs[tab].idx == i;
        if !current && self.resume.get(&p.to_string_lossy()).is_none() {
            return false;
        }
        self.play_in_tab(tab, i);
        true
    }

    /// 記下播放中、沒保存的清單,下次從裡面的檔案接續播放時還原。單純的資料夾清單不記(重新掃描才會有新檔案)
    fn save_last_list(&mut self) {
        self.last_list_dirty = None;
        if !self.settings.history_enabled {
            return;
        }
        self.sync_play_tab();
        let Some(t) = self.tabs.get(self.play_tab).filter(|t| !t.saved && !t.wt && t.items.len() > 1 && !is_folder_listing(t)) else { return };
        if let Ok(text) = serde_json::to_string(&to_file(&[t], 0, self.settings.pl_history)) {
            store::write_atomic(&last_list_path(), &text);
            dbg_t(&format!("last playlist remembered: {} items", t.items.len()));
        }
    }

    /// 清除播放記錄 / 續播記錄時一併刪除
    pub(crate) fn forget_last_list(&mut self) {
        self.last_list_dirty = None;
        let _ = std::fs::remove_file(last_list_path());
    }

    /// 關閉程式時
    pub(crate) fn save_last_list_on_exit(&mut self) {
        if self.last_list_dirty.is_some() || self.cur_path.is_some() {
            self.save_last_list();
        }
    }

    /// 計算播放中分頁目前要記錄的單首秒數(正在播的就是 idx 那一項才記;開啟「記憶播放進度」時不記)
    fn play_tab_pos(&self, t: &Tab) -> f64 {
        if t.remember_progress {
            0.0
        } else if self.st.loaded && self.st.dur > 0.0 && self.cur_path.is_some() && self.cur_path.as_ref() == self.playlist.get(self.idx) {
            if self.st.pos > 5.0 && self.st.pos < self.st.dur - 10.0 { self.st.pos } else { 0.0 }
        } else if t.idx != self.idx {
            0.0
        } else {
            t.last_pos
        }
    }

    /// 把播放中分頁的即時資料(App 的 playlist 等)寫回 tabs[play_tab]
    pub(crate) fn sync_play_tab(&mut self) {
        let i = self.play_tab;
        if let Some(pos) = self.tabs.get(i).map(|t| self.play_tab_pos(t)) {
            let t = &mut self.tabs[i];
            t.items = self.playlist.clone();
            t.idx = self.idx;
            t.titles = self.yt_titles.clone();
            t.last_pos = pos;
        }
    }

    /// 寫入 playlists.json(只寫勾了保存的分頁;播放中分頁直接借用 playlist / yt_titles 避免整份複製)
    pub(crate) fn save_tabs(&mut self) {
        if !crate::is_primary() {
            self.tabs_dirty = None;
            return;
        }
        if KEEP_OLD.load(Ordering::Relaxed) {
            let old = file_path();
            if let Err(e) = std::fs::copy(&old, old.with_extension("bad.json")) {
                dbg_t(&format!("playlists.json can't be backed up, not overwriting: {e}"));
                self.tabs_dirty = Some(Instant::now()); // 稍後再試
                return;
            }
            KEEP_OLD.store(false, Ordering::Relaxed);
        }
        let keep_history = self.settings.pl_history;
        let tabs: Vec<FileTab> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.saved)
            .map(|(i, t)| {
                if i == self.play_tab {
                    tab_to_file(t, &self.playlist, self.idx, &self.yt_titles, self.play_tab_pos(t), keep_history)
                } else {
                    tab_to_file(t, &t.items, t.idx, &t.titles, t.last_pos, keep_history)
                }
            })
            .collect();
        // active:播放中的分頁在保存的分頁裡是第幾個(不是保存的就 0)
        let active = if self.tabs.get(self.play_tab).is_some_and(|t| t.saved) {
            self.tabs.iter().take(self.play_tab + 1).filter(|t| t.saved).count().saturating_sub(1)
        } else {
            0
        };
        let n = tabs.len();
        let data = FileData { version: 1, active, tabs };
        let ok = serde_json::to_string(&data).is_ok_and(|text| store::write_atomic(&file_path(), &text));
        if ok {
            self.tabs_dirty = None;
            dbg_t(&format!("playlists saved: {n} tabs"));
        } else {
            self.tabs_dirty = Some(Instant::now()); // 稍後再試
        }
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
            } else {
                self.last_list_dirty = Some(Instant::now());
            }
        }
        if self.last_list_dirty.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
            self.save_last_list();
        }
        if let Some(t) = self.tabs_dirty {
            if t.elapsed() >= Duration::from_secs(2) {
                self.save_tabs();
            }
        }
    }

    /// 播放中的分頁是否開啟「記憶播放進度」(只記已播曲目,不記單首秒數)
    pub(crate) fn play_tab_remembers_progress(&self) -> bool {
        self.tabs.get(self.play_tab).is_some_and(|t| t.remember_progress)
    }

    /// 播放中的分頁是否開啟「自動播放跳過已播歌曲」
    pub(crate) fn play_tab_skips_played(&self) -> bool {
        self.tabs.get(self.play_tab).is_some_and(|t| t.remember_progress && t.skip_played)
    }

    /// 播完目前這一首時補記為「已播放」(短於 10 秒的曲目也要算已播)
    pub(crate) fn mark_current_played(&mut self) {
        let Some(cur) = self.cur_path.clone() else { return };
        if self.playlist.get(self.idx) != Some(&cur) {
            return;
        }
        let Some(t) = self.tabs.get_mut(self.play_tab) else { return };
        if t.remember_progress && t.played.insert(cur) && t.saved {
            self.tabs_dirty = Some(Instant::now());
        }
    }

    /// 播放紀錄:開啟「記憶播放進度」的清單,播了 10 秒以上(或看完九成)記為「已播放」;
    /// 未開啟「記憶播放進度」但全域 pl_history 開啟的保存分頁,維持定期存目前位置
    fn track_played(&mut self) {
        if !self.st.loaded || self.st.dur <= 0.0 {
            return;
        }
        let Some(cur) = self.cur_path.as_ref() else { return };
        if self.playlist.get(self.idx) != Some(cur) {
            return;
        }
        let Some(t) = self.tabs.get_mut(self.play_tab) else { return };
        if t.remember_progress {
            if (self.st.pos >= 10.0 || self.st.pos >= self.st.dur * 0.9) && !t.played.contains(cur) {
                t.played.insert(cur.clone());
                if t.saved {
                    self.tabs_dirty = Some(Instant::now());
                }
            }
            return;
        }
        if !self.settings.pl_history {
            return;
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

    /// 開啟這一項時,清單記住的播放位置(只用一次;開啟「記憶播放進度」的清單一律從頭播,回傳 None)
    pub(crate) fn take_tab_pos(&mut self, path: &Path) -> Option<f64> {
        let t = self.tabs.get_mut(self.play_tab)?;
        if t.remember_progress || !self.settings.pl_history {
            return None;
        }
        if t.last_pos > 5.0 && t.items.get(t.idx).map(|p| p.as_path()) == Some(path) {
            let v = t.last_pos;
            t.last_pos = 0.0;
            return Some(v);
        }
        None
    }

    pub(crate) fn set_tab_remember_progress(&mut self, tab: usize, on: bool) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.remember_progress = on;
            if on {
                t.last_pos = 0.0;
            }
            if t.saved {
                self.tabs_dirty = Some(Instant::now());
            }
            if tab == self.play_tab {
                self.start_prefetch_next();
            }
        }
    }

    pub(crate) fn set_tab_skip_played(&mut self, tab: usize, on: bool) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.skip_played = on;
            if t.saved {
                self.tabs_dirty = Some(Instant::now());
            }
            if tab == self.play_tab {
                self.start_prefetch_next();
            }
        }
    }

    /// 清除目前正在看的分頁的播放紀錄
    pub(crate) fn clear_played(&mut self, tab: usize) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.played.clear();
            t.last_pos = 0.0;
            if t.saved {
                self.tabs_dirty = Some(Instant::now());
            }
            if tab == self.play_tab {
                self.start_prefetch_next();
            }
            self.osd(t!("已清除播放紀錄", "Play history cleared"));
        }
    }

    /// 播放中的分頁換成全新的內容(開新檔案、資料夾、M3U、YouTube 清單):原始順序、播放紀錄、同步設定一併重置
    pub(crate) fn reset_tab_meta(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.play_tab) {
            t.orig = None;
            t.played.clear();
            t.remember_progress = false;
            t.skip_played = false;
            t.last_pos = 0.0;
            t.yt_list = None;
            t.yt_sync = false;
            t.yt_sync_order = YtSyncOrder::default();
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

    /// 同步結果:依分頁的 `yt_sync_order` 合併遠端清單;原始順序更新成遠端的順序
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
        let order = self.tabs[tab].yt_sync_order;
        let (merged, added, removed) = merge_sync(&items, &remote, order);
        let reordered = merged != items;
        let titles: HashMap<PathBuf, String> = r.entries.iter().map(|e| (PathBuf::from(r.list.watch(&e.id)), e.title.clone())).collect();
        dbg_t(&format!("yt sync done ({order:?}): +{added} -{removed} reordered={reordered} (remote {})", remote.len()));
        self.tabs[tab].orig = Some(remote);
        if added > 0 || removed > 0 || reordered {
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
            if added > 0 || removed > 0 {
                self.osd(tf!("已同步:新增 {added} 部、移除 {removed} 部", "Synced: {added} added, {removed} removed"));
            } else {
                self.osd(t!("已依 YouTube 順序更新清單", "Playlist order synced with YouTube"));
            }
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
    fn unsaved_tabs_survive_restart_file() {
        let mk = |n: &str| PathBuf::from(format!("C:/v/{n}.mp4"));
        let mut a = Tab::new("A".into());
        a.saved = true;
        a.items = vec![mk("1")];
        let mut b = Tab::new("B".into());
        b.items = vec![mk("2"), mk("3")];
        b.idx = 1;
        let text = serde_json::to_string(&to_file(&[&a, &b], 1, true)).unwrap();
        let (back, active) = parse_file(&text);
        assert_eq!(active, 1);
        assert_eq!((back[0].saved, back[1].saved), (true, false));
        assert_eq!((back[1].idx, back[1].items.len()), (1, 2));
        // playlists.json 的格式不變(只有保存的分頁,不會多出欄位)
        assert!(!serde_json::to_string(&to_file(&[&a], 0, true)).unwrap().contains("unsaved"));
    }

    #[test]
    fn index_prefers_remembered_item() {
        let v = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("a")];
        assert_eq!(index_in(&v, 2, Path::new("a")), Some(2));
        assert_eq!(index_in(&v, 1, Path::new("a")), Some(0));
        assert_eq!(index_in(&v, 9, Path::new("c")), None);
    }

    #[test]
    fn folder_listing_is_not_remembered() {
        let tab = |items: &[&str]| {
            let mut t = Tab::new("A".into());
            t.items = items.iter().map(PathBuf::from).collect();
            t
        };
        let mut t = tab(&["C:/v/1.mp4", "C:/v/2.mp4"]);
        assert!(is_folder_listing(&t));
        t.orig = Some(t.items.clone()); // 排序過
        assert!(!is_folder_listing(&t));
        assert!(!is_folder_listing(&tab(&["C:/v/1.mp4", "C:/w/2.mp4"])));
        assert!(!is_folder_listing(&tab(&["https://youtu.be/a", "https://youtu.be/b"])));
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
    fn sync_merge_modes() {
        let p = |s: &str| PathBuf::from(s);
        // 1) InsertByPosition:新歌加在遠端最上面 → 插到最上面,本機既有順序保留
        let items = vec![p("c"), p("a"), p("x"), p("b")];
        let remote = vec![p("top1"), p("top2"), p("a"), p("mid"), p("b"), p("c"), p("end")];
        let (m, add, rem) = merge_sync(&items, &remote, YtSyncOrder::InsertByPosition);
        assert_eq!(m, vec![p("top1"), p("top2"), p("c"), p("a"), p("mid"), p("b"), p("end")]);
        assert_eq!((add, rem), (4, 1));
        // 新歌全在最後面時接在最後
        let remote_end = vec![p("a"), p("b"), p("c"), p("n1"), p("n2")];
        let (m, add, rem) = merge_sync(&items, &remote_end, YtSyncOrder::InsertByPosition);
        assert_eq!(m, vec![p("c"), p("a"), p("b"), p("n1"), p("n2")]);
        assert_eq!((add, rem), (2, 1));
        assert_eq!(merge_sync(&remote_end, &remote_end, YtSyncOrder::InsertByPosition), (remote_end.clone(), 0, 0));
        // 2) Remote:完全依 YouTube 最新順序排列(含純調整順序)
        let (m, add, rem) = merge_sync(&items, &remote, YtSyncOrder::Remote);
        assert_eq!(m, remote);
        assert_eq!((add, rem), (4, 1));
        let reordered = vec![p("b"), p("c"), p("a")];
        let (m, add, rem) = merge_sync(&[p("a"), p("b"), p("c")], &reordered, YtSyncOrder::Remote);
        assert_eq!(m, reordered);
        assert_eq!((add, rem), (0, 0));
    }

    #[test]
    fn history_round_trip() {
        let mk = |n: &str| PathBuf::from(format!("C:/v/{n}.mp4"));
        let mut t = Tab::new("A".into());
        t.saved = true;
        t.items = vec![mk("1"), mk("2")];
        t.remember_progress = true;
        t.skip_played = true;
        t.played.insert(mk("1"));
        t.played.insert(mk("gone")); // 不在清單裡:不保存
        t.last_pos = 123.5; // 開啟記憶進度時不保存單首秒數
        t.idx = 1;
        t.orig = Some(vec![mk("2"), mk("1")]);
        t.yt_list = Some(("PLabcdefghij".into(), true));
        t.yt_sync = true;
        t.yt_sync_order = YtSyncOrder::Remote;
        let text = serde_json::to_string(&to_file(&[&t], 0, true)).unwrap();
        let (back, _) = parse_file(&text);
        let b = &back[0];
        assert!(b.remember_progress && b.skip_played);
        assert_eq!(b.played.len(), 1);
        assert_eq!(b.last_pos, 0.0);
        assert_eq!(b.orig.as_ref().unwrap().len(), 2);
        assert_eq!(b.yt_list, Some(("PLabcdefghij".into(), true)));
        assert!(b.yt_sync);
        assert_eq!(b.yt_sync_order, YtSyncOrder::Remote);
        // 關閉該清單的「記憶播放進度」:不保存 played,但一般影片清單仍可保存 pos
        t.remember_progress = false;
        let off = serde_json::to_string(&to_file(&[&t], 0, true)).unwrap();
        let (back, _) = parse_file(&off);
        assert!(!back[0].remember_progress && !back[0].skip_played && back[0].played.is_empty());
        assert_eq!(back[0].last_pos, 123.5);
        // 舊格式沒有 remember_progress 欄位:有 played 時自動推斷為開啟
        let legacy = r#"{"version":1,"active":0,"tabs":[{"name":"Old","items":["C:\\v\\1.mp4"],"played":["C:\\v\\1.mp4"]}]}"#;
        let (back, _) = parse_file(legacy);
        assert!(back[0].remember_progress && back[0].played.len() == 1);
    }

    #[test]
    fn direct_borrow_matches_sync_to_file() {
        let mk = |n: &str| PathBuf::from(format!("C:/v/{n}.mp4"));
        let yt = PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        let mut stale = Tab::new("Live".into());
        stale.saved = true;
        stale.custom_name = true;
        stale.items = vec![mk("old")];
        stale.idx = 0;
        stale.last_pos = 12.0;
        stale.played.insert(mk("1"));
        stale.played.insert(mk("gone"));
        stale.yt_list = Some(("PLabcdefghij".into(), false));
        stale.yt_sync = true;

        let live_items = vec![mk("1"), yt.clone()];
        let live_idx = 1;
        let mut live_titles = HashMap::new();
        live_titles.insert(yt.clone(), "Song".into());
        let live_pos = 42.5;

        for (remember, keep_history) in [(false, true), (false, false), (true, true)] {
            stale.remember_progress = remember;
            stale.skip_played = remember;
            let borrowed = FileData {
                version: 1,
                active: 0,
                tabs: vec![tab_to_file(&stale, &live_items, live_idx, &live_titles, live_pos, keep_history)],
            };
            let mut synced = Tab {
                name: stale.name.clone(),
                custom_name: stale.custom_name,
                saved: stale.saved,
                items: live_items.clone(),
                titles: live_titles.clone(),
                idx: live_idx,
                wt: stale.wt,
                played: stale.played.clone(),
                remember_progress: stale.remember_progress,
                skip_played: stale.skip_played,
                last_pos: live_pos,
                orig: stale.orig.clone(),
                yt_list: stale.yt_list.clone(),
                yt_sync: stale.yt_sync,
                yt_sync_order: stale.yt_sync_order,
                last_sync: None,
            };
            if synced.remember_progress {
                synced.last_pos = 0.0;
            }
            let via_sync = to_file(&[&synced], 0, keep_history);
            assert_eq!(serde_json::to_string(&borrowed).unwrap(), serde_json::to_string(&via_sync).unwrap());
        }
    }
}
