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

/// 把混在多選路徑中的本地 `.m3u` / `.m3u8` 展開成裡面的項目
fn expand_m3u_paths(paths: Vec<PathBuf>, titles: &mut HashMap<PathBuf, String>) -> Vec<PathBuf> {
    if !paths.iter().any(|p| crate::m3u::is_playlist_file(p) && !is_url_path(p)) {
        return paths;
    }
    let mut out = Vec::new();
    for p in paths {
        if crate::m3u::is_playlist_file(&p) && !is_url_path(&p) {
            if let Ok(parsed) = crate::m3u::read(&p) {
                titles.extend(parsed.titles);
                out.extend(parsed.items);
            }
        } else {
            out.push(p);
        }
    }
    out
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
    /// 恢復原始排序
    RestoreOrder(usize),
    /// 清除播放紀錄
    ClearPlayed(usize),
    /// 此清單獨立設定:記憶播放進度 / 自動播放跳過已播歌曲
    RememberProgress(usize, bool),
    SkipPlayed(usize, bool),
    /// YouTube 清單:設定自動同步 / 同步排序方式 / 立即同步
    YtSync(usize, bool),
    YtSyncOrder(usize, crate::tabs::YtSyncOrder),
    YtSyncNow(usize),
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
        let paths = expand_m3u_paths(paths, &mut self.yt_titles);
        if paths.is_empty() {
            return;
        }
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
            self.reset_tab_meta();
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
            // 瀏覽器右鍵預解析:不搶視窗焦點、不中斷播放,直接背景解析串流進快取
            if ch == crate::ipc::Channel::Prefetch {
                for p in paths {
                    if is_url_path(&p) {
                        let q = self.effective_stream_quality().to_string();
                        let avoid = features::avoid_av1(&self.settings, &self.gl_renderer);
                        let bili_cookies = (!self.bili_cookie_failed).then(|| features::bili_cookies(&self.settings)).flatten();
                        crate::streamfast::spawn_prefetch(p, q, avoid, bili_cookies);
                    }
                }
                continue;
            }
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
                // 第一個檔案在保存的清單裡接續播放(continue_on_start):多選的檔案放到新分頁,不覆蓋那個清單
                self.prepare_target_tab();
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
    // 清單面板(U4:停靠右側/左側側欄、浮動視窗、拖曳排序、多選與 10 秒復原)
    // -----------------------------------------------------------------------

    pub(crate) fn toggle_playlist(&mut self) {
        self.show_playlist = !self.show_playlist;
        if self.show_playlist {
            self.pl_scroll_to_current = true;
        }
    }

    /// 目前播放清單是否以停靠側欄呈現:`Some(true)` = 右側、`Some(false)` = 左側、`None` = 浮動或未開啟
    pub(crate) fn playlist_dock_side(&self) -> Option<bool> {
        if !self.show_playlist || self.fullscreen || self.is_mini() {
            return None;
        }
        match self.settings.appearance.playlist_pos.as_str() {
            "right" => Some(true),
            "left" => Some(false),
            _ => None,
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

    /// 清單上方的分頁列:播放中分頁顯示圖示標記,分頁過多時可橫向捲動並提供下拉快速切換
    fn tab_bar(&mut self, ui: &mut egui::Ui) -> Option<TabAction> {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        let mut act = None;
        let show_dropdown = self.tabs.len() > 3;
        let right_reserve = if show_dropdown { 62.0 } else { 32.0 };

        ui.horizontal(|ui| {
            egui::ScrollArea::horizontal()
                .id_salt("tab_bar")
                .max_width((ui.available_width() - right_reserve).max(80.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (i, t) in self.tabs.iter().enumerate() {
                            let is_play = i == self.play_tab;
                            let is_view = i == self.view_tab;
                            let mut label = String::new();
                            if t.saved {
                                label.push_str("★ ");
                            }
                            label.push_str(&features::clip_text(&t.name, 22));

                            let fill = if is_view { pal.surface_alt } else { Color32::TRANSPARENT };
                            let stroke = if is_view { Stroke::new(1.0, if is_play { pal.accent } else { pal.border }) } else { Stroke::NONE };
                            let r_frame = egui::Frame::new()
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(egui::CornerRadius::same(th.radius.sm))
                                .inner_margin(egui::Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        // 播放中分頁以向量播放三角標示(不只靠顏色)
                                        if is_play {
                                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                            crate::ui_kit::paint_icon(ui.painter(), ir, crate::ui_kit::Icon::Play, pal.accent);
                                        }
                                        let fg = if is_play { pal.accent } else if is_view { pal.text } else { pal.text_weak };
                                        let rt = if is_view { RichText::new(label).strong().color(fg).size(th.type_scale[1]) } else { RichText::new(label).color(fg).size(th.type_scale[1]) };
                                        ui.label(rt);
                                    });
                                });
                            let r = ui.interact(r_frame.response.rect, Id::unique(("pl_tab_btn", i)), Sense::click()).on_hover_text(tf!(
                                "{}\n{} 個項目{}\n點兩下或右鍵:重新命名 / 保存 / 關閉",
                                "{}\n{} items{}\nDouble-click or right-click: rename / save / close",
                                t.name,
                                if is_play { self.playlist.len() } else { t.items.len() },
                                if t.saved { t!("(已保存,下次開啟時還原)", " (saved, restored next time)") } else { "" }
                            ));
                            if r.double_clicked() {
                                act = Some(TabAction::StartRename(i));
                            } else if r.clicked() {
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

            if show_dropdown {
                ui.menu_button("▼", |ui| {
                    ui.set_min_width(160.0);
                    for (i, t) in self.tabs.iter().enumerate() {
                        let lbl = if i == self.play_tab { format!("▶ {}", t.name) } else { t.name.clone() };
                        if ui.selectable_label(i == self.view_tab, lbl).clicked() {
                            act = Some(TabAction::View(i));
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(t!("全部清單分頁", "All playlist tabs"));
            }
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
                    self.pl_selected.clear();
                    self.pl_select_anchor = None;
                    self.pl_dirty = true;
                    self.pl_scroll_to_current = true;
                }
            }
            TabAction::New => {
                self.new_tab();
                self.pl_selected.clear();
            }
            TabAction::Close(i) => {
                self.close_tab(i);
                self.pl_selected.clear();
            }
            TabAction::Save(i, s) => self.set_tab_saved(i, s),
            TabAction::Sort(k) => self.sort_view_tab(k),
            TabAction::RestoreOrder(i) => self.restore_original_order(i),
            TabAction::ClearPlayed(i) => self.clear_played(i),
            TabAction::RememberProgress(i, on) => self.set_tab_remember_progress(i, on),
            TabAction::SkipPlayed(i, on) => self.set_tab_skip_played(i, on),
            TabAction::YtSync(i, on) => {
                if let Some(t) = self.tabs.get_mut(i) {
                    t.yt_sync = on;
                    if on {
                        t.last_sync = None; // 馬上同步一次
                    }
                    if t.saved {
                        self.tabs_dirty = Some(Instant::now());
                    }
                }
            }
            TabAction::YtSyncOrder(i, order) => {
                if let Some(t) = self.tabs.get_mut(i) {
                    t.yt_sync_order = order;
                    if t.saved {
                        self.tabs_dirty = Some(Instant::now());
                    }
                }
            }
            TabAction::YtSyncNow(i) => self.start_yt_sync(i, true),
            TabAction::Import => self.import_m3u_dialog(),
            TabAction::Export => self.export_m3u_dialog(),
            TabAction::StartRename(i) => {
                let name = self.tabs.get(i).map(|t| t.name.clone()).unwrap_or_default();
                self.tab_rename = Some((i, name, false));
            }
        }
    }

    /// 重新命名分頁的小視窗(保留 v1.3 修好的輸入法焦點處理:只在第一個畫面 request_focus)
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((i, mut text, mut focused)) = self.tab_rename.take() else { return };
        let mut done = None;
        let mut open = true;
        crate::ui_kit::dialog(
            ctx,
            t!("重新命名播放清單", "Rename playlist"),
            &mut open,
            300.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
                let r = ui.add(TextEdit::singleline(&mut text).desired_width(260.0).char_limit(100));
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
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui_kit::primary_button(ui, t!("確定", "OK")).clicked() {
                        done = Some(true);
                    }
                    if crate::ui_kit::secondary_button(ui, t!("取消", "Cancel")).clicked() {
                        done = Some(false);
                    }
                });
            },
        );
        match done {
            Some(true) => self.rename_tab(i, &text),
            Some(false) => {}
            None if open => self.tab_rename = Some((i, text, focused)),
            None => {}
        }
    }

    fn snapshot_tab_for_undo(&self, tab: usize) -> Option<UndoRemoveSnapshot> {
        if self.tabs.get(tab).is_some_and(|t| t.wt) {
            return None;
        }
        if tab == self.play_tab {
            Some(UndoRemoveSnapshot {
                tab,
                items: self.playlist.clone(),
                idx: self.idx,
                titles: self.yt_titles.clone(),
                after: Vec::new(),
            })
        } else {
            let t = self.tabs.get(tab)?;
            Some(UndoRemoveSnapshot {
                tab,
                items: t.items.clone(),
                idx: t.idx,
                titles: t.titles.clone(),
                after: Vec::new(),
            })
        }
    }

    /// 分頁目前的清單(播放中的分頁在 App 上)
    fn tab_items(&self, tab: usize) -> &[PathBuf] {
        if tab == self.play_tab {
            &self.playlist
        } else {
            self.tabs.get(tab).map(|t| t.items.as_slice()).unwrap_or_default()
        }
    }

    /// 移除完成後:記下移除後的內容,復原時用來確認清單沒有再變過
    fn keep_undo(&mut self, snap: Option<UndoRemoveSnapshot>) {
        self.pl_undo = snap.map(|s| UndoRemoveSnapshot { after: self.tab_items(s.tab).to_vec(), ..s });
    }

    pub(crate) fn undo_playlist_remove(&mut self) {
        let Some(mut snap) = self.pl_undo.take() else { return };
        // 關閉其他分頁後編號會變,也可能已經開了別的檔案:內容還是移除後的樣子才復原,不能蓋掉別的清單
        let lists: Vec<&[PathBuf]> = (0..self.tabs.len()).map(|i| if self.tabs[i].wt { &[][..] } else { self.tab_items(i) }).collect();
        let Some(tab) = undo_target(&lists, snap.tab, &snap.after).filter(|&i| !self.tabs[i].wt) else {
            self.osd(t!("清單已經變更,無法復原", "The playlist has changed; can't undo"));
            return;
        };
        snap.tab = tab;
        if snap.tab == self.play_tab {
            self.playlist = snap.items;
            self.idx = snap.idx.min(self.playlist.len().saturating_sub(1));
            self.yt_titles = snap.titles;
        } else if let Some(t) = self.tabs.get_mut(snap.tab) {
            t.items = snap.items;
            t.idx = snap.idx.min(t.items.len().saturating_sub(1));
            t.titles = snap.titles;
        } else {
            return;
        }
        if self.tabs.get(snap.tab).is_some_and(|t| t.saved) {
            self.tabs_dirty = Some(Instant::now());
        }
        self.pl_selected.clear();
        self.pl_touched();
        self.osd(t!("已復原移除的清單項目", "Restored removed playlist items"));
    }

    pub(crate) fn remove_many_in_tab(&mut self, tab: usize, indices: &[usize]) {
        if indices.is_empty() {
            return;
        }
        let mut sorted: Vec<usize> = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();

        if self.tabs.get(tab).is_some_and(|t| t.wt) {
            for &i in sorted.iter().rev() {
                self.row_edit(tab, RowEdit::Remove(i));
            }
            self.pl_selected.clear();
            return;
        }

        let snap = self.snapshot_tab_for_undo(tab);
        let playing = tab == self.play_tab;
        let removed_count = {
            let (items, idx, titles) = if playing {
                (&mut self.playlist, &mut self.idx, &mut self.yt_titles)
            } else {
                let Some(t) = self.tabs.get_mut(tab) else { return };
                (&mut t.items, &mut t.idx, &mut t.titles)
            };
            let removed = remove_indices_pure(items, idx, &sorted);
            // 同一個檔案可以重複出現:清單裡都沒有了才丟掉標題
            let left: std::collections::HashSet<&PathBuf> = items.iter().collect();
            for p in removed.iter().filter(|p| !left.contains(p)) {
                titles.remove(p);
            }
            removed.len()
        };

        if removed_count > 0 {
            self.keep_undo(snap);
            if self.tabs.get(tab).is_some_and(|t| t.saved) {
                self.tabs_dirty = Some(Instant::now());
            }
            self.pl_selected.clear();
            self.pl_select_anchor = None;
            self.pl_touched();
            self.toast = Some(crate::ui_kit::Toast::with_undo(
                tf!("已移除 {removed_count} 個項目", "Removed {removed_count} items"),
                "pl_undo",
            ));
        }
    }

    /// 清單項目的編輯(右鍵選單 / 拖曳 / 除錯鉤子)。一起看的分頁交給主持人處理(together.rs)。
    pub(crate) fn row_edit(&mut self, tab: usize, e: RowEdit) {
        if self.wt_intercept_edit(tab, &e) {
            return;
        }
        match e {
            RowEdit::Remove(i) => {
                let snap = self.snapshot_tab_for_undo(tab);
                if self.tab_remove(tab, i) {
                    self.keep_undo(snap);
                    self.pl_selected.clear();
                    self.toast = Some(crate::ui_kit::Toast::with_undo(
                        t!("已移除 1 個項目", "Removed 1 item"),
                        "pl_undo",
                    ));
                }
            }
            RowEdit::Move(a, b) => {
                self.tab_move(tab, a, b);
            }
        }
    }

    /// 停靠側欄模式(在 CentralPanel 之前由 `ui.rs` 呼叫,影片區自動縮放不留錯位黑邊)
    pub(crate) fn playlist_side_panel(&mut self, ui: &mut egui::Ui) {
        let Some(right) = self.playlist_dock_side() else { return };
        let pal = crate::theme::palette(ui);
        let screen_w = ui.ctx().content_rect().width();
        let max_dock = (screen_w * 0.55).clamp(220.0, 520.0);
        let def_w = self.settings.appearance.playlist_width.clamp(220.0, max_dock);

        let frame = egui::Frame::new()
            .fill(pal.surface)
            .inner_margin(egui::Margin::symmetric(10, 8));

        let panel = if right {
            egui::Panel::right("sp_playlist_dock")
        } else {
            egui::Panel::left("sp_playlist_dock")
        };

        let resp = panel
            .resizable(true)
            .default_size(def_w)
            .size_range(220.0..=max_dock)
            .frame(frame)
            .show(ui, |ui| {
                self.playlist_header_dock_ui(ui);
                ui.add_space(4.0);
                self.playlist_body_ui(ui);
            });

        let actual_w = resp.response.rect.width();
        if (actual_w - self.settings.appearance.playlist_width).abs() > 2.0 && actual_w >= 220.0 {
            self.settings.appearance.playlist_width = actual_w;
            self.settings_dirty = Some(Instant::now());
        }
    }

    fn playlist_header_dock_ui(&mut self, ui: &mut egui::Ui) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("播放清單", "Playlist")).size(th.type_scale[2]).strong().color(pal.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if crate::ui_kit::icon_button_ex(ui, crate::ui_kit::Icon::Close, 16.0, Vec2::splat(26.0), t!("隱藏清單 (L)", "Hide playlist (L)"), false, false).clicked() {
                    self.show_playlist = false;
                }
                let pos_tip = t!("切換清單位置:停靠右側 → 停靠左側 → 浮動視窗", "Switch position: dock right → dock left → floating");
                if crate::ui_kit::icon_button_ex(ui, crate::ui_kit::Icon::Mini, 16.0, Vec2::splat(26.0), pos_tip, false, false).clicked() {
                    self.cycle_playlist_pos();
                }
                self.playlist_view_button(ui);
            });
        });
    }

    /// 精簡 / 縮圖檢視切換
    fn playlist_view_button(&mut self, ui: &mut egui::Ui) {
        let thumbs = self.settings.pl_view == "thumbs";
        let (icon, tip) = if thumbs {
            (crate::ui_kit::Icon::List, t!("切換成精簡檢視", "Switch to compact view"))
        } else {
            (crate::ui_kit::Icon::ListThumbs, t!("切換成縮圖檢視", "Switch to thumbnail view"))
        };
        if crate::ui_kit::icon_button_ex(ui, icon, 16.0, Vec2::splat(26.0), tip, false, false).clicked() {
            self.set_playlist_view(if thumbs { "compact" } else { "thumbs" });
        }
    }

    pub(crate) fn set_playlist_view(&mut self, v: &str) {
        self.settings.pl_view = v.into();
        self.settings.save();
        // 兩種檢視的列高不同:停在同一個項目
        self.lib.pl_jump = Some(self.lib.pl_top);
    }

    pub(crate) fn cycle_playlist_pos(&mut self) {
        let next = match self.settings.appearance.playlist_pos.as_str() {
            "right" => "left",
            "left" => "float",
            _ => "right",
        };
        self.settings.appearance.playlist_pos = next.into();
        self.settings.save();
    }

    /// 浮動清單視窗(當設定為浮動或處於全螢幕時使用;重新命名對話框永遠透過此處處理)
    pub(crate) fn playlist_window(&mut self, ctx: &egui::Context) {
        if self.show_playlist && self.playlist_dock_side().is_none() {
            let mut open = true;
            crate::ui_kit::dialog(
                ctx,
                t!("播放清單", "Playlist"),
                &mut open,
                440.0,
                Some(460.0),
                crate::ui_kit::DialogPos::TopRight,
                true,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !self.fullscreen && ui.small_button(t!("停靠側欄", "Dock to sidebar")).clicked() {
                                self.settings.appearance.playlist_pos = "right".into();
                                self.settings.save();
                            }
                            self.playlist_view_button(ui);
                        });
                    });
                    self.playlist_body_ui(ui);
                },
            );
            self.show_playlist = open;
        }
        self.rename_window(ctx);
    }

    fn playlist_body_ui(&mut self, ui: &mut egui::Ui) {
        let th = crate::theme::theme(ui.ctx());
        let pal = th.palette;
        let mut goto = None;
        let mut edit = None;
        let mut remove_batch = false;
        let mut tab_act = self.tab_bar(ui);
        ui.separator();
        crate::ui_kit::page_transition(ui, egui::Id::unique("playlist_page"), self.view_tab as u64);

        // 工具列:搜尋欄 + 動作按鈕
        let prev_filter = self.pl_filter.clone();
        let search_w = (ui.available_width() - 4.0).max(100.0);
        crate::ui_kit::search_field(ui, "pl_search_input", &mut self.pl_filter, t!("搜尋清單標題…", "Filter playlist…"), search_w);
        if self.pl_filter != prev_filter {
            self.pl_dirty = true;
        }

        ui.horizontal_wrapped(|ui| {
            let (items, _, cur) = self.view_list();
            let n = items.len();
            ui.label(
                RichText::new(match (n, cur) {
                    (0, _) => t!("0 項", "0 items").to_string(),
                    (n, Some(c)) => format!("{} / {}", c + 1, n),
                    (n, None) => tf!("{n} 項", "{n} items"),
                })
                .size(th.type_scale[0])
                .color(pal.text_weak),
            );
            if self.view_tab == self.play_tab && (self.scanning || self.yt_loading) {
                ui.spinner();
            }
            if self.view_tab == self.play_tab && ui.small_button(t!("定位", "Current")).on_hover_text(t!("捲到正在播放的項目", "Scroll to current item")).clicked() {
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
                if ui.button(t!("反轉目前順序", "Reverse current order")).clicked() {
                    tab_act = Some(TabAction::Sort(SortKey::Reverse));
                    ui.close();
                }
                let has_orig = self.tabs.get(self.view_tab).is_some_and(|t| t.orig.is_some());
                if ui.add_enabled(has_orig, egui::Button::new(t!("恢復原始排序", "Restore original order"))).on_disabled_hover_text(t!("排序或調整順序之後才能恢復", "Available after sorting or reordering")).clicked() {
                    tab_act = Some(TabAction::RestoreOrder(self.view_tab));
                    ui.close();
                }
                ui.separator();
                let has_played = self.tabs.get(self.view_tab).is_some_and(|t| !t.played.is_empty());
                if ui.add_enabled(has_played, egui::Button::new(t!("清除播放紀錄", "Clear play history"))).clicked() {
                    tab_act = Some(TabAction::ClearPlayed(self.view_tab));
                    ui.close();
                }
            });
            ui.menu_button(t!("M3U", "M3U"), |ui| {
                if ui.button(t!("匯入 M3U…", "Import M3U…")).clicked() {
                    tab_act = Some(TabAction::Import);
                    ui.close();
                }
                if ui.button(t!("匯出 M3U…", "Export M3U…")).clicked() {
                    tab_act = Some(TabAction::Export);
                    ui.close();
                }
            });
            if self.sort_busy {
                ui.spinner();
            }
            let vt = self.view_tab;
            // 各清單獨立「記憶播放進度」設定(僅記已播曲目,不記單首秒數;支援自動跳過已播與手動清除)
            if let Some(t) = self.tabs.get(vt).filter(|t| !t.wt) {
                let (mut rem, mut skip, played_n, total_n) = (t.remember_progress, t.skip_played, t.played.len(), if vt == self.play_tab { self.playlist.len() } else { t.items.len() });
                let prog_lbl = if rem {
                    tf!("進度 {played_n}/{total_n}", "Progress {played_n}/{total_n}")
                } else {
                    t!("進度", "Progress").to_string()
                };
                ui.menu_button(prog_lbl, |ui| {
                    if ui
                        .checkbox(&mut rem, t!("記憶播放進度(僅記已播曲目)", "Remember progress (played tracks only)"))
                        .on_hover_text(t!("記錄已播過的項目並標示打勾,但不記錄單首秒數(再次選擇一律從頭播放)", "Marks played items without saving per-track timestamps (re-selecting always starts from 0:00)"))
                        .changed()
                    {
                        tab_act = Some(TabAction::RememberProgress(vt, rem));
                    }
                    if ui
                        .add_enabled(rem, egui::Checkbox::new(&mut skip, t!("自動播放跳過已播歌曲", "Skip played tracks on autoplay")))
                        .on_hover_text(t!("播完自動接下一首時跳過已播項目;清單循環且全部播完時自動重設", "Skips played items when auto-advancing; resets on repeat-all once everything is played"))
                        .changed()
                    {
                        tab_act = Some(TabAction::SkipPlayed(vt, skip));
                    }
                    ui.separator();
                    if ui.add_enabled(played_n > 0, egui::Button::new(t!("清除已播紀錄", "Clear played history"))).clicked() {
                        tab_act = Some(TabAction::ClearPlayed(vt));
                        ui.close();
                    }
                });
            }
            let mut saved = self.tabs.get(vt).map(|t| t.saved).unwrap_or(false);
            let primary = crate::is_primary();
            let hint = if primary {
                t!("保存這個播放清單,下次開啟播放器時還原", "Save this playlist and restore next time")
            } else {
                t!("只有第一個播放器視窗可以保存播放清單", "Only the primary window can save playlists")
            };
            if ui.add_enabled(primary, egui::Checkbox::new(&mut saved, t!("保存", "Save"))).on_hover_text(hint).on_disabled_hover_text(hint).changed() {
                tab_act = Some(TabAction::Save(vt, saved));
            }
            // YouTube / YouTube Music 清單:自動同步、排序方式與立即同步
            if let Some(t) = self.tabs.get(vt).filter(|t| t.yt_list.is_some()) {
                let (mut sync, order, busy) = (t.yt_sync, t.yt_sync_order, self.yt_sync_job.is_some());
                ui.menu_button(if sync { t!("同步(自動)", "Sync (auto)") } else { t!("同步", "Sync") }, |ui| {
                    if ui
                        .checkbox(&mut sync, t!("自動同步", "Auto-sync"))
                        .on_hover_text(t!("開啟清單時自動從 YouTube 同步最新內容", "Automatically sync with YouTube when this playlist is opened"))
                        .changed()
                    {
                        tab_act = Some(TabAction::YtSync(vt, sync));
                    }
                    ui.separator();
                    ui.label(RichText::new(t!("同步排序方式", "Sync order")).small().weak());
                    if ui
                        .radio(order == crate::tabs::YtSyncOrder::InsertByPosition, t!("保留本機順序,新歌依位置插入", "Keep local order, insert new at position"))
                        .clicked()
                    {
                        tab_act = Some(TabAction::YtSyncOrder(vt, crate::tabs::YtSyncOrder::InsertByPosition));
                    }
                    if ui
                        .radio(order == crate::tabs::YtSyncOrder::Remote, t!("完全依 YouTube 順序排列", "Match YouTube order"))
                        .clicked()
                    {
                        tab_act = Some(TabAction::YtSyncOrder(vt, crate::tabs::YtSyncOrder::Remote));
                    }
                    ui.separator();
                    if ui.add_enabled(!busy, egui::Button::new(t!("立即同步", "Sync now"))).clicked() {
                        tab_act = Some(TabAction::YtSyncNow(vt));
                        ui.close();
                    }
                });
                if busy {
                    ui.spinner();
                }
            }
        });

        // 多選批次操作列
        if !self.pl_selected.is_empty() {
            egui::Frame::new()
                .fill(pal.surface_alt)
                .corner_radius(egui::CornerRadius::same(th.radius.sm))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tf!("已選取 {} 項", "{} selected", self.pl_selected.len())).size(th.type_scale[0]).strong().color(pal.accent));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if crate::ui_kit::danger_button(ui, t!("移除所選", "Remove selected")).clicked() {
                                remove_batch = true;
                            }
                            if ui.small_button(t!("取消選取", "Clear")).clicked() {
                                self.pl_selected.clear();
                                self.pl_select_anchor = None;
                            }
                        });
                    });
                });
            if !ui.ctx().text_edit_focused() && ui.input(|i| i.key_pressed(Key::Delete)) {
                remove_batch = true;
            }
        }

        self.refresh_view();
        self.refresh_seen();
        let jump = self.lib.pl_jump.take();
        let mut top_row = self.lib.pl_top;
        let mut open_file_empty = false;
        let mut open_url_empty = false;
        let mut select_op: Option<(usize, bool, bool)> = None;
        let mut plain_anchor: Option<usize> = None;

        {
            let (items, titles, cur) = self.view_list();
            if items.is_empty() {
                crate::ui_kit::empty_state(
                    ui,
                    crate::ui_kit::Icon::List,
                    t!("清單目前是空的", "Playlist is empty"),
                    t!("拖放檔案或資料夾到視窗,或點選下方加入媒體", "Drag files here or add media below"),
                    |ui| {
                        ui.horizontal(|ui| {
                            if crate::ui_kit::primary_button(ui, t!("開啟檔案…", "Open file…")).clicked() {
                                open_file_empty = true;
                            }
                            if crate::ui_kit::secondary_button(ui, t!("新增網址…", "Add URL…")).clicked() {
                                open_url_empty = true;
                            }
                        });
                    },
                );
            } else if self.pl_view.is_empty() {
                crate::ui_kit::empty_state(
                    ui,
                    crate::ui_kit::Icon::Search,
                    t!("找不到符合的項目", "No matching items"),
                    t!("試試其他搜尋字詞或清除篩選條件", "Try a different keyword or clear the search"),
                    |_| {},
                );
            } else {
                let thumbs = self.settings.pl_view == "thumbs";
                let row_h = if thumbs { thumbstore::row_height(&th) } else { 34.0f32 };
                let full_h = row_h + ui.spacing().item_spacing.y;
                let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("pl_rows", self.view_tab));
                if self.pl_scroll_to_current {
                    let target = cur.unwrap_or_else(|| self.tabs.get(self.view_tab).map(|t| t.idx).unwrap_or(0));
                    if let Some(pos) = self.pl_view.iter().position(|&i| i == target) {
                        let above = if thumbs { 1.0 } else { 4.0 };
                        sa = sa.vertical_scroll_offset(((pos as f32 - above) * full_h).max(0.0));
                    }
                } else if let Some(top) = jump {
                    sa = sa.vertical_scroll_offset(top * full_h);
                }
                let wt_tab = self.tabs.get(self.view_tab).is_some_and(|t| t.wt);
                let can_dnd = self.pl_filter.trim().is_empty();
                let filter_q = self.pl_filter.trim().to_string();

                let out = sa.show_rows(ui, row_h, self.pl_view.len(), |ui, range| {
                    let w = ui.available_width();
                    for vi in range {
                        let i = self.pl_view[vi];
                        let Some(p) = items.get(i) else { continue };
                        let name = match titles.get(p) {
                            Some(t) => t.clone(),
                            None => p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
                        };
                        let is_cur = Some(i) == cur;
                        let played = !is_cur && self.tabs.get(self.view_tab).is_some_and(|t| t.remember_progress && t.played.contains(p));
                        let is_sel = self.pl_selected.contains(&i);
                        let missing = wt_tab && crate::together::is_placeholder(p);
                        let is_url = is_url_path(p);
                        let is_yt = p.to_str().is_some_and(|s| s.contains("youtube.com") || s.contains("youtu.be"));

                        let (row_rect, row_resp) = ui.allocate_exact_size(Vec2::new(w, row_h), Sense::click_and_drag());
                        let hovered = row_resp.hovered();

                        // 背景與選取框
                        let bg = if is_sel {
                            Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), if th.dark { 48 } else { 32 })
                        } else if is_cur {
                            pal.surface_alt
                        } else if hovered {
                            Color32::from_rgba_unmultiplied(pal.text.r(), pal.text.g(), pal.text.b(), 14)
                        } else {
                            Color32::TRANSPARENT
                        };
                        ui.painter().rect_filled(row_rect, egui::CornerRadius::same(th.radius.sm), bg);
                        if is_sel {
                            ui.painter().rect_stroke(row_rect, egui::CornerRadius::same(th.radius.sm), Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
                        }
                        crate::ui_kit::draw_focus_ring(ui, row_rect, th.radius.sm, &row_resp);

                        // 拖曳排序(DnD Payload: usize index)
                        if can_dnd {
                            if row_resp.drag_started() {
                                egui::DragAndDrop::set_payload(ui.ctx(), i);
                            }
                            if let Some(drag_from) = egui::DragAndDrop::payload::<usize>(ui.ctx()) {
                                if *drag_from != i && hovered {
                                    let line_y = if *drag_from > i { row_rect.top() } else { row_rect.bottom() };
                                    ui.painter().line_segment(
                                        [Pos2::new(row_rect.left() + 6.0, line_y), Pos2::new(row_rect.right() - 6.0, line_y)],
                                        Stroke::new(2.2, pal.accent),
                                    );
                                    if ui.input(|inp| inp.pointer.any_released()) {
                                        edit = Some(RowEdit::Move(*drag_from, i));
                                        egui::DragAndDrop::clear_payload(ui.ctx());
                                    }
                                }
                            }
                        }

                        // 片長與看過的位置(只用已知的資料,不為了顯示去讀檔案)
                        let key = p.to_string_lossy();
                        let seen = if is_cur && self.st.loaded && self.st.dur > 0.0 {
                            Some(home::Seen { pos: self.st.pos, dur: self.st.dur })
                        } else {
                            self.lib.seen.get(&*key).copied()
                        };
                        let frac = seen.and_then(|s| home::watched(s.pos, s.dur));

                        // 左側拖曳把手 + 播放圖示/序號 / 縮圖
                        let mut x = row_rect.left() + 6.0;
                        if can_dnd {
                            let hr = Rect::from_center_size(Pos2::new(x + 7.0, row_rect.center().y), Vec2::splat(14.0));
                            crate::ui_kit::paint_icon(ui.painter(), hr, crate::ui_kit::Icon::DragHandle, pal.text_weak.gamma_multiply(if hovered { 0.9 } else { 0.45 }));
                            x += 16.0;
                        }
                        if thumbs {
                            let ph = row_h - 10.0;
                            let pic = Rect::from_min_size(Pos2::new(x + 2.0, row_rect.top() + 5.0), Vec2::new((ph * 16.0 / 9.0).min(w * 0.38), ph));
                            // 沒有看過的位置就一定沒有縮圖:不必讀檔
                            let tex = seen.and_then(|_| self.thumbstore.tex(ui.ctx(), &key));
                            thumbstore::paint_picture(ui.painter(), &th, pic, tex.as_ref(), thumbstore::placeholder_icon(p), missing, frac);
                            if is_cur {
                                ui.painter().circle_filled(pic.center(), 14.0, Color32::from_black_alpha(170));
                                let ir = Rect::from_center_size(pic.center() + Vec2::new(1.0, 0.0), Vec2::splat(16.0));
                                crate::ui_kit::paint_icon(ui.painter(), ir, crate::ui_kit::Icon::Play, pal.accent);
                            }
                            x = pic.right() + 8.0;
                        } else {
                            if is_cur {
                                let pr = Rect::from_center_size(Pos2::new(x + 12.0, row_rect.center().y), Vec2::splat(14.0));
                                crate::ui_kit::paint_icon(ui.painter(), pr, crate::ui_kit::Icon::Play, pal.accent);
                            } else {
                                ui.painter().text(
                                    Pos2::new(x + 22.0, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    format!("{}", i + 1),
                                    FontId::monospace(th.type_scale[0]),
                                    pal.text_weak,
                                );
                            }
                            x += 28.0;
                        }

                        // 右側來源圖示與滑過顯示「移除 (×)」按鈕
                        let del_rect = Rect::from_center_size(Pos2::new(row_rect.right() - 16.0, row_rect.center().y), Vec2::splat(22.0));
                        // 縮圖檢視:移除鈕在右上、來源圖示在右下,標題寬度不會因為滑過而改變
                        let del_rect = if thumbs { Rect::from_center_size(Pos2::new(row_rect.right() - 16.0, row_rect.top() + 17.0), Vec2::splat(22.0)) } else { del_rect };
                        let low_y = row_rect.bottom() - 7.0 - th.type_scale[0] * 0.7;
                        let over_del = hovered && ui.input(|inp| inp.pointer.hover_pos().is_some_and(|hp| del_rect.contains(hp)));
                        let src_x = if hovered { del_rect.left() - 18.0 } else { row_rect.right() - 18.0 };
                        let src_rect = if thumbs {
                            Rect::from_center_size(Pos2::new(row_rect.right() - 16.0, low_y), Vec2::splat(14.0))
                        } else {
                            Rect::from_center_size(Pos2::new(src_x, row_rect.center().y), Vec2::splat(14.0))
                        };
                        let src_icon = if is_yt {
                            crate::ui_kit::Icon::SourceYoutube
                        } else if is_url {
                            crate::ui_kit::Icon::Link
                        } else {
                            crate::ui_kit::Icon::SourceLocal
                        };
                        crate::ui_kit::paint_icon(ui.painter(), src_rect, src_icon, pal.text_weak.gamma_multiply(0.75));

                        if hovered {
                            if over_del {
                                ui.painter().rect_filled(del_rect, 4.0, Color32::from_rgba_unmultiplied(pal.danger.r(), pal.danger.g(), pal.danger.b(), 36));
                            }
                            crate::ui_kit::paint_icon(ui.painter(), del_rect.shrink(4.0), crate::ui_kit::Icon::Close, if over_del { pal.danger } else { pal.text_weak });
                        }

                        // 標題繪製(截斷 + 搜尋命中高亮)
                        let mut max_title_w = (src_rect.left() - 6.0 - x).max(24.0);
                        if played {
                            let cr = Pos2::new(src_rect.left() - 10.0, src_rect.center().y);
                            let st = Stroke::new(1.6, pal.success);
                            ui.painter().line_segment([cr + Vec2::new(-4.0, 0.5), cr + Vec2::new(-1.5, 3.5)], st);
                            ui.painter().line_segment([cr + Vec2::new(-1.5, 3.5), cr + Vec2::new(4.0, -3.5)], st);
                            max_title_w = (max_title_w - 16.0).max(24.0);
                        }
                        let title_col = if missing {
                            pal.text_weak
                        } else if is_cur {
                            pal.accent
                        } else if played {
                            pal.text_weak
                        } else {
                            pal.text
                        };
                        let mut job = build_highlighted_job(&name, &filter_q, th.type_scale[1], title_col, pal.warning, missing);
                        if thumbs {
                            // 兩行標題 + 「序號 · 位置 / 片長」
                            job.wrap = thumbstore::wrap(row_rect.right() - 32.0 - x, 2);
                            let galley = ui.fonts_mut(|f| f.layout_job(job));
                            ui.painter().galley(Pos2::new(x, row_rect.top() + 6.0), galley, title_col);
                            let mut meta = format!("{}", i + 1);
                            match seen {
                                Some(s) if s.dur > 0.0 && frac.is_some_and(|f| f < 1.0) => meta.push_str(&format!("  ·  {} / {}", fmt_time(s.pos), fmt_time(s.dur))),
                                Some(s) if s.dur > 0.0 => meta.push_str(&format!("  ·  {}", fmt_time(s.dur))),
                                Some(s) => meta.push_str(&tf!("  ·  看到 {}", "  ·  at {}", fmt_time(s.pos))),
                                None => {}
                            }
                            let galley = thumbstore::elided(ui, &meta, th.type_scale[0], pal.text_weak, max_title_w, 1);
                            ui.painter().galley(Pos2::new(x, low_y - galley.size().y * 0.5), galley, pal.text_weak);
                        } else {
                            // 片長在右側,觀看進度是它下面的短橫條;太窄時讓給標題
                            if let Some(s) = seen.filter(|s| s.dur > 0.0 && w >= 240.0) {
                                let galley = ui.fonts_mut(|f| f.layout_no_wrap(fmt_time(s.dur), FontId::proportional(th.type_scale[0]), pal.text_weak));
                                let size = galley.size();
                                let right = x + max_title_w;
                                let tr = Rect::from_min_size(Pos2::new(right - size.x, row_rect.center().y - size.y * 0.5 - 1.0), size);
                                ui.painter().galley(tr.min, galley, pal.text_weak);
                                if let Some(f) = frac {
                                    let bar = Rect::from_min_size(Pos2::new(tr.left(), tr.bottom()), Vec2::new(size.x, 2.0));
                                    ui.painter().rect_filled(bar, 1.0, pal.border);
                                    ui.painter().rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * f, 2.0)), 1.0, pal.accent);
                                }
                                max_title_w = (max_title_w - size.x - 8.0).max(24.0);
                            }
                            job.wrap = thumbstore::wrap(max_title_w, 1);
                            let galley = ui.fonts_mut(|f| f.layout_job(job));
                            ui.painter().galley(Pos2::new(x, row_rect.center().y - galley.size().y * 0.5), galley, title_col);
                        }

                        // 點擊處理(支援移除鈕、Ctrl/Shift 多選、單擊播放)
                        if row_resp.clicked() {
                            if over_del {
                                edit = Some(RowEdit::Remove(i));
                            } else {
                                let mods = ui.input(|inp| inp.modifiers);
                                if mods.ctrl || mods.command || mods.shift {
                                    select_op = Some((i, mods.ctrl || mods.command, mods.shift));
                                } else {
                                    plain_anchor = Some(i);
                                    goto = Some(i);
                                }
                            }
                        }

                        let tip_str = if missing {
                            t!("這台電腦找不到這個檔案(依檔名尋找)。可在「一起看」視窗加入搜尋資料夾。", "File not found locally. Add search folders in Watch together.").to_string()
                        } else {
                            format!("{name}\n{}", p.to_string_lossy())
                        };
                        row_resp.clone().on_hover_text(tip_str);

                        row_resp.context_menu(|ui| {
                            if ui.button(t!("播放此項目", "Play")).clicked() {
                                goto = Some(i);
                                ui.close();
                            }
                            ui.separator();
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
                            if !self.pl_selected.is_empty() && self.pl_selected.contains(&i) {
                                if ui.button(tf!("移除已選取的 {} 項", "Remove {} selected", self.pl_selected.len())).clicked() {
                                    remove_batch = true;
                                    ui.close();
                                }
                            } else if ui.button(t!("從清單移除", "Remove from list")).clicked() {
                                edit = Some(RowEdit::Remove(i));
                                ui.close();
                            }
                        });
                    }
                });
                top_row = out.state.clamped_offset().y / full_h;
            }
        }

        self.lib.pl_top = top_row;
        self.pl_scroll_to_current = false;
        if let Some((i, ctrl, shift)) = select_op {
            toggle_select_pure(&mut self.pl_selected, &mut self.pl_select_anchor, i, ctrl, shift);
        }
        if let Some(i) = plain_anchor {
            self.pl_selected.clear();
            self.pl_select_anchor = Some(i);
        }
        if open_file_empty {
            self.open_dialog();
        }
        if open_url_empty {
            self.show_url = true;
        }
        if let Some(a) = tab_act {
            self.apply_tab_action(a);
        }
        if let Some(i) = goto {
            self.play_from_view(i);
        }
        if remove_batch {
            let sel: Vec<usize> = self.pl_selected.iter().copied().collect();
            self.remove_many_in_tab(self.view_tab, &sel);
        } else if let Some(e) = edit {
            self.row_edit(self.view_tab, e);
        }
    }
}

