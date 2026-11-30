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
}

impl Tab {
    pub fn new(name: String) -> Self {
        Self { name, custom_name: false, saved: false, items: Vec::new(), titles: HashMap::new(), idx: 0, wt: false }
    }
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
        tabs.push(Tab {
            name: if name.is_empty() { t!("播放清單", "Playlist").into() } else { name },
            custom_name: ft.custom_name,
            saved: true,
            items,
            titles,
            idx,
            wt: false,
        });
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

fn to_file(tabs: &[&Tab], active: usize) -> FileData {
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
            t.idx = self.idx;
            t.titles = self.yt_titles.clone();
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
        let data = to_file(&saved, if self.tabs.get(self.play_tab).map(|t| t.saved).unwrap_or(false) { active } else { 0 });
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
        self.osd(t!("此視窗已成為主視窗,可以保存播放清單", "This window is now the main window and can save playlists"));
    }

    /// 每幀呼叫:保存的分頁有變動時,停止變動 2 秒後寫檔
    pub(crate) fn tabs_tick(&mut self) {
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
        let text = serde_json::to_string(&to_file(&[&t], 0)).unwrap();
        let (back, _) = parse_file(&text);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].items, t.items);
        assert_eq!(back[0].idx, 1);
        assert_eq!(back[0].titles.len(), 1);
    }
}
