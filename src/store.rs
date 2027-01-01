//! 設定與續播記錄(JSON,存在 %APPDATA%\SimplePlayer 或 ~/.config/simpleplayer)。

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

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

/// 設定檔 / 續播記錄的大小上限:超過一律視為損毀
const FILE_MAX: u64 = 2 * 1024 * 1024;

pub(crate) fn read_limited(path: &Path) -> Option<String> {
    read_data(path, FILE_MAX).ok().flatten()
}

/// 暫時的錯誤(防毒、備份程式正在用這個檔案)稍等一下再試
fn retry_io<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..4 {
        match f() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(std::time::Duration::from_millis(20)),
            r => return r,
        }
    }
    f()
}

/// 讀取資料檔。Ok(None) = 沒有這個檔案,或內容損毀(太大、不是 UTF-8);
/// Err = 檔案在但讀不到:不可以當成空的再寫回去,否則原本的資料就沒了
pub(crate) fn read_data(path: &Path, max: u64) -> std::io::Result<Option<String>> {
    let r = retry_io(|| if std::fs::metadata(path)?.len() > max { Ok(Vec::new()) } else { std::fs::read(path) });
    match r {
        Ok(b) => Ok(String::from_utf8(b).ok().filter(|t| !t.is_empty()).map(strip_bom)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 鎖定 → 重讀 → 套用本視窗的變更(`f`)→ 寫回。None = 拿不到鎖、讀不到或寫不進去:呼叫端要留著變更,下次再存
pub(crate) fn update_file<T: Serialize>(name: &str, path: &Path, f: impl FnOnce(Option<&str>) -> T) -> Option<T> {
    with_file_lock(name, || {
        let text = read_data(path, FILE_MAX).inspect_err(|e| crate::dbg_t(&format!("store: can't read {name}, not overwriting: {e}"))).ok()?;
        let data = f(text.as_deref());
        write_atomic(path, &serde_json::to_string(&data).ok()?).then_some(data)
    })
    .flatten()
}

/// 去掉 UTF-8 BOM:用舊版記事本或 PowerShell 編輯存檔時會加上,serde_json 不接受,
/// 否則整份設定會被當成損毀而默默回到預設值
fn strip_bom(t: String) -> String {
    t.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(t)
}

/// 傳回有沒有寫成功
pub(crate) fn write_atomic(path: &Path, text: &str) -> bool {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 暫存檔名含 PID:多個播放器同時寫同一個檔案時不會寫到同一個暫存檔
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_data()?; // 斷電時不能留下「名稱已換、內容還沒寫入」的檔案
        drop(f);
        retry_io(|| std::fs::rename(&tmp, path))
    };
    let r = write();
    if let Err(e) = &r {
        crate::dbg_t(&format!("store: can't write {}: {e}", path.display()));
        let _ = std::fs::remove_file(&tmp);
    }
    r.is_ok()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub volume: f64,
    pub mute: bool,
    /// "auto" | "nvdec" | "d3d11va" | "no"
    pub hwdec: String,
    /// "stop" | "next" | "loop_all"(整份清單循環)| "loop"(單檔循環)
    pub end_action: String,
    pub chapter_osd: bool,
    /// 介面文字 / 按鈕大小(1.0 = 100%)
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    /// UI 縮放模式:`None` / `Some(true)` = 自動(依螢幕大小與 DPI);`Some(false)` = 手動(用 `ui_scale`)。
    /// 舊設定檔沒有這個欄位:`ui_scale` 不是 1.0 代表使用者手動調過,維持手動(見 `ui_scale_is_auto`)
    #[serde(default)]
    pub ui_scale_auto: Option<bool>,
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
    /// 網路不穩時自動暫時降低串流畫質、網速恢復後升回原設定
    #[serde(default = "default_true")]
    pub stream_auto_lower: bool,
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
    /// OpenSubtitles.com 的 API 金鑰(DPAPI 加密後的十六進位字串)與要搜尋的語言
    #[serde(default)]
    pub opensubs_key: String,
    #[serde(default = "default_opensubs_langs")]
    pub opensubs_langs: Vec<String>,
    /// 每週自動檢查 libmpv 新版本(預設關閉)、上次檢查時間(UNIX 秒)
    #[serde(default)]
    pub mpv_update_weekly: bool,
    #[serde(default)]
    pub mpv_update_last: u64,
    /// 截圖:格式("png" | "jpg" | "webp")、JPG / WebP 品質、是否包含字幕、存放資料夾(空白 = 圖片\SimplePlayer)
    #[serde(default = "default_shot_format")]
    pub shot_format: String,
    #[serde(default = "default_shot_quality")]
    pub shot_quality: u8,
    #[serde(default)]
    pub shot_subs: bool,
    #[serde(default)]
    pub shot_dir: String,
    /// 介面語言:"auto"(依 Windows 顯示語言)| "zh" | "en"
    #[serde(default = "default_auto")]
    pub lang: String,
    /// 記錄播放記錄(「最近播放」視窗)
    #[serde(default = "default_true")]
    pub history_enabled: bool,
    /// 系統媒體控制(SMTC):媒體鍵、Win11 媒體面板、鎖定畫面
    #[serde(default = "default_true")]
    pub media_controls: bool,
    /// 工作列圖示上顯示播放進度
    #[serde(default = "default_true")]
    pub taskbar_progress: bool,
    /// 啟動時詢問設為預設播放器:"ask" | "never"
    pub default_prompt: String,
    pub win_w: f32,
    pub win_h: f32,
    /// 一般(非最大化)視窗左上角位置,單位 points
    pub win_x: Option<f32>,
    pub win_y: Option<f32>,
    pub win_maximized: bool,
    /// 等化器:開關、預設("flat" 等或 "custom")、自訂的 10 段增益(dB)
    #[serde(default)]
    pub eq_enabled: bool,
    #[serde(default = "default_eq_preset")]
    pub eq_preset: String,
    #[serde(default)]
    pub eq_gains: [f32; 10],
    /// 音訊輸出裝置(mpv 的 audio-device 名稱;"auto" = 系統預設)
    #[serde(default = "default_auto")]
    pub audio_device: String,
    /// HDR 色調映射(tone-mapping)、目標亮度(nits,0 = 自動)、動態峰值偵測;去交錯
    #[serde(default = "default_auto")]
    pub tone_mapping: String,
    #[serde(default)]
    pub target_peak: u32,
    #[serde(default = "default_auto")]
    pub hdr_compute_peak: String,
    #[serde(default = "default_auto")]
    pub deinterlace: String,
    /// 畫面比例固定套用到之後的影片(不勾 = 換影片時回到原始比例)與固定的比例
    #[serde(default)]
    pub aspect_lock: bool,
    #[serde(default = "default_aspect")]
    pub aspect: String,
    /// 迷你模式的寬度與左上角位置(points;高度依影片比例)
    #[serde(default = "default_mini_w")]
    pub mini_w: f32,
    #[serde(default)]
    pub mini_x: Option<f32>,
    #[serde(default)]
    pub mini_y: Option<f32>,
    /// 自訂快捷鍵:動作 ID → 按鍵(只存和預設不同的;空清單 = 不使用快捷鍵)
    #[serde(default)]
    pub keymap: std::collections::BTreeMap<String, Vec<String>>,
    /// 睡眠定時結束時:"pause" | "quit";結束前淡出音量
    #[serde(default = "default_pause")]
    pub sleep_action: String,
    #[serde(default = "default_true")]
    pub sleep_fade: bool,
    /// 播放音樂檔時顯示封面 / 歌曲資訊 / 歌詞的畫面
    #[serde(default = "default_true")]
    pub audio_view: bool,
    /// 音樂畫面左右邊距:true = 自動(歌詞右邊距 = 封面左邊距,隨視窗縮放);false = 用 audio_margin_pct
    #[serde(default = "default_true")]
    pub audio_margin_auto: bool,
    /// 手動邊距(佔畫面寬度的百分比,左右對稱)
    #[serde(default = "default_audio_margin_pct")]
    pub audio_margin_pct: f32,
    /// 記憶播放清單的播放紀錄(已播放的標記、上次播到的位置)
    #[serde(default = "default_true")]
    pub pl_history: bool,
    /// Whisper 即時語音字幕
    #[serde(default)]
    pub whisper: crate::whisper::Cfg,
    /// 新匯入的 YouTube / YouTube Music 播放清單預設自動同步最新內容
    #[serde(default)]
    pub yt_sync_default: bool,
    /// 沒有同名 .lrc 時從 LRCLIB 線上找歌詞(會把歌名等資訊送到 lrclib.net,預設關閉)
    #[serde(default)]
    pub lrclib_auto: bool,
    /// YouTube Music(music.youtube.com)的網址也用音樂畫面
    #[serde(default = "default_true")]
    pub ytmusic_view: bool,
    /// 線上歌詞的來源(依優先順序;只列出啟用的):betterlyrics / lrclib / netease / kugou
    pub lyr_sources: Vec<String>,
    /// 線上找到的簡體歌詞轉成繁體顯示(中文介面)
    pub lyr_to_trad: bool,
    /// Better Lyrics 自訂 API 位址(空 = 預設 https://lyrics-api.boidu.dev)與加密後的 API 金鑰
    #[serde(default)]
    pub bl_api_url: String,
    #[serde(default)]
    pub bl_api_key: String,
    /// 歌詞外觀:字級(px)、目前這句的放大倍數、字型(空 = 預設的中文字型)、
    /// 動畫(none / smooth / fade / zoom / glow)、對齊(left / center)、目前這句的顏色、顯示翻譯、顯示羅馬拼音、自動翻譯外語歌詞、長句換行
    pub lyr_size: f32,
    pub lyr_scale: f32,
    pub lyr_font: String,
    pub lyr_anim: String,
    pub lyr_align: String,
    pub lyr_color: [u8; 3],
    pub lyr_translation: bool,
    #[serde(default = "default_true")]
    pub lyr_romanize: bool,
    #[serde(default)]
    pub lyr_auto_translate: bool,
    pub lyr_wrap: bool,
    /// 音樂畫面的動態背景:效果(off / aurora / pulse / particles / bars / cover)、亮度、飽和度、
    /// 模糊、速度、隨音樂律動、顏色(cover / accent / custom)與自訂顏色
    pub mbg_effect: String,
    pub mbg_brightness: f32,
    pub mbg_saturation: f32,
    pub mbg_blur: f32,
    pub mbg_speed: f32,
    pub mbg_reactive: bool,
    pub mbg_color: String,
    pub mbg_custom: [u8; 3],
    /// 手機遙控:開啟、連接埠、網址裡的存取碼
    #[serde(default)]
    pub remote_enabled: bool,
    #[serde(default = "default_remote_port")]
    pub remote_port: u16,
    #[serde(default)]
    pub remote_token: String,
    /// 一起看:顯示名稱、開房間的連接埠、上次加入的位址、自動開啟主持人的網址
    #[serde(default)]
    pub wt_name: String,
    #[serde(default = "default_wt_port")]
    pub wt_port: u16,
    #[serde(default)]
    pub wt_last_host: String,
    #[serde(default = "default_true")]
    pub wt_auto_open: bool,
    /// 一起看:依檔名尋找本機檔案時另外搜尋的資料夾
    #[serde(default)]
    pub wt_media_dirs: Vec<String>,
    /// 播放時防止睡眠:"auto"(影片:螢幕與電腦;音樂:只有電腦)| "screen"(一律保持螢幕開啟)| "off"
    #[serde(default = "default_auto")]
    pub keep_awake: String,
    /// 滑鼠滾輪:"volume" | "seek" | "off",以及每格的音量幅度(%)與跳轉秒數
    #[serde(default = "default_wheel_action")]
    pub wheel_action: String,
    #[serde(default = "default_wheel_step")]
    pub wheel_volume: f64,
    #[serde(default = "default_wheel_step")]
    pub wheel_seek: f64,
    /// 滑鼠中鍵與兩個側鍵:動作 ID(keymap::ACTIONS 的 id),空字串 = 不使用
    #[serde(default = "default_mouse_middle")]
    pub mouse_middle: String,
    #[serde(default)]
    pub mouse_back: String,
    #[serde(default)]
    pub mouse_forward: String,
    /// 單擊畫面 = 播放 / 暫停
    #[serde(default = "default_true")]
    pub click_pause: bool,
    /// 長按畫面時的暫時速度(0 = 不使用)
    #[serde(default = "default_hold_speed")]
    pub hold_speed: f64,
    /// 放大銳化:"off" | "fsr",銳利度(0 ~ 1)
    #[serde(default = "default_off")]
    pub upscaler: String,
    #[serde(default = "default_upscale_sharp")]
    pub upscale_sharp: f32,
    /// 自動檢查播放器新版(每天最多一次)、上次檢查時間(UNIX 秒)、使用者略過的版本
    #[serde(default = "default_true")]
    pub app_update_check: bool,
    #[serde(default)]
    pub app_update_last: u64,
    #[serde(default)]
    pub app_update_skip: String,
    /// 播放清單檢視:"compact"(精簡)| "thumbs"(縮圖)
    #[serde(default = "default_pl_view")]
    pub pl_view: String,
    /// 外觀與自訂介面設定(v1.5)
    #[serde(default)]
    pub appearance: crate::theme::Appearance,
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
            stream_quality: crate::screen::recommended_stream_quality(crate::screen::primary_height()).into(),
            stream_auto_lower: true,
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
            ui_scale_auto: None,
            danmaku_show: true,
            danmaku_opacity: 0.85,
            danmaku_size: 1.0,
            danmaku_weight: 0,
            danmaku_secs: 9.0,
            danmaku_area: 0.75,
            sponsor_enabled: true,
            sponsor_modes: Default::default(),
            opensubs_key: String::new(),
            opensubs_langs: default_opensubs_langs(),
            mpv_update_weekly: false,
            mpv_update_last: 0,
            history_enabled: true,
            lang: default_auto(),
            shot_format: default_shot_format(),
            shot_quality: default_shot_quality(),
            shot_subs: false,
            shot_dir: String::new(),
            media_controls: true,
            taskbar_progress: true,
            default_prompt: "ask".into(),
            win_w: 1100.0,
            win_h: 680.0,
            win_x: None,
            win_y: None,
            win_maximized: false,
            eq_enabled: false,
            eq_preset: default_eq_preset(),
            eq_gains: [0.0; 10],
            audio_device: default_auto(),
            tone_mapping: default_auto(),
            target_peak: 0,
            hdr_compute_peak: default_auto(),
            deinterlace: default_auto(),
            aspect_lock: false,
            aspect: default_aspect(),
            mini_w: default_mini_w(),
            mini_x: None,
            mini_y: None,
            keymap: Default::default(),
            sleep_action: default_pause(),
            sleep_fade: true,
            audio_view: true,
            audio_margin_auto: true,
            audio_margin_pct: default_audio_margin_pct(),
            pl_history: true,
            whisper: Default::default(),
            yt_sync_default: false,
            lrclib_auto: false,
            ytmusic_view: true,
            lyr_sources: default_lyr_sources(),
            lyr_to_trad: true,
            bl_api_url: String::new(),
            bl_api_key: String::new(),
            lyr_size: 16.0,
            lyr_scale: 1.2,
            lyr_font: String::new(),
            lyr_anim: "smooth".into(),
            lyr_align: "left".into(),
            lyr_color: [0xff, 0x45, 0x45],
            lyr_translation: true,
            lyr_romanize: true,
            lyr_auto_translate: false,
            lyr_wrap: true,
            mbg_effect: "aurora".into(),
            mbg_brightness: 0.6,
            mbg_saturation: 1.0,
            mbg_blur: 0.6,
            mbg_speed: 1.0,
            mbg_reactive: false,
            mbg_color: "cover".into(),
            mbg_custom: [0x4a, 0x6c, 0xff],
            remote_enabled: false,
            remote_port: default_remote_port(),
            remote_token: String::new(),
            wt_name: String::new(),
            wt_port: default_wt_port(),
            wt_last_host: String::new(),
            wt_auto_open: true,
            wt_media_dirs: Vec::new(),
            keep_awake: default_auto(),
            wheel_action: default_wheel_action(),
            wheel_volume: default_wheel_step(),
            wheel_seek: default_wheel_step(),
            mouse_middle: default_mouse_middle(),
            mouse_back: String::new(),
            mouse_forward: String::new(),
            click_pause: true,
            hold_speed: default_hold_speed(),
            upscaler: default_off(),
            upscale_sharp: default_upscale_sharp(),
            app_update_check: true,
            app_update_last: 0,
            app_update_skip: String::new(),
            pl_view: default_pl_view(),
            appearance: Default::default(),
            base: None,
        }
    }
}

