//! 播放器更新的檔案部分:檢查並解開壓縮檔、決定要換哪些檔案、替換、還原。
//!
//! 所有暫存都在播放器資料夾裡的 `.sp-update`(同一個磁碟區,才能用改名替換):
//! - `new\`   解開的新版(路徑和安裝後相同)
//! - `old\`   換下來的舊檔(新版確定能正常執行之前都留著)
//! - `trash\` 替換過程中挪開、之後要刪的檔案
//! - `journal.json` 進度;`lock` 執行中的程式獨占開啟,結束(包括當掉)時系統自動放開
//!
//! 替換的順序是「先寫日誌 → 一個一個檔案替換(執行檔最後)→ 記成已替換 → 啟動新版」。
//! 新版啟動後正常執行幾秒才記成完成並刪除舊檔。任何時候中斷(出錯、當掉、斷電),下次啟動都會依日誌
//! 把舊檔換回來(`on_start`)。只動日誌裡列出的檔案,資料夾裡其他檔案一概不碰。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub const WORK: &str = ".sp-update";
/// 壓縮檔裡唯一的最上層資料夾
const TOP: &str = "SimplePlayer";
pub const EXE: &str = "SimplePlayer.exe";
pub const MPV: &str = "libmpv-2.dll";
const YTDLP: &str = "yt-dlp";
/// 發行檔裡已知的項目:可以替換資料夾裡的同名檔案。
/// 不在這裡的名稱(以後的版本新增的檔案)只有資料夾裡沒有同名項目時才會加入,不會蓋掉使用者自己的檔案。
const OURS: [&str; 11] =
    [EXE, MPV, "libmpv-source.txt", "libEGL.dll", "libGLESv2.dll", "deno.exe", YTDLP, "browser-extension", "README.md", "LICENSE.txt", "THIRD_PARTY_NOTICES.md"];

const MAX_FILES: usize = 5_000;
const MAX_TOTAL: u64 = 1_500 * 1024 * 1024;

// ---------------------------------------------------------------- 壓縮檔 --

/// 路徑的一段是不是安全的 Windows 檔名
fn safe_component(c: &str) -> bool {
    let stem = c.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4 && stem.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c)));
    !c.is_empty()
        && c.len() <= 200
        && !c.ends_with(['.', ' ']) // 也擋掉 . 與 ..
        && !c.contains(|ch: char| ch.is_control() || "<>:\"|?*/\\".contains(ch))
        && !device
}

/// 壓縮檔裡的名稱 → 相對於播放器資料夾的路徑(用 / 分隔)。最上層資料夾本身是空字串;不合規則是 None。
pub fn entry_path(name: &str) -> Option<String> {
    let name = name.strip_suffix(['/', '\\']).unwrap_or(name);
    let mut parts = name.split(['/', '\\']);
    if parts.next() != Some(TOP) {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    (rest.iter().all(|c| safe_component(c)) && name.len() <= 400).then(|| rest.join("/"))
}

fn top_name(rel: &str) -> &str {
    rel.split('/').next().unwrap_or("")
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    Cancelled,
    /// 播放器資料夾不能寫入
    NotWritable,
    Other(String),
}

fn io_fail(e: io::Error) -> Fail {
    match e.kind() {
        io::ErrorKind::PermissionDenied => Fail::NotWritable,
        _ => Fail::Other(tf!("無法寫入播放器資料夾:{e}", "Can't write to the player folder: {e}")),
    }
}

fn bad_archive(why: &str) -> Fail {
    crate::dbg_t(&format!("appupdate: archive rejected: {why}"));
    Fail::Other(tf!("更新檔的內容不正確,已放棄({why})", "The update file is not valid, abandoned ({why})"))
}

/// 解開到 `new`,傳回檔案清單(相對路徑)。先檢查全部的名稱與大小,都合規則才寫出任何檔案。
/// `exe`:目前執行檔的檔名(使用者可能改過名稱,新版要沿用,檔案關聯與瀏覽器擴充功能的登錄才有效)
pub fn extract(zip: impl Read + Seek, new: &Path, install: &Path, exe: &str, cancel: &AtomicBool) -> Result<Vec<String>, Fail> {
    let mut ar = zip::ZipArchive::new(zip).map_err(|e| bad_archive(&e.to_string()))?;
    if ar.len() > MAX_FILES {
        return Err(bad_archive("too many files"));
    }
    let (mut list, mut seen, mut total) = (Vec::new(), HashSet::new(), 0u64);
    for i in 0..ar.len() {
        let f = ar.by_index_raw(i).map_err(|e| bad_archive(&e.to_string()))?;
        let name = f.name().map_err(|e| bad_archive(&e.to_string()))?;
        let Some(mut rel) = entry_path(&name) else { return Err(bad_archive(&format!("path {name:?}"))) };
        if f.is_symlink() || f.unix_mode().is_some_and(|m| !matches!(m & 0o170000, 0 | 0o040000 | 0o100000)) || f.encrypted() {
            return Err(bad_archive(&format!("entry type {rel}")));
        }
        if f.is_dir() || rel.is_empty() {
            if f.size() > 0 {
                return Err(bad_archive("folder with data"));
            }
            continue;
        }
        let top = top_name(&rel).to_string();
        if !OURS.contains(&top.as_str()) && (top.eq_ignore_ascii_case(WORK) || install.join(&top).symlink_metadata().is_ok()) {
            return Err(bad_archive(&format!("unexpected name {top}")));
        }
        if rel == EXE {
            rel = exe.to_string();
        }
        total = total.saturating_add(f.size());
        if !seen.insert(rel.to_lowercase()) || total > MAX_TOTAL {
            return Err(bad_archive("duplicate name or too large"));
        }
        list.push((i, rel));
    }
    for need in [exe, MPV] {
        if !list.iter().any(|(_, r)| r == need) {
            return Err(bad_archive(&format!("{need} missing")));
        }
    }
    let mut buf = vec![0u8; 1 << 16];
    for (i, rel) in &list {
        let f = ar.by_index(*i).map_err(|e| bad_archive(&e.to_string()))?;
        let (size, mut got) = (f.size(), 0u64);
        let mut rd = f.take(size + 1); // 實際內容不能比宣告的多
        let out = new.join(rel);
        out.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(io_fail)?;
        let mut w = File::create_new(&out).map_err(io_fail)?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Fail::Cancelled);
            }
            let n = rd.read(&mut buf).map_err(|e| bad_archive(&e.to_string()))?; // 讀到結尾時會核對 CRC
            if n == 0 {
                break;
            }
            got += n as u64;
            w.write_all(&buf[..n]).map_err(io_fail)?;
        }
        if got != size {
            return Err(bad_archive(&format!("size of {rel}")));
        }
        w.sync_all().map_err(io_fail)?; // 斷電時不能留下「名稱已換、內容還沒寫入」的檔案
    }
    Ok(list.into_iter().map(|(_, r)| r).collect())
}

