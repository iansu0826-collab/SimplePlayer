//! 線上搜尋字幕(OpenSubtitles.com REST API)。
//! - 需要使用者自己在 opensubtitles.com 免費註冊取得的 API 金鑰(DPAPI 加密保存,預設不啟用)
//! - 本機檔案在本機計算 OpenSubtitles 雜湊(檔頭與檔尾各 64 KB 加上檔案大小),連同從檔名整理出的片名 / 季集搜尋;
//!   只在使用者按下「搜尋」時才連線,送出的只有雜湊、片名、季集與語言
//! - 下載的字幕存到 %LOCALAPPDATA%\SimplePlayer\subs\,再走一般的載入流程(簡轉繁、翻譯、雙語)
//! - 只用 HTTPS;回應大小與逾時有上限;下載的檔案只接受字幕副檔名

use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::sync::mpsc;

const API: &str = "https://api.opensubtitles.com/api/v1";
const MAX_JSON: u64 = 4 * 1024 * 1024;
const MAX_SUB: u64 = 5 * 1024 * 1024;
const CHUNK: u64 = 64 * 1024;

/// (OpenSubtitles 語言代碼, 名稱)
pub const LANGS: &[(&str, &str)] = &[("zh-tw", "繁體中文"), ("zh-cn", "簡體中文"), ("en", "英文"), ("ja", "日文"), ("ko", "韓文")];

pub fn valid_lang(l: &str) -> bool {
    LANGS.iter().any(|(k, _)| *k == l)
}

fn user_agent() -> String {
    format!("SimplePlayer v{}", env!("CARGO_PKG_VERSION"))
}

/// OpenSubtitles 雜湊:檔案大小 + 檔頭 64 KB 與檔尾 64 KB 的 64 位元小端整數總和(溢位捨去)
pub fn hash_reader<R: Read + Seek>(r: &mut R, size: u64) -> std::io::Result<String> {
    if size < CHUNK * 2 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, t!("檔案太小", "File too small")));
    }
    let mut h = size;
    let mut buf = vec![0u8; CHUNK as usize];
    for off in [0, size - CHUNK] {
        r.seek(SeekFrom::Start(off))?;
        r.read_exact(&mut buf)?;
        for c in buf.as_chunks::<8>().0 {
            h = h.wrapping_add(u64::from_le_bytes(*c));
        }
    }
    Ok(format!("{h:016x}"))
}

pub fn hash_file(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let size = f.metadata()?.len();
    hash_reader(&mut f, size)
}

#[derive(Debug, Default, PartialEq, Clone)]
pub struct Guess {
    pub query: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub year: Option<u32>,
}

/// 從檔名整理出片名、季、集、年份:「The.Show.S02E05.1080p.WEB-DL.x264.mkv」→ The Show / 2 / 5
pub fn guess_from_name(file_name: &str) -> Guess {
    let stem = file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(file_name);
    // 中括號 / 小括號裡常是字幕組、解析度等標籤
    let mut cleaned = String::new();
    let mut depth = 0;
    for c in stem.chars() {
        match c {
            '[' | '【' => depth += 1,
            ']' | '】' => depth = (depth - 1).max(0),
            _ if depth == 0 => cleaned.push(if matches!(c, '.' | '_') { ' ' } else { c }),
            _ => {}
        }
    }
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut g = Guess::default();
    let mut title = Vec::new();
    const STOP: &[&str] = &[
        "1080p", "720p", "2160p", "480p", "4k", "uhd", "web", "web-dl", "webrip", "bluray", "blu-ray", "bdrip", "brrip", "hdtv", "dvdrip", "x264",
        "x265", "h264", "h265", "hevc", "aac", "remux", "proper", "repack", "hdr", "10bit",
    ];
    for w in words {
        let lw = w.to_ascii_lowercase();
        // S01E02 / s1e2
        if let Some(rest) = lw.strip_prefix('s') {
            if let Some((s, e)) = rest.split_once('e') {
                if let (Ok(s), Ok(e)) = (s.parse::<u32>(), e.trim_end_matches(|c: char| !c.is_ascii_digit()).parse::<u32>()) {
                    g.season = Some(s);
                    g.episode = Some(e);
                    break;
                }
            }
        }
        // 1x02
        if let Some((s, e)) = lw.split_once('x') {
            if let (Ok(s), Ok(e)) = (s.parse::<u32>(), e.parse::<u32>()) {
                if s < 100 && e < 1000 {
                    g.season = Some(s);
                    g.episode = Some(e);
                    break;
                }
            }
        }
        let y = lw.trim_matches(|c| c == '(' || c == ')');
        if y.len() == 4 && y.parse::<u32>().map(|v| (1900..=2100).contains(&v)).unwrap_or(false) && !title.is_empty() {
            g.year = y.parse().ok();
            break;
        }
        if STOP.contains(&lw.as_str()) {
            break;
        }
        title.push(w);
    }
    g.query = title.join(" ").trim_matches(|c: char| c == '-' || c.is_whitespace()).to_string();
    g
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub file_id: u64,
    pub file_name: String,
    pub lang: String,
    pub release: String,
    pub downloads: u64,
    pub hash_match: bool,
    pub machine: bool,
}