impl Settings {
    /// 目前是否使用「自動 UI 縮放」。沒有明確設定時:`ui_scale` 還是預設 1.0 → 自動;
    /// 舊版使用者手動調過(≠ 1.0)→ 維持手動,不改變他們習慣的大小
    pub fn ui_scale_is_auto(&self) -> bool {
        self.ui_scale_auto.unwrap_or((self.ui_scale - 1.0).abs() < 1e-3)
    }

    /// 使用者手動指定縮放值(同時切到手動模式)
    pub fn set_manual_ui_scale(&mut self, v: f32) {
        self.ui_scale = v.clamp(0.75, 2.0);
        self.ui_scale_auto = Some(false);
    }

    fn path() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        match read_data(&Self::path(), FILE_MAX) {
            Ok(t) => Self::from_text(t.as_deref()),
            Err(_) => {
                // 讀不到:這次用預設值,但存檔時只寫之後改過的欄位,不把預設值蓋到原本的設定上
                let mut s = Self::from_text(None);
                s.base = serde_json::to_value(&s).ok();
                s
            }
        }
    }

    /// 由設定檔內容建立設定(None = 沒有檔案):移轉舊版欄位,不合格的值回到預設
    pub(crate) fn from_text(text: Option<&str>) -> Self {
        let mut s: Settings = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        // 舊版只有 single_instance:關閉的人移轉成「開新視窗播放」
        let raw = text.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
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
        // 已移除的 QQ 音樂來源直接濾掉
        s.lyr_sources.retain(|id| id != "qq");
        s.sub_style.sanitize();
        crate::keymap::sanitize(&mut s.keymap);
        if !["pause", "quit"].contains(&s.sleep_action.as_str()) {
            s.sleep_action = default_pause();
        }
        if s.remote_port < 1024 {
            s.remote_port = default_remote_port();
        }
        if s.wt_port < 1024 {
            s.wt_port = default_wt_port();
        }
        if !s.remote_token.is_empty() {
            // 舊版明文(<=64 英數)自動遷移為 DPAPI 密文;密文需能解開為合法英數 token
            if s.remote_token.len() <= 64 && s.remote_token.bytes().all(|b| b.is_ascii_alphanumeric()) {
                if let Some(sealed) = crate::translate::seal_secret(&s.remote_token) {
                    s.remote_token = sealed;
                }
            } else if crate::translate::open_secret(&s.remote_token)
                .filter(|t| t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric()))
                .is_none()
            {
                s.remote_token.clear();
            }
        }
        s.wt_name = crate::features::clip_text(s.wt_name.trim(), 40);
        // 歌詞與音樂背景
        let ids: Vec<String> = crate::lyrics::sources_from(&s.lyr_sources).iter().map(|x| x.id().to_string()).collect();
        s.lyr_sources = ids;
        let fix = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        s.lyr_size = fix(s.lyr_size, 10.0, 48.0, 16.0);
        s.lyr_scale = fix(s.lyr_scale, 1.0, 2.0, 1.2);
        if s.lyr_font.len() > 200 || s.lyr_font.contains(char::is_control) {
            s.lyr_font.clear();
        }
        if !["none", "smooth", "fade", "zoom", "glow"].contains(&s.lyr_anim.as_str()) {
            s.lyr_anim = "smooth".into();
        }
        if !["left", "center"].contains(&s.lyr_align.as_str()) {
            s.lyr_align = "left".into();
        }
        if !["off", "aurora", "pulse", "particles", "bars", "cover"].contains(&s.mbg_effect.as_str()) {
            s.mbg_effect = "aurora".into();
        }
        if !["cover", "accent", "custom"].contains(&s.mbg_color.as_str()) {
            s.mbg_color = "cover".into();
        }
        s.mbg_brightness = fix(s.mbg_brightness, 0.0, 1.0, 0.6);
        s.mbg_saturation = fix(s.mbg_saturation, 0.0, 1.5, 1.0);
        s.mbg_blur = fix(s.mbg_blur, 0.0, 1.0, 0.6);
        s.mbg_speed = fix(s.mbg_speed, 0.1, 3.0, 1.0);
        s.wt_media_dirs.retain(|d| d.len() <= 1024 && !d.contains(char::is_control) && std::path::Path::new(d).is_absolute());
        s.wt_media_dirs.truncate(20);
        if s.wt_last_host.len() > 255 || s.wt_last_host.contains(char::is_control) {
            s.wt_last_host.clear();
        }
        s.translate_langs.retain(|l| ["en", "ja", "ko"].contains(&l.as_str()));
        s.translate_langs.dedup();
        if !["google", "local"].contains(&s.translate_engine.as_str()) {
            s.translate_engine = "google".into();
        }
        if s.gct_key.len() > 16_384 || !s.gct_key.bytes().all(|b| b.is_ascii_hexdigit()) {
            s.gct_key.clear();
        }
        if s.opensubs_key.len() > 16_384 || !s.opensubs_key.bytes().all(|b| b.is_ascii_hexdigit()) {
            s.opensubs_key.clear();
        }
        if s.bl_api_key.len() > 16_384 || !s.bl_api_key.bytes().all(|b| b.is_ascii_hexdigit()) {
            s.bl_api_key.clear();
        }
        s.opensubs_langs.retain(|l| crate::opensubs::valid_lang(l));
        s.opensubs_langs.dedup();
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
        if !["stop", "next", "loop_all", "loop"].contains(&s.end_action.as_str()) {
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
        if !crate::audio::valid_eq_preset(&s.eq_preset) {
            s.eq_preset = default_eq_preset();
        }
        if !s.eq_gains.iter().all(|g| g.is_finite() && g.abs() <= crate::audio::EQ_MAX_DB) {
            s.eq_gains = [0.0; 10];
        }
        if s.audio_device.is_empty() || s.audio_device.len() > 1024 || s.audio_device.contains(char::is_control) {
            s.audio_device = default_auto();
        }
        {
            use crate::videoopts::*;
            if !valid_tone_mapping(&s.tone_mapping) {
                s.tone_mapping = default_auto();
            }
            if !valid_peak(s.target_peak) {
                s.target_peak = 0;
            }
            if !valid_compute_peak(&s.hdr_compute_peak) {
                s.hdr_compute_peak = default_auto();
            }
            if !valid_deinterlace(&s.deinterlace) {
                s.deinterlace = default_auto();
            }
        }
        if !crate::transform::valid_aspect(&s.aspect) {
            s.aspect = default_aspect();
        }
        if !s.mini_w.is_finite() || !(MINI_W_MIN..=MINI_W_MAX).contains(&s.mini_w) {
            s.mini_w = default_mini_w();
        }
        if !pos_ok(s.mini_x) || !pos_ok(s.mini_y) {
            s.mini_x = None;
            s.mini_y = None;
        }
        // 舊版的設定檔沒有語言:維持原本的中文介面(新安裝才依系統語言)
        if text.is_some() && !has("lang") {
            s.lang = "zh".into();
        }
        if !crate::i18n::valid_lang(&s.lang) {
            s.lang = default_auto();
        }
        if !crate::export::valid_shot_format(&s.shot_format) {
            s.shot_format = default_shot_format();
        }
        if !(50..=100).contains(&s.shot_quality) {
            s.shot_quality = default_shot_quality();
        }
        if s.shot_dir.len() > 1024
            || s.shot_dir.contains(char::is_control)
            || crate::m3u::is_unc_path(&s.shot_dir)
            || crate::playlist::looks_like_scheme(&s.shot_dir)
            || (!s.shot_dir.is_empty() && !Path::new(&s.shot_dir).is_absolute())
        {
            s.shot_dir.clear();
        }
        if !["auto", "screen", "off"].contains(&s.keep_awake.as_str()) {
            s.keep_awake = default_auto();
        }
        if !["volume", "seek", "off"].contains(&s.wheel_action.as_str()) {
            s.wheel_action = default_wheel_action();
        }
        if !(1.0..=20.0).contains(&s.wheel_volume) {
            s.wheel_volume = default_wheel_step();
        }
        if !(1.0..=60.0).contains(&s.wheel_seek) {
            s.wheel_seek = default_wheel_step();
        }
        let act_ok = |id: &str| id.is_empty() || crate::keymap::ACTIONS.iter().any(|d| d.id == id);
        if !act_ok(&s.mouse_middle) {
            s.mouse_middle = default_mouse_middle();
        }
        for id in [&mut s.mouse_back, &mut s.mouse_forward] {
            if !act_ok(id) {
                id.clear();
            }
        }
        if !(s.hold_speed == 0.0 || (1.25..=4.0).contains(&s.hold_speed)) {
            s.hold_speed = default_hold_speed();
        }
        if !["off", "fsr"].contains(&s.upscaler.as_str()) {
            s.upscaler = default_off();
        }
        if !(0.0..=1.0).contains(&s.upscale_sharp) {
            s.upscale_sharp = default_upscale_sharp();
        }
        if s.app_update_skip.len() > 32 || s.app_update_skip.contains(char::is_control) {
            s.app_update_skip.clear();
        }
        if !["compact", "thumbs"].contains(&s.pl_view.as_str()) {
            s.pl_view = default_pl_view();
        }
        s.appearance.normalize();
        s
    }

    /// 取得解密後的手機遙控存取碼(支援 DPAPI 密文與尚未遷移的舊版明文)
    pub fn remote_token_plain(&self) -> String {
        if self.remote_token.is_empty() {
            return String::new();
        }
        if let Some(t) = crate::translate::open_secret(&self.remote_token).filter(|t| t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric())) {
            return t;
        }
        if self.remote_token.len() <= 64 && self.remote_token.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return self.remote_token.clone();
        }
        String::new()
    }

    /// 以 DPAPI 加密存放手機遙控存取碼
    pub fn set_remote_token(&mut self, tok: &str) {
        self.remote_token = crate::translate::seal_secret(tok).unwrap_or_else(|| tok.to_string());
    }

    /// 合併寫入:重新讀取磁碟上最新的設定,只套用本視窗改過的欄位。
    /// 不是第一個視窗的,不寫入視窗位置與大小(由第一個視窗負責記住)。
    pub fn save(&mut self) {
        let Ok(serde_json::Value::Object(cur)) = serde_json::to_value(&*self) else { return };
        let path = Self::path();
        let primary = crate::is_primary();
        let saved = with_file_lock("settings", || {
            let Ok(text) = read_data(&path, FILE_MAX) else { return false };
            let disk = merge_settings(&cur, self.base.as_ref(), text.as_deref(), primary);
            serde_json::to_string_pretty(&disk).is_ok_and(|t| write_atomic(&path, &t))
        })
        .unwrap_or(false);
        // 本視窗目前的值都已經處理過:之後只有再改過的欄位才會寫回。沒存成功時留著,下次一起寫
        if saved {
            self.base = Some(serde_json::Value::Object(cur));
        }
    }
}

