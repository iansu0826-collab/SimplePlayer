//! 播放器本身的更新:檢查 GitHub 新版、下載、驗證、替換並重開(`docs/plan-v2.0.md` W5)。
//!
//! - 第一個播放器視窗每天最多檢查一次(可關閉);只有使用者按下才下載
//! - 比對 GitHub 公布的 SHA-256;沒有公布時不自動更新,只提供下載頁
//! - 解開後先執行一次新版的自我檢查(`--update-selftest`:能啟動、能載入 libmpv)才替換檔案
//! - 替換、還原與試用新版在 `swap.rs`;執行檔的路徑不變,檔案關聯與瀏覽器擴充功能的登錄仍然有效
//! - libmpv 與 yt-dlp 可以在程式內單獨更新:目前的不比新版附的舊時保留,不會被換成舊版

use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, Write};
use std::sync::mpsc;
use swap::{Fail, Journal, Lock};

#[path = "appupdate/swap.rs"]
pub mod swap;

const REPO: &str = "iansu0826-collab/SimplePlayer";
const DAY: u64 = 86_400;
/// 自動檢查延後到啟動後這麼久,不拖慢啟動
const AUTO_DELAY: Duration = Duration::from_secs(8);
/// 新版第一個畫面出現後正常執行這麼久,才算更新成功
const TRIAL_TIME: Duration = Duration::from_secs(3);
const MAX_ARCHIVE: u64 = 500 * 1024 * 1024;
pub const SELFTEST_ARG: &str = "--update-selftest";

type Version = [u32; 3];

/// 「v1.8.3」→ [1, 8, 3];其他格式(v2.0.0-beta、latest…)是 None
fn parse_version(tag: &str) -> Option<Version> {
    let mut v = [0; 3];
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    for n in &mut v {
        let p = parts.next().filter(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))?;
        *n = p.parse().ok()?;
    }
    parts.next().is_none().then_some(v)
}

fn current_version() -> Version {
    // 端對端測試的假新版只改了執行檔的版本資訊
    if test_server().is_some() {
        if let Some(v) = std::env::current_exe().ok().and_then(|e| swap::pe_version(&e)) {
            return [v.fixed[0].into(), v.fixed[1].into(), v.fixed[2].into()];
        }
    }
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
struct Asset {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    version: Version,
    page: String,
    /// 可以自動安裝的檔案;沒有(檔案還沒上傳完、沒有公布 SHA-256、網址不對)時只提供發行頁
    asset: Option<Asset>,
}

impl Release {
    fn name(&self) -> String {
        self.version.map(|n| n.to_string()).join(".")
    }
}

/// 測試用的本機伺服器(只有除錯組建有作用,發行版不能被導向別處)
fn test_server() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("SP_UPDATE_API").ok().filter(|u| u.strip_prefix("http://127.0.0.1:").is_some_and(|p| p.parse::<u16>().is_ok()))
}

/// 解析 `releases/latest`。草稿、預覽版、看不懂的版本號 = None(當成沒有新版)
fn parse_release(json: &str, web: &str) -> Result<Option<Release>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| t!("GitHub 回應格式錯誤", "Invalid response from GitHub").to_string())?;
    let tag = v["tag_name"].as_str().ok_or(t!("GitHub 回應格式錯誤", "Invalid response from GitHub"))?;
    let flag = |k: &str| v[k].as_bool().unwrap_or(false);
    let Some(version) = parse_version(tag).filter(|_| !flag("draft") && !flag("prerelease")) else { return Ok(None) };
    let name = format!("SimplePlayer-{tag}-win64.zip");
    let url = format!("{web}/{REPO}/releases/download/{tag}/{name}");
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"].as_str() == Some(&name)).and_then(|a| {
        let sha256 = a["digest"].as_str()?.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))?.to_lowercase();
        let size = a["size"].as_u64().filter(|s| (1..=MAX_ARCHIVE).contains(s))?;
        (a["browser_download_url"].as_str() == Some(&url)).then_some(Asset { url, sha256, size })
    });
    Ok(Some(Release { version, page: format!("https://github.com/{REPO}/releases/tag/{tag}"), asset }))
}

fn agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(secs)))
        .http_status_as_error(false)
        .https_only(test_server().is_none())
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    agent
        .get(url)
        .header("User-Agent", &format!("SimplePlayer/{}", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| tf!("無法連線到 GitHub:{e}", "Can't connect to GitHub: {e}"))
}

