//! 播放記錄:最近播放過的影片(Ctrl+H)。
//! - 換檔與關閉播放器時記錄標題、播放位置、長度與時間;點一下就開啟並從上次的位置繼續
//! - 存在 %APPDATA%\SimplePlayer\history.json(和續播記錄分開,不改變 resume.json 的格式),
//!   多個播放器同時開著時合併寫入;最多 300 筆
//! - 視窗依今天 / 昨天 / 本週 / 更早分組,附縮圖(thumbstore.rs),只繪製看得到的列
//! - 本機檔案是否還在由背景檢查(網路磁碟不檢查,避免卡住),不在的灰色顯示

use super::*;
use crate::util::now_secs as now;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_ITEMS: usize = 300;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub path: String,
    #[serde(default)]
    pub title: String,
    /// 最後播放時間(UNIX 秒)
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub pos: f64,
    #[serde(default)]
    pub dur: f64,
}

pub enum Op {
    Upsert(Item),
    Remove(String),
    Clear,
}

#[derive(Default)]
pub struct HistoryDb {
    /// 最新的在前面
    items: Vec<Item>,
    ops: Vec<Op>,
    /// 每次變更加一(觀看進度的對照表用來判斷要不要重建)
    rev: u64,
}

impl HistoryDb {
    fn path() -> PathBuf {
        store::data_dir().join("history.json")
    }

    fn parse(text: Option<&str>) -> Vec<Item> {
        let raw: Vec<Item> = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        let mut out: Vec<Item> = Vec::new();
        for mut it in raw.into_iter().take(MAX_ITEMS * 2) {
            if it.path.is_empty() || it.path.len() > 32_768 || !tabs::valid_item(&it.path) || out.iter().any(|o| o.path == it.path) {
                continue;
            }
            it.title = features::clip_text(&it.title.chars().filter(|c| !c.is_control()).collect::<String>(), 200);
            if !it.pos.is_finite() || !(0.0..1e7).contains(&it.pos) {
                it.pos = 0.0;
            }
            if !it.dur.is_finite() || !(0.0..1e7).contains(&it.dur) {
                it.dur = 0.0;
            }
            out.push(it);
        }
        out.sort_by_key(|i| std::cmp::Reverse(i.at));
        out.truncate(MAX_ITEMS);
        out
    }

    fn apply(items: &mut Vec<Item>, op: &Op) {
        match op {
            Op::Upsert(it) => {
                items.retain(|i| i.path != it.path);
                items.insert(0, it.clone());
                items.truncate(MAX_ITEMS);
            }
            Op::Remove(p) => items.retain(|i| &i.path != p),
            Op::Clear => items.clear(),
        }
    }

    pub fn load() -> Self {
        Self { items: Self::parse(store::read_limited(&Self::path()).as_deref()), ops: Vec::new(), rev: 0 }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// 套用並存檔;傳回因此不再有記錄的路徑(刪除、清除、超過上限),縮圖要跟著刪除
    pub fn push(&mut self, op: Op) -> Vec<String> {
        Self::apply(&mut self.items, &op);
        self.ops.push(op);
        self.rev += 1;
        self.save()
    }

    fn save(&mut self) -> Vec<String> {
        let ops = std::mem::take(&mut self.ops);
        let path = Self::path();
        let mut gone: Vec<String> = ops.iter().filter_map(|o| if let Op::Remove(p) = o { Some(p.clone()) } else { None }).collect();
        let merged = store::update_file("history", &path, |text| {
            let mut items = Self::parse(text);
            let before: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
            for op in &ops {
                Self::apply(&mut items, op);
            }
            let now: HashSet<&str> = items.iter().map(|i| i.path.as_str()).collect();
            gone.extend(before.into_iter().filter(|p| !now.contains(p.as_str())));
            items
        });
        let Some(items) = merged else {
            self.ops = ops;
            return Vec::new();
        };
        self.items = items;
        gone
    }
}

/// 本地時間和 UTC 的差(秒)
pub fn local_offset() -> i64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
        use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
        let mut u = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut l = u;
        let ok = unsafe {
            GetSystemTimeAsFileTime(&mut u);
            FileTimeToLocalFileTime(&u, &mut l)
        };
        let v = |f: FILETIME| ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64;
        if ok != 0 {
            return (v(l) - v(u)) / 10_000_000;
        }
    }
    0
}

