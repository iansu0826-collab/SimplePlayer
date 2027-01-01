//! 網址串流:開啟網址、YouTube 播放清單匯入、預先解析上一部 / 下一部、貼上、更新 yt-dlp。

use super::*;
use eframe::egui::TextEdit;
use crate::features::*;

/// 連續 `streak` 部無法播放後,還要不要再試下一部:最多 5 部,而且清單循環時不超過整份清單一輪
fn may_skip(streak: u32, len: usize) -> bool {
    (streak as usize) < len.min(5)
}

impl App {
    pub(crate) fn open_url(&mut self, url: &str) {
        let url = url.trim();
        if !is_url(url) {
            self.osd(t!("不是有效的網址(需以 http:// 或 https:// 開頭)", "Not a valid URL (must start with http:// or https://)"));
            return;
        }
        if self.try_import_playlist(url) {
            return;
        }
        self.prepare_target_tab();
        self.auto_name_play_tab(t!("網址", "URLs"));
        self.cancel_yt_import();
        self.open_playlist(vec![PathBuf::from(url)], 0);
    }

    /// 使用者開了別的東西:放棄還在讀取中的播放清單(否則讀完會蓋掉新開的檔案)
    pub(crate) fn cancel_yt_import(&mut self) {
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        if self.yt_loading {
            self.yt_gen += 1;
            self.yt_loading = false;
        }
        self.yt_titles.clear();
        self.cancel_prefetch();
    }

    // -----------------------------------------------------------------------
    // YouTube 播放清單
    // -----------------------------------------------------------------------

    /// 網址是 YouTube 播放清單就在背景匯入,回傳 true;不是就回傳 false(照一般網址處理)。
    /// 網址同時指向某部影片(watch?v=...&list=...)時,先立刻播那部,清單讀完再補上。
    pub(crate) fn try_import_playlist(&mut self, url: &str) -> bool {
        let Some(list) = crate::ytlist::parse_url(url) else { return false };
        let Some(ytdlp) = self.ytdlp.clone() else {
            self.error = Some(t!("匯入 YouTube 播放清單需要 yt-dlp。請重新執行 build.bat 下載。", "Importing a YouTube playlist needs yt-dlp. Run build.bat again to download it.").into());
            return true;
        };
        // 匯入到播放中的分頁;它是保存的分頁時改開新分頁
        self.prepare_target_tab();
        self.reset_tab_meta();
        // 記住來源:之後可以(自動)同步最新內容。合輯(RD…)是動態產生的,不同步
        if !list.is_mix() {
            let sync = self.settings.yt_sync_default;
            if let Some(t) = self.tabs.get_mut(self.play_tab) {
                t.yt_list = Some((list.list.clone(), list.music));
                t.yt_sync = sync;
                t.last_sync = Some(Instant::now());
            }
        }
        self.auto_name_play_tab(t!("YouTube 播放清單", "YouTube playlist"));
        // 取消上一次還沒完成的匯入,以及資料夾掃描
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        self.scan_gen += 1;
        self.scanning = false;
        self.yt_gen += 1;
        self.yt_loading = true;
        self.yt_fail_streak = 0;
        self.yt_titles.clear();
        self.cancel_prefetch();
        // 清單網址本身不是可播放的項目:不要讓「多選合併」把它當成清單的一項
        self.ipc_burst.retain(|p| p.to_str() != Some(url));
        let cancel = Arc::new(AtomicBool::new(false));
        self.yt_cancel = Some(cancel.clone());
        dbg_t(&format!("yt playlist import: list={} video={:?}", list.list, list.video));
        if let Some(v) = &list.video {
            self.open_playlist(vec![PathBuf::from(list.watch(v))], 0);
            self.osd(t!("正在讀取播放清單…", "Reading the playlist…"));
        } else {
            self.osd(t!("正在讀取 YouTube 播放清單…", "Reading the YouTube playlist…"));
        }
        crate::ytlist::spawn_fetch(
            self.yt_gen,
            list,
            ytdlp,
            tool_path("deno"),
            self.yt_cookie_args(),
            cancel,
            self.yt_tx.clone(),
            self.wake.clone(),
        );
        true
    }

