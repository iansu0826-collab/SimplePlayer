//! 書籤:在影片裡標記時間點並寫備註。
//! - B 在目前時間加書籤(可輸入備註;Enter 儲存、Esc 只存時間),Shift+B 開書籤視窗,
//!   Ctrl+B / Ctrl+Shift+B 跳到下一個 / 上一個書籤;進度條上畫成青色刻度,點一下跳過去
//! - 存在 %APPDATA%\SimplePlayer\bookmarks.json;和續播記錄一樣「讀取最新 → 套用本視窗的變更 → 寫回」,
//!   多個播放器同時開著也不會互相蓋掉

use super::*;
use crate::util::now_secs as now;
use serde::{Deserialize, Serialize};

const MAX_PER_VIDEO: usize = 200;
const MAX_VIDEOS: usize = 2000;
const MAX_NOTE: usize = 200;
/// 這個距離內(秒)視為同一個書籤
const SAME: f64 = 0.5;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Mark {
    pub t: f64,
    #[serde(default)]
    pub note: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Entry {
    path: String,
    marks: Vec<Mark>,
    /// 最後修改時間(UNIX 秒;超過上限時先丟掉最久沒動的)
    #[serde(default)]
    touched: u64,
}

pub enum Op {
    Add(String, Mark),
    Remove(String, f64),
    Note(String, f64, String),
}

fn clean_note(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    features::clip_text(s.trim(), MAX_NOTE)
}

#[derive(Default)]
pub struct BookmarkDb {
    data: Vec<Entry>,
    ops: Vec<Op>,
}

impl BookmarkDb {
    fn path() -> PathBuf {
        store::data_dir().join("bookmarks.json")
    }

    fn parse(text: Option<&str>) -> Option<Vec<Entry>> {
        let raw: Vec<Entry> = match text {
            None => Vec::new(),
            Some(t) => serde_json::from_str(t).ok()?,
        };
        let mut out: Vec<Entry> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for mut e in raw.into_iter().take(MAX_VIDEOS * 2) {
            if e.path.is_empty() || e.path.len() > 32_768 || e.path.contains('\0') || seen.contains(&e.path) {
                continue;
            }
            e.marks.retain(|m| m.t.is_finite() && (0.0..1e7).contains(&m.t));
            for m in &mut e.marks {
                m.note = clean_note(&m.note);
            }
            e.marks.sort_by(|a, b| a.t.total_cmp(&b.t));
            e.marks.dedup_by(|a, b| (a.t - b.t).abs() < SAME);
            e.marks.truncate(MAX_PER_VIDEO);
            if !e.marks.is_empty() {
                seen.insert(e.path.clone());
                out.push(e);
            }
        }
        Self::prune(&mut out);
        Some(out)
    }

    fn prune(data: &mut Vec<Entry>) {
        if data.len() > MAX_VIDEOS {
            data.sort_by_key(|e| std::cmp::Reverse(e.touched));
            data.truncate(MAX_VIDEOS);
        }
    }

    pub fn load() -> Self {
        Self { data: Self::parse(store::read_limited(&Self::path()).as_deref()).unwrap_or_default(), ops: Vec::new() }
    }

    /// 套用一個變更;回傳 false = 沒有作用(例如已達上限)
    fn apply(data: &mut Vec<Entry>, op: &Op, now: u64) -> bool {
        let (path, t) = match op {
            Op::Add(p, m) => (p, m.t),
            Op::Remove(p, t) | Op::Note(p, t, _) => (p, *t),
        };
        let idx = match data.iter().position(|e| &e.path == path) {
            Some(i) => i,
            None if matches!(op, Op::Add(..)) => {
                data.push(Entry { path: path.clone(), marks: Vec::new(), touched: now });
                data.len() - 1
            }
            None => return false,
        };
        let e = &mut data[idx];
        let near = e.marks.iter().position(|m| (m.t - t).abs() < SAME);
        let changed = match op {
            Op::Add(_, m) => match near {
                Some(i) => {
                    if !m.note.is_empty() {
                        e.marks[i].note = clean_note(&m.note);
                    }
                    true
                }
                None if e.marks.len() < MAX_PER_VIDEO => {
                    let pos = e.marks.partition_point(|x| x.t < m.t);
                    e.marks.insert(pos, Mark { t: m.t, note: clean_note(&m.note) });
                    true
                }
                None => false,
            },
            Op::Remove(..) => near.map(|i| e.marks.remove(i)).is_some(),
            Op::Note(_, _, note) => match near {
                Some(i) => {
                    e.marks[i].note = clean_note(note);
                    true
                }
                None => false,
            },
        };
        if changed {
            e.touched = now;
        }
        if e.marks.is_empty() {
            data.remove(idx);
        }
        Self::prune(data);
        changed
    }

    pub fn get(&self, path: &str) -> &[Mark] {
        self.data.iter().find(|e| e.path == path).map(|e| e.marks.as_slice()).unwrap_or(&[])
    }

    pub fn push(&mut self, op: Op) -> bool {
        let ok = Self::apply(&mut self.data, &op, now());
        if ok {
            self.ops.push(op);
            self.save();
        }
        ok
    }

    pub fn flush(&mut self) {
        if !self.ops.is_empty() {
            self.save();
        }
    }

    /// 合併寫入:讀取磁碟上最新的(其他播放器可能改過),套用本視窗的變更後寫回
    fn save(&mut self) {
        let ops = std::mem::take(&mut self.ops);
        let path = Self::path();
        let merged = store::with_file_lock("bookmarks", || {
            let text = store::read_data(&path, 2 * 1024 * 1024)
                .inspect_err(|e| crate::dbg_t(&format!("store: can't read bookmarks, not overwriting: {e}")))
                .ok()?;
            let mut data = match Self::parse(text.as_deref()) {
                Some(d) => d,
                None => {
                    crate::dbg_t("bookmarks: malformed JSON on disk, not overwriting");
                    return None;
                }
            };
            let t = now();
            for op in &ops {
                Self::apply(&mut data, op, t);
            }
            store::write_atomic(&path, &serde_json::to_string(&data).ok()?).then_some(data)
        })
        .flatten();
        match merged {
            Some(m) => self.data = m,
            None => self.ops = ops,
        }
    }
}

/// 書籤輸入框的狀態
pub struct Prompt {
    pub t: f64,
    pub note: String,
    pub focused: bool,
}

impl App {
    fn bm_key(&self) -> Option<String> {
        self.cur_path.as_ref().map(|p| p.to_string_lossy().into_owned())
    }

    pub(crate) fn bookmarks_here(&self) -> &[Mark] {
        match self.cur_path.as_ref() {
            Some(p) => self.bookmarks.get(&p.to_string_lossy()),
            None => &[],
        }
    }

    /// B:在目前時間加書籤(先開輸入框寫備註)
    pub(crate) fn bookmark_prompt(&mut self) {
        if !self.st.loaded {
            return;
        }
        self.bm_prompt = Some(Prompt { t: self.st.pos, note: String::new(), focused: false });
    }

    pub(crate) fn bookmark_add(&mut self, t: f64, note: &str) {
        let Some(key) = self.bm_key() else { return };
        if self.bookmarks.push(Op::Add(key, Mark { t, note: note.to_string() })) {
            self.osd(tf!("已加入書籤 {}", "Bookmark added at {}", fmt_time(t)));
        } else {
            self.osd(tf!("每部影片最多 {MAX_PER_VIDEO} 個書籤", "At most {MAX_PER_VIDEO} bookmarks per video"));
        }
    }

    /// Ctrl+B / Ctrl+Shift+B:下一個 / 上一個書籤
    pub(crate) fn bookmark_step(&mut self, dir: i32) {
        let pos = self.st.pos;
        let target = if dir > 0 {
            self.bookmarks_here().iter().find(|m| m.t > pos + 0.5).cloned()
        } else {
            // 剛跳到某個書籤後再按「上一個」,要跳過正在的那一個
            self.bookmarks_here().iter().rev().find(|m| m.t < pos - 1.5).cloned()
        };
        match target {
            Some(m) => {
                self.seek_abs(m.t, true);
                let label = if m.note.is_empty() { String::new() } else { format!(" {}", m.note) };
                self.osd(tf!("書籤 {}{label}", "Bookmark {}{label}", fmt_time(m.t)));
            }
            None => self.osd(if dir > 0 { t!("後面沒有書籤", "No more bookmarks after this") } else { t!("前面沒有書籤", "No more bookmarks before this") }),
        }
    }

    /// 進度條上游標附近的書籤(像素距離內)
    pub(crate) fn bookmark_near(&self, t: f64, tolerance_secs: f64) -> Option<Mark> {
        self.bookmarks_here()
            .iter()
            .filter(|m| (m.t - t).abs() <= tolerance_secs)
            .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
            .cloned()
    }

    /// 新增書籤的小視窗(備註)
    pub(crate) fn bookmark_prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.bm_prompt.take() else { return };
        let mut done: Option<bool> = None; // Some(true) = 儲存,Some(false) = 取消
        let mut open_win = true;
        crate::ui_kit::dialog(
            ctx,
            &tf!("新增書籤 {}", "New bookmark at {}", fmt_time(p.t)),
            &mut open_win,
            320.0,
            None,
            crate::ui_kit::DialogPos::Center,
            false,
            |ui| {
                ui.label(t!("備註(可以留空):", "Note (optional):"));
                let r = ui.add(egui::TextEdit::singleline(&mut p.note).desired_width(280.0).char_limit(MAX_NOTE).hint_text(t!("例如:精彩片段", "e.g. great scene")));
                if !p.focused {
                    r.request_focus();
                    p.focused = true;
                }
                let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                if enter {
                    done = Some(true);
                } else if esc {
                    p.note.clear();
                    done = Some(true);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui_kit::primary_button(ui, t!("儲存 (Enter)", "Save (Enter)")).clicked() {
                        done = Some(true);
                    }
                    if crate::ui_kit::secondary_button(ui, t!("取消", "Cancel")).clicked() {
                        done = Some(false);
                    }
                });
                ui.label(RichText::new(t!("Esc:不寫備註,直接儲存", "Esc: save without a note")).small().weak());
            },
        );
        if !open_win && done.is_none() {
            done = Some(false);
        }
        match done {
            Some(true) => {
                let note = p.note.clone();
                self.bookmark_add(p.t, &note);
            }
            Some(false) => {}
            None => self.bm_prompt = Some(p),
        }
    }

    /// Shift+B:書籤視窗(目前影片)
    pub(crate) fn bookmarks_window(&mut self, ctx: &egui::Context) {
        if !self.show_bookmarks {
            return;
        }
        let mut open = true;
        let marks: Vec<Mark> = self.bookmarks_here().to_vec();
        let mut jump = None;
        let mut remove = None;
        let mut edit: Option<(f64, String)> = None;
        crate::ui_kit::dialog(
            ctx,
            t!("書籤", "Bookmarks"),
            &mut open,
            360.0,
            Some(340.0),
            crate::ui_kit::DialogPos::TopRight,
            true,
            |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(self.st.loaded, egui::Button::new(t!("＋ 在目前時間加書籤 (B)", "＋ Bookmark the current time (B)"))).clicked() {
                    self.bookmark_prompt();
                }
            });
            ui.separator();
            if marks.is_empty() {
                ui.label(RichText::new(t!("這部影片還沒有書籤。", "This video has no bookmarks yet.")).weak());
                return;
            }
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for (i, m) in marks.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.button(fmt_time(m.t)).on_hover_text(t!("跳到這裡", "Jump here")).clicked() {
                            jump = Some(m.t);
                        }
                        let id = ui.make_persistent_id(("bm_note", i, (m.t * 1000.0) as i64));
                        let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| m.note.clone());
                        let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(190.0).char_limit(MAX_NOTE).hint_text(t!("備註", "Note")));
                        if r.changed() {
                            ui.data_mut(|d| d.insert_temp(id, text.clone()));
                        }
                        if r.lost_focus() && text != m.note {
                            edit = Some((m.t, text.clone()));
                            ui.data_mut(|d| d.remove::<String>(id));
                        }
                        if ui.small_button(t!("刪除", "Delete")).clicked() {
                            remove = Some(m.t);
                        }
                    });
                }
            });
            ui.label(RichText::new(t!("Ctrl+B / Ctrl+Shift+B:下一個 / 上一個書籤", "Ctrl+B / Ctrl+Shift+B: next / previous bookmark")).small().weak());
        });
        if !open {
            self.show_bookmarks = false;
        }
        let Some(key) = self.bm_key() else { return };
        if let Some(t) = jump {
            self.seek_abs(t, true);
        }
        if let Some((t, note)) = edit {
            self.bookmarks.push(Op::Note(key.clone(), t, note));
        }
        if let Some(t) = remove {
            self.bookmarks.push(Op::Remove(key, t));
            self.osd(tf!("已刪除書籤 {}", "Bookmark deleted: {}", fmt_time(t)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(t: f64, n: &str) -> Mark {
        Mark { t, note: n.into() }
    }

    #[test]
    fn add_sorted_dedup_and_note_update() {
        let mut d = Vec::new();
        assert!(BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(30.0, "x")), 1));
        assert!(BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(10.0, "")), 2));
        // 0.5 秒內 = 同一個書籤:只更新備註
        assert!(BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(30.2, "精彩")), 3));
        assert_eq!(d[0].marks, vec![m(10.0, ""), m(30.0, "精彩")]);
        assert_eq!(d[0].touched, 3);
        // 空白備註不會蓋掉原本的
        BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(30.0, "")), 4);
        assert_eq!(d[0].marks[1].note, "精彩");
    }

    #[test]
    fn remove_and_edit() {
        let mut d = Vec::new();
        BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(5.0, "")), 1);
        assert!(BookmarkDb::apply(&mut d, &Op::Note("a".into(), 5.1, "換\n行".into()), 2));
        assert_eq!(d[0].marks[0].note, "換 行");
        assert!(!BookmarkDb::apply(&mut d, &Op::Remove("a".into(), 9.0), 3));
        assert!(BookmarkDb::apply(&mut d, &Op::Remove("a".into(), 5.0), 3));
        assert!(d.is_empty()); // 沒有書籤的影片整筆移除
        assert!(!BookmarkDb::apply(&mut d, &Op::Note("b".into(), 1.0, "x".into()), 4));
    }

    #[test]
    fn limits() {
        let mut d = Vec::new();
        for i in 0..MAX_PER_VIDEO {
            assert!(BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(i as f64, "")), 1));
        }
        assert!(!BookmarkDb::apply(&mut d, &Op::Add("a".into(), m(9999.0, "")), 1));
        let long = "字".repeat(500);
        BookmarkDb::apply(&mut d, &Op::Note("a".into(), 0.0, long), 1);
        assert!(d[0].marks[0].note.chars().count() <= MAX_NOTE + 1);
        let mut many: Vec<Entry> = (0..MAX_VIDEOS + 3).map(|i| Entry { path: format!("v{i}"), marks: vec![m(1.0, "")], touched: i as u64 }).collect();
        BookmarkDb::prune(&mut many);
        assert_eq!(many.len(), MAX_VIDEOS);
        assert!(!many.iter().any(|e| e.path == "v0")); // 最久沒動的先丟
    }

    #[test]
    fn parse_validates() {
        let text = r#"[{"path":"a","marks":[{"t":5},{"t":-1},{"t":5.2,"note":"dup"},{"t":1e9}],"touched":1},
                      {"path":"","marks":[{"t":1}]},{"path":"a","marks":[{"t":7}]},{"path":"b","marks":[]}]"#;
        let d = BookmarkDb::parse(Some(text)).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].marks, vec![m(5.0, "")]);
        assert!(BookmarkDb::parse(Some("garbage")).is_none());
    }

    #[test]
    fn parse_malformed_returns_none() {
        assert_eq!(BookmarkDb::parse(None), Some(Vec::new()));
        assert_eq!(BookmarkDb::parse(Some("[]")), Some(Vec::new()));
        assert_eq!(BookmarkDb::parse(Some("not json")), None);
        assert_eq!(BookmarkDb::parse(Some(r#"[{"path":"a""#)), None);
    }

    #[test]
    fn parse_dedups_duplicate_paths() {
        let text = r#"[
            {"path":"a","marks":[{"t":1.0,"note":"first"}],"touched":1},
            {"path":"b","marks":[{"t":2.0,"note":"b1"}],"touched":2},
            {"path":"a","marks":[{"t":9.0,"note":"dup"}],"touched":3},
            {"path":"c","marks":[],"touched":4},
            {"path":"c","marks":[{"t":3.0,"note":"after_empty"}],"touched":5},
            {"path":"b","marks":[{"t":8.0,"note":"b2"}],"touched":6}
        ]"#;
        let d = BookmarkDb::parse(Some(text)).unwrap();
        let paths: Vec<&str> = d.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["a", "b", "c"]);
        assert_eq!(d[0].marks, vec![m(1.0, "first")]);
        assert_eq!(d[1].marks, vec![m(2.0, "b1")]);
        assert_eq!(d[2].marks, vec![m(3.0, "after_empty")]);
    }
}
