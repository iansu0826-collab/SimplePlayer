//! 字幕樣式(字型、大小、間距、顏色、外框、底框、陰影、粗體、位置)、雙語字幕,
//! 以及「字幕樣式」與「字幕翻譯設定」兩個視窗。

use super::*;
use eframe::egui::{Slider, TextEdit};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SubStyle {
    /// 字型家族名稱(例如 Microsoft JhengHei = 微軟正黑體)
    pub font: String,
    pub size: f32,
    /// 字距
    pub spacing: f32,
    pub bold: bool,
    /// RGBA
    pub color: [u8; 4],
    /// 外框粗細
    pub outline: f32,
    pub outline_color: [u8; 4],
    /// "outline-and-shadow"(外框)| "opaque-box"(不透明底框)| "background-box"(整段底框)
    pub box_style: String,
    /// 底框顏色(含透明度)
    pub back_color: [u8; 4],
    pub shadow: f32,
    pub shadow_color: [u8; 4],
    /// 與畫面底部的距離
    pub margin_y: f32,
    /// 也套用到 ASS 字幕(ASS 有自己的樣式,預設不覆蓋)
    pub ass_override: bool,
    /// 雙語字幕:都在畫面下方,上排繁中、下排原文
    pub bilingual: bool,
    /// 雙語字幕的原文大小(相對於繁中)
    pub secondary_scale: f32,
    /// 雙語字幕:繁中與原文之間的間距
    pub bilingual_gap: f32,
}

impl Default for SubStyle {
    fn default() -> Self {
        Self {
            font: "Microsoft JhengHei".into(),
            size: 46.0,
            spacing: 0.0,
            bold: false,
            color: [255, 255, 255, 255],
            outline: 3.0,
            outline_color: [0, 0, 0, 255],
            box_style: "outline-and-shadow".into(),
            back_color: [0, 0, 0, 160],
            shadow: 0.0,
            shadow_color: [0, 0, 0, 128],
            margin_y: 22.0,
            ass_override: false,
            bilingual: false,
            secondary_scale: 1.0,
            bilingual_gap: 8.0,
        }
    }
}

impl SubStyle {
    /// 讀設定檔後檢查範圍(損毀或被竄改的值回到預設)
    pub fn sanitize(&mut self) {
        let d = SubStyle::default();
        let fix = |v: &mut f32, lo: f32, hi: f32, def: f32| {
            if !v.is_finite() || *v < lo || *v > hi {
                *v = def;
            }
        };
        fix(&mut self.size, 10.0, 150.0, d.size);
        fix(&mut self.spacing, -5.0, 20.0, d.spacing);
        fix(&mut self.outline, 0.0, 15.0, d.outline);
        fix(&mut self.shadow, 0.0, 15.0, d.shadow);
        fix(&mut self.margin_y, 0.0, 300.0, d.margin_y);
        fix(&mut self.secondary_scale, 0.5, 1.5, d.secondary_scale);
        fix(&mut self.bilingual_gap, 0.0, 200.0, d.bilingual_gap);
        if !["outline-and-shadow", "opaque-box", "background-box"].contains(&self.box_style.as_str()) {
            self.box_style = d.box_style;
        }
        // 字型名稱:只允許一般字元(會直接交給 mpv / libass)
        self.font = self.font.chars().filter(|c| !c.is_control()).take(100).collect();
        if self.font.trim().is_empty() {
            self.font = d.font;
        }
    }
}

/// mpv 的顏色格式:#AARRGGBB
fn mpv_color(c: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", c[3], c[0], c[1], c[2])
}

/// 套用字幕樣式到 mpv(即時生效)
pub fn apply(mpv: &Mpv, s: &SubStyle) {
    mpv.set_str("sub-font", &s.font);
    mpv.set_f64("sub-font-size", s.size as f64);
    mpv.set_f64("sub-spacing", s.spacing as f64);
    mpv.set_flag("sub-bold", s.bold);
    mpv.set_str("sub-color", &mpv_color(s.color));
    // 新版 mpv 改名為 sub-outline-*;舊版是 sub-border-*
    if !mpv.set_f64("sub-outline-size", s.outline as f64) {
        mpv.set_f64("sub-border-size", s.outline as f64);
    }
    if !mpv.set_str("sub-outline-color", &mpv_color(s.outline_color)) {
        mpv.set_str("sub-border-color", &mpv_color(s.outline_color));
    }
    mpv.set_str("sub-border-style", &s.box_style);
    // 這版 mpv 的 sub-shadow-color 只是 sub-back-color 的別名(實測:設定陰影顏色會蓋掉底框顏色)。
    // 外框模式下 sub-back-color 就是陰影顏色;底框模式下是底框顏色。所以只設一次
    let back = if s.box_style == "outline-and-shadow" { s.shadow_color } else { s.back_color };
    mpv.set_str("sub-back-color", &mpv_color(back));
    mpv.set_f64("sub-shadow-offset", s.shadow as f64);
    // sub-margin-y 是整數屬性,用浮點數設定會失敗
    mpv.set_str("sub-margin-y", &format!("{}", s.margin_y.round() as i64));
    mpv.set_str("sub-ass-override", if s.ass_override { "force" } else { "scale" });
    // 雙語字幕的原文(secondary)固定在最下方;繁中由 update_bilingual_layout 往上移
    mpv.set_str("secondary-sub-pos", "100");
    mpv.set_f64("secondary-sub-scale", s.secondary_scale as f64);
}

/// mpv 純文字字幕的座標系高度(字型大小、邊距都以這個高度為準)
const SCRIPT_H: f32 = 720.0;
/// mpv 預設的左右邊距(sub-margin-x)
const MARGIN_X: f32 = 25.0;