type JsonMap = serde_json::Map<String, serde_json::Value>;

/// 存檔的合併規則:以磁碟上最新的內容為底,只寫入本視窗改過(和 base 不同)或磁碟上沒有的欄位;
/// 不是第一個視窗時,磁碟上已有的視窗位置與大小(win_*)不覆蓋。
fn merge_settings(cur: &JsonMap, base: Option<&serde_json::Value>, disk_text: Option<&str>, primary: bool) -> JsonMap {
    let mut disk = disk_text
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    for (k, v) in cur {
        if !primary && k.starts_with("win_") && disk.contains_key(k) {
            continue;
        }
        let changed = base.map(|b| b.get(k) != Some(v)).unwrap_or(true);
        if changed || !disk.contains_key(k) {
            disk.insert(k.clone(), v.clone());
        }
    }
    disk
}

/// 跨程式的檔案鎖(多個播放器同時「讀取 → 合併 → 寫回」同一個檔案時避免互相蓋掉)。
/// 拿不到鎖(逾時 3 秒或建立失敗)時傳回 None、不執行 `f`,由呼叫端保留變更稍後重試。
#[cfg(windows)]
fn with_file_lock_ms<R>(name: &str, timeout_ms: u32, f: impl FnOnce() -> R) -> Option<R> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    let wname = crate::util::wide(format!("Local\\SimplePlayer-file-{name}"));
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, wname.as_ptr());
        if h.is_null() {
            crate::dbg_t(&format!("store: can't create lock {name}"));
            return None;
        }
        let w = WaitForSingleObject(h, timeout_ms);
        let owned = w == WAIT_OBJECT_0 || w == WAIT_ABANDONED;
        if !owned {
            CloseHandle(h);
            crate::dbg_t(&format!("store: lock timeout for {name}"));
            return None;
        }
        let r = f();
        ReleaseMutex(h);
        CloseHandle(h);
        Some(r)
    }
}
#[cfg(windows)]
pub(crate) fn with_file_lock<R>(name: &str, f: impl FnOnce() -> R) -> Option<R> {
    with_file_lock_ms(name, 3000, f)
}
#[cfg(not(windows))]
pub(crate) fn with_file_lock<R>(_name: &str, f: impl FnOnce() -> R) -> Option<R> {
    Some(f())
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
        Self::parse_items(read_limited(&Self::path()).as_deref())
    }

    fn parse_items(text: Option<&str>) -> Vec<(String, f64)> {
        let raw: Vec<(String, f64)> = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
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

    pub fn items(&self) -> &[(String, f64)] {
        &self.items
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
        let merged = update_file("resume", &Self::path(), |text| {
            let mut items = Self::parse_items(text);
            for op in &ops {
                Self::apply(&mut items, op);
            }
            items
        });
        match merged {
            Some(m) => self.items = m,
            None => self.ops = ops,
        }
    }
}

