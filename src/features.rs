//! 新增功能:音軌 / 字幕切換、外部字幕、A-B 循環、複製畫面、網址串流、
//! 畫質選項與音量平衡。

use super::*;
use eframe::egui::{Slider, TextEdit};
use std::sync::mpsc;

pub const SUB_EXTS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi", "sami", "lrc"];

pub fn is_sub(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUB_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 只接受常見的網路串流協定;避免把 mpv 的特殊協定(例如 av://、lavfi://)當網址開啟。
pub fn is_url(s: &str) -> bool {
    let s = s.trim();
    let l = s.to_ascii_lowercase();
    s.len() < 4096
        && !s.chars().any(char::is_whitespace)
        && ["http://", "https://", "rtsp://", "rtmp://", "rtmps://", "mms://"].iter().any(|p| l.starts_with(p) && l.len() > p.len())
}

pub fn is_url_path(p: &Path) -> bool {
    p.to_str().map(is_url).unwrap_or(false)
}

/// 截斷過長的文字(來自影片檔的標題等,避免畸形檔案讓介面排版變慢)
pub fn clip_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

/// mpv 選項值的固定長度跳脫:%位元組數%內容
pub fn mpv_escape(v: &str) -> String {
    format!("%{}%{}", v.len(), v)
}

/// mpv 的字幕語言偏好(slang):繁中 → 其他中文
pub const SUB_LANG_PREF: &str = "zh-Hant,zh-TW,zh-HK,zht,cht,zh,chi,zho,zh-Hans,zh-CN,chs";

/// 向 yt-dlp 要的 YouTube 字幕語言(人工字幕與自動字幕都適用):
/// - zh-Hant:人工繁中,或 YouTube 從原文自動翻譯成的繁中(英、日、韓、簡中等任何原文都有)
/// - zh-Hans 等:其他中文
/// - en / ja / ko 與 *-orig:原文(雙語字幕的上排用)
/// 不用 all:YouTube 的自動翻譯有一百多種語言,全部載入會多出上百條字幕軌
/// 後面的 ai-zh、ai-en、en-US 是 Bilibili 的 CC / AI 字幕代號(登入後才拿得到)
pub const YT_SUB_LANGS: &str = "zh-Hant,zh-TW,zh-HK,zh-Hans,zh-CN,zh,en,en-orig,ja,ja-orig,ko,ko-orig,ai-zh,ai-en,en-US";

/// yt-dlp 的 YouTube 用戶端:預設的那組,但不用電視版(tv_samsung)。
/// 實測(yt-dlp 2026.10.26)電視版給的串流網址常常整組被 YouTube 拒絕(HTTP 403):
/// yt-dlp 把兩個用戶端的格式混在一起,選到電視版的聲音時,畫面照播但完全沒有聲音。
/// 拿掉之後格式、配音語言、字幕都一樣(visionos 用戶端),解析還快約 1 秒
pub const YT_EXTRACTOR_ARGS: &str = "youtube:player_client=default,-tv_samsung";

/// 交給 yt-dlp 的登入狀態來源
#[derive(Debug, Clone, PartialEq)]
pub enum Cookies {
    /// 讀取瀏覽器的登入狀態(firefox / chrome / edge)
    Browser(&'static str),
    /// cookies.txt(絕對路徑、檔案存在)
    File(String),
}

impl Cookies {
    /// 設定值("off" | "firefox" | "chrome" | "edge" | "file")→ 來源;沒設定、或設定的檔案不存在時是 None
    fn from_setting(mode: &str, file: &str) -> Option<Self> {
        match mode {
            "firefox" => Some(Self::Browser("firefox")),
            "chrome" => Some(Self::Browser("chrome")),
            "edge" => Some(Self::Browser("edge")),
            "file" => {
                let p = Path::new(file);
                (p.is_absolute() && p.is_file()).then(|| Self::File(file.to_string()))
            }
            _ => None,
        }
    }

    /// mpv 的 ytdl-raw-options 裡的 key=value
    pub fn raw_opt(&self) -> String {
        match self {
            Self::Browser(b) => format!("cookies-from-browser={b}"),
            Self::File(f) => format!("cookies={}", mpv_escape(f)),
        }
    }

    /// 直接執行 yt-dlp 時的參數
    pub fn cli_args(&self) -> Vec<String> {
        match self {
            Self::Browser(b) => vec!["--cookies-from-browser".into(), b.to_string()],
            Self::File(f) => vec!["--cookies".into(), f.clone()],
        }
    }
}

/// Bilibili 網址要帶給 yt-dlp 的登入參數(ytdl-raw-options 的 key=value);沒設定、或設定的檔案不存在時是 None
pub fn bili_cookie_opt(settings: &Settings) -> Option<String> {
    Cookies::from_setting(&settings.bili_cookies, &settings.bili_cookies_file).map(|c| c.raw_opt())
}

/// YouTube 網址要交給 yt-dlp 的登入狀態;沒設定、或設定的檔案不存在時是 None
pub fn yt_cookies(settings: &Settings) -> Option<Cookies> {
    Cookies::from_setting(&settings.yt_cookies, &settings.yt_cookies_file)
}

/// 是不是 YouTube 的影片網址(含 YouTube Music、youtu.be、shorts)
pub fn is_youtube(path: &Path) -> bool {
    matches!(crate::sponsor::target(path), Some(crate::sponsor::Target::Yt(_)))
}

/// 實際使用的用戶端設定(SP_DEBUG_YT_ARGS 可覆蓋,測試沒有聲音的偵測用)
pub fn yt_extractor_args() -> String {
    std::env::var("SP_DEBUG_YT_ARGS").unwrap_or_else(|_| YT_EXTRACTOR_ARGS.to_string())
}

/// 傳給 yt-dlp 的固定參數(mpv 的 ytdl-raw-options,key=value 清單)。
pub fn ytdl_raw_base() -> String {
    let js = match tool_path("deno") {
        // yt-dlp 需要 JavaScript 執行環境才能完整支援 YouTube
        Some(p) => format!("js-runtimes={}", mpv_escape(&format!("deno:{}", p.display()))),
        // 沒有附 deno 時不讓 yt-dlp 自己去找:它會搜尋工作目錄與 PATH,
        // 可能執行到別人放的 deno.exe(YouTube 部分影片會無法播放,但不會執行來路不明的程式)
        None => "no-js-runtimes=".to_string(),
    };
    // 自動字幕(含 YouTube 的機器翻譯)也要;語言清單含逗號,用 mpv 的 %長度% 跳脫
    format!("{js},write-auto-subs=,sub-langs={},extractor-args={}", mpv_escape(YT_SUB_LANGS), mpv_escape(&yt_extractor_args()))
}

/// 與執行檔同資料夾的工具(deno.exe、yt-dlp)。
/// 優先使用同名子資料夾裡的版本(yt-dlp\yt-dlp.exe:免解壓版,每次啟動快約 1 秒),
/// 其次是舊的單一執行檔(yt-dlp.exe)。
pub fn tool_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.join(name).join(&file), dir.join(&file)].into_iter().find(|p| p.is_file())
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub lang: String,
    pub codec: String,
    pub external: bool,
    pub default: bool,
    pub channels: i64,
    /// 外部字幕檔的路徑(內嵌字幕為空)
    pub external_filename: String,
    pub selected: bool,
    /// YouTube 字幕的來源(人工 / 語音辨識 / 機器翻譯);不是 YouTube 字幕是 None
    pub yt: YtSub,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YtSub {
    None,
    /// 上傳者提供的字幕
    Human,
    /// YouTube 自動語音辨識(xx-orig)
    Asr,
    /// YouTube 機器翻譯(網址有 tlang=;目前常被 YouTube 以 HTTP 429 拒絕)
    Mt,
}

impl YtSub {
    /// 從 ytdl_hook 加入的字幕網址判斷(edl://...;%長度%https://www.youtube.com/api/timedtext?...)
    pub fn classify(external_filename: &str) -> Self {
        if !external_filename.contains("youtube.com/api/timedtext") {
            YtSub::None
        } else if external_filename.contains("tlang=") {
            YtSub::Mt
        } else if external_filename.contains("kind=asr") {
            YtSub::Asr
        } else {
            YtSub::Human
        }
    }
}

impl Track {
    pub fn label(&self) -> String {
        let mut s = format!("#{}", self.id);
        if !self.lang.is_empty() {
            s += &format!(" [{}]", self.lang);
        }
        if !self.title.is_empty() {
            s += " ";
            s += &self.title;
        }
        let mut extra: Vec<String> = Vec::new();
        if !self.codec.is_empty() {
            extra.push(self.codec.clone());
        }
        if self.channels > 0 {
            extra.push(format!("{}ch", self.channels));
        }
        if self.external {
            extra.push("外部".into());
        }
        if self.default {
            extra.push("預設".into());
        }
        match self.yt {
            YtSub::Asr => extra.push("語音辨識".into()),
            YtSub::Mt => extra.push("YouTube 機器翻譯".into()),
            _ => {}
        }
        if !extra.is_empty() {
            s += &format!(" ({})", extra.join(", "));
        }
        s
    }
}

/// 音量平衡對應的 mpv 音訊濾鏡。
pub fn af_for(mode: &str) -> &'static str {
    match mode {
        // YouTube 標準音量:量測原始響度(ebur128)→ 程式計算增益 → volume → 限幅器。
        // 不用 loudnorm:它在影片開頭有靜音時會卡住,幾乎不調整音量。
        "youtube" => "@spmeter:lavfi=[ebur128=metadata=1],@spgain:lavfi=[volume=volume=1.0],@splim:lavfi=[alimiter=limit=0.95:level=false]",
        // 夜間模式:動態正規化,讓對白和爆炸聲的音量差距變小。
        // m=8(最多約 +18 dB):m=15 會把安靜段落的壓縮雜訊放大成顆粒感
        "night" => "lavfi=[dynaudnorm=f=200:g=11:p=0.45:m=8]",
        _ => "",
    }
}

/// 實際套用的音訊濾鏡。偵錯(SP_DEBUG_AF)時在最後加一個響度計,量「輸出」有沒有聲音
pub fn af_chain(mode: &str) -> String {
    let base = af_for(mode);
    if std::env::var_os("SP_DEBUG_AF").is_none() {
        return base.to_string();
    }
    let meter = "@outmeter:lavfi=[ebur128=metadata=1]";
    if base.is_empty() { meter.to_string() } else { format!("{base},{meter}") }
}

/// 串流畫質 → yt-dlp 格式選擇字串。
/// 串流要不要避開 AV1。
/// 自動模式:實際播放過 AV1、而且在「目前這張顯示卡」上沒有用到硬體解碼,才避開
/// (AV1 軟體解碼在 1080p 約多用 4 倍 CPU,4K / 60fps 時更重;顯示卡能硬解時 AV1 檔案較小,保留)。
pub fn avoid_av1(settings: &Settings, gpu: &str) -> bool {
    match settings.av1_mode.as_str() {
        "avoid" => true,
        "allow" => false,
        _ => settings.av1_hw == Some(false) && settings.av1_hw_gpu == gpu,
    }
}

/// 優先選一般 https 串流(不是 HLS 分段格式):預先解析的結果才能直接開啟、先排進 mpv 的清單
/// (例如 YouTube Music 的「Premium」1080p 是 HLS);沒有時照原本的順序選。
pub fn ytdl_format(q: &str, avoid_av1: bool) -> String {
    let nav = if avoid_av1 { "[vcodec!^=av01]" } else { "" };
    const H: &str = "[protocol=https]";
    match q {
        "audio" => format!("ba{H}/ba/b"),
        "best" => format!("bv*{nav}{H}+ba{H}/bv*{nav}+ba/bv*+ba/b"),
        h => format!("bv*[height<={h}]{nav}{H}+ba{H}/bv*[height<={h}]{nav}+ba/b[height<={h}]/bv*[height<={h}]+ba/bv*+ba/b"),
    }
}

pub const QUALITY_KEYS: &[&str] = &[
    "scale",
    "cscale",
    "dscale",
    "correct-downscaling",
    "linear-downscaling",
    "sigmoid-upscaling",
    "dither-depth",
];

fn quality_values(q: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match q {
        "fast" => Some(&[
            ("scale", "bilinear"),
            ("cscale", "bilinear"),
            ("dscale", "bilinear"),
            ("correct-downscaling", "no"),
            ("linear-downscaling", "no"),
            ("sigmoid-upscaling", "no"),
            ("dither-depth", "no"),
        ]),
        "high" => Some(&[
            ("scale", "spline36"),
            ("cscale", "spline36"),
            ("dscale", "mitchell"),
            ("correct-downscaling", "yes"),
            ("linear-downscaling", "yes"),
            ("sigmoid-upscaling", "yes"),
            ("dither-depth", "auto"),
        ]),
        _ => None,
    }
}

pub struct ClipMsg(pub String);

/// 預先解析的下一部
pub struct Prefetch {
    pub url: PathBuf,
    pub file: PathBuf,
    /// 解析時的畫質設定(ytdl-format),改了就不能沿用
    pub format: String,
    pub ready: Arc<AtomicBool>,
    /// yt-dlp 已經結束(成功或失敗)
    pub done: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub at: Instant,
    /// 用這個結果開過但失敗了(串流網址失效等):不再使用
    pub bad: bool,
    /// 組好的直接開啟方式(第一次使用時組;Some(None) = 無法直接開)
    pub direct: Option<Option<crate::ytdirect::Direct>>,
}

/// 用預先解析的結果開啟的方式
pub enum LoadPlan {
    /// 直接開串流(不執行 yt-dlp)
    Direct { url: String, opts: String, subs: Vec<crate::ytdirect::SubTrack> },
    /// 交給 ytdl hook,但讓 yt-dlp 讀預先解析的結果(--load-info-json)
    Hook(String),
}

/// 讀取響度量測值的非同步請求代號
pub const AGC_UD: u64 = 7001;
/// 讀取 AV1 影片實際解碼方式的非同步請求代號
pub const AV1_UD: u64 = 7002;
const TARGET_LUFS: f64 = -14.0;
/// 最多放大多少。太大會把壓縮雜訊一起放大,大聲段落也得靠限幅器硬壓
const MAX_BOOST_DB: f64 = 8.0;
const MAX_CUT_DB: f64 = -20.0;
/// 每次量測(約 200ms)最多降低 / 放大多少 dB
const AGC_CUT_STEP_DB: f64 = 2.0;
const AGC_BOOST_STEP_DB: f64 = 0.3;

impl App {
    // -----------------------------------------------------------------------
    // 啟動時套用的 mpv 設定
    // -----------------------------------------------------------------------

    /// mpv 初始化前呼叫:串流、字幕相關選項。
    pub(crate) fn init_options(mpv: &Mpv, settings: &Settings, gpu: &str) {
        mpv.option("ytdl", "yes");
        mpv.option("ytdl-format", &ytdl_format(&settings.stream_quality, avoid_av1(settings, gpu)));
        // 注意:mpv_set_option_string 不支援 "-append" 型式;路徑用 mpv 的 %長度% 語法跳脫,
        // 避免路徑中的逗號、等號被當成清單分隔符號。
        if let Some(p) = tool_path("yt-dlp") {
            mpv.option("script-opts", &format!("ytdl_hook-ytdl_path={}", mpv_escape(&p.display().to_string())));
        }
        mpv.option("ytdl-raw-options", &ytdl_raw_base());
        mpv.option("sub-auto", "fuzzy");
        // 字幕語言偏好:繁體中文優先(人工的 zh-Hant / zh-TW,再來是 YouTube 自動翻譯的 zh-Hant),
        // 其次其他中文;都沒有時照 mpv 預設(檔案標示的預設字幕)
        mpv.option("slang", SUB_LANG_PREF);
        mpv.option("sub-file-paths", "sub;subs;Subs;subtitles;Subtitles;字幕");
        mpv.option("af", &af_chain(&settings.audio_norm));
        mpv.option("network-timeout", "30");
    }

    /// mpv 初始化後呼叫。
    pub(crate) fn init_after(&mut self) {
        self.mpv.request_log("error");
        self.quality_defaults = QUALITY_KEYS
            .iter()
            .map(|k| (k.to_string(), self.mpv.get_string(k).unwrap_or_default()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        self.apply_quality();
    }

    // -----------------------------------------------------------------------
    // 音軌 / 字幕
    // -----------------------------------------------------------------------

    /// 從 `track-list` 屬性(mpv_node 陣列,隨屬性變更事件送來)建立音軌清單。
    pub(crate) fn apply_tracks(&mut self, list: &crate::mpv::Value) {
        self.tracks.clear();
        // 主字幕(main-selection = 0)以清單為準:sub-reload 時 mpv 先移除再加回,
        // sid 的變更通知可能停在「no」,不會再通知選回來的那一條
        let mut primary_sub: Option<String> = None;
        for t in list.as_array().iter().take(200) {
            if t.get("type").and_then(|v| v.as_str()) == Some("sub")
                && t.get("selected").and_then(|v| v.as_bool()).unwrap_or(false)
                && t.get("main-selection").and_then(|v| v.as_i64()) == Some(0)
            {
                primary_sub = t.get("id").and_then(|v| v.as_i64()).map(|i| i.to_string());
            }
        }
        if let Some(id) = primary_sub {
            if self.sub_user_off {
                // 使用者已手動關閉字幕:攔截在途的非同步 sub-add select 或 mpv 自動選軌
                dbg_t(&format!("apply_tracks: clearing unexpected primary_sub={id} while sub_user_off=true"));
                self.mpv.set_str("sid", "no");
                self.sid = "no".into();
            } else {
                self.sid = id;
            }
            self.sub_reloading = false;
        }
        for t in list.as_array().iter().take(200) {
            let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default();
            let b = |k: &str| t.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
            let id = t.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
            if id < 0 {
                continue;
            }
            let ext_file = s("external-filename");
            let t = Track {
                id,
                title: clip_text(s("title"), 200),
                lang: clip_text(s("lang"), 32),
                codec: clip_text(s("codec"), 32),
                external: b("external"),
                default: b("default"),
                channels: t.get("demux-channel-count").and_then(|v| v.as_i64()).unwrap_or(0),
                kind: clip_text(s("type"), 16),
                // 路徑上限:超長的不處理(只用來找外部字幕檔)
                // 內容直接放在網址裡的字幕(Bilibili 的 CC / AI 字幕:edl://...;%長度%data://text/plain,<SRT>)整段保留,翻譯時要用
                external_filename: if ext_file.len() <= 4096 || (ext_file.len() <= 8 * 1024 * 1024 && (ext_file.starts_with("data:") || (ext_file.starts_with("edl://") && ext_file.contains("%data:")))) { ext_file.to_string() } else { String::new() },
                selected: b("selected"),
                yt: YtSub::classify(ext_file),
            };
            if crate::dbg_on() {
                eprintln!("track {} {}{}", t.kind, t.label(), if t.selected { " [selected]" } else { "" });
            }
            // 我們產生的字幕(重新載入後 mpv 會丟掉標題與語言):補回來
            let mut t = t;
            if t.kind == "sub" && t.external && t.title.is_empty() {
                if let Some(title) = self.sub_titles.get(&PathBuf::from(&t.external_filename)) {
                    t.title = title.clone();
                    t.lang = "zh-Hant".into();
                }
            }
            self.tracks.push(t);
        }
        self.after_tracks_changed();
    }

    fn tracks_of(&self, kind: &str) -> Vec<Track> {
        self.tracks.iter().filter(|t| t.kind == kind).cloned().collect()
    }

    pub(crate) fn select_track(&mut self, kind: &str, id: Option<i64>) {
        let prop = if kind == "audio" { "aid" } else { "sid" };
        let v = id.map(|i| i.to_string()).unwrap_or_else(|| "no".into());
        self.mpv.set_str(prop, &v);
        if kind == "audio" {
            self.aid = v;
        } else {
            self.sid = v;
            self.sub_user_off = id.is_none();
            self.sub_autoselected_for = self.cur_path.clone();
            self.sub_reloading = false;
            if let Some(tid) = id {
                if self.sub_needs_reload.remove(&tid) {
                    self.mpv.command_async(&["sub-reload", &tid.to_string()]);
                    self.sub_reloading = true;
                }
            }
            self.update_bilingual();
        }
        let label = match id {
            None => "關閉".to_string(),
            Some(i) => self
                .tracks
                .iter()
                .find(|t| t.kind == kind && t.id == i)
                .map(|t| t.label())
                .unwrap_or_else(|| format!("#{i}")),
        };
        self.osd(format!("{}: {}", if kind == "audio" { "音軌" } else { "字幕" }, label));
    }

    pub(crate) fn cycle_track(&mut self, kind: &str) {
        let list = self.tracks_of(kind);
        if list.is_empty() {
            self.osd(if kind == "audio" { "沒有音軌" } else { "沒有字幕" });
            return;
        }
        let cur = if kind == "audio" { &self.aid } else { &self.sid };
        let cur_idx = list.iter().position(|t| t.id.to_string() == *cur);
        // 字幕循環包含「關閉」;音軌不包含
        let next = match cur_idx {
            Some(i) if i + 1 < list.len() => Some(list[i + 1].id),
            Some(_) if kind == "sub" => None,
            _ => Some(list[0].id),
        };
        self.select_track(kind, next);
    }

    pub(crate) fn toggle_sub_visibility(&mut self) {
        self.sub_visible = !self.sub_visible;
        self.mpv.set_flag("sub-visibility", self.sub_visible);
        self.mpv.set_flag("secondary-sub-visibility", self.sub_visible);
        self.osd(if self.sub_visible { "顯示字幕" } else { "隱藏字幕" });
    }

    pub(crate) fn add_subtitle(&mut self, p: &Path) {
        if !self.st.loaded {
            self.osd("請先開啟影片再載入字幕");
            return;
        }
        let ps = p.to_string_lossy().into_owned();
        if self.mpv.command(&["sub-add", &ps, "select"]).is_ok() {
            self.sub_user_off = false;
            self.sub_autoselected_for = self.cur_path.clone();
            self.osd(format!("已載入字幕: {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        } else {
            self.osd("無法載入字幕檔");
        }
    }

    pub(crate) fn open_sub_dialog(&mut self) {
        #[cfg(windows)]
        {
            if let Some(f) = rfd::FileDialog::new().add_filter("字幕", SUB_EXTS).pick_file() {
                self.add_subtitle(&f);
            }
        }
        #[cfg(not(windows))]
        self.osd("此平台沒有檔案對話框,請把字幕檔拖進視窗");
    }

    fn adjust_delay(&mut self, prop: &str, d: f64) {
        let cur = if prop == "sub-delay" { self.sub_delay } else { self.audio_delay };
        let v = ((cur + d) * 10.0).round() / 10.0;
        self.mpv.set_f64(prop, v);
        if prop == "sub-delay" {
            self.sub_delay = v;
            self.osd(format!("字幕延遲 {v:+.1} 秒"));
        } else {
            self.audio_delay = v;
            self.osd(format!("音訊延遲 {v:+.1} 秒"));
        }
    }

    pub(crate) fn tracks_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("音軌 / 字幕", |ui| {
            ui.set_min_width(260.0);
            let audio = self.tracks_of("audio");
            let subs = self.tracks_of("sub");
            let mut pick: Option<(&str, Option<i64>)> = None;

            ui.label(RichText::new("音軌 (K 切換)").strong());
            if audio.is_empty() {
                ui.label(RichText::new("(沒有音軌)").weak());
            }
            for t in &audio {
                if ui.selectable_label(self.aid == t.id.to_string(), t.label()).clicked() {
                    pick = Some(("audio", Some(t.id)));
                }
            }
            ui.horizontal(|ui| {
                ui.label(format!("音訊延遲 {:+.1}s", self.audio_delay));
                if ui.small_button("-0.1").clicked() {
                    pick = Some(("adelay-", None));
                }
                if ui.small_button("+0.1").clicked() {
                    pick = Some(("adelay+", None));
                }
            });
            ui.separator();

            ui.label(RichText::new("字幕 (J 切換、V 顯示/隱藏)").strong());
            if ui.selectable_label(self.sid == "no", "關閉").clicked() {
                pick = Some(("sub", None));
            }
            for t in &subs {
                if ui.selectable_label(self.sid == t.id.to_string(), t.label()).clicked() {
                    pick = Some(("sub", Some(t.id)));
                }
            }
            ui.horizontal(|ui| {
                ui.label(format!("字幕延遲 {:+.1}s", self.sub_delay));
                if ui.small_button("-0.1").clicked() {
                    pick = Some(("sdelay-", None));
                }
                if ui.small_button("+0.1").clicked() {
                    pick = Some(("sdelay+", None));
                }
            });
            if ui.button("載入字幕檔…").clicked() {
                pick = Some(("load", None));
                ui.close();
            }
            ui.separator();
            if ui
                .button("翻譯目前字幕為繁體中文")
                .on_hover_text("外部字幕檔(SRT / ASS / VTT)以 Google Cloud Translation 翻譯;需要先設定 API 金鑰")
                .clicked()
            {
                pick = Some(("translate", None));
                ui.close();
            }
            let mut bil = self.settings.sub_style.bilingual;
            if ui.checkbox(&mut bil, "雙語字幕(上排繁中、下排原文)").changed() {
                pick = Some(("bilingual", None));
            }
            if ui.button("字幕樣式…").clicked() {
                pick = Some(("style", None));
                ui.close();
            }
            if ui.button("字幕翻譯設定…").clicked() {
                pick = Some(("trans_settings", None));
                ui.close();
            }

            match pick {
                Some(("adelay-", _)) => self.adjust_delay("audio-delay", -0.1),
                Some(("adelay+", _)) => self.adjust_delay("audio-delay", 0.1),
                Some(("sdelay-", _)) => self.adjust_delay("sub-delay", -0.1),
                Some(("sdelay+", _)) => self.adjust_delay("sub-delay", 0.1),
                Some(("load", _)) => self.open_sub_dialog(),
                Some(("translate", _)) => self.translate_current_sub(),
                Some(("bilingual", _)) => {
                    self.settings.sub_style.bilingual = !self.settings.sub_style.bilingual;
                    self.settings.save();
                    self.update_bilingual();
                    self.osd(if self.settings.sub_style.bilingual { "雙語字幕:開" } else { "雙語字幕:關" });
                }
                Some(("style", _)) => self.show_sub_style = true,
                Some(("trans_settings", _)) => self.show_trans_settings = true,
                Some((kind, id)) => self.select_track(kind, id),
                None => {}
            }
            // Bilibili 彈幕:和字幕分開控制
            self.danmaku_menu(ui);
        });
    }

    // -----------------------------------------------------------------------
    // A-B 循環
    // -----------------------------------------------------------------------

    pub(crate) fn ab_cycle(&mut self) {
        if !self.st.loaded {
            return;
        }
        let pos = self.st.pos;
        match self.ab {
            (None, _) => {
                self.ab = (Some(pos), None);
                self.mpv.set_str("ab-loop-a", &format!("{pos:.3}"));
                self.mpv.set_str("ab-loop-b", "no");
                self.osd(format!("A-B 循環:A = {}", fmt_time(pos)));
            }
            (Some(a), None) => {
                let (a, b) = if pos > a + 0.2 { (a, pos) } else { (pos, a) };
                if (b - a).abs() < 0.2 {
                    self.osd("B 點需要和 A 點相隔一點時間");
                    return;
                }
                self.ab = (Some(a), Some(b));
                self.mpv.set_str("ab-loop-a", &format!("{a:.3}"));
                self.mpv.set_str("ab-loop-b", &format!("{b:.3}"));
                self.osd(format!("A-B 循環:{} → {}", fmt_time(a), fmt_time(b)));
            }
            _ => self.ab_clear(true),
        }
    }

    pub(crate) fn ab_clear(&mut self, notify: bool) {
        self.ab = (None, None);
        self.mpv.set_str("ab-loop-a", "no");
        self.mpv.set_str("ab-loop-b", "no");
        if notify {
            self.osd("已取消 A-B 循環");
        }
    }

    // -----------------------------------------------------------------------
    // 複製畫面到剪貼簿(背景執行緒,不卡 UI)
    // -----------------------------------------------------------------------

    pub(crate) fn copy_frame(&mut self, ctx: &egui::Context) {
        if !self.st.loaded {
            return;
        }
        if self.clip_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let (mpv, clip, tx, busy, ctx) =
            (self.mpv.clone(), self.clip.clone(), self.clip_tx.clone(), self.clip_busy.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = (|| -> Result<String, String> {
                let (w, h, rgba) = mpv.screenshot_raw()?;
                let mut guard = clip.lock().map_err(|_| "剪貼簿鎖定失敗".to_string())?;
                if guard.is_none() {
                    *guard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
                }
                guard
                    .as_mut()
                    .unwrap()
                    .set_image(arboard::ImageData { width: w, height: h, bytes: std::borrow::Cow::Owned(rgba) })
                    .map_err(|e| e.to_string())?;
                Ok(format!("已複製畫面 ({w}×{h})"))
            })();
            let msg = match res {
                Ok(m) => m,
                Err(e) => format!("複製畫面失敗: {e}"),
            };
            let _ = tx.send(ClipMsg(msg));
            busy.store(false, Ordering::Release);
            ctx.request_repaint();
        });
    }

    pub(crate) fn poll_bg_messages(&mut self) {
        while let Ok(ClipMsg(m)) = self.clip_rx.try_recv() {
            self.osd(m);
        }
    }

    // -----------------------------------------------------------------------
    // 網址串流
    // -----------------------------------------------------------------------

    pub(crate) fn open_url(&mut self, url: &str) {
        let url = url.trim();
        if !is_url(url) {
            self.osd("不是有效的網址(需以 http:// 或 https:// 開頭)");
            return;
        }
        if self.try_import_playlist(url) {
            return;
        }
        self.prepare_target_tab();
        self.auto_name_play_tab("網址");
        self.cancel_yt_import();
        self.open_playlist(vec![PathBuf::from(url)], 0);
    }

    /// 使用者開了別的東西:放棄還在讀取中的播放清單(否則讀完會蓋掉新開的檔案)
    pub(crate) fn cancel_yt_import(&mut self) {
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        if self.yt_loading {
            self.yt_gen += 1;
            self.yt_loading = false;
        }
        self.yt_titles.clear();
        self.cancel_prefetch();
    }

    // -----------------------------------------------------------------------
    // YouTube 播放清單
    // -----------------------------------------------------------------------

    /// 網址是 YouTube 播放清單就在背景匯入,回傳 true;不是就回傳 false(照一般網址處理)。
    /// 網址同時指向某部影片(watch?v=...&list=...)時,先立刻播那部,清單讀完再補上。
    pub(crate) fn try_import_playlist(&mut self, url: &str) -> bool {
        let Some(list) = crate::ytlist::parse_url(url) else { return false };
        let Some(ytdlp) = self.ytdlp.clone() else {
            self.error = Some("匯入 YouTube 播放清單需要 yt-dlp。請重新執行 build.bat 下載。".into());
            return true;
        };
        // 匯入到播放中的分頁;它是保存的分頁時改開新分頁
        self.prepare_target_tab();
        self.auto_name_play_tab("YouTube 播放清單");
        // 取消上一次還沒完成的匯入,以及資料夾掃描
        if let Some(c) = self.yt_cancel.take() {
            c.store(true, Ordering::Release);
        }
        self.scan_gen += 1;
        self.scanning = false;
        self.yt_gen += 1;
        self.yt_loading = true;
        self.yt_fail_streak = 0;
        self.yt_titles.clear();
        self.cancel_prefetch();
        // 清單網址本身不是可播放的項目:不要讓「多選合併」把它當成清單的一項
        self.ipc_burst.retain(|p| p.to_str() != Some(url));
        let cancel = Arc::new(AtomicBool::new(false));
        self.yt_cancel = Some(cancel.clone());
        dbg_t(&format!("yt playlist import: list={} video={:?}", list.list, list.video));
        if let Some(v) = &list.video {
            self.open_playlist(vec![PathBuf::from(crate::ytlist::watch_url(v))], 0);
            self.osd("正在讀取播放清單…");
        } else {
            self.osd("正在讀取 YouTube 播放清單…");
        }
        crate::ytlist::spawn_fetch(
            self.yt_gen,
            list,
            ytdlp,
            tool_path("deno"),
            self.yt_cookie_args(),
            cancel,
            self.yt_tx.clone(),
            self.wake.clone(),
        );
        true
    }

    pub(crate) fn poll_yt(&mut self) {
        while let Ok(r) = self.yt_rx.try_recv() {
            if r.gen != self.yt_gen {
                continue; // 已經開了別的東西
            }
            // 第一頁先到時還在讀其餘部分:保留「讀取中」與取消用的旗標
            if !r.partial {
                self.yt_loading = false;
                self.yt_cancel = None;
            }
            dbg_t(&format!(
                "yt playlist fetched{}: {} entries, {} skipped, {:.0} ms, error={:?}",
                if r.partial { " (first page)" } else { "" },
                r.entries.len(),
                r.skipped,
                r.ms,
                r.error
            ));
            if let Some(e) = r.error {
                let msg = format!("無法讀取 YouTube 播放清單:\n{e}");
                if !self.yt_titles.is_empty() {
                    self.osd("無法讀取完整的播放清單,只播放已載入的部分"); // 第一頁已經在播
                } else if r.list.video.is_some() {
                    self.osd("無法讀取播放清單,只播放這部影片"); // 影片已經在播
                } else {
                    self.error = Some(msg);
                }
                continue;
            }
            if r.entries.is_empty() {
                if r.list.video.is_none() {
                    self.error = Some("這份播放清單裡沒有可以播放的影片(可能是私人或已刪除的影片)".into());
                }
                continue;
            }
            let mut list: Vec<PathBuf> = Vec::with_capacity(r.entries.len() + 1);
            self.yt_titles.clear();
            for e in &r.entries {
                let p = PathBuf::from(crate::ytlist::watch_url(&e.id));
                self.yt_titles.insert(p.clone(), e.title.clone());
                list.push(p);
            }
            let n = list.len();
            match r.list.video.as_deref().map(|v| PathBuf::from(crate::ytlist::watch_url(v))) {
                Some(cur) => {
                    // 正在播的那部:在清單裡就定位到它,不在(例如超過上限)就放在最前面
                    let idx = match list.iter().position(|p| *p == cur) {
                        Some(i) => i,
                        None => {
                            list.insert(0, cur.clone());
                            0
                        }
                    };
                    if self.cur_path.as_ref() == Some(&cur) {
                        self.playlist = list;
                        self.idx = idx;
                    } else {
                        self.open_playlist(list, idx);
                    }
                }
                None => {
                    // 完整清單在第一頁之後送到:正在播的影片還在清單裡就只換清單,不重新載入
                    match self.cur_path.as_ref().and_then(|c| list.iter().position(|p| p == c)) {
                        Some(i) if !self.playlist.is_empty() => {
                            self.playlist = list;
                            self.idx = i;
                        }
                        _ => self.open_playlist(list, 0),
                    }
                }
            }
            self.pl_dirty = true;
            if !r.title.is_empty() {
                self.auto_name_play_tab(&r.title);
            }
            let name = if r.title.is_empty() { "播放清單".to_string() } else { format!("「{}」", r.title) };
            let skipped = if r.skipped > 0 { format!(",略過 {} 部無法播放的影片", r.skipped) } else { String::new() };
            if r.partial {
                self.osd(format!("已載入{name}的前 {n} 部,正在讀取其餘…"));
            } else {
                self.osd(format!("已匯入{name}:{n} 部{skipped}"));
            }
        }
    }

    /// 背景預先解析 YouTube 清單的下一部與上一部(一次只跑一個 yt-dlp,下一部優先)。
    /// 結果保留給「目前、上一部、下一部」三部:往下播之後,剛播完的那部就是新的「上一部」,不必重新解析。
    /// 播放中每秒呼叫一次;沒事做時很快就返回。
    pub(crate) fn start_prefetch_next(&mut self) {
        let Some(cur) = self.cur_path.clone() else { return };
        if !self.yt_titles.contains_key(&cur) {
            return; // 只對匯入的 YouTube 清單做
        }
        let format = self.ytdl_fmt();
        let window: Vec<PathBuf> = [Some(self.idx), Some(self.idx + 1), self.idx.checked_sub(1)].into_iter().flatten().filter_map(|i| self.playlist.get(i).cloned()).collect();
        // 不在範圍內、太舊、畫質設定改了、用過失敗的:停掉並刪檔
        let before = self.yt_prefetch.len();
        let mut kept = Vec::new();
        for p in self.yt_prefetch.drain(..) {
            if window.contains(&p.url) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad {
                kept.push(p);
            } else {
                p.cancel.store(true, Ordering::Release);
            }
        }
        self.yt_prefetch = kept;
        if self.yt_prefetch.len() != before || !self.prefetch_dir_cleaned {
            let keep: Vec<PathBuf> = self.yt_prefetch.iter().flat_map(|p| [p.file.clone(), crate::ytlist::chapters_file(&p.file)]).collect();
            crate::ytlist::clear_prefetch_dir(&keep);
            self.prefetch_dir_cleaned = true;
        }
        // 一次只跑一個(不和正在播的影片搶網路與 CPU)
        if self.yt_prefetch.iter().any(|p| !p.done.load(Ordering::Acquire)) {
            return;
        }
        let (Some(ytdlp), Some(dir)) = (self.ytdlp.clone(), crate::ytlist::prefetch_dir()) else { return };
        for i in [Some(self.idx + 1), self.idx.checked_sub(1)].into_iter().flatten() {
            let Some(url) = self.playlist.get(i).cloned() else { continue };
            // 已經有了(含解析失敗的:不重試,等它離開範圍)
            if !self.yt_titles.contains_key(&url) || self.yt_prefetch.iter().any(|p| p.url == url) {
                continue;
            }
            // 只接受從清單匯入時驗證過的 watch 網址,影片 ID 再驗證一次
            let Some(id) = url.to_str().and_then(|s| s.strip_prefix("https://www.youtube.com/watch?v=")).filter(|i| crate::ytlist::valid_video_id(i)).map(str::to_string) else {
                continue;
            };
            let file = crate::ytlist::prefetch_file(&dir, &id);
            let (ready, done, cancel) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            dbg_t(&format!("yt prefetch start: {id} ({})", if i > self.idx { "next" } else { "previous" }));
            crate::ytlist::spawn_prefetch(id, file.clone(), format.clone(), ytdlp, tool_path("deno"), self.yt_cookie_args(), ready.clone(), done.clone(), cancel.clone());
            self.yt_prefetch.push(Prefetch { url, file, format, ready, done, cancel, at: Instant::now(), bad: false, direct: None });
            return;
        }
    }

    /// 直接執行 yt-dlp 讀 YouTube 時的登入參數(沒設定、或這次執行期間讀取失敗過時是空的)
    fn yt_cookie_args(&self) -> Vec<String> {
        if self.yt_cookie_failed {
            return Vec::new();
        }
        yt_cookies(&self.settings).map(|c| c.cli_args()).unwrap_or_default()
    }

    pub(crate) fn cancel_prefetch(&mut self) {
        for p in self.yt_prefetch.drain(..) {
            p.cancel.store(true, Ordering::Release);
        }
        self.prefetch_dir_cleaned = false;
    }

    /// 用這個網址的預先解析結果開失敗了(或串流中斷要重新取得網址):之後不再用它
    pub(crate) fn prefetch_mark_bad(&mut self, path: &Path) {
        for p in self.yt_prefetch.iter_mut().filter(|p| p.url == path) {
            p.bad = true;
        }
    }

    /// 這部影片可以直接開(預先解析好、組得出串流網址)時,回傳組好的結果
    fn prefetch_direct(&mut self, path: &Path) -> Option<crate::ytdirect::Direct> {
        let format = self.ytdl_fmt();
        let p = self.yt_prefetch.iter_mut().find(|p| p.url == path)?;
        let usable = p.ready.load(Ordering::Acquire) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad && p.file.is_file();
        if !usable {
            return None;
        }
        if p.direct.is_none() {
            let t0 = Instant::now();
            let d = std::fs::read(&p.file).ok().and_then(|j| crate::ytdirect::build(&j));
            dbg_t(&format!("yt direct build: {} in {:.1} ms", d.is_some(), t0.elapsed().as_secs_f64() * 1000.0));
            p.direct = Some(d);
        }
        p.direct.clone().flatten()
    }

    /// 直接開啟用的 per-file 選項(含章節檔)
    fn direct_opts(&self, path: &Path, d: &crate::ytdirect::Direct) -> String {
        let mut opts = vec!["access-references=yes".to_string()];
        opts.extend(d.opts.iter().cloned());
        if let (Some(ch), Some(p)) = (&d.chapters, self.yt_prefetch.iter().find(|p| p.url == path)) {
            let f = crate::ytlist::chapters_file(&p.file);
            if std::fs::write(&f, ch).is_ok() {
                opts.push(format!("chapters-file={}", mpv_escape(&f.to_string_lossy())));
            }
        }
        opts.join(",")
    }

    /// 要開的網址有可用的預先解析結果時,回傳開啟方式(並記下用了預先解析的結果)。
    /// 結果太舊、畫質設定已經改了、還沒解析完,就回傳 None,照一般方式讓 ytdl hook 自己解析。
    pub(crate) fn prefetch_plan(&mut self, path: &Path) -> Option<LoadPlan> {
        if let Some(d) = self.prefetch_direct(path) {
            self.yt_prefetch_used = Some(path.to_path_buf());
            dbg_t("yt prefetch used (direct)");
            let opts = self.direct_opts(path, &d);
            return Some(LoadPlan::Direct { url: d.url, opts, subs: d.subs });
        }
        let format = self.ytdl_fmt();
        let p = self.yt_prefetch.iter().find(|p| p.url == path)?;
        let usable = p.ready.load(Ordering::Acquire) && p.format == format && p.at.elapsed() < crate::ytlist::PREFETCH_MAX_AGE && !p.bad && p.file.is_file();
        if !usable {
            dbg_t("yt prefetch not usable (not ready / stale / format changed / failed before)");
            return None;
        }
        // 無法直接開(直播等):讓 yt-dlp 讀結果檔。ytdl-raw-options 是整串取代,要連同原本的固定參數一起給
        let raw = format!("{},load-info-json={}", ytdl_raw_base(), mpv_escape(&p.file.to_string_lossy()));
        self.yt_prefetch_used = Some(path.to_path_buf());
        dbg_t("yt prefetch used (load-info-json)");
        Some(LoadPlan::Hook(format!("access-references=yes,ytdl-raw-options={}", mpv_escape(&raw))))
    }

    // -----------------------------------------------------------------------
    // 清單的下一部先交給 mpv(prefetch-playlist):快播完時 mpv 就先開好下一部的串流,
    // 播完直接接上(或按「下一部」時直接切過去),不必重新開啟
    // -----------------------------------------------------------------------

    /// 剩下多少秒時把下一部排進 mpv 的播放清單。
    /// 不早點排:排了之後串流中斷也會被 mpv 當成播完而跳下一部(就不會自動重連)
    const QUEUE_NEXT_SECS: f64 = 60.0;

    /// 每秒呼叫:符合條件就把下一部排進 mpv 的清單;條件不再成立就撤掉
    pub(crate) fn queue_next_tick(&mut self) {
        let next = self.playlist.get(self.idx + 1).cloned();
        let want = self.settings.end_action == "next"
            && self.st.loaded
            && self.st.dur > 0.0
            && self.cur_path.as_ref().is_some_and(|c| self.yt_titles.contains_key(c))
            && next.as_ref().is_some_and(|n| self.yt_titles.contains_key(n));
        if let Some(q) = self.mpv_next.clone() {
            // 已排入的不再是下一部(清單改了、設定改了):撤掉
            if !want || next.as_ref() != Some(&q) {
                dbg_t("mpv next: removed");
                self.mpv.command_async(&["playlist-clear"]);
                self.mpv_next = None;
            }
            return;
        }
        if !want || self.st.dur - self.st.pos > Self::QUEUE_NEXT_SECS {
            return;
        }
        let Some(next) = next else { return };
        let Some(d) = self.prefetch_direct(&next) else { return };
        let mut opts = self.direct_opts(&next, &d);
        // 下一部自己的開始位置與自動選軌(這些選項在 mpv 自己接到下一部時就要生效)
        let start = self.resume.get(&next.to_string_lossy()).filter(|s| *s > 5.0).map(|s| format!("{s:.3}")).unwrap_or_else(|| "none".into());
        opts.push_str(&format!(",start={start},aid=auto,sid=auto"));
        if self.mpv.command(&["loadfile", &d.url, "append", "-1", &opts]).is_ok() {
            dbg_t(&format!("mpv next: queued {}", next.display()));
            self.yt_pending_subs.insert(next.clone(), d.subs);
            self.mpv_next = Some(next);
        }
    }

    /// mpv 的 playlist-pos 變了:如果是接到了排好的下一部,同步程式自己的狀態
    pub(crate) fn on_playlist_pos(&mut self, pos: i64) {
        if pos != 1 {
            return;
        }
        let Some(next) = self.mpv_next.take() else { return };
        let requested = std::mem::take(&mut self.mpv_next_requested);
        dbg_t(&format!("mpv next: started ({})", if requested { "user" } else { "auto" }));
        if !requested {
            // mpv 播完自己接下去:清單的位置跟著往下
            match self.playlist.iter().position(|p| *p == next) {
                Some(i) => self.idx = i,
                None => {
                    // 清單已經沒有這部(極少見):照目前清單重新開
                    self.mpv.command_async(&["playlist-clear"]);
                    self.load_current();
                    return;
                }
            }
            self.advancing = Some(next.clone());
            self.load_current();
        }
        self.yt_prefetch_used = Some(next);
        // 只留正在播的這一項
        self.mpv.command_async(&["playlist-remove", "0"]);
    }

    /// 清單裡的 YouTube 影片無法播放時,自動跳到下一部。回傳 true 表示已處理(不顯示錯誤視窗)。
    pub(crate) fn yt_skip_failed(&mut self) -> bool {
        let Some(cur) = self.cur_path.clone() else { return false };
        let Some(title) = self.yt_titles.get(&cur).cloned() else { return false };
        // 連續失敗太多次就停下來顯示錯誤(例如網路斷線,整份清單都會失敗)
        if self.yt_fail_streak >= 5 || self.idx + 1 >= self.playlist.len() {
            return false;
        }
        self.yt_fail_streak += 1;
        self.osd(format!("無法播放,已跳過:{}", clip_text(&title, 60)));
        self.play_index(self.idx + 1);
        true
    }

    pub(crate) fn handle_paste(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pasted: Option<String> = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Paste(s) => Some(s.clone()),
                _ => None,
            })
        });
        let Some(s) = pasted else { return };
        let s = s.trim().trim_matches('"').to_string();
        if is_url(&s) {
            self.open_url(&s);
        } else {
            let p = PathBuf::from(&s);
            if p.is_file() && is_sub(&p) {
                self.add_subtitle(&p);
            } else if p.exists() {
                self.open_paths(vec![p], false);
            }
        }
    }

    pub(crate) fn url_window(&mut self, ctx: &egui::Context) {
        if !self.show_url {
            return;
        }
        let mut open = true;
        let mut go = false;
        let mut cancel = false;
        let first = !self.url_focused;
        egui::Window::new("開啟網址")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label("貼上影片網址:YouTube 等 yt-dlp 支援的網站,或直接的影片連結。");
                ui.label(RichText::new("YouTube 播放清單網址(含 list=)會匯入整份清單。").small().weak());
                let r = ui.add(TextEdit::singleline(&mut self.url_input).desired_width(440.0).hint_text("https://"));
                if first {
                    r.request_focus();
                    self.url_focused = true;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
                if self.ytdlp.is_none() {
                    ui.label(
                        RichText::new("找不到 yt-dlp:只能播放直接的影片連結。要看 YouTube,請重新執行 build.bat 下載 yt-dlp。")
                            .small()
                            .color(ACCENT),
                    );
                }
                ui.horizontal(|ui| {
                    if ui.button("開啟").clicked() {
                        go = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if go {
            let u = self.url_input.clone();
            if is_url(&u) {
                open = false;
                self.open_url(&u);
            } else {
                self.osd("不是有效的網址");
            }
        }
        if cancel || !open {
            self.show_url = false;
            self.url_focused = false;
        }
    }

    pub(crate) fn update_ytdlp(&mut self, ctx: &egui::Context) {
        let Some(exe) = self.ytdlp.clone() else {
            self.osd("找不到 yt-dlp");
            return;
        };
        self.osd("正在更新 yt-dlp…");
        let (tx, ctx) = (self.clip_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("-U");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let msg = match cmd.output() {
                Ok(o) => {
                    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
                    let last = text.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").to_string();
                    if o.status.success() {
                        format!("yt-dlp: {last}")
                    } else {
                        format!("yt-dlp 更新失敗: {last}")
                    }
                }
                Err(e) => format!("無法執行 yt-dlp: {e}"),
            };
            let _ = tx.send(ClipMsg(msg));
            ctx.request_repaint();
        });
    }

    // -----------------------------------------------------------------------
    // 畫質
    // -----------------------------------------------------------------------

    pub(crate) fn apply_quality(&mut self) {
        let mut failed: Vec<String> = Vec::new();
        match quality_values(&self.settings.render_quality) {
            Some(vals) => {
                for (k, v) in vals {
                    if !self.mpv.set_str(k, v) {
                        failed.push(k.to_string());
                    }
                }
            }
            None => {
                for (k, v) in self.quality_defaults.clone() {
                    if !self.mpv.set_str(&k, &v) {
                        failed.push(k);
                    }
                }
            }
        }
        if !self.mpv.set_flag("deband", self.settings.deband) {
            failed.push("deband".into());
        }
        if !failed.is_empty() {
            self.osd(format!("部分畫質選項不支援: {}", failed.join(", ")));
        }
        self.redraw.store(true, Ordering::Release);
    }

    fn apply_adjust(&mut self) {
        for (i, k) in ["brightness", "contrast", "saturation", "gamma"].iter().enumerate() {
            self.mpv.set_f64(k, self.adjust[i].round());
        }
        self.redraw.store(true, Ordering::Release);
    }

    pub(crate) fn apply_af(&mut self) {
        let af = af_chain(&self.settings.audio_norm);
        if !self.mpv.set_str("af", &af) {
            self.osd("音量平衡濾鏡無法套用");
        }
        self.agc_reset();
    }

    // -----------------------------------------------------------------------
    // YouTube 標準音量:自己的自動增益控制
    //
    // 和 YouTube 一樣依「整體響度」(integrated loudness)決定增益;
    // 影片剛開始、還沒量到足夠內容時先用短期響度。靜音時維持目前增益。
    // -----------------------------------------------------------------------

    pub(crate) fn agc_reset(&mut self) {
        self.agc_gain = 0.0;
        self.agc_valid = false;
        self.agc_pending = false;
        if self.settings.audio_norm == "youtube" {
            self.mpv.command_async(&["af-command", "spgain", "volume", "1.0"]);
        }
    }

    /// 偵錯:每秒印出濾鏡輸出的瞬間響度(-120 以下 = 沒有聲音)
    /// 偵錯(SP_DEBUG_IP):每秒印出 mpv 的畫面同步 / 插幀狀態
    pub(crate) fn ip_debug_tick(&mut self) {
        if std::env::var_os("SP_DEBUG_IP").is_none() || !self.st.loaded || self.ip_debug_last.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.ip_debug_last = Instant::now();
        let g = |k: &str| self.mpv.get_string(k).unwrap_or_else(|| "-".into());
        eprintln!(
            "ip pos={:.1} interpolation={} video-sync={} display-sync-active={} vsync-ratio={} est-display-fps={} display-fps={} container-fps={} mistimed={} delayed={} drops={} speed-corr={}",
            self.st.pos,
            g("interpolation"),
            g("video-sync"),
            g("display-sync-active"),
            g("vsync-ratio"),
            g("estimated-display-fps"),
            g("display-fps"),
            g("container-fps"),
            g("mistimed-frame-count"),
            g("vo-delayed-frame-count"),
            g("frame-drop-count"),
            g("video-speed-correction"),
        );
    }

    pub(crate) fn af_debug_tick(&mut self) {
        if std::env::var_os("SP_DEBUG_AF").is_none() || !self.st.loaded {
            return;
        }
        if self.af_debug_last.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.af_debug_last = Instant::now();
        let out = self.mpv.get_string("af-metadata/outmeter").unwrap_or_default();
        let m = serde_json::from_str::<serde_json::Value>(&out).ok().and_then(|v| v.get("lavfi.r128.M").and_then(|x| x.as_str()).map(str::to_string));
        let apts = self.mpv.get_f64("audio-pts").unwrap_or(f64::NAN);
        let ao = self.mpv.get_string("current-ao").unwrap_or_default();
        let params = self.mpv.get_string("audio-out-params/samplerate").unwrap_or_default();
        eprintln!("af-out idx={} pos={:.1} apts={apts:.1} paused={} M={:?} aid={} ao={ao} rate={params} vol={} mute={}", self.idx, self.st.pos, self.st.paused, m, self.aid, self.st.volume, self.st.mute);
    }

    pub(crate) fn agc_tick(&mut self) {
        if self.settings.audio_norm != "youtube" || !self.st.loaded || self.st.paused {
            return;
        }
        let wait = if self.agc_pending { Duration::from_millis(1000) } else { Duration::from_millis(200) };
        if self.agc_last.elapsed() >= wait {
            self.mpv.get_string_async("af-metadata/spmeter", AGC_UD);
            self.agc_pending = true;
            self.agc_last = Instant::now();
        }
    }

    pub(crate) fn agc_on_reply(&mut self, json: &str) {
        self.agc_pending = false;
        if self.settings.audio_norm != "youtube" {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
        let num = |k: &str| v.get(k).and_then(|x| x.as_str()).and_then(|x| x.trim().parse::<f64>().ok()).filter(|x| x.is_finite());
        let (i, st) = (num("lavfi.r128.I"), num("lavfi.r128.S"));
        // -60 LUFS 以下視為靜音 / 尚無資料
        let loud = i.filter(|x| *x > -60.0).or(st.filter(|x| *x > -60.0));
        let Some(l) = loud else { return };
        let target = (TARGET_LUFS - l).clamp(MAX_CUT_DB, MAX_BOOST_DB);
        let new_gain = if self.agc_valid {
            // 不對稱平滑:降低要快(每次 2 dB,約每秒 10 dB),放大要慢(每次 0.3 dB,約每秒 1.5 dB)。
            // 安靜的前奏量到很低的響度時不會一下子放大太多,等副歌進來再靠限幅器硬壓而破音。
            self.agc_gain + (target - self.agc_gain).clamp(-AGC_CUT_STEP_DB, AGC_BOOST_STEP_DB)
        } else {
            // 第一次量到:需要降低就直接降,需要放大則從 0 dB 慢慢加上去
            target.min(0.0)
        };
        self.agc_valid = true;
        if (new_gain - self.agc_gain).abs() > 0.05 || std::env::var_os("SP_DEBUG_LOG").is_some() {
            if std::env::var_os("SP_DEBUG_LOG").is_some() {
                eprintln!("agc I={i:?} S={st:?} target={target:.1}dB gain={new_gain:.1}dB");
            }
            self.agc_gain = new_gain;
            self.mpv.command_async(&["af-command", "spgain", "volume", &format!("{new_gain:.2}dB")]);
        }
    }

    fn apply_stream_quality(&mut self) {
        let f = self.ytdl_fmt();
        self.mpv.set_str("ytdl-format", &f);
        // 正在播放串流:從目前位置重新載入以套用新畫質
        if self.cur_path.as_deref().map(is_url_path).unwrap_or(false) && self.st.loaded {
            let pos = self.st.pos;
            if let Some(p) = self.cur_path.clone() {
                self.load_start = format!("{pos:.3}");
                let _ = self.loadfile(&p);
                self.st.loaded = false;
                self.osd("以新畫質重新載入串流…");
            }
        }
    }

    pub(crate) fn quality_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("畫質", |ui| {
            ui.set_min_width(240.0);
            ui.label(RichText::new("渲染品質").strong());
            let mut q = self.settings.render_quality.clone();
            ui.radio_value(&mut q, "fast".to_string(), "流暢(低耗電,適合弱顯示卡)");
            ui.radio_value(&mut q, "standard".to_string(), "標準(mpv 預設)");
            ui.radio_value(&mut q, "high".to_string(), "高品質(較耗顯示卡)");
            if q != self.settings.render_quality {
                self.settings.render_quality = q;
                self.apply_quality();
                self.settings.save();
            }
            let mut db = self.settings.deband;
            if ui.checkbox(&mut db, "去色帶(改善漸層的條紋)").changed() {
                self.settings.deband = db;
                self.apply_quality();
                self.settings.save();
            }
            ui.separator();

            ui.label(RichText::new("串流畫質(YouTube 等)").strong());
            let mut sq = self.settings.stream_quality.clone();
            for (v, l) in [
                ("best", "最佳"),
                ("2160", "2160p (4K)"),
                ("1440", "1440p"),
                ("1080", "1080p"),
                ("720", "720p"),
                ("480", "480p"),
                ("audio", "僅音訊"),
            ] {
                ui.radio_value(&mut sq, v.to_string(), l);
            }
            ui.add_space(4.0);
            ui.label(RichText::new("AV1 編碼").strong());
            let mut am = self.settings.av1_mode.clone();
            ui.radio_value(&mut am, "auto".to_string(), "自動(顯示卡不能硬體解碼時避開)");
            ui.radio_value(&mut am, "avoid".to_string(), "一律避開");
            ui.radio_value(&mut am, "allow".to_string(), "不避開");
            let via = self.settings.av1_hw_via.as_str();
            let status = match (self.settings.av1_hw, self.settings.av1_hw_gpu == self.gl_renderer) {
                (Some(true), true) => "這張顯示卡:可以硬體解碼 AV1",
                (Some(false), true) if via.starts_with("nvdec") || via.starts_with("cuda") => {
                    "AV1 只能交給 NVIDIA 獨顯解碼(會喚醒獨顯、較耗電):自動模式會避開"
                }
                (Some(false), true) => "這張顯示卡:無法硬體解碼 AV1(自動模式會避開)",
                _ => "這張顯示卡:尚未偵測(第一次播放 AV1 串流時偵測)",
            };
            ui.label(RichText::new(status).small().weak());
            if sq != self.settings.stream_quality || am != self.settings.av1_mode {
                self.settings.stream_quality = sq;
                self.settings.avoid_av1 = am == "avoid";
                self.settings.av1_mode = am;
                self.apply_stream_quality();
                self.settings.save();
            }
            ui.separator();

            ui.label(RichText::new("畫面調整").strong());
            let mut changed = false;
            for (i, name) in ["亮度", "對比", "飽和度", "Gamma"].iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{name:<4}"));
                    ui.spacing_mut().slider_width = 150.0;
                    changed |= ui.add(Slider::new(&mut self.adjust[i], -50.0..=50.0).step_by(1.0)).changed();
                });
            }
            if ui.button("重設畫面調整").clicked() {
                self.adjust = [0.0; 4];
                changed = true;
            }
            if changed {
                self.apply_adjust();
            }
        });
    }
}