#[derive(Clone, Debug)]
pub struct Query {
    pub text: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub year: Option<u32>,
    pub hash: Option<String>,
    pub langs: Vec<String>,
}

/// 搜尋網址(參數依字母排序:API 建議,避免多一次轉址)
pub fn search_url(q: &Query) -> String {
    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(e) = q.episode {
        params.push(("episode_number", e.to_string()));
    }
    let langs: Vec<&str> = q.langs.iter().map(String::as_str).filter(|l| valid_lang(l)).collect();
    if !langs.is_empty() {
        params.push(("languages", langs.join(",")));
    }
    if let Some(h) = q.hash.as_ref().filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
        params.push(("moviehash", h.clone()));
    }
    let text = q.text.trim().to_lowercase();
    if !text.is_empty() {
        params.push(("query", text.chars().take(200).collect()));
    }
    if let Some(s) = q.season {
        params.push(("season_number", s.to_string()));
    }
    if let Some(y) = q.year {
        params.push(("year", y.to_string()));
    }
    params.sort_by(|a, b| a.0.cmp(b.0));
    let qs: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", crate::util::url_encode(v))).collect();
    format!("{API}/subtitles?{}", qs.join("&"))
}

/// 解析搜尋結果並排序:符合檔案雜湊 → 語言偏好順序 → 下載次數
pub fn parse_results(json: &str, langs: &[String]) -> Result<Vec<Hit>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| t!("回應格式錯誤", "Invalid response format").to_string())?;
    let data = v.get("data").and_then(|d| d.as_array()).ok_or(t!("回應沒有資料", "The response has no data"))?;
    let mut hits = Vec::new();
    for d in data.iter().take(200) {
        let a = &d["attributes"];
        let Some(f) = a["files"].as_array().and_then(|f| f.first()) else { continue };
        let Some(file_id) = f["file_id"].as_u64() else { continue };
        let s = |v: &serde_json::Value| features::clip_text(v.as_str().unwrap_or("").trim(), 160);
        hits.push(Hit {
            file_id,
            file_name: s(&f["file_name"]),
            lang: s(&a["language"]).to_lowercase(),
            release: s(&a["release"]),
            downloads: a["download_count"].as_u64().unwrap_or(0),
            hash_match: a["moviehash_match"].as_bool().unwrap_or(false),
            machine: a["machine_translated"].as_bool().unwrap_or(false) || a["ai_translated"].as_bool().unwrap_or(false),
        });
    }
    let rank = |l: &str| langs.iter().position(|x| x == l).unwrap_or(usize::MAX);
    hits.sort_by(|a, b| b.hash_match.cmp(&a.hash_match).then(rank(&a.lang).cmp(&rank(&b.lang))).then(b.downloads.cmp(&a.downloads)));
    Ok(hits)
}