    pub(crate) fn poll_yt(&mut self) {
        while let Ok(r) = self.yt_rx.try_recv() {
            // 清單同步(背景讀取最新內容併進已匯入的清單)
            if self.yt_sync_job.as_ref().is_some_and(|(g, _)| *g == r.gen) {
                self.apply_yt_sync(r);
                continue;
            }
            if r.gen != self.yt_gen {
                continue; // 已經開了別的東西
            }
            // 第一頁先到時還在讀其餘部分:保留「讀取中」與取消用的旗標
            if !r.partial {
                self.yt_loading = false;
                self.yt_cancel = None;
            }
            dbg_t(&format!(
                "yt playlist fetched{}: {} entries, {} skipped, {:.0} ms, error={:?}",
                if r.partial { " (first page)" } else { "" },
                r.entries.len(),
                r.skipped,
                r.ms,
                r.error
            ));
            if let Some(e) = r.error {
                let msg = tf!("無法讀取 YouTube 播放清單:\n{e}", "Can't read the YouTube playlist:\n{e}");
                if !self.yt_titles.is_empty() {
                    self.osd(t!("無法讀取完整的播放清單,只播放已載入的部分", "Couldn't read the whole playlist; playing the part that loaded")); // 第一頁已經在播
                } else if r.list.video.is_some() {
                    self.osd(t!("無法讀取播放清單,只播放這部影片", "Couldn't read the playlist; playing only this video")); // 影片已經在播
                } else {
                    self.error = Some(msg);
                }
                continue;
            }
            if r.entries.is_empty() {
                if r.list.video.is_none() {
                    self.error = Some(t!("這份播放清單裡沒有可以播放的影片(可能是私人或已刪除的影片)", "This playlist has no playable videos (they may be private or deleted)").into());
                }
                continue;
            }
            let mut list: Vec<PathBuf> = Vec::with_capacity(r.entries.len() + 1);
            self.yt_titles.clear();
            for e in &r.entries {
                let p = PathBuf::from(r.list.watch(&e.id));
                self.yt_titles.insert(p.clone(), e.title.clone());
                list.push(p);
            }
            let n = list.len();
            match r.list.video.as_deref().map(|v| PathBuf::from(r.list.watch(v))) {
                Some(cur) => {
                    // 正在播的那部:在清單裡就定位到它,不在(例如超過上限)就放在最前面
                    let idx = match list.iter().position(|p| *p == cur) {
                        Some(i) => i,
                        None => {
                            list.insert(0, cur.clone());
                            0
                        }
                    };
                    if self.cur_path.as_ref() == Some(&cur) {
                        self.playlist = list;
                        self.idx = idx;
                    } else {
                        self.open_playlist(list, idx);
                    }
                }
                None => {
                    // 完整清單在第一頁之後送到:正在播的影片還在清單裡就只換清單,不重新載入
                    match self.cur_path.as_ref().and_then(|c| list.iter().position(|p| p == c)) {
                        Some(i) if !self.playlist.is_empty() => {
                            self.playlist = list;
                            self.idx = i;
                        }
                        _ => self.open_playlist(list, 0),
                    }
                }
            }
            self.pl_dirty = true;
            if !r.title.is_empty() {
                self.auto_name_play_tab(&r.title);
            }
            let name = if r.title.is_empty() { t!("播放清單", "Playlist").to_string() } else { tf!("「{}」", "'{}'", r.title) };
            let skipped = if r.skipped > 0 { tf!(",略過 {} 部無法播放的影片", ", skipped {} unplayable videos", r.skipped) } else { String::new() };
            if r.partial {
                self.osd(tf!("已載入{name}的前 {n} 部,正在讀取其餘…", "Loaded the first {n} of {name}, reading the rest…"));
            } else {
                self.osd(tf!("已匯入{name}:{n} 部{skipped}", "Imported {name}: {n} videos{skipped}"));
            }
        }
    }

