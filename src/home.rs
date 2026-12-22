//! 沒有開檔案時的首頁,以及長時間載入 / 解析時的進度與「取消」(`docs/plan-v2.0.md` W2)。
//! 首頁是「繼續觀看」縮圖牆:資料來自播放記錄,縮圖由 thumbstore.rs 在背景讀取,只繪製看得到的列。

use super::*;
use crate::keymap::Act;
use crate::ui_kit::{self, Icon};
use eframe::egui::{CornerRadius, Frame, Margin, Modifiers, StrokeKind, UiBuilder};

/// 看過的位置(播放清單顯示片長與進度用)
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Seen {
    pub pos: f64,
    /// 0 = 不知道
    pub dur: f64,
}

/// 首頁與播放清單的介面狀態
#[derive(Default)]
pub(crate) struct LibState {
    /// 這次顯示首頁已經檢查過檔案是否還在
    home_checked: bool,
    /// 首頁上沒有焦點時按了 Tab:焦點給首頁的第一個按鈕,而不是控制列
    home_focus: bool,
    /// 路徑 → 看過的位置;播放記錄或續播記錄改變時重建
    pub seen: HashMap<String, Seen>,
    seen_sig: Option<(u64, usize, u64)>,
    /// 播放清單:最上面一列(切換檢視時停在同一個項目)
    pub pl_top: f32,
    pub pl_jump: Option<f32>,
    /// 自動測試:等待送入的輸入事件(每幀一組)
    dbg_input: VecDeque<Vec<egui::Event>>,
    /// 送過事件之後,當成視窗有焦點
    dbg_focus: bool,
}

/// 觀看進度(0..1);不知道長度或還沒開始看時為 None。剩不到 3% 就算看完
pub(crate) fn watched(pos: f64, dur: f64) -> Option<f32> {
    if !(dur > 0.0 && pos > 0.0) {
        return None;
    }
    let f = (pos / dur) as f32;
    Some(if f >= 0.97 { 1.0 } else { f.max(0.01) })
}

/// 播放記錄有位置與長度;續播記錄只有位置(播放記錄關閉時仍會寫)
fn build_seen(hist: &[history::Item], resume: &[(String, f64)]) -> HashMap<String, Seen> {
    let mut m: HashMap<String, Seen> = resume.iter().map(|(p, s)| (p.clone(), Seen { pos: *s, dur: 0.0 })).collect();
    m.extend(hist.iter().filter(|i| i.dur > 0.0).map(|i| (i.path.clone(), Seen { pos: i.pos, dur: i.dur })));
    m
}

/// 縮圖牆的欄數與卡片寬度:每張約 200~320,填滿整列
fn columns(width: f32, gap: f32) -> (usize, f32) {
    let target = (width / 5.0).clamp(200.0, 320.0);
    let n = ((width + gap) / (target + gap)).floor().max(1.0);
    (n as usize, (width - gap * (n - 1.0)) / n)
}

fn card_id(path: &str) -> Id {
    Id::unique(("home_card", path))
}

/// 從第 `i` 張往下 / 往上一列;最後一列不滿時停在最後一張,略過不能點的。沒有可去的傳回 None
fn step_row(i: usize, cols: usize, len: usize, down: bool, skip: impl Fn(usize) -> bool) -> Option<usize> {
    let mut i = i;
    loop {
        i = if !down {
            i.checked_sub(cols)?
        } else if i + cols < len {
            i + cols
        } else if i / cols < (len - 1) / cols {
            len - 1
        } else {
            return None;
        };
        if !skip(i) {
            return Some(i);
        }
    }
}

/// 首頁上的操作(畫完才執行)
enum HomeAct {
    Open,
    Url,
    Play(PathBuf),
    Remove(String),
}