/// 估計字幕在畫面上會排成幾行(含 libass 的自動換行);scale = 相對於設定字型大小的比例
fn estimate_lines(text: &str, s: &SubStyle, scale: f32, aspect: f32) -> u32 {
    let size = s.size * scale;
    let avail = (SCRIPT_H * aspect - 2.0 * MARGIN_X).max(100.0);
    let mut n = 0u32;
    for line in text.lines() {
        let w: f32 = line
            .chars()
            .map(|c| {
                // 中日韓與全形字約一個字寬,其他(拉丁字母、數字)約半個字寬
                let wide = matches!(c as u32, 0x1100..=0x11FF | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6);
                (if wide { size } else { size * 0.55 }) + s.spacing
            })
            .sum();
        n += ((w / avail).ceil() as u32).max(1);
        if n >= 6 {
            break;
        }
    }
    n.clamp(1, 6)
}

/// 一行字幕的高度(腳本座標):字高 + 上下外框(底框模式時是留白)
fn line_height(s: &SubStyle, scale: f32) -> f32 {
    s.size * scale * 1.05 + 2.0 * s.outline * scale
}

/// n 行原文佔的高度(繁中要排在這上面)。
/// 行高裡有字型上方的留白和繁中下方的留白(實測約 0.45 個字高):扣掉,兩行才會貼近;間距由 bilingual_gap 決定
fn secondary_height(s: &SubStyle, lines: u32) -> f32 {
    lines as f32 * line_height(s, s.secondary_scale) - 0.45 * s.size * s.secondary_scale.min(1.0)
}

/// 長按拖曳字幕:拖的是哪一塊
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SubTarget {
    /// 整組字幕(單一字幕,或雙語的下排原文):改變與底部的距離
    Block,
    /// 雙語的上排繁中:改變與原文之間的間距
    Gap,
}

pub(crate) struct SubPress {
    start: Pos2,
    t0: Instant,
    target: SubTarget,
    active: bool,
    last_y: f32,
    /// 拖曳中累計的小數(設定值以整數套用)
    acc: f32,
}

/// 長按多久進入拖曳字幕模式
const LONG_PRESS: Duration = Duration::from_millis(400);

/// 繁中(主字幕)要往上移多少,才能剛好排在 n 行原文上方。回傳 sub-pos(0–100)
fn primary_pos(s: &SubStyle, lines: u32) -> i64 {
    let need = secondary_height(s, lines) + s.shadow + s.bilingual_gap;
    // sub-pos 每 1% 約等於 (畫面高 − 底部邊距) 的 1%(實測)
    let pct = 100.0 * need / (SCRIPT_H - s.margin_y).max(100.0);
    (100.0 - pct).round().clamp(0.0, 100.0) as i64
}

/// 系統安裝的字型家族(從登錄檔讀取,只讀一次)
pub fn font_families() -> &'static [String] {
    static F: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let mut v = system_fonts();
        v.sort_by_key(|a| a.to_lowercase());
        v.dedup();
        v
    })
}

#[cfg(windows)]
fn system_fonts() -> Vec<String> {
    use windows_sys::Win32::System::Registry::*;
    const ERROR_MORE_DATA: u32 = 234;
    let mut out = Vec::new();
    let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0".encode_utf16().collect();
    let mut name = vec![0u16; 512];
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        unsafe {
            let mut hk: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut hk) != 0 {
                continue;
            }
            for i in 0..5000u32 {
                let mut len = name.len() as u32;
                let r = RegEnumValueW(hk, i, name.as_mut_ptr(), &mut len, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
                if r == ERROR_MORE_DATA {
                    continue;
                }
                if r != 0 {
                    break;
                }
                let n = String::from_utf16_lossy(&name[..len as usize]);
                // 「Microsoft JhengHei & Microsoft JhengHei UI (TrueType)」→ 兩個家族
                let n = n.split(" (").next().unwrap_or("").to_string();
                for fam in n.split(" & ") {
                    let fam = strip_style(fam.trim());
                    if !fam.is_empty() && fam.len() < 80 {
                        out.push(fam);
                    }
                }
            }
            RegCloseKey(hk);
        }
    }
    out
}

/// 字型家族 → (字型檔, .ttc 裡的第幾個字型)。從登錄檔的值讀取,不含樣式(粗體等)的優先
#[cfg(windows)]
pub fn font_file(family: &str) -> Option<(PathBuf, u32)> {
    use windows_sys::Win32::System::Registry::*;
    const ERROR_MORE_DATA: u32 = 234;
    static F: std::sync::OnceLock<HashMap<String, (PathBuf, u32, bool)>> = std::sync::OnceLock::new();
    let map = F.get_or_init(|| {
        let mut m: HashMap<String, (PathBuf, u32, bool)> = HashMap::new();
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
        let user = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Microsoft").join("Windows").join("Fonts"));
        let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0".encode_utf16().collect();
        let mut name = vec![0u16; 512];
        let mut data = vec![0u16; 520];
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            unsafe {
                let mut hk: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut hk) != 0 {
                    continue;
                }
                for i in 0..5000u32 {
                    let mut len = name.len() as u32;
                    let mut dlen = (data.len() * 2) as u32;
                    let mut ty = 0u32;
                    let r = RegEnumValueW(hk, i, name.as_mut_ptr(), &mut len, std::ptr::null_mut(), &mut ty, data.as_mut_ptr() as *mut u8, &mut dlen);
                    if r == ERROR_MORE_DATA {
                        continue;
                    }
                    if r != 0 {
                        break;
                    }
                    if ty != REG_SZ && ty != REG_EXPAND_SZ {
                        continue;
                    }
                    let raw = String::from_utf16_lossy(&data[..(dlen as usize / 2)]).trim_end_matches('\0').trim().to_string();
                    let file = if ty == REG_EXPAND_SZ { expand_env_vars(&raw) } else { raw };
                    let l = file.to_ascii_lowercase();
                    if !(l.ends_with(".ttf") || l.ends_with(".ttc") || l.ends_with(".otf")) || file.contains("..") {
                        continue;
                    }
                    let path = if std::path::Path::new(&file).is_absolute() {
                        PathBuf::from(&file)
                    } else {
                        let p = win.join(&file);
                        match &user {
                            Some(u) if !p.exists() && u.join(&file).exists() => u.join(&file),
                            _ => p,
                        }
                    };
                    let n = String::from_utf16_lossy(&name[..len as usize]);
                    let n = n.split(" (").next().unwrap_or("").to_string();
                    for (idx, fam) in n.split(" & ").enumerate() {
                        let fam = fam.trim();
                        let base = strip_style(fam);
                        let styled = base != fam && !fam.ends_with("Regular");
                        let better = m.get(&base).is_none_or(|(_, _, s)| *s && !styled);
                        if !base.is_empty() && better {
                            m.insert(base, (path.clone(), idx as u32, styled));
                        }
                    }
                }
                RegCloseKey(hk);
            }
        }
        m
    });
    map.get(family).map(|(p, i, _)| (p.clone(), *i))
}

