//! Bilibili 彈幕:用 yt-dlp 下載彈幕(XML),轉成 ASS 字幕(由右往左捲動、頂端 / 底端固定),
//! 加成一條「彈幕」字幕軌。mpv 不認得彈幕的 XML 格式,所以要自己轉。

use std::path::Path;

/// 是不是 Bilibili 的影片網址
pub fn is_bilibili(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    ["https://www.bilibili.com/video/", "https://m.bilibili.com/video/", "https://bilibili.com/video/", "https://b23.tv/"].iter().any(|p| u.starts_with(p))
}

/// 一則彈幕
#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub time: f64,
    /// 1~3 捲動、4 底端、5 頂端(其他類型略過)
    pub mode: u8,
    /// 字級(25 = 一般)
    pub size: f32,
    /// 0xRRGGBB
    pub color: u32,
    pub text: String,
}

/// 彈幕 XML(`<d p="時間,類型,字級,顏色,…">內容</d>`)→ 依時間排序的彈幕
pub fn parse_xml(xml: &str) -> Vec<Comment> {
    const MAX_PARSED: usize = 20_000;
    let mut out = Vec::new();
    let mut rest = xml;
    while out.len() < MAX_PARSED {
        let Some(i) = rest.find("<d p=\"") else { break };
        rest = &rest[i + 6..];
        let Some(q) = rest.find('"') else { break };
        let attrs = &rest[..q];
        let Some(gt) = rest[q..].find('>') else { break };
        let body_start = q + gt + 1;
        let Some(close) = rest[body_start..].find("</d>") else { break };
        let text = crate::lyrics::unescape_html(&rest[body_start..body_start + close]);
        rest = &rest[body_start + close + 4..];
        let f: Vec<&str> = attrs.split(',').collect();
        let (Some(time), Some(mode)) = (f.first().and_then(|v| v.parse::<f64>().ok()), f.get(1).and_then(|v| v.parse::<u8>().ok())) else { continue };
        let text: String = text.chars().filter(|c| !c.is_control()).take(100).collect();
        if !time.is_finite() || time < 0.0 || text.trim().is_empty() || !matches!(mode, 1..=5) {
            continue;
        }
        let size = f.get(2).and_then(|v| v.parse::<f32>().ok()).filter(|v| (8.0..=80.0).contains(v)).unwrap_or(25.0);
        let color = f.get(3).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0xFFFFFF) & 0xFFFFFF;
        out.push(Comment { time, mode, size, color, text });
    }
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

const W: f32 = 1920.0;
const H: f32 = 1080.0;
/// 一般字級的字高(1080p 畫面)
const BASE: f32 = 50.0;
/// 捲動彈幕在畫面上停留幾秒
const SCROLL_SECS: f64 = 9.0;
const FIXED_SECS: f64 = 4.0;
/// 捲動彈幕只用畫面上方這個比例(不蓋到下方的字幕)
const AREA: f32 = 0.75;
/// 最多幾則(太多會很亂也很吃效能)
const MAX: usize = 6000;

#[cfg(test)]
fn ass_time(t: f64) -> String {
    let cs = (t.max(0.0) * 100.0).round() as u64;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

fn text_width(text: &str, fs: f32) -> f32 {
    text.chars().map(|c| if (c as u32) < 0x2E80 { fs * 0.55 } else { fs }).sum()
}

#[cfg(test)]
fn ass_escape(t: &str) -> String {
    t.replace('\\', "＼").replace('{', "｛").replace('}', "｝").replace('\n', " ")
}

/// 排好位置的一則彈幕(座標以 1920×1080 的畫面為準;畫的時候依實際畫面縮放)
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub start: f64,
    pub end: f64,
    /// true = 由右往左捲動;false = 頂端 / 底端固定(水平置中)
    pub scroll: bool,
    /// 上緣的 y
    pub y: f32,
    /// 字高
    pub fs: f32,
    /// 估計的文字寬度
    pub w: f32,
    pub color: [u8; 3],
    pub text: String,
}

/// 版面參數(彈幕設定)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// 字體大小倍率
    pub size: f32,
    /// 捲動彈幕在畫面上停留幾秒(越短越快)
    pub secs: f64,
    /// 彈幕使用畫面上方的比例(其餘不會被遮擋)
    pub area: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self { size: 1.0, secs: SCROLL_SECS, area: AREA }
    }
}