/// 查最新的發行版
fn fetch_latest() -> Result<Option<Release>, String> {
    let (api, web) = match test_server() {
        Some(s) => (s.clone(), s),
        None => ("https://api.github.com".into(), "https://github.com".into()),
    };
    let mut r = get(&agent(30), &format!("{api}/repos/{REPO}/releases/latest"))?;
    let status = r.status().as_u16();
    if status != 200 {
        return Err(tf!("GitHub 回應 HTTP {status}{}", "GitHub returned HTTP {status}{}", if status == 403 { t!("(查詢太頻繁,請稍後再試)", " (too many requests, try again later)") } else { "" }));
    }
    let body = r.body_mut().with_config().limit(4 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
    parse_release(&body, &web)
}

/// 下載到 path 並核對大小與 SHA-256,傳回可以從頭讀的檔案
fn download(a: &Asset, path: &Path, cancel: &AtomicBool, progress: &dyn Fn(u64)) -> Result<std::fs::File, Fail> {
    use ureq::ResponseExt;
    let failed = |e: String| Fail::Other(tf!("下載失敗:{e}", "Download failed: {e}"));
    let mut r = get(&agent(3600), &a.url).map_err(failed)?;
    if r.status().as_u16() != 200 {
        return Err(failed(format!("HTTP {}", r.status().as_u16())));
    }
    // GitHub 會轉到它的檔案伺服器
    let host = r.get_uri().host().unwrap_or("").to_string();
    if test_server().is_none() && host != "github.com" && !host.ends_with(".githubusercontent.com") {
        return Err(failed(host));
    }
    let mut body = r.body_mut().with_config().limit(a.size + 1).reader();
    let mut f = std::fs::File::options().read(true).write(true).create_new(true).open(path).map_err(|e| failed(e.to_string()))?;
    let (mut hash, mut got, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Fail::Cancelled);
        }
        let n = body.read(&mut buf).map_err(|e| failed(e.to_string()))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| failed(e.to_string()))?;
        got += n as u64;
        progress(got);
    }
    if got != a.size {
        return Err(failed(tf!("大小不符({got} / {})", "wrong size ({got} / {})", a.size)));
    }
    if mpvupdate::hex(&hash.finalize()) != a.sha256 {
        return Err(Fail::Other(t!("下載的檔案和 GitHub 公布的 SHA-256 不符,已放棄", "The download doesn't match the SHA-256 published on GitHub, abandoned").into()));
    }
    f.rewind().map_err(|e| failed(e.to_string()))?;
    Ok(f)
}

