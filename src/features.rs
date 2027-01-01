//! 新增功能的共用部分:網址 / 字幕判斷、Cookies、YouTube 參數、畫質與音訊濾鏡字串、
//! 初始化選項、A-B 循環、複製畫面。音軌 / 字幕在 tracks.rs,網址串流在 yt.rs,畫質在 quality.rs。

use super::*;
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

/// FFmpeg HTTP 協定的底層自動重連選項(`stream-lavf-o`)。
/// - 一般 http(s) 直連在本程式隨附的 libmpv 0.42 預設走 `curl` 後端(內建 `curl-max-retries=5` 自動帶 Range 續傳);
///   HLS / DASH 分段與 `ffmpeg://` 則走 lavf 的 HTTP 協定,靠這組選項在短暫斷線時自動重連。
/// - 不加 `reconnect_at_eof`:避免直播或影片正常結束時被誤判為斷線而重連。
/// - `ytdl_hook` 與 `ytdirect` 設定 per-file `stream-lavf-o` 時會整串覆蓋全域值,因此統一由此函式組出完整清單。
pub fn lavf_opts(extra: &[(&str, &str)]) -> String {
    const BASE: &[(&str, &str)] = &[
        ("reconnect", "1"),
        ("reconnect_streamed", "1"),
        ("reconnect_on_network_error", "1"),
        ("reconnect_delay_max", "5"),
    ];
    BASE.iter()
        .chain(extra.iter())
        .map(|(k, v)| {
            if v.contains([',', '=', '%']) {
                format!("{k}={}", mpv_escape(v))
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// 網路串流開檔時的共用 per-file 快取選項:開頭先緩衝到門檻再播、基礎門檻調為 `pause_wait` 秒。
/// 以 per-file 選項帶給 `loadfile`,切換回本機或網路磁碟檔案時 mpv 會自動還原預設值(`1` 秒、`no`)。
pub fn stream_cache_opts(pause_wait: f64) -> String {
    format!("cache-pause-initial=yes,cache-pause-wait={pause_wait:.1}")
}

/// mpv 的字幕語言偏好(slang):繁中 → 其他中文
pub const SUB_LANG_PREF: &str = "zh-Hant,zh-TW,zh-HK,zht,cht,zh,chi,zho,zh-Hans,zh-CN,chs";

/// 向 yt-dlp 要的 YouTube 字幕語言(人工字幕與自動字幕都適用):
/// - zh-Hant:人工繁中,或 YouTube 從原文自動翻譯成的繁中(英、日、韓、簡中等任何原文都有)
/// - zh-Hans 等:其他中文
/// - en / ja / ko 與 *-orig:原文(雙語字幕的上排用)
///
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

/// Bilibili 網址要交給 yt-dlp / streamfast 的登入狀態;沒設定、或設定的檔案不存在時是 None
pub fn bili_cookies(settings: &Settings) -> Option<Cookies> {
    Cookies::from_setting(&settings.bili_cookies, &settings.bili_cookies_file)
}

/// Bilibili 網址要帶給 yt-dlp 的登入參數(ytdl-raw-options 的 key=value);沒設定、或設定的檔案不存在時是 None
pub fn bili_cookie_opt(settings: &Settings) -> Option<String> {
    bili_cookies(settings).map(|c| c.raw_opt())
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
    ytdl_raw_base_with_args(Some(&yt_extractor_args()))
}

/// 同 `ytdl_raw_base`,但可略過自訂 `extractor-args`(重試時退回 yt-dlp 內建預設用戶端)
pub fn ytdl_raw_base_with_args(extractor_args: Option<&str>) -> String {
    let js = match tool_path("deno") {
        // yt-dlp 需要 JavaScript 執行環境才能完整支援 YouTube
        Some(p) => format!("js-runtimes={}", mpv_escape(&format!("deno:{}", p.display()))),
        // 沒有附 deno 時不讓 yt-dlp 自己去找:它會搜尋工作目錄與 PATH,
        // 可能執行到別人放的 deno.exe(YouTube 部分影片會無法播放,但不會執行來路不明的程式)
        None => "no-js-runtimes=".to_string(),
    };
    // 自動字幕(含 YouTube 的機器翻譯)也要;語言清單含逗號,用 mpv 的 %長度% 跳脫
    match extractor_args {
        Some(ea) => format!("{js},write-auto-subs=,sub-langs={},extractor-args={}", mpv_escape(YT_SUB_LANGS), mpv_escape(ea)),
        None => format!("{js},write-auto-subs=,sub-langs={}", mpv_escape(YT_SUB_LANGS)),
    }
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
    /// 音樂檔內嵌的封面(mpv 把它當成影像軌)
    pub albumart: bool,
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
            extra.push(t!("外部", "external").into());
        }
        if self.default {
            extra.push(t!("預設", "default").into());
        }
        match self.yt {
            YtSub::Asr => extra.push(t!("語音辨識", "speech recognition").into()),
            YtSub::Mt => extra.push(t!("YouTube 機器翻譯", "YouTube machine translation").into()),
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
pub fn af_chain(settings: &Settings) -> String {
    // 等化器在最前面:音量平衡量的是等化後的響度
    let eq = crate::audio::eq_filter(settings.eq_enabled, &crate::audio::effective_gains(settings));
    let meter = std::env::var_os("SP_DEBUG_AF").is_some().then_some("@outmeter:lavfi=[ebur128=metadata=1]");
    // 音樂畫面的背景隨音樂律動:量音量(每段 RMS / 峰值),不改變聲音
    let viz = crate::musicbg::wants_meter(settings).then_some(crate::musicbg::VIZ_FILTER);
    [eq.as_deref(), Some(af_for(&settings.audio_norm)), viz, meter].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(",")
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

pub(crate) fn quality_values(q: &str) -> Option<&'static [(&'static str, &'static str)]> {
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
/// 音樂畫面背景的音量量測(af-metadata/viz)
pub const VIZ_UD: u64 = 7003;
/// 讀取 AV1 影片實際解碼方式的非同步請求代號
pub const AV1_UD: u64 = 7002;
/// 換片後讀取影片寬 / 高的非同步請求代號
pub const DW_UD: u64 = 7004;
pub const DH_UD: u64 = 7005;

#[cfg(test)]
mod ud_tests {
    /// 非同步讀取的 userdata 不能重複(回覆會交錯處理)
    #[test]
    fn userdata_ids_are_unique() {
        let ids = [super::AGC_UD, super::VIZ_UD, super::AV1_UD, super::DW_UD, super::DH_UD];
        for (i, a) in ids.iter().enumerate() {
            assert!(!ids[i + 1..].contains(a), "duplicate userdata {a}");
        }
    }
}
pub(crate) const TARGET_LUFS: f64 = -14.0;
/// 最多放大多少。太大會把壓縮雜訊一起放大,大聲段落也得靠限幅器硬壓
pub(crate) const MAX_BOOST_DB: f64 = 8.0;
pub(crate) const MAX_CUT_DB: f64 = -20.0;
/// 每次量測(約 200ms)最多降低 / 放大多少 dB
pub(crate) const AGC_CUT_STEP_DB: f64 = 2.0;
pub(crate) const AGC_BOOST_STEP_DB: f64 = 0.3;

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
        mpv.option("af", &af_chain(settings));
        mpv.option("network-timeout", "30");
        mpv.option("stream-lavf-o", &lavf_opts(&[]));
        // 網址串流走 mpv 的 curl 後端,預設送開放式 Range(`bytes=0-`)。Bilibili 的 akamaized 鏡像主機會對它回 HTTP 403,
        // 那一軌(影像或聲音)就被當成播完 → 只有聲音 / 只有影像(實測 8/8 失敗;限制每次請求長度後 0 失敗)。
        // YouTube 直連(ytdirect)原本就用同樣的值;這裡改成全域,讓經過 ytdl hook 的網址也一樣
        mpv.option("curl-max-request-size", crate::ytdirect::REQUEST_SIZE);
    }

    /// mpv 初始化後呼叫。
    pub(crate) fn init_after(&mut self) {
        let lvl = std::env::var("SP_MPV_LOG_LEVEL").unwrap_or_else(|_| if crate::dbg_on() { "warn".into() } else { "error".into() });
        self.mpv.request_log(&lvl);
        self.quality_defaults = QUALITY_KEYS
            .iter()
            .map(|k| (k.to_string(), self.mpv.get_string(k).unwrap_or_default()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        self.apply_quality();
        self.apply_video_opts();
        self.eq_in_chain = af_chain(&self.settings).contains("@eq:");
    }

    // -----------------------------------------------------------------------
    // 音軌 / 字幕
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
                self.osd(tf!("A-B 循環:A = {}", "A-B loop: A = {}", fmt_time(pos)));
            }
            (Some(a), None) => {
                let (a, b) = if pos > a + 0.2 { (a, pos) } else { (pos, a) };
                if (b - a).abs() < 0.2 {
                    self.osd(t!("B 點需要和 A 點相隔一點時間", "Point B must be a little apart from point A"));
                    return;
                }
                self.ab = (Some(a), Some(b));
                self.mpv.set_str("ab-loop-a", &format!("{a:.3}"));
                self.mpv.set_str("ab-loop-b", &format!("{b:.3}"));
                self.osd(tf!("A-B 循環:{} → {}", "A-B loop: {} → {}", fmt_time(a), fmt_time(b)));
            }
            _ => self.ab_clear(true),
        }
    }

    pub(crate) fn ab_clear(&mut self, notify: bool) {
        self.ab = (None, None);
        self.mpv.set_str("ab-loop-a", "no");
        self.mpv.set_str("ab-loop-b", "no");
        if notify {
            self.osd(t!("已取消 A-B 循環", "A-B loop cleared"));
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
                let mut guard = clip.lock().map_err(|_| t!("剪貼簿鎖定失敗", "Clipboard lock failed").to_string())?;
                if guard.is_none() {
                    *guard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
                }
                guard
                    .as_mut()
                    .unwrap()
                    .set_image(arboard::ImageData { width: w, height: h, bytes: std::borrow::Cow::Owned(rgba) })
                    .map_err(|e| e.to_string())?;
                Ok(tf!("已複製畫面 ({w}×{h})", "Frame copied ({w}×{h})"))
            })();
            let msg = match res {
                Ok(m) => m,
                Err(e) => tf!("複製畫面失敗: {e}", "Copying the frame failed: {e}"),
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

    #[test]
    fn lavf_opts_global_and_per_file() {
        let base = lavf_opts(&[]);
        assert_eq!(base, "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5");
        assert!(!base.contains("reconnect_at_eof"));

        let yt = lavf_opts(&[("request_size", "10485760")]);
        assert_eq!(
            yt,
            "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5,request_size=10485760"
        );
        let escaped = format!("stream-lavf-o={}", mpv_escape(&yt));
        assert_eq!(escaped, format!("stream-lavf-o=%{}%{yt}", yt.len()));

        // 值本身含逗號時會以 %長度% 跳脫,不會被 mpv 當成下一個選項
        let tricky = lavf_opts(&[("headers", "X-A: 1,2")]);
        assert!(tricky.ends_with(",headers=%8%X-A: 1,2"), "{tricky}");
    }

    #[test]
    fn ytdl_format_output_is_stable() {
        assert_eq!(ytdl_format("audio", false), "ba[protocol=https]/ba/b");
        assert_eq!(ytdl_format("best", false), "bv*[protocol=https]+ba[protocol=https]/bv*+ba/bv*+ba/b");
        assert_eq!(
            ytdl_format("best", true),
            "bv*[vcodec!^=av01][protocol=https]+ba[protocol=https]/bv*[vcodec!^=av01]+ba/bv*+ba/b"
        );
        assert_eq!(
            ytdl_format("1080", false),
            "bv*[height<=1080][protocol=https]+ba[protocol=https]/bv*[height<=1080]+ba/b[height<=1080]/bv*[height<=1080]+ba/bv*+ba/b"
        );
        assert_eq!(
            ytdl_format("2160", true),
            "bv*[height<=2160][vcodec!^=av01][protocol=https]+ba[protocol=https]/bv*[height<=2160][vcodec!^=av01]+ba/b[height<=2160]/bv*[height<=2160]+ba/bv*+ba/b"
        );
    }
}
