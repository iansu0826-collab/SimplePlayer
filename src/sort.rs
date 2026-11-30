//! 播放清單排序:檔名(自然排序)、建立時間、修改時間、隨機、反轉。
//!
//! 時間排序要讀每個檔案的時間;網路磁碟上每次查詢都是一次網路往返,所以:
//! - 在背景執行緒做,不卡畫面
//! - 依資料夾分組,每個資料夾只列一次目錄,時間直接取自列目錄的結果
//!   (Windows 的 FindNextFile 已經帶有時間,DirEntry::metadata 不必再查詢)
//! - 網址(YouTube 等)沒有檔案時間,排在最後並維持原本的相對順序

use crate::natural_key;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SortKey {
    Name,
    Created,
    Modified,
    Random,
    Reverse,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => t!("檔名", "file name"),
            SortKey::Created => t!("建立時間", "date created"),
            SortKey::Modified => t!("修改時間", "date modified"),
            SortKey::Random => t!("隨機", "Shuffle"),
            SortKey::Reverse => t!("反轉", "Reverse"),
        }
    }
    /// 需要讀檔案時間(在背景做)
    pub fn needs_io(self) -> bool {
        matches!(self, SortKey::Created | SortKey::Modified)
    }
}

/// 顯示用的名稱:YouTube 項目用標題,其他用檔名
fn display_name(p: &Path, titles: &HashMap<PathBuf, String>) -> String {
    match titles.get(p) {
        Some(t) => t.clone(),
        None => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned()),
    }
}

/// 讀取清單中本機檔案的 (建立時間, 修改時間)。每個資料夾只列一次目錄。
pub fn collect_times(items: &[PathBuf]) -> HashMap<PathBuf, (Option<SystemTime>, Option<SystemTime>)> {
    let mut by_dir: HashMap<PathBuf, Vec<&PathBuf>> = HashMap::new();
    for p in items {
        if crate::features::is_url_path(p) {
            continue;
        }
        if let Some(d) = p.parent() {
            by_dir.entry(d.to_path_buf()).or_default().push(p);
        }
    }
    let mut out = HashMap::new();
    for (dir, files) in by_dir {
        let mut listed: HashMap<std::ffi::OsString, (Option<SystemTime>, Option<SystemTime>)> = HashMap::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if let Ok(m) = e.metadata() {
                    listed.insert(e.file_name(), (m.created().ok(), m.modified().ok()));
                }
            }
        }
        for p in files {
            let t = match p.file_name().and_then(|n| listed.get(n)) {
                Some(t) => *t,
                // 列目錄找不到(例如沒有權限列出資料夾):退回單獨查詢這個檔案
                None => std::fs::metadata(p).map(|m| (m.created().ok(), m.modified().ok())).unwrap_or((None, None)),
            };
            out.insert(p.clone(), t);
        }
    }
    out
}

/// 簡單的 xorshift 亂數(隨機排序用,不需要密碼學等級)
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

pub fn seed() -> u64 {
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9E37_79B9);
    (t ^ (std::process::id() as u64).rotate_left(32)) | 1
}

/// 依 key 排序。`times` 只有時間排序才需要(由 collect_times 取得)。排序是穩定的。
pub fn sort_items(
    mut items: Vec<PathBuf>,
    titles: &HashMap<PathBuf, String>,
    key: SortKey,
    times: &HashMap<PathBuf, (Option<SystemTime>, Option<SystemTime>)>,
    seed: u64,
) -> Vec<PathBuf> {
    match key {
        SortKey::Name => items.sort_by_cached_key(|p| natural_key(&display_name(p, titles))),
        SortKey::Created | SortKey::Modified => {
            let pick = |p: &PathBuf| {
                let t = times.get(p).copied().unwrap_or((None, None));
                if key == SortKey::Created { t.0 } else { t.1 }
            };
            // 沒有時間的(網址、讀不到的檔案)排在最後,維持原本順序
            items.sort_by_key(|p| match pick(p) {
                Some(t) => (0u8, Some(t)),
                None => (1u8, None),
            });
        }
        SortKey::Random => {
            let mut rng = Rng(seed | 1);
            for i in (1..items.len()).rev() {
                let j = (rng.next() % (i as u64 + 1)) as usize;
                items.swap(i, j);
            }
        }
        SortKey::Reverse => items.reverse(),
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn name_is_natural_and_uses_titles() {
        let items = vec![p(r"C:\v\ep10.mp4"), p(r"C:\v\ep2.mp4"), p("https://www.youtube.com/watch?v=aaaaaaaaaaa"), p(r"C:\v\Ep1.mp4")];
        let mut titles = HashMap::new();
        titles.insert(p("https://www.youtube.com/watch?v=aaaaaaaaaaa"), "ep3 (YouTube)".to_string());
        let out = sort_items(items, &titles, SortKey::Name, &HashMap::new(), 1);
        let names: Vec<String> = out.iter().map(|x| display_name(x, &titles)).collect();
        assert_eq!(names, ["Ep1.mp4", "ep2.mp4", "ep3 (YouTube)", "ep10.mp4"]);
    }

    #[test]
    fn random_is_a_permutation_and_varies() {
        let items: Vec<PathBuf> = (0..50).map(|i| p(&format!(r"C:\v\{i}.mp4"))).collect();
        let a = sort_items(items.clone(), &HashMap::new(), SortKey::Random, &HashMap::new(), 12345);
        let b = sort_items(items.clone(), &HashMap::new(), SortKey::Random, &HashMap::new(), 67890);
        let mut sa = a.clone();
        sa.sort();
        let mut si = items.clone();
        si.sort();
        assert_eq!(sa, si); // 同一組項目,沒有遺失或重複
        assert_ne!(a, items); // 有打亂
        assert_ne!(a, b); // 不同種子不同結果
    }

    #[test]
    fn reverse() {
        let items = vec![p(r"C:\a"), p(r"C:\b"), p(r"C:\c")];
        assert_eq!(sort_items(items, &HashMap::new(), SortKey::Reverse, &HashMap::new(), 1), vec![p(r"C:\c"), p(r"C:\b"), p(r"C:\a")]);
    }

    #[test]
    fn modified_time_from_real_files_urls_last() {
        let dir = std::env::temp_dir().join(format!("sp-sort-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mut items = Vec::new();
        // 檔名順序 a,b,c;修改時間順序 c(最舊), a, b(最新)
        for (name, offset) in [("a.mp4", 100u64), ("b.mp4", 200), ("c.mp4", 0)] {
            let f = dir.join(name);
            let file = std::fs::File::create(&f).unwrap();
            file.set_modified(base + std::time::Duration::from_secs(offset)).unwrap();
            items.push(f);
        }
        items.insert(1, p("https://www.youtube.com/watch?v=aaaaaaaaaaa"));
        items.push(dir.join("missing.mp4")); // 不存在:沒有時間,排在最後
        let times = collect_times(&items);
        let out = sort_items(items, &HashMap::new(), SortKey::Modified, &times, 1);
        let names: Vec<String> = out.iter().map(|x| display_name(x, &HashMap::new())).collect();
        assert_eq!(names, ["c.mp4", "a.mp4", "b.mp4", "watch?v=aaaaaaaaaaa", "missing.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
