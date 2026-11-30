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
        let (n, sh, ct) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND);
        // Ctrl+C(egui 會轉成 Copy 事件)= 複製畫面
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            self.copy_frame(ctx);
        }
        if key(ctx, ct, Key::U) {
            self.show_url = true;
        }
        if key(ctx, ct, Key::Comma) {
            self.show_settings = !self.show_settings;
        }
        if key(ctx, n, Key::A) {
            self.ab_cycle();
        }
        if key(ctx, n, Key::J) {
            self.cycle_track("sub");
        }
        if key(ctx, n, Key::K) {
            self.cycle_track("audio");
        }
        if key(ctx, n, Key::Tab) {
            self.toggle_info();
        }
        if key(ctx, n, Key::D) {
            self.toggle_danmaku();
        }
        // 有 Shift 的要先判斷:egui 的按鍵比對在沒指定 Shift 時會忽略 Shift
        if key(ctx, sh, Key::G) {
            self.sponsor_highlight();
        }
        if key(ctx, n, Key::G) {
            self.sponsor_key();
        }
        if key(ctx, n, Key::V) {
            self.toggle_sub_visibility();
        }
        if key(ctx, n, Key::Space) {
            self.toggle_pause();
        }
        // 字幕對齊:Ctrl+Shift+← / → = 上一句 / 下一句在現在出現(要在 Ctrl+← → 之前判斷)
        if key(ctx, ct | sh, Key::ArrowLeft) {
            self.sub_step_align(-1);
        }
        if key(ctx, ct | sh, Key::ArrowRight) {
            self.sub_step_align(1);
        }
        // 跳轉:Ctrl ±30 / Shift ±10 / 一般 ±5
        for (m, secs) in [(ct, 30.0), (sh, 10.0), (n, 5.0)] {
            if key(ctx, m, Key::ArrowLeft) {
                self.seek_rel(-secs);
            }
            if key(ctx, m, Key::ArrowRight) {
                self.seek_rel(secs);
            }
        }
        if key(ctx, n, Key::ArrowUp) {
            self.set_volume(self.st.volume + 5.0);
        }
        if key(ctx, n, Key::ArrowDown) {
            self.set_volume(self.st.volume - 5.0);
        }
        if key(ctx, n, Key::M) {
            self.toggle_mute();
        }
        if key(ctx, n, Key::F) || key(ctx, n, Key::F11) {
            self.toggle_fullscreen(ctx);
        }
        if self.fullscreen && key(ctx, n, Key::Escape) {
            self.toggle_fullscreen(ctx);
        }
        if key(ctx, sh, Key::R) {
            self.rotate_by(-90);
        }
        if key(ctx, n, Key::R) {
            self.rotate_by(90);
        }
        if key(ctx, n, Key::X) {
            self.toggle_autocrop();
        }
        if key(ctx, ct, Key::H) {
            self.toggle_history();
        }
        // 書籤:Ctrl+Shift+B / Shift+B 要先判斷(egui 沒指定 Shift 時會忽略 Shift)
        if key(ctx, ct | sh, Key::B) {
            self.bookmark_step(-1);
        }
        if key(ctx, ct, Key::B) {
            self.bookmark_step(1);
        }
        if key(ctx, sh, Key::B) {
            self.show_bookmarks = !self.show_bookmarks;
        }
        if key(ctx, n, Key::B) {
            // 這一幀的文字輸入「b」不要打進馬上出現的備註欄
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t.eq_ignore_ascii_case("b"))));
            self.bookmark_prompt();
        }
        if key(ctx, ct, Key::M) || (self.is_mini() && key(ctx, n, Key::Escape)) {
            self.toggle_mini(ctx);
        }
        if key(ctx, n, Key::Home) {
            self.seek_abs(0.0, true);
        }
        if key(ctx, n, Key::CloseBracket) {
            self.step_speed(1);
        }
        if key(ctx, n, Key::OpenBracket) {
            self.step_speed(-1);
        }
        if key(ctx, n, Key::Backspace) {
            self.set_speed(1.0);
        }
        if key(ctx, n, Key::Comma) {
            self.frame_step(true);
        }
        if key(ctx, n, Key::Period) {
            self.frame_step(false);
        }
        if key(ctx, ct, Key::PageDown) {
            self.chapter_step(1);
        }
        if key(ctx, ct, Key::PageUp) {
            self.chapter_step(-1);
        }
        if key(ctx, n, Key::PageDown) || key(ctx, n, Key::N) {
            self.next_file();
        }
        if key(ctx, n, Key::PageUp) || key(ctx, n, Key::P) {
            self.prev_file();
        }
        if key(ctx, n, Key::L) {
            self.toggle_playlist();
        }
        if key(ctx, n, Key::S) {
            self.screenshot();
        }
        if key(ctx, ct, Key::O) {
            self.open_dialog();
        }
        if key(ctx, ct, Key::N) {
            self.spawn_new_window();
        }
        if key(ctx, n, Key::F1) {
            self.show_help = !self.show_help;
        }
        if key(ctx, n, Key::Z) || key(ctx, ct, Key::Num0) {
            self.reset_zoom();
        }
        let c = self.vrect.center();
        for m in [n, sh] {
            if key(ctx, m, Key::Plus) || key(ctx, m, Key::Equals) {
                self.zoom_at(1.25, c, self.vrect);
            }
        }
        if key(ctx, n, Key::Minus) {
            self.zoom_at(0.8, c, self.vrect);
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