#[allow(dead_code)]
pub fn channel() -> (mpsc::Sender<ClipMsg>, mpsc::Receiver<ClipMsg>) {
    mpsc::channel()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_from_setting() {
        assert_eq!(Cookies::from_setting("off", ""), None);
        assert_eq!(Cookies::from_setting("bogus", ""), None);
        let c = Cookies::from_setting("firefox", "").unwrap();
        assert_eq!(c.raw_opt(), "cookies-from-browser=firefox");
        assert_eq!(c.cli_args(), vec!["--cookies-from-browser".to_string(), "firefox".to_string()]);
        // 相對路徑、不存在的檔案都不用
        assert_eq!(Cookies::from_setting("file", "cookies.txt"), None);
        assert_eq!(Cookies::from_setting("file", r"C:\no\such\cookies.txt"), None);
        let f = std::env::temp_dir().join(format!("sp-test-cookies-{}.txt", std::process::id()));
        std::fs::write(&f, "# Netscape HTTP Cookie File\n").unwrap();
        let s = f.to_string_lossy().into_owned();
        let c = Cookies::from_setting("file", &s).unwrap();
        assert_eq!(c.raw_opt(), format!("cookies=%{}%{s}", s.len()));
        assert_eq!(c.cli_args(), vec!["--cookies".to_string(), s.clone()]);
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn youtube_urls() {
        assert!(is_youtube(Path::new("https://www.youtube.com/watch?v=QtiSmhbnzm4")));
        assert!(is_youtube(Path::new("https://music.youtube.com/watch?v=QtiSmhbnzm4&list=RDAMVM1")));
        assert!(is_youtube(Path::new("https://youtu.be/QtiSmhbnzm4")));
        assert!(!is_youtube(Path::new("https://www.bilibili.com/video/BV1Xx411c7cH")));
        assert!(!is_youtube(Path::new("https://evil.example/www.youtube.com/watch?v=QtiSmhbnzm4")));
    }
}