fn agent() -> ureq::Agent {
    crate::util::agent(Duration::from_secs(20))
}

fn api_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message").or_else(|| v.get("errors").and_then(|e| e.get(0))).and_then(|m| m.as_str().map(str::to_string)))
        .unwrap_or_default();
    let hint = match status {
        401 | 403 => t!("API 金鑰無效", "Invalid API key"),
        406 | 429 if msg.to_lowercase().contains("download") || status == 406 => t!("今天的下載次數已用完", "Today's download quota is used up"),
        429 => t!("請求太頻繁,請稍後再試", "Too many requests, try again later"),
        _ => "",
    };
    tf!("OpenSubtitles 錯誤 HTTP {status} {hint} {}", "OpenSubtitles error HTTP {status} {hint} {}", features::clip_text(&msg, 160)).trim().to_string()
}

pub fn search(key: &str, q: &Query) -> Result<Vec<Hit>, String> {
    let mut r = agent()
        .get(&search_url(q))
        .header("Api-Key", key)
        .header("User-Agent", &user_agent())
        .call()
        .map_err(|e| tf!("無法連線到 OpenSubtitles:{e}", "Can't connect to OpenSubtitles: {e}"))?;
    let status = r.status().as_u16();
    let body = r.body_mut().with_config().limit(MAX_JSON).read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(api_error(status, &body));
    }
    parse_results(&body, &q.langs)
}

/// 允許的字幕副檔名
fn sub_ext(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "ass" => "ass",
        "ssa" => "ssa",
        "vtt" => "vtt",
        "sub" => "sub",
        _ => "srt",
    }
}

fn is_windows_reserved(s: &str) -> bool {
    let head = s.split('.').next().unwrap_or("").trim_end();
    if head.eq_ignore_ascii_case("CON")
        || head.eq_ignore_ascii_case("PRN")
        || head.eq_ignore_ascii_case("AUX")
        || head.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let b = head.as_bytes();
    b.len() == 4
        && (b[..3].eq_ignore_ascii_case(b"COM") || b[..3].eq_ignore_ascii_case(b"LPT"))
        && (b'1'..=b'9').contains(&b[3])
}

/// 檔名只留安全的字元(並避開 Windows 保留裝置名稱)
pub fn safe_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let s = s.trim().trim_matches('.');
    let s = if s.is_empty() {
        "subtitle".to_string()
    } else if is_windows_reserved(s) {
        format!("_{s}")
    } else {
        s.to_string()
    };
    features::clip_text(&s, 120)
}

pub(crate) fn sub_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("SimplePlayer")
        .join("subs")
}

/// 下載字幕:POST /download 取得暫時的下載網址,再下載檔案。回傳 (存檔位置, 今天剩餘下載次數)
pub fn download(key: &str, hit: &Hit, video_stem: &str) -> Result<(PathBuf, Option<i64>), String> {
    let a = agent();
    let mut r = a
        .post(&format!("{API}/download"))
        .header("Api-Key", key)
        .header("User-Agent", &user_agent())
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send(serde_json::json!({ "file_id": hit.file_id }).to_string())
        .map_err(|e| tf!("無法連線到 OpenSubtitles:{e}", "Can't connect to OpenSubtitles: {e}"))?;
    let status = r.status().as_u16();
    let body = r.body_mut().with_config().limit(MAX_JSON).read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(api_error(status, &body));
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|_| t!("回應格式錯誤", "Invalid response format").to_string())?;
    let link = v["link"].as_str().filter(|l| l.starts_with("https://")).ok_or(t!("回應沒有下載網址", "The response has no download link"))?;
    let remaining = v["remaining"].as_i64();
    let mut r = a.get(link).header("User-Agent", &user_agent()).call().map_err(|e| tf!("下載失敗:{e}", "Download failed: {e}"))?;
    if r.status().as_u16() != 200 {
        return Err(tf!("下載失敗 HTTP {}", "Download failed HTTP {}", r.status().as_u16()));
    }
    let bytes = r.body_mut().with_config().limit(MAX_SUB).read_to_vec().map_err(|e| tf!("下載失敗:{e}", "Download failed: {e}"))?;
    if bytes.is_empty() {
        return Err(t!("下載的字幕是空的", "The downloaded subtitles are empty").into());
    }
    let dir = sub_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = format!("{}.{}.{}.{}", safe_name(video_stem), safe_name(&hit.lang), hit.file_id, sub_ext(&hit.file_name));
    let out = dir.join(name);
    subs::write_atomic_bytes(&out, &bytes).map_err(|e| e.to_string())?;
    Ok((out, remaining))
}

