//! 匯入 YouTube 播放清單。
//!
//! 由本程式自己在背景執行 `yt-dlp --flat-playlist -J` 取得清單(只抓清單本身,不解析每部影片),
//! 再把每部影片放進本程式的播放清單;播放時沿用一般網址的流程(mpv 的 ytdl hook)。
//! 不使用 mpv 自己的播放清單展開:那需要放寬 `access-references`,而且不會和本程式的清單連動。
//!
//! 清單內容來自網路,一律當成不可信的資料:
//! - 只接受 YouTube 的網址(白名單網域),清單 ID / 影片 ID 必須符合 YouTube 的字元格式
//! - 播放網址由影片 ID 自己組回 `https://www.youtube.com/watch?v=<ID>`,不採用 yt-dlp 回傳的網址
//! - 限制清單筆數、標題長度、JSON 大小;yt-dlp 以絕對路徑、參數陣列(不經過 shell)執行,
//!   網址前加 `--`,有逾時,取消時結束行程

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 一般清單最多匯入幾部
pub const MAX_ENTRIES: usize = 2000;
/// YouTube 自動產生的合輯(list=RD...)幾乎無限長,上限較小
pub const MAX_MIX_ENTRIES: usize = 500;
/// yt-dlp 輸出的 JSON 上限(2000 部約 4MB)
const MAX_JSON: u64 = 32 * 1024 * 1024;
/// 讀取清單的逾時
const TIMEOUT: Duration = Duration::from_secs(90);
const MAX_TITLE: usize = 200;

const HOSTS: &[&str] = &["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be"];

/// 網址裡的播放清單(以及網址指向的那部影片,若有)
#[derive(Debug, Clone, PartialEq)]
pub struct ListRef {
    pub list: String,
    pub video: Option<String>,
    /// 來自 music.youtube.com:清單裡的歌曲也用 YouTube Music 的網址(播放時用音樂畫面)
    pub music: bool,
}