    /// 背景預先解析 YouTube 清單的下一部與上一部(一次只跑一個 yt-dlp,下一部優先)。
    /// 結果保留給「目前、上一部、下一部」三部:往下播之後,剛播完的那部就是新的「上一部」,不必重新解析。
    /// 播放中每秒呼叫一次;沒事做時很快就返回。
    pub(crate) fn start_prefetch_next(&mut self) {
        let Some(cur) = self.cur_path.clone() else { return };
        if !self.yt_titles.contains_key(&cur) {
            return; // 只對匯入的 YouTube 清單做
        }
        let format = self.ytdl_fmt();
        let next = self.next_auto_index();
        let window: Vec<PathBuf> = [Some(self.idx), next, self.idx.checked_sub(1)].into_iter().flatten().filter_map(|i| self.playlist.get(i).cloned()).collect();
        // 不在範圍內、太舊、畫質設定改了、用過失敗的:停掉並刪檔
        let before = self.yt_prefetch.len();
        let mut kept = Vec::new();
        for p in self.yt_prefetch.drain(..) {
            if window.contains(&p.url) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad {
                kept.push(p);
            } else {
                p.cancel.store(true, Ordering::Release);
            }
        }
        self.yt_prefetch = kept;
        if self.yt_prefetch.len() != before || !self.prefetch_dir_cleaned {
            let keep: Vec<PathBuf> = self.yt_prefetch.iter().flat_map(|p| [p.file.clone(), crate::ytlist::chapters_file(&p.file)]).collect();
            crate::ytlist::clear_prefetch_dir(&keep);
            self.prefetch_dir_cleaned = true;
        }
        // 一次只跑一個(不和正在播的影片搶網路與 CPU)
        if self.yt_prefetch.iter().any(|p| !p.done.load(Ordering::Acquire)) {
            return;
        }
        let (Some(ytdlp), Some(dir)) = (self.ytdlp.clone(), crate::ytlist::prefetch_dir()) else { return };
        for i in [next, self.idx.checked_sub(1)].into_iter().flatten() {
            let Some(url) = self.playlist.get(i).cloned() else { continue };
            // 已經有了(含解析失敗的:不重試,等它離開範圍)
            if !self.yt_titles.contains_key(&url) || self.yt_prefetch.iter().any(|p| p.url == url) {
                continue;
            }
            // 只接受從清單匯入時驗證過的 watch 網址,影片 ID 再驗證一次
            let Some(id) = url
                .to_str()
                .and_then(|s| s.strip_prefix("https://www.youtube.com/watch?v=").or_else(|| s.strip_prefix("https://music.youtube.com/watch?v=")))
                .filter(|i| crate::ytlist::valid_video_id(i))
                .map(str::to_string)
            else {
                continue;
            };
            let file = crate::ytlist::prefetch_file(&dir, &id);
            let (ready, done, cancel) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            dbg_t(&format!("yt prefetch start: {id} ({})", if Some(i) == next { "next" } else { "previous" }));
            crate::ytlist::spawn_prefetch(id, file.clone(), format.clone(), ytdlp, tool_path("deno"), self.yt_cookie_args(), ready.clone(), done.clone(), cancel.clone());
            self.yt_prefetch.push(Prefetch { url, file, format, ready, done, cancel, at: Instant::now(), bad: false, direct: None });
            return;
        }
    }

    /// 直接執行 yt-dlp 讀 YouTube 時的登入參數(沒設定、或這次執行期間讀取失敗過時是空的)
    pub(crate) fn yt_cookie_args(&self) -> Vec<String> {
        if self.yt_cookie_failed {
            return Vec::new();
        }
        yt_cookies(&self.settings).map(|c| c.cli_args()).unwrap_or_default()
    }

    pub(crate) fn cancel_prefetch(&mut self) {
        for p in self.yt_prefetch.drain(..) {
            p.cancel.store(true, Ordering::Release);
        }
        self.prefetch_dir_cleaned = false;
    }

    /// 用這個網址的預先解析 / 直連結果開失敗了(或串流中斷要重新取得網址):之後不再用它
    pub(crate) fn prefetch_mark_bad(&mut self, path: &Path) {
        crate::streamfast::mark_bad(path);
        for p in self.yt_prefetch.iter_mut().filter(|p| p.url == path) {
            p.bad = true;
        }
    }

    /// 這部影片可以直接開(預先解析好、組得出串流網址)時,回傳組好的結果
    pub(crate) fn prefetch_direct(&mut self, path: &Path) -> Option<crate::ytdirect::Direct> {
        let format = self.ytdl_fmt();
        let avoid = features::avoid_av1(&self.settings, &self.gl_renderer);
        let mut parsed_tiers = None;
        let out = {
            let p = self.yt_prefetch.iter_mut().find(|p| p.url == path)?;
            let usable = p.ready.load(Ordering::Acquire) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad && p.file.is_file();
            if !usable {
                return None;
            }
            if p.direct.is_none() {
                let t0 = Instant::now();
                let d = std::fs::read(&p.file).ok().and_then(|j| {
                    let tiers = crate::netstat::parse_format_bitrates(&j, avoid);
                    if !tiers.is_empty() {
                        parsed_tiers = Some(tiers);
                    }
                    crate::ytdirect::build(&j)
                });
                dbg_t(&format!("yt direct build: {} in {:.1} ms", d.is_some(), t0.elapsed().as_secs_f64() * 1000.0));
                p.direct = Some(d);
            }
            p.direct.clone().flatten()
        };
        if let Some(t) = parsed_tiers {
            self.yt_bitrates.insert(path.to_path_buf(), t);
        }
        out
    }