pub enum Job {
    Search(Result<Vec<Hit>, String>),
    Download(Result<(PathBuf, Option<i64>), String>),
}

/// 搜尋視窗的狀態
pub struct OsState {
    pub open: bool,
    pub key_input: String,
    pub query: String,
    pub season: String,
    pub episode: String,
    pub use_hash: bool,
    pub hits: Vec<Hit>,
    pub busy: Option<&'static str>,
    pub status: String,
    pub for_path: Option<PathBuf>,
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<Job>,
}

impl Default for OsState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            open: false,
            key_input: String::new(),
            query: String::new(),
            season: String::new(),
            episode: String::new(),
            use_hash: true,
            hits: Vec::new(),
            busy: None,
            status: String::new(),
            for_path: None,
            tx,
            rx,
        }
    }
}

impl App {
    fn os_key(&self) -> Option<String> {
        translate::open_key(&self.settings.opensubs_key)
    }

    /// 開啟視窗:依目前影片的檔名預先填好片名與季集
    pub(crate) fn open_subs_search(&mut self) {
        let Some(path) = self.cur_path.clone() else {
            self.osd(t!("請先開啟影片", "Open a video first"));
            return;
        };
        if self.os.for_path.as_ref() != Some(&path) {
            let name = if is_url_path(&path) {
                self.st.title.clone()
            } else {
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            };
            let g = guess_from_name(&name);
            self.os.query = if g.year.is_some() { format!("{} {}", g.query, g.year.unwrap_or_default()) } else { g.query };
            self.os.season = g.season.map(|v| v.to_string()).unwrap_or_default();
            self.os.episode = g.episode.map(|v| v.to_string()).unwrap_or_default();
            self.os.use_hash = !is_url_path(&path);
            self.os.hits.clear();
            self.os.status.clear();
            self.os.for_path = Some(path);
        }
        self.os.open = true;
    }

    pub(crate) fn os_start_search(&mut self) {
        let Some(key) = self.os_key() else { return };
        let Some(path) = self.os.for_path.clone() else { return };
        // 片名最後的年份另外當成 year 參數
        let mut text = self.os.query.trim().to_string();
        let mut year = None;
        if let Some((head, tail)) = text.rsplit_once(' ') {
            if let Ok(y) = tail.parse::<u32>() {
                if (1900..=2100).contains(&y) {
                    year = Some(y);
                    text = head.to_string();
                }
            }
        }
        let q = Query {
            text,
            season: self.os.season.trim().parse().ok(),
            episode: self.os.episode.trim().parse().ok(),
            year,
            hash: None,
            langs: self.settings.opensubs_langs.clone(),
        };
        let use_hash = self.os.use_hash && !is_url_path(&path);
        let tx = self.os.tx.clone();
        let wake = self.wake.clone();
        self.os.busy = Some(t!("搜尋中…", "Searching…"));
        self.os.status.clear();
        let _ = std::thread::Builder::new().name("opensubs".into()).spawn(move || {
            let mut q = q;
            if use_hash {
                q.hash = hash_file(&path).ok();
            }
            let _ = tx.send(Job::Search(search(&key, &q)));
            wake();
        });
    }