/// 執行解開的新版做自我檢查:能啟動,而且能載入一起安裝的 libmpv
fn self_test(exe: &Path, cancel: &AtomicBool) -> Result<(), Fail> {
    let bad = |e: String| Fail::Other(tf!("新版在這台電腦上無法執行,已放棄更新({e})", "The new version doesn't run on this computer; update abandoned ({e})"));
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(SELFTEST_ARG).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().map_err(|e| bad(e.to_string()))?;
    let t0 = Instant::now();
    loop {
        match child.try_wait().map_err(|e| bad(e.to_string()))? {
            Some(s) if s.success() => return Ok(()),
            Some(s) => return Err(bad(s.to_string())),
            None => {}
        }
        let cancelled = cancel.load(Ordering::Relaxed);
        if cancelled || t0.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancelled { Fail::Cancelled } else { bad("timeout".into()) });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `--update-selftest`:傳回結束代碼
pub fn run_selftest() -> i32 {
    match mpv::load_api() {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

/// 下載並檢查完成,可以替換了
pub struct Prepared {
    install: PathBuf,
    work: PathBuf,
    journal: Journal,
    lock: Lock,
}

/// 下載、驗證、解開、自我檢查、決定要換哪些檔案。失敗或取消時清掉暫存,原本的檔案都沒有動過。
fn prepare(rel: &Release, cancel: &AtomicBool, step: &dyn Fn(Step)) -> Result<Prepared, Fail> {
    let install = swap::install_dir().ok_or(Fail::NotWritable)?;
    let exe = std::env::current_exe().ok().and_then(|e| e.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or(swap::EXE.into());
    let asset = rel.asset.as_ref().ok_or(Fail::NotWritable)?;
    let work = install.join(swap::WORK);
    std::fs::create_dir_all(&work).map_err(|_| Fail::NotWritable)?;
    let lock = Lock::take(&work).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            Fail::NotWritable
        } else {
            Fail::Other(t!("另一個播放器視窗正在更新,請稍後再試", "Another player window is updating; try again later").into())
        }
    })?;
    let go = || {
        let new = work.join("new");
        for d in ["new", "old", "trash"] {
            let _ = std::fs::remove_dir_all(work.join(d));
        }
        for f in ["download.zip", "journal.json"] {
            let _ = std::fs::remove_file(work.join(f));
        }
        let last = std::cell::Cell::new(Instant::now());
        step(Step::Download(0, asset.size));
        let zip = download(asset, &work.join("download.zip"), cancel, &|got| {
            if last.get().elapsed() > Duration::from_millis(150) {
                last.set(Instant::now());
                step(Step::Download(got, asset.size));
            }
        })?;
        step(Step::Check);
        let files = swap::extract(std::io::BufReader::new(zip), &new, &install, &exe, cancel)?;
        let _ = std::fs::remove_file(work.join("download.zip"));
        let ver = swap::pe_version(&new.join(&exe)).filter(|v| v.product == "SimplePlayer" && [0, 1, 2].iter().all(|&i| u32::from(v.fixed[i]) == rel.version[i]));
        if ver.is_none() {
            return Err(Fail::Other(t!("更新檔裡的 SimplePlayer.exe 不正確,已放棄", "SimplePlayer.exe in the update is not valid, abandoned").into()));
        }
        let keep = swap::kept_components(&install, &new);
        dbg_t(&format!("appupdate: keeping {keep:?}"));
        let cur_mpv = install.join(swap::MPV);
        if keep.contains(swap::MPV) && cur_mpv.exists() {
            // 用實際會搭配的 libmpv 做自我檢查
            let m = new.join(swap::MPV);
            let _ = std::fs::remove_file(&m);
            std::fs::hard_link(&cur_mpv, &m).or_else(|_| std::fs::copy(&cur_mpv, &m).map(|_| ())).map_err(|e| Fail::Other(e.to_string()))?;
        }
        self_test(&new.join(&exe), cancel)?;
        let files = swap::plan(&install, &new, &files, &keep, &exe);
        if cancel.load(Ordering::Relaxed) {
            return Err(Fail::Cancelled);
        }
        dbg_t(&format!("appupdate: ready, {} files to replace", files.len()));
        Ok(Journal { state: swap::State::Swapping, to: rel.name(), tries: 0, files })
    };
    match go() {
        Ok(journal) => Ok(Prepared { install, work, journal, lock }),
        Err(e) => {
            swap::clean(&work, lock);
            Err(e)
        }
    }
}

/// 從同一個執行檔開啟的其他播放器視窗數(不含沒有視窗的瀏覽器橋接程式)
#[cfg(windows)]
fn other_windows() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId};
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> i32 {
        let pids = unsafe { &mut *(l as *mut std::collections::HashSet<u32>) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        pids.insert(pid);
        1
    }
    let Ok(me) = std::env::current_exe() else { return 0 };
    let me = me.to_string_lossy().to_lowercase();
    let mut pids = std::collections::HashSet::<u32>::new();
    unsafe { EnumWindows(Some(each), &mut pids as *mut _ as LPARAM) };
    pids.remove(&std::process::id());
    pids.into_iter()
        .filter(|&pid| unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let (mut buf, mut n) = ([0u16; 1024], 1024);
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
            CloseHandle(h);
            ok && String::from_utf16_lossy(&buf[..n as usize]).to_lowercase() == me
        })
        .count()
}
#[cfg(not(windows))]
fn other_windows() -> usize {
    0
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Download(u64, u64),
    Check,
}

enum Msg {
    Checked(Result<Option<Release>, String>),
    Step(Step),
    Prepared(Result<Box<Prepared>, Fail>),
    Swapped(Box<Prepared>, std::io::Result<()>),
}

enum Phase {
    /// 沒有事(或已經是最新版)
    Idle,
    Checking { auto: bool },
    /// 有新版,等使用者決定
    Available,
    Working(Step),
    /// 下載並檢查好了,等使用者重新啟動
    Ready(Box<Prepared>),
    Swapping,
    /// 更新沒有成功(原因在 status)
    Failed,
}

