//! 音樂畫面的動態背景(1.3.0):極光、脈動、粒子、聲波條、模糊封面。
//!
//! - 顏色:有封面時每首抓一次封面(mpv 的 screenshot-raw)縮成 32×32 取 4 個代表色;
//!   沒有封面(串流)時用強調色或自訂顏色推出一組顏色。亮度 / 飽和度在 HSV 調整後才畫。
//! - 「模糊封面」:把封面縮成很小的貼圖,用線性內插放大到整個畫面就是模糊效果(模糊越強貼圖越小)。
//! - 隨音樂律動:在音訊濾鏡最後加一個 astats(只量 RMS / 峰值,不改變聲音),每 50 ms 非同步讀一次。
//! - 全部用 egui 的網格(mesh)畫;只在看得到、播放中而且效果不是「關閉」時每秒重繪約 30 次。

use super::*;
use egui::epaint::{Mesh, Vertex, WHITE_UV};

pub const VIZ_FILTER: &str = "@viz:lavfi=[astats=metadata=1:reset=1:measure_overall=RMS_level+Peak_level:measure_perchannel=none]";

/// 要不要在音訊濾鏡加上音量量測
pub fn wants_meter(s: &Settings) -> bool {
    s.audio_view && s.mbg_reactive && s.mbg_effect != "off"
}

/// 效果清單(設定值, 中文, 英文)
pub const EFFECTS: &[(&str, &str, &str)] = &[
    ("off", "關閉(黑色)", "Off (black)"),
    ("aurora", "極光", "Aurora"),
    ("pulse", "脈動", "Pulse"),
    ("particles", "粒子", "Particles"),
    ("bars", "聲波條", "Bars"),
    ("cover", "模糊封面", "Blurred cover"),
];

type CoverGrabResult = (PathBuf, Option<(Vec<u8>, Vec<Color32>)>);

pub struct MusicBg {
    /// 動畫時間(乘上速度累加,改速度不會跳)
    t: f64,
    last: Option<Instant>,
    /// 音量(0..1,平滑後)、節拍(0..1,打拍時跳到 1 再衰減)、長期平均
    level: f32,
    beat: f32,
    slow: f32,
    /// 最新一次量到的值(由 mpv 非同步回覆)
    raw: f32,
    raw_peak: f32,
    meta_pending: Option<Instant>,
    meta_last: Option<Instant>,
    /// 封面縮圖(32×32 RGBA)與代表色
    cover_px: Option<Vec<u8>>,
    palette: Vec<Color32>,
    /// 已經抓過封面的影片與次數、上次嘗試的時間、背景抓取通道
    grab_for: Option<PathBuf>,
    grab_tries: u32,
    grab_at: Option<Instant>,
    grab_rx: Option<std::sync::mpsc::Receiver<CoverGrabResult>>,
    /// 「模糊封面」用的小貼圖與它的邊長
    tex: Option<(egui::TextureHandle, usize)>,
    /// 即時音訊頻譜分析器(僅「聲波條」模式使用)
    spectrum: Option<crate::spectrum::SpectrumHandle>,
    /// 平滑後的 48 頻段高度(0..1)與峰值頂點(0..1)
    bars: [f32; crate::spectrum::BANDS],
    peaks: [f32; crate::spectrum::BANDS],
    /// 目前是否收到即時頻譜資料
    has_spectrum: bool,
}

impl Default for MusicBg {
    fn default() -> Self {
        Self {
            t: 0.0,
            last: None,
            level: 0.0,
            beat: 0.0,
            slow: 0.0,
            raw: 0.0,
            raw_peak: 0.0,
            meta_pending: None,
            meta_last: None,
            cover_px: None,
            palette: Vec::new(),
            grab_for: None,
            grab_tries: 0,
            grab_at: None,
            grab_rx: None,
            tex: None,
            spectrum: None,
            bars: [0.0; crate::spectrum::BANDS],
            peaks: [0.0; crate::spectrum::BANDS],
            has_spectrum: false,
        }
    }
}

impl MusicBg {
    /// 停用即時頻譜擷取(離開音樂畫面或切換到其他背景效果時呼叫)
    pub fn stop_spectrum(&mut self) {
        self.spectrum = None;
        self.has_spectrum = false;
    }

