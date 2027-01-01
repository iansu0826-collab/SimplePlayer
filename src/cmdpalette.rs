//! 指令面板(`Ctrl+K`):跨語系搜尋所有播放器動作與視窗入口,最近使用過的優先排列。

use super::*;
use crate::keymap::{Act, ACTIONS};
use crate::ui_kit;
use eframe::egui::{self, Align2, Button, CornerRadius, Frame, Id, Key, Margin, Order, RichText, ScrollArea, Stroke};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CmdKind {
    KeyAct(Act),
    AppearanceSettings,
    SubStyle,
    SubTrans,
    SubSync,
    OpenSubs,
    DanmakuSettings,
    ExportClip,
    ToggleThemeDarkLight,
    CyclePlaylistDock,
}

pub struct CmdEntry {
    pub id: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub keywords: &'static str,
    pub kind: CmdKind,
}

impl CmdEntry {
    pub fn label(&self) -> &'static str {
        if crate::i18n::en() { self.en } else { self.zh }
    }
}

pub fn all_commands() -> &'static [CmdEntry] {
    static CMDS: std::sync::OnceLock<Vec<CmdEntry>> = std::sync::OnceLock::new();
    CMDS.get_or_init(|| {
        let mut out: Vec<CmdEntry> = ACTIONS
            .iter()
            .filter(|d| d.act != Act::CommandPalette)
            .map(|d| CmdEntry {
                id: d.id,
                zh: d.zh,
                en: d.en,
                keywords: d.id,
                kind: CmdKind::KeyAct(d.act),
            })
            .collect();

        out.extend([
            CmdEntry {
                id: "ui_appearance",
                zh: "外觀與操作面板自訂…",
                en: "Appearance & control bar customization…",
                keywords: "theme color accent font layout bar 外觀 主題 顏色 圓角 字型 面板",
                kind: CmdKind::AppearanceSettings,
            },
            CmdEntry {
                id: "ui_toggle_theme",
                zh: "切換深色 / 淺色主題",
                en: "Toggle dark / light theme",
                keywords: "dark light mode theme 深色 淺色 主題",
                kind: CmdKind::ToggleThemeDarkLight,
            },
            CmdEntry {
                id: "ui_cycle_pl_dock",
                zh: "切換播放清單位置(停靠右側 / 左側 / 浮動)",
                en: "Cycle playlist position (dock right / left / float)",
                keywords: "playlist dock sidebar float 清單 停靠 側欄 浮動",
                kind: CmdKind::CyclePlaylistDock,
            },
            CmdEntry {
                id: "win_sub_style",
                zh: "字幕樣式與雙語字幕…",
                en: "Subtitle style & bilingual…",
                keywords: "subtitle style font size color bilingual 字幕 樣式 雙語",
                kind: CmdKind::SubStyle,
            },
            CmdEntry {
                id: "win_sub_trans",
                zh: "字幕翻譯設定…",
                en: "Subtitle translation settings…",
                keywords: "subtitle translate local google 字幕 翻譯",
                kind: CmdKind::SubTrans,
            },
            CmdEntry {
                id: "win_sub_sync",
                zh: "字幕時間調整(同步校正)…",
                en: "Subtitle timing & sync…",
                keywords: "subtitle sync delay timing 字幕 同步 延遲 校正",
                kind: CmdKind::SubSync,
            },
            CmdEntry {
                id: "win_opensubs",
                zh: "線上搜尋字幕 (OpenSubtitles)…",
                en: "Search subtitles online (OpenSubtitles)…",
                keywords: "opensubtitles online download subtitle 線上 搜尋 字幕 下載",
                kind: CmdKind::OpenSubs,
            },
            CmdEntry {
                id: "win_danmaku",
                zh: "彈幕設定…",
                en: "Danmaku settings…",
                keywords: "danmaku bilibili comments 彈幕",
                kind: CmdKind::DanmakuSettings,
            },
            CmdEntry {
                id: "win_export",
                zh: "匯出影片片段 (MP4 / GIF)…",
                en: "Export video clip (MP4 / GIF)…",
                keywords: "export clip trim mp4 gif 匯出 片段 剪輯",
                kind: CmdKind::ExportClip,
            },
        ]);
        out
    })
}

/// 純函式比對與排序(中英文皆可搜尋;最近使用過的優先排列;前綴比對優於子字串)
pub fn match_commands(cmds: &[CmdEntry], query: &str, recent: &[String]) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().filter(|s| !s.is_empty()).collect();

    let mut scored: Vec<(i32, usize)> = cmds
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| {
            let recent_bonus = recent
                .iter()
                .position(|r| r == c.id)
                .map(|pos| 500 - (pos as i32 * 25).min(450))
                .unwrap_or(0);

            if tokens.is_empty() {
                return Some((recent_bonus, idx));
            }

            let zh_l = c.zh.to_lowercase();
            let en_l = c.en.to_lowercase();
            let kw_l = c.keywords.to_lowercase();

            let mut score = 0i32;
            for &tk in &tokens {
                let tk_score = if zh_l == tk || en_l == tk || c.id == tk {
                    300
                } else if zh_l.starts_with(tk) || en_l.starts_with(tk) {
                    200
                } else if en_l.split(|ch: char| !ch.is_alphanumeric()).any(|w| w.starts_with(tk)) {
                    160
                } else if zh_l.contains(tk) || en_l.contains(tk) {
                    110
                } else if kw_l.contains(tk) {
                    70
                } else {
                    return None;
                };
                score += tk_score;
            }
            Some((score + recent_bonus / 5, idx))
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, idx)| idx).collect()
}

