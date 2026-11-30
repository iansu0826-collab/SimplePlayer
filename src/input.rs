//! 鍵盤快捷鍵與拖放。

use super::*;
use eframe::egui::Modifiers;
use crate::ui::*;

impl App {
    pub(crate) fn handle_keys(&mut self, ctx: &egui::Context) {
        // 正在輸入文字(例如網址欄)時不攔截按鍵。
        // 不能用 egui_wants_keyboard_input:點過控制列的按鈕 / 滑桿後它們會保有焦點,所有快捷鍵都會失效
        if ctx.text_edit_focused() {
            return;
        }
        // 播放器不用鍵盤在按鈕間移動焦點:Tab、方向鍵是快捷鍵。拿掉焦點與 egui 的焦點移動
        // (否則按 Tab 會把焦點移到某個按鈕上,出現外框,方向鍵也會在按鈕間跳)
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
            m.move_focus(egui::FocusDirection::None);
        });
        // 設定按鍵中:這一幀的按鍵拿去設定,不執行快捷鍵
        if self.capture_key(ctx) {
            return;
        }
        for a in self.collect_key_actions(ctx) {
            self.run_action(a, ctx);
        }
        // Esc 固定:離開全螢幕 / 迷你模式(沒被設給其他動作時)
        if self.fullscreen && key(ctx, Modifiers::NONE, Key::Escape) {
            self.toggle_fullscreen(ctx);
        }
        if self.is_mini() && key(ctx, Modifiers::NONE, Key::Escape) {
            self.toggle_mini(ctx);
        }
    }

    pub(crate) fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() {
            return;
        }
        // 字幕檔:載入到目前的影片(只看副檔名,不逐一查詢檔案,網路磁碟也快)
        let (subs, media): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| features::is_sub(p));
        if media.is_empty() {
            for s in &subs {
                self.add_subtitle(s);
            }
            return;
        }
        let append = ctx.input(|i| i.modifiers.shift) && !self.playlist.is_empty();
        // 展開資料夾、排序、去重都在背景執行緒做
        self.open_paths(media, append);
    }

    // -----------------------------------------------------------------------
    // 視訊區域
    // -----------------------------------------------------------------------
}