/// 安排每則彈幕的位置:捲動的分軌道(不互相追撞、放不下就略過),頂端 / 底端固定的各自分行。
/// `comments` 的文字已經轉換好(例如簡轉繁)
pub fn layout(comments: &[Comment], p: Params) -> Vec<Placed> {
    let size = p.size.clamp(0.4, 3.0);
    let area = p.area.clamp(0.1, 1.0);
    let secs = p.secs.clamp(2.0, 30.0);
    let lane_h = BASE * size * 1.18;
    let scroll_lanes = ((H * area) / lane_h).floor().max(1.0) as usize;
    // 頂端固定的用上方、底端固定的用顯示範圍的下緣往上,都不超過顯示範圍
    let fixed_lanes = ((H * area * 0.6) / lane_h).floor().max(1.0) as usize;
    // 每條軌道:可以放下一則的最早時間;上一則的(開始時間, 速度, 寬度)
    let mut scroll_free = vec![f64::NEG_INFINITY; scroll_lanes];
    let mut scroll_prev: Vec<Option<(f64, f64, f32)>> = vec![None; scroll_lanes];
    let mut top_free = vec![f64::NEG_INFINITY; fixed_lanes];
    let mut bottom_free = vec![f64::NEG_INFINITY; fixed_lanes];
    let mut out = Vec::new();
    for c in comments.iter().take(MAX) {
        let fs = (BASE * c.size / 25.0).clamp(30.0, 90.0) * size;
        let text: String = c.text.replace('\n', " ");
        let w = text_width(&text, fs);
        let color = [(c.color >> 16) as u8, (c.color >> 8) as u8, c.color as u8];
        match c.mode {
            4 | 5 => {
                let lanes = if c.mode == 5 { &mut top_free } else { &mut bottom_free };
                let Some(lane) = lanes.iter().position(|t| *t <= c.time) else { continue };
                lanes[lane] = c.time + FIXED_SECS;
                let y = if c.mode == 5 { lane as f32 * lane_h } else { H * area - (lane as f32 + 1.0) * lane_h };
                out.push(Placed { start: c.time, end: c.time + FIXED_SECS, scroll: false, y, fs, w, color, text });
            }
            _ => {
                let speed = (W + w) as f64 / secs;
                // 找一條空著、而且不會追上前一則的軌道;都滿了就略過這則
                let lane = (0..scroll_lanes).find(|&l| {
                    if scroll_free[l] > c.time {
                        return false;
                    }
                    match scroll_prev[l] {
                        Some((t0, v0, w0)) => {
                            let prev_tail_exit = t0 + (W + w0) as f64 / v0;
                            let catch = c.time + W as f64 / speed;
                            speed <= v0 || catch >= prev_tail_exit
                        }
                        None => true,
                    }
                });
                let Some(lane) = lane else { continue };
                // 整則進入畫面後,下一則才能接在同一條軌道
                scroll_free[lane] = c.time + (w as f64 + fs as f64) / speed;
                scroll_prev[lane] = Some((c.time, speed, w));
                out.push(Placed { start: c.time, end: c.time + secs, scroll: true, y: lane as f32 * lane_h, fs, w, color, text });
            }
        }
    }
    out
}

/// 彈幕 → ASS(測試與匯出用;播放時改由播放器直接畫在影片上,才能和字幕同時顯示)。
/// 預設以 1920×1080 的畫面輸出;要配合實際影片大小用 `to_ass_sized`
#[cfg(test)]
pub fn to_ass(comments: &[Comment], convert: &dyn Fn(&str) -> String) -> String {
    to_ass_sized(comments, convert, 1920, 1080)
}

