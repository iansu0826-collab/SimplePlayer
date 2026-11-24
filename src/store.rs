//! 設定與續播記錄(JSON,存在 %APPDATA%\SimplePlayer 或 ~/.config/simpleplayer)。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join(if cfg!(windows) { "SimplePlayer" } else { "simpleplayer" })
}

fn read_limited(path: &PathBuf) -> Option<String> {
    // 設定檔不該很大;超過 2MB 一律視為損毀
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    // 去掉 UTF-8 BOM:用舊版記事本或 PowerShell 編輯存檔時會加上,serde_json 不接受,
    // 否則整份設定會被當成損毀而默默回到預設值
    std::fs::read_to_string(path).ok().map(|t| t.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(t))
}

pub(crate) fn write_atomic(path: &PathBuf, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 暫存檔名含 PID:多個播放器同時寫同一個檔案時不會寫到同一個暫存檔
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub volume: f64,
    pub mute: bool,
    /// "auto" | "nvdec" | "d3d11va" | "no"
    pub hwdec: String,
    /// "stop" | "next" | "loop"
    pub end_action: String,
    pub chapter_osd: bool,
    /// 介面文字 / 按鈕大小(1.0 = 100%)
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    /// Bilibili 彈幕:顯示與否、不透明度(和字幕分開控制)
    #[serde(default = "default_true")]
    pub danmaku_show: bool,
    #[serde(default = "default_danmaku_opacity")]
    pub danmaku_opacity: f32,
    /// 彈幕字體大小倍率、粗細(0 一般 / 1 粗 / 2 特粗)、捲動停留秒數(越短越快)、使用畫面上方的比例
    #[serde(default = "default_one")]
    pub danmaku_size: f32,
    #[serde(default)]
    pub danmaku_weight: u8,
    #[serde(default = "default_danmaku_secs")]
    pub danmaku_secs: f32,
    #[serde(default = "default_danmaku_area")]
    pub danmaku_area: f32,
    pub interpolation: bool,
    pub display_hz: f64,
    /// 相容渲染模式(mpv 的 gpu-dumb-mode):畫面異常時的備援
    pub compat_render: bool,
    /// 繪圖後端:"d3d11"(ANGLE,Direct3D 11)| "opengl"
    pub render_backend: String,
    /// 音量平衡:"off" | "youtube"(目標 -14 LUFS)| "night"(壓縮動態範圍)
    pub audio_norm: String,
    /// 渲染品質:"fast" | "standard" | "high"
    pub render_quality: String,
    pub deband: bool,
    /// 串流畫質上限:"best" | "2160" | "1440" | "1080" | "720" | "480" | "audio"
    pub stream_quality: String,
    /// 串流時避開 AV1 編碼(舊顯示卡沒有 AV1 硬體解碼)
    pub avoid_av1: bool,
    /// 串流時的 AV1:"auto"(依顯示卡能否硬體解碼自動決定)| "avoid"(一律避開)| "allow"(不避開)
    pub av1_mode: String,
    /// 實際播放 AV1 時偵測到的結果:這張顯示卡能不能硬體解碼 AV1(None = 還沒偵測過)
    pub av1_hw: Option<bool>,
    /// av1_hw 是哪張顯示卡的結果(GL_RENDERER);換了顯示卡就重新偵測
    pub av1_hw_gpu: String,
    /// 偵測時 AV1 實際用的解碼方式(hwdec-current),給設定選單顯示原因
    pub av1_hw_via: String,
    /// 簡體字幕檔自動轉成繁體(台灣用語)
    pub sub_s2twp: bool,
    /// Google Cloud Translation API 金鑰(DPAPI 加密後的十六進位字串,不是明文)
    pub gct_key: String,
    /// 沒有中文字幕時,自動把外語字幕檔翻譯成繁體中文
    pub translate_auto: bool,
    /// 要自動翻譯的來源語言("en" / "ja" / "ko")
    pub translate_langs: Vec<String>,
    /// 翻譯方式:"google"(Google Cloud Translation)| "local"(本機模型,離線)
    pub translate_engine: String,
    /// 本機翻譯只用 CPU(不占用顯示卡)
    pub local_cpu_only: bool,
    /// 字幕樣式與雙語字幕
    pub sub_style: crate::substyle::SubStyle,
    pub fs_animation: bool,
    /// 舊版設定(單一視窗開關),只用來移轉到 open_mode;寫回時與 open_mode 保持一致
    pub single_instance: bool,
    /// 已經有影片在播放時,再開啟另一個檔案:
    /// "replace" = 在目前視窗播放(取代)| "new_window" = 開新視窗播放
    pub open_mode: String,
    /// 最上層顯示:"off" | "playing"(播放時)| "always"
    #[serde(default = "default_on_top")]
    pub on_top: String,
    /// Bilibili 登入狀態給 yt-dlp:"off" | "firefox" | "chrome" | "edge" | "file"(cookies.txt)
    #[serde(default = "default_off")]
    pub bili_cookies: String,
    /// bili_cookies = "file" 時的 cookies.txt 路徑
    #[serde(default)]
    pub bili_cookies_file: String,
    /// YouTube 登入狀態給 yt-dlp(YouTube 要求「確認你不是機器人」時用),值同 bili_cookies
    #[serde(default = "default_off")]
    pub yt_cookies: String,
    /// yt_cookies = "file" 時的 cookies.txt 路徑
    #[serde(default)]
    pub yt_cookies_file: String,
    /// 略過片段(SponsorBlock,YouTube):開關、每個類別的處理方式("auto" | "button" | "mark" | "off";沒寫 = 預設)
    #[serde(default = "default_true")]
    pub sponsor_enabled: bool,
    #[serde(default)]
    pub sponsor_modes: std::collections::BTreeMap<String, String>,
    /// 啟動時詢問設為預設播放器:"ask" | "never"
    pub default_prompt: String,
    pub win_w: f32,
    pub win_h: f32,
    /// 一般(非最大化)視窗左上角位置,單位 points
    pub win_x: Option<f32>,
    pub win_y: Option<f32>,
    pub win_maximized: bool,
    /// 上次讀取 / 寫入時磁碟上的內容。存檔時只寫回和它不同的欄位(本視窗改過的),
    /// 其他欄位保留磁碟上的值,多個播放器同時開著時才不會互相覆蓋設定。None = 全部寫回
    #[serde(skip)]
    base: Option<serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 80.0,
            mute: false,
            hwdec: "auto".into(),
            end_action: "next".into(),
            chapter_osd: true,
            interpolation: false,
            display_hz: 0.0,
            compat_render: false,
            render_backend: "d3d11".into(),
            audio_norm: "off".into(),
            render_quality: "standard".into(),
            deband: false,
            stream_quality: "1080".into(),
            avoid_av1: false,
            av1_mode: "auto".into(),
            av1_hw: None,
            av1_hw_gpu: String::new(),
            av1_hw_via: String::new(),
            sub_s2twp: true,
            gct_key: String::new(),
            translate_auto: true,
            translate_langs: vec!["en".into(), "ja".into(), "ko".into()],
            translate_engine: "google".into(),
            local_cpu_only: false,
            sub_style: Default::default(),
            fs_animation: true,
            single_instance: true,
            open_mode: "replace".into(),
            on_top: "off".into(),
            bili_cookies: "off".into(),
            bili_cookies_file: String::new(),
            yt_cookies: "off".into(),
            yt_cookies_file: String::new(),
            ui_scale: 1.0,
            danmaku_show: true,
            danmaku_opacity: 0.85,
            danmaku_size: 1.0,
            danmaku_weight: 0,
            danmaku_secs: 9.0,
            danmaku_area: 0.75,
            sponsor_enabled: true,
            sponsor_modes: Default::default(),
            default_prompt: "ask".into(),
            win_w: 1100.0,
            win_h: 680.0,
            win_x: None,
            win_y: None,
            win_maximized: false,
            base: None,
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let text = read_limited(&Self::path());
        let mut s: Settings = text.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        // 舊版只有 single_instance:關閉的人移轉成「開新視窗播放」
        let raw = text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
        let has = |k: &str| raw.as_ref().map(|v| v.get(k).is_some()).unwrap_or(false);
        // 以磁碟上原本的內容為基準:移轉或修正過的欄位和它不同,下次存檔時會寫回
        s.base = raw.clone().filter(|v| v.is_object());
        if !has("open_mode") {
            s.open_mode = if s.single_instance { "replace" } else { "new_window" }.into();
        }
        // 舊版只有「避開 AV1」勾選框:勾了的維持一律避開,沒勾的改成自動
        if !has("av1_mode") {
            s.av1_mode = if s.avoid_av1 { "avoid" } else { "auto" }.into();
        }
        if !["auto", "avoid", "allow"].contains(&s.av1_mode.as_str()) {
            s.av1_mode = "auto".into();
        }
        s.avoid_av1 = s.av1_mode == "avoid";
        s.sub_style.sanitize();
        s.translate_langs.retain(|l| ["en", "ja", "ko"].contains(&l.as_str()));
        s.translate_langs.dedup();
        if !["google", "local"].contains(&s.translate_engine.as_str()) {
            s.translate_engine = "google".into();
        }
        if s.gct_key.len() > 16_384 || !s.gct_key.bytes().all(|b| b.is_ascii_hexdigit()) {
            s.gct_key.clear();
        }
        if s.av1_hw_gpu.len() > 512 || s.av1_hw_via.len() > 64 {
            s.av1_hw = None;
            s.av1_hw_gpu.clear();
            s.av1_hw_via.clear();
        }
        if !s.danmaku_opacity.is_finite() || !(0.1..=1.0).contains(&s.danmaku_opacity) {
            s.danmaku_opacity = 0.85;
        }
        if !s.danmaku_size.is_finite() || !(0.5..=2.0).contains(&s.danmaku_size) {
            s.danmaku_size = 1.0;
        }
        if s.danmaku_weight > 2 {
            s.danmaku_weight = 0;
        }
        if !s.danmaku_secs.is_finite() || !(4.0..=14.0).contains(&s.danmaku_secs) {
            s.danmaku_secs = 9.0;
        }
        if !s.danmaku_area.is_finite() || !(0.25..=1.0).contains(&s.danmaku_area) {
            s.danmaku_area = 0.75;
        }
        if !s.ui_scale.is_finite() || !(0.75..=2.0).contains(&s.ui_scale) {
            s.ui_scale = 1.0;
        }
        for (mode, file) in [(&mut s.bili_cookies, &mut s.bili_cookies_file), (&mut s.yt_cookies, &mut s.yt_cookies_file)] {
            if !["off", "firefox", "chrome", "edge", "file"].contains(&mode.as_str()) {
                *mode = "off".into();
            }
            if file.len() > 1024 || file.contains(char::is_control) {
                file.clear();
            }
        }
        s.sponsor_modes.retain(|k, v| {
            let modes = crate::sponsor::modes(k);
            crate::sponsor::cat(k).is_some() && modes.iter().any(|(m, _)| m == v)
        });
        if !["off", "playing", "always"].contains(&s.on_top.as_str()) {
            s.on_top = "off".into();
        }
        if !["replace", "new_window"].contains(&s.open_mode.as_str()) {
            s.open_mode = "replace".into();
        }
        s.single_instance = s.open_mode == "replace";
        // 驗證:損毀或被竄改的值回到預設
        if !s.volume.is_finite() || !(0.0..=100.0).contains(&s.volume) {
            s.volume = 80.0;
        }
        if !["d3d11", "opengl"].contains(&s.render_backend.as_str()) {
            s.render_backend = "d3d11".into();
        }
        if !["auto", "nvdec", "intel", "d3d11va", "no"].contains(&s.hwdec.as_str()) {
            s.hwdec = "auto".into();
        }
        if !["stop", "next", "loop"].contains(&s.end_action.as_str()) {
            s.end_action = "next".into();
        }
        if !["off", "youtube", "night"].contains(&s.audio_norm.as_str()) {
            s.audio_norm = "off".into();
        }
        if !["fast", "standard", "high"].contains(&s.render_quality.as_str()) {
            s.render_quality = "standard".into();
        }
        if !["best", "2160", "1440", "1080", "720", "480", "audio"].contains(&s.stream_quality.as_str()) {
            s.stream_quality = "1080".into();
        }
        if !["ask", "never"].contains(&s.default_prompt.as_str()) {
            s.default_prompt = "ask".into();
        }
        // 0 = 自動偵測
        if !s.display_hz.is_finite() || !(s.display_hz == 0.0 || (24.0..=500.0).contains(&s.display_hz)) {
            s.display_hz = 0.0;
        }
        if !s.win_w.is_finite() || !(320.0..=10000.0).contains(&s.win_w) {
            s.win_w = 1100.0;
        }
        if !s.win_h.is_finite() || !(240.0..=10000.0).contains(&s.win_h) {
            s.win_h = 680.0;
        }
        let pos_ok = |v: Option<f32>| v.map(|x| x.is_finite() && (-30000.0..=30000.0).contains(&x)).unwrap_or(false);
        if !pos_ok(s.win_x) || !pos_ok(s.win_y) {
            s.win_x = None;
            s.win_y = None;
        }
        s
    }

    /// 合併寫入:重新讀取磁碟上最新的設定,只套用本視窗改過的欄位。
    /// 不是第一個視窗的,不寫入視窗位置與大小(由第一個視窗負責記住)。
    pub fn save(&mut self) {
        let Ok(serde_json::Value::Object(cur)) = serde_json::to_value(&*self) else { return };
        let path = Self::path();
        let primary = crate::is_primary();
        with_file_lock("settings", || {
            let mut disk = read_limited(&path)
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| match v {
                    serde_json::Value::Object(m) => Some(m),
                    _ => None,
                })
                .unwrap_or_default();
            for (k, v) in &cur {
                if !primary && k.starts_with("win_") && disk.contains_key(k) {
                    continue;
                }
                let changed = self.base.as_ref().map(|b| b.get(k) != Some(v)).unwrap_or(true);
                if changed || !disk.contains_key(k) {
                    disk.insert(k.clone(), v.clone());
                }
            }
            if let Ok(t) = serde_json::to_string_pretty(&disk) {
                write_atomic(&path, &t);
            }
        });
        // 本視窗目前的值都已經處理過:之後只有再改過的欄位才會寫回
        self.base = Some(serde_json::Value::Object(cur));
    }
}