// ------------------------------------------------------------- 版本與規劃 --

/// 執行檔 / DLL 的版本資訊
#[derive(Default, Debug)]
pub struct PeVersion {
    /// VS_FIXEDFILEINFO 的檔案版本
    pub fixed: [u16; 4],
    pub product: String,
    pub product_version: String,
}

#[cfg(windows)]
pub fn pe_version(p: &Path) -> Option<PeVersion> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let mut head = [0u8; 64];
    let mut f = File::open(p).ok()?;
    f.read_exact(&mut head).ok()?;
    let mut sig = [0u8; 4];
    f.seek(io::SeekFrom::Start(u32::from_le_bytes(head[60..64].try_into().ok()?).into())).ok()?;
    f.read_exact(&mut sig).ok()?;
    if &head[..2] != b"MZ" || &sig != b"PE\0\0" {
        return None;
    }
    let path: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let n = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if n == 0 || n > 1 << 20 {
            return None;
        }
        let mut data = vec![0u32; (n as usize).div_ceil(4)];
        if GetFileVersionInfoW(path.as_ptr(), 0, n, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        // 傳回指向 data 內部的指標與長度
        let query = |key: &str| -> Option<(*const core::ffi::c_void, u32)> {
            let k: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
            (VerQueryValueW(data.as_ptr().cast(), k.as_ptr(), &mut ptr, &mut len) != 0 && !ptr.is_null() && len > 0).then_some((ptr.cast_const(), len))
        };
        let (fx, len) = query("\\")?;
        if (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let fx = std::ptr::read_unaligned(fx as *const VS_FIXEDFILEINFO);
        let lang = query("\\VarFileInfo\\Translation").filter(|(_, l)| *l >= 4).map(|(t, _)| std::ptr::read_unaligned(t as *const [u16; 2]));
        let text = |name: &str| -> String {
            let Some([l, c]) = lang else { return String::new() };
            query(&format!("\\StringFileInfo\\{l:04x}{c:04x}\\{name}"))
                .map(|(s, n)| String::from_utf16_lossy(std::slice::from_raw_parts(s as *const u16, n as usize)).trim_end_matches('\0').to_string())
                .unwrap_or_default()
        };
        Some(PeVersion {
            fixed: [(fx.dwFileVersionMS >> 16) as u16, fx.dwFileVersionMS as u16, (fx.dwFileVersionLS >> 16) as u16, fx.dwFileVersionLS as u16],
            product: text("ProductName"),
            product_version: text("ProductVersion"),
        })
    }
}
#[cfg(not(windows))]
pub fn pe_version(_p: &Path) -> Option<PeVersion> {
    None
}