impl App {
    /// 未開檔時的首頁 + 長時間載入/解析時的進度與「取消」出口(U2 & U5)
    pub(crate) fn empty_or_loading_ui(&mut self, ctx: &egui::Context) {
        if self.home_active() {
            self.home_ui(ctx);
            return;
        }
        self.lib.home_checked = false;
        if self.is_mini() || self.vrect.width() < 220.0 || self.vrect.height() < 160.0 {
            return;
        }
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        let center = self.vrect.center();

        // 長時間載入狀態(正在解析 YouTube 清單 / 正在掃描大型資料夾 / 尚未解出首張畫面之網路網址)
        let resolving_url = !self.st.loaded && self.cur_path.as_deref().is_some_and(is_url_path) && self.error.is_none();
        if self.yt_loading || self.scanning || resolving_url {
            let mut cancel_clicked = false;
            egui::Area::new(Id::unique("sp_loading_card"))
                .order(Order::Middle)
                .pivot(Align2::CENTER_CENTER)
                .fixed_pos(center)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(pal.overlay_scrim)
                        .stroke(Stroke::new(1.0, Color32::from_white_alpha(40)))
                        .corner_radius(CornerRadius::same(th.radius.lg))
                        .inner_margin(Margin::symmetric(24, 18))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.add_space(8.0);
                                let msg = if self.yt_loading {
                                    t!("正在匯入網路播放清單…", "Importing online playlist…")
                                } else if self.scanning {
                                    t!("正在掃描資料夾媒體…", "Scanning folder for media…")
                                } else if let Some(sr) = &self.stream_retry {
                                    let _ = sr;
                                    t!("連線中斷,正在準備重新連線…", "Connection interrupted; reconnecting…")
                                } else {
                                    t!("正在解析串流網址並建立連線…", "Resolving stream URL and connecting…")
                                };
                                ui.label(RichText::new(msg).color(pal.overlay_text).strong());
                                ui.add_space(10.0);
                                if ui_kit::overlay_secondary_button(ui, t!("取消", "Cancel")).clicked() {
                                    cancel_clicked = true;
                                }
                            });
                        });
                });
            ctx.request_repaint_after(Duration::from_millis(200));
            if cancel_clicked {
                self.cancel_yt_import();
                self.scan_gen += 1;
                self.scanning = false;
                self.stream_retry = None;
                let _ = self.mpv.command(&["stop"]);
                self.cur_path = None;
                self.st.loaded = false;
                self.osd(t!("已取消載入", "Loading cancelled"));
            }
        }
    }

    /// 正在顯示首頁(沒有開檔案,也不是在載入)
    pub(crate) fn home_active(&self) -> bool {
        !self.st.loaded && self.cur_path.is_none() && !self.yt_loading && !self.scanning && !self.is_mini()
    }

    /// 首頁:取出要留給 egui 的按鍵(移動焦點、按下卡片),其他按鍵照常當成快捷鍵
    pub(crate) fn home_take_nav_keys(&mut self, ctx: &egui::Context) -> Vec<egui::Event> {
        if !self.home_active() {
            return Vec::new();
        }
        let focused = ctx.memory(|m| m.focused().is_some());
        let nav = |e: &egui::Event| match e {
            egui::Event::Key { key: Key::Tab, modifiers, .. } => modifiers.is_none() || modifiers.shift_only(),
            egui::Event::Key { key, modifiers: Modifiers::NONE, .. } => {
                focused && matches!(key, Key::Enter | Key::Space | Key::Delete | Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight)
            }
            _ => false,
        };
        let keep: Vec<egui::Event> = ctx.input_mut(|i| {
            let (keep, rest) = std::mem::take(&mut i.events).into_iter().partition(nav);
            i.events = rest;
            keep
        });
        if !focused && keep.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })) {
            self.lib.home_focus = true;
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        keep
    }

    /// 播放記錄 / 續播記錄有變動時重建對照表
    pub(crate) fn refresh_seen(&mut self) {
        let r = self.resume.items();
        // 續播記錄的變更一定在最後面加上或刪掉一筆
        let sig = (self.history.rev(), r.len(), r.last().map_or(0, |l| l.1.to_bits() ^ l.0.len() as u64));
        if self.lib.seen_sig != Some(sig) {
            self.lib.seen = build_seen(self.history.items(), r);
            self.lib.seen_sig = Some(sig);
        }
    }

    fn home_ui(&mut self, ctx: &egui::Context) {
        let th = crate::theme::theme(ctx);
        let pal = th.palette;
        if !std::mem::replace(&mut self.lib.home_checked, true) {
            self.check_missing();
        }
        // 畫在影片區同一層(不能用 Area:一點就會蓋到視窗上面),後畫的在上面
        let mut ui = egui::Ui::new(ctx.clone(), Id::unique("sp_home"), UiBuilder::new().layer_id(LayerId::background()).max_rect(self.vrect));
        ui.set_clip_rect(self.vrect);
        ui.painter().rect_filled(self.vrect, 0.0, pal.bg);
        // 蓋住影片區:空白處不會變成暫停 / 音量,但右鍵選單與雙擊全螢幕照舊
        let back = ui.interact(self.vrect, Id::unique("sp_home_back"), Sense::CLICK | Sense::DRAG); // 不接受鍵盤焦點
        if back.double_clicked() {
            self.toggle_fullscreen(ctx);
        }
        back.context_menu(|ui| self.video_context_menu_ui(ui));
        if self.vrect.width() < 220.0 || self.vrect.height() < 100.0 {
            return;
        }
        let act = if self.history.items().is_empty() { self.home_guide(&mut ui, &th) } else { self.home_wall(&mut ui, &th) };
        self.lib.home_focus = false;
        match act {
            Some(HomeAct::Open) => self.open_dialog(),
            Some(HomeAct::Url) => self.show_url = true,
            Some(HomeAct::Play(p)) => self.open_paths(vec![p], false),
            Some(HomeAct::Remove(p)) => self.history_apply(history::Op::Remove(p)),
            None => {}
        }
    }

    fn home_hint() -> &'static str {
        t!("拖曳影片、音樂或資料夾到這裡,或按 Ctrl+V 直接貼上網址", "Drag videos, music or folders here, or press Ctrl+V to paste a URL")
    }

    /// 開啟檔案 / 開啟網址;傳回按下的動作與實際寬度
    fn home_buttons(&self, ui: &mut egui::Ui, act: &mut Option<HomeAct>) -> f32 {
        let r1 = ui_kit::primary_button(ui, &self.with_key(t!("開啟檔案…", "Open file…"), Act::OpenFile));
        let r2 = ui_kit::secondary_button(ui, &self.with_key(t!("開啟網址…", "Open URL…"), Act::OpenUrl));
        if self.lib.home_focus {
            r1.request_focus();
        }
        for r in [&r1, &r2] {
            if r.gained_focus() {
                r.scroll_to_me(None);
            }
        }
        if r1.clicked() {
            *act = Some(HomeAct::Open);
        }
        if r2.clicked() {
            *act = Some(HomeAct::Url);
        }
        r2.rect.right() - r1.rect.left()
    }

    /// 還沒有播放記錄:置中的簡單引導
    fn home_guide(&self, ui: &mut egui::Ui, th: &crate::theme::Theme) -> Option<HomeAct> {
        let pal = th.palette;
        let mut act = None;
        let w = (self.vrect.width() - 32.0).clamp(180.0, 520.0);
        let hint = {
            let mut job = egui::text::LayoutJob::simple(Self::home_hint().into(), FontId::proportional(th.type_scale[1]), pal.text_weak, w);
            job.halign = Align::Center;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let h = 44.0 + 12.0 + th.type_scale[4] * 1.4 + 8.0 + hint.size().y + 20.0 + 32.0;
        let rect = Rect::from_center_size(self.vrect.center(), Vec2::new(w, h));
        let mut ui = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Center)));
        ui.spacing_mut().item_spacing.y = 0.0;
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        ui_kit::paint_icon(ui.painter(), ir, Icon::Play, pal.accent);
        ui.add_space(12.0);
        ui.label(RichText::new(t!("準備開始播放", "Ready to play")).size(th.type_scale[4]).strong().color(pal.text));
        ui.add_space(8.0);
        ui.label(hint);
        ui.add_space(20.0);
        // 置中:用上一幀量到的寬度
        let id = Id::unique("sp_empty_btns_w");
        let prev = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(296.0);
        ui.horizontal(|ui| {
            ui.add_space(((w - prev) * 0.5).max(0.0));
            let now = self.home_buttons(ui, &mut act);
            if (now - prev).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, now));
                ui.ctx().request_repaint();
            }
        });
        act
    }

    /// 繼續觀看的縮圖牆
    fn home_wall(&self, ui: &mut egui::Ui, th: &crate::theme::Theme) -> Option<HomeAct> {
        let pal = th.palette;
        let mut act = None;
        let items = self.history.items();
        let missing = self.history_missing.lock();
        let now = history::now();
        let offset = history::local_offset();
        let pad = if self.vrect.width() < 640.0 { 16.0 } else { 28.0 };
        // 疊加控制列會蓋住底部:最後一列要能捲到它上面
        let overlay = self.fullscreen || self.settings.appearance.window_bar == "overlay";
        let bottom = if overlay { 96.0 } else { 20.0 };
        let area = Rect::from_min_max(Pos2::new(self.vrect.left() + pad, self.vrect.top()), self.vrect.max);
        let mut ui = ui.new_child(UiBuilder::new().max_rect(area));
        egui::ScrollArea::vertical().id_salt("sp_home_wall").auto_shrink([false, false]).show_viewport(&mut ui, |ui, _| {
            let w = ui.available_width() - pad;
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let used = self.home_buttons(ui, &mut act);
                if w - used > 420.0 {
                    ui.add_space(8.0);
                    ui.label(RichText::new(Self::home_hint()).size(th.type_scale[1]).color(pal.text_weak));
                }
            });
            ui.add_space(14.0);
            ui.label(RichText::new(t!("繼續觀看", "Continue watching")).size(th.type_scale[3]).strong().color(pal.text));
            ui.add_space(6.0);

            let gap = 14.0;
            let (cols, cw) = columns(w, gap);
            let pic_h = (cw * 9.0 / 16.0).round();
            let line = |s: f32| (s * 1.4).ceil();
            let ch = pic_h + 8.0 + line(th.type_scale[1]) * 2.0 + 2.0 + line(th.type_scale[0]) + 8.0;
            let rows = items.len().div_ceil(cols);
            let (grid, _) = ui.allocate_exact_size(Vec2::new(w, rows as f32 * (ch + gap) + bottom), Sense::hover());
            let clip = ui.clip_rect();
            // 前後多畫一列,Tab / 方向鍵才能移到畫面外的下一列
            let first = (((clip.top() - grid.top()) / (ch + gap)).floor() - 1.0).max(0.0) as usize;
            let last = ((((clip.bottom() - grid.top()) / (ch + gap)).ceil() + 1.0).max(0.0) as usize).min(rows);
            let rect_of = |i: usize| {
                let min = grid.min + Vec2::new((i % cols) as f32 * (cw + gap), (i / cols) as f32 * (ch + gap));
                Rect::from_min_size(min, Vec2::new(cw, ch))
            };
            let is_gone = |i: usize| missing.as_ref().is_ok_and(|m| m.contains(Path::new(&items[i].path)));
            // 上下鍵:egui 依距離找下一個元件,會跳到控制列,所以自己移到上 / 下一列(跳過不存在的檔案)
            let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
            let focus = (up || down).then(|| ui.memory(|m| m.focused())).flatten();
            if let Some(cur) = focus.and_then(|f| (first * cols..(last * cols).min(items.len())).find(|&i| card_id(&items[i].path) == f)) {
                if let Some(to) = step_row(cur, cols, items.len(), down, is_gone) {
                    ui.memory_mut(|m| {
                        m.move_focus(egui::FocusDirection::None);
                        m.request_focus(card_id(&items[to].path));
                    });
                    ui.scroll_to_rect(rect_of(to).expand(8.0), None);
                } else if down {
                    ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                }
            }
            for (i, it) in items.iter().enumerate().take(last * cols).skip(first * cols) {
                let (rect, gone) = (rect_of(i), is_gone(i));
                if let Some(a) = self.home_card(ui, th, it, rect, pic_h, gone, (now, offset)) {
                    act = Some(a);
                }
            }
        });
        act
    }

    fn home_card(&self, ui: &mut egui::Ui, th: &crate::theme::Theme, it: &history::Item, rect: Rect, pic_h: f32, gone: bool, (now, offset): (u64, i64)) -> Option<HomeAct> {
        let pal = th.palette;
        let p = Path::new(&it.path);
        let r = ui.interact(rect, card_id(&it.path), if gone { Sense::hover() } else { Sense::click() });
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !gone, &it.title));
        if r.gained_focus() {
            ui.scroll_to_rect(rect.expand(8.0), None);
        }
        // 移除鈕:滑到卡片上或用鍵盤移到卡片時才出現
        let xid = Id::unique(("home_x", &it.path));
        let over = ui.rect_contains_pointer(rect);
        let show_x = over || r.has_focus() || ui.memory(|m| m.has_focus(xid));
        let xr = Rect::from_min_size(Pos2::new(rect.right() - 34.0, rect.top() + 6.0), Vec2::splat(28.0));
        let x = show_x.then(|| ui.interact(xr, xid, Sense::click()));
        let hot = ui.ctx().animate_bool_with_time(r.id.with("hot"), over && !gone, crate::motion::secs(crate::motion::FAST));

        let painter = ui.painter();
        let radius = CornerRadius::same(th.radius.md);
        painter.rect_filled(rect, radius, pal.surface.lerp_to_gamma(pal.surface_alt, hot));
        painter.rect_stroke(rect, radius, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        ui_kit::draw_focus_ring(ui, rect, th.radius.md, &r);
        let pic = Rect::from_min_size(rect.min, Vec2::new(rect.width(), pic_h)).shrink(4.0);
        let tex = self.thumbstore.tex(ui.ctx(), &it.path);
        thumbstore::paint_picture(painter, th, pic, tex.as_ref(), thumbstore::placeholder_icon(p), gone, watched(it.pos, it.dur));
        if hot > 0.0 {
            painter.circle_filled(pic.center(), 22.0, Color32::from_black_alpha((150.0 * hot) as u8));
            let ir = Rect::from_center_size(pic.center() + Vec2::new(1.0, 0.0), Vec2::splat(24.0));
            ui_kit::paint_icon(painter, ir, Icon::Play, Color32::WHITE.gamma_multiply(hot));
        }

        let (tx, tw) = (rect.left() + 10.0, rect.width() - 20.0);
        let title = thumbstore::elided(ui, &it.title, th.type_scale[1], if gone { pal.text_weak } else { pal.text }, tw, 2);
        let ago = history::relative_time(it.at, now, offset);
        let meta = if gone {
            t!("檔案已不存在", "The file no longer exists").to_string()
        } else {
            match watched(it.pos, it.dur) {
                Some(f) if f >= 1.0 => tf!("已看完  ·  {ago}", "Finished  ·  {ago}"),
                Some(_) => tf!("剩 {}  ·  {ago}", "{} left  ·  {ago}", fmt_time(it.dur - it.pos)),
                None => format!("{}  ·  {ago}", crate::media::media_subtitle(p)),
            }
        };
        let meta = thumbstore::elided(ui, &meta, th.type_scale[0], pal.text_weak, tw, 1);
        let col = title.job.sections.first().map_or(pal.text, |s| s.format.color);
        painter.galley(Pos2::new(tx, pic.bottom() + 8.0), title, col);
        painter.galley(Pos2::new(tx, rect.bottom() - 8.0 - meta.size().y), meta, pal.text_weak);

        let mut act = None;
        if let Some(x) = x {
            x.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t!("從播放記錄移除", "Remove from history")));
            painter.circle_filled(xr.center(), 13.0, Color32::from_black_alpha(if x.hovered() { 230 } else { 170 }));
            ui_kit::paint_icon(painter, xr.shrink(6.0), Icon::Close, Color32::WHITE);
            ui_kit::draw_focus_ring(ui, xr, 14, &x);
            if x.on_hover_text(t!("從播放記錄移除", "Remove from history")).clicked() {
                act = Some(HomeAct::Remove(it.path.clone()));
            }
        }
        if r.has_focus() && ui.input(|i| i.key_pressed(Key::Delete)) {
            act = Some(HomeAct::Remove(it.path.clone()));
        }
        if r.clicked() {
            act = Some(HomeAct::Play(p.to_path_buf()));
        }
        if r.hovered() && !gone {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        r.on_hover_text(&it.path);
        act
    }

    pub(crate) fn lib_debug_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        raw.focused |= self.lib.dbg_focus;
        if let Some(e) = self.lib.dbg_input.pop_front() {
            raw.events.extend(e);
            ctx.request_repaint();
        }
    }

    /// 自動測試用(SP_DEBUG_NAV 的 `lib:…`)。滑鼠與鍵盤只送進這個視窗的 egui:
    /// `ptr:x:y` 移動、`click:x:y`、`ctrl:x:y`(Ctrl+點擊)、`dbl:x:y`、`rclick:x:y`、`drag:x:y`(從目前位置拖到這裡)、`wheel:格數`、`key:Tab`
    pub(crate) fn lib_debug(&mut self, v: &str, ctx: &egui::Context) {
        let (cmd, arg) = v.split_once(':').unwrap_or((v, ""));
        let at = arg.split_once(':').and_then(|(x, y)| Some(Pos2::new(x.parse().ok()?, y.parse().ok()?)));
        self.lib.dbg_focus = true;
        if let Some(p) = at {
            use egui::{Event, PointerButton};
            let modifiers = if cmd == "ctrl" { Modifiers::COMMAND | Modifiers::CTRL } else { Modifiers::NONE };
            let button = if cmd == "rclick" { PointerButton::Secondary } else { PointerButton::Primary };
            let btn = |pos, pressed| Event::PointerButton { pos, button, pressed, modifiers };
            let from = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(p);
            let mut q: Vec<Vec<Event>> = Vec::new();
            if cmd == "drag" {
                q.push(vec![btn(from, true)]);
                q.extend((1..=8).map(|k| vec![Event::PointerMoved(from + (p - from) * (k as f32 / 8.0))]));
                q.extend([vec![], vec![btn(p, false)]]);
            } else {
                q.extend([vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(p)], vec![]]);
                for _ in 0..match cmd {
                    "ptr" => 0,
                    "dbl" => 2,
                    _ => 1,
                } {
                    q.extend([vec![btn(p, true)], vec![btn(p, false)]]);
                }
            }
            self.lib.dbg_input.extend(q);
        }
        match (cmd, arg) {
            ("wheel", n) => {
                let delta = Vec2::new(0.0, n.parse().unwrap_or(0.0));
                self.lib.dbg_input.push_back(vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, modifiers: Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel }]);
            }
            ("key", k) => {
                if let Some(key) = Key::from_name(k) {
                    for pressed in [true, false] {
                        self.lib.dbg_input.push_back(vec![egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }]);
                    }
                }
            }
            ("rm", n) => {
                if let Some(p) = n.parse::<usize>().ok().and_then(|n| self.history.items().get(n)).map(|i| i.path.clone()) {
                    self.history_apply(history::Op::Remove(p));
                }
            }
            ("clear", _) => self.history_apply(history::Op::Clear),
            ("record", on) => self.settings.history_enabled = on == "1",
            ("view", x) => self.set_playlist_view(x),
            ("filter", q) => {
                self.pl_filter = q.into();
                self.pl_dirty = true;
            }
            ("current", _) => self.pl_scroll_to_current = true,
            _ => {}
        }
        ctx.request_repaint();
        let missing = self.history_missing.lock().map_or(0, |m| m.len());
        let names: Vec<_> = self.playlist.iter().take(5).filter_map(|p| p.file_name()).collect();
        eprintln!(
            "LIB {v}: history={} missing={missing} seen={} home={} top={:.1} sel={:?} list={} {names:?} vol={} paused={} {}",
            self.history.items().len(),
            self.lib.seen.len(),
            self.home_active(),
            self.lib.pl_top,
            self.pl_selected,
            self.playlist.len(),
            self.st.volume,
            self.st.paused,
            self.thumbstore.debug()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_width() {
        for (w, n) in [(180.0, 1), (448.0, 2), (1044.0, 4), (1864.0, 5), (3784.0, 11)] {
            let (cols, cw) = columns(w, 14.0);
            assert_eq!(cols, n, "{w}");
            assert!((cw * cols as f32 + 14.0 * (cols as f32 - 1.0) - w).abs() < 0.01);
        }
    }

    #[test]
    fn arrow_keys_move_by_row() {
        let ok = |_| false;
        assert_eq!(step_row(1, 4, 10, true, ok), Some(5));
        assert_eq!(step_row(7, 4, 10, true, ok), Some(9)); // 最後一列只有兩張
        assert_eq!(step_row(9, 4, 10, true, ok), None);
        assert_eq!(step_row(5, 4, 10, false, ok), Some(1));
        assert_eq!(step_row(1, 4, 10, false, ok), None);
        assert_eq!(step_row(1, 4, 13, true, |i| i == 5), Some(9));
        assert_eq!(step_row(1, 4, 8, true, |i| i == 5), None);
    }

    #[test]
    fn watched_fraction() {
        assert_eq!(watched(0.0, 100.0), None);
        assert_eq!(watched(50.0, 0.0), None);
        assert_eq!(watched(50.0, 100.0), Some(0.5));
        assert_eq!(watched(99.0, 100.0), Some(1.0));
        assert_eq!(watched(500.0, 100.0), Some(1.0));
        assert_eq!(watched(0.1, 1000.0), Some(0.01));
        assert_eq!(watched(f64::NAN, 100.0), None);
    }

    #[test]
    fn seen_prefers_history() {
        let h = |p: &str, pos, dur| history::Item { path: p.into(), title: String::new(), at: 1, pos, dur };
        let m = build_seen(&[h("a", 10.0, 100.0), h("live", 0.0, 0.0)], &[("a".into(), 7.0), ("b".into(), 8.0)]);
        assert_eq!(m["a"], Seen { pos: 10.0, dur: 100.0 });
        assert_eq!(m["b"], Seen { pos: 8.0, dur: 0.0 });
        assert!(!m.contains_key("live"));
    }
}