impl ListRef {
    /// 清單裡某部影片的播放網址
    pub fn watch(&self, id: &str) -> String {
        if self.music {
            music_watch_url(id)
        } else {
            watch_url(id)
        }
    }
    pub fn is_mix(&self) -> bool {
        self.list.starts_with("RD")
    }
    fn cap(&self) -> usize {
        if self.is_mix() {
            MAX_MIX_ENTRIES
        } else {
            MAX_ENTRIES
        }
    }
    /// 給 yt-dlp 的網址(由驗證過的 ID 組成)。合輯一定要帶影片 ID 才讀得到
    fn source_url(&self) -> String {
        match (&self.video, self.is_mix()) {
            (Some(v), true) => format!("https://www.youtube.com/watch?v={v}&list={}", self.list),
            _ => format!("https://www.youtube.com/playlist?list={}", self.list),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub title: String,
}

pub struct Fetched {
    pub gen: u64,
    pub list: ListRef,
    pub title: String,
    pub entries: Vec<Entry>,
    /// 因為私人 / 已刪除等原因略過的筆數
    pub skipped: usize,
    pub error: Option<String>,
    pub ms: f64,
    /// true = 只是前一頁(先開始播),完整清單稍後再送一次
    pub partial: bool,
}

/// 第一階段先讀多少部(YouTube 一頁約 100 部):長清單完整讀完要數十秒,先讀一頁就能開始播
const FIRST_PAGE: usize = 100;

fn id_chars(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// YouTube 影片 ID:11 個字元
pub fn valid_video_id(s: &str) -> bool {
    s.len() == 11 && id_chars(s)
}

/// YouTube 清單 ID:PL...、UU...、OLAK5uy_...、RD... 等,長度不一
pub fn valid_list_id(s: &str) -> bool {
    (2..=64).contains(&s.len()) && id_chars(s)
}

pub fn watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

pub fn music_watch_url(id: &str) -> String {
    format!("https://music.youtube.com/watch?v={id}")
}

/// 判斷網址是不是 YouTube 播放清單。只認白名單網域,`list` / `v` 必須符合 ID 格式。
pub fn parse_url(s: &str) -> Option<ListRef> {
    let s = s.trim();
    if s.len() > 2048 || s.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    // 網址的大小寫:網域不分大小寫,但 ID 分大小寫,所以用原字串切片
    let rest_orig = &s[s.len() - rest.len()..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..auth_end];
    // 不接受帳號密碼(user@host)與自訂埠號
    if host.contains('@') || host.contains(':') || !HOSTS.contains(&host) {
        return None;
    }
    let after = &rest_orig[auth_end..];
    let (path, query) = match after.split_once('?') {
        Some((p, q)) => (p, q.split('#').next().unwrap_or("")),
        None => (after.split('#').next().unwrap_or(""), ""),
    };
    let mut list = None;
    let mut video = None;
    for kv in query.split('&') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match k {
            "list" if list.is_none() => list = Some(v),
            "v" if video.is_none() => video = Some(v),
            _ => {}
        }
    }
    if host == "youtu.be" {
        // youtu.be/<影片ID>?list=...
        let seg = path.trim_start_matches('/').split('/').next().unwrap_or("");
        if !seg.is_empty() {
            video = Some(seg);
        }
    }
    let list = list.filter(|l| valid_list_id(l))?.to_string();
    let video = video.filter(|v| valid_video_id(v)).map(str::to_string);
    Some(ListRef { list, video, music: host == "music.youtube.com" })
}

fn clip(s: &str, max: usize) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.chars().count() <= max {
        s
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

/// 解析 `yt-dlp --flat-playlist -J` 的輸出。回傳(清單標題、影片、略過筆數)。
pub fn parse_listing(json: &[u8], cap: usize) -> Result<(String, Vec<Entry>, usize), String> {
    if json.len() as u64 > MAX_JSON {
        return Err(t!("播放清單資料過大", "The playlist data is too large").into());
    }
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|_| t!("無法解析 yt-dlp 的輸出", "Can't parse yt-dlp's output").to_string())?;
    let title = clip(v.get("title").and_then(|t| t.as_str()).unwrap_or(""), MAX_TITLE);
    let Some(items) = v.get("entries").and_then(|e| e.as_array()) else {
        return Err(t!("這個網址不是播放清單", "This URL isn't a playlist").into());
    };
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    for it in items {
        if entries.len() >= cap {
            break;
        }
        // 只接受 YouTube 影片;ID 不符合格式的整筆丟棄(不採用回傳的網址)
        let ie_ok = it.get("ie_key").and_then(|k| k.as_str()).map(|k| k == "Youtube").unwrap_or(true);
        let Some(id) = it.get("id").and_then(|i| i.as_str()).filter(|i| ie_ok && valid_video_id(i)) else {
            skipped += 1;
            continue;
        };
        let t = it.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let avail = it.get("availability").and_then(|a| a.as_str()).unwrap_or("");
        if matches!(t, "[Private video]" | "[Deleted video]")
            || matches!(avail, "private" | "needs_auth" | "subscriber_only" | "premium_only")
        {
            skipped += 1;
            continue;
        }
        let title = if t.trim().is_empty() { id.to_string() } else { clip(t, MAX_TITLE) };
        entries.push(Entry { id: id.to_string(), title });
    }
    Ok((title, entries, skipped))
}

/// 在背景讀取播放清單。`cancel` 設為 true 時結束 yt-dlp 並放棄結果。
pub fn spawn_fetch(
    gen: u64,
    list: ListRef,
    ytdlp: PathBuf,
    deno: Option<PathBuf>,
    cookies: Vec<String>,
    cancel: Arc<AtomicBool>,
    tx: Sender<Fetched>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = std::thread::Builder::new().name("ytlist".into()).spawn(move || {
        let t0 = Instant::now();
        let cap = list.cap();
        // 沒有正在播的影片時,先讀第一頁讓使用者馬上開始看;滿一頁才需要再讀完整清單
        let two_phase = list.video.is_none() && cap > FIRST_PAGE;
        let phases: &[(usize, bool)] = if two_phase { &[(FIRST_PAGE, true), (cap, false)] } else { &[(cap, false)] };
        for &(limit, partial) in phases {
            let mut res = run_ytdlp(&list, limit, &ytdlp, deno.as_deref(), &cookies, &cancel).and_then(|json| parse_listing(&json, limit));
            // 帶登入狀態失敗(讀不到瀏覽器的登入資料等):改用未登入再讀一次
            if res.is_err() && !cookies.is_empty() && !cancel.load(Ordering::Acquire) {
                crate::dbg_t(&format!("yt playlist with cookies failed, retrying without: {:?}", res.as_ref().err()));
                res = run_ytdlp(&list, limit, &ytdlp, deno.as_deref(), &[], &cancel).and_then(|json| parse_listing(&json, limit));
            }
            if cancel.load(Ordering::Acquire) {
                return; // 使用者已經開了別的東西
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            // 第一頁就讀完了(清單不滿一頁)或失敗:不必再讀第二次
            let complete = match &res {
                Ok((_, entries, skipped)) => entries.len() + skipped < limit,
                Err(_) => true,
            };
            let partial = partial && !complete;
            let msg = match res {
                Ok((title, entries, skipped)) => Fetched { gen, list: list.clone(), title, entries, skipped, error: None, ms, partial },
                Err(e) => Fetched {
                    gen,
                    list: list.clone(),
                    title: String::new(),
                    entries: Vec::new(),
                    skipped: 0,
                    error: Some(e),
                    ms,
                    partial: false,
                },
            };
            let _ = tx.send(msg);
            wake();
            if !partial {
                return;
            }
        }
    });
}

fn run_ytdlp(list: &ListRef, limit: usize, ytdlp: &Path, deno: Option<&Path>, cookies: &[String], cancel: &Arc<AtomicBool>) -> Result<Vec<u8>, String> {
    let mut args: Vec<String> =
        ["--ignore-config", "--no-warnings", "--flat-playlist", "--yes-playlist", "-J"].iter().map(|s| s.to_string()).collect();
    args.push("--playlist-end".into());
    args.push(limit.to_string());
    args.extend(cookies.iter().cloned());
    run_tool(ytdlp, args, deno, &list.source_url(), cancel)
}

/// Windows Job Object:舊的單一執行檔 yt-dlp.exe 是「啟動器 + 實際執行的子行程」兩個行程,
/// 只結束啟動器時子行程會留下來繼續跑(實測);免解壓版是一個行程,但它也會再啟動 deno。把每次啟動的 yt-dlp 放進自己的 job,
/// 要結束時整個 job 一起結束;設了 KILL_ON_JOB_CLOSE,就算播放器當掉,handle 關閉時
/// Windows 也會把裡面的行程全部結束。
#[cfg(windows)]
pub(crate) struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    pub(crate) fn for_child(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
                && AssignProcessToJobObject(h, child.as_raw_handle() as _) != 0;
            if !ok {
                CloseHandle(h);
                return None;
            }
            Some(Self(h))
        }
    }

    pub(crate) fn terminate(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // KILL_ON_JOB_CLOSE:還留在 job 裡的行程(例如沒結束的子行程)會一起結束
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// 一次啟動的 yt-dlp(含它的子行程)
struct ProcTree {
    child: Mutex<Child>,
    #[cfg(windows)]
    job: Option<Job>,
}

impl ProcTree {
    fn kill(&self) {
        #[cfg(windows)]
        if let Some(j) = &self.job {
            j.terminate();
            return;
        }
        if let Ok(mut c) = self.child.try_lock() {
            let _ = c.kill();
        }
    }
}

/// 執行中的 yt-dlp。程式結束時同步結束它們:背景執行緒在程式結束時來不及處理取消,
/// 不這樣做的話,結束時正在預先解析的 yt-dlp 會留在背景繼續跑
static RUNNING: Mutex<Vec<(u64, Arc<ProcTree>)>> = Mutex::new(Vec::new());
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 登記一個執行中的 yt-dlp;離開作用域(執行結束)時自動取消登記
struct Registered(u64);

impl Registered {
    fn new(tree: Arc<ProcTree>) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut v) = RUNNING.lock() {
            v.push((id, tree));
        }
        Self(id)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        if let Ok(mut v) = RUNNING.lock() {
            v.retain(|(i, _)| *i != self.0);
        }
    }
}

/// 結束所有還在執行的 yt-dlp(程式結束時呼叫)
pub fn kill_all() {
    let list: Vec<Arc<ProcTree>> = RUNNING.lock().map(|v| v.iter().map(|(_, t)| t.clone()).collect()).unwrap_or_default();
    for t in list {
        t.kill();
    }
}

/// 執行 yt-dlp:`args` 之後接 JavaScript 執行環境設定,最後是 `-- <url>`。
/// 絕對路徑、參數陣列(不經過 shell)、工作目錄是 yt-dlp 所在資料夾、有逾時與取消、輸出有大小上限。
pub(crate) fn run_tool(ytdlp: &Path, args: Vec<String>, deno: Option<&Path>, url: &str, cancel: &Arc<AtomicBool>) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(ytdlp);
    cmd.args(&args);
    // 錯誤訊息用 UTF-8(否則中文 Windows 上會是 cp950,解碼成亂碼)
    cmd.env("PYTHONIOENCODING", "utf-8");
    // JavaScript 執行環境:只用附帶的 deno,不讓 yt-dlp 自己搜尋(會找工作目錄)
    match deno {
        Some(d) => {
            cmd.arg("--js-runtimes").arg(format!("deno:{}", d.display()));
        }
        None => {
            cmd.arg("--no-js-runtimes");
        }
    }
    cmd.arg("--").arg(url);
    if let Some(dir) = ytdlp.parent() {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::util::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| tf!("無法執行 yt-dlp: {e}", "Can't run yt-dlp: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let tree = Arc::new(ProcTree {
        #[cfg(windows)]
        job: Job::for_child(&child),
        child: Mutex::new(child),
    });
    let _reg = Registered::new(tree.clone());