/// 本地時間的第幾天(1970-01-01 = 0)
fn local_day(t: u64, offset: i64) -> i64 {
    (t as i64).saturating_add(offset).div_euclid(86_400)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Today,
    Yesterday,
    /// 本週(星期一開始)較早的日子
    ThisWeek,
    Earlier,
}

impl Group {
    const ALL: [Group; 4] = [Group::Today, Group::Yesterday, Group::ThisWeek, Group::Earlier];

    fn label(self) -> &'static str {
        match self {
            Group::Today => t!("今天", "Today"),
            Group::Yesterday => t!("昨天", "Yesterday"),
            Group::ThisWeek => t!("本週", "This week"),
            Group::Earlier => t!("更早", "Earlier"),
        }
    }
}

/// 播放時間屬於哪一組(以本地時間的日期計算;比現在還晚的算今天)
pub fn group_of(at: u64, now: u64, offset: i64) -> Group {
    let (day, today) = (local_day(at, offset), local_day(now, offset));
    // 1970-01-01 是星期四;星期一 = 0
    let monday = today - (today + 3).rem_euclid(7);
    if day >= today {
        Group::Today
    } else if day == today - 1 {
        Group::Yesterday
    } else if day >= monday {
        Group::ThisWeek
    } else {
        Group::Earlier
    }
}

/// 「3 分鐘前」「昨天」「2026-11-30」(24 小時以上以本地日期計算,和分組一致)
pub fn relative_time(at: u64, now: u64, offset: i64) -> String {
    let d = now.saturating_sub(at);
    let days = local_day(now, offset) - local_day(at, offset);
    match d {
        0..=59 => t!("剛剛", "just now").into(),
        60..=3599 => tf!("{} 分鐘前", "{} min ago", d / 60),
        3600..=86_399 => tf!("{} 小時前", "{} h ago", d / 3600),
        _ if days <= 1 => t!("昨天", "yesterday").into(),
        _ if days < 30 => tf!("{} 天前", "{} days ago", days),
        _ => {
            let (y, m, dd) = civil_from_days(local_day(at, offset));
            format!("{y}-{m:02}-{dd:02}")
        }
    }
}