/// 復原快照(U4 移除後 10 秒內可無損還原)
#[derive(Clone)]
pub struct UndoRemoveSnapshot {
    pub tab: usize,
    pub items: Vec<PathBuf>,
    pub idx: usize,
    pub titles: HashMap<PathBuf, String>,
    /// 移除後的內容
    pub after: Vec<PathBuf>,
}

/// 要復原到哪個分頁:內容仍是移除後的樣子(`after`)的那一個,優先原本的編號。清空的清單只認原本的編號
fn undo_target(lists: &[&[PathBuf]], tab: usize, after: &[PathBuf]) -> Option<usize> {
    if lists.get(tab).is_some_and(|l| *l == after) {
        return Some(tab);
    }
    lists.iter().position(|l| !after.is_empty() && *l == after)
}

/// 純函式:一次移除多個索引(已排序、不重複)並正確維護播放索引 `cur_idx`
pub fn remove_indices_pure<T>(items: &mut Vec<T>, cur_idx: &mut usize, sorted_indices: &[usize]) -> Vec<T> {
    let mut removed = Vec::new();
    let mut kept = Vec::with_capacity(items.len());
    let mut gone = sorted_indices.iter().peekable();
    for (i, v) in std::mem::take(items).into_iter().enumerate() {
        if gone.next_if(|&&g| g == i).is_some() {
            removed.push(v);
        } else {
            kept.push(v);
        }
    }
    let before = sorted_indices.partition_point(|&i| i < *cur_idx);
    *cur_idx = (*cur_idx - before).min(kept.len().saturating_sub(1));
    *items = kept;
    removed
}

