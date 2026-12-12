//! 本機字幕翻譯(離線、免費):llama.cpp(Vulkan 版)執行 Gemma 4 E4B。
//!
//! ‧ 下載:固定版本(llama.cpp b12503、Gemma 4 E4B 指定 commit),網址與 SHA-256 寫死在程式裡,
//!   邊下載邊計算雜湊,不符就刪掉;中斷後可以續傳。
//! ‧ 執行:llama-server 只聽 127.0.0.1、每次啟動用隨機的 API 金鑰(其他程式無法借用),
//!   放進 Job Object(播放器結束或當掉時一起結束),閒置 5 分鐘自動關閉以釋放顯示卡記憶體。
//! ‧ 翻譯:從目前播放的位置開始,一次 10 句往後翻;邊翻邊更新字幕檔(mpv sub-reload),
//!   跳到別的時間點就從那裡繼續。進度存在快取,下次開同一部影片接著翻。

use crate::{dbg_t, subs, translate};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LLAMA_URL: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12503/llama-b12503-bin-win-vulkan-x64.zip";
const LLAMA_SHA256: &str = "6c83027548f989a4d5c9502b31b580dc5e1254998bd49c1d78e85f316900d118";
const LLAMA_SIZE: u64 = 38_603_975;
const MODEL_FILE: &str = "gemma-4-E4B_q4_0-it.gguf";
const MODEL_URL: &str =
    "https://huggingface.co/google/gemma-4-E4B-it-qat-q4_0-gguf/resolve/4b4a2c1d584be7264f87aac328a1bc739ce81b6c/gemma-4-E4B_q4_0-it.gguf";
const MODEL_SHA256: &str = "676c35070db6dbe52f93e9c864ee0fba4eddea94b9c875d9cb10daff453fbaee";
const MODEL_SIZE: u64 = 5_154_941_280;
pub const MODEL_LABEL: &str = "Gemma 4 E4B";
/// 下載量(GB,給介面顯示)
pub const DOWNLOAD_GB: f64 = (LLAMA_SIZE + MODEL_SIZE) as f64 / 1e9;
/// 快取檔名用的引擎代號(換模型時改這個,舊的翻譯就不會被沿用)
const ENGINE_TAG: &str = "g4e4b";
/// 一次送給模型的句數
const BATCH: usize = 10;
/// 閒置多久關閉翻譯引擎(釋放顯示卡記憶體)
const IDLE_STOP: Duration = Duration::from_secs(300);

/// %LOCALAPPDATA%\SimplePlayer\local-translate
pub fn base_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    Some(base.join("SimplePlayer").join("local-translate"))
}

fn server_exe(base: &Path) -> PathBuf {
    base.join("llama").join("llama-server.exe")
}

fn model_path(base: &Path) -> PathBuf {
    base.join(MODEL_FILE)
}

/// 安裝完成的標記(下載並驗證過雜湊才會寫;避免每次開啟都重新計算 5 GB 的雜湊)
fn marker(base: &Path) -> PathBuf {
    base.join("installed.txt")
}

pub fn installed() -> bool {
    let Some(b) = base_dir() else { return false };
    let marker_ok = std::fs::read_to_string(marker(&b)).map(|s| s.contains(MODEL_SHA256) && s.contains(LLAMA_SHA256)).unwrap_or(false);
    marker_ok && server_exe(&b).is_file() && std::fs::metadata(model_path(&b)).map(|m| m.len() == MODEL_SIZE).unwrap_or(false)
}

