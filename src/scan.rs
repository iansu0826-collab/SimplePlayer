//! 背景掃描資料夾、建立播放清單。
//!
//! 重點是「網路磁碟上也要快」:
//! - 只列一次目錄,檔案類型直接用列目錄時附帶的資訊(Windows 的 FindNextFile、
//!   Linux 的 d_type),不再對每個檔案額外查詢(在 SMB 上每次查詢都是一次網路往返)。
//! - 先用副檔名過濾,不必要的檔案完全不碰。
//! - 自然排序的比較鍵每個檔案只算一次。
//! - 順便記下資料夾裡的字幕檔,讓播放網路檔案時不必再叫 mpv 重新掃描整個資料夾。

use crate::features::{is_sub, is_url_path};
use crate::{is_audio, is_media, is_video, natural_key};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// 字幕常放的子資料夾
pub const SUB_DIRS: &[&str] = &["sub", "subs", "subtitles", "字幕"];

pub struct ScanResult {
    pub gen: u64,
    pub list: Vec<PathBuf>,
    /// 單一檔案開啟時,清單中應該定位到的檔案
    pub focus: Option<PathBuf>,
    pub append: bool,
    /// 每個資料夾裡找到的字幕檔(含 sub/subs 等子資料夾)
    pub subs: HashMap<PathBuf, Vec<PathBuf>>,
    pub ms: f64,
}

fn is_dir_entry(e: &std::fs::DirEntry) -> bool {
    match e.file_type() {
        Ok(t) if t.is_symlink() => e.path().is_dir(), // 符號連結才需要額外查詢
        Ok(t) => t.is_dir(),
        Err(_) => false,
    }
}

fn is_file_entry(e: &std::fs::DirEntry) -> bool {
    match e.file_type() {
        Ok(t) if t.is_symlink() => e.path().is_file(),
        Ok(t) => t.is_file(),
        Err(_) => false,
    }
}

/// 列出資料夾中的影片(已自然排序)與字幕檔。只列一次目錄。
/// 沒有影片的資料夾改列音樂檔(音樂資料夾)。
pub fn list_dir(dir: &Path, subs: &mut HashMap<PathBuf, Vec<PathBuf>>) -> Vec<PathBuf> {
    list_dir_kind(dir, subs, None)
}

/// 同上;`audio`:Some(true) = 只列音樂、Some(false) = 只列影片、None = 有影片列影片,否則列音樂
pub fn list_dir_kind(dir: &Path, subs: &mut HashMap<PathBuf, Vec<PathBuf>>, audio: Option<bool>) -> Vec<PathBuf> {
    let mut videos = Vec::new();
    let mut audios = Vec::new();
    let mut found_subs = Vec::new();
    let mut sub_dirs = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if is_video(&p) {
                if is_file_entry(&e) {
                    videos.push(p);
                }
            } else if is_audio(&p) {
                if is_file_entry(&e) {
                    audios.push(p);
                }
            } else if is_sub(&p) {
                if is_file_entry(&e) {
                    found_subs.push(p);
                }
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| SUB_DIRS.iter().any(|d| d.eq_ignore_ascii_case(n)))
                .unwrap_or(false)
                && is_dir_entry(&e)
            {
                sub_dirs.push(p);
            }
        }
    }
    // 字幕子資料夾通常很小,只有真的存在時才列
    for sd in sub_dirs {
        if let Ok(rd) = std::fs::read_dir(&sd) {
            for e in rd.flatten() {
                let p = e.path();
                if is_sub(&p) && is_file_entry(&e) {
                    found_subs.push(p);
                }
            }
        }
    }
    subs.insert(dir.to_path_buf(), found_subs);
    let mut list = match audio {
        Some(true) => audios,
        Some(false) => videos,
        None if videos.is_empty() => audios,
        None => videos,
    };
    sort_natural(&mut list);
    list
}