    /// 直接開啟用的 per-file 選項(含章節檔)
    pub(crate) fn direct_opts(&self, path: &Path, d: &crate::ytdirect::Direct) -> String {
        let mut opts = vec![
            "access-references=yes".to_string(),
            features::stream_cache_opts(self.net.pause_wait),
        ];
        opts.extend(d.opts.iter().cloned());
        if let (Some(ch), Some(p)) = (&d.chapters, self.yt_prefetch.iter().find(|p| p.url == path)) {
            let f = crate::ytlist::chapters_file(&p.file);
            if std::fs::write(&f, ch).is_ok() {
                opts.push(format!("chapters-file={}", mpv_escape(&f.to_string_lossy())));
            }
        }
        opts.join(",")
    }

    /// 要開的網址有可用的預先解析結果時,回傳開啟方式(並記下用了預先解析的結果)。
    /// 結果太舊、畫質設定已經改了、還沒解析完,就回傳 None,照一般方式讓 ytdl hook 自己解析。
    pub(crate) fn prefetch_plan(&mut self, path: &Path) -> Option<LoadPlan> {
        if let Some(d) = self.prefetch_direct(path) {
            self.yt_prefetch_used = Some(path.to_path_buf());
            dbg_t("yt prefetch used (direct)");
            let opts = self.direct_opts(path, &d);
            return Some(LoadPlan::Direct { url: d.url, opts, subs: d.subs });
        }
        let format = self.ytdl_fmt();
        let avoid = features::avoid_av1(&self.settings, &self.gl_renderer);
        let file = {
            let p = self.yt_prefetch.iter().find(|p| p.url == path)?;
            let usable = p.ready.load(Ordering::Acquire) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad && p.file.is_file();
            if !usable {
                dbg_t("yt prefetch not usable (not ready / stale / format changed / failed before)");
                return None;
            }
            p.file.clone()
        };
        if !self.yt_bitrates.contains_key(path) {
            if let Ok(j) = std::fs::read(&file) {
                let tiers = crate::netstat::parse_format_bitrates(&j, avoid);
                if !tiers.is_empty() {
                    self.yt_bitrates.insert(path.to_path_buf(), tiers);
                }
            }
        }
        // 無法直接開(直播等):讓 yt-dlp 讀結果檔。ytdl-raw-options 是整串取代,要連同原本的固定參數一起給
        let raw = format!("{},load-info-json={}", ytdl_raw_base(), mpv_escape(&file.to_string_lossy()));
        self.yt_prefetch_used = Some(path.to_path_buf());
        dbg_t("yt prefetch used (load-info-json)");
        Some(LoadPlan::Hook(format!(
            "access-references=yes,{},stream-lavf-o={},ytdl-raw-options={}",
            features::stream_cache_opts(self.net.pause_wait),
            mpv_escape(&features::lavf_opts(&[])),
            mpv_escape(&raw)
        )))
    }

    // -----------------------------------------------------------------------
    // 清單的下一部先交給 mpv(prefetch-playlist):快播完時 mpv 就先開好下一部的串流,
    // 播完直接接上(或按「下一部」時直接切過去),不必重新開啟
    // -----------------------------------------------------------------------

    /// 剩下多少秒時把下一部排進 mpv 的播放清單。
    /// 不早點排:排了之後串流中斷也會被 mpv 當成播完而跳下一部(就不會自動重連)
    const QUEUE_NEXT_SECS: f64 = 60.0;