/// 同 `to_ass`,但 PlayRes 與座標、字級、描邊都依實際影片大小(`vw`×`vh`)縮放:
/// 版面一律以高度 1080 為基準排好,再乘上 `vh / 1080`;水平方向用實際寬度(非 16:9 影片也貼齊畫面)
#[cfg(test)]
pub fn to_ass_sized(comments: &[Comment], convert: &dyn Fn(&str) -> String, vw: u32, vh: u32) -> String {
    let (vw, vh) = if vw < 16 || vh < 16 { (1920, 1080) } else { (vw, vh) };
    let k = vh as f32 / H;
    // 版面用的虛擬寬度(與 paint_danmaku 的 `wu` 同義):實際寬度換算回 1080 基準
    let wu = vw as f32 / k;
    let mut s = String::new();
    s.push_str(&format!("[Script Info]\nScriptType: v4.00+\nPlayResX: {vw}\nPlayResY: {vh}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n"));
    s.push_str("[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    s.push_str(&format!(
        "Style: Danmaku,Microsoft JhengHei,{},&H30FFFFFF,&H30FFFFFF,&H60000000,&H00000000,1,0,0,0,100,100,0,0,1,{:.1},0,8,0,0,0,1\n\n",
        (BASE * k).round(),
        1.6 * k
    ));
    s.push_str("[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    let converted: Vec<Comment> = comments.iter().map(|c| Comment { text: convert(&c.text), ..c.clone() }).collect();
    for p in layout(&converted, Params::default()) {
        let text = ass_escape(&p.text);
        let size_tag = if (p.fs - BASE).abs() > 0.5 { format!("\\fs{}", (p.fs * k).round()) } else { String::new() };
        let [r, g, b] = p.color;
        let color_tag = if p.color != [255, 255, 255] { format!("\\c&H{b:02X}{g:02X}{r:02X}&") } else { String::new() };
        let pos = if p.scroll {
            format!("\\move({:.0},{:.0},{:.0},{:.0})", (wu + p.w / 2.0) * k, p.y * k, -p.w / 2.0 * k, p.y * k)
        } else {
            format!("\\pos({:.0},{:.0})", vw as f32 / 2.0, p.y * k)
        };
        s.push_str(&format!(
            "Dialogue: {},{},{},Danmaku,,0,0,0,,{{\\an8{pos}{size_tag}{color_tag}}}{text}\n",
            if p.scroll { 0 } else { 1 },
            ass_time(p.start),
            ass_time(p.end)
        ));
    }
    s
}

/// 用 yt-dlp 下載這部影片的彈幕(XML 留在快取資料夾,下次直接用),回傳文字轉換好的彈幕
pub fn fetch(ytdlp: &Path, deno: Option<&Path>, url: &str, cache: &Path, convert: &dyn Fn(&str) -> String) -> Result<Vec<Comment>, String> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    let key = format!("bili-{:016x}", h.finish());
    let xml_path = cache.join(format!("{key}.danmaku.xml"));
    if !xml_path.is_file() {
        let tmpl = cache.join(format!("{key}.%(ext)s"));
        let args: Vec<String> = ["--no-warnings", "--skip-download", "--no-playlist", "--write-subs", "--sub-langs", "danmaku", "-o"]
            .iter()
            .map(|s| s.to_string())
            .chain([tmpl.to_string_lossy().into_owned()])
            .collect();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // run_tool 以 stdout 是否有內容判斷成功;這裡只看檔案有沒有產生
        let _ = crate::ytlist::run_tool(ytdlp, args, deno, url, &cancel);
    }
    const MAX_XML_BYTES: u64 = 32 * 1024 * 1024;
    if std::fs::metadata(&xml_path).is_ok_and(|m| m.len() > MAX_XML_BYTES) {
        let _ = std::fs::remove_file(&xml_path);
        return Err(t!("彈幕檔過大", "Danmaku file is too large").into());
    }
    let xml = std::fs::read(&xml_path).map_err(|_| t!("這部影片沒有彈幕,或無法下載", "This video has no danmaku, or it couldn't be downloaded").to_string())?;
    let comments = parse_xml(&String::from_utf8_lossy(&xml));
    if comments.is_empty() {
        return Err(t!("這部影片沒有彈幕", "This video has no danmaku").into());
    }
    // 超過 layout 上限時均勻抽樣,保留整段影片的彈幕分布並限制轉碼次數
    if comments.len() > MAX {
        let n = comments.len();
        Ok((0..MAX).map(|i| { let c = &comments[i * n / MAX]; Comment { text: convert(&c.text), ..c.clone() } }).collect())
    } else {
        Ok(comments.into_iter().map(|c| Comment { text: convert(&c.text), ..c }).collect())
    }
}

/// 播放中這部影片的彈幕:原始內容與依目前設定排好的版面(設定改了就重排)
pub struct Loaded {
    pub video: std::path::PathBuf,
    pub comments: std::sync::Arc<Vec<Comment>>,
    pub params: Params,
    pub placed: Vec<Placed>,
    /// 依 0.5pt 量化字級快取每則彈幕的排版結果,避免 60fps 逐幀重做字型塑形
    pub galleys: Vec<Option<(u16, std::sync::Arc<eframe::egui::Galley>)>>,
}