/// 1970-01-01 起算的天數 → (年, 月, 日)(Howard Hinnant 的演算法)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl App {
    /// 換檔與關閉時記錄目前的影片
    pub(crate) fn record_history(&mut self) {
        if !self.settings.history_enabled || !self.st.loaded {
            return;
        }
        let Some(p) = self.cur_path.as_ref() else { return };
        let title = if self.st.title.is_empty() { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { self.st.title.clone() };
        let path = p.to_string_lossy().into_owned();
        // 直播沒有固定的時間軸:不記位置
        let (pos, dur) = if crate::sites::is_live_url(&path) { (0.0, 0.0) } else { (self.st.pos, self.st.dur) };
        let item = Item { path, title: features::clip_text(&title, 200), at: now(), pos, dur };
        self.history_apply(Op::Upsert(item));
        self.thumb_leave();
    }

    /// 更新記錄,並刪除不再有記錄的項目的縮圖
    pub(crate) fn history_apply(&mut self, op: Op) {
        let clear = matches!(op, Op::Clear);
        let gone = self.history.push(op);
        if clear {
            self.forget_last_list();
            self.thumbstore.clear();
        } else {
            self.thumbstore.remove(gone);
        }
    }

    /// 背景檢查本機檔案是否還在(開啟視窗與顯示首頁時)
    pub(crate) fn check_missing(&mut self) {
        let paths: Vec<PathBuf> = self
            .history
            .items()
            .iter()
            .map(|i| PathBuf::from(&i.path))
            .filter(|p| !is_url_path(p) && !netfs::is_network(p))
            .collect();
        let out = self.history_missing.clone();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("history-check".into()).spawn(move || {
            let missing: HashSet<PathBuf> = paths.into_iter().filter(|p| !p.exists()).collect();
            if let Ok(mut m) = out.lock() {
                *m = missing;
            }
            wake();
        });
    }

    pub(crate) fn toggle_history(&mut self) {
        self.show_history = !self.show_history;
        if self.show_history {
            self.check_missing();
            self.thumbstore.refresh();
        }
    }

    pub(crate) fn history_window(&mut self, ctx: &egui::Context) {
        if !self.show_history {
            return;
        }
        let mut open = true;
        let mut play: Option<PathBuf> = None;
        let mut remove: Option<String> = None;
        let mut clear = false;
        let (now, offset) = (now(), local_offset());
        crate::ui_kit::dialog(
            ctx,
            t!("最近播放", "Recently played"),
            &mut open,
            460.0,
            Some(480.0),
            crate::ui_kit::DialogPos::TopRight,
            true,
            |ui| {
                let pal = crate::theme::palette(ui);
                ui.horizontal(|ui| {
                    crate::ui_kit::search_field(ui, "history_search", &mut self.history_filter, t!("搜尋標題或路徑…", "Search history…"), 200.0);
                    let mut en = self.settings.history_enabled;
                    if ui.checkbox(&mut en, t!("記錄", "Record")).on_hover_text(t!("關閉後不再新增記錄(已有的記錄保留)", "When off, nothing new is recorded (existing entries are kept)")).changed() {
                        self.settings.history_enabled = en;
                        self.settings.save();
                    }
                    if !self.history.items().is_empty() && crate::ui_kit::danger_button(ui, t!("清除全部", "Clear all")).clicked() {
                        clear = true;
                    }
                });
                ui.separator();
                let filter = self.history_filter.trim().to_lowercase();
                let mut buckets: [Vec<&Item>; 4] = Default::default();
                let mut total = 0usize;
                for it in self.history.items() {
                    if !filter.is_empty() && !it.title.to_lowercase().contains(&filter) && !it.path.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let idx = match group_of(it.at, now, offset) {
                        Group::Today => 0,
                        Group::Yesterday => 1,
                        Group::ThisWeek => 2,
                        Group::Earlier => 3,
                    };
                    buckets[idx].push(it);
                    total += 1;
                }
                if total == 0 {
                    crate::ui_kit::empty_state(
                        ui,
                        crate::ui_kit::Icon::History,
                        if self.history.items().is_empty() { t!("還沒有播放記錄", "No playback history yet") } else { t!("沒有符合的項目", "No matching items") },
                        "",
                        |_| {},
                    );
                    return;
                }
                let th = crate::theme::theme(ui.ctx());
                let (row_h, gap) = (thumbstore::row_height(&th), 6.0);
                let head_h = (th.type_scale[1] * 1.4 + 14.0).ceil();
                // 先算出每一列的位置,只繪製看得到的
                enum Row<'a> {
                    Head(Group),
                    Item(&'a Item),
                }
                let mut rows: Vec<(f32, Row)> = Vec::with_capacity(total + 4);
                let mut y = 0.0;
                for (g, bucket) in Group::ALL.into_iter().zip(buckets) {
                    if !bucket.is_empty() {
                        rows.push((y, Row::Head(g)));
                        y += head_h;
                        for it in bucket {
                            rows.push((y, Row::Item(it)));
                            y += row_h + gap;
                        }
                    }
                }
                let missing = self.history_missing.lock();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_viewport(ui, |ui, vp| {
                    ui.set_height(y);
                    let (left, top, w) = (ui.max_rect().left(), ui.max_rect().top(), ui.available_width());
                    for (y, row) in &rows {
                        let h = if matches!(row, Row::Head(_)) { head_h } else { row_h };
                        // 多畫一列,Tab 才能移到畫面外的下一項
                        if y + h + row_h < vp.min.y || *y > vp.max.y + row_h {
                            continue;
                        }
                        let rect = Rect::from_min_size(Pos2::new(left, top + y), Vec2::new(w, h));
                        let it = match row {
                            Row::Head(g) => {
                                ui.painter().text(rect.left_bottom() + Vec2::new(2.0, -6.0), Align2::LEFT_BOTTOM, g.label(), FontId::proportional(th.type_scale[1]), pal.text_weak);
                                continue;
                            }
                            Row::Item(it) => *it,
                        };
                        let p = Path::new(&it.path);
                        let gone = missing.as_ref().is_ok_and(|m| m.contains(p));
                        let current = self.cur_path.as_deref() == Some(p);
                        let r = ui.interact(rect, Id::unique(("hist_row", &it.path)), Sense::click());
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !gone, &it.title));
                        if r.gained_focus() {
                            ui.scroll_to_rect(rect, None);
                        }
                        let del = Rect::from_center_size(Pos2::new(rect.right() - 18.0, rect.center().y), Vec2::splat(28.0));
                        let dr = ui.interact(del, Id::unique(("hist_del", &it.path)), Sense::click());
                        dr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t!("刪除", "Delete")));

                        let painter = ui.painter();
                        if r.hovered() || dr.hovered() {
                            painter.rect_filled(rect, f32::from(th.radius.sm), pal.surface_alt);
                        }
                        crate::ui_kit::draw_focus_ring(ui, rect, th.radius.sm, &r);
                        crate::ui_kit::draw_focus_ring(ui, del, th.radius.sm, &dr);
                        let frac = home::watched(it.pos, it.dur);
                        let ph = row_h - 8.0;
                        let pic = Rect::from_min_size(rect.min + Vec2::splat(4.0), Vec2::new((ph * 16.0 / 9.0).min(w * 0.36), ph));
                        let tex = self.thumbstore.tex(ui.ctx(), &it.path);
                        thumbstore::paint_picture(painter, &th, pic, tex.as_ref(), thumbstore::placeholder_icon(p), gone, frac);

                        let x = pic.right() + 10.0;
                        let tw = del.left() - 6.0 - x;
                        let col = if gone { pal.text_weak } else if current { pal.accent } else { pal.text };
                        let mut job = egui::text::LayoutJob::default();
                        let strike = if gone { Stroke::new(1.0, col) } else { Stroke::NONE };
                        job.append(&it.title, 0.0, egui::TextFormat { font_id: FontId::proportional(th.type_scale[1]), color: col, strikethrough: strike, ..Default::default() });
                        job.wrap = thumbstore::wrap(tw, 2);
                        let title = ui.fonts_mut(|f| f.layout_job(job));
                        let pct = if it.dur > 0.0 { (it.pos / it.dur * 100.0).clamp(0.0, 100.0) } else { 0.0 };
                        let progress = if it.dur > 0.0 { format!("  {} / {}({pct:.0}%)", fmt_time(it.pos), fmt_time(it.dur)) } else { String::new() };
                        let sub = crate::media::media_subtitle(p);
                        let meta = format!("{}  ·  {sub}{progress}", relative_time(it.at, now, offset));
                        let meta = thumbstore::elided(ui, &meta, th.type_scale[0], pal.text_weak, tw, 1);
                        let ty = rect.center().y - (title.size().y + 3.0 + meta.size().y) * 0.5;
                        let my = ty + title.size().y + 3.0;
                        painter.galley(Pos2::new(x, ty), title, col);
                        painter.galley(Pos2::new(x, my), meta, pal.text_weak);
                        crate::ui_kit::paint_icon(painter, del.shrink(6.0), crate::ui_kit::Icon::Trash, if dr.hovered() { pal.danger } else { pal.text_weak });

                        let enter = r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if (r.double_clicked() || enter || (r.clicked() && ui.input(|i| i.modifiers.ctrl))) && !gone {
                            play = Some(p.to_path_buf());
                        }
                        let hint = if gone { t!("檔案已不存在", "The file no longer exists").to_string() } else { tf!("{}\n點兩下:開啟並從上次的位置繼續", "{}\nDouble-click: open and continue where you left off", it.path) };
                        r.on_hover_text(hint);
                        if dr.on_hover_text(t!("刪除", "Delete")).clicked() {
                            remove = Some(it.path.clone());
                        }
                    }
                });
            },
        );
        if !open {
            self.show_history = false;
        }
        if let Some(p) = play {
            self.continue_path(p);
        }
        if let Some(p) = remove {
            self.history_apply(Op::Remove(p));
        }
        if clear {
            self.history_apply(Op::Clear);
            self.osd(t!("已清除播放記錄", "Playback history cleared"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(p: &str, at: u64) -> Item {
        Item { path: p.into(), title: String::new(), at, pos: 1.0, dur: 2.0 }
    }

    #[test]
    fn upsert_moves_to_front_and_caps() {
        let mut v = Vec::new();
        let abs = |n: &str| if cfg!(windows) { format!(r"C:\v\{n}") } else { format!("/v/{n}") };
        HistoryDb::apply(&mut v, &Op::Upsert(item(&abs("a"), 1)));
        HistoryDb::apply(&mut v, &Op::Upsert(item(&abs("b"), 2)));
        HistoryDb::apply(&mut v, &Op::Upsert(item(&abs("a"), 3)));
        assert_eq!(v.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), vec![abs("a"), abs("b")]);
        HistoryDb::apply(&mut v, &Op::Remove(abs("a")));
        assert_eq!(v.len(), 1);
        for i in 0..(MAX_ITEMS + 10) {
            HistoryDb::apply(&mut v, &Op::Upsert(item(&abs(&i.to_string()), i as u64)));
        }
        assert_eq!(v.len(), MAX_ITEMS);
        HistoryDb::apply(&mut v, &Op::Clear);
        assert!(v.is_empty());
    }

    #[test]
    fn parse_validates_and_sorts() {
        let p = if cfg!(windows) { r"C:\\v\\a.mp4" } else { "/v/a.mp4" };
        let text = format!(
            r#"[{{"path":"lavfi://x","at":9}},{{"path":"{p}","title":"T\nx","at":5,"pos":-3,"dur":1e99}},{{"path":"https://youtu.be/abc","at":7}},{{"path":"{p}","at":1}}]"#
        );
        let v = HistoryDb::parse(Some(&text));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].path, "https://youtu.be/abc");
        assert_eq!(v[1].title, "Tx");
        assert_eq!((v[1].pos, v[1].dur), (0.0, 0.0));
        assert!(HistoryDb::parse(Some("{")).is_empty());
    }

    #[test]
    fn times() {
        let now = 1_800_000_000; // 2027-01-15 08:00 UTC
        let f = |at| relative_time(at, now, 0);
        assert_eq!(f(now - 5), "剛剛");
        assert_eq!(f(now - 125), "2 分鐘前");
        assert_eq!(f(now - 7200), "2 小時前");
        assert_eq!(f(now - 90_000), "昨天");
        assert_eq!(f(now - 5 * 86_400), "5 天前");
        assert_eq!(f(0), "1970-01-01");
        // 不到 48 小時但已經是前天
        assert_eq!(f(now - 40 * 3600), "2 天前");
        // 日期以本地時間為準
        assert_eq!(relative_time(now - 40 * 3600, now, 8 * 3600), "昨天");
        assert_eq!(relative_time(86_400 - 1, now, 8 * 3600), "1970-01-02");
        assert_eq!(civil_from_days(20_422), (2025, 11, 30));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    #[test]
    fn groups_follow_local_calendar() {
        const DAY: u64 = 86_400;
        const H: u64 = 3600;
        let tz = 8 * 3600; // UTC+8
        // 2026-12-24 是星期四;以 UTC+8 的 00:00 為基準
        let thu = 20_811 * DAY - 8 * H;
        assert_eq!(civil_from_days(local_day(thu, tz)), (2026, 12, 24));
        let now = thu + 10 * H;
        let g = |at| group_of(at, now, tz);
        assert_eq!(g(now), Group::Today);
        assert_eq!(g(now + 5 * DAY), Group::Today);
        assert_eq!(g(thu), Group::Today);
        assert_eq!(g(thu - 1), Group::Yesterday);
        assert_eq!(g(thu - DAY), Group::Yesterday);
        assert_eq!(g(thu - DAY - 1), Group::ThisWeek);
        assert_eq!(g(thu - 3 * DAY), Group::ThisWeek); // 星期一 00:00
        assert_eq!(g(thu - 3 * DAY - 1), Group::Earlier); // 星期日
        assert_eq!(g(0), Group::Earlier);
        // 同一個時間點,在 UTC 還是前一天
        assert_eq!(group_of(thu, now, 0), Group::Yesterday);
        // 星期一:昨天(星期日)仍是昨天,再早就是更早
        let mon = thu - 3 * DAY + H;
        assert_eq!(group_of(mon - 2 * H, mon, tz), Group::Yesterday);
        assert_eq!(group_of(mon - 26 * H, mon, tz), Group::Earlier);
    }
}