    /// 換了一首
    pub fn reset_track(&mut self) {
        self.cover_px = None;
        self.palette.clear();
        self.grab_for = None;
        self.grab_tries = 0;
        self.grab_at = None;
        self.grab_rx = None;
        self.tex = None;
    }

    /// af-metadata/viz 的回覆(JSON;None = 讀取失敗)
    pub fn on_meta(&mut self, json: Option<&str>) {
        self.meta_pending = None;
        let Some(v) = json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()) else { return };
        let db = |k: &str| v.get(k).and_then(|x| x.as_str()).and_then(|x| x.trim().parse::<f32>().ok()).filter(|x| x.is_finite()).unwrap_or(-90.0);
        self.raw = db_to_level(db("lavfi.astats.Overall.RMS_level"));
        self.raw_peak = db_to_level(db("lavfi.astats.Overall.Peak_level"));
    }

    /// 測試用
    pub fn debug(&self) -> String {
        format!("level={:.2} beat={:.2} palette={} cover={}", self.level, self.beat, self.palette.len(), self.cover_px.is_some())
    }
}

/// dB → 0..1(-50 dB 以下當作 0)
fn db_to_level(db: f32) -> f32 {
    ((db + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// 0..1 的假亂數(整數雜湊)
fn hash01(i: u32, salt: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    (x & 0xFFFF) as f32 / 65535.0
}

/// 顏色的飽和度 / 亮度調整(HSV)
pub fn adjust(c: Color32, sat: f32, bri: f32) -> Color32 {
    let mut h = egui::ecolor::Hsva::from(c);
    h.s = (h.s * sat).clamp(0.0, 1.0);
    h.v = (h.v * bri).clamp(0.0, 1.0);
    Color32::from(h)
}

fn with_alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// 由一個顏色推出 4 個色相相近的顏色
fn palette_from(base: Color32) -> Vec<Color32> {
    let h = egui::ecolor::Hsva::from(base);
    [(0.0, 1.0, 1.0), (0.08, 0.9, 0.85), (-0.1, 0.8, 0.9), (0.5, 0.6, 0.7)]
        .iter()
        .map(|(dh, ds, dv)| Color32::from(egui::ecolor::Hsva::new((h.h + dh).rem_euclid(1.0), (h.s * ds).clamp(0.35, 1.0), (h.v * dv).clamp(0.45, 1.0), 1.0)))
        .collect()
}

/// RGBA 影像 → 32×32(區塊平均)
pub fn downsample(w: usize, h: usize, rgba: &[u8], n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n * n * 4];
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return out;
    }
    for oy in 0..n {
        for ox in 0..n {
            let (x0, x1) = (ox * w / n, ((ox + 1) * w / n).max(ox * w / n + 1).min(w));
            let (y0, y1) = (oy * h / n, ((oy + 1) * h / n).max(oy * h / n + 1).min(h));
            // 大圖只取樣一部分像素
            let step = ((x1 - x0) * (y1 - y0) / 64).max(1).isqrt().max(1);
            let (mut s, mut cnt) = ([0u64; 3], 0u64);
            for y in (y0..y1).step_by(step) {
                for x in (x0..x1).step_by(step) {
                    let i = (y * w + x) * 4;
                    for k in 0..3 {
                        s[k] += rgba[i + k] as u64;
                    }
                    cnt += 1;
                }
            }
            let o = (oy * n + ox) * 4;
            for k in 0..3 {
                out[o + k] = (s[k] / cnt.max(1)) as u8;
            }
            out[o + 3] = 255;
        }
    }
    out
}

/// 32×32 縮圖 → 4 個代表色:依色相分 12 組,取「飽和度 × 亮度」權重最高的幾組的平均色;
/// 太灰的封面補上亮度不同的灰藍色
pub fn extract_palette(px: &[u8]) -> Vec<Color32> {
    let mut bins = [(0f32, [0f32; 3]); 12];
    let mut gray = (0f32, [0f32; 3]);
    for p in px.as_chunks::<4>().0 {
        let c = Color32::from_rgb(p[0], p[1], p[2]);
        let h = egui::ecolor::Hsva::from(c);
        let w = h.s * h.v;
        let rgb = [p[0] as f32, p[1] as f32, p[2] as f32];
        if h.s < 0.18 || h.v < 0.12 {
            gray.0 += 1.0;
            for k in 0..3 {
                gray.1[k] += rgb[k];
            }
            continue;
        }
        let b = ((h.h * 12.0) as usize).min(11);
        bins[b].0 += w;
        for k in 0..3 {
            bins[b].1[k] += rgb[k] * w;
        }
    }
    let mut order: Vec<usize> = (0..12).filter(|&i| bins[i].0 > 0.5).collect();
    order.sort_by(|a, b| bins[*b].0.partial_cmp(&bins[*a].0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Color32> = order
        .iter()
        .take(4)
        .map(|&i| {
            let (w, s) = bins[i];
            Color32::from_rgb((s[0] / w) as u8, (s[1] / w) as u8, (s[2] / w) as u8)
        })
        .collect();
    if out.is_empty() {
        let n = gray.0.max(1.0);
        let avg = Color32::from_rgb((gray.1[0] / n) as u8, (gray.1[1] / n) as u8, (gray.1[2] / n) as u8);
        let base = if egui::ecolor::Hsva::from(avg).v < 0.2 { Color32::from_rgb(70, 80, 110) } else { avg };
        return palette_from(adjust(base, 1.0, 1.0));
    }
    // 顏色太暗的提亮一點,背景才看得出來
    for c in &mut out {
        let mut h = egui::ecolor::Hsva::from(*c);
        h.v = h.v.max(0.55);
        h.s = h.s.max(0.35);
        *c = Color32::from(h);
    }
    while out.len() < 4 {
        let extra = palette_from(out[0]);
        out.push(extra[out.len()]);
    }
    out
}

/// 放射狀漸層(中心 c、半徑 r):中心顏色 col,邊緣透明
fn radial(mesh: &mut Mesh, c: Pos2, r: f32, col: Color32) {
    radial_seg(mesh, c, r, col, 40);
}

fn radial_seg(mesh: &mut Mesh, c: Pos2, r: f32, col: Color32, seg: usize) {
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex { pos: c, uv: WHITE_UV, color: col });
    let mid = with_alpha(col, col.a() as f32 / 255.0 * 0.45);
    for ring in [(0.55f32, mid), (1.0, Color32::TRANSPARENT)] {
        for i in 0..seg {
            let a = i as f32 / seg as f32 * std::f32::consts::TAU;
            mesh.vertices.push(Vertex { pos: c + Vec2::new(a.cos(), a.sin()) * r * ring.0, uv: WHITE_UV, color: ring.1 });
        }
    }
    let seg_u = seg as u32;
    for i in 0..seg_u {
        let j = (i + 1) % seg_u;
        mesh.add_triangle(base, base + 1 + i, base + 1 + j);
        let (a0, a1, b0, b1) = (base + 1 + i, base + 1 + j, base + 1 + seg_u + i, base + 1 + seg_u + j);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
    }
}

/// 圓環(半徑 r、寬 w)
fn ring(mesh: &mut Mesh, c: Pos2, r: f32, w: f32, col: Color32) {
    const SEG: usize = 64;
    let base = mesh.vertices.len() as u32;
    for i in 0..SEG {
        let a = i as f32 / SEG as f32 * std::f32::consts::TAU;
        let d = Vec2::new(a.cos(), a.sin());
        mesh.vertices.push(Vertex { pos: c + d * (r - w), uv: WHITE_UV, color: Color32::TRANSPARENT });
        mesh.vertices.push(Vertex { pos: c + d * r, uv: WHITE_UV, color: col });
        mesh.vertices.push(Vertex { pos: c + d * (r + w), uv: WHITE_UV, color: Color32::TRANSPARENT });
    }
    for i in 0..SEG as u32 {
        let j = (i + 1) % SEG as u32;
        for k in 0..2 {
            let (a0, a1, b0, b1) = (base + i * 3 + k, base + j * 3 + k, base + i * 3 + k + 1, base + j * 3 + k + 1);
            mesh.add_triangle(a0, b0, b1);
            mesh.add_triangle(a0, b1, a1);
        }
    }
}

impl App {
    /// 畫背景。回傳 true = 需要動畫(呼叫端安排重繪)
    ///
    /// `cover`:封面畫在哪裡、在影片貼圖中的哪一塊。`moving`:全螢幕轉場中,影片貼圖沒有另外畫,封面一定要由這裡畫
    pub(crate) fn music_bg(&mut self, ui: &egui::Ui, rect: Rect, cover: Option<(Rect, Rect)>, moving: bool) -> bool {
        let effect = self.settings.mbg_effect.clone();
        let p = ui.painter_at(rect);
        if effect == "off" {
            self.audio.bg.stop_spectrum();
            if cover.is_none() {
                p.rect_filled(rect, 0.0, Color32::from_rgb(14, 15, 19));
            } else if moving {
                p.rect_filled(rect, 0.0, Color32::BLACK);
                self.paint_cover(&p, cover);
            }
            return false;
        }
        let now = Instant::now();
        let dt = self.audio.bg.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0).min(0.1);
        self.audio.bg.last = Some(now);
        let playing = !self.st.paused;
        if playing {
            self.audio.bg.t += (dt * self.settings.mbg_speed) as f64;
        }
        self.music_bg_levels(dt, playing);
        if effect == "bars" {
            self.music_bg_spectrum(dt, playing);
        } else {
            self.audio.bg.stop_spectrum();
        }
        if cover.is_some() {
            self.music_bg_grab();
        }
        self.music_bg_palette(cover.is_some());
        let s = &self.settings;
        let (sat, bri) = (s.mbg_saturation, 0.25 + s.mbg_brightness * 0.95);
        let mut pal = [Color32::BLACK; 4];
        for (i, slot) in pal.iter_mut().enumerate() {
            if let Some(c) = self.audio.bg.palette.get(i) {
                *slot = adjust(*c, sat, bri);
            }
        }
        let bg = &self.audio.bg;
        let (t, lv, beat) = (bg.t as f32, bg.level, bg.beat);
        let blur = s.mbg_blur;
        // 底色:第一個顏色的很暗版本
        p.rect_filled(rect, 0.0, adjust(pal[0], 0.8, 0.12));
        let mut mesh = Mesh::default();
        let (w, h) = (rect.width(), rect.height());
        let big = w.max(h);
        let center = cover.map(|(c, _)| c.center()).unwrap_or(rect.center());
        match effect.as_str() {
            "pulse" => {
                radial(&mut mesh, center, big * (0.45 + 0.15 * lv + 0.1 * beat), with_alpha(pal[0], 0.55 + 0.3 * beat));
                for k in 0..5 {
                    let ph = ((t * 0.25 + k as f32 / 5.0) % 1.0).abs();
                    let r = big * (0.12 + ph * 0.75);
                    let a = (1.0 - ph) * (0.35 + 0.5 * lv);
                    ring(&mut mesh, center, r, 6.0 + 40.0 * blur + 20.0 * beat, with_alpha(pal[(k + 1) % pal.len()], a));
                }
            }
            "particles" => {
                radial(&mut mesh, Pos2::new(rect.min.x + w * 0.3, rect.min.y + h * 0.4), big * 0.6, with_alpha(pal[0], 0.35));
                radial(&mut mesh, Pos2::new(rect.min.x + w * 0.75, rect.min.y + h * 0.7), big * 0.5, with_alpha(pal[1], 0.3));
                for i in 0..110u32 {
                    let (x0, sp, sz, ph) = (hash01(i, 1), 0.02 + 0.06 * hash01(i, 2), hash01(i, 3), hash01(i, 4));
                    let y = 1.0 - ((ph + t * sp) % 1.0);
                    let x = (x0 + 0.03 * (t * 0.5 + ph * 6.0).sin()).rem_euclid(1.0);
                    let r = (1.5 + 3.5 * sz) * (1.0 + 1.2 * lv + 0.8 * beat) * (1.0 + 2.5 * blur);
                    let fade = (y * 4.0).min(1.0) * ((1.0 - y) * 4.0).min(1.0);
                    radial_seg(&mut mesh, Pos2::new(rect.min.x + x * w, rect.min.y + y * h), r * 2.2, with_alpha(pal[i as usize % pal.len()], 0.25 + 0.6 * fade), 10);
                }
            }
            "bars" => {
                let n = crate::spectrum::BANDS;
                let bass: f32 = if bg.has_spectrum {
                    bg.bars[..8].iter().sum::<f32>() / 8.0
                } else {
                    lv
                };
                radial(&mut mesh, center, big * (0.50 + 0.12 * bass), with_alpha(pal[0], 0.30 + 0.30 * bass));
                let bw = w / n as f32;
                for i in 0..n {
                    let fi = i as f32;
                    let amp = if bg.has_spectrum {
                        bg.bars[i]
                    } else {
                        let wave = 0.5 + 0.5 * (fi * 0.55 + t * 3.1).sin() * (fi * 0.23 - t * 1.7).cos();
                        let jitter = hash01(i as u32, (t * 8.0) as u32) * 0.25;
                        ((0.12 + 0.55 * lv + 0.2 * beat) * (wave * 0.8 + jitter)).clamp(0.0, 1.0)
                    };
                    let hgt = h * (0.025 + 0.68 * amp);
                    let x = rect.min.x + fi * bw;
                    let col = pal[i * pal.len() / n];
                    let r = Rect::from_min_max(Pos2::new(x + bw * 0.16, rect.max.y - hgt), Pos2::new(x + bw * 0.84, rect.max.y));
                    // 底部較亮、頂端柔和漸層的頻譜長條
                    let base = mesh.vertices.len() as u32;
                    let (top, bot) = (with_alpha(col, 0.28 + 0.35 * amp + 0.15 * blur), with_alpha(col, 0.82));
                    for (pos, c) in [(r.left_top(), top), (r.right_top(), top), (r.right_bottom(), bot), (r.left_bottom(), bot)] {
                        mesh.vertices.push(Vertex { pos, uv: WHITE_UV, color: c });
                    }
                    mesh.add_triangle(base, base + 1, base + 2);
                    mesh.add_triangle(base, base + 2, base + 3);
                    // 頻譜峰值頂點(微幅滯留再緩慢落下)
                    if bg.has_spectrum && bg.peaks[i] > 0.02 {
                        let py = rect.max.y - h * (0.025 + 0.68 * bg.peaks[i]);
                        let cap_h = (h * 0.008).clamp(2.0, 4.0);
                        let cap = Rect::from_min_max(Pos2::new(r.min.x, (py - cap_h).max(rect.min.y)), Pos2::new(r.max.x, py));
                        let cap_col = with_alpha(col, 0.85);
                        let cb = mesh.vertices.len() as u32;
                        for pos in [cap.left_top(), cap.right_top(), cap.right_bottom(), cap.left_bottom()] {
                            mesh.vertices.push(Vertex { pos, uv: WHITE_UV, color: cap_col });
                        }
                        mesh.add_triangle(cb, cb + 1, cb + 2);
                        mesh.add_triangle(cb, cb + 2, cb + 3);
                    }
                }
            }
            "cover" if self.audio.bg.cover_px.is_some() => {
                let size = (24.0 - blur * 20.0).round().clamp(3.0, 24.0) as usize;
                if self.audio.bg.tex.as_ref().is_none_or(|(_, s)| *s != size) {
                    let px = self.audio.bg.cover_px.clone().unwrap_or_default();
                    let small = downsample(32, 32, &px, size);
                    let img = egui::ColorImage::from_rgba_unmultiplied([size, size], &small);
                    let tex = ui.ctx().load_texture("music_bg_cover", img, egui::TextureOptions::LINEAR);
                    self.audio.bg.tex = Some((tex, size));
                }
                if let Some((tex, _)) = &self.audio.bg.tex {
                    // 填滿畫面(裁切),慢慢放大縮小與平移
                    let z = 1.15 + 0.08 * (t * 0.15).sin() + 0.04 * beat;
                    let side = big * z;
                    let off = Vec2::new((t * 0.11).sin(), (t * 0.07).cos()) * big * 0.04;
                    let r = Rect::from_center_size(rect.center() + off, Vec2::splat(side));
                    let tint = Color32::from_gray((255.0 * (bri * 0.85).min(1.0)) as u8);
                    p.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
                    let sat_fix = (1.0 - sat).max(0.0);
                    if sat_fix > 0.0 {
                        // 降低飽和度:疊一層半透明的灰
                        p.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(60, 60, 60, (sat_fix * 150.0) as u8));
                    }
                }
                radial(&mut mesh, center, big * 0.6, with_alpha(pal[0], 0.15 + 0.25 * beat));
            }
            // 極光(也是沒有封面時「模糊封面」的替代)
            _ => {
                for k in 0..5 {
                    let fk = k as f32;
                    let x = 0.5 + 0.38 * (t * (0.13 + 0.04 * fk) + fk * 1.7).sin();
                    let y = 0.5 + 0.32 * (t * (0.09 + 0.03 * fk) + fk * 2.3).cos();
                    let r = big * (0.35 + 0.25 * blur + 0.08 * (t * 0.2 + fk).sin() + 0.1 * lv);
                    radial(&mut mesh, Pos2::new(rect.min.x + x * w, rect.min.y + y * h), r, with_alpha(pal[k % pal.len()], 0.45 + 0.3 * lv + 0.15 * beat));
                }
            }
        }
        p.add(Shape::mesh(mesh));
        // 文字要看得清楚:整體再壓暗一點
        p.rect_filled(rect, 0.0, Color32::from_black_alpha((90.0 * (1.0 - s.mbg_brightness * 0.6)) as u8));
        // 封面(mpv 畫在影片貼圖裡)重畫在背景上面
        self.paint_cover(&p, cover);
        playing
    }

    fn paint_cover(&self, p: &egui::Painter, cover: Option<(Rect, Rect)>) {
        if let (Some((c, uv)), Some(id)) = (cover, self.tex_id) {
            p.image(id, c, uv, Color32::WHITE);
        }
    }

    /// 音量:每 50 ms 非同步讀一次 af-metadata/viz;平滑成 level 與 beat
    fn music_bg_levels(&mut self, dt: f32, playing: bool) {
        let want = wants_meter(&self.settings) && playing && self.st.loaded;
        let bg = &mut self.audio.bg;
        if want {
            let stale = bg.meta_pending.is_some_and(|t| t.elapsed() > Duration::from_millis(500));
            if (bg.meta_pending.is_none() || stale) && bg.meta_last.is_none_or(|t| t.elapsed() >= Duration::from_millis(50)) {
                bg.meta_pending = Some(Instant::now());
                bg.meta_last = Some(Instant::now());
                self.mpv.get_string_async("af-metadata/viz", features::VIZ_UD);
            }
        } else {
            bg.raw = 0.0;
            bg.raw_peak = 0.0;
        }
        let bg = &mut self.audio.bg;
        let target = if want { bg.raw * 0.7 + bg.raw_peak * 0.3 } else { 0.0 };
        // 上升快、下降慢
        let k = if target > bg.level { 1.0 - (-dt * 18.0).exp() } else { 1.0 - (-dt * 4.0).exp() };
        bg.level += (target - bg.level) * k;
        bg.slow += (bg.level - bg.slow) * (1.0 - (-dt * 0.8).exp());
        if want && bg.level > bg.slow * 1.25 + 0.04 && bg.beat < 0.3 {
            bg.beat = 1.0;
        }
        bg.beat = (bg.beat - dt * 3.0).max(0.0);
    }

    /// 讀取即時 48 頻段 FFT 頻譜並做平滑與峰值衰減
    fn music_bg_spectrum(&mut self, dt: f32, playing: bool) {
        let want = playing && self.st.loaded;
        let bg = &mut self.audio.bg;
        if want && bg.spectrum.is_none() {
            bg.spectrum = Some(crate::spectrum::SpectrumHandle::start());
        }
        let mut raw = [0.0f32; crate::spectrum::BANDS];
        let live = if want {
            bg.spectrum.as_ref().is_some_and(|h| h.read(&mut raw))
        } else {
            false
        };
        if live {
            bg.has_spectrum = true;
        }
        // 相鄰頻段輕微平滑(保留頻譜細節同時減少孤立尖刺)
        let n = crate::spectrum::BANDS;
        let atk = 1.0 - (-dt * 26.0).exp();
        let dec = 1.0 - (-dt * 8.0).exp();
        for i in 0..n {
            let target = if live {
                let prev = raw[i.saturating_sub(1)];
                let next = raw[(i + 1).min(n - 1)];
                (prev * 0.15 + raw[i] * 0.70 + next * 0.15).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let k = if target > bg.bars[i] { atk } else { dec };
            bg.bars[i] += (target - bg.bars[i]) * k;
            if bg.bars[i] >= bg.peaks[i] {
                bg.peaks[i] = bg.bars[i];
            } else {
                bg.peaks[i] = (bg.peaks[i] - dt * 0.42).max(bg.bars[i]);
            }
        }
    }

    /// 有封面:每首在背景抓一次(最多試 3 次,間隔 1 秒,不阻塞 UI 執行緒)
    fn music_bg_grab(&mut self) {
        let need_cover = self.settings.mbg_color == "cover" || self.settings.mbg_effect == "cover";
        if !need_cover || !self.st.loaded {
            return;
        }
        let bg = &mut self.audio.bg;
        if let Some(rx) = &bg.grab_rx {
            if let Ok((for_path, res)) = rx.try_recv() {
                bg.grab_rx = None;
                if bg.grab_for.as_ref() == Some(&for_path) {
                    if let Some((px, pal)) = res {
                        bg.palette = pal;
                        bg.cover_px = Some(px);
                        bg.tex = None;
                        dbg_t(&format!("music bg: cover palette {:?}", bg.palette));
                    }
                }
            }
        }
        if bg.grab_for != self.cur_path {
            bg.reset_track();
            bg.grab_for = self.cur_path.clone();
        }
        if bg.cover_px.is_some() || bg.grab_rx.is_some() || bg.grab_tries >= 3 || bg.grab_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1000)) {
            return;
        }
        let Some(for_path) = self.cur_path.clone() else { return };
        bg.grab_tries += 1;
        bg.grab_at = Some(Instant::now());
        let (tx, rx) = std::sync::mpsc::channel();
        let mpv = self.mpv.clone();
        let wake = self.wake.clone();
        if std::thread::Builder::new()
            .name("mbg-cover".into())
            .spawn(move || {
                let res = match mpv.screenshot_raw() {
                    Ok((w, h, rgba)) => {
                        let px = downsample(w, h, &rgba, 32);
                        let pal = extract_palette(&px);
                        Some((px, pal))
                    }
                    Err(e) => {
                        dbg_t(&format!("music bg: cover grab failed: {e}"));
                        None
                    }
                };
                let _ = tx.send((for_path, res));
                wake();
            })
            .is_ok()
        {
            self.audio.bg.grab_rx = Some(rx);
        }
    }

    fn music_bg_palette(&mut self, has_cover: bool) {
        let bg = &mut self.audio.bg;
        let from_cover = self.settings.mbg_color == "cover" && has_cover && bg.cover_px.is_some();
        if from_cover {
            if bg.palette.is_empty() {
                bg.palette = extract_palette(bg.cover_px.as_deref().unwrap_or_default());
            }
            return;
        }
        let base = match self.settings.mbg_color.as_str() {
            "custom" => {
                let [r, g, b] = self.settings.mbg_custom;
                Color32::from_rgb(r, g, b)
            }
            _ => {
                let [r, g, b] = self.settings.lyr_color;
                Color32::from_rgb(r, g, b)
            }
        };
        let want = palette_from(base);
        if bg.palette != want {
            bg.palette = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_hash() {
        assert_eq!(db_to_level(-90.0), 0.0);
        assert_eq!(db_to_level(0.0), 1.0);
        assert!((db_to_level(-25.0) - 0.5).abs() < 1e-6);
        let mut bg = MusicBg::default();
        bg.on_meta(Some(r#"{"lavfi.astats.Overall.RMS_level":"-20.0","lavfi.astats.Overall.Peak_level":"-3.5"}"#));
        assert!((bg.raw - 0.6).abs() < 1e-6 && bg.raw_peak > 0.9);
        bg.on_meta(Some(r#"{"lavfi.astats.Overall.RMS_level":"-inf"}"#));
        assert_eq!(bg.raw, 0.0);
        for i in 0..100 {
            let v = hash01(i, 7);
            assert!((0.0..=1.0).contains(&v));
        }
        assert_ne!(hash01(1, 1), hash01(2, 1));
    }

    #[test]
    fn palette_from_cover() {
        // 左半紅、右半藍的 64×32 影像
        let (w, h) = (64, 32);
        let mut img = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let c = if x < w / 2 { [220, 30, 30] } else { [30, 40, 200] };
                img[i..i + 3].copy_from_slice(&c);
                img[i + 3] = 255;
            }
        }
        let px = downsample(w, h, &img, 32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(&px[0..3], &[220, 30, 30]);
        let pal = extract_palette(&px);
        assert_eq!(pal.len(), 4);
        assert!(pal.iter().any(|c| c.r() > 150 && c.b() < 100), "{pal:?}");
        assert!(pal.iter().any(|c| c.b() > 150 && c.r() < 100), "{pal:?}");
        // 全黑:補上灰藍色
        let black = vec![0u8; 32 * 32 * 4];
        assert_eq!(extract_palette(&black).len(), 4);
        // 調整
        assert_eq!(adjust(Color32::from_rgb(200, 100, 50), 0.0, 1.0).r(), adjust(Color32::from_rgb(200, 100, 50), 0.0, 1.0).g());
    }
}