pub fn sort_natural(v: &mut [PathBuf]) {
    v.sort_by_cached_key(|p| natural_key(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
}

/// 依輸入路徑建立播放清單:
/// - 一個檔案 → 該資料夾的所有影片(focus = 該檔案)
/// - 一個資料夾 → 資料夾內的影片
/// - 多個項目 → 只用這些項目(資料夾會展開),不另外加入同資料夾的其他檔案
pub fn build(inputs: &[PathBuf], subs: &mut HashMap<PathBuf, Vec<PathBuf>>) -> (Vec<PathBuf>, Option<PathBuf>) {
    if inputs.len() == 1 {
        let p = &inputs[0];
        if is_url_path(p) {
            return (vec![p.clone()], Some(p.clone()));
        }
        // 有影片副檔名就當成檔案,不必先查詢(省一次網路往返)
        if is_media(p) || p.is_file() {
            // 開音樂檔 → 同資料夾的音樂;開影片 → 同資料夾的影片
            let kind = if is_audio(p) { Some(true) } else if is_video(p) { Some(false) } else { None };
            let mut list = p.parent().map(|d| list_dir_kind(d, subs, kind)).unwrap_or_default();
            if !list.iter().any(|x| x == p) {
                if !p.is_file() {
                    // 例如名稱是 xxx.mp4 的資料夾
                    return if p.is_dir() { (list_dir(p, subs), None) } else { (list, None) };
                }
                list.push(p.clone());
            }
            return (list, Some(p.clone()));
        }
        if p.is_dir() {
            return (list_dir(p, subs), None);
        }
        return (Vec::new(), None);
    }
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    for p in inputs {
        if is_url_path(p) || is_media(p) {
            if seen.insert(p.clone()) {
                list.push(p.clone());
            }
        } else if p.is_dir() {
            for v in list_dir(p, subs) {
                if seen.insert(v.clone()) {
                    list.push(v);
                }
            }
        } else if p.is_file() && seen.insert(p.clone()) {
            list.push(p.clone());
        }
    }
    (list, None)
}

pub fn spawn(
    gen: u64,
    inputs: Vec<PathBuf>,
    append: bool,
    tx: Sender<ScanResult>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    std::thread::Builder::new()
        .name("scan".into())
        .spawn(move || {
            let t0 = std::time::Instant::now();
            let mut subs = HashMap::new();
            let (list, focus) = build(&inputs, &mut subs);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let _ = tx.send(ScanResult { gen, list, focus, append, subs, ms });
            wake();
        })
        .ok();
}

/// 從快取的字幕清單找出和影片配對的字幕(檔名以影片主檔名開頭,不分大小寫)。
pub fn matching_subs(video: &Path, subs: &HashMap<PathBuf, Vec<PathBuf>>) -> Vec<PathBuf> {
    let Some(dir) = video.parent() else { return Vec::new() };
    let Some(stem) = video.file_stem().map(|s| s.to_string_lossy().to_lowercase()) else { return Vec::new() };
    subs.get(dir)
        .map(|v| {
            v.iter()
                .filter(|s| {
                    s.file_name()
                        .map(|n| {
                            let n = n.to_string_lossy().to_lowercase();
                            n.strip_prefix(&stem)
                                .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_alphanumeric()))
                        })
                        .unwrap_or(false)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 測試用暫存資料夾(結束時刪除)
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let d = std::env::temp_dir().join(format!("sp-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn touch(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            p
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(v: &[PathBuf]) -> Vec<String> {
        v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn natural_order() {
        let mut v: Vec<PathBuf> = ["ep10.mp4", "ep2.mp4", "EP1.mp4", "ep2b.mp4", "a.mp4", "第3集.mkv", "第12集.mkv"]
            .iter()
            .map(PathBuf::from)
            .collect();
        sort_natural(&mut v);
        assert_eq!(names(&v), ["a.mp4", "EP1.mp4", "ep2.mp4", "ep2b.mp4", "ep10.mp4", "第3集.mkv", "第12集.mkv"]);
    }

    #[test]
    fn list_dir_finds_videos_and_subs() {
        let t = TempDir::new("list");
        t.touch("b 10.mkv");
        t.touch("b 2.MP4");
        t.touch("notes.txt");
        t.touch("b 2.srt");
        t.touch("Subs/b 10.ass");
        t.touch("字幕/b 2.zh.srt");
        t.touch("other/b 2.srt"); // 不是字幕資料夾
        let mut subs = HashMap::new();
        let v = list_dir(&t.0, &mut subs);
        assert_eq!(names(&v), ["b 2.MP4", "b 10.mkv"]);
        let found = &subs[&t.0];
        assert_eq!(found.len(), 3);
        let m = matching_subs(&t.0.join("b 2.MP4"), &subs);
        assert_eq!(m.len(), 2);
        let m = matching_subs(&t.0.join("b 10.mkv"), &subs);
        assert_eq!(names(&m), ["b 10.ass"]);
    }

    #[test]
    fn matching_subs_checks_stem_boundary() {
        let t = TempDir::new("sub-boundary");
        t.touch("ep1.mp4");
        t.touch("ep1.srt");
        t.touch("ep1.zh.srt");
        t.touch("ep10.srt");
        let mut subs = HashMap::new();
        list_dir(&t.0, &mut subs);
        let mut m = names(&matching_subs(&t.0.join("ep1.mp4"), &subs));
        m.sort();
        assert_eq!(m, ["ep1.srt", "ep1.zh.srt"]);
    }

    #[test]
    fn build_single_file_uses_folder() {
        let t = TempDir::new("single");
        t.touch("1.mp4");
        let two = t.touch("2.mp4");
        t.touch("3.mp4");
        let mut subs = HashMap::new();
        let (list, focus) = build(std::slice::from_ref(&two), &mut subs);
        assert_eq!(names(&list), ["1.mp4", "2.mp4", "3.mp4"]);
        assert_eq!(focus, Some(two));
    }

    #[test]
    fn build_multiple_inputs_only_uses_selection() {
        let t = TempDir::new("multi");
        let a = t.touch("a.mp4");
        t.touch("b.mp4");
        let c = t.touch("c.mp4");
        t.touch("d/1.mkv");
        let mut subs = HashMap::new();
        let (list, focus) = build(&[c.clone(), a.clone(), c.clone(), t.0.join("d")], &mut subs);
        assert_eq!(names(&list), ["c.mp4", "a.mp4", "1.mkv"]);
        assert_eq!(focus, None);
    }

    #[test]
    fn build_folder_and_url() {
        let t = TempDir::new("folder");
        t.touch("x.webm");
        let mut subs = HashMap::new();
        assert_eq!(names(&build(std::slice::from_ref(&t.0), &mut subs).0), ["x.webm"]);
        let url = PathBuf::from("https://www.youtube.com/watch?v=abc");
        assert_eq!(build(std::slice::from_ref(&url), &mut subs), (vec![url.clone()], Some(url)));
        assert!(build(&[t.0.join("missing")], &mut subs).0.is_empty());
    }
}