fn default_lyr_sources() -> Vec<String> {
    ["betterlyrics", "lrclib", "netease", "kugou"].iter().map(|s| s.to_string()).collect()
}

fn default_wheel_action() -> String {
    "volume".into()
}

fn default_wheel_step() -> f64 {
    5.0
}

fn default_mouse_middle() -> String {
    "zoom_reset".into()
}

fn default_hold_speed() -> f64 {
    2.0
}

fn default_upscale_sharp() -> f32 {
    0.5
}

fn default_pl_view() -> String {
    "compact".into()
}

fn default_pause() -> String {
    "pause".into()
}

fn default_remote_port() -> u16 {
    crate::remote::DEFAULT_PORT
}

fn default_wt_port() -> u16 {
    crate::together::DEFAULT_PORT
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

fn default_audio_margin_pct() -> f32 {
    8.0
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

pub const MINI_W_MIN: f32 = 200.0;
pub const MINI_W_MAX: f32 = 1600.0;

fn default_opensubs_langs() -> Vec<String> {
    vec!["zh-tw".into(), "zh-cn".into(), "en".into()]
}

fn default_eq_preset() -> String {
    "flat".into()
}

fn default_auto() -> String {
    "auto".into()
}

fn default_aspect() -> String {
    "-1".into()
}

fn default_shot_format() -> String {
    "png".into()
}

fn default_shot_quality() -> u8 {
    90
}

fn default_mini_w() -> f32 {
    480.0
}

/// 匯出外觀設定為格式化 JSON(含 ui_scale)
#[derive(Serialize, Deserialize)]
struct AppearanceBundle {
    version: u32,
    #[serde(default = "default_ui_scale")]
    ui_scale: f32,
    appearance: crate::theme::Appearance,
}

pub fn export_appearance_json(app: &crate::theme::Appearance, ui_scale: f32) -> Result<String, String> {
    let bundle = AppearanceBundle { version: 1, ui_scale, appearance: app.clone() };
    serde_json::to_string_pretty(&bundle).map_err(|e| tf!("無法匯出外觀設定:{e}", "Couldn't export appearance settings: {e}"))
}

/// 匯入外觀設定 JSON(同時接受完整 `AppearanceBundle` 或單獨的 `Appearance` 物件;壞掉的 JSON 回傳白話錯誤)
pub fn import_appearance_json(text: &str) -> Result<(crate::theme::Appearance, Option<f32>), String> {
    if text.len() > 256 * 1024 {
        return Err(t!("外觀設定檔太大(上限 256 KB),請確認是否選對了 JSON 檔案。", "The appearance file is too large (limit 256 KB); make sure you picked the right JSON file.").into());
    }
    let clean = strip_bom(text.to_string());
    let val: serde_json::Value = serde_json::from_str(&clean).map_err(|_| {
        t!(
            "無法讀取這份外觀設定檔:檔案不是有效的 JSON 格式,可能已損毀或選錯了檔案。",
            "Can't read this appearance file: it isn't valid JSON (the file may be corrupted or the wrong type)."
        )
        .to_string()
    })?;
    let Some(obj) = val.as_object() else {
        return Err(t!("外觀設定檔內容必須是 JSON 物件。", "The appearance file must contain a JSON object.").into());
    };
    if obj.contains_key("appearance") {
        let mut b: AppearanceBundle = serde_json::from_value(val).map_err(|_| {
            t!(
                "外觀設定檔中的欄位型別不正確,無法套用。",
                "Some fields in the appearance file have invalid types and couldn't be applied."
            )
            .to_string()
        })?;
        b.appearance.normalize();
        let sc = if b.ui_scale.is_finite() && (0.75..=2.0).contains(&b.ui_scale) { Some(b.ui_scale) } else { None };
        Ok((b.appearance, sc))
    } else if obj.keys().any(|k| ["theme", "accent", "radius", "bar_items", "playlist_pos"].contains(&k.as_str())) {
        let mut a: crate::theme::Appearance = serde_json::from_value(val).map_err(|_| {
            t!(
                "外觀設定檔中的欄位型別不正確,無法套用。",
                "Some fields in the appearance file have invalid types and couldn't be applied."
            )
            .to_string()
        })?;
        a.normalize();
        Ok((a, None))
    } else {
        Err(t!(
            "這份 JSON 檔案裡沒有簡易播放器的外觀設定欄位。",
            "This JSON file doesn't contain SimplePlayer appearance settings."
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: serde_json::Value) -> JsonMap {
        match v {
            serde_json::Value::Object(m) => m,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn missing_or_corrupt_file_gives_defaults() {
        let d = Settings::default();
        for text in [None, Some(""), Some("not json"), Some("[1,2]")] {
            let s = Settings::from_text(text);
            assert_eq!(s.volume, d.volume);
            assert_eq!(s.hwdec, d.hwdec);
            assert_eq!(s.open_mode, "replace");
        }
    }

    #[test]
    fn unreadable_file_is_not_overwritten() {
        let d = std::env::temp_dir().join(format!("sp-store-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.json");
        let add = |t: Option<&str>| {
            let mut v: Vec<u32> = t.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
            v.push(v.len() as u32);
            v
        };
        // 沒有檔案 = 空的,照常建立;再存一次會接在原本的後面
        assert_eq!(update_file("sp-test", &f, add), Some(vec![0]));
        assert_eq!(update_file("sp-test", &f, add), Some(vec![0, 1]));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock = std::fs::File::options().read(true).share_mode(0).open(&f).unwrap();
            assert!(read_data(&f, 100).is_err());
            assert_eq!(update_file("sp-test", &f, add), None);
            drop(lock);
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "[0,1]");
        // 太大或不是 UTF-8 = 損毀
        assert!(matches!(read_data(&f, 2), Ok(None)));
        std::fs::write(&f, [0xff, 0xfe]).unwrap();
        assert!(matches!(read_data(&f, 100), Ok(None)));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "temp files are cleaned up");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn bom_is_stripped() {
        let t = strip_bom("\u{feff}{\"volume\":33}".to_string());
        assert_eq!(Settings::from_text(Some(&t)).volume, 33.0);
        assert_eq!(strip_bom("abc".into()), "abc");
    }

    #[test]
    fn out_of_range_values_fall_back() {
        let s = Settings::from_text(Some(
            r#"{"volume":500,"hwdec":"evil","end_action":"x","ui_scale":9,"danmaku_weight":7,
               "display_hz":10,"win_w":5,"win_x":1e9,"win_y":0,"on_top":"?","bili_cookies":"safari",
               "gct_key":"zz","translate_langs":["en","fr","en"],"render_backend":"vulkan"}"#,
        ));
        assert_eq!(s.volume, 80.0);
        assert_eq!(s.hwdec, "auto");
        assert_eq!(s.end_action, "next");
        assert_eq!(s.ui_scale, 1.0);
        assert_eq!(s.danmaku_weight, 0);
        assert_eq!(s.display_hz, 0.0);
        assert_eq!(s.win_w, 1100.0);
        assert_eq!((s.win_x, s.win_y), (None, None));
        assert_eq!(s.on_top, "off");
        assert_eq!(s.bili_cookies, "off");
        assert!(s.gct_key.is_empty());
        assert_eq!(s.translate_langs, vec!["en".to_string()]);
        assert_eq!(s.render_backend, "d3d11");
    }

    #[test]
    fn legacy_fields_migrate() {
        let s = Settings::from_text(Some(r#"{"single_instance":false,"avoid_av1":true}"#));
        assert_eq!(s.open_mode, "new_window");
        assert!(!s.single_instance);
        assert_eq!(s.av1_mode, "avoid");
        let s = Settings::from_text(Some(r#"{"single_instance":false,"open_mode":"replace","avoid_av1":false}"#));
        assert_eq!(s.open_mode, "replace");
        assert_eq!(s.av1_mode, "auto");
    }

    #[test]
    fn merge_keeps_fields_changed_by_other_window() {
        let base = serde_json::json!({"volume": 80.0, "mute": false, "hwdec": "auto"});
        // 本視窗只改了音量
        let cur = obj(serde_json::json!({"volume": 50.0, "mute": false, "hwdec": "auto"}));
        // 另一個視窗在這之間把 hwdec 改成 nvdec
        let disk = r#"{"volume": 80.0, "mute": false, "hwdec": "nvdec"}"#;
        let m = merge_settings(&cur, Some(&base), Some(disk), true);
        assert_eq!(m["volume"], 50.0);
        assert_eq!(m["hwdec"], "nvdec");
    }

    #[test]
    fn merge_without_base_writes_everything() {
        let cur = obj(serde_json::json!({"volume": 50.0, "hwdec": "auto"}));
        let m = merge_settings(&cur, None, Some(r#"{"volume": 10.0, "hwdec": "nvdec"}"#), true);
        assert_eq!(m["volume"], 50.0);
        assert_eq!(m["hwdec"], "auto");
    }

    #[test]
    fn merge_adds_missing_keys_and_tolerates_corrupt_disk() {
        let base = serde_json::json!({"volume": 50.0, "new_field": 1});
        let cur = obj(serde_json::json!({"volume": 50.0, "new_field": 1}));
        let m = merge_settings(&cur, Some(&base), Some(r#"{"volume": 50.0}"#), true);
        assert_eq!(m["new_field"], 1);
        let m = merge_settings(&cur, Some(&base), Some("garbage"), true);
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn secondary_window_does_not_overwrite_geometry() {
        let cur = obj(serde_json::json!({"win_w": 400.0, "volume": 20.0}));
        let disk = r#"{"win_w": 1200.0, "volume": 80.0}"#;
        let m = merge_settings(&cur, None, Some(disk), false);
        assert_eq!(m["win_w"], 1200.0);
        assert_eq!(m["volume"], 20.0);
        // 磁碟上沒有時照樣寫入;第一個視窗則一律寫入
        assert_eq!(merge_settings(&cur, None, Some("{}"), false)["win_w"], 400.0);
        assert_eq!(merge_settings(&cur, None, Some(disk), true)["win_w"], 400.0);
    }

    #[test]
    fn ui_scale_auto_mode_resolution() {
        // 全新設定:自動
        assert!(Settings::default().ui_scale_is_auto());
        // 舊設定檔手動調過 → 維持手動;沒調過 → 自動
        assert!(!Settings::from_text(Some(r#"{"ui_scale": 1.25}"#)).ui_scale_is_auto());
        assert!(Settings::from_text(Some(r#"{"ui_scale": 1.0}"#)).ui_scale_is_auto());
        // 明確指定優先
        assert!(Settings::from_text(Some(r#"{"ui_scale": 1.25, "ui_scale_auto": true}"#)).ui_scale_is_auto());
        assert!(!Settings::from_text(Some(r#"{"ui_scale": 1.0, "ui_scale_auto": false}"#)).ui_scale_is_auto());
        // 手動設定器
        let mut s = Settings::default();
        s.set_manual_ui_scale(1.0);
        assert!(!s.ui_scale_is_auto());
        s.set_manual_ui_scale(9.0);
        assert_eq!(s.ui_scale, 2.0);
    }

    #[test]
    fn settings_round_trip() {
        let s = Settings { volume: 42.0, hwdec: "nvdec".into(), ..Default::default() };
        let t = serde_json::to_string(&s).unwrap();
        let r = Settings::from_text(Some(&t));
        assert_eq!(r.volume, 42.0);
        assert_eq!(r.hwdec, "nvdec");
    }

    #[test]
    fn legacy_v13_v14_settings_load_without_data_loss() {
        let legacy = r#"{
            "volume": 65.0,
            "hwdec": "d3d11va",
            "stream_quality": "720",
            "stream_auto_lower": false,
            "ui_scale": 1.25,
            "on_top": "playing"
        }"#;
        let s = Settings::from_text(Some(legacy));
        assert_eq!(s.volume, 65.0);
        assert_eq!(s.hwdec, "d3d11va");
        assert_eq!(s.stream_quality, "720");
        assert!(!s.stream_auto_lower);
        assert_eq!(s.ui_scale, 1.25);
        assert_eq!(s.on_top, "playing");
        assert_eq!(s.appearance, crate::theme::Appearance::default());
    }

    #[test]
    fn appearance_export_import_round_trip_and_bad_json_errors() {
        let a = crate::theme::Appearance {
            theme: "light".into(),
            accent: "emerald".into(),
            radius: "lg".into(),
            playlist_pos: "left".into(),
            ..Default::default()
        };
        let json = export_appearance_json(&a, 1.5).unwrap();
        let (parsed, sc) = import_appearance_json(&json).unwrap();
        assert_eq!(parsed, a);
        assert_eq!(sc, Some(1.5));

        assert!(import_appearance_json("not valid json {{{").is_err());
        assert!(import_appearance_json("[1, 2, 3]").is_err());
        assert!(import_appearance_json(r#"{"unrelated_key": 123}"#).is_err());
    }

    #[test]
    fn resume_parse_filters_bad_entries_and_caps() {
        let t = r#"[["a",10],["",5],["b",-1],["c",1e9],["d",3]]"#;
        let items = ResumeDb::parse_items(Some(t));
        assert_eq!(items, vec![("a".to_string(), 10.0), ("d".to_string(), 3.0)]);
        assert!(ResumeDb::parse_items(Some("{oops")).is_empty());
        let many: Vec<(String, f64)> = (0..150).map(|i| (format!("f{i}"), 1.0)).collect();
        let items = ResumeDb::parse_items(Some(&serde_json::to_string(&many).unwrap()));
        assert_eq!(items.len(), RESUME_MAX);
        assert_eq!(items[0].0, "f50");
    }

    #[test]
    fn resume_ops_merge_onto_latest() {
        // 磁碟上有另一個視窗寫的 x;本視窗設定 y、刪掉 a、更新 x
        let mut disk = vec![("a".to_string(), 1.0), ("x".to_string(), 2.0)];
        for op in [ResumeOp::Set("y".into(), 5.0), ResumeOp::Remove("a".into()), ResumeOp::Set("x".into(), 9.0)] {
            ResumeDb::apply(&mut disk, &op);
        }
        assert_eq!(disk, vec![("y".to_string(), 5.0), ("x".to_string(), 9.0)]);
        ResumeDb::apply(&mut disk, &ResumeOp::Clear);
        assert!(disk.is_empty());
        for i in 0..(RESUME_MAX + 5) {
            ResumeDb::apply(&mut disk, &ResumeOp::Set(format!("f{i}"), 1.0));
        }
        assert_eq!(disk.len(), RESUME_MAX);
        assert_eq!(disk.last().unwrap().0, format!("f{}", RESUME_MAX + 4));
    }

    #[test]
    fn with_file_lock_aborts_on_timeout() {
        let name = format!("sp-lock-timeout-{}", std::process::id());
        assert_eq!(with_file_lock(&name, || 42), Some(42));
        #[cfg(windows)]
        {
            use std::sync::{Arc, Barrier};
            let b_hold = Arc::new(Barrier::new(2));
            let b_done = Arc::new(Barrier::new(2));
            let (n1, h1, d1) = (name.clone(), b_hold.clone(), b_done.clone());
            let holder = std::thread::spawn(move || {
                let got = with_file_lock_ms(&n1, 500, || {
                    h1.wait();
                    d1.wait();
                    true
                });
                assert_eq!(got, Some(true));
            });
            b_hold.wait();
            let mut ran = false;
            let r = with_file_lock_ms(&name, 50, || {
                ran = true;
                1
            });
            assert_eq!(r, None);
            assert!(!ran, "closure must not run when lock acquisition times out");
            b_done.wait();
            holder.join().unwrap();
            assert_eq!(with_file_lock_ms(&name, 500, || 7), Some(7));
        }
    }
}