/// 「v0.42.0-38-gbcde6b93c」→ [0, 42, 0, 38](最後是這個版本之後的提交數)
pub fn mpv_build(v: &str) -> Option<[u32; 4]> {
    let mut parts = v.trim().strip_prefix('v')?.split('-');
    let mut nums = parts.next()?.split('.').map(|n| n.parse::<u32>().ok());
    let v = [nums.next()??, nums.next()??, nums.next()??];
    let commits = match parts.next() {
        Some(n) => n.parse().ok()?,
        None => 0,
    };
    Some([v[0], v[1], v[2], commits])
}

/// 要不要保留使用者目前的元件:目前的不比新版附的舊就保留;看不出版本時也保留(不拿舊的蓋掉不確定的)。
fn keep_component<T: PartialOrd>(installed: Option<T>, shipped: Option<T>) -> bool {
    match (installed, shipped) {
        (Some(i), Some(s)) => i >= s,
        _ => true,
    }
}

/// 可以在程式內更新的元件(libmpv、yt-dlp)中,這次不要換的
pub fn kept_components(install: &Path, new: &Path) -> HashSet<&'static str> {
    let mut keep = HashSet::new();
    let mpv = |d: &Path| pe_version(&d.join(MPV)).and_then(|v| mpv_build(&v.product_version));
    let pending = install.join("libmpv-2.dll.new").exists(); // 使用者下載好、下次啟動就會換上的版本
    if pending || (install.join(MPV).exists() && keep_component(mpv(install), mpv(new))) {
        keep.insert(MPV);
        keep.insert("libmpv-source.txt");
    }
    // 資料夾版,或以前的單一執行檔版
    let yt = |d: &Path| [d.join(YTDLP).join("yt-dlp.exe"), d.join("yt-dlp.exe")].into_iter().find(|p| p.exists());
    if let Some(cur) = yt(install) {
        if keep_component(pe_version(&cur).map(|v| v.fixed), yt(new).and_then(|p| pe_version(&p)).map(|v| v.fixed)) {
            keep.insert(YTDLP);
        }
    }
    keep
}

fn file_hash(p: &Path) -> io::Result<[u8; 32]> {
    let mut h = Sha256::new();
    let (mut f, mut buf) = (File::open(p)?, vec![0u8; 1 << 16]);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(h.finalize().into()),
            n => h.update(&buf[..n]),
        }
    }
}

fn same_content(a: &Path, b: &Path) -> bool {
    let len = |p: &Path| p.metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
    len(a).is_some() && len(a) == len(b) && matches!((file_hash(a), file_hash(b)), (Ok(x), Ok(y)) if x == y)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Item {
    pub rel: String,
    /// 替換前資料夾裡有沒有這個檔案
    pub had_old: bool,
}

/// 要替換的檔案:略過保留的元件與內容相同的檔案;執行檔排最後
pub fn plan(install: &Path, new: &Path, files: &[String], keep: &HashSet<&str>, exe: &str) -> Vec<Item> {
    let mut v: Vec<Item> = files
        .iter()
        .filter(|r| !keep.contains(top_name(r)))
        .map(|r| (r, install.join(r)))
        .filter(|(r, dst)| r.as_str() == exe || !same_content(&new.join(r), dst))
        .map(|(r, dst)| Item { rel: r.clone(), had_old: dst.symlink_metadata().is_ok() })
        .collect();
    v.sort_by_key(|i| i.rel == exe);
    v
}

// ------------------------------------------------------------------ 日誌 --

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// 正在替換(或正在還原):啟動時看到就還原
    Swapping,
    /// 換好了,等新版證明能正常執行
    Swapped,
    /// 新版沒有正常執行,已經還原,還沒告訴使用者
    RolledBack,
    /// 完成,只剩清除
    Done,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Journal {
    pub state: State,
    pub to: String,
    /// 新版試著啟動過幾次
    pub tries: u32,
    pub files: Vec<Item>,
}

fn journal_path(work: &Path) -> PathBuf {
    work.join("journal.json")
}

fn write_journal(work: &Path, j: &Journal) -> io::Result<()> {
    let tmp = work.join("journal.tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(j)?)?;
    f.sync_all()?;
    drop(f);
    rename(&tmp, &journal_path(work))
}

fn read_journal(work: &Path) -> Option<Journal> {
    let mut s = String::new();
    File::open(journal_path(work)).ok()?.take(8 << 20).read_to_string(&mut s).ok()?;
    let j: Journal = serde_json::from_str(&s).ok()?;
    j.files.iter().all(|i| i.rel.split('/').all(safe_component)).then_some(j)
}

/// `.sp-update\lock`:獨占開啟,同一時間只有一個程式更新、試用新版或清除
pub struct Lock {
    _file: File,
}

impl Lock {
    pub fn take(work: &Path) -> io::Result<Self> {
        let mut o = File::options();
        o.create(true).write(true).truncate(false);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
        o.open(work.join("lock")).map(|_file| Self { _file })
    }
}

// ------------------------------------------------------------ 替換與還原 --

#[cfg(test)]
thread_local! {
    /// 測試用:(再做幾次檔案操作後開始失敗, 失敗幾次)。失敗次數很多 = 模擬當掉 / 斷電(之後什麼都不能做)
    static FAIL: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((u32::MAX, 0)) };
}

/// 測試時可以指定第幾次檔案操作開始失敗
fn injected() -> io::Result<()> {
    #[cfg(test)]
    {
        let (after, times) = FAIL.get();
        if after > 0 {
            FAIL.set((after.saturating_sub(u32::from(after != u32::MAX)), times));
        } else if times > 0 {
            FAIL.set((0, times - 1));
            return Err(io::Error::other("injected"));
        }
    }
    Ok(())
}

fn rename(a: &Path, b: &Path) -> io::Result<()> {
    injected()?;
    std::fs::rename(a, b)
}

fn link(a: &Path, b: &Path) -> io::Result<()> {
    injected()?;
    std::fs::hard_link(a, b)
}

fn exists(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

fn trash(work: &Path) -> io::Result<PathBuf> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = work.join("trash");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))))
}

