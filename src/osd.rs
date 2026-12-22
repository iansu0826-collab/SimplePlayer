//! 畫面上的操作提示(OSD)(`docs/plan-v2.0.md` W1):
//! - 跳轉:畫面左 / 右側,連續同方向時累加秒數
//! - 播放 / 暫停:中央閃一下圖示
//! - 音量、速度:上方中央,圖示 + 橫條 / 數值
//! - 其他文字訊息在右上角,章節名稱在左上角
//!
//! 迷你模式或很小的視窗只在右上角顯示一則簡短文字。

use super::*;
use crate::theme::Theme;
use crate::ui_kit::{paint_icon, Icon};
use eframe::egui::{CornerRadius, Galley, Painter};

/// 各種提示停留的秒數(不含淡出)
const HOLD_TEXT: f32 = 1.4;
const HOLD_CHAPTER: f32 = 2.5;
const HOLD_SEEK: f32 = 0.8;
const HOLD_LEVEL: f32 = 1.2;
const HOLD_FLASH: f32 = 0.35;

/// 一則提示的時間:第一次出現(淡入)與最後一次更新(停留、淡出)
#[derive(Clone, Copy)]
struct Shown {
    since: Instant,
    last: Instant,
}

impl Shown {
    fn new() -> Self {
        let now = Instant::now();
        Self { since: now, last: now }
    }