/// 刪除已下載的引擎與模型
pub fn uninstall() -> Result<(), String> {
    stop_server();
    let b = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    if b.exists() {
        std::fs::remove_dir_all(&b).map_err(|e| tf!("無法刪除:{e}", "Can't delete: {e}"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 下載
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Install {
    pub phase: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    pub finished: bool,
}

pub struct InstallJob {
    pub state: Mutex<Install>,
    pub cancel: AtomicBool,
}

pub fn spawn_install(wake: Arc<dyn Fn() + Send + Sync>) -> Arc<InstallJob> {
    let job = Arc::new(InstallJob { state: Mutex::new(Install::default()), cancel: AtomicBool::new(false) });
    let j = job.clone();
    let _ = std::thread::Builder::new().name("local-tr-install".into()).spawn(move || {
        let res = install(&j, &wake);
        if let Ok(mut s) = j.state.lock() {
            s.finished = true;
            if let Err(e) = res {
                s.error = Some(e);
            }
        }
        wake();
    });
    job
}

fn install(job: &InstallJob, wake: &Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
    let base = base_dir().ok_or(t!("找不到 LOCALAPPDATA 資料夾", "LOCALAPPDATA folder not found"))?;
    std::fs::create_dir_all(&base).map_err(|e| tf!("無法建立資料夾:{e}", "Can't create the folder: {e}"))?;
    let _ = std::fs::remove_file(marker(&base));
    stop_server();
    // 1. llama.cpp(Vulkan 版,約 37 MB)
    let zip = base.join("llama.zip");
    download(job, wake, t!("下載翻譯引擎(llama.cpp)", "Downloading the translation engine (llama.cpp)"), LLAMA_URL, &zip, LLAMA_SHA256, LLAMA_SIZE)?;
    set_phase(job, wake, t!("解壓縮翻譯引擎…", "Extracting the translation engine…"), 0, 0);
    let tmp = base.join("llama.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // Windows 內建的 tar.exe(bsdtar)可以解 zip;用完整路徑,不從 PATH 找
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("tar.exe");
    let mut cmd = Command::new(&tar);
    cmd.arg("-xf").arg(&zip).arg("-C").arg(&tmp).stdout(Stdio::null()).stderr(Stdio::null());
    no_window(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    if !ok || !tmp.join("llama-server.exe").is_file() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(t!("解壓縮翻譯引擎失敗", "Extracting the translation engine failed").into());
    }
    let dest = base.join("llama");
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| tf!("無法安裝翻譯引擎:{e}", "Can't install the translation engine: {e}"))?;
    let _ = std::fs::remove_file(&zip);
    // 2. 模型(約 5.2 GB)
    download(job, wake, t!("下載翻譯模型(Gemma 4 E4B)", "Downloading the translation model (Gemma 4 E4B)"), MODEL_URL, &model_path(&base), MODEL_SHA256, MODEL_SIZE)?;
    std::fs::write(marker(&base), format!("llama.cpp b12503 vulkan {LLAMA_SHA256}\n{MODEL_FILE} {MODEL_SHA256}\n")).map_err(|e| e.to_string())?;
    set_phase(job, wake, t!("完成", "Done"), MODEL_SIZE, MODEL_SIZE);
    Ok(())
}

pub(crate) fn set_phase(job: &InstallJob, wake: &Arc<dyn Fn() + Send + Sync>, phase: &str, done: u64, total: u64) {
    if let Ok(mut s) = job.state.lock() {
        s.phase = phase.into();
        s.done = done;
        s.total = total;
    }
    wake();
}

/// 下載到 dest(先寫 dest.part,可續傳),邊下載邊算 SHA-256;大小或雜湊不符就刪除
pub(crate) fn download(job: &InstallJob, wake: &Arc<dyn Fn() + Send + Sync>, phase: &str, url: &str, dest: &Path, sha: &str, size: u64) -> Result<(), String> {
    if std::fs::metadata(dest).map(|m| m.len() == size).unwrap_or(false) && file_sha256(dest, job)? == sha {
        return Ok(()); // 已經有正確的檔案(例如重新安裝)
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let mut hasher = Sha256::new();
    let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have >= size {
        let _ = std::fs::remove_file(&part);
        have = 0;
    }
    if have > 0 {
        // 續傳:先把已下載的部分算進雜湊
        set_phase(job, wake, &tf!("{phase}:檢查已下載的部分…", "{phase}: checking what's already downloaded…"), 0, have);
        let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 1 << 20];
        let mut n_done = 0u64;
        while n_done < have {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            n_done += n as u64;
            if job.cancel.load(Ordering::Relaxed) {
                return Err(t!("已取消", "Cancelled").into());
            }
        }
    }
    set_phase(job, wake, phase, have, size);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent("SimplePlayer")
        .build()
        .into();
    let mut req = agent.get(url);
    if have > 0 {
        req = req.header("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|e| tf!("無法連線:{e}", "Can't connect: {e}"))?;
    let status = resp.status().as_u16();
    let mut out = match status {
        206 if have > 0 => std::fs::OpenOptions::new().append(true).open(&part).map_err(|e| e.to_string())?,
        200 => {
            // 伺服器不支援續傳:從頭開始
            hasher = Sha256::new();
            have = 0;
            std::fs::File::create(&part).map_err(|e| e.to_string())?
        }
        _ => return Err(tf!("下載失敗(HTTP {status})", "Download failed (HTTP {status})")),
    };
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = have;
    let mut last = Instant::now();
    loop {
        if job.cancel.load(Ordering::Relaxed) {
            return Err(t!("已取消(下次會從中斷的地方繼續下載)", "Cancelled (the download resumes where it stopped next time)").into());
        }
        let n = reader.read(&mut buf).map_err(|e| tf!("下載中斷:{e}(下次會從中斷的地方繼續)", "Download interrupted: {e} (resumes where it stopped next time)"))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > size {
            drop(out);
            let _ = std::fs::remove_file(&part);
            return Err(t!("下載的檔案比預期大,已刪除", "The downloaded file is larger than expected and was deleted").into());
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| tf!("無法寫入(磁碟空間不足?):{e}", "Can't write (disk full?): {e}"))?;
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            if let Ok(mut s) = job.state.lock() {
                s.done = got;
            }
            wake();
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    if got != size {
        return Err(tf!("下載中斷({got} / {size} bytes),下次會從中斷的地方繼續", "Download interrupted ({got} / {size} bytes); resumes where it stopped next time"));
    }
    let digest = hex(&hasher.finalize());
    if digest != sha {
        let _ = std::fs::remove_file(&part);
        return Err(t!("檔案雜湊值不符(下載內容有誤或被竄改),已刪除", "File hash mismatch (corrupted or tampered download); deleted").into());
    }
    let _ = std::fs::remove_file(dest);
    std::fs::rename(&part, dest).map_err(|e| e.to_string())?;
    Ok(())
}

fn file_sha256(p: &Path, job: &InstallJob) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if job.cancel.load(Ordering::Relaxed) {
            return Err(t!("已取消", "Cancelled").into());
        }
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

// ---------------------------------------------------------------------------
// 翻譯引擎(llama-server)
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    #[cfg(windows)]
    _job: Option<crate::ytlist::Job>,
    port: u16,
    key: String,
    cpu_only: bool,
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);
/// 最後一次使用的時間(毫秒,從 EPOCH 起算)與進行中的請求數,給閒置關閉用
static LAST_USED: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static WATCHDOG: std::sync::Once = std::sync::Once::new();

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 隨機金鑰(作業系統的密碼學亂數)
pub(crate) fn random_key() -> String {
    let mut b = [0u8; 24];
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    }
    #[cfg(not(windows))]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut b);
        }
    }
    hex(&b)
}

/// 確保翻譯引擎在執行,回傳 (port, key)
fn ensure_server(cpu_only: bool) -> Result<(u16, String), String> {
    let mut g = SERVER.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
    if let Some(s) = g.as_mut() {
        let alive = matches!(s.child.try_wait(), Ok(None));
        if alive && s.cpu_only == cpu_only {
            LAST_USED.store(now_ms(), Ordering::Relaxed);
            return Ok((s.port, s.key.clone()));
        }
        let _ = s.child.kill();
        *g = None;
    }
    let base = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    if !installed() {
        return Err(t!("本機翻譯模型尚未下載", "The local translation model hasn't been downloaded").into());
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())?;
    let key = random_key();
    let log = std::fs::File::create(base.join("server.log")).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(server_exe(&base));
    cmd.arg("-m")
        .arg(model_path(&base))
        .args(["-c", "8192", "-np", "1", "--host", "127.0.0.1", "--port", &port.to_string(), "--no-webui"])
        .arg("--api-key")
        .arg(&key)
        .current_dir(base.join("llama"))
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    if cpu_only {
        cmd.args(["-ngl", "0"]);
    }
    no_window(&mut cmd);
    #[cfg(windows)]
    {
        // 低於一般優先順序:播放器(解碼、畫面)優先
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    let t0 = Instant::now();
    let mut child = cmd.spawn().map_err(|e| tf!("無法啟動翻譯引擎:{e}", "Can't start the translation engine: {e}"))?;
    #[cfg(windows)]
    let job = crate::ytlist::Job::for_child(&child);
    // 第一次使用顯示卡時要編譯著色器,可能超過一分鐘
    let agent = local_agent(Duration::from_secs(3));
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return Err(tf!("翻譯引擎啟動失敗(結束代碼 {:?},詳見 {})", "The translation engine failed to start (exit code {:?}; see {})", st.code(), base.join("server.log").display()));
        }
        if let Ok(r) = agent.get(&format!("http://127.0.0.1:{port}/health")).call() {
            if r.status().as_u16() == 200 {
                break;
            }
        }
        if t0.elapsed() > Duration::from_secs(240) {
            let _ = child.kill();
            return Err(t!("翻譯引擎啟動逾時", "The translation engine timed out while starting").into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    dbg_t(&format!("local translator ready in {:.1}s (cpu_only={cpu_only})", t0.elapsed().as_secs_f64()));
    LAST_USED.store(now_ms(), Ordering::Relaxed);
    *g = Some(Server {
        child,
        #[cfg(windows)]
        _job: job,
        port,
        key: key.clone(),
        cpu_only,
    });
    WATCHDOG.call_once(|| {
        let _ = std::thread::Builder::new().name("local-tr-idle".into()).spawn(|| loop {
            std::thread::sleep(Duration::from_secs(20));
            let idle = now_ms().saturating_sub(LAST_USED.load(Ordering::Relaxed));
            if ACTIVE.load(Ordering::Relaxed) == 0 && idle > IDLE_STOP.as_millis() as u64 && SERVER.lock().map(|g| g.is_some()).unwrap_or(false) {
                dbg_t("local translator idle, stopping");
                stop_server();
            }
        });
    });
    Ok((port, key))
}

/// 結束翻譯引擎(閒置、程式結束、刪除模型時)
pub fn stop_server() {
    if let Ok(mut g) = SERVER.lock() {
        if let Some(mut s) = g.take() {
            let _ = s.child.kill();
            let _ = s.child.wait();
        }
    }
}

pub(crate) fn local_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build().into()
}

/// 給翻譯模型的提示用(提示固定是中文,不隨介面語言改變)
fn lang_name(lang: &str) -> &'static str {
    match lang {
        "en" => r"英文",
        "ja" => r"日文",
        "ko" => r"韓文",
        _ => r"外語",
    }
}

/// 送一批字幕給模型。回傳每句的譯文(沒翻出來的是 None)
fn chat(port: u16, key: &str, lang: &str, asr: bool, lines: &[String], context: &[String]) -> Result<Vec<Option<String>>, String> {
    // 一句裡的換行用「 / 」表示,翻完再換回來
    let one = |s: &str| s.split('\n').map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" / ");
    let numbered: Vec<String> = lines.iter().enumerate().map(|(i, l)| format!("{}|{}", i + 1, one(l))).collect();
    let ctx = if context.is_empty() {
        String::new()
    } else {
        format!("前文(僅供參考,不要翻譯):\n{}\n\n", context.iter().map(|c| one(c)).collect::<Vec<_>>().join("\n"))
    };
    // 語音辨識字幕(YouTube 自動字幕):句子會跨行斷開、沒有標點、可能有錯字(實測:提示後模型會依上下文修正)
    let asr_note = if asr {
        "這些字幕是自動語音辨識產生的:句子常在行中間被切斷、沒有標點,也可能有辨識錯字。請依上下文理解並修正明顯的錯字,但每行只翻譯該行的內容,不要把內容挪到別行。"
    } else {
        ""
    };
    let system = format!(
        "你是專業的影視字幕翻譯。把使用者給的字幕逐行翻譯成台灣慣用的繁體中文,口語自然、簡潔,人名用音譯。{asr_note}\
每行輸出「編號|譯文」,行數與編號必須和原文完全一致,不要加任何說明。原文中的「 / 」代表換行,譯文也用「 / 」。"
    );
    let body = serde_json::json!({
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": format!("{ctx}請翻譯以下{}字幕:\n{}", lang_name(lang), numbered.join("\n"))},
        ],
        "temperature": 0.2,
        "max_tokens": 120 * lines.len() + 200,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    ACTIVE.fetch_add(1, Ordering::Relaxed);
    let res = local_agent(Duration::from_secs(300))
        .post(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .send(body.to_string());
    ACTIVE.fetch_sub(1, Ordering::Relaxed);
    LAST_USED.store(now_ms(), Ordering::Relaxed);
    let mut resp = res.map_err(|e| tf!("翻譯引擎沒有回應:{e}", "The translation engine didn't respond: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(4 << 20).read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(tf!("翻譯引擎錯誤 HTTP {status}", "Translation engine error HTTP {status}"));
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| t!("翻譯引擎回應格式錯誤", "The translation engine returned an invalid response"))?;
    let content = v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("");
    Ok(parse_numbered(content, lines.len()).into_iter().zip(lines).map(|(t, src)| t.filter(|t| !untranslated(src, t, lang))).collect())
}

/// 「編號|譯文」逐行解析
fn parse_numbered(content: &str, n: usize) -> Vec<Option<String>> {
    let mut out = vec![None; n];
    for line in content.lines() {
        let line = line.trim();
        let digits: String = line.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(idx) = digits.parse::<usize>() else { continue };
        let rest = line[digits.len()..].trim_start();
        let Some(rest) = rest.strip_prefix('|').or_else(|| rest.strip_prefix('｜')) else { continue };
        if idx >= 1 && idx <= n {
            let t = rest.trim().replace(" / ", "\n").replace(" /", "\n").replace("/ ", "\n");
            if !t.trim().is_empty() {
                out[idx - 1] = Some(t);
            }
        }
    }
    out
}

/// 模型偶爾會原文照抄:日文還有假名、韓文還有諺文、英文沒有任何中文字,就當作沒翻
fn untranslated(src: &str, out: &str, lang: &str) -> bool {
    if out.trim() == src.trim() {
        return true;
    }
    let kana = out.chars().filter(|c| matches!(*c as u32, 0x3041..=0x30FF)).count();
    let hangul = out.chars().filter(|c| matches!(*c as u32, 0xAC00..=0xD7A3 | 0x1100..=0x11FF)).count();
    let han = out.chars().filter(|c| matches!(*c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)).count();
    let latin = out.chars().filter(|c| c.is_ascii_alphabetic()).count();
    match lang {
        "ja" => kana > 0 && kana * 2 >= han,
        "ko" => hangul > 0,
        _ => han == 0 && latin >= 4,
    }
}

/// 翻譯一批,沒翻出來的整批重試一次、再逐句重試;還是不行就保留原文
fn translate_batch(port: u16, key: &str, lang: &str, asr: bool, lines: &[String], context: &[String]) -> Result<Vec<String>, String> {
    let mut got = chat(port, key, lang, asr, lines, context)?;
    if got.iter().filter(|x| x.is_none()).count() * 3 > lines.len() {
        let again = chat(port, key, lang, asr, lines, context)?;
        for (g, a) in got.iter_mut().zip(again) {
            if g.is_none() {
                *g = a;
            }
        }
    }
    for i in 0..lines.len() {
        if got[i].is_none() {
            let all: Vec<String> = context.iter().chain(lines[..i].iter()).cloned().collect();
            let ctx = all[all.len().saturating_sub(5)..].to_vec();
            got[i] = chat(port, key, lang, asr, &lines[i..=i], &ctx)?.into_iter().next().flatten();
        }
    }
    // 偶爾混入簡體字:統一轉成台灣用語(本來就是繁體的不受影響)
    Ok(got.into_iter().zip(lines).map(|(g, src)| g.map(|t| subs::to_taiwan(&t)).unwrap_or_else(|| src.clone())).collect())
}

/// 測試引擎:翻譯一句話
pub fn test(cpu_only: bool) -> Result<String, String> {
    let (port, key) = ensure_server(cpu_only)?;
    let r = translate_batch(port, &key, "en", false, &["Hello! This is a subtitle translation test.".to_string()], &[])?;
    Ok(r.into_iter().next().unwrap_or_default())
}

/// 翻譯幾句(Whisper 即時字幕用):`context` 是前文(僅供參考)。回傳和 `lines` 一樣多的譯文(沒翻出來的保留原文)
pub fn translate_lines(cpu_only: bool, lang: &str, asr: bool, lines: &[String], context: &[String]) -> Result<Vec<String>, String> {
    let _guard = JOB_LOCK.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
    let (port, key) = ensure_server(cpu_only)?;
    translate_batch(port, &key, lang, asr, lines, context)
}

/// 批次翻譯多行文字(供歌詞自動翻譯使用)
pub fn translate_lyrics_lines(lines: &[String], lang: &str, cpu_only: bool) -> Result<Vec<String>, String> {
    let _guard = JOB_LOCK.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
    let (port, key) = ensure_server(cpu_only)?;
    let mut out = Vec::with_capacity(lines.len());
    let mut ctx: Vec<String> = Vec::new();
    for chunk in lines.chunks(12) {
        let res = translate_batch(port, &key, lang, false, chunk, &ctx)?;
        out.extend(res);
        ctx = chunk[chunk.len().saturating_sub(4)..].to_vec();
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 字幕檔翻譯(從播放位置開始、邊翻邊更新)
// ---------------------------------------------------------------------------

pub fn final_path(src: &Path, lang: &str) -> Option<PathBuf> {
    subs::cache_file(src, &format!("lt-{lang}-{ENGINE_TAG}"))
}

/// 一次只跑一個翻譯工作(共用一個引擎)
static JOB_LOCK: Mutex<()> = Mutex::new(());

pub enum Update {
    /// 字幕檔已更新(第一次:加入字幕軌;之後:重新載入)
    Partial { path: PathBuf, done: usize, total: usize },
    Finished { path: PathBuf },
}

/// 播放位置(秒,f64 的位元)由 UI 每個畫面更新;alive() 回傳 false(換片)就停下來,進度保留
pub fn translate_file(src: &Path, lang: &str, asr: bool, cpu_only: bool, pos: &AtomicU64, alive: &dyn Fn() -> bool, report: &mut dyn FnMut(Update)) -> Result<(), String> {
    let fin = final_path(src, lang).ok_or(t!("無法建立快取", "Can't create the cache"))?;
    if fin.is_file() {
        let _ = std::fs::File::options().append(true).open(&fin).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        report(Update::Finished { path: fin });
        return Ok(());
    }
    let partial = subs::cache_file(src, &format!("lt-{lang}-{ENGINE_TAG}-partial")).ok_or(t!("無法建立快取", "Can't create the cache"))?;
    let state_path = PathBuf::from(format!("{}.json", partial.display()));
    let text = subs::read_sub_text(src).ok_or(t!("無法讀取字幕檔", "Can't read the subtitle file"))?;
    let ass = matches!(src.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("ass" | "ssa"));
    let parsed = translate::parse(&text, ass);
    let total = parsed.len();
    if total == 0 {
        return Err(t!("字幕檔裡沒有可以翻譯的文字", "The subtitle file has no text to translate").into());
    }
    let texts = parsed.texts();
    let starts = parsed.starts();
    // 上次翻到一半的進度
    let mut done: Vec<Option<String>> = std::fs::read(&state_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Option<String>>>(&b).ok())
        .filter(|v| v.len() == total)
        .unwrap_or_else(|| vec![None; total]);

    let _guard = JOB_LOCK.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
    if !alive() {
        return Ok(());
    }
    let (port, key) = ensure_server(cpu_only)?;
    loop {
        if !alive() {
            return Ok(()); // 換片了:進度已存檔,下次接著翻
        }
        let Some(i) = next_index(&done, &starts, f64::from_bits(pos.load(Ordering::Relaxed))) else { break };
        let mut end = i;
        while end < total && end - i < BATCH && done[end].is_none() {
            end += 1;
        }
        let ctx: Vec<String> = texts[i.saturating_sub(5)..i].to_vec();
        let t0 = Instant::now();
        let out = translate_batch(port, &key, lang, asr, &texts[i..end], &ctx)?;
        dbg_t(&format!("local translate {}..{} of {total} in {:.2}s", i, end, t0.elapsed().as_secs_f64()));
        for (k, t) in out.into_iter().enumerate() {
            done[i + k] = Some(t);
        }
        let n_done = done.iter().filter(|d| d.is_some()).count();
        write_sub(&partial, &parsed.rebuild(&done.iter().map(|d| d.clone().unwrap_or_default()).collect::<Vec<_>>()))?;
        let _ = std::fs::write(&state_path, serde_json::to_vec(&done).unwrap_or_default());
        report(Update::Partial { path: partial.clone(), done: n_done, total });
    }
    let all: Vec<String> = done.into_iter().map(|d| d.unwrap_or_default()).collect();
    write_sub(&fin, &parsed.rebuild(&all))?;
    let _ = std::fs::remove_file(&state_path);
    report(Update::Finished { path: fin });
    Ok(())
}

/// 下一批從哪裡開始:播放位置前 2 秒之後第一句還沒翻的;後面都翻完了就從頭找
fn next_index(done: &[Option<String>], starts: &[f64], pos: f64) -> Option<usize> {
    let from = starts.iter().position(|&s| s >= pos - 2.0).unwrap_or(starts.len());
    (from..done.len()).chain(0..from).find(|&k| done[k].is_none())
}

fn write_sub(path: &Path, content: &str) -> Result<(), String> {
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(content.as_bytes());
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// 顯示用:下載進度文字
pub fn progress_text(s: &Install) -> String {
    if s.total > 0 {
        format!("{}:{:.1} / {:.1} GB({:.0}%)", s.phase, s.done as f64 / 1e9, s.total as f64 / 1e9, s.done as f64 * 100.0 / s.total as f64)
    } else {
        s.phase.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_output_parsing() {
        let r = parse_numbered("1|你好\n2｜我們走吧 / 快點\n說明文字\n4|超出範圍", 3);
        assert_eq!(r, vec![Some("你好".into()), Some("我們走吧\n快點".into()), None]);
    }

    #[test]
    fn copied_source_is_rejected() {
        assert!(untranslated("ちょっと待って", "ちょっと待って、本気?", "ja"));
        assert!(!untranslated("ちょっと待って", "等一下", "ja"));
        assert!(untranslated("미아야!", "미아야！這裡", "ko"));
        assert!(untranslated("Hello there", "Hello there friend", "en"));
        assert!(!untranslated("OK.", "好。", "en"));
    }

    #[test]
    fn next_batch_follows_playhead() {
        let starts = vec![0.0, 10.0, 20.0, 30.0];
        let mut done = vec![None, None, None, None];
        assert_eq!(next_index(&done, &starts, 21.0), Some(2));
        done[2] = Some("x".into());
        done[3] = Some("x".into());
        assert_eq!(next_index(&done, &starts, 21.0), Some(0));
        done[0] = Some("x".into());
        done[1] = Some("x".into());
        assert_eq!(next_index(&done, &starts, 21.0), None);
    }
}