impl crate::App {
    /// 彈幕開關(和字幕分開)
    pub(crate) fn toggle_danmaku(&mut self) {
        if self.danmaku.is_none() {
            self.osd(t!("這部影片沒有彈幕", "This video has no danmaku"));
            return;
        }
        self.settings.danmaku_show = !self.settings.danmaku_show;
        self.settings.save();
        self.osd(if self.settings.danmaku_show { t!("彈幕:顯示", "Danmaku: shown") } else { t!("彈幕:隱藏", "Danmaku: hidden") });
    }

    /// 「音軌 / 字幕」選單裡的彈幕控制(有彈幕時才顯示)
    pub(crate) fn danmaku_menu(&mut self, ui: &mut eframe::egui::Ui) {
        let Some(d) = &self.danmaku else { return };
        let n = d.comments.len();
        ui.separator();
        ui.label(eframe::egui::RichText::new(tf!("Bilibili 彈幕({n} 則)", "Bilibili danmaku ({n} comments)")).strong());
        let mut show = self.settings.danmaku_show;
        if ui.checkbox(&mut show, t!("顯示彈幕 (D)", "Show danmaku (D)")).changed() {
            self.settings.danmaku_show = show;
            self.settings.save();
        }
        if ui.button(t!("彈幕設定…", "Danmaku settings…")).clicked() {
            self.show_danmaku_settings = true;
            ui.close();
        }
    }

    /// 目前設定對應的版面參數
    fn danmaku_params(&self) -> Params {
        Params { size: self.settings.danmaku_size, secs: self.settings.danmaku_secs as f64, area: self.settings.danmaku_area }
    }