pub struct AppUpd {
    phase: Phase,
    release: Option<Release>,
    status: String,
    /// 顯示提示視窗
    prompt: bool,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    first_frame: Option<Instant>,
    settled: bool,
}

impl Default for AppUpd {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { phase: Phase::Idle, release: None, status: String::new(), prompt: false, cancel: Default::default(), tx, rx, first_frame: None, settled: false }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 距上次檢查滿一天了嗎(系統時間往回調過時也算)
fn check_due(last: u64, now: u64) -> bool {
    now < last || now - last >= DAY
}

impl App {
    fn app_update_spawn(&self, f: impl FnOnce(&mpsc::Sender<Msg>, &dyn Fn()) + Send + 'static) {
        let (tx, wake) = (self.appupd.tx.clone(), self.wake.clone());
        let _ = std::thread::Builder::new().name("app-update".into()).spawn(move || {
            f(&tx, &*wake);
            wake();
        });
    }

    fn app_update_check(&mut self, auto: bool) {
        if !matches!(self.appupd.phase, Phase::Idle | Phase::Available | Phase::Failed) {
            return;
        }
        self.settings.app_update_last = now();
        self.settings_dirty = Some(Instant::now());
        self.appupd.phase = Phase::Checking { auto };
        self.appupd.status.clear();
        self.app_update_spawn(|tx, _| {
            let _ = tx.send(Msg::Checked(fetch_latest()));
        });
    }

    fn app_update_start(&mut self) {
        let Some(rel) = self.appupd.release.clone().filter(|r| r.asset.is_some()) else { return };
        if !matches!(self.appupd.phase, Phase::Available | Phase::Failed) {
            return;
        }
        self.appupd.phase = Phase::Working(Step::Download(0, 0));
        self.appupd.status.clear();
        self.appupd.prompt = true;
        self.appupd.cancel = Default::default();
        let cancel = self.appupd.cancel.clone();
        self.app_update_spawn(move |tx, wake| {
            let r = prepare(&rel, &cancel, &|s| {
                let _ = tx.send(Msg::Step(s));
                wake();
            });
            let _ = tx.send(Msg::Prepared(r.map(Box::new)));
        });
    }

    /// 替換檔案並重新啟動
    fn app_update_restart(&mut self) {
        let u = &mut self.appupd;
        if !matches!(u.phase, Phase::Ready(_)) {
            return;
        }
        let others = other_windows();
        u.status = if self.export.running() {
            t!("正在匯出影片,請等匯出完成再更新。", "A video is being exported; update after it finishes.").into()
        } else if others > 0 {
            tf!("還有 {others} 個播放器視窗開著,請先關閉再按一次。", "{others} other player window(s) are open; close them and try again.")
        } else {
            String::new()
        };
        if !u.status.is_empty() {
            u.prompt = true;
            dbg_t(&format!("appupdate: postponed: {}", u.status));
            return;
        }
        if let Phase::Ready(mut p) = std::mem::replace(&mut u.phase, Phase::Swapping) {
            crate::ytlist::kill_all(); // 正在執行的 yt-dlp 會佔用要替換的檔案
            self.app_update_spawn(move |tx, _| {
                let r = swap::apply(&p.install, &p.work, &mut p.journal);
                let _ = tx.send(Msg::Swapped(p, r));
            });
        }
    }

    fn app_update_fail(&mut self, status: String) {
        dbg_t(&format!("appupdate: failed: {status}"));
        self.appupd.status = status;
        self.appupd.phase = Phase::Failed;
        self.appupd.prompt = true;
    }