    // 逾時或取消時結束 yt-dlp(讀取端隨之讀到結尾)
    let done = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    {
        let (tree, done, timed_out, cancel) = (tree.clone(), done.clone(), timed_out.clone(), cancel.clone());
        let _ = std::thread::Builder::new().name("ytlist-watch".into()).spawn(move || {
            let t0 = Instant::now();
            while !done.load(Ordering::Acquire) {
                let over = t0.elapsed() >= TIMEOUT;
                if over || cancel.load(Ordering::Acquire) {
                    timed_out.store(over, Ordering::Release);
                    tree.kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    // stderr 另外讀(避免管道塞滿讓 yt-dlp 卡住),只保留最後一段當錯誤訊息
    let err_thread = stderr.map(|mut e| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut e).take(256 * 1024).read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf).to_string();
            text.lines().rfind(|l| !l.trim().is_empty()).map(|l| clip(l, 300)).unwrap_or_default()
        })
    });
    let mut out = Vec::new();
    let too_big = match stdout {
        Some(o) => {
            let _ = o.take(MAX_JSON + 1).read_to_end(&mut out);
            out.len() as u64 > MAX_JSON
        }
        None => false,
    };
    if too_big {
        tree.kill();
    }
    let status = tree.child.lock().ok().and_then(|mut c| c.wait().ok());
    done.store(true, Ordering::Release);
    let err_line = err_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    if cancel.load(Ordering::Acquire) {
        return Err(t!("已取消", "Cancelled").into());
    }
    if timed_out.load(Ordering::Acquire) {
        return Err(t!("yt-dlp 執行逾時", "yt-dlp timed out").into());
    }
    if too_big {
        return Err(t!("yt-dlp 輸出的資料過大", "yt-dlp's output is too large").into());
    }
    if !status.map(|s| s.success()).unwrap_or(false) || out.is_empty() {
        return Err(if err_line.is_empty() { t!("yt-dlp 執行失敗", "yt-dlp failed").into() } else { err_line });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 預先解析清單中的下一部
// ---------------------------------------------------------------------------
//
// 每部 YouTube 影片開始前,mpv 的 ytdl hook 要執行 yt-dlp 完整解析(實測 6.6~9.2 秒,
// 在播放器裡從開啟到第一個畫面約 11 秒)。目前這部開始播之後,先在背景用相同的參數解析下一部,
// 結果存成檔案;切換到下一部時,讓 ytdl hook 帶上 `--load-info-json <檔案>`,yt-dlp 就不必
// 再連網解析(實測 2.3 秒,幾乎只剩 yt-dlp 本身的啟動時間)。

/// 預先解析的結果最多沿用多久。YouTube 的串流網址約 6 小時後失效,留一半餘裕
pub const PREFETCH_MAX_AGE: Duration = Duration::from_secs(3 * 3600);

/// 結果檔放的資料夾:%LOCALAPPDATA%\SimplePlayer\yt-prefetch(只有目前使用者可存取)
pub fn prefetch_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    }?;
    let dir = base.join(if cfg!(windows) { "SimplePlayer" } else { "simpleplayer" }).join("yt-prefetch");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// 結果檔名:`<本程式 PID>-<影片ID>.info.json`。開新視窗模式下會有多個播放器同時使用這個資料夾,
/// 檔名帶 PID,各自只清自己的
pub fn prefetch_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{}-{id}.info.json", std::process::id()))
}