    /// 「彈幕設定」視窗(和設定視窗一樣出現在右上角)
    pub(crate) fn danmaku_settings_window(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui::{self, RichText, Slider};
        if !self.show_danmaku_settings {
            return;
        }
        let mut open = true;
        let mut changed = false;
        crate::ui_kit::dialog(
            ctx,
            t!("彈幕設定", "Danmaku settings"),
            &mut open,
            340.0,
            None,
            crate::ui_kit::DialogPos::TopRight,
            false,
            |ui| {
                let s = &mut self.settings;
                changed |= ui.checkbox(&mut s.danmaku_show, t!("顯示彈幕 (D)", "Show danmaku (D)")).changed();
                ui.add_space(4.0);
                egui::Grid::new("danmaku_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label(t!("字體大小", "Font size"));
                    changed |= ui.add(Slider::new(&mut s.danmaku_size, 0.5..=2.0).step_by(0.05).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed();
                    ui.end_row();
                    ui.label(t!("字體粗細", "Font weight"));
                    ui.horizontal(|ui| {
                        for (v, label) in [(0u8, t!("一般", "Normal")), (1, t!("粗", "Bold")), (2, t!("特粗", "Extra bold"))] {
                            changed |= ui.selectable_value(&mut s.danmaku_weight, v, label).changed();
                        }
                    });
                    ui.end_row();
                    ui.label(t!("彈幕速度", "Danmaku speed"));
                    // 停留時間越短越快:滑桿往右 = 越快
                    let mut speed = 18.0 - s.danmaku_secs;
                    if ui.add(Slider::new(&mut speed, 4.0..=14.0).step_by(0.5).custom_formatter(|v, _| tf!("{:.1} 秒走完", "{:.1} s to cross", 18.0 - v))).changed() {
                        s.danmaku_secs = 18.0 - speed;
                        changed = true;
                    }
                    ui.end_row();
                    ui.label(t!("顯示範圍", "Display area"));
                    changed |= ui.add(Slider::new(&mut s.danmaku_area, 0.25..=1.0).step_by(0.05).custom_formatter(|v, _| tf!("上方 {:.0}%", "top {:.0}%", v * 100.0))).changed();
                    ui.end_row();
                    ui.label(t!("不透明度", "Opacity"));
                    changed |= ui.add(Slider::new(&mut s.danmaku_opacity, 0.1..=1.0).step_by(0.05).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed();
                    ui.end_row();
                });
                ui.add_space(4.0);
                ui.label(RichText::new(tf!("下方 {:.0}% 的畫面不會被彈幕遮擋(字幕通常在這裡)。彈幕太多放不下時會略過,不會重疊。", "The bottom {:.0}% of the picture is never covered by danmaku (subtitles usually sit there). Comments that don't fit are dropped instead of overlapping.", (1.0 - s.danmaku_area) * 100.0)).small().weak());
                ui.horizontal(|ui| {
                    if ui.button(t!("還原預設", "Restore defaults")).clicked() {
                        let d = crate::store::Settings::default();
                        s.danmaku_size = d.danmaku_size;
                        s.danmaku_weight = d.danmaku_weight;
                        s.danmaku_secs = d.danmaku_secs;
                        s.danmaku_area = d.danmaku_area;
                        s.danmaku_opacity = d.danmaku_opacity;
                        changed = true;
                    }
                });
            });
        if changed {
            self.settings_dirty = Some(std::time::Instant::now());
        }
        if !open {
            self.show_danmaku_settings = false;
        }
    }

    /// 彈幕畫在影片畫面上(和字幕各自獨立:可以同時顯示)。依播放位置計算每則的位置
    pub(crate) fn paint_danmaku(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui::{Align2, Color32, FontId, LayerId, Pos2, Rect, Vec2};
        let params = self.danmaku_params();
        let Some(d) = self.danmaku.as_mut() else { return };
        if !self.settings.danmaku_show || !self.st.loaded || self.cur_path.as_ref() != Some(&d.video) || d.comments.is_empty() {
            return;
        }
        // 設定改了:依新的大小 / 速度 / 範圍重新排版(數千則也只要幾毫秒)
        if d.params != params {
            d.placed = layout(&d.comments, params);
            d.galleys = vec![None; d.placed.len()];
            d.params = params;
        } else if d.galleys.len() != d.placed.len() {
            d.galleys = vec![None; d.placed.len()];
        }
        let weight = self.settings.danmaku_weight;
        // 播放位置:兩次 time-pos 通知之間依經過的時間推算,捲動才會順
        let mut t = self.st.pos;
        if !self.st.paused {
            t += self.pos_at.elapsed().as_secs_f64().min(0.25) * self.st.speed;
        }
        // 影像實際的範圍(去掉黑邊)
        let r = self.vrect;
        let pic = if self.st.shown().0 > 0 && self.st.shown().1 > 0 {
            let aspect = self.st.shown().0 as f32 / self.st.shown().1 as f32;
            let (w, h) = if r.width() / r.height() > aspect { (r.height() * aspect, r.height()) } else { (r.width(), r.width() / aspect) };
            Rect::from_center_size(r.center(), Vec2::new(w, h))
        } else {
            r
        };
        if pic.width() < 50.0 || pic.height() < 30.0 {
            return;
        }
        let s = pic.height() / H;
        let wu = pic.width() / s;
        let alpha = (self.settings.danmaku_opacity.clamp(0.1, 1.0) * 255.0) as u8;
        // 畫在影片所在的背景層(影片之後):在影片上面、但在所有視窗與選單下面
        let painter = ctx.layer_painter(LayerId::background()).with_clip_rect(pic);
        let d = self.danmaku.as_mut().unwrap();
        // 依開始時間排序:從還可能在畫面上的那一則開始看
        let first = d.placed.partition_point(|p| p.start < t - params.secs.max(FIXED_SECS) - 0.5);
        let mut any = false;
        for (p, slot) in d.placed[first..].iter().zip(d.galleys[first..].iter_mut()) {
            if p.start > t {
                break;
            }
            if t >= p.end {
                *slot = None;
                continue;
            }
            any = true;
            // 取到 0.5 pt:字級跟著視窗大小連續變化時,每個新字級都會讓字型圖集變大
            let half_pt = (p.fs * s * 0.92 * 2.0).round().clamp(1.0, u16::MAX as f32) as u16;
            // 描邊與加粗都用同一份排版,畫的時候才決定顏色;生命週期內重用快取
            let galley = match slot {
                Some((k, g)) if *k == half_pt => g.clone(),
                _ => {
                    let g = painter.layout_no_wrap(p.text.clone(), FontId::proportional(half_pt as f32 / 2.0), Color32::PLACEHOLDER);
                    *slot = Some((half_pt, g.clone()));
                    g
                }
            };
            let x = if p.scroll {
                let prog = ((t - p.start) / (p.end - p.start)) as f32;
                pic.left() + ((wu + p.w / 2.0) - prog * (wu + p.w)) * s
            } else {
                pic.center().x
            };
            let pos = Align2::CENTER_TOP.anchor_size(Pos2::new(x, pic.top() + p.y * s), galley.size()).min;
            let [cr, cg, cb] = p.color;
            let shadow = Color32::from_black_alpha((alpha as f32 * 0.85) as u8);
            // 黑色描邊(四個方向),再疊上本色
            for d in [Vec2::new(-1.2, 0.0), Vec2::new(1.2, 0.0), Vec2::new(0.0, -1.2), Vec2::new(0.0, 1.2)] {
                painter.galley(pos + d, galley.clone(), shadow);
            }
            let fill = Color32::from_rgba_unmultiplied(cr, cg, cb, alpha);
            // 粗細:沒有粗體字型,用左右錯開疊印加粗
            let offsets: &[f32] = match weight {
                1 => &[-0.45, 0.45],
                2 => &[-0.9, 0.0, 0.9],
                _ => &[0.0],
            };
            for dx in offsets {
                painter.galley(pos + Vec2::new(*dx, 0.0), galley.clone(), fill);
            }
        }
        if any && !self.st.paused {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_converts_danmaku() {
        let xml = r#"<?xml version="1.0"?><i><d p="12.5,1,25,16777215,0,0,0,0">前方高能 &amp; 好看</d><d p="3.0,5,25,16711680,0,0,0,0">頂端紅字</d><d p="4.0,7,25,16777215">高級彈幕略過</d><d p="5.0,4,18,65280">底端</d></i>"#;
        let c = parse_xml(xml);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].text, "頂端紅字");
        assert_eq!(c[2].text, "前方高能 & 好看");
        let ass = to_ass(&c, &|s| s.to_string());
        // 紅色 0xFF0000 → ASS 的 &H0000FF&(BGR)
        assert!(ass.contains("\\an8\\pos(960,0)\\c&H0000FF&}頂端紅字"), "{ass}");
        assert!(ass.contains("Dialogue: 0,0:00:12.50,0:00:21.50,Danmaku"));
        assert!(ass.contains("\\move("));
        assert!(is_bilibili("https://www.bilibili.com/video/BV1Xx411c7cH?p=2"));
        assert!(!is_bilibili("https://evil.example/bilibili.com/video/x"));
    }

    #[test]
    fn busy_lanes_drop_instead_of_overlapping() {
        // 同一秒 100 則:最多每條軌道一則
        let c: Vec<Comment> = (0..100).map(|i| Comment { time: 1.0, mode: 1, size: 25.0, color: 0xFFFFFF, text: format!("彈幕{i}") }).collect();
        let ass = to_ass(&c, &|s| s.to_string());
        let n = ass.matches("Dialogue:").count();
        assert!(n > 5 && n < 20, "{n}");
    }

    #[test]
    fn ass_playres_follows_video_size() {
        let c = vec![Comment { time: 3.0, mode: 5, size: 25.0, color: 0xFFFFFF, text: "top".into() }, Comment { time: 4.0, mode: 1, size: 25.0, color: 0xFFFFFF, text: "scroll".into() }];
        let id = |s: &str| s.to_string();
        // 預設與舊行為相同
        assert_eq!(to_ass(&c, &id), to_ass_sized(&c, &id, 1920, 1080));
        assert!(to_ass(&c, &id).contains("PlayResX: 1920\nPlayResY: 1080"));
        // 4K:PlayRes 為實際大小,座標與字級 ×2
        let a = to_ass_sized(&c, &id, 3840, 2160);
        assert!(a.contains("PlayResX: 3840\nPlayResY: 2160"), "{a}");
        assert!(a.contains("Danmaku,Microsoft JhengHei,100,"), "{a}");
        assert!(a.contains("\\pos(1920,0)"), "{a}");
        // 直式 / 非 16:9:水平置中用實際寬度
        let v = to_ass_sized(&c, &id, 1080, 1920);
        assert!(v.contains("PlayResX: 1080\nPlayResY: 1920"));
        assert!(v.contains("\\pos(540,0)"), "{v}");
        // 不合理的大小退回 1080p
        assert!(to_ass_sized(&c, &id, 0, 0).contains("PlayResX: 1920"));
    }

    #[test]
    fn parse_xml_caps_huge_input() {
        let mut xml = String::from("<i>");
        for i in 0..25_000 {
            xml.push_str(&format!("<d p=\"{}.0,1,25,16777215\">m{i}</d>", i % 1000));
        }
        xml.push_str("</i>");
        let c = parse_xml(&xml);
        assert_eq!(c.len(), 20_000);
    }
}