#[cfg(not(windows))]
pub fn font_file(_family: &str) -> Option<(PathBuf, u32)> {
    None
}

#[cfg(not(windows))]
fn system_fonts() -> Vec<String> {
    vec!["Noto Sans CJK TC".into(), "Noto Sans".into(), "DejaVu Sans".into()]
}

/// 展開 Windows 登錄檔 `REG_EXPAND_SZ` 中的 `%VAR%` 環境變數
#[cfg_attr(not(windows), allow(dead_code))]
fn expand_env_vars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(j) = after.find('%') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let key = &after[..j];
        if let Some(v) = (!key.is_empty()).then(|| std::env::var_os(key)).flatten() {
            out.push_str(&v.to_string_lossy());
        } else {
            out.push_str(&rest[i..i + 1 + j + 1]);
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    out
}

/// 去掉字重 / 樣式字尾(「Arial Bold Italic」→「Arial」)
fn strip_style(s: &str) -> String {
    const SUFFIX: &[&str] = &["Bold", "Italic", "Oblique", "Light", "Semilight", "SemiLight", "Semibold", "SemiBold", "Black", "Regular", "Thin", "Medium", "ExtraLight", "ExtraBold", "Heavy", "Condensed", "Narrow", "Demibold"];
    let mut words: Vec<&str> = s.split(' ').collect();
    while words.len() > 1 && SUFFIX.contains(words.last().unwrap()) {
        words.pop();
    }
    words.join(" ")
}

/// 常見中文字型的顯示名稱
fn font_label(f: &str) -> String {
    let zh = match f {
        "Microsoft JhengHei" => "微軟正黑體",
        "Microsoft JhengHei UI" => "微軟正黑體 UI",
        "Microsoft YaHei" => "微軟雅黑",
        "PMingLiU" | "PMingLiU-ExtB" => "新細明體",
        "MingLiU" => "細明體",
        "DFKai-SB" => "標楷體",
        "SimSun" => "宋體",
        "SimHei" => "黑體",
        "Yu Gothic" => "游ゴシック",
        "Malgun Gothic" => "맑은 고딕",
        _ => "",
    };
    if zh.is_empty() { f.to_string() } else { format!("{zh}({f})") }
}

fn color_row(ui: &mut egui::Ui, label: &str, c: &mut [u8; 4]) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        let mut col = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
        let r = egui::widgets::color_picker::color_edit_button_srgba(ui, &mut col, egui::widgets::color_picker::Alpha::OnlyBlend);
        if r.changed() {
            let [r_, g, b, a] = col.to_srgba_unmultiplied();
            *c = [r_, g, b, a];
            true
        } else {
            false
        }
    })
    .inner
}

impl App {
    /// 雙語字幕:主字幕是中文時,原文(secondary-sid)放在最下方,繁中在它上面
    pub(crate) fn update_bilingual(&mut self) {
        // 本機翻譯更新字幕時(sub-reload),mpv 會短暫沒有選字幕:不要因此關掉原文(但使用者手動關閉字幕時要照關)
        if self.sub_reloading && self.sid == "no" && !self.sub_user_off {
            return;
        }
        // 字幕軌清單還沒更新到目前的 sid(剛換軌):先不動,等清單更新後再判斷
        if let Ok(id) = self.sid.parse::<i64>() {
            if !self.tracks.iter().any(|t| t.kind == "sub" && t.id == id) {
                return;
            }
        }
        let want = if self.settings.sub_style.bilingual { self.bilingual_partner() } else { None };
        let v = want.map(|id| id.to_string()).unwrap_or_else(|| "no".into());
        if crate::dbg_on() && v != self.secondary_sid {
            let subs: Vec<String> = self.tracks.iter().filter(|t| t.kind == "sub").map(|t| format!("{}:{}:{}", t.id, t.title, t.external_filename.rsplit(['\\', '/']).next().unwrap_or(""))).collect();
            eprintln!("bilingual: sid={} -> secondary {} (tracks {:?})", self.sid, v, subs);
        }
        if v != self.secondary_sid {
            self.mpv.set_str("secondary-sid", &v);
            self.secondary_sid = v;
            self.bil_lines = 1;
        }
        self.update_bilingual_layout();
    }