/// 把 src 移到 dst;dst 原本的檔案留在 backup。
///
/// 執行中的 exe 與載入中的 DLL 不能覆蓋,但多一個硬連結之後就可以直接用改名取代它的名稱(NTFS 實測),
/// 過程中 dst 這個名稱一直存在,斷電也不會只剩「沒有執行檔」的資料夾。
/// 不支援時(exFAT、舊版 Windows)改成先挪開舊檔、再移入新檔。
fn move_in(work: &Path, src: &Path, dst: &Path, backup: &Path) -> io::Result<()> {
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d)?;
    }
    if !exists(dst) {
        return rename(src, dst);
    }
    if let Some(d) = backup.parent() {
        std::fs::create_dir_all(d)?;
    }
    let linked = link(dst, backup).is_ok();
    if linked && rename(src, dst).is_ok() {
        return Ok(());
    }
    let aside = if linked { trash(work)? } else { backup.to_path_buf() };
    rename(dst, &aside)?;
    rename(src, dst).inspect_err(|_| {
        let _ = rename(&aside, dst);
    })
}

/// 把舊檔全部換回來。可以重複執行(上次還原到一半中斷時接著做);判斷依據是檔案實際的位置,不是記錄的進度。
fn restore(install: &Path, work: &Path, files: &[Item]) -> io::Result<()> {
    let mut res = Ok(());
    for it in files.iter().rev() {
        let (new, old, dst) = (work.join("new").join(&it.rel), work.join("old").join(&it.rel), install.join(&it.rel));
        let r = if exists(&new) {
            // 這個檔案還沒換上;舊檔可能已經挪開
            if !exists(&dst) && exists(&old) {
                rename(&old, &dst)
            } else {
                Ok(())
            }
        } else if it.had_old {
            // 舊檔不在 old = 已經還原過了
            if exists(&old) {
                trash(work).and_then(|t| move_in(work, &old, &dst, &t))
            } else {
                Ok(())
            }
        } else if exists(&dst) {
            trash(work).and_then(|t| rename(&dst, &t))
        } else {
            Ok(())
        };
        if let Err(e) = r {
            crate::dbg_t(&format!("appupdate: can't restore {}: {e}", it.rel));
            res = Err(e);
        }
    }
    res
}

/// 還原並記錄;`notify`:下次啟動時告訴使用者
fn roll_back(install: &Path, work: &Path, j: &mut Journal, notify: bool) -> io::Result<()> {
    j.state = State::Swapping;
    write_journal(work, j)?;
    restore(install, work, &j.files)?;
    j.state = if notify { State::RolledBack } else { State::Done };
    write_journal(work, j)
}

/// 替換全部的檔案。失敗時換回原樣(連還原都失敗時日誌留著,下次啟動再還原)。
pub fn apply(install: &Path, work: &Path, j: &mut Journal) -> io::Result<()> {
    j.state = State::Swapping;
    write_journal(work, j)?;
    let go = |j: &mut Journal| {
        for it in &j.files {
            move_in(work, &work.join("new").join(&it.rel), &install.join(&it.rel), &work.join("old").join(&it.rel))
                .inspect_err(|e| crate::dbg_t(&format!("appupdate: can't replace {}: {e}", it.rel)))?;
        }
        j.state = State::Swapped;
        write_journal(work, j)
    };
    go(j).inspect_err(|_| {
        let _ = roll_back(install, work, j, false);
    })
}

/// 換好之後新版啟動不了:還原
pub fn undo(install: &Path, work: &Path, j: &mut Journal) -> io::Result<()> {
    roll_back(install, work, j, false)
}