/// 純函式:Ctrl / Shift 多選狀態機
pub fn toggle_select_pure(
    selected: &mut std::collections::BTreeSet<usize>,
    anchor: &mut Option<usize>,
    clicked: usize,
    ctrl: bool,
    shift: bool,
) {
    if shift {
        let a = anchor.unwrap_or(clicked);
        let (lo, hi) = if a <= clicked { (a, clicked) } else { (clicked, a) };
        if !ctrl {
            selected.clear();
        }
        for k in lo..=hi {
            selected.insert(k);
        }
    } else if ctrl {
        if !selected.remove(&clicked) {
            selected.insert(clicked);
        }
        *anchor = Some(clicked);
    } else {
        selected.clear();
        selected.insert(clicked);
        *anchor = Some(clicked);
    }
}

/// 純函式:以字元不區分大小寫尋找搜尋命中區段 `(前段, 命中段, 後段)`
pub fn split_highlight<'a>(text: &'a str, query: &str) -> (&'a str, &'a str, &'a str) {
    let q = query.trim();
    if q.is_empty() {
        return (text, "", "");
    }
    let q_chars: Vec<char> = q.chars().flat_map(|c| c.to_lowercase()).collect();
    if q_chars.is_empty() {
        return (text, "", "");
    }
    let idx_chars: Vec<(usize, char)> = text.char_indices().collect();
    for start_i in 0..idx_chars.len() {
        let mut matched_end_byte = idx_chars[start_i].0;
        let mut qi = 0usize;
        let mut ci = start_i;
        while ci < idx_chars.len() && qi < q_chars.len() {
            let ch = idx_chars[ci].1;
            let low: Vec<char> = ch.to_lowercase().collect();
            if qi + low.len() <= q_chars.len() && q_chars[qi..qi + low.len()] == low[..] {
                qi += low.len();
                ci += 1;
                matched_end_byte = if ci < idx_chars.len() { idx_chars[ci].0 } else { text.len() };
            } else {
                break;
            }
        }
        if qi == q_chars.len() {
            let b0 = idx_chars[start_i].0;
            return (&text[..b0], &text[b0..matched_end_byte], &text[matched_end_byte..]);
        }
    }
    (text, "", "")
}