    /// 原文字幕換了一句:依它的行數調整繁中的高度(空白時保持原位,避免上下跳動)
    pub(crate) fn on_secondary_text(&mut self, text: &str) {
        if self.secondary_sid == "no" || text.trim().is_empty() {
            return;
        }
        let aspect = if self.st.shown().0 > 0 && self.st.shown().1 > 0 { self.st.shown().0 as f32 / self.st.shown().1 as f32 } else { 16.0 / 9.0 };
        let n = estimate_lines(text, &self.settings.sub_style, self.settings.sub_style.secondary_scale, aspect);
        if n != self.bil_lines {
            self.bil_lines = n;
            self.update_bilingual_layout();
        }
    }

    /// 主字幕這一句的行數(0 = 目前沒有字幕),拖曳時判斷有沒有按在字幕上
    pub(crate) fn on_sub_text(&mut self, text: &str) {
        self.sub_lines = if text.trim().is_empty() {
            0
        } else {
            let aspect = if self.st.shown().0 > 0 && self.st.shown().1 > 0 { self.st.shown().0 as f32 / self.st.shown().1 as f32 } else { 16.0 / 9.0 };
            estimate_lines(text, &self.settings.sub_style, 1.0, aspect)
        };
    }

    /// 1 個字幕座標單位 = 畫面上幾點(mpv 依影片顯示高度縮放字幕)
    fn sub_unit(&self, rect: Rect) -> f32 {
        let vh = if self.st.shown().0 > 0 && self.st.shown().1 > 0 { rect.height().min(rect.width() * self.st.shown().1 as f32 / self.st.shown().0 as f32) } else { rect.height() };
        (vh / SCRIPT_H).max(0.05)
    }

    /// 按下的位置是不是在字幕上(從畫面底部往上估算字幕的範圍)
    fn sub_hit(&self, rect: Rect, p: Pos2) -> Option<SubTarget> {
        if self.sid == "no" || self.sid.is_empty() || (p.x - rect.center().x).abs() > rect.width() * 0.45 {
            return None;
        }
        let s = &self.settings.sub_style;
        let u = self.sub_unit(rect);
        // 由底部往上算的距離(字幕座標)
        let y = (rect.bottom() - p.y) / u;
        let pad = 12.0;
        let main_h = self.sub_lines.max(1) as f32 * line_height(s, 1.0);
        if self.secondary_sid != "no" {
            let low_top = s.margin_y + secondary_height(s, self.bil_lines);
            if y >= s.margin_y - pad && y <= low_top + s.bilingual_gap * 0.5 {
                return Some(SubTarget::Block);
            }
            let up_bottom = low_top + s.shadow + s.bilingual_gap;
            if self.sub_lines > 0 && y > low_top + s.bilingual_gap * 0.5 && y <= up_bottom + main_h + pad {
                return Some(SubTarget::Gap);
            }
            None
        } else if self.sub_lines > 0 && y >= s.margin_y - pad && y <= s.margin_y + main_h + pad {
            Some(SubTarget::Block)
        } else {
            None
        }
    }