/// 清除 `.sp-update`。日誌最後才刪,中斷時下次啟動會繼續。還有刪不掉的檔案時把鎖還給呼叫端。
pub fn clean(work: &Path, lock: Lock) -> Option<Lock> {
    let mut ok = true;
    for e in std::fs::read_dir(work).into_iter().flatten().flatten() {
        let (name, p) = (e.file_name(), e.path());
        if name == "lock" || name == "journal.json" {
            continue;
        }
        // 不跟隨連結:remove_dir_all 遇到連結只刪連結本身
        let r = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        ok &= r.is_ok();
    }
    if !ok {
        return Some(lock);
    }
    let _ = std::fs::remove_file(journal_path(work));
    drop(lock);
    let _ = std::fs::remove_file(work.join("lock"));
    let _ = std::fs::remove_dir(work);
    None
}

/// 在背景清除,不拖慢啟動。上一個程式可能還沒完全結束(執行檔刪不掉):再試幾次,都不行就等下次啟動。
fn clean_later(work: PathBuf, mut lock: Lock) {
    let run = move || {
        for _ in 0..10 {
            match clean(&work, lock) {
                None => return crate::dbg_t("appupdate: cleaned up"),
                Some(l) => lock = l,
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    };
    if cfg!(test) {
        run();
    } else {
        let _ = std::thread::Builder::new().name("app-update-clean".into()).spawn(run);
    }
}

// ------------------------------------------------------------------ 啟動 --

/// 這個程式正在試用剛換上的新版(還沒確定能正常執行)
struct Trial {
    install: PathBuf,
    journal: Journal,
    lock: Lock,
}

static TRIAL: Mutex<Option<Trial>> = Mutex::new(None);
/// 上次更新沒有成功、已經還原:那個新版的版本
static FAILED: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, PartialEq)]
enum Start {
    Normal,
    /// 還原時換掉了執行檔:目前執行的是新版,要改啟動舊版
    Relaunch,
}

fn start_in(install: &Path) -> Start {
    let work = install.join(WORK);
    if !work.is_dir() {
        return Start::Normal;
    }
    // 鎖不到:另一個視窗正在更新或試用新版
    let Ok(lock) = Lock::take(&work) else { return Start::Normal };
    let Some(mut j) = read_journal(&work) else {
        // 下載到一半就關閉;日誌存在卻讀不出來時不刪,裡面可能有還沒換回來的舊檔
        if !journal_path(&work).exists() {
            clean_later(work, lock);
        }
        return Start::Normal;
    };
    crate::dbg_t(&format!("appupdate: journal {:?} tries={} to={}", j.state, j.tries, j.to));
    match j.state {
        State::Swapped if j.tries == 0 => {
            j.tries = 1;
            if write_journal(&work, &j).is_ok() {
                *TRIAL.lock().unwrap() = Some(Trial { install: install.to_path_buf(), journal: j, lock });
            }
            Start::Normal
        }
        State::Swapped | State::Swapping => {
            // 執行檔已經換成新版了嗎(執行檔排在清單最後)
            let exe_swapped = j.files.last().is_some_and(|i| !exists(&work.join("new").join(&i.rel)) && exists(&work.join("old").join(&i.rel)));
            if let Err(e) = roll_back(install, &work, &mut j, true) {
                crate::dbg_t(&format!("appupdate: rollback incomplete: {e}"));
                return Start::Normal;
            }
            crate::dbg_t("appupdate: rolled back to the previous version");
            if exe_swapped {
                Start::Relaunch
            } else {
                notice(&work, j, lock);
                Start::Normal
            }
        }
        State::RolledBack => {
            notice(&work, j, lock);
            Start::Normal
        }
        State::Done => {
            clean_later(work, lock);
            Start::Normal
        }
    }
}

fn notice(work: &Path, mut j: Journal, lock: Lock) {
    *FAILED.lock().unwrap() = Some(j.to.clone());
    j.state = State::Done;
    let _ = write_journal(work, &j);
    clean_later(work.to_path_buf(), lock);
}

fn relaunch() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe).args(std::env::args_os().skip(1)).spawn().is_ok()
}

pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// 程式啟動時、載入任何 DLL 之前呼叫:處理上次更新留下的狀態。傳回 true = 已改為啟動舊版,本程式應該結束。
pub fn on_start() -> bool {
    install_dir().is_some_and(|d| start_in(&d) == Start::Relaunch) && relaunch()
}

/// 新版已經正常執行:刪除舊檔。傳回新版的版本;不是剛更新完時是 None。
pub fn confirm() -> Option<String> {
    let mut t = TRIAL.lock().unwrap().take()?;
    let work = t.install.join(WORK);
    t.journal.state = State::Done;
    if let Err(e) = write_journal(&work, &t.journal) {
        crate::dbg_t(&format!("appupdate: can't confirm: {e}"));
    }
    crate::dbg_t(&format!("appupdate: {} is running, removing the old files", t.journal.to));
    clean_later(work, t.lock);
    Some(t.journal.to)
}