    /// 還沒消失時再次觸發:延長停留,不重新淡入
    fn again(prev: Option<Shown>) -> Self {
        let now = Instant::now();
        Self { since: prev.map_or(now, |p| p.since), last: now }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Level {
    Volume(f64),
    Muted,
    Speed(f64),
}

#[derive(Default)]
pub struct OsdFx {
    seek: Option<(f64, Shown)>,
    /// true = 開始播放
    flash: Option<(bool, Shown)>,
    level: Option<(Level, Shown)>,
    /// 文字訊息 / 章節名稱從什麼時候開始連續顯示(中途換內容不重新淡入)
    text_since: Option<Instant>,
    chap_since: Option<Instant>,
}

/// 淡入 / 停留 / 淡出:回傳 (不透明度, 幾秒後要再畫一次;0 = 正在變化,下一格就要);`None` = 已結束。
/// `age` = 出現多久、`idle` = 最後一次更新到現在多久
fn fade(age: f32, idle: f32, hold: f32, fade_in: f32, fade_out: f32) -> Option<(f32, f32)> {
    if idle >= hold + fade_out {
        return None;
    }
    let a_in = if fade_in > 0.0 { (age / fade_in).min(1.0) } else { 1.0 };
    let a_out = if idle > hold { 1.0 - (idle - hold) / fade_out } else { 1.0 };
    let moving = a_in < 1.0 || idle >= hold;
    Some((a_in.min(a_out).clamp(0.0, 1.0), if moving { 0.0 } else { hold - idle }))
}

/// 套用動畫設定並排定下一次重繪
fn fade_now(ctx: &egui::Context, s: Shown, hold: f32) -> Option<f32> {
    use crate::motion::{secs, FAST, NORMAL};
    let (a, wake) = fade(s.since.elapsed().as_secs_f32(), s.last.elapsed().as_secs_f32(), hold, secs(FAST), secs(NORMAL))?;
    if wake > 0.0 {
        ctx.request_repaint_after(Duration::from_secs_f32(wake));
    } else {
        ctx.request_repaint();
    }
    Some(a)
}

/// 連續按同方向就累加,換方向重新算
fn accumulate(prev: Option<f64>, secs: f64) -> f64 {
    match prev {
        Some(p) if (p > 0.0) == (secs > 0.0) => p + secs,
        _ => secs,
    }
}

/// `+15`、`−5`、`+0.5`
fn signed_secs(v: f64) -> String {
    let n = (v.abs() * 10.0).round() / 10.0;
    format!("{}{n}", if v < 0.0 { "−" } else { "+" })
}

/// 和已經放好的提示重疊時往下移
fn place_below(mut r: Rect, taken: &[Rect], gap: f32) -> Rect {
    while let Some(t) = taken.iter().find(|t| r.top() < t.bottom() + gap && r.bottom() + gap > t.top() && r.left() < t.right() + gap && r.right() + gap > t.left()) {
        r = r.translate(Vec2::new(0.0, t.bottom() + gap - r.top()));
    }
    r
}

fn level_text(l: Level) -> String {
    match l {
        Level::Volume(v) => format!("{}%", v.round() as i32),
        Level::Muted => t!("靜音", "Muted").into(),
        Level::Speed(s) => format!("{s:.2}x"),
    }
}

impl App {
    pub(crate) fn osd_seek(&mut self, secs: f64) {
        let prev = self.osd_fx.seek.filter(|(_, s)| s.last.elapsed().as_secs_f32() < HOLD_SEEK);
        let total = accumulate(prev.map(|p| p.0), secs);
        dbg_t(&format!("osd: seek {}", signed_secs(total)));
        // 換方向 = 換到另一側,重新淡入
        let same = prev.filter(|p| (p.0 > 0.0) == (total > 0.0)).map(|p| p.1);
        self.osd_fx.seek = Some((total, Shown::again(same)));
    }

    pub(crate) fn osd_flash(&mut self, playing: bool) {
        dbg_t(if playing { "osd: play" } else { "osd: pause" });
        self.osd_fx.flash = Some((playing, Shown::new()));
    }

    /// 顯示目前的音量 / 靜音
    pub(crate) fn osd_volume(&mut self) {
        self.osd_level(if self.st.mute { Level::Muted } else { Level::Volume(self.st.volume) });
    }

    pub(crate) fn osd_speed(&mut self) {
        self.osd_level(Level::Speed(self.st.speed));
    }

    fn osd_level(&mut self, l: Level) {
        dbg_t(&format!("osd: {l:?}"));
        self.osd_fx.level = Some((l, Shown::again(self.osd_fx.level.map(|p| p.1))));
    }

    pub(crate) fn paint_osd(&mut self, ctx: &egui::Context, area: Rect) {
        let compact = self.is_mini() || area.width() < 360.0 || area.height() < 200.0;
        // 小視窗的播放 / 暫停是文字,要留得久一點才讀得到
        let flash_hold = if compact { HOLD_SEEK } else { HOLD_FLASH };
        // 已經結束的先清掉;沒有任何提示時不做事
        let over = |t: Instant, hold: f32| t.elapsed().as_secs_f32() >= hold + crate::motion::secs(crate::motion::NORMAL);
        if self.osd.as_ref().is_some_and(|o| over(o.1, HOLD_TEXT)) {
            self.osd = None;
        }
        if self.chap_osd.as_ref().is_some_and(|o| over(o.1, HOLD_CHAPTER)) {
            self.chap_osd = None;
        }
        let fx = &mut self.osd_fx;
        fx.seek = fx.seek.filter(|s| !over(s.1.last, HOLD_SEEK));
        fx.flash = fx.flash.filter(|s| !over(s.1.last, flash_hold));
        fx.level = fx.level.filter(|s| !over(s.1.last, HOLD_LEVEL));
        fx.text_since = self.osd.as_ref().map(|o| fx.text_since.unwrap_or(o.1));
        fx.chap_since = self.chap_osd.as_ref().map(|o| fx.chap_since.unwrap_or(o.1));
        let text = self.osd.as_ref().zip(self.osd_fx.text_since).map(|((t, last), since)| (t.clone(), Shown { since, last: *last }));
        let chap = self.chap_osd.as_ref().zip(self.osd_fx.chap_since).map(|((t, last), since)| (t.clone(), Shown { since, last: *last }));
        let OsdFx { seek, flash, level, .. } = self.osd_fx;
        if text.is_none() && chap.is_none() && seek.is_none() && flash.is_none() && level.is_none() {
            return;
        }

        let th = crate::theme::theme(ctx);
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("osd"))).with_clip_rect(area);
        let margin = 16.0;
        let wrap = (area.width() - margin * 2.0 - 24.0 * th.scale).max(60.0);

        // 有頂部資訊列時排在它下面(高度依樣式與按鈕大小而不同)
        let info = ctx.memory(|m| m.area_rect(Id::unique(crate::controls::TOP_INFO_ID))).filter(|_| self.settings.appearance.top_bar && self.st.loaded && !self.is_mini());
        let top = info.map_or(area.top() + 14.0 * th.scale, |r| r.bottom() + 6.0);

        if compact {
            // 空間不夠分開顯示:只留最新的一則
            let all = [
                chap.map(|(t, s)| (t, s, HOLD_CHAPTER)),
                text.map(|(t, s)| (t, s, HOLD_TEXT)),
                seek.map(|(v, s)| (tf!("{} 秒", "{} s", signed_secs(v)), s, HOLD_SEEK)),
                flash.map(|(on, s)| ((if on { t!("播放", "Play") } else { t!("暫停", "Pause") }).to_string(), s, flash_hold)),
                level.map(|(l, s)| (level_text(l), s, HOLD_LEVEL)),
            ];
            let Some((t, s, hold)) = all.into_iter().flatten().max_by_key(|x| x.1.last) else { return };
            if let Some(a) = fade_now(ctx, s, hold) {
                let g = painter.layout(t, FontId::proportional(th.type_scale[2]), th.palette.overlay_text, wrap);
                let pill = Pill { icon: None, galley: g, text_w: 0.0, bar: None };
                let size = pill.size(&th);
                pill.paint(&painter, &th, Rect::from_min_size(Pos2::new(area.right() - 10.0 - size.x, top), size), a);
            }
            return;
        }

        let mut taken: Vec<Rect> = Vec::new();
        let font = |i: usize| FontId::proportional(th.type_scale[i]);
        let col = th.palette.overlay_text;

        // 上方中央:音量 / 速度
        if let Some((l, a)) = level.and_then(|(l, s)| fade_now(ctx, s, HOLD_LEVEL).map(|a| (l, a))) {
            let (icon, bar) = match l {
                Level::Muted => (Icon::VolumeOff, Some(0.0)),
                Level::Volume(v) if v <= 0.5 => (Icon::VolumeOff, Some(0.0)),
                Level::Volume(v) => (if v < 45.0 { Icon::Volume1 } else { Icon::Volume2 }, Some((v / 100.0) as f32)),
                Level::Speed(_) => (Icon::Speed, None),
            };
            let g = painter.layout_no_wrap(level_text(l), font(3), col);
            // 數字位數改變時橫條不左右跳動
            let text_w = if bar.is_some() { painter.layout_no_wrap("100%".into(), font(3), col).size().x } else { 0.0 };
            let pill = Pill { icon: Some(PillIcon::Icon(icon)), galley: g, text_w, bar };
            let size = pill.size(&th);
            let r = Rect::from_min_size(Pos2::new(area.center().x - size.x / 2.0, top), size);
            pill.paint(&painter, &th, r, a);
            taken.push(r);
        }

        // 左上:章節名稱;右上:一般訊息
        for (msg, hold, size_i, right) in [(chap, HOLD_CHAPTER, 4, false), (text, HOLD_TEXT, 3, true)] {
            let Some((t, s)) = msg else { continue };
            let Some(a) = fade_now(ctx, s, hold) else { continue };
            let pill = Pill { icon: None, galley: painter.layout(t, font(size_i), col, wrap), text_w: 0.0, bar: None };
            let size = pill.size(&th);
            let x = if right { area.right() - margin - size.x } else { area.left() + margin };
            let r = place_below(Rect::from_min_size(Pos2::new(x, top), size), &taken, 8.0);
            pill.paint(&painter, &th, r, a);
            taken.push(r);
        }

        // 左 / 右側:跳轉
        if let Some((v, a)) = seek.and_then(|(v, s)| fade_now(ctx, s, HOLD_SEEK).map(|a| (v, a))) {
            let g = painter.layout_no_wrap(tf!("{} 秒", "{} s", signed_secs(v)), font(3), col);
            let pill = Pill { icon: Some(PillIcon::Seek(v > 0.0)), galley: g, text_w: 0.0, bar: None };
            let size = pill.size(&th);
            let off = (area.width() * 0.16).max(margin + size.x / 2.0);
            let x = if v > 0.0 { area.right() - off } else { area.left() + off };
            pill.paint(&painter, &th, Rect::from_center_size(Pos2::new(x, area.center().y), size), a);
        }

        // 中央:播放 / 暫停
        if let Some((on, a)) = flash.and_then(|(on, s)| fade_now(ctx, s, HOLD_FLASH).map(|a| (on, a))) {
            let mut p = painter.clone();
            p.set_opacity(a);
            let r = 36.0 * th.scale * (0.9 + 0.1 * a);
            p.circle_filled(area.center(), r, th.palette.overlay_scrim);
            p.circle_stroke(area.center(), r, Stroke::new(1.0, Color32::from_white_alpha(36)));
            paint_icon(&p, Rect::from_center_size(area.center(), Vec2::splat(r)), if on { Icon::Play } else { Icon::Pause }, col);
        }
    }
}