/// 章節檔(直接開啟時交給 mpv 的 chapters-file):`<PID>-<影片ID>.chapters.txt`
pub fn chapters_file(info: &Path) -> PathBuf {
    let name = info.file_name().and_then(|n| n.to_str()).unwrap_or("x.info.json");
    info.with_file_name(format!("{}.chapters.txt", name.trim_end_matches(".info.json")))
}

fn is_prefetch_file(name: &str) -> bool {
    name.ends_with(".info.json")
        || name.ends_with(".info.tmp")
        || name.ends_with(".chapters.txt")
        || (name.starts_with("bili-ck-") && name.ends_with(".tmp"))
        || (name.starts_with("bili-handoff-") && name.ends_with(".json"))
}

/// 刪除本程式的結果檔(`keep` 除外)。結果檔含有綁定本機 IP 的串流網址,用完就清掉
pub fn clear_prefetch_dir(keep: &[PathBuf]) {
    let Some(dir) = prefetch_dir() else { return };
    let prefix = format!("{}-", std::process::id());
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let ours = p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with(&prefix) && is_prefetch_file(n)).unwrap_or(false);
            if ours && !keep.contains(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// 刪除其他播放器留下的結果檔:已經過期的,或建立它的播放器已經不在執行的
/// (程式異常結束、被強制關閉時沒清掉的)
pub fn clear_stale_prefetch() {
    let Some(dir) = prefetch_dir() else { return };
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            if !is_prefetch_file(&name) {
                continue;
            }
            let stale = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|age| age > PREFETCH_MAX_AGE).unwrap_or(true);
            let owner_gone = if name.starts_with("bili-handoff-") {
                false
            } else {
                let pid_str = name.strip_prefix("bili-ck-").unwrap_or(&name);
                pid_str.split('-').next().and_then(|p| p.parse::<u32>().ok()).map(|pid| !process_alive(pid)).unwrap_or(true)
            };
            if stale || owner_gone {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// 和 mpv 的 ytdl hook 相同的參數(格式、字幕),預先解析的結果才會和它自己解析的一樣
fn prefetch_args(format: &str) -> Vec<String> {
    [
        "--no-warnings",
        "-J",
        "--flat-playlist",
        "--sub-format",
        "ass/srt/best",
        "--format",
        format,
        "--sub-langs",
        crate::features::YT_SUB_LANGS,
        "--extractor-args",
        &crate::features::yt_extractor_args(),
        "--write-auto-subs",
        "--write-srt",
        "--no-playlist",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// 檢查預先解析的結果:必須是這部影片(ID 相符)、是單一影片、有可用的格式
pub fn validate_info(json: &[u8], id: &str) -> Result<(), String> {
    if json.len() as u64 > MAX_JSON {
        return Err(t!("資料過大", "The data is too large").into());
    }
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|_| t!("不是有效的 JSON", "Not valid JSON").to_string())?;
    if v.get("id").and_then(|i| i.as_str()) != Some(id) {
        return Err(t!("影片 ID 不符", "Video ID mismatch").into());
    }
    if let Some(t) = v.get("_type").and_then(|t| t.as_str()) {
        if t != "video" {
            return Err(tf!("不是單一影片({t})", "Not a single video ({t})"));
        }
    }
    if v.get("formats").and_then(|f| f.as_array()).map(|f| f.is_empty()).unwrap_or(true) {
        return Err(t!("沒有可用的格式", "No usable formats").into());
    }
    Ok(())
}

/// 在背景預先解析一部影片,成功後把結果寫到 `file`,再把 `ready` 設為 true。
/// `cancel` 設為 true 時結束 yt-dlp 並放棄(使用者跳到別部、或換了畫質)。
#[allow(clippy::too_many_arguments)]
pub fn spawn_prefetch(
    id: String,
    file: PathBuf,
    format: String,
    ytdlp: PathBuf,
    deno: Option<PathBuf>,
    cookies: Vec<String>,
    ready: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new().name("yt-prefetch".into()).spawn(move || {
        // 不管怎麼結束都標記「已結束」(下一個預先解析才會開始)
        struct Done(Arc<AtomicBool>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _done = Done(done);
        let t0 = Instant::now();
        let mut args = prefetch_args(&format);
        args.extend(cookies);
        let res = run_tool(&ytdlp, args, deno.as_deref(), &watch_url(&id), &cancel)
            .and_then(|json| validate_info(&json, &id).map(|_| json));
        if cancel.load(Ordering::Acquire) {
            return;
        }
        match res {
            Ok(json) => {
                // 先寫暫存檔再改名,ytdl hook 不會讀到寫一半的檔案
                let tmp = file.with_extension("tmp"); // xxx.info.json → xxx.info.tmp
                if std::fs::write(&tmp, &json).is_ok() && std::fs::rename(&tmp, &file).is_ok() {
                    ready.store(true, Ordering::Release);
                    crate::dbg_t(&format!("yt prefetch ready: {id} in {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0));
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
            Err(e) => crate::dbg_t(&format!("yt prefetch failed: {id}: {e}")),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_playlist_urls() {
        let r = parse_url("https://www.youtube.com/playlist?list=PLabcDEF_123-x").unwrap();
        assert_eq!(r, ListRef { list: "PLabcDEF_123-x".into(), video: None, music: false });
        let r = parse_url("https://youtube.com/watch?v=dQw4w9WgXcQ&list=PL123&index=3").unwrap();
        assert_eq!(r.video.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(r.list, "PL123");
        let r = parse_url("https://youtu.be/dQw4w9WgXcQ?list=RDdQw4w9WgXcQ").unwrap();
        assert!(r.is_mix());
        assert_eq!(r.video.as_deref(), Some("dQw4w9WgXcQ"));
        let r = parse_url("HTTPS://MUSIC.YouTube.com/playlist?list=OLAK5uy_abc#frag").unwrap();
        assert_eq!(r.list, "OLAK5uy_abc"); // ID 保留原本大小寫
        assert!(parse_url("https://m.youtube.com/watch?v=dQw4w9WgXcQ&list=PL1").is_some());
    }

    #[test]
    fn rejects_non_playlist_or_untrusted() {
        assert!(parse_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_none()); // 沒有 list
        assert!(parse_url("https://evil.com/playlist?list=PL123").is_none());
        assert!(parse_url("https://youtube.com.evil.com/playlist?list=PL123").is_none());
        assert!(parse_url("https://user@youtube.com/playlist?list=PL123").is_none());
        assert!(parse_url("https://youtube.com:8080/playlist?list=PL123").is_none());
        assert!(parse_url("ftp://youtube.com/playlist?list=PL123").is_none());
        assert!(parse_url("file:///C:/x?list=PL123").is_none());
        assert!(parse_url("https://youtube.com/playlist?list=PL%2F..").is_none());
        assert!(parse_url("https://youtube.com/playlist?list=PL 1").is_none());
        assert!(parse_url("https://youtube.com/playlist?list=").is_none());
        // 影片 ID 格式不對時忽略影片,只保留清單
        assert_eq!(parse_url("https://youtube.com/watch?v=short&list=PL1").unwrap().video, None);
    }

    #[test]
    fn builds_urls_from_ids_only() {
        let r = ListRef { list: "RDabc".into(), video: Some("dQw4w9WgXcQ".into()), music: false };
        assert_eq!(r.source_url(), "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDabc");
        let r = ListRef { list: "PLx".into(), video: Some("dQw4w9WgXcQ".into()), music: false };
        assert_eq!(r.source_url(), "https://www.youtube.com/playlist?list=PLx");
        assert_eq!(watch_url("dQw4w9WgXcQ"), "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        let m = parse_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVMdQw4w9WgXcQ").unwrap();
        assert!(m.music);
        assert_eq!(m.watch("lYBUbBu4W08"), "https://music.youtube.com/watch?v=lYBUbBu4W08");
        assert!(!parse_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL1").unwrap().music);
    }

    #[test]
    fn listing_validates_entries() {
        let json = br#"{"title":"My list\u0007","entries":[
            {"id":"aaaaaaaaaaa","title":"One","ie_key":"Youtube","url":"file:///etc/passwd"},
            {"id":"bad id!","title":"Bad"},
            {"id":"bbbbbbbbbbb","title":"[Private video]"},
            {"id":"ccccccccccc","title":"Gone","availability":"needs_auth"},
            {"id":"ddddddddddd","title":"Other site","ie_key":"Generic"},
            {"id":"eeeeeeeeeee","title":""},
            {"id":"fffffffffff","title":"Six"}
        ]}"#;
        let (title, entries, skipped) = parse_listing(json, 100).unwrap();
        assert_eq!(title, "My list"); // 控制字元已移除
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["aaaaaaaaaaa", "eeeeeeeeeee", "fffffffffff"]);
        assert_eq!(entries[1].title, "eeeeeeeeeee"); // 沒有標題時用 ID
        assert_eq!(skipped, 4);
        // 筆數上限
        let (_, capped, _) = parse_listing(json, 2).unwrap();
        assert_eq!(capped.len(), 2);
        // 不是清單 / 不是 JSON
        assert!(parse_listing(br#"{"title":"video"}"#, 10).is_err());
        assert!(parse_listing(b"not json", 10).is_err());
    }

    #[test]
    fn prefetched_info_is_validated() {
        let ok = br#"{"id":"aaaaaaaaaaa","_type":"video","formats":[{"format_id":"18"}]}"#;
        assert!(validate_info(ok, "aaaaaaaaaaa").is_ok());
        assert!(validate_info(ok, "bbbbbbbbbbb").is_err()); // 別部影片的結果
        assert!(validate_info(br#"{"id":"aaaaaaaaaaa","formats":[]}"#, "aaaaaaaaaaa").is_err());
        assert!(validate_info(br#"{"id":"aaaaaaaaaaa","_type":"playlist","formats":[{}]}"#, "aaaaaaaaaaa").is_err());
        assert!(validate_info(b"not json", "aaaaaaaaaaa").is_err());
        // 沒有 _type 也接受(yt-dlp 的單一影片輸出不一定有)
        assert!(validate_info(br#"{"id":"aaaaaaaaaaa","formats":[{}]}"#, "aaaaaaaaaaa").is_ok());
    }

    #[test]
    fn long_titles_are_clipped() {
        let long = "長".repeat(500);
        let json = format!(r#"{{"title":"{long}","entries":[{{"id":"aaaaaaaaaaa","title":"{long}"}}]}}"#);
        let (title, entries, _) = parse_listing(json.as_bytes(), 10).unwrap();
        assert_eq!(title.chars().count(), MAX_TITLE + 1);
        assert_eq!(entries[0].title.chars().count(), MAX_TITLE + 1);
    }
}