#[derive(Default)]
pub struct CmdPaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub focus_requested: bool,
    pub recent: Vec<String>,
    cache_key: Option<(String, usize, String)>,
    cached_indices: Vec<usize>,
}

impl CmdPaletteState {
    pub fn record_recent(&mut self, id: &str) {
        self.recent.retain(|x| x != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(12);
    }

    fn refresh_cache(&mut self, cmds: &[CmdEntry]) {
        let top = self.recent.first().map(String::as_str).unwrap_or("");
        let hit = self.cache_key.as_ref().is_some_and(|(q, len, t)| q == &self.query && *len == self.recent.len() && t == top);
        if !hit {
            self.cached_indices = match_commands(cmds, &self.query, &self.recent);
            self.cache_key = Some((self.query.clone(), self.recent.len(), top.to_string()));
        }
    }
}

impl App {
    pub(crate) fn toggle_cmd_palette(&mut self) {
        self.cmd_palette.open = !self.cmd_palette.open;
        if self.cmd_palette.open {
            self.cmd_palette.query.clear();
            self.cmd_palette.selected = 0;
            self.cmd_palette.focus_requested = false;
        }
    }

    pub(crate) fn open_cmd_palette_with(&mut self, query: &str) {
        self.cmd_palette.open = true;
        self.cmd_palette.query = query.to_string();
        self.cmd_palette.selected = 0;
        self.cmd_palette.focus_requested = false;
    }

    pub(crate) fn exec_cmd_entry(&mut self, entry: &CmdEntry, ctx: &egui::Context) {
        self.cmd_palette.record_recent(entry.id);
        match entry.kind {
            CmdKind::KeyAct(act) => self.run_action(act, ctx),
            CmdKind::AppearanceSettings => {
                self.show_settings = true;
                self.settings_tab = crate::settingswin::SettingsTab::Appearance;
            }
            CmdKind::SubStyle => self.show_sub_style = true,
            CmdKind::SubTrans => self.show_trans_settings = true,
            CmdKind::SubSync => self.sync.open = true,
            CmdKind::OpenSubs => self.open_subs_search(),
            CmdKind::DanmakuSettings => self.show_danmaku_settings = true,
            CmdKind::ExportClip => self.open_export(),
            CmdKind::ToggleThemeDarkLight => {
                let next = if self.settings.appearance.theme == "light" { "dark" } else { "light" };
                self.settings.appearance.theme = next.into();
                self.settings.save();
                self.osd(if next == "light" { t!("主題:淺色", "Theme: Light") } else { t!("主題:深色", "Theme: Dark") });
            }
            CmdKind::CyclePlaylistDock => {
                let next = match self.settings.appearance.playlist_pos.as_str() {
                    "right" => "left",
                    "left" => "float",
                    _ => "right",
                };
                self.settings.appearance.playlist_pos = next.into();
                self.show_playlist = true;
                self.settings.save();
            }
        }
    }