/// 新版啟動失敗(無法載入 libmpv、無法建立視窗):還原並啟動舊版。不是在試用新版時傳回 false。
pub fn trial_failed() -> bool {
    let Some(mut t) = TRIAL.lock().unwrap().take() else { return false };
    let ok = roll_back(&t.install, &t.install.join(WORK), &mut t.journal, true).is_ok();
    drop(t);
    ok && relaunch()
}

pub fn take_failed() -> Option<String> {
    FAILED.lock().unwrap().take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn archive_paths() {
        let ok = |s: &str| entry_path(s);
        assert_eq!(ok("SimplePlayer/SimplePlayer.exe").as_deref(), Some("SimplePlayer.exe"));
        assert_eq!(ok(r"SimplePlayer\yt-dlp\_internal\a.pyd").as_deref(), Some("yt-dlp/_internal/a.pyd"));
        assert_eq!(ok("SimplePlayer/yt-dlp/_internal/Cryptodome/").as_deref(), Some("yt-dlp/_internal/Cryptodome"));
        assert_eq!(ok("SimplePlayer/").as_deref(), Some(""));
        for bad in [
            "", "/", "evil.exe", "/SimplePlayer/a", "SimplePlayer//a", "SimplePlayer/../a", r"SimplePlayer\..\..\a", "../SimplePlayer/a", "SimplePlayer/./a", "C:/SimplePlayer/a",
            r"C:\Windows\a", "SimplePlayer/C:/a", "SimplePlayer/a:stream", r"\\server\share\a", "SimplePlayer/a.", "SimplePlayer/a ", "SimplePlayer/NUL", "SimplePlayer/com1.txt",
            "SimplePlayer/a\0b", "SimplePlayer/a\nb", "SimplePlayer/a*", "simpleplayer/a", "Other/a",
        ] {
            assert_eq!(ok(bad), None, "{bad:?}");
        }
        assert_eq!(ok(&format!("SimplePlayer/{}", "a".repeat(300))), None);
        assert!(ok("SimplePlayer/company.txt").is_some());
    }

    #[test]
    fn component_versions() {
        assert_eq!(mpv_build("v0.42.0-38-gbcde6b93c"), Some([0, 42, 0, 38]));
        assert_eq!(mpv_build("v0.43.0"), Some([0, 43, 0, 0]));
        assert!(mpv_build("v0.43.0") > mpv_build("v0.42.0-900-gabcdef012"));
        for bad in ["", "0.42.0", "v0.42", "v0.42.0-dirty", "vx.y.z"] {
            assert_eq!(mpv_build(bad), None, "{bad}");
        }
        assert!(keep_component(Some([2026, 11, 2, 0]), Some([2026, 10, 26, 0])));
        assert!(keep_component(Some(1), Some(1)));
        assert!(!keep_component(Some([2026, 9, 30, 0]), Some([2026, 10, 26, 0])));
        assert!(keep_component(None, Some(1)));
        assert!(keep_component(Some(1), None));
    }

    fn temp(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("sp-swap-{}-{name}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    /// 資料夾內容(不含 .sp-update)
    fn tree(root: &Path) -> BTreeMap<String, String> {
        fn walk(d: &Path, root: &Path, m: &mut BTreeMap<String, String>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if e.file_name() == WORK {
                } else if p.is_dir() {
                    walk(&p, root, m);
                } else {
                    m.insert(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read_to_string(&p).unwrap());
                }
            }
        }
        let mut m = BTreeMap::new();
        walk(root, root, &mut m);
        m
    }

    struct Case {
        dir: PathBuf,
        work: PathBuf,
        before: BTreeMap<String, String>,
        after: BTreeMap<String, String>,
        j: Journal,
    }

    /// 舊版 + 使用者自己的檔案,和準備好的新版
    fn case(name: &str) -> Case {
        let dir = temp(name);
        let work = dir.join(WORK);
        for (p, s) in [(EXE, "old exe"), (MPV, "old mpv"), ("deno.exe", "same"), ("yt-dlp/yt-dlp.exe", "old yt"), ("yt-dlp/mine.txt", "user"), ("notes.txt", "user")] {
            put(&dir.join(p), s);
        }
        let files = [EXE, MPV, "deno.exe", "yt-dlp/yt-dlp.exe", "yt-dlp/_internal/new.pyd", "extra.dll"].map(String::from);
        for f in &files {
            put(&work.join("new").join(f), if f == "deno.exe" { "same" } else { "new" });
        }
        let items = plan(&dir, &work.join("new"), &files, &HashSet::new(), EXE);
        assert_eq!(items.last(), Some(&Item { rel: EXE.into(), had_old: true }));
        assert_eq!(items.len(), 5); // deno.exe 相同,不換
        let before = tree(&dir);
        let mut after = before.clone();
        for i in &items {
            after.insert(i.rel.clone(), "new".into());
        }
        Case { dir, work, before, after, j: Journal { state: State::Swapping, to: "9.9.9".into(), tries: 0, files: items } }
    }

    #[test]
    fn kept_components_are_not_planned() {
        let c = case("keep");
        let files = [EXE, MPV, "yt-dlp/yt-dlp.exe", "yt-dlp/_internal/new.pyd"].map(String::from);
        let v = plan(&c.dir, &c.work.join("new"), &files, &HashSet::from([MPV, YTDLP]), EXE);
        assert_eq!(v, [Item { rel: EXE.into(), had_old: true }]);
        // 沒有版本資訊的檔案(測試檔)= 看不出版本,保留
        assert_eq!(kept_components(&c.dir, &c.work.join("new")), HashSet::from([MPV, "libmpv-source.txt", YTDLP]));
        // 缺少的元件要裝上
        std::fs::remove_file(c.dir.join(MPV)).unwrap();
        std::fs::remove_dir_all(c.dir.join(YTDLP)).unwrap();
        assert!(kept_components(&c.dir, &c.work.join("new")).is_empty());
        // 使用者下載好、還沒換上的 libmpv
        put(&c.dir.join("libmpv-2.dll.new"), "x");
        assert!(kept_components(&c.dir, &c.work.join("new")).contains(MPV));
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn swap_and_confirm_cleanup() {
        let mut c = case("ok");
        apply(&c.dir, &c.work, &mut c.j).unwrap();
        assert_eq!(tree(&c.dir), c.after);
        assert_eq!(read_journal(&c.work).unwrap().state, State::Swapped);
        c.j.state = State::Done;
        write_journal(&c.work, &c.j).unwrap();
        assert_eq!(start_in(&c.dir), Start::Normal);
        assert!(!c.work.exists());
        assert_eq!(tree(&c.dir), c.after);
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn second_unconfirmed_start_rolls_back() {
        let mut c = case("unconfirmed");
        apply(&c.dir, &c.work, &mut c.j).unwrap();
        c.j.tries = 1;
        write_journal(&c.work, &c.j).unwrap();
        // 有人握著鎖(正在試用)時不動
        let lock = Lock::take(&c.work).unwrap();
        if cfg!(windows) {
            assert_eq!(start_in(&c.dir), Start::Normal);
            assert_eq!(tree(&c.dir), c.after);
        }
        drop(lock);
        assert_eq!(start_in(&c.dir), Start::Relaunch);
        assert_eq!(tree(&c.dir), c.before);
        // 舊版啟動:告知一次並清除
        assert_eq!(start_in(&c.dir), Start::Normal);
        assert!(!c.work.exists());
        assert_eq!(tree(&c.dir), c.before);
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    /// 第 n 次檔案操作失敗一次:apply 失敗時要已經還原,成功(改用後備方式)時要全部換好
    #[test]
    fn any_single_failure_leaves_a_whole_version() {
        let mut failures = 0;
        for n in 0..40 {
            let mut c = case("fail");
            FAIL.set((n, 1));
            let r = apply(&c.dir, &c.work, &mut c.j);
            let hit = FAIL.get().1 == 0;
            FAIL.set((u32::MAX, 0));
            assert_eq!(tree(&c.dir), if r.is_ok() { c.after } else { c.before }, "op {n}: {r:?}");
            failures += u32::from(r.is_err());
            std::fs::remove_dir_all(&c.dir).unwrap();
            if !hit {
                assert_eq!((n, failures), (10, 4)); // 兩次寫日誌、兩個新增的檔案;替換既有檔案失敗時有後備方式
                return;
            }
        }
        panic!("more operations than expected");
    }

    /// 第 n 次檔案操作之後全部中斷(當掉 / 斷電),還原時又在第 m 次中斷:下次啟動要回到完整的舊版(或完整的新版)
    #[test]
    fn crash_at_any_point_recovers() {
        for n in 0..40 {
            for m in [None, Some(0), Some(1), Some(2), Some(3), Some(5), Some(8)] {
                let mut c = case("crash");
                FAIL.set((n, u32::MAX));
                let r = apply(&c.dir, &c.work, &mut c.j);
                FAIL.set((u32::MAX, 0));
                if r.is_ok() {
                    assert_eq!(n, 10);
                    std::fs::remove_dir_all(&c.dir).unwrap();
                    return;
                }
                // 任何時候執行檔都在(硬連結可用時)
                assert!(c.dir.join(EXE).exists(), "op {n}");
                if let Some(m) = m {
                    FAIL.set((m, u32::MAX));
                    let _ = start_in(&c.dir);
                    FAIL.set((u32::MAX, 0));
                    assert!(c.dir.join(EXE).exists(), "op {n}/{m}");
                }
                let _ = start_in(&c.dir);
                assert_eq!(tree(&c.dir), c.before, "op {n}/{m:?}");
                std::fs::remove_dir_all(&c.dir).unwrap();
            }
        }
        panic!("more operations than expected");
    }

    #[cfg(windows)]
    #[test]
    fn locked_file_rolls_back_and_running_exe_is_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        // 不允許改名的方式開啟中的檔案(排在清單中間):整個更新還原
        let mut c = case("locked");
        let held = File::options().read(true).share_mode(1).open(c.dir.join("yt-dlp/yt-dlp.exe")).unwrap();
        assert!(apply(&c.dir, &c.work, &mut c.j).is_err());
        drop(held);
        assert_eq!(tree(&c.dir), c.before);
        assert_eq!(read_journal(&c.work).unwrap().state, State::Done);
        std::fs::remove_dir_all(&c.dir).unwrap();

        // 執行中的執行檔可以替換,也可以還原
        let dir = temp("running");
        let work = dir.join(WORK);
        let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        std::fs::copy(sys.join("PING.EXE"), dir.join(EXE)).unwrap();
        put(&work.join("new").join(EXE), "new");
        let mut child = std::process::Command::new(dir.join(EXE)).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let mut j = Journal { state: State::Swapping, to: "9.9.9".into(), tries: 0, files: vec![Item { rel: EXE.into(), had_old: true }] };
        let swapped = apply(&dir, &work, &mut j).map(|_| std::fs::read(dir.join(EXE)).unwrap() == b"new");
        let undone = undo(&dir, &work, &mut j).map(|_| same_content(&dir.join(EXE), &sys.join("PING.EXE")));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(swapped.unwrap() && undone.unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn make_zip(entries: &[(&str, &[u8], u32)]) -> io::Cursor<Vec<u8>> {
        let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, data, mode) in entries {
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).unix_permissions(*mode);
            if *mode == 0o777 {
                z.add_symlink(*name, "target", o).unwrap();
            } else {
                z.start_file(*name, o).unwrap();
                z.write_all(data).unwrap();
            }
        }
        z.finish().unwrap()
    }

    #[test]
    fn extracting() {
        const E: (&str, &[u8], u32) = ("SimplePlayer/SimplePlayer.exe", b"exe", 0o644);
        const M: (&str, &[u8], u32) = ("SimplePlayer/libmpv-2.dll", b"mpv", 0o644);
        let dir = temp("zip");
        put(&dir.join("mine.txt"), "user");
        let run = |list: &[(&str, &[u8], u32)], cancel: bool| {
            let new = dir.join("out");
            let _ = std::fs::remove_dir_all(&new);
            let r = extract(make_zip(list), &new, &dir, "Player.exe", &AtomicBool::new(cancel));
            (r, new)
        };
        let (r, new) = run(&[E, M, ("SimplePlayer/yt-dlp/_internal/x.pyd", b"x", 0o644), ("SimplePlayer/future.dat", b"f", 0o644)], false);
        assert_eq!(r.unwrap(), ["Player.exe", MPV, "yt-dlp/_internal/x.pyd", "future.dat"]);
        assert_eq!(std::fs::read(new.join("Player.exe")).unwrap(), b"exe"); // 沿用使用者改過的檔名
        for bad in [
            ("SimplePlayer/../evil.txt", 0o644),
            ("/abs.txt", 0o644),
            ("C:/evil.txt", 0o644),
            ("evil.txt", 0o644),
            ("SimplePlayer/mine.txt", 0o644),                 // 會蓋掉使用者的檔案
            ("SimplePlayer/.sp-update/journal.json", 0o644), // 更新程式自己的資料夾
            ("SimplePlayer/LIBMPV-2.dll", 0o644),            // 大小寫不同的重複名稱
            ("SimplePlayer/link", 0o777),
        ] {
            let (r, new) = run(&[E, M, (bad.0, b"x", bad.1)], false);
            assert!(matches!(r, Err(Fail::Other(_))), "{bad:?} {r:?}");
            assert!(!new.exists(), "{bad:?} wrote files"); // 檢查完才開始寫
        }
        assert!(matches!(run(&[E], false).0, Err(Fail::Other(_)))); // 缺 libmpv
        assert_eq!(run(&[E, M], true).0, Err(Fail::Cancelled));
        // 截斷與內容損壞
        let z = make_zip(&[E, M]).into_inner();
        assert!(extract(io::Cursor::new(&z[..z.len() / 2]), &dir.join("t"), &dir, EXE, &AtomicBool::new(false)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn journal_rejects_unsafe_paths() {
        let d = temp("journal");
        let j = |rel: &str| Journal { state: State::Swapped, to: "1.0.0".into(), tries: 0, files: vec![Item { rel: rel.into(), had_old: false }] };
        write_journal(&d, &j("yt-dlp/a.pyd")).unwrap();
        assert_eq!(read_journal(&d), Some(j("yt-dlp/a.pyd")));
        for bad in ["../a", "C:/a", "/a", "a/../../b", ""] {
            write_journal(&d, &j(bad)).unwrap();
            assert_eq!(read_journal(&d), None, "{bad}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