    /// 每次 logic() 呼叫:定期檢查與背景工作的結果
    pub(crate) fn app_update_tick(&mut self, ctx: &egui::Context) {
        if !self.appupd.settled {
            if let Some(t0) = self.appupd.first_frame {
                self.app_update_settle(ctx, t0);
            }
        }
        if self.settings.app_update_check && crate::is_primary() && matches!(self.appupd.phase, Phase::Idle | Phase::Available) && check_due(self.settings.app_update_last, now()) {
            let up = START.get().map(|t| t.elapsed()).unwrap_or_default();
            if up >= AUTO_DELAY {
                self.app_update_check(true);
            } else {
                ctx.request_repaint_after(AUTO_DELAY - up);
            }
        }
        while let Ok(m) = self.appupd.rx.try_recv() {
            match m {
                Msg::Checked(r) => self.app_update_checked(r),
                Msg::Step(s) => {
                    if matches!(self.appupd.phase, Phase::Working(_)) {
                        self.appupd.phase = Phase::Working(s);
                    }
                }
                Msg::Prepared(Ok(p)) => {
                    self.appupd.phase = Phase::Ready(p);
                    self.appupd.prompt = true;
                    // 沒有在播放任何東西:不必再問一次
                    if !self.st.loaded && self.cur_path.is_none() {
                        self.app_update_restart();
                    }
                }
                Msg::Prepared(Err(Fail::Cancelled)) => {
                    dbg_t("appupdate: cancelled");
                    self.appupd.phase = Phase::Available;
                    self.appupd.prompt = false;
                }
                Msg::Prepared(Err(Fail::NotWritable)) => self.app_update_fail(not_writable()),
                Msg::Prepared(Err(Fail::Other(e))) => self.app_update_fail(e),
                Msg::Swapped(mut p, Ok(())) => {
                    // 放開鎖,新版才能接手
                    let Prepared { install, work, journal, lock } = &mut *p;
                    dbg_t(&format!("appupdate: files replaced, starting {}", journal.to));
                    let (install, work, mut journal) = (install.clone(), work.clone(), journal.clone());
                    let _ = lock;
                    drop(p);
                    if !self.restart_app(ctx) {
                        let r = swap::undo(&install, &work, &mut journal);
                        dbg_t(&format!("appupdate: restart failed, undo: {r:?}"));
                        self.app_update_fail(t!("無法啟動新版,已還原成原本的版本。", "The new version couldn't be started; the previous version was restored.").into());
                    }
                }
                Msg::Swapped(p, Err(e)) => {
                    let msg = match e.raw_os_error() {
                        Some(32 | 33) => t!("有檔案正在使用中,沒有更新;原本的版本維持不變。請稍後再試。", "Some files are in use, so nothing was updated. Try again later.").into(),
                        _ if e.kind() == std::io::ErrorKind::PermissionDenied => not_writable(),
                        _ => tf!("無法替換檔案,原本的版本維持不變:{e}", "Couldn't replace the files; the current version is unchanged: {e}"),
                    };
                    // 還原不完整時日誌還在,下次啟動會再還原,不能清掉
                    if p.journal.state == swap::State::Done {
                        swap::clean(&p.work, p.lock);
                    }
                    self.app_update_fail(msg);
                }
            }
        }
    }

    fn app_update_checked(&mut self, r: Result<Option<Release>, String>) {
        let auto = matches!(self.appupd.phase, Phase::Checking { auto: true });
        dbg_t(&format!("appupdate: checked auto={auto} {r:?}"));
        self.appupd.phase = Phase::Idle;
        match r {
            Ok(Some(rel)) if rel.version > current_version() => {
                self.appupd.prompt = auto && self.settings.app_update_skip != rel.name();
                self.appupd.release = Some(rel);
                self.appupd.phase = Phase::Available;
            }
            Ok(_) => {
                self.appupd.release = None;
                self.appupd.status = if auto { String::new() } else { t!("已經是最新版。", "You have the latest version.").into() };
            }
            Err(e) => {
                self.appupd.release = None;
                self.appupd.status = if auto { String::new() } else { e };
            }
        }
    }

    /// 啟動後:更新沒有成功時告知;剛換上新版時,正常執行幾秒後確認
    fn app_update_settle(&mut self, ctx: &egui::Context, first_frame: Instant) {
        if let Some(v) = swap::take_failed() {
            // 不再自動提示這個版本;仍可以在設定裡手動更新
            self.settings.app_update_skip = v.clone();
            self.settings_dirty = Some(Instant::now());
            self.app_update_fail(tf!("更新到 {v} 沒有成功,已還原成原本的版本。", "Updating to {v} didn't work; the previous version was restored."));
        }
        let t = first_frame.elapsed();
        if t < TRIAL_TIME {
            ctx.request_repaint_after(TRIAL_TIME - t);
            return;
        }
        self.appupd.settled = true;
        if let Some(v) = swap::confirm() {
            self.osd(tf!("已更新到 {v}", "Updated to {v}"));
        }
    }