    pub(crate) fn cmd_palette_ui(&mut self, ctx: &egui::Context) {
        if !self.cmd_palette.open {
            return;
        }
        let cmds = all_commands();
        self.cmd_palette.refresh_cache(cmds);
        let n = self.cmd_palette.cached_indices.len();
        if n > 0 {
            self.cmd_palette.selected = self.cmd_palette.selected.min(n - 1);
        } else {
            self.cmd_palette.selected = 0;
        }

        let (esc, up, down, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Enter),
            )
        });
        if esc {
            self.cmd_palette.open = false;
            return;
        }
        if up && n > 0 {
            self.cmd_palette.selected = self.cmd_palette.selected.saturating_sub(1);
        }
        if down && n > 0 {
            self.cmd_palette.selected = (self.cmd_palette.selected + 1).min(n - 1);
        }

        let th = crate::theme::theme(ctx);
        let p = th.palette;
        let screen = ctx.content_rect();
        let win_w = (screen.width() - 32.0).clamp(280.0, 520.0);
        let mut run_idx: Option<usize> = None;

        // 半透明背景遮罩(點外部關閉)
        let bg_resp = egui::Area::new(Id::unique("cmd_palette_scrim"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(110));
                resp
            });

        let panel_resp = egui::Area::new(Id::unique("cmd_palette_panel"))
            .order(Order::Tooltip)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(Pos2::new(screen.center().x, (screen.top() + screen.height() * 0.14).max(24.0)))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.5, p.border))
                    .corner_radius(CornerRadius::same(th.radius.lg))
                    .shadow(egui::Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(130) })
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(win_w);
                        let sr = ui_kit::search_field(
                            ui,
                            "cmd_palette_input",
                            &mut self.cmd_palette.query,
                            t!("輸入指令名稱或英文關鍵字(如:字幕、speed、外觀)…", "Type a command in English or Chinese…"),
                            win_w,
                        );
                        if !self.cmd_palette.focus_requested {
                            sr.request_focus();
                            self.cmd_palette.focus_requested = true;
                        }
                        if self.cmd_palette.cache_key.as_ref().is_some_and(|(q, _, _)| q != &self.cmd_palette.query) {
                            self.cmd_palette.selected = 0;
                        }
                        ui.add_space(8.0);

                        if self.cmd_palette.cached_indices.is_empty() {
                            ui.vertical_centered(|ui| {
                                ui.add_space(16.0);
                                ui.label(RichText::new(t!("找不到符合的指令", "No matching commands")).color(p.text_weak));
                                ui.add_space(16.0);
                            });
                        } else {
                            ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                                for (row_pos, &ci) in self.cmd_palette.cached_indices.iter().enumerate() {
                                    let entry = &cmds[ci];
                                    let sel = row_pos == self.cmd_palette.selected;
                                    let shortcut = match entry.kind {
                                        CmdKind::KeyAct(a) => self.keymap.label(a),
                                        _ => String::new(),
                                    };
                                    let is_recent = self.cmd_palette.query.trim().is_empty() && self.cmd_palette.recent.iter().any(|r| r == entry.id);

                                    let fill = if sel { p.surface_alt } else { Color32::TRANSPARENT };
                                    let stroke = if sel { Stroke::new(1.0, p.accent) } else { Stroke::NONE };
                                    let r_frame = Frame::new()
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(CornerRadius::same(th.radius.sm))
                                        .inner_margin(Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                if is_recent {
                                                    ui.label(RichText::new(t!("最近", "Recent")).size(th.type_scale[0]).color(p.accent));
                                                }
                                                ui.label(RichText::new(entry.label()).color(p.text));
                                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                    if !shortcut.is_empty() {
                                                        Frame::new()
                                                            .fill(p.bg)
                                                            .stroke(Stroke::new(1.0, p.border))
                                                            .corner_radius(CornerRadius::same(4))
                                                            .inner_margin(Margin::symmetric(6, 2))
                                                            .show(ui, |ui| {
                                                                ui.label(RichText::new(shortcut).monospace().size(th.type_scale[0]).color(p.text_weak));
                                                            });
                                                    }
                                                });
                                            });
                                        });
                                    let interact = ui.interact(r_frame.response.rect, Id::unique(("cmd_row", entry.id)), Sense::click());
                                    if interact.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if interact.clicked() {
                                        run_idx = Some(ci);
                                    }
                                    let _ = Button::new("");
                                }
                            });
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(t!("↑↓ 選擇  ·  Enter 執行  ·  Esc 關閉", "↑↓ Select  ·  Enter Run  ·  Esc Close")).size(th.type_scale[0]).color(p.text_weak));
                        });
                    });
            });

        if enter && !self.cmd_palette.cached_indices.is_empty() {
            run_idx = Some(self.cmd_palette.cached_indices[self.cmd_palette.selected]);
        }
        if let Some(ci) = run_idx {
            self.cmd_palette.open = false;
            self.exec_cmd_entry(&cmds[ci], ctx);
        } else if bg_resp.inner.clicked() && !panel_resp.response.hovered() {
            self.cmd_palette.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_search_finds_chinese_and_english() {
        let cmds = all_commands();
        let hit_sub = match_commands(cmds, "字幕", &[]);
        assert!(!hit_sub.is_empty());
        assert!(hit_sub.iter().any(|&i| cmds[i].zh.contains("字幕")));

        let hit_speed = match_commands(cmds, "speed", &[]);
        assert!(!hit_speed.is_empty());
        assert!(cmds[hit_speed[0]].en.to_lowercase().contains("speed") || cmds[hit_speed[0]].id.contains("speed"));

        let hit_multi = match_commands(cmds, "sub style", &[]);
        assert!(!hit_multi.is_empty());
        assert_eq!(cmds[hit_multi[0]].id, "win_sub_style");
    }

    #[test]
    fn recent_commands_rank_first_when_query_empty() {
        let cmds = all_commands();
        let recent = vec!["screenshot".to_string(), "ab_loop".to_string()];
        let ranked = match_commands(cmds, "", &recent);
        assert_eq!(cmds[ranked[0]].id, "screenshot");
        assert_eq!(cmds[ranked[1]].id, "ab_loop");
    }

    #[test]
    fn palette_cache_updates_on_query_and_recent() {
        let cmds = all_commands();
        let mut st = CmdPaletteState::default();
        st.refresh_cache(cmds);
        let all_n = st.cached_indices.len();
        assert_eq!(all_n, cmds.len());
        st.query = "speed".into();
        st.refresh_cache(cmds);
        assert!(st.cached_indices.len() < all_n);
        st.query.clear();
        st.record_recent("screenshot");
        st.refresh_cache(cmds);
        assert_eq!(cmds[st.cached_indices[0]].id, "screenshot");
    }
}