    /// 每秒呼叫:符合條件就把下一部排進 mpv 的清單;條件不再成立就撤掉
    pub(crate) fn queue_next_tick(&mut self) {
        // 連續失敗的計數:真的播了幾秒才算這部可以播(只載入成功、一播就中斷的不算)
        if self.yt_fail_streak > 0 && !self.st.paused && !self.st.buffering {
            self.yt_ok_secs += 1;
            if self.yt_ok_secs >= 5 {
                self.yt_fail_streak = 0;
            }
        }
        let next = self.next_auto_index().and_then(|i| self.playlist.get(i)).cloned();
        let want = matches!(self.settings.end_action.as_str(), "next" | "loop_all")
            && !self.sleep.end_of_file()
            && self.st.loaded
            && self.st.dur > 0.0
            && self.cur_path.as_ref().is_some_and(|c| self.yt_titles.contains_key(c))
            && next.as_ref().is_some_and(|n| self.yt_titles.contains_key(n));
        if let Some(q) = self.mpv_next.clone() {
            // 已排入的不再是下一部(清單改了、設定改了):撤掉
            if !want || next.as_ref() != Some(&q) {
                dbg_t("mpv next: removed");
                self.mpv.command_async(&["playlist-clear"]);
                self.mpv_next = None;
            }
            return;
        }
        if !want || self.st.dur - self.st.pos > Self::QUEUE_NEXT_SECS {
            return;
        }
        let Some(next) = next else { return };
        let Some(d) = self.prefetch_direct(&next) else { return };
        let mut opts = self.direct_opts(&next, &d);
        // 下一部自己的開始位置與自動選軌(這些選項在 mpv 自己接到下一部時就要生效);
        // 已靠 prefetch-playlist 提前緩衝,關閉 cache-pause-initial 避免換曲瞬間卡在 core-idle 不動
        let start = if self.play_tab_remembers_progress() {
            "none".into()
        } else {
            self.resume.get(&next.to_string_lossy()).filter(|s| *s > 5.0).map(|s| format!("{s:.3}")).unwrap_or_else(|| "none".into())
        };
        opts.push_str(&format!(",start={start},aid=auto,sid=auto,cache-pause-initial=no"));
        // mpv 自己接到下一部時會用 af 選項重建濾鏡:即時調整過的等化器要先寫回選項
        self.refresh_af_if_stale();
        if self.mpv.command(&["loadfile", &d.url, "append", "-1", &opts]).is_ok() {
            dbg_t(&format!("mpv next: queued {}", next.display()));
            self.yt_pending_subs.insert(next.clone(), d.subs);
            self.mpv_next = Some(next);
        }
    }

    /// mpv 的 playlist-pos 變了:如果是接到了排好的下一部,同步程式自己的狀態
    pub(crate) fn on_playlist_pos(&mut self, pos: i64) {
        if pos != 1 {
            return;
        }
        let Some(next) = self.mpv_next.take() else { return };
        let requested = std::mem::take(&mut self.mpv_next_requested);
        dbg_t(&format!("mpv next: started ({})", if requested { "user" } else { "auto" }));
        if !requested {
            // mpv 播完自己接下去:先把剛播完的那一首記為已播,再把清單位置跟著往下
            self.mark_current_played();
            let at = self.next_auto_index().filter(|&i| self.playlist[i] == next);
            match at.or_else(|| self.playlist.iter().position(|p| *p == next)) {
                Some(i) => self.idx = i,
                None => {
                    // 清單已經沒有這部(極少見):照目前清單重新開
                    self.mpv.command_async(&["playlist-clear"]);
                    self.load_current();
                    return;
                }
            }
            self.advancing = Some(next.clone());
            self.load_current();
        }
        self.yt_prefetch_used = Some(next);
        // 只留正在播的這一項
        self.mpv.command_async(&["playlist-remove", "0"]);
    }

    /// 清單裡的 YouTube 影片無法播放時,自動跳到下一部。回傳 true 表示已處理(不顯示錯誤視窗)。
    pub(crate) fn yt_skip_failed(&mut self) -> bool {
        let Some(cur) = self.cur_path.clone() else { return false };
        let Some(title) = self.yt_titles.get(&cur).cloned() else { return false };
        // 連續失敗太多次就停下來顯示錯誤(例如網路斷線,整份清單都會失敗)
        // 清單循環時,整份清單都試過一輪也要停,不能一直繞圈
        let Some(next) = self.next_index() else { return false };
        if !may_skip(self.yt_fail_streak, self.playlist.len()) {
            return false;
        }
        self.yt_fail_streak += 1;
        self.yt_ok_secs = 0;
        dbg_t(&format!("yt_skip_failed: {} (streak={}, errors={:?})", cur.display(), self.yt_fail_streak, self.last_errors));
        self.osd(tf!("無法播放,已跳過:{}", "Can't play, skipped: {}", clip_text(&title, 60)));
        self.play_index(next);
        true
    }