    /// 有新版時的提示 / 下載進度視窗。不搶鍵盤焦點;全螢幕與迷你模式時先不顯示。
    pub(crate) fn app_update_ui(&mut self, ctx: &egui::Context) {
        self.appupd.first_frame.get_or_insert_with(|| {
            ctx.request_repaint(); // 讓 logic() 再執行一次,開始計時
            Instant::now()
        });
        if !self.appupd.prompt || self.fullscreen || self.fs_animating() || self.is_mini() || self.show_default_prompt {
            return;
        }
        let th = crate::theme::theme(ctx);
        let mut open = true;
        egui::Window::new(t!("播放器更新", "Player update"))
            .id(Id::unique("app_update"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::RIGHT_TOP, Vec2::new(-16.0, 48.0 * th.scale))
            .default_width(340.0)
            .show(ctx, |ui| {
                ui.set_max_width(340.0);
                self.app_update_body(ui, true);
            });
        if !open {
            self.appupd.prompt = false;
        }
    }

    /// 目前狀態的說明與按鈕(提示視窗與設定頁共用)
    fn app_update_body(&mut self, ui: &mut egui::Ui, prompt: bool) {
        use crate::ui_kit::{primary_button, secondary_button};
        let p = crate::theme::theme(ui.ctx()).palette;
        let (name, page, size) = match &self.appupd.release {
            Some(r) => (r.name(), r.page.clone(), r.asset.as_ref().map(|a| a.size)),
            None => (String::new(), format!("https://github.com/{REPO}/releases/latest"), None),
        };
        #[derive(PartialEq)]
        enum Do {
            Update,
            Restart,
            Later,
            Skip,
            Cancel,
            Page,
        }
        let mut act = None;
        let note = |ui: &mut egui::Ui, s: &str| {
            ui.add(egui::Label::new(RichText::new(s).color(p.text_weak)).wrap());
        };
        match &self.appupd.phase {
            Phase::Available => {
                ui.label(RichText::new(tf!("有新版本 {name}", "Version {name} is available")).strong().color(p.text));
                if prompt {
                    note(ui, &tf!("目前是 {}", "You have {}", env!("CARGO_PKG_VERSION")));
                }
                ui.hyperlink_to(t!("查看更新內容", "Release notes"), &page);
                if size.is_none() {
                    note(ui, t!("這個版本不能自動安裝,請從下載頁下載。", "This version can't be installed automatically; get it from the download page."));
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    match size {
                        Some(n) => {
                            if primary_button(ui, &tf!("立即更新({:.0} MB)", "Update now ({:.0} MB)", n as f64 / 1e6)).clicked() {
                                act = Some(Do::Update);
                            }
                        }
                        None => {
                            if primary_button(ui, t!("開啟下載頁", "Open download page")).clicked() {
                                act = Some(Do::Page);
                            }
                        }
                    }
                    if prompt && secondary_button(ui, t!("稍後", "Later")).clicked() {
                        act = Some(Do::Later);
                    }
                    if self.settings.app_update_skip != name && secondary_button(ui, t!("略過此版本", "Skip this version")).clicked() {
                        act = Some(Do::Skip);
                    }
                });
            }
            Phase::Working(step) => {
                let cancelling = self.appupd.cancel.load(Ordering::Relaxed);
                match *step {
                    _ if cancelling => note(ui, t!("正在取消…", "Cancelling…")),
                    Step::Download(got, total) => {
                        note(ui, &tf!("正在下載 {name}", "Downloading {name}"));
                        let mb = |n: u64| n as f64 / 1e6;
                        ui.add(egui::ProgressBar::new(got as f32 / total.max(1) as f32).text(format!("{:.0} / {:.0} MB", mb(got), mb(total))));
                    }
                    Step::Check => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            note(ui, t!("正在解壓並檢查…", "Extracting and checking…"));
                        });
                    }
                }
                ui.add_space(8.0);
                if !cancelling && secondary_button(ui, t!("取消", "Cancel")).clicked() {
                    act = Some(Do::Cancel);
                }
            }
            Phase::Ready(_) => {
                ui.label(RichText::new(tf!("{name} 已準備好", "{name} is ready")).strong().color(p.text));
                note(ui, t!("重新啟動播放器即可完成更新,會從目前的位置繼續播放。", "Restart the player to finish; playback continues from the current position."));
                if !self.appupd.status.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&self.appupd.status).color(p.warning)).wrap());
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, t!("立即重新啟動", "Restart now")).clicked() {
                        act = Some(Do::Restart);
                    }
                    if prompt && secondary_button(ui, t!("稍後", "Later")).on_hover_text(t!("關閉播放器之前,都可以從「設定 → 進階」完成更新", "Finish it from Settings → Advanced any time before you close the player")).clicked() {
                        act = Some(Do::Later);
                    }
                });
            }
            Phase::Swapping => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    note(ui, t!("正在替換檔案…", "Replacing files…"));
                });
            }
            Phase::Failed => {
                ui.add(egui::Label::new(RichText::new(&self.appupd.status).color(p.text)).wrap());
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, t!("開啟下載頁", "Open download page")).clicked() {
                        act = Some(Do::Page);
                    }
                    if size.is_some() && secondary_button(ui, t!("再試一次", "Try again")).clicked() {
                        act = Some(Do::Update);
                    }
                    if prompt && secondary_button(ui, t!("關閉", "Close")).clicked() {
                        act = Some(Do::Later);
                    }
                });
            }
            Phase::Idle | Phase::Checking { .. } => {
                if !self.appupd.status.is_empty() {
                    note(ui, &self.appupd.status);
                }
            }
        }
        match act {
            Some(Do::Update) => self.app_update_start(),
            Some(Do::Restart) => self.app_update_restart(),
            Some(Do::Later) => self.appupd.prompt = false,
            Some(Do::Skip) => self.app_update_skip(),
            Some(Do::Cancel) => self.appupd.cancel.store(true, Ordering::Relaxed),
            Some(Do::Page) => ui.ctx().open_url(egui::OpenUrl::new_tab(&page)),
            None => {}
        }
    }

    fn app_update_skip(&mut self) {
        if let Some(r) = &self.appupd.release {
            self.settings.app_update_skip = r.name();
            self.settings.save();
        }
        self.appupd.prompt = false;
    }

    /// 設定視窗「進階」分頁的卡片內容
    pub(crate) fn settings_app_update(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let checking = matches!(self.appupd.phase, Phase::Checking { .. });
        let idle = matches!(self.appupd.phase, Phase::Idle | Phase::Available | Phase::Failed);
        let mut auto = self.settings.app_update_check;
        let title = tf!("目前版本 {}", "Version {}", env!("CARGO_PKG_VERSION"));
        let desc = t!("從 GitHub 發行頁檢查與下載,安裝前會核對 SHA-256;目前的 libmpv 或 yt-dlp 比較新時會保留。", "Checks and downloads from the GitHub releases page and verifies the SHA-256 before installing. A newer libmpv or yt-dlp is kept.");
        let mut check = false;
        let reset = crate::ui_kit::setting_row(ui, &title, desc, auto != def.app_update_check, |ui| {
            ui.horizontal_wrapped(|ui| {
                check = ui.add_enabled_ui(idle, |ui| crate::ui_kit::secondary_button(ui, t!("檢查新版本", "Check for updates"))).inner.clicked();
                if checking {
                    ui.spinner();
                }
                ui.checkbox(&mut auto, t!("每天自動檢查", "Check daily"));
            });
        });
        if reset {
            auto = def.app_update_check;
        }
        if auto != self.settings.app_update_check {
            self.settings.app_update_check = auto;
            self.settings.save();
        }
        if check {
            self.app_update_check(false);
        }
        // 提示視窗開著時不重複顯示
        if !self.appupd.prompt {
            self.app_update_body(ui, false);
        }
    }

    /// SP_DEBUG_NAV 的 `appupd:<動作>`(端對端測試用)
    pub(crate) fn app_update_debug(&mut self, act: &str) {
        match act {
            "check" => self.app_update_check(false),
            "auto" => self.app_update_check(true),
            "update" => self.app_update_start(),
            "restart" => self.app_update_restart(),
            "cancel" => self.appupd.cancel.store(true, Ordering::Relaxed),
            "skip" => self.app_update_skip(),
            "later" => self.appupd.prompt = false,
            _ => {}
        }
        let phase = match &self.appupd.phase {
            Phase::Idle => "idle",
            Phase::Checking { .. } => "checking",
            Phase::Available => "available",
            Phase::Working(_) => "working",
            Phase::Ready(_) => "ready",
            Phase::Swapping => "swapping",
            Phase::Failed => "failed",
        };
        eprintln!("APPUPD {act}: phase={phase} prompt={} skip={:?} status={:?} pos={:.1}", self.appupd.prompt, self.settings.app_update_skip, self.appupd.status, self.st.pos);
    }
}

