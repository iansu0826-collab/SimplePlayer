//! Whisper 即時字幕(離線、免費):whisper.cpp 把影片的聲音轉成文字,再交給本機的 Gemma(localtr)翻成繁體中文。
//!
//! 流程(都在背景執行緒,不影響播放):
//! 1. 第二個 libmpv 實例(`ao=pcm`,16 kHz 單聲道 16-bit)把聲音解碼成原始 PCM 檔。`ao=pcm` 不受播放速度限制,
//!    本機檔案幾秒就解完整部;串流(ytdl)也一樣開網址,所以本機與串流走同一條路。
//!    領先轉寫位置太遠時暫停解碼,不會一路解到結尾。
//! 2. 從播放位置開始,每 30 秒一個視窗(第一個視窗只有 10 秒,讓字幕盡快出現)交給 whisper-server(只聽 127.0.0.1、
//!    模型常駐、閒置 5 分鐘自動關閉),VAD(Silero)先把沒有人聲的部分去掉,減少幻聽。
//!    視窗尾端可能被切斷的句子留到下一個視窗重轉。
//! 3. 結果寫成單一個 SRT 字幕軌(原文、譯文,或「譯文 / 原文」雙行),透過 `SubJobDone` 加入 mpv,之後每次更新用 sub-reload。
//! 4. 翻譯另一個執行緒:從播放位置附近的句子開始,每 10 句送給 Gemma(`localtr::translate_lines`)。
//! 5. 已轉寫的範圍(coverage)與句子存在快取:同一部影片再開時直接有字幕;跳到別的時間點就從那裡開始轉。
//!
//! 引擎(whisper.cpp v1.8.2 的 CPU 版)、模型與 VAD 固定版本,網址與 SHA-256 寫死,下載後驗證,可續傳。

use crate::{dbg_t, localtr, mpv, subs};
use eframe::egui;
use serde::{Deserialize, Serialize};

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// 設定檔裡的 Whisper 設定(Settings.whisper)
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Cfg {
    /// 模型代號(MODELS 裡的 key)
    pub model: String,
    /// 語音語言:"auto" 或語言代碼(en / ja / ko / zh …)
    pub lang: String,
    /// 用本機 Gemma 翻成繁體中文(中文語音不翻)
    pub translate: bool,
    /// "tr" 只顯示譯文 / "both" 譯文在上、原文在下 / "orig" 只顯示原文
    pub display: String,
    /// 影片沒有任何字幕時自動開始
    pub auto: bool,
}

impl Default for Cfg {
    fn default() -> Self {
        Self { model: "small".into(), lang: "auto".into(), translate: true, display: "both".into(), auto: false }
    }
}

/// 設定視窗可選的語音語言
pub const LANGS: &[(&str, &str, &str)] = &[
    ("auto", "自動偵測", "Auto-detect"),
    ("en", "英文", "English"),
    ("ja", "日文", "Japanese"),
    ("ko", "韓文", "Korean"),
    ("zh", "中文", "Chinese"),
    ("es", "西班牙文", "Spanish"),
    ("fr", "法文", "French"),
    ("de", "德文", "German"),
    ("ru", "俄文", "Russian"),
];

// ---------------------------------------------------------------------------
// 固定版本的引擎與模型
// ---------------------------------------------------------------------------

const ENGINE_URL: &str = "https://github.com/iansu0826-collab/SimplePlayer/releases/download/whisper-vulkan-v1.8.2/whisper-vulkan-v1.8.2-x64.zip";
const ENGINE_SHA256: &str = "5d8c7b89d07d7c4c695839899a15932dec426950d03190d9178b3a61c79e3609";
const ENGINE_SIZE: u64 = 15_120_823;
const VAD_FILE: &str = "ggml-silero-v5.1.2.bin";
const VAD_URL: &str = "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin";
const VAD_SHA256: &str = "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf";
const VAD_SIZE: u64 = 885_098;

pub struct Model {
    pub key: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

pub const MODELS: &[Model] = &[
    Model {
        key: "base",
        zh: "base(最快,準確度普通)",
        en: "base (fastest, fair accuracy)",
        file: "ggml-base.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.bin",
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        size: 147_951_465,
    },
    Model {
        key: "small",
        zh: "small(建議:速度與準確度平衡)",
        en: "small (recommended: balanced)",
        file: "ggml-small.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin",
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        size: 487_601_967,
    },
    Model {
        key: "turbo",
        zh: "large-v3-turbo(最準,CPU 上較慢)",
        en: "large-v3-turbo (most accurate, slower on CPU)",
        file: "ggml-large-v3-turbo-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin",
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        size: 574_041_195,
    },
];

pub fn model(key: &str) -> &'static Model {
    MODELS.iter().find(|m| m.key == key).unwrap_or(&MODELS[1])
}

/// 引擎 + VAD + 模型要下載的大小(給介面顯示)
pub fn download_mb(key: &str) -> f64 {
    let m = model(key);
    let engine = if engine_ok() { 0 } else { ENGINE_SIZE };
    (engine + VAD_SIZE + m.size) as f64 / 1e6
}

/// %LOCALAPPDATA%\SimplePlayer\whisper
pub fn base_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    Some(base.join("SimplePlayer").join("whisper"))
}

fn engine_dir(base: &Path) -> PathBuf {
    base.join("engine")
}

fn server_exe(base: &Path) -> PathBuf {
    engine_dir(base).join("whisper-server.exe")
}

fn engine_marker(base: &Path) -> PathBuf {
    engine_dir(base).join("installed.txt")
}

fn model_path(base: &Path, m: &Model) -> PathBuf {
    base.join(m.file)
}

fn model_marker(base: &Path, m: &Model) -> PathBuf {
    base.join(format!("{}.ok", m.file))
}

fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn engine_ok() -> bool {
    let Some(b) = base_dir() else { return false };
    std::fs::read_to_string(engine_marker(&b)).map(|s| s.contains(ENGINE_SHA256)).unwrap_or(false) && server_exe(&b).is_file()
}

/// 這個模型(加上引擎與 VAD)是否已經下載好
pub fn installed(key: &str) -> bool {
    let Some(b) = base_dir() else { return false };
    let m = model(key);
    engine_ok()
        && file_len(&b.join(VAD_FILE)) == VAD_SIZE
        && file_len(&model_path(&b, m)) == m.size
        && std::fs::read_to_string(model_marker(&b, m)).map(|s| s.contains(m.sha256)).unwrap_or(false)
}

/// 刪除一個模型檔(引擎與其他模型保留)
pub fn uninstall_model(key: &str) -> Result<(), String> {
    stop_server();
    let b = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    let m = model(key);
    for p in [model_path(&b, m), model_marker(&b, m), PathBuf::from(format!("{}.part", model_path(&b, m).display()))] {
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| tf!("無法刪除:{e}", "Can't delete: {e}"))?;
        }
    }
    Ok(())
}

/// 刪除全部(引擎、模型、字幕快取)
#[allow(dead_code)]
pub fn uninstall_all() -> Result<(), String> {
    stop_server();
    let b = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    if b.exists() {
        std::fs::remove_dir_all(&b).map_err(|e| tf!("無法刪除:{e}", "Can't delete: {e}"))?;
    }
    Ok(())
}

/// 顯示用:下載進度文字
pub fn progress_text(s: &localtr::Install) -> String {
    if s.total > 0 {
        format!("{}:{:.0} / {:.0} MB({:.0}%)", s.phase, s.done as f64 / 1e6, s.total as f64 / 1e6, s.done as f64 * 100.0 / s.total as f64)
    } else {
        s.phase.clone()
    }
}