/// 跨程式的檔案鎖(多個播放器同時「讀取 → 合併 → 寫回」同一個檔案時避免互相蓋掉)。
/// 拿不到鎖(逾時 3 秒)時照樣執行,寧可偶爾蓋掉也不要卡住畫面。
#[cfg(windows)]
pub(crate) fn with_file_lock<R>(name: &str, f: impl FnOnce() -> R) -> R {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    let wname: Vec<u16> = format!("Local\\SimplePlayer-file-{name}").encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, wname.as_ptr());
        if h.is_null() {
            return f();
        }
        let w = WaitForSingleObject(h, 3000);
        let owned = w == WAIT_OBJECT_0 || w == WAIT_ABANDONED;
        let r = f();
        if owned {
            ReleaseMutex(h);
        }
        CloseHandle(h);
        r
    }
}
#[cfg(not(windows))]
pub(crate) fn with_file_lock<R>(_name: &str, f: impl FnOnce() -> R) -> R {
    f()
}

const RESUME_MAX: usize = 100;

/// 續播記錄的變更(存檔時套用到磁碟上最新的記錄,其他播放器寫入的記錄不會被蓋掉)
enum ResumeOp {
    Set(String, f64),
    Remove(String),
    Clear,
}

#[derive(Default)]
pub struct ResumeDb {
    /// 最近使用的在最後
    items: Vec<(String, f64)>,
    /// 上次存檔之後的變更
    ops: Vec<ResumeOp>,
}

