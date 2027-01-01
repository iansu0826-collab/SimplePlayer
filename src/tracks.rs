//! 音軌 / 字幕切換、外部字幕、延遲調整與「音軌 / 字幕」選單。

use super::*;
use crate::features::*;

impl App {
    /// 從 `track-list` 屬性(mpv_node 陣列,隨屬性變更事件送來)建立音軌清單。
    pub(crate) fn apply_tracks(&mut self, list: &crate::mpv::Value) {
        self.tracks.clear();
        // 主字幕(main-selection = 0)以清單為準:sub-reload 時 mpv 先移除再加回,
        // sid 的變更通知可能停在「no」,不會再通知選回來的那一條
        let mut primary_sub: Option<String> = None;
        for t in list.as_array().iter().take(200) {
            if t.get("type").and_then(|v| v.as_str()) == Some("sub")
                && t.get("selected").and_then(|v| v.as_bool()).unwrap_or(false)
                && t.get("main-selection").and_then(|v| v.as_i64()) == Some(0)
            {
                primary_sub = t.get("id").and_then(|v| v.as_i64()).map(|i| i.to_string());
            }
        }
        if let Some(id) = primary_sub {
            if self.sub_user_off {
                // 使用者已手動關閉字幕:攔截在途的非同步 sub-add select 或 mpv 自動選軌
                dbg_t(&format!("apply_tracks: clearing unexpected primary_sub={id} while sub_user_off=true"));
                self.mpv.set_str("sid", "no");
                self.sid = "no".into();
            } else {
                self.sid = id;
            }
            self.sub_reloading = false;
        }
        for t in list.as_array().iter().take(200) {
            let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default();
            let b = |k: &str| t.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
            let id = t.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
            if id < 0 {
                continue;
            }
            let ext_file = s("external-filename");
            let t = Track {
                id,
                title: clip_text(s("title"), 200),
                lang: clip_text(s("lang"), 32),
                codec: clip_text(s("codec"), 32),
                external: b("external"),
                default: b("default"),
                channels: t.get("demux-channel-count").and_then(|v| v.as_i64()).unwrap_or(0),
                kind: clip_text(s("type"), 16),
                // 路徑上限:超長的不處理(只用來找外部字幕檔)
                // 內容直接放在網址裡的字幕(Bilibili 的 CC / AI 字幕:edl://...;%長度%data://text/plain,<SRT>)整段保留,翻譯時要用
                external_filename: if ext_file.len() <= 4096 || (ext_file.len() <= 8 * 1024 * 1024 && (ext_file.starts_with("data:") || (ext_file.starts_with("edl://") && ext_file.contains("%data:")))) { ext_file.to_string() } else { String::new() },
                selected: b("selected"),
                albumart: b("albumart"),
                yt: YtSub::classify(ext_file),
            };
            if crate::dbg_on() {
                eprintln!("track {} {}{}", t.kind, t.label(), if t.selected { " [selected]" } else { "" });
            }
            // 我們產生的字幕(重新載入後 mpv 會丟掉標題與語言):補回來
            let mut t = t;
            if t.kind == "sub" && t.external && t.title.is_empty() {
                if let Some(title) = self.sub_titles.get(&PathBuf::from(&t.external_filename)) {
                    t.title = title.clone();
                    t.lang = "zh-Hant".into();
                }
            }
            self.tracks.push(t);
        }
        self.after_tracks_changed();
    }

    pub(crate) fn tracks_of(&self, kind: &str) -> Vec<Track> {
        self.tracks.iter().filter(|t| t.kind == kind).cloned().collect()
    }

    pub(crate) fn select_track(&mut self, kind: &str, id: Option<i64>) {
        let prop = if kind == "audio" { "aid" } else { "sid" };
        let v = id.map(|i| i.to_string()).unwrap_or_else(|| "no".into());
        if kind == "audio" {
            self.refresh_af_if_stale();
        }
        self.mpv.set_str(prop, &v);
        if kind == "audio" {
            self.aid = v;
        } else {
            self.sid = v;
            self.sub_user_off = id.is_none();
            self.sub_autoselected_for = self.cur_path.clone();
            self.sub_reloading = false;
            if let Some(tid) = id {
                if self.sub_needs_reload.remove(&tid) {
                    self.mpv.command_async(&["sub-reload", &tid.to_string()]);
                    self.sub_reloading = true;
                }
            }
            self.update_bilingual();
        }
        let label = match id {
            None => t!("關閉", "Off").to_string(),
            Some(i) => self
                .tracks
                .iter()
                .find(|t| t.kind == kind && t.id == i)
                .map(|t| t.label())
                .unwrap_or_else(|| format!("#{i}")),
        };
        self.osd(format!("{}: {}", if kind == "audio" { t!("音軌", "Audio") } else { t!("字幕", "Subtitles") }, label));
    }