pub fn spawn_install(key: String, wake: Arc<dyn Fn() + Send + Sync>) -> Arc<localtr::InstallJob> {
    let job = Arc::new(localtr::InstallJob { state: Mutex::new(localtr::Install::default()), cancel: AtomicBool::new(false) });
    let j = job.clone();
    let _ = std::thread::Builder::new().name("whisper-install".into()).spawn(move || {
        let res = install(&j, &wake, &key);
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

fn install(job: &localtr::InstallJob, wake: &Arc<dyn Fn() + Send + Sync>, key: &str) -> Result<(), String> {
    let base = base_dir().ok_or(t!("找不到 LOCALAPPDATA 資料夾", "LOCALAPPDATA folder not found"))?;
    std::fs::create_dir_all(&base).map_err(|e| tf!("無法建立資料夾:{e}", "Can't create the folder: {e}"))?;
    let m = model(key);
    stop_server();
    // 1. 引擎(whisper.cpp,約 3.8 MB)
    if !engine_ok() {
        let zip = base.join("engine.zip");
        localtr::download(job, wake, t!("下載語音辨識引擎(whisper.cpp,支援 GPU)", "Downloading the speech engine (whisper.cpp, GPU-capable)"), ENGINE_URL, &zip, ENGINE_SHA256, ENGINE_SIZE)?;
        localtr::set_phase(job, wake, t!("解壓縮語音辨識引擎…", "Extracting the speech engine…"), 0, 0);
        let tmp = base.join("engine.tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        // Windows 內建的 tar.exe(bsdtar)可以解 zip;用完整路徑,不從 PATH 找
        let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("tar.exe");
        let mut cmd = Command::new(&tar);
        cmd.arg("-xf").arg(&zip).arg("-C").arg(&tmp).stdout(Stdio::null()).stderr(Stdio::null());
        localtr::no_window(&mut cmd);
        let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
        // 壓縮檔裡的檔案在 Release\ 底下
        let root = [tmp.join("Release"), tmp.clone()].into_iter().find(|d| d.join("whisper-server.exe").is_file());
        let Some(root) = root.filter(|_| ok) else {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(t!("解壓縮語音辨識引擎失敗", "Extracting the speech engine failed").into());
        };
        let dest = engine_dir(&base);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&root, &dest).map_err(|e| tf!("無法安裝語音辨識引擎:{e}", "Can't install the speech engine: {e}"))?;
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&zip);
        std::fs::write(engine_marker(&base), format!("whisper.cpp v1.8.2 x64 vulkan {ENGINE_SHA256}\n")).map_err(|e| e.to_string())?;
    }
    // 2. VAD 模型(約 0.9 MB)
    localtr::download(job, wake, t!("下載人聲偵測模型(Silero VAD)", "Downloading the voice-activity model (Silero VAD)"), VAD_URL, &base.join(VAD_FILE), VAD_SHA256, VAD_SIZE)?;
    // 3. 語音模型
    let _ = std::fs::remove_file(model_marker(&base, m));
    localtr::download(job, wake, &tf!("下載語音辨識模型({})", "Downloading the speech model ({})", m.key), m.url, &model_path(&base, m), m.sha256, m.size)?;
    std::fs::write(model_marker(&base, m), format!("{} {}\n", m.file, m.sha256)).map_err(|e| e.to_string())?;
    localtr::set_phase(job, wake, t!("完成", "Done"), m.size, m.size);
    Ok(())
}

// ---------------------------------------------------------------------------
// whisper-server
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    #[cfg(windows)]
    _job: Option<crate::ytlist::Job>,
    port: u16,
    model: String,
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);
static LAST_USED: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static WATCHDOG: std::sync::Once = std::sync::Once::new();
/// 閒置多久關閉辨識引擎(釋放記憶體)
const IDLE_STOP: Duration = Duration::from_secs(300);

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn threads() -> usize {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    (n * 2 / 3).clamp(2, 8)
}

fn ensure_server(model_key: &str) -> Result<u16, String> {
    let mut g = SERVER.lock().map_err(|_| t!("內部錯誤", "Internal error"))?;
    if let Some(s) = g.as_mut() {
        let alive = matches!(s.child.try_wait(), Ok(None));
        if alive && s.model == model_key {
            LAST_USED.store(now_ms(), Ordering::Relaxed);
            return Ok(s.port);
        }
        let _ = s.child.kill();
        let _ = s.child.wait();
        *g = None;
    }
    let base = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    if !installed(model_key) {
        return Err(t!("Whisper 模型尚未下載", "The Whisper model hasn't been downloaded").into());
    }
    let m = model(model_key);
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    // 先用 GPU(Vulkan);GPU 初始化失敗導致引擎結束時,改用 CPU(-ng)重試一次
    let mut attempt = 0;
    let (child, job) = loop {
        let cpu = attempt > 0;
        let log = std::fs::File::create(base.join("server.log")).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(server_exe(&base));
        // -nlp:不輸出各語言的機率。whisper.cpp v1.8.2 為了算機率會再做一次語言偵測,引擎啟動後第一段聲音
        // 沒有人聲(VAD 全部濾掉)時會存取空資料而崩潰;其他視窗也多花一次編碼的時間。
        cmd.arg("-m")
            .arg(model_path(&base, m))
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "-t", &threads().to_string(), "-l", "auto", "-sns", "-nc", "-nlp", "--vad", "-vm"])
            .arg(base.join(VAD_FILE))
            .current_dir(engine_dir(&base))
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        if cpu {
            cmd.arg("-ng");
        }
        localtr::no_window(&mut cmd);
        #[cfg(windows)]
        {
            // 低於一般優先順序:播放器(解碼、畫面)優先
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        }
        let mut child = cmd.spawn().map_err(|e| tf!("無法啟動語音辨識引擎:{e}", "Can't start the speech engine: {e}"))?;
        #[cfg(windows)]
        let job = crate::ytlist::Job::for_child(&child);
        #[cfg(not(windows))]
        let job: Option<()> = None;
        // 載入模型完成後才會開始監聽
        let mut died = None;
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                died = Some(st.code());
                break;
            }
            if std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok() {
                break;
            }
            if t0.elapsed() > Duration::from_secs(180) {
                let _ = child.kill();
                return Err(t!("語音辨識引擎啟動逾時", "The speech engine timed out while starting").into());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        match died {
            None => {
                dbg_t(if cpu { "whisper server using CPU" } else { "whisper server using GPU (Vulkan)" });
                break (child, job);
            }
            Some(code) if !cpu => {
                dbg_t(&format!("whisper server exited ({code:?}) with GPU, retrying on CPU"));
                attempt += 1;
            }
            Some(code) => {
                return Err(tf!("語音辨識引擎啟動失敗(結束代碼 {:?},詳見 {})", "The speech engine failed to start (exit code {:?}; see {})", code, base.join("server.log").display()));
            }
        }
    };
    dbg_t(&format!("whisper server ready in {:.1}s (model {model_key}, {} threads)", t0.elapsed().as_secs_f64(), threads()));
    LAST_USED.store(now_ms(), Ordering::Relaxed);
    *g = Some(Server {
        child,
        #[cfg(windows)]
        _job: job,
        port,
        model: model_key.to_string(),
    });
    WATCHDOG.call_once(|| {
        let _ = std::thread::Builder::new().name("whisper-idle".into()).spawn(|| loop {
            std::thread::sleep(Duration::from_secs(20));
            let idle = now_ms().saturating_sub(LAST_USED.load(Ordering::Relaxed));
            if ACTIVE.load(Ordering::Relaxed) == 0 && idle > IDLE_STOP.as_millis() as u64 && SERVER.lock().map(|g| g.is_some()).unwrap_or(false) {
                dbg_t("whisper server idle, stopping");
                stop_server();
            }
        });
    });
    Ok(port)
}

/// 結束語音辨識引擎(閒置、程式結束、刪除模型時)
pub fn stop_server() {
    if let Ok(mut g) = SERVER.lock() {
        if let Some(mut s) = g.take() {
            let _ = s.child.kill();
            let _ = s.child.wait();
        }
    }
}

// ---------------------------------------------------------------------------
// 純函式:時間範圍、WAV、SRT、句子切分
// ---------------------------------------------------------------------------

/// 每秒的位元組數(16 kHz、單聲道、16-bit)
const BPS: f64 = 32_000.0;
/// 領先播放位置最多轉寫多遠(秒)
const LOOKAHEAD: f64 = 240.0;
/// 一個視窗的長度、第一個視窗的長度(秒)
const WIN: f64 = 30.0;
const FIRST_WIN: f64 = 10.0;
/// 解碼領先轉寫位置超過這麼多秒就暫停(秒)
const FEED_AHEAD: f64 = 100.0;
/// 翻譯一次幾句
const TR_BATCH: usize = 10;