fn build_highlighted_job(
    text: &str,
    query: &str,
    font_size: f32,
    normal_col: Color32,
    hl_col: Color32,
    strikethrough: bool,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let base_fmt = egui::TextFormat {
        font_id: FontId::proportional(font_size),
        color: normal_col,
        strikethrough: if strikethrough { Stroke::new(1.0, normal_col) } else { Stroke::NONE },
        ..Default::default()
    };
    let (pre, hit, post) = split_highlight(text, query);
    if !pre.is_empty() {
        job.append(pre, 0.0, base_fmt.clone());
    }
    if !hit.is_empty() {
        let mut hl_fmt = base_fmt.clone();
        hl_fmt.color = hl_col;
        hl_fmt.background = Color32::from_rgba_unmultiplied(hl_col.r(), hl_col.g(), hl_col.b(), 42);
        job.append(hit, 0.0, hl_fmt);
    }
    if !post.is_empty() {
        job.append(post, 0.0, base_fmt);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn playlist_multi_remove_and_index_tracking() {
        let mut items = vec!["a", "b", "c", "d", "e"];
        let mut idx = 3; // pointing to "d"
        let removed = remove_indices_pure(&mut items, &mut idx, &[1, 4]);
        assert_eq!(removed, vec!["b", "e"]);
        assert_eq!(items, vec!["a", "c", "d"]);
        assert_eq!(idx, 2); // still pointing to "d"!
        // 所有組合都和「從後面一個一個移除」的結果相同
        for cur in 0..5usize {
            for mask in 0..32usize {
                let gone: Vec<usize> = (0..5).filter(|i| mask >> i & 1 == 1).collect();
                let (mut want, mut wi) = ((0..5).collect::<Vec<usize>>(), cur);
                for &i in gone.iter().rev() {
                    want.remove(i);
                    if i < wi {
                        wi -= 1;
                    }
                    wi = wi.min(want.len().saturating_sub(1));
                }
                let (mut got, mut gi) = ((0..5).collect::<Vec<usize>>(), cur);
                assert_eq!(remove_indices_pure(&mut got, &mut gi, &gone), gone);
                assert_eq!((got, gi), (want, wi), "cur {cur} remove {gone:?}");
            }
        }
    }

    #[test]
    fn undo_never_lands_on_another_list() {
        let l = |s: &str| s.chars().map(|c| PathBuf::from(c.to_string())).collect::<Vec<_>>();
        let (a, b, c) = (l("ab"), l("cd"), l("ef"));
        assert_eq!(undo_target(&[&a, &b, &c], 1, &b), Some(1));
        // 前面的分頁關掉了:跟著內容找到新的編號
        assert_eq!(undo_target(&[&b, &c], 1, &b), Some(0));
        // 清單已經換成別的內容
        assert_eq!(undo_target(&[&a, &c], 1, &b), None);
        // 全部移除後關掉前面的分頁:不能放進剛好也是空的分頁
        assert_eq!(undo_target(&[&[], &a], 1, &[]), None);
        assert_eq!(undo_target(&[&a, &[]], 1, &[]), Some(1));
    }

    #[test]
    fn playlist_ctrl_shift_multiselect() {
        let mut sel = std::collections::BTreeSet::new();
        let mut anchor = None;
        toggle_select_pure(&mut sel, &mut anchor, 1, false, false);
        assert_eq!(sel.iter().copied().collect::<Vec<_>>(), vec![1]);
        toggle_select_pure(&mut sel, &mut anchor, 4, false, true);
        assert_eq!(sel.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        toggle_select_pure(&mut sel, &mut anchor, 2, true, false);
        assert_eq!(sel.iter().copied().collect::<Vec<_>>(), vec![1, 3, 4]);
    }

    #[test]
    fn playlist_search_highlight_unicode_safe() {
        assert_eq!(split_highlight("01. 葬送的芙莉蓮 OP.mkv", "芙莉蓮"), ("01. 葬送的", "芙莉蓮", " OP.mkv"));
        assert_eq!(split_highlight("Blender Charge 4K", "charge"), ("Blender ", "Charge", " 4K"));
        assert_eq!(split_highlight("abc", "xyz"), ("abc", "", ""));
    }

    #[test]
    fn expand_m3u_paths_empty_and_mixed() {
        let dir = std::env::temp_dir().join(format!("sp_m3u_expand_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let empty = dir.join("empty.m3u");
        let invalid = dir.join("invalid.m3u8");
        let valid = dir.join("valid.m3u8");
        std::fs::write(&empty, "#EXTM3U\n").unwrap();
        std::fs::write(&invalid, "lavfi://sine\n\\\\evil\\share\\a.mp4\n").unwrap();
        std::fs::write(&valid, "#EXTM3U\n#EXTINF:10,Ep 1\nep1.mp4\n").unwrap();

        let mut titles = HashMap::new();
        let out = expand_m3u_paths(vec![empty.clone(), invalid.clone(), dir.join("missing.m3u")], &mut titles);
        assert!(out.is_empty());
        assert!(titles.is_empty());

        let direct = dir.join("other.mkv");
        let out = expand_m3u_paths(vec![valid.clone(), direct.clone()], &mut titles);
        assert_eq!(out, vec![dir.join("ep1.mp4"), direct]);
        assert_eq!(titles.get(&dir.join("ep1.mp4")).map(String::as_str), Some("Ep 1"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