    pub(crate) fn handle_paste(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pasted: Option<String> = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Paste(s) => Some(s.clone()),
                _ => None,
            })
        });
        let Some(s) = pasted else { return };
        let s = s.trim().trim_matches('"').to_string();
        if is_url(&s) {
            self.open_url(&s);
        } else if !crate::m3u::is_unc_path(&s) && !playlist::looks_like_scheme(&s) {
            let p = PathBuf::from(&s);
            if p.is_file() && is_sub(&p) {
                self.add_subtitle(&p);
            } else if p.exists() {
                self.open_paths(vec![p], false);
            }
        }
    }

    pub(crate) fn url_window(&mut self, ctx: &egui::Context) {
        if !self.show_url {
            return;
        }
        let mut open = true;
        let mut go = false;
        let mut cancel = false;
        let first = !self.url_focused;
        crate::ui_kit::dialog(
            ctx,
            t!("開啟網址", "Open URL"),
            &mut open,
            460.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
                ui.label(t!("貼上影片網址:YouTube 等 yt-dlp 支援的網站,或直接的影片連結。", "Paste a video URL: YouTube and other sites yt-dlp supports, or a direct video link."));
                ui.label(RichText::new(t!("YouTube 播放清單網址(含 list=)會匯入整份清單。", "A YouTube playlist URL (with list=) imports the whole playlist.")).small().weak());
                let r = ui.add(TextEdit::singleline(&mut self.url_input).desired_width(430.0).hint_text("https://"));
                if first {
                    r.request_focus();
                    self.url_focused = true;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
                if self.ytdlp.is_none() {
                    crate::ui_kit::warn(
                        ui,
                        t!("找不到 yt-dlp:只能播放直接的影片連結。要看 YouTube,請重新執行 build.bat 下載 yt-dlp。", "yt-dlp not found: only direct video links can be played. To watch YouTube, run build.bat again to download yt-dlp."),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui_kit::primary_button(ui, t!("開啟", "Open")).clicked() {
                        go = true;
                    }
                    if crate::ui_kit::secondary_button(ui, t!("取消", "Cancel")).clicked() {
                        cancel = true;
                    }
                });
            },
        );
        if go {
            let u = self.url_input.clone();
            if is_url(&u) {
                open = false;
                self.open_url(&u);
            } else {
                self.osd(t!("不是有效的網址", "Not a valid URL"));
            }
        }
        if cancel || !open {
            self.show_url = false;
            self.url_focused = false;
        }
    }

    pub(crate) fn update_ytdlp(&mut self, ctx: &egui::Context) {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Some(exe) = self.ytdlp.clone() else {
            self.osd(t!("找不到 yt-dlp", "yt-dlp not found"));
            return;
        };
        if BUSY.swap(true, Ordering::AcqRel) {
            self.osd(t!("正在更新 yt-dlp…", "Updating yt-dlp…"));
            return;
        }
        self.osd(t!("正在更新 yt-dlp…", "Updating yt-dlp…"));
        let (tx, ctx) = (self.clip_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    BUSY.store(false, Ordering::Release);
                }
            }
            let _guard = Guard;
            let mut cmd = std::process::Command::new(&exe);
            cmd.arg("-U").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
            if let Some(dir) = exe.parent() {
                cmd.current_dir(dir);
            }
            crate::util::no_window(&mut cmd);
            let msg = match cmd.spawn() {
                Ok(child) => {
                    #[cfg(windows)]
                    let _job = crate::ytlist::Job::for_child(&child);
                    match child.wait_with_output() {
                        Ok(o) => {
                            let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
                            let last = text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").to_string();
                            if o.status.success() {
                                format!("yt-dlp: {last}")
                            } else {
                                tf!("yt-dlp 更新失敗: {last}", "yt-dlp update failed: {last}")
                            }
                        }
                        Err(e) => tf!("無法執行 yt-dlp: {e}", "Can't run yt-dlp: {e}"),
                    }
                }
                Err(e) => tf!("無法執行 yt-dlp: {e}", "Can't run yt-dlp: {e}"),
            };
            let _ = tx.send(ClipMsg(msg));
            ctx.request_repaint();
        });
    }

    // -----------------------------------------------------------------------
    // 畫質
    // -----------------------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failing_playlist_never_loops_forever() {
        // 整份清單都放不了、又設定清單循環(下一部永遠存在):跳過的次數仍有上限
        for (len, max) in [(1, 1), (2, 2), (3, 3), (50, 5)] {
            let mut streak = 0;
            while may_skip(streak, len) {
                streak += 1;
            }
            assert_eq!(streak, max);
        }
    }
}
