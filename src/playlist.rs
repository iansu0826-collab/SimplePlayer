//! 播放清單:開啟流程(先播放、背景建立清單)、網路磁碟最佳化、清單視窗、單一視窗。

use super::*;
use crate::scan::{self, ScanResult};
use eframe::egui::TextEdit;

/// 網路檔案時調整的 mpv 選項
const NET_KEYS: &[&str] = &[
    "cache",
    "demuxer-max-bytes",
    "demuxer-readahead-secs",
    "stream-buffer-size",
    "sub-auto",
    "cover-art-auto",
];
const NET_VALUES: &[(&str, &str)] = &[
    // 強制啟用快取並預讀較長時間,吸收網路延遲的起伏
    ("cache", "yes"),
    ("demuxer-max-bytes", "150MiB"),
    ("demuxer-readahead-secs", "30"),
    // 每次讀取較大的區塊,減少 SMB 往返次數
    ("stream-buffer-size", "1MiB"),
    // 不讓 mpv 自己掃描資料夾找字幕 / 封面(數千個檔案的網路資料夾會很慢);
    // 字幕改由程式從已經列好的清單加入
    ("sub-auto", "no"),
    ("cover-art-auto", "no"),
];

/// 字串開頭像 `xxx:` 協定(Windows 的磁碟機代號 `C:` 例外)
pub(crate) fn looks_like_scheme(s: &str) -> bool {
    let Some(colon) = s.find(':') else { return false };
    let head = &s[..colon];
    if head.len() == 1 && head.chars().all(|c| c.is_ascii_alphabetic()) && cfg!(windows) {
        return false; // C:\...
    }
    !head.is_empty()
        && head.len() <= 32
        && head.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        && head.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// 清單項目的編輯(右鍵選單)
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RowEdit {
    Remove(usize),
    Move(usize, usize),
}

/// 分頁列上的操作(畫完 UI 才執行)
pub(crate) enum TabAction {
    View(usize),
    New,
    Close(usize),
    Save(usize, bool),
    StartRename(usize),
    /// 排序正在看的分頁
    Sort(crate::sort::SortKey),
    /// 匯入 / 匯出 M3U
    Import,
    Export,
}

/// IPC 連續收到檔案的間隔在這時間內,視為同一批(檔案總管多選開啟)
const IPC_BURST: Duration = Duration::from_millis(1500);

impl App {
    pub(crate) fn init_playlist_support(&mut self) {
        self.net_defaults = NET_KEYS
            .iter()
            .map(|k| (k.to_string(), self.mpv.get_string(k).unwrap_or_default()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
    }

    // -----------------------------------------------------------------------
    // 開啟流程
    // -----------------------------------------------------------------------

    /// 外部輸入(命令列、單一視窗轉交、拖放、貼上、對話框)只接受:
    /// - 白名單協定的網址(http / https / rtsp / rtmp / mms)
    /// - 一般檔案路徑(相對路徑轉成絕對路徑)
    ///
    /// 其他像 `av://`、`lavfi://`、`edl://`、`file://` 這類 mpv 特殊協定一律拒絕,
    /// 避免外部字串讓 mpv 產生內容、讀取其他來源或連線到任意位址。
    pub(crate) fn sanitize_inputs(&mut self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        const MAX_INPUTS: usize = 100_000;
        let mut out = Vec::with_capacity(paths.len().min(MAX_INPUTS));
        let mut rejected = 0usize;
        for p in paths.into_iter().take(MAX_INPUTS) {
            if is_url_path(&p) {
                out.push(p);
                continue;
            }
            let s = p.to_string_lossy();
            if s.is_empty() || s.len() > 32_768 || s.contains('\0') || looks_like_scheme(&s) {
                rejected += 1;
                continue;
            }
            let abs = if p.is_absolute() { p } else { std::path::absolute(&p).unwrap_or(p) };
            out.push(abs);
        }
        if rejected > 0 {
            self.osd(tf!("已略過 {rejected} 個不支援的路徑", "Skipped {rejected} unsupported paths"));
        }
        out
    }

    /// 開啟一組路徑(命令列、拖放、對話框、貼上、單一視窗轉交都走這裡)。
    /// 單一影片會「立刻播放」,同資料夾的清單在背景建立後再補上。
    pub(crate) fn open_paths(&mut self, paths: Vec<PathBuf>, append: bool) {
        let paths = self.sanitize_inputs(paths);
        if paths.is_empty() {
            return;
        }
        // 一起看(加入的人)的鏡像分頁:請主持人加入
        if self.wt_intercept_open(&paths) {
            return;
        }
        // 播放清單檔(.m3u / .m3u8)由播放器自己解析,不交給 mpv
        if paths.len() == 1 && crate::m3u::is_playlist_file(&paths[0]) && !is_url_path(&paths[0]) {
            self.open_m3u(&paths[0], append);
            return;
        }
        let paths = if paths.iter().any(|p| crate::m3u::is_playlist_file(p) && !is_url_path(p)) {
            // 和其他檔案一起選取:把清單展開成裡面的項目
            let mut out = Vec::new();
            for p in paths {
                if crate::m3u::is_playlist_file(&p) && !is_url_path(&p) {
                    if let Ok(parsed) = crate::m3u::read(&p) {
                        self.yt_titles.extend(parsed.titles);
                        out.extend(parsed.items);
                    }
                } else {
                    out.push(p);
                }
            }
            out
        } else {
            paths
        };
        if !append && paths.len() == 1 {
            if let Some(u) = paths[0].to_str().filter(|_| is_url_path(&paths[0])) {
                // 命令列、轉交、拖放進來的 YouTube 播放清單網址也一樣匯入
                if self.try_import_playlist(u) {
                    return;
                }
            }
        }
        if !append {
            // 取代播放中的分頁;它是保存的分頁時改開新分頁(不覆蓋保存的清單)
            self.prepare_target_tab();
            self.cancel_yt_import();
            // 分頁還沒被使用者命名:用資料夾名稱命名(單一資料夾用它自己的名字,其他用所在資料夾)
            let p = &paths[0];
            let name = if is_url_path(p) {
                Some(t!("網址", "URLs").to_string())
            } else if paths.len() == 1 && !is_media(p) && p.is_dir() {
                p.file_name().map(|n| n.to_string_lossy().into_owned())
            } else {
                p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned())
            };
            if let Some(n) = name {
                self.auto_name_play_tab(&n);
            }
        }
        self.scan_gen += 1;
        let gen = self.scan_gen;
        if !append && paths.len() == 1 {
            let p = paths[0].clone();
            if is_url_path(&p) {
                self.open_playlist(vec![p], 0);
                return;
            }
            // 只對這一個檔案查詢一次類型(網路磁碟上也只是一次往返),
            // 避免把名稱像影片的資料夾直接交給 mpv
            if is_media(&p) && p.is_file() {
                self.playlist = vec![p];
                self.idx = 0;
                self.pl_dirty = true;
                self.load_current();
            }
        }
        if self.playlist.is_empty() || append || paths.len() > 1 || !is_media(&paths[0]) {
            self.osd(t!("正在讀取資料夾…", "Reading folder…"));
        }
        self.scanning = true;
        scan::spawn(gen, paths, append, self.scan_tx.clone(), self.wake.clone());
    }

    pub(crate) fn poll_scan(&mut self) {
        while let Ok(r) = self.scan_rx.try_recv() {
            self.apply_scan(r);
        }
    }

    fn apply_scan(&mut self, r: ScanResult) {
        // 字幕快取只是加速用,開過很多資料夾時清掉,避免無限成長
        if self.sub_cache.len() > 64 {
            self.sub_cache.clear();
        }
        for (k, v) in r.subs {
            self.sub_cache.insert(k, v);
        }
        if r.gen != self.scan_gen {
            return; // 使用者已經開了別的東西
        }
        self.scanning = false;
        dbg_t(&format!("scan done: {} items in {:.0} ms", r.list.len(), r.ms));
        if r.list.is_empty() {
            if self.playlist.is_empty() {
                self.osd(t!("沒有可播放的影片", "Nothing to play"));
            }
            return;
        }
        if r.append {
            let existing: std::collections::HashSet<PathBuf> = self.playlist.iter().cloned().collect();
            let new: Vec<PathBuf> = r.list.into_iter().filter(|p| !existing.contains(p)).collect();
            let n = new.len();
            self.playlist.extend(new);
            self.pl_dirty = true;
            self.osd(tf!("已加入 {n} 個檔案到清單", "Added {n} files to the playlist"));
            if self.cur_path.is_none() && !self.playlist.is_empty() {
                self.play_index(0);
            }
        } else if let (Some(focus), Some(cur)) = (&r.focus, &self.cur_path) {
            if focus == cur {
                // 已經在播放這個檔案:只把清單補上,不重新載入
                self.idx = r.list.iter().position(|x| x == cur).unwrap_or(0);
                self.playlist = r.list;
                self.pl_dirty = true;
            } else {
                let start = r.list.iter().position(|x| x == focus).unwrap_or(0);
                self.open_playlist(r.list, start);
            }
        } else {
            let start = r.focus.as_ref().and_then(|f| r.list.iter().position(|x| x == f)).unwrap_or(0);
            self.open_playlist(r.list, start);
        }
        self.add_cached_subs();
    }

    /// 網路檔案:從背景掃描時記下的字幕清單加入字幕(取代 mpv 自己掃描資料夾)。
    pub(crate) fn add_cached_subs(&mut self) {
        if !self.cur_is_net || !self.st.loaded {
            return;
        }
        let Some(cur) = self.cur_path.clone() else { return };
        if self.subs_added_for.as_ref() == Some(&cur) {
            return;
        }
        let Some(dir) = cur.parent() else { return };
        if !self.sub_cache.contains_key(dir) {
            return; // 掃描還沒完成,完成時會再呼叫
        }
        let subs = scan::matching_subs(&cur, &self.sub_cache);
        dbg_t(&format!("cached subtitles added: {}", subs.len()));
        for s in subs {
            self.mpv.command_async(&["sub-add", &s.to_string_lossy(), "auto"]);
        }
        self.subs_added_for = Some(cur);
    }

    /// 依檔案是否在網路磁碟上切換 mpv 設定。在 loadfile 之前呼叫。
    pub(crate) fn apply_net_profile(&mut self, net: bool) {
        if net == self.cur_is_net && self.net_profile_set {
            return;
        }
        if net {
            for (k, v) in NET_VALUES {
                self.mpv.set_str(k, v);
            }
        } else {
            for (k, v) in self.net_defaults.clone() {
                self.mpv.set_str(&k, &v);
            }
        }
        self.cur_is_net = net;
        self.net_profile_set = true;
        dbg_t(&format!("network profile: {net}"));
    }

    // -----------------------------------------------------------------------
    // 單一視窗
    // -----------------------------------------------------------------------

    pub(crate) fn poll_ipc(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.ipc_rx else { return };
        let mut msgs = Vec::new();
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
        for (ch, paths) in msgs {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if paths.is_empty() {
                continue; // 只是要求把視窗帶到前面
            }
            // Burst 通道(開新視窗模式)只會收到「同一次多選開啟」的其他檔案,一律合併;
            // Main 通道(取代模式)以時間判斷是不是同一批
            let in_burst = ch == crate::ipc::Channel::Burst || self.ipc_last.map(|t| t.elapsed() < IPC_BURST).unwrap_or(false);
            self.ipc_last = Some(Instant::now());
            let paths = self.sanitize_inputs(paths);
            if paths.is_empty() {
                continue;
            }
            if in_burst {
                // 檔案總管多選開啟:每個檔案各自啟動一次程式,這裡合併成同一份清單,
                // 並取消「整個資料夾」的背景掃描,清單只放使用者選的檔案
                self.scan_gen += 1;
                self.scanning = false;
                self.cancel_yt_import();
                self.ipc_burst.extend(paths);
                let mut seen = std::collections::HashSet::new();
                let mut list: Vec<PathBuf> = self.ipc_burst.iter().filter(|p| seen.insert((*p).clone())).cloned().collect();
                scan::sort_natural(&mut list);
                let cur = self.cur_path.clone();
                let pos = cur.and_then(|c| list.iter().position(|x| *x == c));
                self.idx = pos.unwrap_or(0);
                self.playlist = list;
                self.pl_dirty = true;
                dbg_t(&format!("ipc burst: playlist {} items, idx {}", self.playlist.len(), self.idx));
                // 正在播的不在合併後的清單裡(例如什麼都還沒播、或被取消的 YouTube 清單匯入):播第一個
                if pos.is_none() && !self.playlist.is_empty() {
                    self.load_current();
                }
            } else {
                dbg_t(&format!("ipc open: {} paths", paths.len()));
                self.ipc_burst = paths.clone();
                self.open_paths(paths, false);
            }
        }
    }

    // -----------------------------------------------------------------------
    // 清單視窗:只繪製看得到的列(數千筆也不會拖慢)
    // -----------------------------------------------------------------------

    pub(crate) fn toggle_playlist(&mut self) {
        self.show_playlist = !self.show_playlist;
        if self.show_playlist {
            self.pl_scroll_to_current = true;
        }
    }

    fn refresh_view(&mut self) {
        let (items, titles, _) = self.view_list();
        if !self.pl_dirty && self.pl_view_len == items.len() {
            return;
        }
        let q = self.pl_filter.trim().to_lowercase();
        let view: Vec<usize> = if q.is_empty() {
            (0..items.len()).collect()
        } else {
            items
                .iter()
                .enumerate()
                .filter(|(_, p)| match titles.get(*p) {
                    Some(t) => t.to_lowercase().contains(&q),
                    None => p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase().contains(&q))
                        .unwrap_or_else(|| p.to_string_lossy().to_lowercase().contains(&q)),
                })
                .map(|(i, _)| i)
                .collect()
        };
        let len = items.len();
        self.pl_view = view;
        self.pl_view_len = len;
        self.pl_dirty = false;
    }

    /// 清單視窗上方的分頁列。回傳使用者要做的動作(畫完再執行,避免借用衝突)。
    fn tab_bar(&mut self, ui: &mut egui::Ui) -> Option<TabAction> {
        let mut act = None;
        ui.horizontal(|ui| {
            egui::ScrollArea::horizontal().id_salt("tab_bar").max_width(ui.available_width() - 30.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, t) in self.tabs.iter().enumerate() {
                        // ● = 播放中的分頁(強調色),★ = 已保存
                        // (▶ 在微軟正黑體與 egui 內建字型裡都沒有,會顯示成方框)
                        let mut label = String::new();
                        if i == self.play_tab {
                            label.push_str("● ");
                        }
                        if t.saved {
                            label.push_str("★ ");
                        }
                        label.push_str(&features::clip_text(&t.name, 24));
                        let text = if i == self.play_tab { RichText::new(label).color(ACCENT) } else { RichText::new(label) };
                        let r = ui.selectable_label(i == self.view_tab, text).on_hover_text(tf!(
                            "{}\n{} 個項目{}\n右鍵:重新命名 / 保存 / 關閉", "{}\n{} items{}\nRight-click: rename / save / close",
                            t.name,
                            if i == self.play_tab { self.playlist.len() } else { t.items.len() },
                            if t.saved { t!("(已保存,下次開啟時還原)", " (saved, restored next time)") } else { "" }
                        ));
                        if r.clicked() {
                            act = Some(TabAction::View(i));
                        }
                        let saved = t.saved;
                        r.context_menu(|ui| {
                            if ui.button(t!("重新命名…", "Rename…")).clicked() {
                                act = Some(TabAction::StartRename(i));
                                ui.close();
                            }
                            let mut s = saved;
                            if ui.checkbox(&mut s, t!("保存(下次開啟時還原)", "Save (restore next time)")).changed() {
                                act = Some(TabAction::Save(i, s));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button(t!("關閉分頁", "Close tab")).clicked() {
                                act = Some(TabAction::Close(i));
                                ui.close();
                            }
                        });
                    }
                });
            });
            if ui.small_button("+").on_hover_text(t!("新增分頁", "New tab")).clicked() {
                act = Some(TabAction::New);
            }
        });
        act
    }

    pub(crate) fn apply_tab_action(&mut self, a: TabAction) {
        match a {
            TabAction::View(i) => {
                if i != self.view_tab {
                    self.view_tab = i;
                    self.pl_dirty = true;
                    self.pl_scroll_to_current = true;
                }
            }
            TabAction::New => self.new_tab(),
            TabAction::Close(i) => self.close_tab(i),
            TabAction::Save(i, s) => self.set_tab_saved(i, s),
            TabAction::Sort(k) => self.sort_view_tab(k),
            TabAction::Import => self.import_m3u_dialog(),
            TabAction::Export => self.export_m3u_dialog(),
            TabAction::StartRename(i) => {
                let name = self.tabs.get(i).map(|t| t.name.clone()).unwrap_or_default();
                self.tab_rename = Some((i, name, false));
            }
        }
    }

    /// 重新命名分頁的小視窗
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((i, mut text, mut focused)) = self.tab_rename.take() else { return };
        let mut done = None;
        let mut open = true;
        egui::Window::new(t!("重新命名播放清單", "Rename playlist"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let r = ui.add(TextEdit::singleline(&mut text).desired_width(260.0).char_limit(100));
                // 只在第一個畫面要求焦點:每個畫面都 request_focus 會中斷輸入法組字(egui 會送出 interrupt_ime)
                if !focused {
                    r.request_focus();
                    focused = true;
                    if crate::dbg_on() {
                        eprintln!("[dbg] rename: focus requested");
                    }
                }
                if r.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter)) {
                    done = Some(true);
                }
                ui.horizontal(|ui| {
                    if ui.button(t!("確定", "OK")).clicked() {
                        done = Some(true);
                    }
                    if ui.button(t!("取消", "Cancel")).clicked() {
                        done = Some(false);
                    }
                });
            });
        match done {
            Some(true) => self.rename_tab(i, &text),
            Some(false) => {}
            None if open => self.tab_rename = Some((i, text, focused)),
            None => {}
        }
    }

    /// 清單項目的右鍵選單動作。一起看的分頁交給主持人處理(together.rs)。
    pub(crate) fn row_edit(&mut self, tab: usize, e: RowEdit) {
        if self.wt_intercept_edit(tab, &e) {
            return;
        }
        match e {
            RowEdit::Remove(i) => {
                self.tab_remove(tab, i);
            }
            RowEdit::Move(a, b) => {
                self.tab_move(tab, a, b);
            }
        }
    }

    pub(crate) fn playlist_window(&mut self, ctx: &egui::Context) {
        if !self.show_playlist {
            return;
        }
        let mut open = true;
        let mut goto = None;
        let mut edit = None;
        let mut tab_act = None;
        let screen = ctx.content_rect();
        egui::Window::new(t!("播放清單", "Playlist"))
            .open(&mut open)
            // 第一次開啟時出現在右上角(之後記得使用者拖到的位置)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(screen.right_top() + Vec2::new(-12.0, 40.0))
            .default_width(440.0)
            .default_height(440.0)
            .show(ctx, |ui| {
                tab_act = self.tab_bar(ui);
                ui.separator();
                crate::settingswin::page_transition(ui, egui::Id::unique("playlist_page"), self.view_tab as u64);
                ui.horizontal(|ui| {
                    let (items, _, cur) = self.view_list();
                    let n = items.len();
                    ui.label(match (n, cur) {
                        (0, _) => t!("0 個", "0 items").to_string(),
                        (n, Some(c)) => format!("{} / {}", c + 1, n),
                        (n, None) => tf!("{n} 個", "{n} items"),
                    });
                    if self.view_tab == self.play_tab && (self.scanning || self.yt_loading) {
                        ui.spinner();
                        ui.label(RichText::new(t!("讀取中…", "Loading…")).small());
                    }
                    let r = ui.add(TextEdit::singleline(&mut self.pl_filter).hint_text(t!("搜尋", "Search")).desired_width(110.0));
                    if r.changed() {
                        self.pl_dirty = true;
                    }
                    if self.view_tab == self.play_tab && ui.small_button(t!("目前", "Current")).on_hover_text(t!("捲到正在播放的項目", "Scroll to the item that's playing")).clicked() {
                        self.pl_scroll_to_current = true;
                    }
                    ui.menu_button(t!("排序", "Sort"), |ui| {
                        use crate::sort::SortKey;
                        for (k, label) in [
                            (SortKey::Name, t!("檔名(A → Z)", "File name (A → Z)")),
                            (SortKey::Created, t!("建立時間(舊 → 新)", "Created (old → new)")),
                            (SortKey::Modified, t!("修改時間(舊 → 新)", "Modified (old → new)")),
                            (SortKey::Random, t!("隨機", "Shuffle")),
                        ] {
                            if ui.button(label).clicked() {
                                tab_act = Some(TabAction::Sort(k));
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button(t!("反轉目前順序", "Reverse current order")).on_hover_text(t!("例如時間排序後反轉,就變成新 → 舊", "e.g. reverse after sorting by time to get new → old")).clicked() {
                            tab_act = Some(TabAction::Sort(SortKey::Reverse));
                            ui.close();
                        }
                    });
                    ui.menu_button(t!("清單", "List"), |ui| {
                        if ui.button(t!("匯入 M3U…", "Import M3U…")).on_hover_text(t!("開成一個新分頁", "Opens as a new tab")).clicked() {
                            tab_act = Some(TabAction::Import);
                            ui.close();
                        }
                        if ui.button(t!("匯出 M3U…", "Export M3U…")).on_hover_text(t!("匯出正在看的分頁(UTF-8 的 .m3u8)", "Export the tab you're viewing (UTF-8 .m3u8)")).clicked() {
                            tab_act = Some(TabAction::Export);
                            ui.close();
                        }
                    });
                    if self.sort_busy {
                        ui.spinner();
                    }
                    let vt = self.view_tab;
                    let mut saved = self.tabs.get(vt).map(|t| t.saved).unwrap_or(false);
                    let primary = crate::is_primary();
                    let hint = if primary { t!("保存這個播放清單,下次開啟播放器時還原", "Save this playlist and restore it the next time the player opens") } else { t!("只有第一個播放器視窗可以保存播放清單", "Only the first player window can save playlists") };
                    if ui.add_enabled(primary, egui::Checkbox::new(&mut saved, t!("保存", "Save"))).on_hover_text(hint).on_disabled_hover_text(hint).changed() {
                        tab_act = Some(TabAction::Save(vt, saved));
                    }
                });
                self.refresh_view();
                let (items, titles, cur) = self.view_list();
                if items.is_empty() {
                    ui.label(t!("(空)  拖放檔案或資料夾到視窗,或按 Ctrl+O", "(empty)  Drag files or folders onto the window, or press Ctrl+O"));
                    return;
                }
                if self.pl_view.is_empty() {
                    ui.label(t!("找不到符合的項目", "No matching items"));
                    return;
                }
                let row_h = ui.spacing().interact_size.y;
                let full_h = row_h + ui.spacing().item_spacing.y;
                let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("pl_rows", self.view_tab));
                if self.pl_scroll_to_current {
                    let target = cur.unwrap_or_else(|| self.tabs.get(self.view_tab).map(|t| t.idx).unwrap_or(0));
                    if let Some(pos) = self.pl_view.iter().position(|&i| i == target) {
                        sa = sa.vertical_scroll_offset((pos as f32 * full_h - 4.0 * full_h).max(0.0));
                    }
                }
                let wt_tab = self.tabs.get(self.view_tab).is_some_and(|t| t.wt);
                sa.show_rows(ui, row_h, self.pl_view.len(), |ui, range| {
                    let w = ui.available_width();
                    for vi in range {
                        let i = self.pl_view[vi];
                        let Some(p) = items.get(i) else { continue };
                        // YouTube 清單項目顯示影片標題,其他顯示檔名
                        let name = match titles.get(p) {
                            Some(t) => t.clone(),
                            None => p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
                        };
                        let label = format!("{:>4}. {}", i + 1, name);
                        let missing = wt_tab && crate::together::is_placeholder(p);
                        let text = if missing { RichText::new(label).weak().strikethrough() } else { RichText::new(label) };
                        let mut r = ui.add(egui::Button::selectable(Some(i) == cur, text).min_size(Vec2::new(w, row_h)));
                        if missing {
                            r = r.on_hover_text(t!("這台電腦找不到這個檔案(依檔名尋找)。可在「一起看」視窗加入搜尋資料夾。", "This file isn't on this computer (looked up by file name). Add search folders in the Watch together window."));
                        }
                        if r.clicked() {
                            goto = Some(i);
                        }
                        r.context_menu(|ui| {
                            if ui.add_enabled(i > 0, egui::Button::new(t!("上移", "Move up"))).clicked() {
                                edit = Some(RowEdit::Move(i, i - 1));
                                ui.close();
                            }
                            if ui.add_enabled(i + 1 < items.len(), egui::Button::new(t!("下移", "Move down"))).clicked() {
                                edit = Some(RowEdit::Move(i, i + 1));
                                ui.close();
                            }
                            if ui.add_enabled(i > 0, egui::Button::new(t!("移到最前面", "Move to top"))).clicked() {
                                edit = Some(RowEdit::Move(i, 0));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button(t!("從清單移除", "Remove from list")).clicked() {
                                edit = Some(RowEdit::Remove(i));
                                ui.close();
                            }
                        });
                    }
                });
            });
        self.pl_scroll_to_current = false;
        self.show_playlist = open;
        if let Some(a) = tab_act {
            self.apply_tab_action(a);
        }
        if let Some(i) = goto {
            // 點了別的分頁的項目:那個分頁變成播放中的分頁
            self.play_from_view(i);
        }
        if let Some(e) = edit {
            self.row_edit(self.view_tab, e);
        }
        self.rename_window(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::looks_like_scheme;

    #[test]
    fn scheme_detection() {
        for s in ["lavfi://x", "av://dshow", "edl://a", "file:///c:/x", "memory://", "a+b-c.d:x"] {
            assert!(looks_like_scheme(s), "{s}");
        }
        for s in ["video.mp4", "dir/a:b.mp4", ":x", "1abc:x", ""] {
            assert!(!looks_like_scheme(s), "{s}");
        }
        assert_eq!(looks_like_scheme("C:/a.mp4"), !cfg!(windows));
    }
}