    fn os_start_download(&mut self, hit: Hit) {
        let Some(key) = self.os_key() else { return };
        let stem = self
            .os
            .for_path
            .as_ref()
            .and_then(|p| if is_url_path(p) { None } else { p.file_stem().map(|s| s.to_string_lossy().into_owned()) })
            .unwrap_or_else(|| self.st.title.clone());
        let tx = self.os.tx.clone();
        let wake = self.wake.clone();
        self.os.busy = Some(t!("下載中…", "Downloading…"));
        let _ = std::thread::Builder::new().name("opensubs-dl".into()).spawn(move || {
            let _ = tx.send(Job::Download(download(&key, &hit, &stem)));
            wake();
        });
    }

    pub(crate) fn poll_opensubs(&mut self) {
        while let Ok(job) = self.os.rx.try_recv() {
            self.os.busy = None;
            match job {
                Job::Search(Ok(h)) => {
                    self.os.status = if h.is_empty() { t!("找不到字幕。可以修改片名(例如去掉副標題)再搜尋一次。", "No subtitles found. Try editing the title (e.g. remove the subtitle) and search again.").into() } else { tf!("找到 {} 個字幕", "Found {} subtitles", h.len()) };
                    self.os.hits = h;
                }
                Job::Search(Err(e)) | Job::Download(Err(e)) => {
                    dbg_t(&format!("opensubs: {e}"));
                    self.os.status = e;
                }
                Job::Download(Ok((path, remaining))) => {
                    // 影片換了就不要載入到別的影片上
                    if self.cur_path == self.os.for_path {
                        self.add_subtitle(&path);
                    }
                    self.os.status = match remaining {
                        Some(n) => tf!("已下載並載入。今天還可以下載 {n} 次。", "Downloaded and loaded. {n} downloads left today."),
                        None => t!("已下載並載入。", "Downloaded and loaded.").into(),
                    };
                }
            }
        }
    }