impl ResumeDb {
    fn path() -> PathBuf {
        data_dir().join("resume.json")
    }

    fn read_items() -> Vec<(String, f64)> {
        let raw: Vec<(String, f64)> = read_limited(&Self::path())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut items: Vec<(String, f64)> = raw
            .into_iter()
            .filter(|(p, s)| !p.is_empty() && s.is_finite() && *s > 0.0 && *s < 1e7)
            .collect();
        if items.len() > RESUME_MAX {
            items.drain(..items.len() - RESUME_MAX);
        }
        items
    }

    pub fn load() -> Self {
        Self { items: Self::read_items(), ops: Vec::new() }
    }

    fn apply(items: &mut Vec<(String, f64)>, op: &ResumeOp) {
        match op {
            ResumeOp::Set(path, secs) => {
                items.retain(|(p, _)| p != path);
                items.push((path.clone(), *secs));
                if items.len() > RESUME_MAX {
                    items.remove(0);
                }
            }
            ResumeOp::Remove(path) => items.retain(|(p, _)| p != path),
            ResumeOp::Clear => items.clear(),
        }
    }

    pub fn get(&self, path: &str) -> Option<f64> {
        self.items.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }

    fn push(&mut self, op: ResumeOp) {
        Self::apply(&mut self.items, &op);
        self.ops.push(op);
    }

    pub fn set(&mut self, path: &str, secs: f64) {
        self.push(ResumeOp::Set(path.to_string(), secs));
    }

    pub fn remove(&mut self, path: &str) {
        self.push(ResumeOp::Remove(path.to_string()));
    }

    pub fn clear(&mut self) {
        self.push(ResumeOp::Clear);
        self.save();
    }

    /// 合併寫入:讀取磁碟上最新的記錄(可能有其他播放器寫入的),套用本視窗的變更後寫回
    pub fn save(&mut self) {
        let ops = std::mem::take(&mut self.ops);
        let merged = with_file_lock("resume", || {
            let mut items = Self::read_items();
            for op in &ops {
                Self::apply(&mut items, op);
            }
            if let Ok(t) = serde_json::to_string(&items) {
                write_atomic(&Self::path(), &t);
            }
            items
        });
        self.items = merged;
    }
}

fn default_on_top() -> String {
    "off".into()
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_off() -> String {
    "off".into()
}

fn default_true() -> bool {
    true
}

fn default_danmaku_opacity() -> f32 {
    0.85
}

fn default_one() -> f32 {
    1.0
}

fn default_danmaku_secs() -> f32 {
    9.0
}

fn default_danmaku_area() -> f32 {
    0.75
}