    /// 長按左鍵拖曳字幕。回傳 true = 這次按壓用來拖字幕了(不要當成暫停 / 平移)
    pub(crate) fn sub_drag_ui(&mut self, ui: &egui::Ui, rect: Rect, resp: &egui::Response) -> bool {
        let (down, pressed, pos) = ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_pressed(), i.pointer.interact_pos()));
        if pressed && resp.hovered() {
            self.sub_press = pos.and_then(|p| self.sub_hit(rect, p).map(|target| SubPress { start: p, t0: Instant::now(), target, active: false, last_y: p.y, acc: 0.0 }));
        }
        let u = self.sub_unit(rect);
        let Some(sp) = self.sub_press.as_mut() else { return false };
        if !down {
            let used = sp.active;
            self.sub_press = None;
            if used {
                self.settings.save();
                self.settings_dirty = None;
            }
            return used;
        }
        let p = pos.unwrap_or(sp.start);
        if !sp.active {
            if (p - sp.start).length() > 6.0 {
                // 長按前就移動了:一般的拖曳(平移)
                self.sub_press = None;
                return false;
            }
            let held = sp.t0.elapsed();
            if held < LONG_PRESS {
                ui.ctx().request_repaint_after(LONG_PRESS - held);
                return false;
            }
            sp.active = true;
            sp.last_y = p.y;
            let msg = match sp.target {
                SubTarget::Block => t!("上下拖曳調整字幕位置", "Drag up/down to move the subtitles"),
                SubTarget::Gap => t!("上下拖曳調整繁中與原文的間距", "Drag up/down to change the gap between Chinese and original"),
            };
            self.osd(msg);
            return true;
        }
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        let dy = p.y - sp.last_y;
        sp.last_y = p.y;
        // 往上拖 = 值變大
        sp.acc += -dy / u;
        let step = sp.acc.trunc();
        if step == 0.0 {
            return true;
        }
        sp.acc -= step;
        let target = sp.target;
        let s = &mut self.settings.sub_style;
        let msg = match target {
            SubTarget::Block => {
                s.margin_y = (s.margin_y + step).clamp(0.0, 300.0);
                self.mpv.set_str("sub-margin-y", &format!("{}", s.margin_y.round() as i64));
                tf!("字幕與底部距離:{}", "Subtitle distance from bottom: {}", s.margin_y.round())
            }
            SubTarget::Gap => {
                s.bilingual_gap = (s.bilingual_gap + step).clamp(0.0, 200.0);
                tf!("繁中與原文間距:{}", "Gap between Chinese and original: {}", s.bilingual_gap.round())
            }
        };
        self.update_bilingual_layout();
        self.osd(msg);
        self.settings_dirty = Some(Instant::now());
        true
    }

    /// 設定主字幕(繁中)的位置:雙語時排在原文上方,否則回到最下方
    pub(crate) fn update_bilingual_layout(&mut self) {
        let pos = if self.secondary_sid == "no" { 100 } else { primary_pos(&self.settings.sub_style, self.bil_lines) };
        if pos != self.sub_pos_set {
            self.mpv.set_str("sub-pos", &pos.to_string());
            self.sub_pos_set = pos;
        }
    }

    /// 主字幕(中文)對應的原文字幕軌
    fn bilingual_partner(&self) -> Option<i64> {
        let main_id: i64 = self.sid.parse().ok()?;
        let main = self.tracks.iter().find(|t| t.kind == "sub" && t.id == main_id)?;
        // 中文字幕軌:看語言 / 標題;我們產生的(轉換 / 翻譯)一定是中文
        let generated = self.sub_sources.contains_key(&PathBuf::from(&main.external_filename));
        if !generated {
            subs::zh_rank(&main.lang, &main.title)?;
        }
        // 簡轉繁的來源是簡體中文,不能當原文
        let converted = |p: &PathBuf| self.sub_titles.get(p).is_some_and(|t| t.contains("自動轉換"));
        let simp_srcs: Vec<&PathBuf> = self.sub_sources.iter().filter(|(o, _)| converted(o)).map(|(_, s)| s).collect();
        // 我們翻譯的字幕:原文就是它的來源檔(YouTube 是整理過的版本,和譯文同時更新)
        let main_file = PathBuf::from(&main.external_filename);
        if let Some(src) = self.sub_sources.get(&main_file).filter(|_| !converted(&main_file)) {
            if let Some(t) = self.tracks.iter().find(|t| t.kind == "sub" && std::path::Path::new(&t.external_filename) == src) {
                return Some(t.id);
            }
        }
        // YouTube:整理過的原文(一句一行、不重疊)
        let cleaned = |t: &&features::Track| self.sub_titles.get(&PathBuf::from(&t.external_filename)).is_some_and(|x| x.ends_with("原文(整理)"));
        if let Some(t) = self.tracks.iter().filter(|t| t.kind == "sub" && t.id != main_id).find(cleaned) {
            return Some(t.id);
        }
        // YouTube:原始語言的人工字幕 → 語音辨識(xx-orig)→ 其他人工的英 / 日 / 韓文(不用機器翻譯:常常載入失敗)
        if let Some(t) = self.yt_source_track() {
            return Some(t.id);
        }
        let others: Vec<&features::Track> = self
            .tracks
            .iter()
            .filter(|t| t.kind == "sub" && t.id != main_id && subs::zh_rank(&t.lang, &t.title).is_none() && t.lang != "danmaku" && !simp_srcs.contains(&&PathBuf::from(&t.external_filename)))
            .collect();
        others
            .iter()
            .find(|t| t.lang.ends_with("-orig"))
            .or_else(|| others.iter().find(|t| matches!(t.lang.as_str(), "en" | "ja" | "ko" | "eng" | "jpn" | "kor")))
            .or_else(|| others.first())
            .map(|t| t.id)
    }

    // -------------------------------------------------------------------
    // 字幕樣式視窗
    // -------------------------------------------------------------------

    pub(crate) fn sub_style_window(&mut self, ctx: &egui::Context) {
        if !self.show_sub_style {
            return;
        }
        let mut open = true;
        let mut s = self.settings.sub_style.clone();
        crate::ui_kit::dialog(
            ctx,
            t!("字幕樣式", "Subtitle style"),
            &mut open,
            350.0,
            None,
            crate::ui_kit::DialogPos::TopRight,
            false,
            |ui| {
            let max_h = (ctx.content_rect().height() - 120.0).max(180.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
            ui.label(RichText::new(t!("變更會立即套用到畫面上的字幕", "Changes apply to the on-screen subtitles immediately")).small().weak());
            ui.add_space(4.0);
            egui::Grid::new("sub_style_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(t!("字型", "Font"));
                egui::ComboBox::from_id_salt("sub_font").selected_text(font_label(&s.font)).width(200.0).height(320.0).show_ui(ui, |ui| {
                    for f in font_families() {
                        ui.selectable_value(&mut s.font, f.clone(), font_label(f));
                    }
                });
                ui.end_row();
                ui.label(t!("大小", "Size"));
                ui.add(Slider::new(&mut s.size, 10.0..=150.0).step_by(1.0));
                ui.end_row();
                ui.label(t!("字距", "Spacing"));
                ui.add(Slider::new(&mut s.spacing, -5.0..=20.0).step_by(0.5));
                ui.end_row();
                ui.label(t!("粗體", "Bold"));
                ui.checkbox(&mut s.bold, "");
                ui.end_row();
                ui.label(t!("與底部距離", "Distance from bottom"));
                ui.add(Slider::new(&mut s.margin_y, 0.0..=300.0).step_by(1.0));
                ui.end_row();
            });
            ui.separator();
            color_row(ui, t!("文字顏色", "Text color"), &mut s.color);
            ui.label(RichText::new(t!("外框", "Outline")).strong());
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.box_style, "outline-and-shadow".to_string(), t!("外框", "Outline"));
                ui.radio_value(&mut s.box_style, "opaque-box".to_string(), t!("底框(每行)", "Box (per line)"));
                ui.radio_value(&mut s.box_style, "background-box".to_string(), t!("底框(整段)", "Box (whole block)"));
            });
            if s.box_style == "outline-and-shadow" {
                ui.add(Slider::new(&mut s.outline, 0.0..=15.0).step_by(0.5).text(t!("外框粗細", "Outline width")));
                color_row(ui, t!("外框顏色", "Outline color"), &mut s.outline_color);
            } else {
                color_row(ui, t!("底框顏色", "Box color"), &mut s.back_color);
                ui.add(Slider::new(&mut s.outline, 0.0..=15.0).step_by(0.5).text(t!("底框留白", "Box padding")));
            }
            ui.label(RichText::new(t!("陰影", "Shadow")).strong());
            ui.add(Slider::new(&mut s.shadow, 0.0..=15.0).step_by(0.5).text(t!("陰影距離", "Shadow offset")));
            if s.box_style == "outline-and-shadow" {
                color_row(ui, t!("陰影顏色", "Shadow color"), &mut s.shadow_color);
            } else {
                // mpv 在底框模式下,陰影與底框共用同一個顏色
                ui.label(RichText::new(t!("底框模式下,陰影使用底框顏色", "In box mode the shadow uses the box color")).small().weak());
            }
            ui.separator();
            ui.checkbox(&mut s.bilingual, t!("雙語字幕(上排繁中、下排原文)", "Bilingual subtitles (Chinese on top, original below)"))
                .on_hover_text(t!("主字幕是中文、而且有對應的原文字幕時(翻譯 / 轉換產生的字幕、YouTube 字幕),兩種字幕都顯示在畫面下方:繁中在上、原文在下", "When the main subtitle is Chinese and a matching original subtitle exists (translated / converted subtitles, YouTube subtitles), both are shown at the bottom: Chinese above, original below"));
            ui.add_enabled(s.bilingual, Slider::new(&mut s.secondary_scale, 0.5..=1.5).step_by(0.05).text(t!("原文大小", "Original size")));
            ui.add_enabled(s.bilingual, Slider::new(&mut s.bilingual_gap, 0.0..=200.0).step_by(1.0).text(t!("繁中與原文間距", "Gap between Chinese and original")));
            ui.label(RichText::new(t!("也可以在畫面上長按字幕、上下拖曳:拖下排(或單一字幕)改位置,拖上排繁中改間距", "You can also long-press a subtitle on screen and drag up/down: drag the lower line (or a single subtitle) to move it, drag the upper Chinese line to change the gap")).small().weak());
            ui.checkbox(&mut s.ass_override, t!("也套用到 ASS 特效字幕", "Also apply to ASS styled subtitles"))
                .on_hover_text(t!("ASS 字幕通常有自己設計好的樣式與位置;勾選後強制改用上面的樣式", "ASS subtitles usually have their own designed style and position; tick to force the style above"));
            ui.add_space(4.0);
            if ui.button(t!("恢復預設", "Restore defaults")).clicked() {
                let bil = s.bilingual;
                s = SubStyle::default();
                s.bilingual = bil;
            }
            });
        });
        if s != self.settings.sub_style {
            let bil_changed = s.bilingual != self.settings.sub_style.bilingual;
            self.settings.sub_style = s;
            apply(&self.mpv, &self.settings.sub_style);
            if bil_changed {
                self.update_bilingual();
            } else {
                // 大小、外框、邊距改變時,繁中與原文的間距也要跟著調整
                self.update_bilingual_layout();
            }
            self.settings_dirty = Some(Instant::now());
        }
        if !open {
            self.show_sub_style = false;
            self.settings.save();
            self.settings_dirty = None;
        }
    }

    // -------------------------------------------------------------------
    // 字幕翻譯設定視窗
    // -------------------------------------------------------------------

    /// 本機翻譯:模型狀態、下載 / 取消 / 刪除、只用 CPU、測試
    fn local_translate_ui(&mut self, ui: &mut egui::Ui, changed: &mut bool) {
        let pal = crate::theme::palette(ui);
        let installed = localtr::installed();
        ui.horizontal(|ui| {
            ui.label(tf!("翻譯模型:{}", "Translation model: {}", localtr::MODEL_LABEL));
            if installed {
                ui.label(RichText::new(t!("已下載", "Downloaded")).color(pal.success));
            } else if self.local_install.is_none() {
                ui.label(RichText::new(t!("尚未下載", "Not downloaded")).color(pal.warning));
            }
        });
        if let Some(job) = self.local_install.clone() {
            let (text, frac) = job
                .state
                .lock()
                .map(|s| (localtr::progress_text(&s), if s.total > 0 { s.done as f32 / s.total as f32 } else { 0.0 }))
                .unwrap_or_default();
            ui.add(egui::ProgressBar::new(frac).text(text));
            if ui.button(t!("取消下載", "Cancel download")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else {
            ui.horizontal(|ui| {
                if !installed && ui.button(tf!("下載(約 {:.1} GB)", "Download (about {:.1} GB)", localtr::DOWNLOAD_GB)).clicked() {
                    self.local_msg.clear();
                    self.local_install = Some(localtr::spawn_install(self.wake.clone()));
                }
                if installed && self.local_test_rx.is_none() && ui.button(t!("測試", "Test")).clicked() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let (wake, cpu) = (self.wake.clone(), self.settings.local_cpu_only);
                    std::thread::spawn(move || {
                        let _ = tx.send(localtr::test(cpu));
                        wake();
                    });
                    self.local_test_rx = Some(rx);
                    self.local_msg = t!("測試中(第一次啟動需要一點時間)…", "Testing (the first start takes a moment)…").into();
                }
                if installed && ui.button(t!("刪除模型", "Delete model")).clicked() {
                    self.local_msg = match localtr::uninstall() {
                        Ok(()) => t!("已刪除本機翻譯模型", "Local translation model deleted").into(),
                        Err(e) => e,
                    };
                }
            });
        }
        if !self.local_msg.is_empty() {
            ui.label(RichText::new(&self.local_msg).small());
        }
        *changed |= ui
            .checkbox(&mut self.settings.local_cpu_only, t!("只用 CPU(較慢,不占用顯示卡)", "CPU only (slower, leaves the graphics card free)"))
            .on_hover_text(t!("預設會盡量使用顯示卡(Vulkan,NVIDIA / AMD / Intel 都可以),顯示卡記憶體不夠時自動改用部分 CPU", "By default the graphics card is used where possible (Vulkan; NVIDIA / AMD / Intel all work); if graphics memory runs short, part of the work moves to the CPU automatically"))
            .changed();
        ui.label(
            RichText::new(tf!(
                "模型來源:Google Gemma 4 E4B(Apache 2.0 授權)與 llama.cpp,下載後驗證 SHA-256;存放在 {}", "Model: Google Gemma 4 E4B (Apache 2.0 license) and llama.cpp, SHA-256 verified after download; stored in {}",
                localtr::base_dir().map(|p| p.display().to_string()).unwrap_or_default()
            ))
            .small()
            .weak(),
        );
    }

    pub(crate) fn trans_settings_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.key_test_rx {
            if let Ok(r) = rx.try_recv() {
                self.key_test_msg = match r {
                    Ok(t) => tf!("金鑰可以使用。測試譯文:{}", "The key works. Test translation: {}", features::clip_text(&t, 60)),
                    Err(e) => e,
                };
                self.key_test_rx = None;
            }
        }
        if let Some(rx) = &self.local_test_rx {
            if let Ok(r) = rx.try_recv() {
                self.local_msg = match r {
                    Ok(t) => tf!("本機翻譯可以使用。測試譯文:{}", "Local translation works. Test translation: {}", features::clip_text(&t, 60)),
                    Err(e) => e,
                };
                self.local_test_rx = None;
            }
        }
        // 下載完成或失敗
        if let Some(job) = &self.local_install {
            let (finished, err) = job.state.lock().map(|s| (s.finished, s.error.clone())).unwrap_or((true, None));
            if finished {
                self.local_msg = match err {
                    Some(e) => tf!("下載失敗:{e}", "Download failed: {e}"),
                    None => t!("下載完成,可以使用本機翻譯", "Download complete; local translation is ready").into(),
                };
                self.local_install = None;
                // 剛裝好:目前的影片也可以開始翻譯了
                if self.settings.translate_engine == "local" {
                    self.sub_seen.clear();
                    self.after_tracks_changed();
                }
            }
        }
        if !self.show_trans_settings {
            return;
        }
        let mut open = true;
        let has_key = translate::open_key(&self.settings.gct_key).is_some();
        let mut changed = false;
        crate::ui_kit::dialog(
            ctx,
            t!("字幕翻譯設定", "Subtitle translation settings"),
            &mut open,
            440.0,
            None,
            crate::ui_kit::DialogPos::TopRight,
            false,
            |ui| {
            let pal = crate::theme::palette(ui);
            ui.label(RichText::new(t!("簡體中文", "Simplified Chinese")).strong());
            changed |= ui.checkbox(&mut self.settings.sub_s2twp, t!("簡體字幕檔自動轉成繁體(台灣用語,在本機轉換、免費)", "Convert Simplified Chinese subtitle files to Traditional (Taiwan usage; done locally, free)")).changed();
            ui.separator();
            ui.label(RichText::new(t!("外語字幕翻譯", "Foreign-language subtitle translation")).strong());
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut self.settings.translate_engine, "local".to_string(), t!("本機翻譯(離線、免費)", "Local translation (offline, free)")).changed();
                changed |= ui.radio_value(&mut self.settings.translate_engine, "google".to_string(), "Google Cloud Translation").changed();
            });
            ui.add_space(4.0);
            if self.settings.translate_engine == "local" {
                self.local_translate_ui(ui, &mut changed);
            } else {
            ui.horizontal(|ui| {
                ui.label(t!("API 金鑰:", "API key:"));
                ui.label(if has_key { RichText::new(t!("已設定(加密存放)", "Set (stored encrypted)")).color(pal.success) } else { RichText::new(t!("未設定", "Not set")).color(pal.warning) });
            });
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut self.key_input).password(true).hint_text(t!("貼上新的 API 金鑰", "Paste a new API key")).desired_width(240.0));
                if ui.button(t!("儲存", "Save")).clicked() {
                    let k = self.key_input.trim().to_string();
                    if !translate::valid_key(&k) {
                        self.key_test_msg = t!("金鑰格式不正確(應為 Google Cloud 的 API 金鑰)", "Invalid key format (should be a Google Cloud API key)").into();
                    } else if let Some(sealed) = translate::seal_key(&k) {
                        self.settings.gct_key = sealed;
                        self.key_input.clear();
                        self.key_test_msg = t!("已儲存(以 Windows DPAPI 加密,只有這台電腦的這個帳號能解開)", "Saved (encrypted with Windows DPAPI; only this account on this PC can decrypt it)").into();
                        changed = true;
                    } else {
                        self.key_test_msg = t!("無法加密金鑰", "Couldn't encrypt the key").into();
                    }
                }
                if has_key && ui.button(t!("清除", "Clear")).clicked() {
                    self.settings.gct_key.clear();
                    self.key_test_msg = t!("已清除金鑰", "Key cleared").into();
                    changed = true;
                }
                if has_key && self.key_test_rx.is_none() && ui.button(t!("測試", "Test")).clicked() {
                    if let Some(k) = translate::open_key(&self.settings.gct_key) {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let wake = self.wake.clone();
                        std::thread::spawn(move || {
                            let _ = tx.send(translate::test_key(&k));
                            wake();
                        });
                        self.key_test_rx = Some(rx);
                        self.key_test_msg = t!("測試中…", "Testing…").into();
                    }
                }
            });
            if !self.key_test_msg.is_empty() {
                ui.label(RichText::new(&self.key_test_msg).small());
            }
            }
            ui.add_space(4.0);
            self.whisper_settings_ui(ui, &mut changed);
            ui.separator();
            ui.add_space(4.0);
            changed |= ui.checkbox(&mut self.settings.translate_auto, t!("沒有中文字幕時,自動翻譯外語字幕檔", "Translate foreign subtitle files automatically when there are no Chinese subtitles")).changed();
            ui.horizontal(|ui| {
                ui.label(t!("要翻譯的語言:", "Languages to translate:"));
                for (code, name) in translate::SOURCE_LANGS {
                    let mut on = self.settings.translate_langs.iter().any(|l| l == code);
                    if ui.checkbox(&mut on, *name).changed() {
                        self.settings.translate_langs.retain(|l| l != code);
                        if on {
                            self.settings.translate_langs.push(code.to_string());
                        }
                        changed = true;
                    }
                }
            });
            ui.add_space(4.0);
            let engine_note = if self.settings.translate_engine == "local" {
                t!("‧ 本機翻譯完全在這台電腦上執行,字幕不會傳送到網路。從目前播放的位置開始邊看邊翻,跳到別的時間點會從那裡接著翻。\n\
                 ‧ 速度:有顯示卡約每秒 2~3 句(比對白快很多);只用 CPU 約每秒 0.7 句。第一次使用顯示卡時要先準備約 20 秒。\n", "‧ Local translation runs entirely on this PC; subtitles are never sent over the network. It translates from the current position as you watch; jumping elsewhere continues from there.\n‧ Speed: about 2–3 lines per second with a graphics card (much faster than dialogue); about 0.7 lines per second on CPU only. The first use of the graphics card needs about 20 seconds to prepare.\n")
            } else {
                t!("‧ 字幕文字會傳送到 Google 進行翻譯,並依字數計費(一部電影約 3~8 萬字)。\n", "‧ Subtitle text is sent to Google for translation and billed per character (about 30,000–80,000 characters per movie).\n")
            };
            ui.label(
                RichText::new(tf!(
                    "‧ 翻譯外部字幕檔(SRT / ASS / VTT)與 YouTube 字幕(沒有人工中文字幕時翻譯原文;YouTube 自己的機器翻譯目前常無法下載);影片內嵌的字幕不支援。\n\
                     {engine_note}\
                     ‧ 翻譯結果存在本機快取,同一個字幕檔只翻譯一次;30 天沒用到自動刪除。\n\
                     ‧ 也可以在「音軌 / 字幕」選單手動翻譯目前的字幕。", "‧ Translates external subtitle files (SRT / ASS / VTT) and YouTube subtitles (the original is translated when there are no human Chinese subtitles; YouTube's own machine translation often can't be downloaded); subtitles embedded in the video aren't supported.\n{engine_note}‧ Results are cached locally, so each subtitle file is translated only once; unused entries are deleted after 30 days.\n‧ You can also translate the current subtitles manually from the 'Audio / Subtitles' menu."
                ))
                .small()
                .weak(),
            );
        });
        if changed {
            self.settings.save();
        }
        if !open {
            self.show_trans_settings = false;
            self.key_input.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_format_is_aarrggbb() {
        assert_eq!(mpv_color([255, 128, 0, 64]), "#40FF8000");
    }

    #[test]
    fn style_suffixes_removed() {
        assert_eq!(strip_style("Arial Bold Italic"), "Arial");
        assert_eq!(strip_style("Microsoft JhengHei UI Light"), "Microsoft JhengHei UI");
        assert_eq!(strip_style("Bold"), "Bold");
    }

    #[test]
    fn sanitize_clamps() {
        let mut s = SubStyle { size: 9999.0, spacing: f32::NAN, box_style: "evil".into(), font: "\u{0}".into(), ..Default::default() };
        s.sanitize();
        let d = SubStyle::default();
        assert_eq!(s.size, d.size);
        assert_eq!(s.spacing, d.spacing);
        assert_eq!(s.box_style, d.box_style);
        assert_eq!(s.font, d.font);
    }

    #[test]
    fn bilingual_line_estimate() {
        let s = SubStyle::default();
        let wide = 16.0 / 9.0;
        assert_eq!(estimate_lines("Hello there", &s, 1.0, wide), 1);
        assert_eq!(estimate_lines("line one\nline two", &s, 1.0, wide), 2);
        // 很長的英文句子會被自動換行
        assert_eq!(estimate_lines(&"word ".repeat(24), &s, 1.0, wide), 3);
        assert_eq!(estimate_lines(&"字".repeat(500), &s, 1.0, wide), 6);
    }

    #[test]
    fn primary_moves_up_with_more_lines() {
        let s = SubStyle::default();
        let one = primary_pos(&s, 1);
        let two = primary_pos(&s, 2);
        assert!(one < 100 && two < one && two >= 0);
        let wider = SubStyle { bilingual_gap: 60.0, ..SubStyle::default() };
        assert!(primary_pos(&wider, 1) < one);
    }

    #[test]
    fn expands_env_vars() {
        let pkg = std::env::var("CARGO_PKG_NAME").unwrap();
        assert_eq!(expand_env_vars("%CARGO_PKG_NAME%\\Fonts\\a.ttf"), format!("{pkg}\\Fonts\\a.ttf"));
        assert_eq!(expand_env_vars("%__SP_NO_SUCH_VAR__%\\a.ttf"), "%__SP_NO_SUCH_VAR__%\\a.ttf");
        assert_eq!(expand_env_vars("100% plain.ttf"), "100% plain.ttf");
        assert_eq!(expand_env_vars("%%\\a.ttf"), "%%\\a.ttf");
    }

    #[cfg(windows)]
    #[test]
    fn finds_system_fonts() {
        let f = font_families();
        assert!(f.iter().any(|x| x == "Arial"), "{:?}", &f[..f.len().min(20)]);
    }
}