enum PillIcon {
    Icon(Icon),
    /// 跳轉方向(true = 往後)
    Seek(bool),
}

/// 圓角底的一則提示:圖示、橫條、文字都是選用的
struct Pill {
    icon: Option<PillIcon>,
    galley: Arc<Galley>,
    /// 文字欄的最小寬度
    text_w: f32,
    /// 橫條的比例(0..=1)
    bar: Option<f32>,
}

impl Pill {
    const GAP: f32 = 8.0;
    const ICON: f32 = 22.0;
    const BAR_W: f32 = 120.0;

    fn size(&self, th: &Theme) -> Vec2 {
        let g = self.galley.size();
        let icon = if self.icon.is_some() { (Self::ICON + Self::GAP) * th.scale } else { 0.0 };
        let bar = if self.bar.is_some() { (Self::BAR_W + Self::GAP) * th.scale } else { 0.0 };
        Vec2::new(icon + bar + g.x.max(self.text_w), g.y) + Vec2::new(12.0, 6.0) * 2.0 * th.scale
    }

    fn paint(&self, painter: &Painter, th: &Theme, r: Rect, alpha: f32) {
        let pal = th.palette;
        let mut p = painter.clone();
        p.set_opacity(alpha);
        p.rect_filled(r, CornerRadius::same(th.radius.md), pal.overlay_scrim);
        p.rect_stroke(r, CornerRadius::same(th.radius.md), Stroke::new(1.0, Color32::from_white_alpha(36)), egui::StrokeKind::Inside);
        let mut x = r.left() + 12.0 * th.scale;
        let cy = r.center().y;
        if let Some(icon) = &self.icon {
            let ir = Rect::from_center_size(Pos2::new(x + Self::ICON * th.scale / 2.0, cy), Vec2::splat(Self::ICON * th.scale));
            match icon {
                PillIcon::Icon(i) => paint_icon(&p, ir, *i, pal.overlay_text),
                PillIcon::Seek(fwd) => {
                    let (h, w) = (ir.height() * 0.28, ir.width() * 0.42 * if *fwd { 1.0 } else { -1.0 });
                    for start in [-w, 0.0] {
                        let x0 = ir.center().x + start;
                        p.add(egui::Shape::convex_polygon(vec![Pos2::new(x0, cy - h), Pos2::new(x0 + w, cy), Pos2::new(x0, cy + h)], pal.overlay_text, Stroke::NONE));
                    }
                }
            }
            x += (Self::ICON + Self::GAP) * th.scale;
        }
        if let Some(v) = self.bar {
            let h = 5.0 * th.scale;
            let track = Rect::from_min_size(Pos2::new(x, cy - h / 2.0), Vec2::new(Self::BAR_W * th.scale, h));
            p.rect_filled(track, h / 2.0, Color32::from_white_alpha(56));
            p.rect_filled(Rect::from_min_size(track.min, Vec2::new(track.width() * v.clamp(0.0, 1.0), h)), h / 2.0, pal.accent);
            x += (Self::BAR_W + Self::GAP) * th.scale;
        }
        p.galley(Pos2::new(x, cy - self.galley.size().y / 2.0), self.galley.clone(), pal.overlay_text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_seconds_accumulate_per_direction() {
        let a = accumulate(None, -5.0);
        let b = accumulate(Some(a), -5.0);
        assert_eq!(accumulate(Some(b), -5.0), -15.0);
        assert_eq!(accumulate(Some(-15.0), 10.0), 10.0);
        assert_eq!(accumulate(Some(10.0), 5.0), 15.0);
        assert_eq!(signed_secs(-15.0), "−15");
        assert_eq!(signed_secs(5.0), "+5");
        assert_eq!(signed_secs(0.1 + 0.2), "+0.3");
    }

    #[test]
    fn fades_in_holds_and_ends() {
        let f = |age, idle| fade(age, idle, 1.0, 0.1, 0.2);
        assert_eq!(f(0.05, 0.05), Some((0.5, 0.0)));
        // 停留時不必每格重繪,只要在開始淡出時醒來
        let (a, wake) = f(0.4, 0.4).unwrap();
        assert!(a == 1.0 && (wake - 0.6).abs() < 1e-5);
        let (a, wake) = f(1.1, 1.1).unwrap();
        assert!((a - 0.5).abs() < 1e-4 && wake == 0.0);
        assert_eq!(f(1.2, 1.2), None);
        // 再次觸發(idle 歸零、age 繼續):維持全亮,不重新淡入
        assert_eq!(f(3.0, 0.0).unwrap().0, 1.0);
        // 動畫關閉:立即出現、時間到立即消失
        assert_eq!(fade(0.0, 0.0, 1.0, 0.0, 0.0).unwrap().0, 1.0);
        assert_eq!(fade(1.0, 1.0, 1.0, 0.0, 0.0), None);
    }

    #[test]
    fn messages_never_overlap() {
        let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
        let level = r(130.0, 50.0, 220.0, 36.0);
        // 不重疊的留在原位
        assert_eq!(place_below(r(400.0, 50.0, 70.0, 36.0), &[level], 8.0).top(), 50.0);
        // 重疊的往下移,連續兩個也不會疊在一起
        let a = place_below(r(16.0, 50.0, 300.0, 40.0), &[level], 8.0);
        assert_eq!(a.top(), 94.0);
        let b = place_below(r(200.0, 50.0, 260.0, 36.0), &[level, a], 8.0);
        assert_eq!(b.top(), 142.0);
    }
}