    pub(crate) fn cycle_track(&mut self, kind: &str) {
        let list = self.tracks_of(kind);
        if list.is_empty() {
            self.osd(if kind == "audio" { t!("沒有音軌", "No audio tracks") } else { t!("沒有字幕", "No subtitles") });
            return;
        }
        let cur = if kind == "audio" { &self.aid } else { &self.sid };
        let cur_idx = list.iter().position(|t| t.id.to_string() == *cur);
        // 字幕循環包含「關閉」;音軌不包含
        let next = match cur_idx {
            Some(i) if i + 1 < list.len() => Some(list[i + 1].id),
            Some(_) if kind == "sub" => None,
            _ => Some(list[0].id),
        };
        self.select_track(kind, next);
    }

    pub(crate) fn toggle_sub_visibility(&mut self) {
        self.sub_visible = !self.sub_visible;
        self.mpv.set_flag("sub-visibility", self.sub_visible);
        self.mpv.set_flag("secondary-sub-visibility", self.sub_visible);
        self.osd(if self.sub_visible { t!("顯示字幕", "Subtitles shown") } else { t!("隱藏字幕", "Subtitles hidden") });
    }

    pub(crate) fn add_subtitle(&mut self, p: &Path) {
        if !self.st.loaded {
            self.osd(t!("請先開啟影片再載入字幕", "Open a video before loading subtitles"));
            return;
        }
        let ps = p.to_string_lossy().into_owned();
        if ps.is_empty() || ps.len() > 32_768 || ps.contains('\0') || crate::m3u::is_unc_path(&ps) || playlist::looks_like_scheme(&ps) {
            self.osd(t!("不支援的字幕路徑", "Unsupported subtitle path"));
            return;
        }
        if self.mpv.command(&["sub-add", &ps, "select"]).is_ok() {
            self.sub_user_off = false;
            self.sub_autoselected_for = self.cur_path.clone();
            self.osd(tf!("已載入字幕: {}", "Subtitles loaded: {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        } else {
            self.osd(t!("無法載入字幕檔", "Can't load the subtitle file"));
        }
    }

    pub(crate) fn open_sub_dialog(&mut self) {
        #[cfg(windows)]
        {
            if let Some(f) = rfd::FileDialog::new().add_filter(t!("字幕", "Subtitles"), SUB_EXTS).pick_file() {
                self.add_subtitle(&f);
            }
        }
        #[cfg(not(windows))]
        self.osd(t!("此平台沒有檔案對話框,請把字幕檔拖進視窗", "No file dialog on this platform; drag the subtitle file onto the window"));
    }

    pub(crate) fn adjust_delay(&mut self, prop: &str, d: f64) {
        let cur = if prop == "sub-delay" { self.sub_delay } else { self.audio_delay };
        let v = ((cur + d) * 10.0).round() / 10.0;
        self.mpv.set_f64(prop, v);
        if prop == "sub-delay" {
            // 雙語字幕的第二條軌一起移動
            self.mpv.set_f64("secondary-sub-delay", v);
            self.sub_delay = v;
            self.osd(tf!("字幕延遲 {v:+.1} 秒", "Subtitle delay {v:+.1} s"));
        } else {
            self.audio_delay = v;
            self.osd(tf!("音訊延遲 {v:+.1} 秒", "Audio delay {v:+.1} s"));
        }
    }

    pub(crate) fn tracks_menu(&mut self, ui: &mut egui::Ui) {
        crate::ui_kit::MenuItem::new(crate::ui_kit::Icon::Subtitles, t!("音軌 / 字幕", "Audio / Subtitles")).submenu(ui, |ui| {
            self.tracks_popup_ui(ui);
        });
    }

    pub(crate) fn tracks_popup_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(264.0);
        let max_h = (ui.ctx().content_rect().height() - 120.0).max(160.0);
        egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
            let audio = self.tracks_of("audio");
            let subs = self.tracks_of("sub");
            let mut pick: Option<(&str, Option<i64>)> = None;

            ui.label(RichText::new(t!("音軌 (K 切換)", "Audio (K to cycle)")).strong());
            if audio.is_empty() {
                ui.label(RichText::new(t!("(沒有音軌)", "(no audio tracks)")).weak());
            }
            for t in &audio {
                if ui.selectable_label(self.aid == t.id.to_string(), t.label()).clicked() {
                    pick = Some(("audio", Some(t.id)));
                }
            }
            ui.horizontal(|ui| {
                ui.label(tf!("音訊延遲 {:+.1}s", "Audio delay {:+.1}s", self.audio_delay));
                if ui.small_button("-0.1").clicked() {
                    pick = Some(("adelay-", None));
                }
                if ui.small_button("+0.1").clicked() {
                    pick = Some(("adelay+", None));
                }
            });
            ui.menu_button(t!("輸出裝置", "Output device"), |ui| {
                ui.set_min_width(240.0);
                self.audio_device_list_ui(ui);
            });
            ui.separator();

            ui.label(RichText::new(t!("字幕 (J 切換、V 顯示/隱藏)", "Subtitles (J to cycle, V to show/hide)")).strong());
            if ui.selectable_label(self.sid == "no", t!("關閉", "Off")).clicked() {
                pick = Some(("sub", None));
            }
            for t in &subs {
                if ui.selectable_label(self.sid == t.id.to_string(), t.label()).clicked() {
                    pick = Some(("sub", Some(t.id)));
                }
            }
            ui.horizontal(|ui| {
                ui.label(tf!("字幕延遲 {:+.1}s", "Subtitle delay {:+.1}s", self.sub_delay));
                if ui.small_button("-0.1").clicked() {
                    pick = Some(("sdelay-", None));
                }
                if ui.small_button("+0.1").clicked() {
                    pick = Some(("sdelay+", None));
                }
            });
            if ui.button(t!("載入字幕檔…", "Load subtitle file…")).clicked() {
                pick = Some(("load", None));
                ui.close();
            }
            if ui.button(t!("字幕時間調整…", "Subtitle timing…")).on_hover_text(t!("對齊字幕與聲音:上一句 / 下一句在現在出現、兩點校正(越後面越不準時)", "Align subtitles with the audio: previous / next line appears now, two-point correction (when it drifts further later on)")).clicked() {
                pick = Some(("sync", None));
                ui.close();
            }
            if ui.button(t!("線上搜尋字幕…", "Search subtitles online…")).on_hover_text(t!("在 OpenSubtitles.com 搜尋並下載字幕(需要免費的 API 金鑰)", "Search and download subtitles from OpenSubtitles.com (free API key required)")).clicked() {
                pick = Some(("search", None));
                ui.close();
            }
            ui.separator();
            if ui
                .button(t!("翻譯目前字幕為繁體中文", "Translate current subtitles to Traditional Chinese"))
                .on_hover_text(t!("外部字幕檔(SRT / ASS / VTT)以 Google Cloud Translation 翻譯;需要先設定 API 金鑰", "External subtitle files (SRT / ASS / VTT) are translated with Google Cloud Translation; an API key must be set first"))
                .clicked()
            {
                pick = Some(("translate", None));
                ui.close();
            }
            let mut bil = self.settings.sub_style.bilingual;
            if ui.checkbox(&mut bil, t!("雙語字幕(上排繁中、下排原文)", "Bilingual subtitles (Chinese on top, original below)")).changed() {
                pick = Some(("bilingual", None));
            }
            if ui.button(t!("字幕樣式…", "Subtitle style…")).clicked() {
                pick = Some(("style", None));
                ui.close();
            }
            if ui.button(t!("字幕翻譯設定…", "Subtitle translation settings…")).clicked() {
                pick = Some(("trans_settings", None));
                ui.close();
            }

            match pick {
                Some(("adelay-", _)) => self.adjust_delay("audio-delay", -0.1),
                Some(("adelay+", _)) => self.adjust_delay("audio-delay", 0.1),
                Some(("sdelay-", _)) => self.adjust_delay("sub-delay", -0.1),
                Some(("sdelay+", _)) => self.adjust_delay("sub-delay", 0.1),
                Some(("load", _)) => self.open_sub_dialog(),
                Some(("search", _)) => self.open_subs_search(),
                Some(("sync", _)) => self.sync.open = true,
                Some(("translate", _)) => self.translate_current_sub(),
                Some(("bilingual", _)) => {
                    self.settings.sub_style.bilingual = !self.settings.sub_style.bilingual;
                    self.settings.save();
                    self.update_bilingual();
                    self.osd(if self.settings.sub_style.bilingual { t!("雙語字幕:開", "Bilingual subtitles: on") } else { t!("雙語字幕:關", "Bilingual subtitles: off") });
                }
                Some(("style", _)) => self.show_sub_style = true,
                Some(("trans_settings", _)) => self.show_trans_settings = true,
                Some((kind, id)) => self.select_track(kind, id),
                None => {}
            }
            // Bilibili 彈幕:和字幕分開控制
            self.danmaku_menu(ui);
        });
    }

    // -----------------------------------------------------------------------
    // A-B 循環
    // -----------------------------------------------------------------------
}