    pub(crate) fn opensubs_window(&mut self, ctx: &egui::Context) {
        if !self.os.open {
            return;
        }
        let mut open = true;
        let mut search = false;
        let mut dl: Option<Hit> = None;
        crate::ui_kit::dialog(
            ctx,
            t!("線上搜尋字幕(OpenSubtitles)", "Search subtitles online (OpenSubtitles)"),
            &mut open,
            470.0,
            None,
            crate::ui_kit::DialogPos::TopRight,
            true,
            |ui| {
                let pal = crate::theme::palette(ui);
                if self.os_key().is_none() {
                    ui.label(t!("需要 OpenSubtitles.com 的 API 金鑰(免費):", "An OpenSubtitles.com API key (free) is required:"));
                    ui.label(RichText::new(t!("到 opensubtitles.com 註冊並登入 → 個人頁面的「API Consumers」→ 新增一個應用程式,複製它的 API Key。", "Sign up and log in at opensubtitles.com → 'API Consumers' on your profile page → create an application and copy its API Key.")).small());
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.os.key_input).password(true).desired_width(260.0).hint_text("API Key"));
                        let k = self.os.key_input.trim().to_string();
                        if ui.add_enabled(translate::valid_key(&k), egui::Button::new(t!("儲存", "Save"))).clicked() {
                            if let Some(sealed) = translate::seal_key(&k) {
                                self.settings.opensubs_key = sealed;
                                self.settings.save();
                                self.os.key_input.clear();
                            }
                        }
                    });
                    ui.label(RichText::new(t!("金鑰以 Windows 的 DPAPI 加密保存,只有這個 Windows 帳號能解開。", "The key is stored encrypted with Windows DPAPI; only this Windows account can decrypt it.")).small().weak());
                    return;
                }
                ui.horizontal(|ui| {
                    ui.label(t!("片名", "Title"));
                    let r = ui.add(egui::TextEdit::singleline(&mut self.os.query).desired_width(220.0));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        search = true;
                    }
                    ui.label(t!("季", "Season"));
                    ui.add(egui::TextEdit::singleline(&mut self.os.season).desired_width(28.0));
                    ui.label(t!("集", "Episode"));
                    ui.add(egui::TextEdit::singleline(&mut self.os.episode).desired_width(32.0));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(t!("語言", "Languages"));
                    let mut langs = self.settings.opensubs_langs.clone();
                    for (k, n) in LANGS {
                        let mut on = langs.iter().any(|l| l == k);
                        if ui.checkbox(&mut on, crate::i18n::tr(n)).changed() {
                            if on {
                                langs.push(k.to_string());
                            } else {
                                langs.retain(|l| l != k);
                            }
                        }
                    }
                    if langs != self.settings.opensubs_langs {
                        langs.sort_by_key(|l| LANGS.iter().position(|(k, _)| k == l));
                        self.settings.opensubs_langs = langs;
                        self.settings.save();
                    }
                });
                ui.horizontal(|ui| {
                    let local = self.os.for_path.as_deref().map(|p| !is_url_path(p)).unwrap_or(false);
                    ui.add_enabled(local, egui::Checkbox::new(&mut self.os.use_hash, t!("用檔案雜湊比對(最準確)", "Match by file hash (most accurate)")))
                        .on_hover_text(t!("在本機計算檔案的雜湊值一起送出,找到的字幕時間軸通常完全吻合", "Computes the file's hash locally and sends it along; subtitles found this way usually match the timing exactly"));
                    if ui.add_enabled(self.os.busy.is_none(), egui::Button::new(t!("搜尋", "Search"))).clicked() {
                        search = true;
                    }
                    if let Some(b) = self.os.busy {
                        ui.spinner();
                        ui.label(b);
                        if ui.small_button(t!("取消", "Cancel")).clicked() {
                            self.os.busy = None;
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.os.tx = tx;
                            self.os.rx = rx;
                            self.os.status = t!("已取消", "Cancelled").into();
                        }
                    }
                });
                if !self.os.status.is_empty() {
                    ui.label(RichText::new(&self.os.status).small());
                }
                ui.separator();
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for h in &self.os.hits {
                        ui.horizontal(|ui| {
                            let lang = LANGS.iter().find(|(k, _)| *k == h.lang).map(|(_, n)| crate::i18n::tr(n)).unwrap_or(&h.lang);
                            ui.label(RichText::new(lang).strong());
                            if h.hash_match {
                                ui.label(RichText::new(t!("符合檔案", "Matches file")).small().color(pal.success))
                                    .on_hover_text(t!("檔案雜湊完全相同:時間軸應該吻合", "Identical file hash: the timing should match"));
                            }
                            if h.machine {
                                ui.label(RichText::new(t!("機器翻譯", "Machine translated")).small().weak());
                            }
                            let name = if h.release.is_empty() { &h.file_name } else { &h.release };
                            ui.add(egui::Label::new(RichText::new(name).small()).truncate()).on_hover_text(tf!("{}\n下載 {} 次", "{}\n{} downloads", h.file_name, h.downloads));
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tf!("下載 {} 次", "{} downloads", h.downloads)).small().weak());
                            if ui.add_enabled(self.os.busy.is_none(), egui::Button::new(t!("下載並載入", "Download and load")).small()).clicked() {
                                dl = Some(h.clone());
                            }
                        });
                        ui.add_space(3.0);
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t!("沒登入的帳號每天可下載的次數有限。", "Accounts that aren't logged in have a limited number of downloads per day.")).small().weak());
                    if ui.small_button(t!("移除金鑰", "Remove key")).clicked() {
                        self.settings.opensubs_key.clear();
                        self.settings.save();
                    }
                });
            });
        if !open {
            self.os.open = false;
        }
        if search {
            self.os_start_search();
        }
        if let Some(h) = dl {
            self.os_start_download(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_reference_algorithm() {
        // 用 128 KB + 1 的資料:頭尾兩段重疊,也要跟逐字節的參考實作一致
        let size = 2 * CHUNK + 8;
        let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
        let mut expect = size;
        for off in [0, size - CHUNK] {
            for i in (off..off + CHUNK).step_by(8) {
                let w = u64::from_le_bytes(data[i as usize..i as usize + 8].try_into().unwrap());
                expect = expect.wrapping_add(w);
            }
        }
        let got = hash_reader(&mut std::io::Cursor::new(&data), size).unwrap();
        assert_eq!(got, format!("{expect:016x}"));
        assert_eq!(got.len(), 16);
        assert!(hash_reader(&mut std::io::Cursor::new(vec![0u8; 100]), 100).is_err());
    }

    #[test]
    fn name_guessing() {
        let g = guess_from_name("The.Last.Show.S02E05.1080p.WEB-DL.x264.mkv");
        assert_eq!(g, Guess { query: "The Last Show".into(), season: Some(2), episode: Some(5), year: None });
        let g = guess_from_name("[Group] Some Movie (2019) [1080p].mp4");
        assert_eq!((g.query.as_str(), g.year), ("Some Movie", Some(2019)));
        let g = guess_from_name("show_name_1x03.avi");
        assert_eq!((g.query.as_str(), g.season, g.episode), ("show name", Some(1), Some(3)));
        assert_eq!(guess_from_name("2001 A Space Odyssey 1968 BluRay.mkv").year, Some(1968));
        assert_eq!(guess_from_name("家庭影片.mp4").query, "家庭影片");
    }

    #[test]
    fn url_is_sorted_and_encoded() {
        let q = Query {
            text: "The Show & Co".into(),
            season: Some(1),
            episode: Some(2),
            year: None,
            hash: Some("0123456789abcdef".into()),
            langs: vec!["zh-tw".into(), "en".into(), "xx".into()],
        };
        assert_eq!(
            search_url(&q),
            "https://api.opensubtitles.com/api/v1/subtitles?episode_number=2&languages=zh-tw%2Cen&moviehash=0123456789abcdef&query=the%20show%20%26%20co&season_number=1"
        );
        let bad = Query { hash: Some("zz".into()), langs: vec![], text: String::new(), season: None, episode: None, year: Some(1999) };
        assert_eq!(search_url(&bad), "https://api.opensubtitles.com/api/v1/subtitles?year=1999");
    }

    #[test]
    fn results_sorted() {
        let json = r#"{"data":[
            {"attributes":{"language":"en","download_count":900,"moviehash_match":false,"release":"A","files":[{"file_id":1,"file_name":"a.srt"}]}},
            {"attributes":{"language":"zh-TW","download_count":10,"moviehash_match":false,"release":"B","files":[{"file_id":2,"file_name":"b.srt"}]}},
            {"attributes":{"language":"en","download_count":5,"moviehash_match":true,"release":"C","files":[{"file_id":3,"file_name":"c.ass"}]}},
            {"attributes":{"language":"en","files":[]}}
        ]}"#;
        let h = parse_results(json, &["zh-tw".into(), "en".into()]).unwrap();
        assert_eq!(h.iter().map(|x| x.file_id).collect::<Vec<_>>(), vec![3, 2, 1]);
        assert!(parse_results("{}", &[]).is_err());
    }

    #[test]
    fn file_names() {
        assert_eq!(safe_name(r#"a/b:c*?"#), "a_b_c__");
        assert_eq!(safe_name("..."), "subtitle");
        assert_eq!(sub_ext("x.ASS"), "ass");
        assert_eq!(sub_ext("x.exe"), "srt");
    }

    #[test]
    fn reserved_device_names_are_sanitized() {
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("nul"), "_nul");
        assert_eq!(safe_name("COM1"), "_COM1");
        assert_eq!(safe_name("lpt9"), "_lpt9");
        assert_eq!(safe_name("Prn.2024"), "_Prn.2024");
        assert_eq!(safe_name("COM0"), "COM0");
        assert_eq!(safe_name("CONSOLE"), "CONSOLE");
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("sp-atomic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("sample.srt");
        subs::write_atomic_bytes(&dest, b"first").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"first");
        subs::write_atomic_bytes(&dest, b"second").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"second");
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
