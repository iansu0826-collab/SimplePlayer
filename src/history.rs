//! 播放記錄:最近播放過的影片(Ctrl+H)。
//! - 換檔與關閉播放器時記錄標題、播放位置、長度與時間;點一下就開啟並從上次的位置繼續
//! - 存在 %APPDATA%\SimplePlayer\history.json(和續播記錄分開,不改變 resume.json 的格式),
//!   多個播放器同時開著時合併寫入;最多 300 筆
//! - 本機檔案是否還在由背景檢查(網路磁碟不檢查,避免卡住),不在的灰色顯示

use super::*;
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

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Default)]
pub struct HistoryDb {
    /// 最新的在前面
    items: Vec<Item>,
    ops: Vec<Op>,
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
        Self { items: Self::parse(store::read_limited(&Self::path()).as_deref()), ops: Vec::new() }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn push(&mut self, op: Op) {
        Self::apply(&mut self.items, &op);
        self.ops.push(op);
        self.save();
    }

    fn save(&mut self) {
        let ops = std::mem::take(&mut self.ops);
        let path = Self::path();
        self.items = store::with_file_lock("history", || {
            let mut items = Self::parse(store::read_limited(&path).as_deref());
            for op in &ops {
                Self::apply(&mut items, op);
            }
            if let Ok(t) = serde_json::to_string(&items) {
                store::write_atomic(&path, &t);
            }
            items
        });
    }
}

/// 「3 分鐘前」「昨天」「2026-11-30」
pub fn relative_time(at: u64, now: u64) -> String {
    let d = now.saturating_sub(at);
    match d {
        0..=59 => t!("剛剛", "just now").into(),
        60..=3599 => tf!("{} 分鐘前", "{} min ago", d / 60),
        3600..=86_399 => tf!("{} 小時前", "{} h ago", d / 3600),
        86_400..=172_799 => t!("昨天", "yesterday").into(),
        172_800..=2_591_999 => tf!("{} 天前", "{} days ago", d / 86_400),
        _ => {
            // UTC 日期(不需要精確到時區)
            let days = (at / 86_400) as i64;
            let (y, m, dd) = civil_from_days(days);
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
        self.history.push(Op::Upsert(item));
    }

    /// 背景檢查本機檔案是否還在(開啟視窗時)
    fn check_missing(&mut self) {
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
        let missing = self.history_missing.lock().map(|m| m.clone()).unwrap_or_default();
        let now = now();
        crate::ui_kit::dialog(
            ctx,
            t!("最近播放", "Recently played"),
            &mut open,
            440.0,
            Some(440.0),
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
                let filter = self.history_filter.to_lowercase();
                let items: Vec<&Item> = self
                    .history
                    .items()
                    .iter()
                    .filter(|i| filter.is_empty() || i.title.to_lowercase().contains(&filter) || i.path.to_lowercase().contains(&filter))
                    .collect();
                if items.is_empty() {
                    crate::ui_kit::empty_state(
                        ui,
                        crate::ui_kit::Icon::History,
                        if self.history.items().is_empty() { t!("還沒有播放記錄", "No playback history yet") } else { t!("沒有符合的項目", "No matching items") },
                        "",
                        |_| {},
                    );
                    return;
                }
                let text_w = (ui.available_width() - 72.0).max(120.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for it in items {
                        let p = PathBuf::from(&it.path);
                        let gone = missing.contains(&p);
                        let current = self.cur_path.as_ref() == Some(&p);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(text_w);
                                let mut title = RichText::new(&it.title);
                                if gone {
                                    title = title.color(pal.text_weak).strikethrough();
                                } else if current {
                                    title = title.color(pal.accent).strong();
                                }
                                let r = ui.add(egui::Label::new(title).truncate().sense(Sense::click()));
                                let hint = if gone { t!("檔案已不存在", "The file no longer exists").to_string() } else { tf!("{}\n點兩下:開啟並從上次的位置繼續", "{}\nDouble-click: open and continue where you left off", it.path) };
                                let r = r.on_hover_text(hint);
                                if (r.double_clicked() || (r.clicked() && ui.input(|i| i.modifiers.ctrl))) && !gone {
                                    play = Some(p.clone());
                                }
                                let pct = if it.dur > 0.0 { (it.pos / it.dur * 100.0).clamp(0.0, 100.0) } else { 0.0 };
                                let progress = if it.dur > 0.0 { format!("  {} / {}({pct:.0}%)", fmt_time(it.pos), fmt_time(it.dur)) } else { String::new() };
                                let sub = crate::media::media_subtitle(&p);
                                ui.label(RichText::new(format!("{}  ·  {sub}{progress}", relative_time(it.at, now))).small().weak());
                                if it.dur > 0.0 {
                                    let (rect, _) = ui.allocate_exact_size(Vec2::new(text_w, 2.5), Sense::hover());
                                    ui.painter().rect_filled(rect, 1.0, pal.surface_alt);
                                    let w = rect.width() * (pct / 100.0) as f32;
                                    ui.painter().rect_filled(Rect::from_min_size(rect.min, Vec2::new(w, 2.5)), 1.0, pal.accent);
                                }
                            });
                            if ui.small_button(t!("刪除", "Delete")).clicked() {
                                remove = Some(it.path.clone());
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            },
        );
        if !open {
            self.show_history = false;
        }
        if let Some(p) = play {
            self.open_paths(vec![p], false);
        }
        if let Some(p) = remove {
            self.history.push(Op::Remove(p));
        }
        if clear {
            self.history.push(Op::Clear);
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
        let now = 1_800_000_000;
        assert_eq!(relative_time(now - 5, now), "剛剛");
        assert_eq!(relative_time(now - 125, now), "2 分鐘前");
        assert_eq!(relative_time(now - 7200, now), "2 小時前");
        assert_eq!(relative_time(now - 90_000, now), "昨天");
        assert_eq!(relative_time(now - 5 * 86_400, now), "5 天前");
        assert_eq!(relative_time(0, now), "1970-01-01");
        assert_eq!(civil_from_days(20_422), (2025, 11, 30));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}