/// 加入一段已轉寫範圍並合併相連的
pub fn add_cov(cov: &mut Vec<(f64, f64)>, a: f64, b: f64) {
    if a.is_nan() || b.is_nan() || b <= a {
        return;
    }
    cov.push((a, b));
    cov.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(cov.len());
    for &(a, b) in cov.iter() {
        match out.last_mut() {
            Some(l) if a <= l.1 + 0.15 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    *cov = out;
}

/// 從 `from` 起第一個還沒轉寫的時間;到結尾都轉完了就是 None
pub fn next_gap(cov: &[(f64, f64)], from: f64, dur: f64) -> Option<f64> {
    let mut t = from.max(0.0);
    for &(a, b) in cov {
        if b <= t {
            continue;
        }
        if a <= t + 0.05 {
            t = b;
        } else {
            break;
        }
    }
    (t < dur - 0.5).then_some(t)
}

/// 16 kHz 單聲道 16-bit 的 WAV(標頭 + 資料)
pub fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + samples.len() * 2);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // 單聲道
    v.extend_from_slice(&16_000u32.to_le_bytes());
    v.extend_from_slice(&32_000u32.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// multipart/form-data 本文:一個檔案 + 幾個文字欄位
fn multipart(boundary: &str, wav: &[u8], fields: &[(&str, &str)]) -> Vec<u8> {
    let mut b = Vec::with_capacity(wav.len() + 1024);
    for (k, v) in fields {
        b.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes());
    }
    b.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"chunk.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    b.extend_from_slice(wav);
    b.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    b
}

/// whisper 的語言名稱 → 代碼
pub fn lang_code(name: &str) -> String {
    let n = name.trim().to_lowercase();
    if n.len() == 2 {
        return n;
    }
    let c = match n.as_str() {
        "english" => "en",
        "japanese" => "ja",
        "korean" => "ko",
        "chinese" | "cantonese" => "zh",
        "spanish" => "es",
        "french" => "fr",
        "german" => "de",
        "russian" => "ru",
        "italian" => "it",
        "portuguese" => "pt",
        "dutch" => "nl",
        "turkish" => "tr",
        "polish" => "pl",
        "ukrainian" => "uk",
        "arabic" => "ar",
        "hindi" => "hi",
        "thai" => "th",
        "vietnamese" => "vi",
        "indonesian" => "id",
        _ => "",
    };
    c.to_string()
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// 太長的句子切成幾句(依標點,沒有標點就在字數上限處)。回傳每一段的文字
pub fn split_text(text: &str) -> Vec<String> {
    let text = text.trim();
    let chars: Vec<char> = text.chars().collect();
    let cjk = chars.iter().filter(|c| is_cjk(**c)).count() * 2 > chars.len();
    let max = if cjk { 24 } else { 46 };
    if chars.len() <= max * 2 {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        n += 1;
        let punct = matches!(c, '.' | '?' | '!' | ',' | ';' | ':' | '\u{3002}' | '\u{FF1F}' | '\u{FF01}' | '\u{FF0C}' | '\u{3001}' | '\u{FF1B}');
        let next_is_space = chars.get(i + 1).map(|c| c.is_whitespace()).unwrap_or(true);
        let cut = (punct && n >= max / 2 && (cjk || next_is_space)) || n >= max * 2 || (n >= max && c == ' ');
        if cut {
            out.push(cur.trim().to_string());
            cur.clear();
            n = 0;
        }
    }
    if !cur.trim().is_empty() {
        // 太短的尾巴併回上一段
        if cur.trim().chars().count() < 6 && !out.is_empty() {
            let last = out.pop().unwrap_or_default();
            out.push(format!("{last}{}{}", if cjk { "" } else { " " }, cur.trim()));
        } else {
            out.push(cur.trim().to_string());
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// 一個 whisper 句子(絕對時間)
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// 快取 / 顯示用的一句字幕
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rec {
    pub s: f64,
    pub e: f64,
    pub text: String,
    #[serde(default)]
    pub tr: Option<String>,
}

/// 整句只有 [MUSIC]、(applause)、♪ 這類標記(不是人聲)
pub fn is_noise_text(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() {
        return true;
    }
    let bracketed = (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('♪') && t.ends_with('♪'));
    bracketed || t.chars().all(|c| !c.is_alphanumeric() && !is_cjk(c))
}

/// 把新轉寫的句子併進清單:先移除 [a, b) 範圍內舊的,再插入新的並排序;太長的句子切開(時間依字數分配)
pub fn merge_cues(cues: &mut Vec<Rec>, a: f64, b: f64, segs: &[Seg]) {
    cues.retain(|c| c.s < a - 1e-6 || c.s >= b - 1e-6);
    for s in segs {
        if is_noise_text(&s.text) || s.end <= s.start {
            continue;
        }
        let parts = split_text(&s.text);
        let total: usize = parts.iter().map(|p| p.chars().count().max(1)).sum();
        let mut t = s.start;
        for p in parts {
            let share = (s.end - s.start) * p.chars().count().max(1) as f64 / total as f64;
            cues.push(Rec { s: t, e: t + share, text: p, tr: None });
            t += share;
        }
    }
    cues.sort_by(|x, y| x.s.total_cmp(&y.s));
    // 連續三句一模一樣:幻聽(重複同一句),留第一句
    let mut i = 2;
    while i < cues.len() {
        if cues[i].text == cues[i - 1].text && cues[i].text == cues[i - 2].text {
            cues.remove(i);
        } else {
            i += 1;
        }
    }
}

fn srt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// 字幕內容。`translating`:有在翻譯(沒翻好的句子先顯示原文)
pub fn build_srt(cues: &[Rec], display: &str, translating: bool) -> String {
    let mut out = String::new();
    let mut n = 0;
    for (i, c) in cues.iter().enumerate() {
        let end = cues.get(i + 1).map(|nx| c.e.min(nx.s)).unwrap_or(c.e);
        if end - c.s < 0.05 {
            continue;
        }
        let text = match (translating, c.tr.as_deref(), display) {
            (true, Some(tr), "both") => format!("{tr}\n{}", c.text),
            (true, Some(tr), "tr") => tr.to_string(),
            _ => c.text.clone(),
        };
        n += 1;
        out.push_str(&format!("{n}\n{} --> {}\n{text}\n\n", srt_time(c.s), srt_time(end)));
    }
    out
}

/// 視窗尾端可能被切斷的句子留給下一個視窗:回傳 (保留的句子, 已完成的結束時間)。
/// `final_win`:最後一個視窗,全部保留。
pub fn trim_window(segs: Vec<Seg>, t0: f64, win_end: f64, final_win: bool) -> (Vec<Seg>, f64) {
    if final_win {
        return (segs, win_end);
    }
    let boundary = win_end - 1.0;
    match segs.iter().position(|s| s.end > boundary) {
        // 第一句就碰到尾端(或整個視窗只有一句):全部保留,避免原地打轉
        Some(i) if segs[i].start > t0 + 1.0 => {
            let cov_end = segs[i].start;
            (segs.into_iter().take(i).collect(), cov_end)
        }
        _ => (segs, win_end),
    }
}

// ---------------------------------------------------------------------------
// 快取
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    v: u32,
    lang: String,
    cov: Vec<(f64, f64)>,
    cues: Vec<Rec>,
}

const CACHE_VERSION: u32 = 1;

fn cache_key(media: &str, model: &str, lang: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    media.hash(&mut h);
    if let Ok(m) = std::fs::metadata(media) {
        m.len().hash(&mut h);
        m.modified().ok().hash(&mut h);
    }
    model.hash(&mut h);
    lang.hash(&mut h);
    CACHE_VERSION.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn load_cache(p: &Path) -> Cache {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Cache>(&b).ok()).filter(|c| c.v == CACHE_VERSION).unwrap_or_default()
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// 刪除 30 天沒用到的快取與暫存檔
fn clean_old(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|a| a.as_secs() > 30 * 86400).unwrap_or(false);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 工作階段
// ---------------------------------------------------------------------------

struct State {
    lang: String,
    cov: Vec<(f64, f64)>,
    cues: Vec<Rec>,
    /// 翻譯失敗過(之後只顯示原文)
    tr_failed: bool,
    /// 內容有變、還沒送出
    dirty: bool,
}

struct Sink {
    tx: std::sync::mpsc::Sender<subs::SubJobDone>,
    wake: Arc<dyn Fn() + Send + Sync>,
    video: PathBuf,
    out: PathBuf,
    title: String,
    last: Option<Instant>,
}

struct Shared {
    st: Mutex<State>,
    sink: Mutex<Sink>,
    pos: Arc<AtomicU64>,
    gen: Arc<AtomicU64>,
    my_gen: u64,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    cfg: Cfg,
    cpu_only: bool,
    cache: PathBuf,
    /// 轉寫全部完成(翻譯可以在沒事做時結束)
    finished: AtomicBool,
}

impl Shared {
    fn alive(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && self.gen.load(Ordering::Relaxed) == self.my_gen
    }

    fn playhead(&self) -> f64 {
        f64::from_bits(self.pos.load(Ordering::Relaxed)).max(0.0)
    }

    fn set_status(&self, s: impl Into<String>) {
        if let Ok(mut g) = self.status.lock() {
            *g = s.into();
        }
    }

    /// 要不要翻譯(來源語言已知、不是中文、設定要翻、翻譯模型在、沒失敗過)
    fn translating(&self, st: &State) -> bool {
        self.cfg.translate && !st.tr_failed && !st.lang.is_empty() && st.lang != "zh" && localtr::installed()
    }

    fn save_cache(&self) {
        let data = {
            let Ok(st) = self.st.lock() else { return };
            serde_json::to_vec(&Cache { v: CACHE_VERSION, lang: st.lang.clone(), cov: st.cov.clone(), cues: st.cues.clone() }).unwrap_or_default()
        };
        let _ = write_atomic(&self.cache, &data);
    }

    /// 寫字幕檔並通知主程式載入 / 重新載入。沒有句子時不送;沒有 `force` 時最多每 1.5 秒一次
    fn publish(&self, force: bool, msg: Option<String>) {
        let Ok(mut sink) = self.sink.lock() else { return };
        if !force && sink.last.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
            return;
        }
        let srt = {
            let Ok(mut st) = self.st.lock() else { return };
            if st.cues.is_empty() || (!st.dirty && msg.is_none()) {
                return;
            }
            st.dirty = false;
            let translating = self.translating(&st);
            build_srt(&st.cues, &self.cfg.display, translating)
        };
        let mut data = vec![0xEF, 0xBB, 0xBF];
        data.extend_from_slice(srt.as_bytes());
        if write_atomic(&sink.out, &data).is_err() {
            return;
        }
        sink.last = Some(Instant::now());
        let _ = sink.tx.send(subs::SubJobDone {
            video: sink.video.clone(),
            src: sink.out.clone(),
            out: Some(sink.out.clone()),
            title: sink.title.clone(),
            lang: if sink.title.contains("繁體") { "zh-Hant".into() } else { String::new() },
            raw: true,
            msg,
            ..Default::default()
        });
        (sink.wake)();
    }

    fn osd(&self, msg: String) {
        if let Ok(sink) = self.sink.lock() {
            let _ = sink.tx.send(subs::SubJobDone { video: sink.video.clone(), msg: Some(msg), ..Default::default() });
            (sink.wake)();
        }
    }
}

/// 啟動一個工作階段需要的資料
pub struct Params {
    pub api: Arc<mpv::Api>,
    pub media: String,
    pub is_url: bool,
    pub video: PathBuf,
    #[allow(dead_code)]
    pub start_pos: f64,
    pub dur: f64,
    pub cfg: Cfg,
    pub cpu_only: bool,
    pub pos: Arc<AtomicU64>,
    pub gen: Arc<AtomicU64>,
    pub my_gen: u64,
    pub stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<String>>,
    pub done: Arc<AtomicBool>,
    pub tx: std::sync::mpsc::Sender<subs::SubJobDone>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

pub fn spawn_session(p: Params) {
    let _ = std::thread::Builder::new().name("whisper".into()).spawn(move || {
        let done = p.done.clone();
        let status = p.status.clone();
        let wake = p.wake.clone();
        let (tx, video) = (p.tx.clone(), p.video.clone());
        let res = run(p);
        dbg_t(&format!("whisper session ended: {res:?}"));
        if let Err(e) = res {
            if let Ok(mut s) = status.lock() {
                *s = tf!("即時字幕失敗:{e}", "Live subtitles failed: {e}");
            }
            let _ = tx.send(subs::SubJobDone { video, msg: Some(tf!("即時字幕失敗:{e}", "Live subtitles failed: {e}")), ..Default::default() });
        }
        done.store(true, Ordering::Release);
        wake();
    });
}

// ---- 解碼聲音的 libmpv 實例 -------------------------------------------------

struct Feeder {
    mpv: Option<mpv::Mpv>,
    file: PathBuf,
    /// 這個 PCM 檔從媒體的第幾秒開始
    start: f64,
    paused: bool,
    err: Option<String>,
}

impl Feeder {
    fn spawn(api: Arc<mpv::Api>, media: &str, stream: bool, start: f64, file: PathBuf) -> Result<Self, String> {
        let _ = std::fs::remove_file(&file);
        let m = mpv::Mpv::new(api)?;
        let mut opts: Vec<(&str, String)> = vec![
            ("config", "no".into()),
            ("terminal", "no".into()),
            ("idle", "no".into()),
            ("keep-open", "no".into()),
            ("resume-playback", "no".into()),
            ("load-scripts", "no".into()),
            ("sub-auto", "no".into()),
            ("audio-file-auto", "no".into()),
            ("cover-art-auto", "no".into()),
            ("vid", "no".into()),
            ("sid", "no".into()),
            ("ao", "pcm".into()),
            ("ao-pcm-file", file.to_string_lossy().into_owned()),
            ("ao-pcm-waveheader", "no".into()),
            ("audio-channels", "mono".into()),
            ("audio-samplerate", "16000".into()),
            ("audio-format", "s16".into()),
            ("start", format!("{start:.3}")),
            ("network-timeout", "30".into()),
        ];
        if stream {
            opts.push(("ytdl", "yes".into()));
            opts.push(("ytdl-format", "bestaudio/best".into()));
            if let Some(p) = crate::features::tool_path("yt-dlp") {
                opts.push(("script-opts", format!("ytdl_hook-ytdl_path={}", crate::features::mpv_escape(&p.display().to_string()))));
            }
            opts.push(("ytdl-raw-options", crate::features::ytdl_raw_base()));
            opts.push(("access-references", "yes".into()));
        } else {
            opts.push(("ytdl", "no".into()));
        }
        for (k, v) in &opts {
            m.option(k, v);
        }
        if let Ok(f) = std::env::var("SP_DEBUG_WHISPER_MPVLOG") {
            m.option("log-file", &f);
            m.option("msg-level", "all=v");
        }
        m.initialize()?;
        m.command(&["loadfile", media])?;
        Ok(Self { mpv: Some(m), file, start, paused: false, err: None })
    }

    /// 處理 mpv 事件:播完(或失敗)就釋放實例,檔案才會收尾寫完
    fn pump(&mut self) {
        let mut finished = false;
        if let Some(m) = &self.mpv {
            loop {
                let ev = m.wait_event(0.0);
                match ev.event_id {
                    mpv::EV_NONE => break,
                    mpv::EV_SHUTDOWN => {
                        finished = true;
                        break;
                    }
                    mpv::EV_END_FILE => {
                        let ef = unsafe { &*(ev.data as *const mpv::EventEndFile) };
                        if ef.reason == mpv::END_REASON_ERROR {
                            self.err = Some(tf!("無法讀取聲音:{}", "Can't read the audio: {}", m.err_str(ef.error)));
                        }
                        finished = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if finished {
            self.mpv = None;
        }
    }

    fn ended(&self) -> bool {
        self.mpv.is_none()
    }

    /// 目前已經解出來的聲音到媒體的第幾秒
    fn produced(&self) -> f64 {
        self.start + file_len(&self.file) as f64 / BPS
    }

    fn set_paused(&mut self, p: bool) {
        if self.paused != p {
            if let Some(m) = &self.mpv {
                m.set_flag("pause", p);
                self.paused = p;
            }
        }
    }

    /// 讀 [t0, t0+secs) 的聲音
    fn read(&self, t0: f64, secs: f64) -> Vec<i16> {
        let off = (((t0 - self.start).max(0.0) * BPS) as u64) & !1;
        let want = ((secs * BPS) as usize) & !1;
        let mut buf = vec![0u8; want];
        let mut got = 0;
        if let Ok(mut f) = std::fs::File::open(&self.file) {
            if f.seek(SeekFrom::Start(off)).is_ok() {
                while got < want {
                    match f.read(&mut buf[got..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got += n,
                    }
                }
            }
        }
        #[allow(clippy::chunks_exact_to_as_chunks)]
        let v: Vec<i16> = buf[..got & !1].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        v
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.mpv = None;
        let _ = std::fs::remove_file(&self.file);
    }
}

// ---- 辨識 -------------------------------------------------------------------

struct Transcript {
    lang: String,
    segs: Vec<Seg>,
}

fn transcribe(port: u16, samples: &[i16], t0: f64, lang: &str) -> Result<Transcript, String> {
    let wav = wav_bytes(samples);
    let boundary = format!("----sp{:x}", now_ms());
    let body = multipart(&boundary, &wav, &[("response_format", "verbose_json"), ("temperature", "0.0"), ("language", lang)]);
    ACTIVE.fetch_add(1, Ordering::Relaxed);
    let res = localtr::local_agent(Duration::from_secs(900))
        .post(&format!("http://127.0.0.1:{port}/inference"))
        .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send(&body[..]);
    ACTIVE.fetch_sub(1, Ordering::Relaxed);
    LAST_USED.store(now_ms(), Ordering::Relaxed);
    let mut resp = res.map_err(|e| tf!("語音辨識引擎沒有回應:{e}", "The speech engine didn't respond: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(tf!("語音辨識引擎錯誤 HTTP {status}", "Speech engine error HTTP {status}"));
    }
    parse_transcript(&text, t0)
}

/// 確認引擎在執行再轉寫。每個視窗都要重新取得埠號:暫停播放(或已領先很多)時引擎會因閒置而關閉,
/// 重新啟動後埠號會變。引擎在轉寫途中結束的話,重新啟動並重試一次。
fn transcribe_alive(alive: impl Fn() -> bool, model: &str, samples: &[i16], t0: f64, lang: &str) -> Result<Transcript, String> {
    let port = ensure_server(model)?;
    let e = match transcribe(port, samples, t0, lang) {
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    if !alive() {
        return Err(e);
    }
    std::thread::sleep(Duration::from_millis(500)); // 連線中斷時程序可能還沒完全結束
    let again = ensure_server(model)?;
    if again == port {
        return Err(e); // 引擎還在:不是崩潰,重試沒有意義
    }
    dbg_t(&format!("whisper server died at {t0:.1}s ({e}), restarted"));
    transcribe(again, samples, t0, lang)
}

/// whisper-server 的 verbose_json → 句子(時間加上視窗起點)
fn parse_transcript(json: &str, t0: f64) -> Result<Transcript, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| t!("語音辨識引擎回應格式錯誤", "The speech engine returned an invalid response"))?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        return Err(e.to_string());
    }
    let lang = v.get("language").and_then(|l| l.as_str()).map(lang_code).unwrap_or_default();
    let mut segs = Vec::new();
    for s in v.get("segments").and_then(|s| s.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
        let text = s.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
        let (a, b) = (s.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0), s.get("end").and_then(|x| x.as_f64()).unwrap_or(0.0));
        let logprob = s.get("avg_logprob").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let no_speech = s.get("no_speech_prob").and_then(|x| x.as_f64()).unwrap_or(0.0);
        // 沒把握、又像沒有人聲的句子多半是幻聽
        if logprob < -1.5 || (no_speech > 0.6 && logprob < -0.8) {
            continue;
        }
        segs.push(Seg { start: t0 + a, end: t0 + b, text });
    }
    Ok(Transcript { lang, segs })
}

// ---- 主迴圈 -----------------------------------------------------------------

fn run(p: Params) -> Result<(), String> {
    let base = base_dir().ok_or(t!("找不到資料夾", "Folder not found"))?;
    let cache_dir = base.join("cache");
    let out_dir = base.join("out");
    let tmp_dir = base.join("tmp");
    for d in [&cache_dir, &out_dir, &tmp_dir] {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    clean_old(&cache_dir);
    clean_old(&out_dir);
    clean_old(&tmp_dir);
    let key = cache_key(&p.media, &p.cfg.model, &p.cfg.lang);
    let cache_path = cache_dir.join(format!("{key}.json"));
    let cached = load_cache(&cache_path);
    let lang0 = if p.cfg.lang == "auto" { cached.lang.clone() } else { p.cfg.lang.clone() };
    let will_translate = p.cfg.translate && localtr::installed();
    // 字幕軌標題(加入後不會再變):翻譯時是繁體中文,否則是原文
    let title = if will_translate && lang0 != "zh" { "繁體中文(Whisper 即時字幕)" } else { "Whisper 即時字幕" }.to_string();
    let sh = Arc::new(Shared {
        st: Mutex::new(State { lang: lang0, cov: cached.cov, cues: cached.cues, tr_failed: false, dirty: true }),
        sink: Mutex::new(Sink { tx: p.tx.clone(), wake: p.wake.clone(), video: p.video.clone(), out: out_dir.join(format!("{key}.srt")), title, last: None }),
        pos: p.pos.clone(),
        gen: p.gen.clone(),
        my_gen: p.my_gen,
        stop: p.stop.clone(),
        status: p.status.clone(),
        cfg: p.cfg.clone(),
        cpu_only: p.cpu_only,
        cache: cache_path,
        finished: AtomicBool::new(false),
    });
    sh.set_status(t!("準備中(第一次啟動需要載入模型)…", "Preparing (the first start loads the model)…"));
    // 快取裡已經有字幕:馬上顯示
    sh.publish(true, None);
    let tr_handle = {
        let sh2 = sh.clone();
        std::thread::Builder::new().name("whisper-tr".into()).spawn(move || translator(sh2)).ok()
    };
    let res = transcriber(&sh, &p, &tmp_dir, &key);
    sh.finished.store(true, Ordering::Release);
    sh.save_cache();
    sh.publish(true, None);
    if let Some(h) = tr_handle {
        let _ = h.join();
    }
    if res.is_ok() && sh.alive() {
        sh.set_status(t!("即時字幕:這部影片已全部轉完", "Live subtitles: the whole video is done"));
    }
    res
}

fn transcriber(sh: &Arc<Shared>, p: &Params, tmp_dir: &Path, key: &str) -> Result<(), String> {
    ensure_server(&p.cfg.model)?; // 先載入模型
    if !sh.alive() {
        return Ok(());
    }
    let mut feeder: Option<Feeder> = None;
    let mut short_next = true;
    let mut n_feed = 0u32;
    let mut first_msg = true;
    loop {
        if !sh.alive() {
            return Ok(());
        }
        let pos = sh.playhead();
        // 下一個要轉的位置:播放位置前 1 秒之後第一個沒轉的;後面都轉完了就從頭找
        let next = {
            let st = sh.st.lock().map_err(|_| "lock")?;
            next_gap(&st.cov, pos - 1.0, p.dur).or_else(|| next_gap(&st.cov, 0.0, p.dur))
        };
        let Some(t0) = next else { return Ok(()) };
        // 只領先播放位置一段時間;之後等播放跟上來
        if t0 > pos + LOOKAHEAD {
            sh.set_status(tf!("即時字幕:已轉到 {},等待播放跟上", "Live subtitles: transcribed up to {}, waiting for playback", crate::fmt_time(t0)));
            if let Some(f) = feeder.as_mut() {
                f.pump();
                f.set_paused(true);
            }
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        // 聲音來源:位置接得上就沿用,否則(跳到別處)重新開一個
        let reuse = feeder.as_ref().is_some_and(|f| t0 >= f.start && t0 <= f.produced() + 0.3 && f.err.is_none());
        if !reuse {
            drop(feeder.take()); // 先結束舊的解碼
            n_feed += 1;
            let file = tmp_dir.join(format!("{key}-{n_feed}.pcm"));
            dbg_t(&format!("whisper feeder start at {t0:.1}s"));
            feeder = Some(Feeder::spawn(p.api.clone(), &p.media, p.is_url, t0, file)?);
            short_next = true;
        }
        let Some(f) = feeder.as_mut() else { continue };
        let win = if short_next { FIRST_WIN } else { WIN };
        let win_end = (t0 + win).min(p.dur);
        let final_win = win_end >= p.dur - 0.3;
        // 等聲音解出來(或播完);領先太多就暫停解碼
        let mut last_grow = Instant::now();
        let mut last_len = 0.0;
        loop {
            f.pump();
            let produced = f.produced();
            if produced > last_len + 0.01 {
                last_len = produced;
                last_grow = Instant::now();
            }
            if let Some(e) = f.err.take() {
                return Err(e);
            }
            if produced >= win_end || f.ended() || !sh.alive() {
                break;
            }
            f.set_paused(false);
            if last_grow.elapsed() > Duration::from_secs(90) {
                return Err(t!("讀取聲音逾時", "Timed out reading the audio").into());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        if !sh.alive() {
            return Ok(());
        }
        f.pump();
        let end_avail = f.produced().min(win_end);
        if f.ended() {
            // 檔案收尾後長度才是最終的
            if f.produced() < win_end - 0.5 && f.produced() < t0 + 0.5 {
                // 沒有更多聲音了(媒體比標示的短):剩下的都算轉完
                let mut st = sh.st.lock().map_err(|_| "lock")?;
                add_cov(&mut st.cov, t0, p.dur);
                continue;
            }
        } else if f.produced() - t0 > FEED_AHEAD {
            f.set_paused(true);
        }
        let secs = end_avail - t0;
        let samples = f.read(t0, secs);
        // 領先轉寫位置太多就暫停解碼(下一輪會再取消暫停)
        if f.produced() - (t0 + secs) > FEED_AHEAD {
            f.set_paused(true);
        }
        let lang_req = {
            let st = sh.st.lock().map_err(|_| "lock")?;
            if p.cfg.lang == "auto" && st.lang.is_empty() { "auto".to_string() } else if p.cfg.lang == "auto" { st.lang.clone() } else { p.cfg.lang.clone() }
        };
        sh.set_status(tf!("即時字幕:正在轉寫 {}…", "Live subtitles: transcribing {}…", crate::fmt_time(t0)));
        let t_start = Instant::now();
        let tr = transcribe_alive(|| sh.alive(), &p.cfg.model, &samples, t0, &lang_req)?;
        dbg_t(&format!("whisper window {t0:.1}+{secs:.1}s -> {} segs in {:.1}s (lang {:?})", tr.segs.len(), t_start.elapsed().as_secs_f64(), tr.lang));
        if !sh.alive() {
            return Ok(());
        }
        let covered_to_end = final_win || f.ended() && f.produced() < win_end;
        let (keep, cov_end) = trim_window(tr.segs, t0, t0 + secs, covered_to_end);
        {
            let mut st = sh.st.lock().map_err(|_| "lock")?;
            if st.lang.is_empty() && !tr.lang.is_empty() && !keep.is_empty() {
                st.lang = tr.lang.clone();
            }
            let zh = st.lang == "zh";
            let keep: Vec<Seg> = keep.into_iter().map(|s| if zh { Seg { text: subs::to_taiwan(&s.text), ..s } } else { s }).collect();
            merge_cues(&mut st.cues, t0, cov_end, &keep);
            // 重新轉寫過的範圍,舊的譯文已經一起移除了
            add_cov(&mut st.cov, t0, if covered_to_end && f.ended() { p.dur.max(cov_end) } else { cov_end });
            st.dirty = true;
        }
        short_next = false;
        sh.save_cache();
        let msg = if first_msg && sh.st.lock().map(|s| !s.cues.is_empty()).unwrap_or(false) {
            first_msg = false;
            Some(t!("Whisper 即時字幕已開始", "Whisper live subtitles started").to_string())
        } else {
            None
        };
        sh.publish(msg.is_some(), msg);
    }
}

// ---- 翻譯 -------------------------------------------------------------------

fn translator(sh: Arc<Shared>) {
    loop {
        if !sh.alive() {
            return;
        }
        // 播放位置附近還沒翻的句子,一次一批
        let job = {
            let Ok(st) = sh.st.lock() else { return };
            if !sh.translating(&st) {
                None
            } else {
                let pos = sh.playhead();
                let idx: Vec<usize> = st.cues.iter().enumerate().filter(|(_, c)| c.tr.is_none() && c.e >= pos - 3.0).map(|(i, _)| i).take(TR_BATCH).collect();
                let idx = if idx.is_empty() { st.cues.iter().enumerate().filter(|(_, c)| c.tr.is_none()).map(|(i, _)| i).take(TR_BATCH).collect() } else { idx };
                (!idx.is_empty()).then(|| {
                    let first = idx[0];
                    let ctx: Vec<String> = st.cues[first.saturating_sub(5)..first].iter().map(|c| c.text.clone()).collect();
                    let lines: Vec<(f64, String)> = idx.iter().map(|&i| (st.cues[i].s, st.cues[i].text.clone())).collect();
                    (lines, ctx, st.lang.clone())
                })
            }
        };
        let Some((lines, ctx, lang)) = job else {
            let idle = sh.st.lock().map(|st| !sh.translating(&st) || st.cues.iter().all(|c| c.tr.is_some())).unwrap_or(true);
            if sh.finished.load(Ordering::Acquire) && idle {
                sh.publish(true, None); // 最後一批可能被 1.5 秒節流略過:收尾時補寫
                return;
            }
            sh.publish(false, None); // 節流略過的更新在這裡補上
            std::thread::sleep(Duration::from_millis(400));
            continue;
        };
        let texts: Vec<String> = lines.iter().map(|(_, t)| t.clone()).collect();
        let t0 = Instant::now();
        match localtr::translate_lines(sh.cpu_only, &lang, true, &texts, &ctx) {
            Ok(out) => {
                dbg_t(&format!("whisper translate {} lines in {:.1}s", out.len(), t0.elapsed().as_secs_f64()));
                if let Ok(mut st) = sh.st.lock() {
                    for ((s, text), tr) in lines.iter().zip(out) {
                        // 轉寫期間句子可能被重轉取代:開始時間和原文都相同才套用
                        if let Some(c) = st.cues.iter_mut().find(|c| (c.s - s).abs() < 1e-6 && c.text == *text) {
                            c.tr = Some(tr);
                        }
                    }
                    st.dirty = true;
                }
                sh.save_cache();
                sh.publish(false, None);
            }
            Err(e) => {
                dbg_t(&format!("whisper translate failed: {e}"));
                if let Ok(mut st) = sh.st.lock() {
                    st.tr_failed = true;
                    st.dirty = true;
                }
                sh.osd(tf!("即時翻譯失敗,改顯示原文:{e}", "Live translation failed; showing the original text: {e}"));
                sh.publish(true, None);
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 主程式端
// ---------------------------------------------------------------------------

struct Session {
    gen: u64,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    done: Arc<AtomicBool>,
}

/// App 裡的 Whisper 狀態
#[derive(Default)]
pub struct AppState {
    /// 使用者對這部影片開啟了即時字幕
    pub on: bool,
    /// 這部影片使用者手動關閉了(不要再自動開始)
    off_by_user: bool,
    /// 上面這些旗標屬於哪一部影片
    for_path: Option<PathBuf>,
    session: Option<Session>,
    /// 已經跑完(或失敗)的工作階段所屬的 video_gen:同一部影片不重複啟動
    finished_gen: Option<u64>,
    /// 自動開始只試一次(每部影片)
    auto_tried: Option<PathBuf>,
    pub install: Option<Arc<localtr::InstallJob>>,
    pub msg: String,
}

impl AppState {
    pub fn running(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.done.load(Ordering::Acquire))
    }

    fn stop_session(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop.store(true, Ordering::Release);
        }
    }

    pub fn status_text(&self) -> String {
        self.session.as_ref().and_then(|s| s.status.lock().ok().map(|g| g.clone())).unwrap_or_default()
    }
}

/// SP_DEBUG_WHISPER=lang=ja,translate=1,model=base,display=tr:測試用,影片載入後自動開始並覆蓋設定
fn dbg_override(cfg: &mut Cfg) -> bool {
    let Ok(spec) = std::env::var("SP_DEBUG_WHISPER") else { return false };
    for kv in spec.split(',') {
        match kv.split_once('=') {
            Some(("lang", v)) => cfg.lang = v.into(),
            Some(("model", v)) => cfg.model = v.into(),
            Some(("display", v)) => cfg.display = v.into(),
            Some(("translate", v)) => cfg.translate = v != "0",
            _ => {}
        }
    }
    true
}

impl crate::App {
    /// 每個畫面呼叫一次:管理下載工作、依條件啟動 / 停止工作階段
    pub(crate) fn whisper_tick(&mut self) {
        if let Some(job) = &self.whisper.install {
            let fin = job.state.lock().map(|s| (s.finished, s.error.clone())).unwrap_or((true, None));
            if fin.0 {
                self.whisper.msg = match fin.1 {
                    Some(e) => e,
                    None => t!("Whisper 模型已下載", "Whisper model downloaded").into(),
                };
                self.whisper.install = None;
            }
        }
        // SP_DEBUG_WHISPER_INSTALL=1:啟動後自動下載選定的模型(測試用)
        if std::env::var_os("SP_DEBUG_WHISPER_INSTALL").is_some() && self.whisper.install.is_none() {
            let mut cfg = self.settings.whisper.clone();
            dbg_override(&mut cfg);
            if !installed(&cfg.model) {
                self.whisper.install = Some(spawn_install(cfg.model.clone(), self.wake.clone()));
            }
        }
        // 換片:旗標歸零,舊的工作階段停止
        if self.whisper.for_path != self.cur_path {
            self.whisper.stop_session();
            self.whisper.on = false;
            self.whisper.off_by_user = false;
            self.whisper.finished_gen = None;
            self.whisper.for_path = self.cur_path.clone();
        }
        let gen = self.video_gen.load(Ordering::Relaxed);
        if self.whisper.session.as_ref().is_some_and(|s| s.gen != gen) {
            self.whisper.stop_session();
        }
        if let Some(s) = &self.whisper.session {
            if s.done.load(Ordering::Acquire) {
                self.whisper.finished_gen = Some(s.gen);
                self.whisper.session = None;
            }
        }
        if self.whisper.session.is_some() || self.whisper.finished_gen == Some(gen) {
            return;
        }
        let Some(cur) = self.cur_path.clone() else { return };
        let mut cfg = self.settings.whisper.clone();
        let dbg = dbg_override(&mut cfg);
        let mut want = self.whisper.on;
        if !want && !self.whisper.off_by_user && self.whisper.auto_tried.as_ref() != Some(&cur) && self.st.loaded && self.st.pos > 2.5 {
            let no_subs = !self.tracks.iter().any(|t| t.kind == "sub" && t.lang != "danmaku");
            if (dbg || (cfg.auto && no_subs)) && installed(&cfg.model) {
                self.whisper.auto_tried = Some(cur.clone());
                want = true;
            }
        }
        if !want || !self.st.loaded {
            return;
        }
        let ps = cur.to_string_lossy().into_owned();
        if self.st.dur <= 0.0 || crate::sites::is_live_url(&ps) {
            self.whisper.on = false;
            self.osd(t!("即時字幕不支援直播", "Live subtitles don't support live streams"));
            return;
        }
        if self.audio_mode().is_some() {
            self.whisper.on = false;
            self.osd(t!("即時字幕只用在影片,不用在音樂", "Live subtitles are for video, not music"));
            return;
        }
        if !installed(&cfg.model) {
            self.whisper.on = false;
            self.show_trans_settings = true;
            self.osd(t!("請先在字幕翻譯設定下載 Whisper 模型", "Download a Whisper model in the subtitle translation settings first"));
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(String::new()));
        let done = Arc::new(AtomicBool::new(false));
        self.whisper.session = Some(Session { gen, stop: stop.clone(), status: status.clone(), done: done.clone() });
        self.osd(t!("正在準備 Whisper 即時字幕…", "Preparing Whisper live subtitles…"));
        spawn_session(Params {
            api: self.mpv.api.clone(),
            media: ps.clone(),
            is_url: crate::is_url_path(&cur),
            video: cur,
            start_pos: self.st.pos,
            dur: self.st.dur,
            cfg,
            cpu_only: self.settings.local_cpu_only,
            pos: self.play_pos.clone(),
            gen: self.video_gen.clone(),
            my_gen: gen,
            stop,
            status,
            done,
            tx: self.sub_tx.clone(),
            wake: self.wake.clone(),
        });
    }

    /// 開 / 關這部影片的即時字幕(選單、指令面板)
    pub(crate) fn whisper_toggle(&mut self) {
        if self.cur_path.is_none() {
            return;
        }
        if self.whisper.running() || self.whisper.on {
            self.whisper.on = false;
            self.whisper.off_by_user = true;
            self.whisper.stop_session();
            self.osd(t!("已停止即時字幕", "Live subtitles stopped"));
        } else {
            self.whisper.on = true;
            self.whisper.off_by_user = false;
            self.whisper.finished_gen = None;
        }
    }

    pub(crate) fn whisper_active(&self) -> bool {
        self.whisper.on || self.whisper.running()
    }

    /// 字幕翻譯設定視窗裡的 Whisper 區塊
    pub(crate) fn whisper_settings_ui(&mut self, ui: &mut egui::Ui, changed: &mut bool) {
        let pal = crate::theme::palette(ui);
        ui.label(egui::RichText::new(t!("即時語音字幕(Whisper,離線、免費)", "Live speech subtitles (Whisper, offline, free)")).strong());
        let key = self.settings.whisper.model.clone();
        let m = model(&key);
        egui::ComboBox::from_label(t!("辨識模型", "Speech model"))
            .selected_text(if crate::i18n::en() { m.en } else { m.zh })
            .show_ui(ui, |ui| {
                for mm in MODELS {
                    if ui.selectable_value(&mut self.settings.whisper.model, mm.key.to_string(), if crate::i18n::en() { mm.en } else { mm.zh }).changed() {
                        *changed = true;
                    }
                }
            });
        let ok = installed(&self.settings.whisper.model);
        if let Some(job) = self.whisper.install.clone() {
            let (text, frac) = job.state.lock().map(|s| (progress_text(&s), if s.total > 0 { s.done as f32 / s.total as f32 } else { 0.0 })).unwrap_or_default();
            ui.add(egui::ProgressBar::new(frac).text(text));
            if ui.button(t!("取消下載", "Cancel download")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else {
            ui.horizontal(|ui| {
                if ok {
                    ui.label(egui::RichText::new(t!("已下載", "Downloaded")).color(pal.success));
                    if ui.button(t!("刪除此模型", "Delete this model")).clicked() {
                        self.whisper.msg = match uninstall_model(&self.settings.whisper.model) {
                            Ok(()) => t!("已刪除模型", "Model deleted").into(),
                            Err(e) => e,
                        };
                    }
                } else {
                    ui.label(egui::RichText::new(t!("尚未下載", "Not downloaded")).color(pal.warning));
                    if ui.button(tf!("下載(約 {:.0} MB)", "Download (about {:.0} MB)", download_mb(&self.settings.whisper.model))).clicked() {
                        self.whisper.msg.clear();
                        self.whisper.install = Some(spawn_install(self.settings.whisper.model.clone(), self.wake.clone()));
                    }
                }
            });
        }
        if !self.whisper.msg.is_empty() {
            ui.label(egui::RichText::new(&self.whisper.msg).small());
        }
        egui::ComboBox::from_label(t!("語音語言", "Spoken language"))
            .selected_text(LANGS.iter().find(|l| l.0 == self.settings.whisper.lang).map(|l| if crate::i18n::en() { l.2 } else { l.1 }).unwrap_or("?"))
            .show_ui(ui, |ui| {
                for (code, zh, en) in LANGS {
                    if ui.selectable_value(&mut self.settings.whisper.lang, code.to_string(), if crate::i18n::en() { *en } else { *zh }).changed() {
                        *changed = true;
                    }
                }
            });
        *changed |= ui
            .checkbox(&mut self.settings.whisper.translate, t!("翻譯成繁體中文(使用上面的「本機翻譯」模型)", "Translate to Traditional Chinese (uses the local translation model above)"))
            .changed();
        if self.settings.whisper.translate && !localtr::installed() {
            ui.label(egui::RichText::new(t!("還沒下載本機翻譯模型:會只顯示原文", "The local translation model isn't downloaded: only the original text will be shown")).small().color(pal.warning));
        }
        ui.add_enabled_ui(self.settings.whisper.translate, |ui| {
            ui.horizontal(|ui| {
                *changed |= ui.radio_value(&mut self.settings.whisper.display, "both".to_string(), t!("雙語(譯文在上)", "Bilingual (translation on top)")).changed();
                *changed |= ui.radio_value(&mut self.settings.whisper.display, "tr".to_string(), t!("只顯示譯文", "Translation only")).changed();
            });
        });
        *changed |= ui.checkbox(&mut self.settings.whisper.auto, t!("影片沒有任何字幕時,自動開始即時字幕", "Start live subtitles automatically when a video has no subtitles")).changed();
        ui.horizontal(|ui| {
            let running = self.whisper_active();
            if ui.add_enabled(self.cur_path.is_some(), egui::Button::new(if running { t!("停止這部影片的即時字幕", "Stop live subtitles for this video") } else { t!("開始這部影片的即時字幕", "Start live subtitles for this video") })).clicked() {
                self.whisper_toggle();
            }
        });
        let st = self.whisper.status_text();
        if !st.is_empty() {
            ui.label(egui::RichText::new(st).small());
        }
        ui.label(
            egui::RichText::new(tf!(
                "‧ 在本機即時把聲音轉成字幕(CPU),不會把聲音傳到網路;本機檔案與串流(YouTube 等,不含直播)都可以,跳到別的時間點會從那裡接著轉。\n‧ 辨識模型來源:OpenAI Whisper(MIT 授權)、whisper.cpp(MIT)、Silero VAD(MIT);下載後驗證 SHA-256,存放在 {}",
                "‧ Turns the audio into subtitles on this PC (CPU); no audio is sent over the network. Works for local files and streams (YouTube etc., not live streams); jumping elsewhere continues from there.\n‧ Models: OpenAI Whisper (MIT), whisper.cpp (MIT), Silero VAD (MIT); SHA-256 verified after download; stored in {}",
                base_dir().map(|p| p.display().to_string()).unwrap_or_default()
            ))
            .small()
            .weak(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 需要已下載的引擎與模型:cargo test -- --ignored engine_survives
    #[test]
    #[ignore]
    fn engine_survives_silence_idle_stop_and_crash() {
        let key = MODELS.iter().map(|m| m.key).find(|k| installed(k)).expect("no model installed");
        let silence = vec![0i16; 160_000];
        let run = |lang: &str| transcribe_alive(|| true, key, &silence, 0.0, lang).map(|t| t.segs.len());
        // 引擎啟動後第一段就沒有人聲
        assert_eq!(run("auto"), Ok(0));
        // 閒置關閉之後繼續轉寫
        stop_server();
        assert_eq!(run("en"), Ok(0));
        // 轉寫途中引擎被結束:自動重新啟動並重試
        let pid = SERVER.lock().unwrap().as_ref().unwrap().child.id();
        let killer = std::thread::spawn(move || {
            while ACTIVE.load(Ordering::Relaxed) == 0 {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));
            Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).status().unwrap();
        });
        let long = vec![0i16; 16_000 * 300]; // 夠長,確定是在處理途中被結束
        assert_eq!(transcribe_alive(|| true, key, &long, 0.0, "auto").map(|t| t.segs.len()), Ok(0));
        killer.join().unwrap();
        assert_ne!(SERVER.lock().unwrap().as_ref().unwrap().child.id(), pid);
        stop_server();
    }

    #[test]
    fn coverage_merges_and_finds_gaps() {
        let mut cov = Vec::new();
        add_cov(&mut cov, 10.0, 20.0);
        add_cov(&mut cov, 0.0, 10.0);
        add_cov(&mut cov, 30.0, 40.0);
        assert_eq!(cov, vec![(0.0, 20.0), (30.0, 40.0)]);
        assert_eq!(next_gap(&cov, 5.0, 100.0), Some(20.0));
        assert_eq!(next_gap(&cov, 25.0, 100.0), Some(25.0));
        assert_eq!(next_gap(&cov, 35.0, 100.0), Some(40.0));
        assert_eq!(next_gap(&cov, 50.0, 100.0), Some(50.0));
        // 到結尾都轉完了
        add_cov(&mut cov, 20.0, 100.0);
        assert_eq!(next_gap(&cov, 5.0, 100.0), None);
        assert_eq!(next_gap(&cov, 0.0, 100.3), None);
    }

    #[test]
    fn wav_header_is_valid() {
        let w = wav_bytes(&[1, -2, 3]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 16_000);
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]), 6);
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), -2);
    }

    #[test]
    fn multipart_has_file_and_fields() {
        let b = multipart("XX", &[1, 2, 3], &[("language", "auto")]);
        let s = String::from_utf8_lossy(&b);
        assert!(s.contains("name=\"language\"\r\n\r\nauto\r\n"));
        assert!(s.contains("name=\"file\"; filename=\"chunk.wav\""));
        assert!(s.ends_with("--XX--\r\n"));
    }

    #[test]
    fn language_names() {
        assert_eq!(lang_code("english"), "en");
        assert_eq!(lang_code("Japanese"), "ja");
        assert_eq!(lang_code("ko"), "ko");
        assert_eq!(lang_code("klingon"), "");
    }

    #[test]
    fn long_sentences_are_split() {
        assert_eq!(split_text("Short one."), vec!["Short one."]);
        let long = "This is the first part of a rather long sentence, and this is the second part of it, and finally here is the third part. Then another one follows right away.";
        let parts = split_text(long);
        assert!(parts.len() >= 2, "{parts:?}");
        assert_eq!(parts.join(" "), long);
        assert!(parts.iter().all(|p| p.chars().count() <= 100));
        let cjk = "今天我們要來討論如何製作一個簡單的影片播放器,首先需要打開檔案,接著解碼聲音與影像,最後把字幕顯示在畫面上,謝謝大家的收看與支持。";
        let parts = split_text(cjk);
        assert!(parts.len() >= 2);
        assert_eq!(parts.concat(), cjk);
    }

    #[test]
    fn cues_merge_replaces_window_and_filters_noise() {
        let mut cues = vec![
            Rec { s: 1.0, e: 3.0, text: "old a".into(), tr: Some("舊".into()) },
            Rec { s: 12.0, e: 14.0, text: "keep".into(), tr: None },
        ];
        let segs = vec![
            Seg { start: 2.0, end: 4.0, text: "new a".into() },
            Seg { start: 5.0, end: 6.0, text: "[MUSIC]".into() },
            Seg { start: 6.0, end: 8.0, text: "new b".into() },
        ];
        merge_cues(&mut cues, 0.0, 10.0, &segs);
        let t: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(t, ["new a", "new b", "keep"]);
        assert!(cues[0].tr.is_none());
        // 連續三句一樣:幻聽
        let mut c2 = Vec::new();
        let rep: Vec<Seg> = (0..5).map(|i| Seg { start: i as f64 * 2.0, end: i as f64 * 2.0 + 1.5, text: "Thank you.".into() }).collect();
        merge_cues(&mut c2, 0.0, 30.0, &rep);
        assert_eq!(c2.len(), 2);
    }

    #[test]
    fn window_tail_is_left_for_next_window() {
        let segs = vec![
            Seg { start: 100.0, end: 104.0, text: "a".into() },
            Seg { start: 105.0, end: 111.0, text: "b".into() },
            Seg { start: 112.0, end: 129.8, text: "cut off".into() },
        ];
        let (keep, cov_end) = trim_window(segs.clone(), 100.0, 130.0, false);
        assert_eq!(keep.len(), 2);
        assert_eq!(cov_end, 112.0);
        // 最後一個視窗全留
        let (keep, cov_end) = trim_window(segs.clone(), 100.0, 130.0, true);
        assert_eq!((keep.len(), cov_end), (3, 130.0));
        // 只有一句碰到尾端:全留(不原地打轉)
        let one = vec![Seg { start: 100.2, end: 129.9, text: "x".into() }];
        let (keep, cov_end) = trim_window(one, 100.0, 130.0, false);
        assert_eq!((keep.len(), cov_end), (1, 130.0));
    }

    #[test]
    fn srt_display_modes() {
        let cues = vec![
            Rec { s: 1.0, e: 2.5, text: "Hello".into(), tr: Some("你好".into()) },
            Rec { s: 3.0, e: 4.0, text: "Bye".into(), tr: None },
        ];
        let both = build_srt(&cues, "both", true);
        assert!(both.contains("1\n00:00:01,000 --> 00:00:02,500\n你好\nHello\n"));
        assert!(both.contains("2\n00:00:03,000 --> 00:00:04,000\nBye\n")); // 還沒翻:先顯示原文
        let tr = build_srt(&cues, "tr", true);
        assert!(tr.contains("\n你好\n\n"));
        let orig = build_srt(&cues, "both", false);
        assert!(orig.contains("\nHello\n\n") && !orig.contains("你好"));
    }

    #[test]
    fn parses_verbose_json() {
        let j = r#"{"language":"english","segments":[
            {"text":" Hello there.","start":0.5,"end":2.0,"avg_logprob":-0.2,"no_speech_prob":0.01},
            {"text":" garbage","start":3.0,"end":4.0,"avg_logprob":-2.0,"no_speech_prob":0.1},
            {"text":" silence?","start":5.0,"end":6.0,"avg_logprob":-1.0,"no_speech_prob":0.9}]}"#;
        let t = parse_transcript(j, 30.0).unwrap();
        assert_eq!(t.lang, "en");
        assert_eq!(t.segs, vec![Seg { start: 30.5, end: 32.0, text: "Hello there.".into() }]);
        assert!(parse_transcript("{\"error\":\"boom\"}", 0.0).is_err());
    }

    #[test]
    fn noise_markers() {
        assert!(is_noise_text("[MUSIC]"));
        assert!(is_noise_text("(applause)"));
        assert!(is_noise_text("♪ ♪"));
        assert!(!is_noise_text("Hello"));
        assert!(!is_noise_text("你好"));
    }

    #[test]
    fn models_are_consistent() {
        for m in MODELS {
            assert!(m.url.ends_with(m.file), "{}", m.url);
            assert_eq!(m.sha256.len(), 64);
        }
        assert_eq!(model("nope").key, "small");
    }
}
