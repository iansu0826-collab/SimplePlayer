//! 鍵盤快捷鍵、無障礙 Tab 焦點導覽與檔案拖放(對應 `docs/plan-v1.5-ui.md` U7)。

use super::*;
use crate::ui::*;
use eframe::egui::Modifiers;

impl App {
    /// 是否有任何對話框 / 設定 / 指令面板開啟中(開啟時啟用鍵盤 Tab 導覽與 Esc 關閉)
    pub(crate) fn any_dialog_open(&self) -> bool {
        self.cmd_palette.open
            || self.error.is_some()
            || self.show_settings
            || self.show_url
            || self.bm_prompt.is_some()
            || self.tab_rename.is_some()
            || self.show_bookmarks
            || self.show_history
            || self.os.open
            || self.sync.open
            || self.export.open
            || self.show_sub_style
            || self.show_trans_settings
            || self.remote_ui.open
            || self.wt.open
            || self.audio.picker.open
            || self.show_danmaku_settings
            || self.show_help
            || self.show_default_prompt
    }

    /// 按 Esc 時由最上層依序關閉一個開啟中的對話框;有關閉時回傳 `true`
    pub(crate) fn close_topmost_dialog(&mut self) -> bool {
        if self.cmd_palette.open {
            self.cmd_palette.open = false;
            return true;
        }
        if self.confirm_reset_appearance {
            self.confirm_reset_appearance = false;
            return true;
        }
        if self.error.is_some() {
            self.error = None;
            self.err_details_open = false;
            return true;
        }
        if self.tab_rename.is_some() {
            self.tab_rename = None;
            return true;
        }
        if self.show_url {
            self.show_url = false;
            self.url_focused = false;
            return true;
        }
        if self.show_default_prompt {
            self.show_default_prompt = false;
            return true;
        }
        for flag in [
            &mut self.show_sub_style,
            &mut self.show_trans_settings,
            &mut self.os.open,
            &mut self.sync.open,
            &mut self.export.open,
            &mut self.show_danmaku_settings,
            &mut self.show_bookmarks,
            &mut self.show_history,
            &mut self.remote_ui.open,
            &mut self.wt.open,
            &mut self.audio.picker.open,
            &mut self.show_help,
            &mut self.show_settings,
        ] {
            if *flag {
                *flag = false;
                return true;
            }
        }
        false
    }

    pub(crate) fn handle_keys(&mut self, ctx: &egui::Context) {
        // 設定按鍵捕捉中:這一幀的按鍵優先拿去設定快捷鍵
        if self.capture_key(ctx) {
            return;
        }

        // Ctrl+K 指令面板在輸入框內也能隨時開關
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            self.toggle_cmd_palette();
            return;
        }

        if ctx.text_edit_focused() {
            // 輸入框聚焦時按 Esc:對沒有自訂 Esc 行為的一般對話框(如設定搜尋、清單搜尋)放棄輸入焦點或關閉對話框
            if !self.cmd_palette.open && self.bm_prompt.is_none() && ctx.input(|i| i.key_pressed(Key::Escape)) {
                ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
            }
            return;
        }

        // 有對話框或設定開啟(或停靠清單正在用鍵盤導覽)時:保留 Tab / Shift+Tab 焦點外框與 Enter / Space 按鈕操作!
        if self.any_dialog_open() {
            if key(ctx, Modifiers::NONE, Key::Escape) && self.close_topmost_dialog() {
                return;
            }
            // 對話框開啟時仍允許帶 Ctrl / F1 的全域快捷鍵(不攔截 Tab、Space、Enter 與方向鍵,讓鍵盤操作元件順暢)
            let mut global_acts = Vec::new();
            let km = &self.keymap;
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    if let egui::Event::Key { key: k, pressed: true, modifiers, .. } = e {
                        if (modifiers.ctrl || modifiers.command || *k == Key::F1)
                            && !matches!(k, Key::C | Key::V | Key::X | Key::A)
                        {
                            if let Some(a) = km.lookup(*k, *modifiers) {
                                global_acts.push(a);
                                return false;
                            }
                        }
                    }
                    true
                });
            });
            for a in global_acts {
                self.run_action(a, ctx);
            }
            return;
        }

        // 選單開啟時:方向鍵、Tab、Enter、空白鍵與 Esc 用來操作選單,不當成播放快捷鍵
        let menu_open = egui::Popup::is_any_open(ctx);
        if menu_open {
            let nav = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Tab, Key::Enter, Key::Space, Key::Escape];
            if ctx.input(|i| nav.iter().any(|k| i.key_pressed(*k))) {
                return;
            }
        }

        // 首頁(沒有開檔案):Tab 與操作卡片的按鍵留給 egui,不當成播放快捷鍵
        let nav = self.home_take_nav_keys(ctx);

        // 純播放主畫面(無對話框開啟):當停靠播放清單沒顯示時,不把焦點留在底部控制列按鈕上,確保空白鍵/方向鍵/Tab 100% 觸發播放快捷鍵
        if !self.show_playlist && !menu_open && !self.home_active() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
                m.move_focus(egui::FocusDirection::None);
            });
        }

        for a in self.collect_key_actions(ctx) {
            self.run_action(a, ctx);
        }
        ctx.input_mut(|i| i.events.extend(nav));
        // Esc 固定:離開全螢幕 / 迷你模式 / 收起停靠清單
        if self.fullscreen && key(ctx, Modifiers::NONE, Key::Escape) {
            self.toggle_fullscreen(ctx);
        } else if self.is_mini() && key(ctx, Modifiers::NONE, Key::Escape) {
            self.toggle_mini(ctx);
        }
    }

    pub(crate) fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() {
            return;
        }
        let (subs, media): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| features::is_sub(p));
        if media.is_empty() {
            for s in &subs {
                self.add_subtitle(s);
            }
            return;
        }
        let append = ctx.input(|i| i.modifiers.shift) && !self.playlist.is_empty();
        self.open_paths(media, append);
    }
}