fn not_writable() -> String {
    t!("播放器資料夾不能寫入(例如放在 Program Files),無法自動更新。請從下載頁下載新版後自行解壓。", "The player folder isn't writable (for example under Program Files), so it can't update itself. Download the new version from the download page and extract it yourself.").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_numbers() {
        assert_eq!(parse_version("v1.8.3"), Some([1, 8, 3]));
        assert_eq!(parse_version("2.0.0"), Some([2, 0, 0]));
        assert!(parse_version("v1.10.0") > parse_version("v1.9.9"));
        assert!(parse_version("v2.0.0") > parse_version("v1.99.99"));
        for bad in ["", "v", "v1", "v1.2", "v1.2.3.4", "v1.2.3-beta", "v1.2.x", "v1..3", "vv1.2.3", "v1.2.+3", "v1.2.3 ", "v1.2.999999", "latest"] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
        assert_ne!(current_version(), [0, 0, 0]);
    }

    #[test]
    fn daily_check() {
        assert!(check_due(0, 1_800_000_000));
        assert!(!check_due(1000, 1000 + DAY - 1));
        assert!(check_due(1000, 1000 + DAY));
        assert!(check_due(5000, 1000)); // 時間往回調
    }

    fn json(tag: &str, name: &str, url: &str, extra: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","draft":false,"prerelease":false,"html_url":"https://evil.example/","assets":[{{"name":"other.zip"}},{{"name":"{name}","size":122668442,"browser_download_url":"{url}"{extra}}}]}}"#
        )
    }
    const WEB: &str = "https://github.com";
    const URL: &str = "https://github.com/iansu0826-collab/SimplePlayer/releases/download/v2.1.0/SimplePlayer-v2.1.0-win64.zip";
    const ZIP: &str = "SimplePlayer-v2.1.0-win64.zip";

    #[test]
    fn release_json() {
        let sha = "82ED4d81875f3be775c1e72868df49b675fe9d1ed20efe49dbe038dfe74828ea";
        let digest = format!(r#","digest":"sha256:{sha}""#);
        let r = parse_release(&json("v2.1.0", ZIP, URL, &digest), WEB).unwrap().unwrap();
        assert_eq!((r.version, r.name().as_str()), ([2, 1, 0], "2.1.0"));
        assert_eq!(r.page, "https://github.com/iansu0826-collab/SimplePlayer/releases/tag/v2.1.0");
        assert_eq!(r.asset, Some(Asset { url: URL.into(), sha256: sha.to_lowercase(), size: 122_668_442 }));
        // 有新版但不能自動安裝:沒有雜湊、雜湊格式不對、檔名或網址不是預期的、太大
        let page_only = |j: String| parse_release(&j, WEB).unwrap().unwrap().asset.is_none();
        assert!(page_only(json("v2.1.0", ZIP, URL, "")));
        assert!(page_only(json("v2.1.0", ZIP, URL, r#","digest":"md5:abc""#)));
        assert!(page_only(json("v2.1.0", "SimplePlayer-v2.1.0-arm64.zip", URL, &digest)));
        for bad in ["http://github.com", "https://github.com.evil.example", "https://evil.example"] {
            assert!(page_only(json("v2.1.0", ZIP, &URL.replace("https://github.com", bad), &digest)), "{bad}");
        }
        assert!(page_only(json("v2.1.0", ZIP, &URL.replace("iansu0826-collab", "someone"), &digest)));
        assert!(page_only(json("v2.1.0", ZIP, URL, &digest).replace("122668442", "99999999999")));
        assert!(page_only(r#"{"tag_name":"v2.1.0"}"#.into()));
        // 不算新版
        for j in [json("v2.1.0-rc1", ZIP, URL, &digest), json("v2.1.0", ZIP, URL, &digest).replace(r#""draft":false"#, r#""draft":true"#), json("v2.1.0", ZIP, URL, &digest).replace(r#""prerelease":false"#, r#""prerelease":true"#)] {
            assert_eq!(parse_release(&j, WEB), Ok(None));
        }
        assert!(parse_release("{}", WEB).is_err());
        assert!(parse_release("<html>", WEB).is_err());
    }
}
