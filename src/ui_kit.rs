//! 共用介面元件庫與 24×24 手繪向量圖示系統(對應 `docs/design-system.md` §4–§5)。
//!
//! - 不引入額外圖片或 SVG 套件,所有圖示以 24 格正規化座標繪製,任意縮放倍率皆清晰。
//! - 所有圖示按鈕同時提供快捷鍵 Tooltip 與 `accesskit` 無障礙文字標籤(`WidgetInfo::labeled`),
//!   並在鍵盤 Tab 聚焦時繪製醒目的 `2px focus` 外框。

use crate::theme::{self, Theme};
use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Layout, Margin, Order, Painter, Pos2, Rect,
    Response, RichText, Role, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo,
};
use eframe::egui::containers::menu::{MenuState, SubMenu};
use eframe::egui::text::{LayoutJob, TextWrapping};
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Rewind5,
    Forward5,
    Volume0,
    Volume1,
    Volume2,
    VolumeOn,
    VolumeOff,
    Fullscreen,
    ExitFullscreen,
    List,
    ListThumbs,
    Settings,
    Appearance,
    Keyboard,
    Tools,
    Command,
    NewWindow,
    Cut,
    Copy,
    Mic,
    Subtitles,
    AudioTrack,
    Video,
    Speed,
    Chapters,
    AbLoop,
    RepeatOff,
    RepeatAll,
    RepeatOne,
    PinOff,
    PinPlaying,
    PinAlways,
    Mini,
    Screenshot,
    More,
    Close,
    Search,
    Plus,
    Trash,
    Sort,
    DragHandle,
    Folder,
    Link,
    History,
    Bookmark,
    Lyrics,
    WatchTogether,
    Remote,
    Sleep,
    Info,
    Warning,
    Error,
    Check,
    Undo,
    SourceLocal,
    SourceYoutube,
}

/// 在 `rect` 中以正規化 `24 × 24` 座標系繪製向量圖示
pub fn paint_icon(p: &Painter, rect: Rect, icon: Icon, col: Color32) {
    let sz = rect.width().min(rect.height()).max(8.0);
    let scale = sz / 24.0;
    let origin = Pos2::new(rect.center().x - sz * 0.5, rect.center().y - sz * 0.5);
    let pt = |x: f32, y: f32| Pos2::new(origin.x + x * scale, origin.y + y * scale);
    let sw = (1.75 * scale).max(1.25);
    let stroke = Stroke::new(sw, col);

    let seg = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.line_segment([pt(x0, y0), pt(x1, y1)], stroke);
    };
    let poly_fill = |pts: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(pts.iter().map(|&(x, y)| pt(x, y)).collect(), col, Stroke::NONE));
    };
    let poly_line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|&(x, y)| pt(x, y)).collect(), stroke));
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, steps: usize| {
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * (i as f32 / steps.max(1) as f32);
                pt(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        p.add(Shape::line(pts, stroke));
    };
    let box_stroke = |x0: f32, y0: f32, x1: f32, y1: f32, rad: f32| {
        p.rect_stroke(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), rad * scale, stroke, StrokeKind::Inside);
    };
    let box_fill = |x0: f32, y0: f32, x1: f32, y1: f32, rad: f32| {
        p.rect_filled(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), rad * scale, col);
    };

    use std::f32::consts::{FRAC_PI_2, PI};
    match icon {
        Icon::Play => poly_fill(&[(6.5, 4.5), (6.5, 19.5), (19.5, 12.0)]),
        Icon::Pause => {
            box_fill(5.5, 4.5, 9.8, 19.5, 1.2);
            box_fill(14.2, 4.5, 18.5, 19.5, 1.2);
        }
        Icon::Prev => {
            box_fill(4.5, 5.0, 6.8, 19.0, 0.8);
            poly_fill(&[(19.0, 5.0), (19.0, 19.0), (8.2, 12.0)]);
        }
        Icon::Next => {
            box_fill(17.2, 5.0, 19.5, 19.0, 0.8);
            poly_fill(&[(5.0, 5.0), (5.0, 19.0), (15.8, 12.0)]);
        }
        Icon::Rewind5 => {
            arc(12.5, 13.0, 6.5, -FRAC_PI_2, PI * 1.25, 14);
            poly_line(&[(11.5, 3.8), (7.8, 6.6), (11.5, 9.4)]);
        }
        Icon::Forward5 => {
            arc(11.5, 13.0, 6.5, -FRAC_PI_2, -PI * 2.25, 14);
            poly_line(&[(12.5, 3.8), (16.2, 6.6), (12.5, 9.4)]);
        }
        Icon::Volume0 | Icon::Volume1 | Icon::Volume2 | Icon::VolumeOn | Icon::VolumeOff => {
            box_fill(3.0, 9.0, 7.0, 15.0, 0.8);
            poly_fill(&[(6.5, 9.0), (11.8, 4.5), (11.8, 19.5), (6.5, 15.0)]);
            match icon {
                Icon::VolumeOff => {
                    seg(15.5, 9.0, 20.5, 15.0);
                    seg(20.5, 9.0, 15.5, 15.0);
                }
                Icon::Volume0 => {}
                Icon::Volume1 => {
                    arc(12.5, 12.0, 4.2, -0.75, 0.75, 8);
                }
                Icon::Volume2 | Icon::VolumeOn => {
                    arc(12.5, 12.0, 4.2, -0.75, 0.75, 8);
                    arc(12.5, 12.0, 7.6, -0.82, 0.82, 10);
                }
                _ => {}
            }
        }
        Icon::Fullscreen => {
            poly_line(&[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)]);
            poly_line(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)]);
            poly_line(&[(4.0, 15.0), (4.0, 20.0), (9.0, 20.0)]);
            poly_line(&[(15.0, 20.0), (20.0, 20.0), (20.0, 15.0)]);
        }
        Icon::ExitFullscreen => {
            poly_line(&[(4.0, 9.0), (9.0, 9.0), (9.0, 4.0)]);
            poly_line(&[(20.0, 9.0), (15.0, 9.0), (15.0, 4.0)]);
            poly_line(&[(4.0, 15.0), (9.0, 15.0), (9.0, 20.0)]);
            poly_line(&[(20.0, 15.0), (15.0, 15.0), (15.0, 20.0)]);
        }
        Icon::List => {
            for y in [7.0, 12.0, 17.0] {
                p.circle_filled(pt(5.0, y), 1.3 * scale, col);
                seg(9.0, y, 20.0, y);
            }
        }
        Icon::ListThumbs => {
            for y in [4.5, 13.5] {
                box_stroke(3.5, y, 11.0, y + 6.0, 1.0);
                seg(14.0, y + 1.2, 20.5, y + 1.2);
                seg(14.0, y + 4.8, 18.5, y + 4.8);
            }
        }
        Icon::Settings => {
            p.circle_stroke(pt(12.0, 12.0), 3.3 * scale, stroke);
            for i in 0..8 {
                let a = i as f32 * (PI * 0.25);
                seg(12.0 + 5.8 * a.cos(), 12.0 + 5.8 * a.sin(), 12.0 + 8.6 * a.cos(), 12.0 + 8.6 * a.sin());
            }
        }
        Icon::Appearance => {
            p.circle_stroke(pt(12.0, 12.0), 8.0 * scale, stroke);
            let half: Vec<(f32, f32)> = (0..=12).map(|i| -FRAC_PI_2 + PI * i as f32 / 12.0).map(|a| (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin())).collect();
            poly_fill(&half);
        }
        Icon::Keyboard => {
            box_stroke(2.5, 6.0, 21.5, 18.5, 2.5);
            for x in [6.5, 10.2, 13.8, 17.5] {
                p.circle_filled(pt(x, 10.2), 1.1 * scale, col);
            }
            seg(7.5, 14.5, 16.5, 14.5);
        }
        Icon::Tools => {
            box_stroke(3.0, 8.0, 21.0, 19.5, 2.0);
            poly_line(&[(8.5, 8.0), (8.5, 4.8), (15.5, 4.8), (15.5, 8.0)]);
            seg(3.5, 13.0, 9.5, 13.0);
            seg(14.5, 13.0, 20.5, 13.0);
            box_stroke(9.5, 11.2, 14.5, 15.2, 1.0);
        }
        Icon::Command => {
            poly_line(&[(4.5, 6.5), (10.0, 12.0), (4.5, 17.5)]);
            seg(12.5, 17.5, 19.5, 17.5);
        }
        Icon::NewWindow => {
            box_stroke(3.0, 8.5, 16.0, 20.0, 1.8);
            poly_line(&[(8.0, 5.0), (21.0, 5.0), (21.0, 15.5), (18.8, 15.5)]);
            seg(9.5, 11.5, 9.5, 17.0);
            seg(6.7, 14.2, 12.3, 14.2);
        }
        Icon::Cut => {
            p.circle_stroke(pt(6.2, 6.8), 2.6 * scale, stroke);
            p.circle_stroke(pt(6.2, 17.2), 2.6 * scale, stroke);
            seg(8.4, 8.2, 20.0, 17.0);
            seg(8.4, 15.8, 20.0, 7.0);
        }
        Icon::Copy => {
            box_stroke(8.5, 8.5, 20.5, 20.5, 2.0);
            poly_line(&[(15.5, 5.0), (15.5, 3.8), (3.8, 3.8), (3.8, 15.5), (5.0, 15.5)]);
        }
        Icon::Mic => {
            box_stroke(9.0, 3.0, 15.0, 14.0, 3.0);
            arc(12.0, 11.0, 6.5, 0.0, PI, 12);
            seg(12.0, 17.5, 12.0, 21.0);
        }
        Icon::Subtitles => {
            box_stroke(3.0, 5.0, 21.0, 19.0, 2.5);
            seg(6.8, 12.2, 11.2, 12.2);
            seg(13.4, 12.2, 17.2, 12.2);
            seg(6.8, 15.6, 13.8, 15.6);
            seg(15.6, 15.6, 17.2, 15.6);
        }
        Icon::AudioTrack => {
            arc(12.0, 12.0, 7.5, PI, 0.0, 12);
            box_fill(3.5, 11.5, 6.8, 18.0, 1.2);
            box_fill(17.2, 11.5, 20.5, 18.0, 1.2);
        }
        Icon::Video => {
            box_stroke(3.0, 5.0, 21.0, 19.0, 2.5);
            poly_fill(&[(10.0, 9.0), (10.0, 15.0), (15.5, 12.0)]);
        }
        Icon::Speed => {
            arc(12.0, 15.0, 8.0, PI * 1.08, PI * 1.92, 14);
            seg(12.0, 15.0, 16.5, 9.5);
            p.circle_filled(pt(12.0, 15.0), 1.6 * scale, col);
        }
        Icon::Chapters => {
            for y in [6.5, 12.0] {
                seg(4.0, y, 20.0, y);
            }
            seg(4.0, 17.5, 13.5, 17.5);
            poly_fill(&[(16.0, 15.2), (16.0, 19.8), (20.2, 17.5)]);
        }
        Icon::AbLoop => {
            arc(8.0, 12.0, 4.0, FRAC_PI_2, PI * 1.5, 8);
            arc(16.0, 12.0, 4.0, -FRAC_PI_2, FRAC_PI_2, 8);
            seg(8.0, 8.0, 16.0, 8.0);
            seg(8.0, 16.0, 16.0, 16.0);
            poly_line(&[(13.8, 5.8), (16.5, 8.0), (13.8, 10.2)]);
        }
        // 重複播放:不靠顏色也能分辨 —— 啟用時下方多一條短槓,單檔循環中間再加「1」
        Icon::RepeatOff | Icon::RepeatAll | Icon::RepeatOne => {
            poly_line(&[(4.0, 10.0), (4.0, 7.8), (5.0, 5.7), (7.2, 4.8), (19.6, 4.8)]);
            poly_line(&[(17.2, 2.2), (19.8, 4.8), (17.2, 7.4)]);
            poly_line(&[(20.0, 11.0), (20.0, 13.2), (19.0, 15.3), (16.8, 16.2), (4.4, 16.2)]);
            poly_line(&[(6.8, 13.6), (4.2, 16.2), (6.8, 18.8)]);
            if icon != Icon::RepeatOff {
                box_fill(9.0, 21.2, 15.0, 23.2, 1.0);
            }
            if icon == Icon::RepeatOne {
                poly_line(&[(10.6, 8.8), (12.4, 7.6), (12.4, 13.4)]);
            }
        }
        Icon::PinOff => {
            box_stroke(8.5, 3.8, 15.5, 10.5, 1.2);
            seg(6.0, 11.2, 18.0, 11.2);
            seg(12.0, 11.5, 12.0, 20.0);
        }
        Icon::PinPlaying => {
            box_fill(7.5, 3.8, 14.5, 10.5, 1.2);
            box_fill(5.2, 10.2, 16.8, 12.5, 1.0);
            seg(11.0, 12.5, 11.0, 19.5);
            poly_fill(&[(15.5, 14.2), (15.5, 20.2), (20.8, 17.2)]);
        }
        Icon::PinAlways => {
            box_fill(8.5, 3.8, 15.5, 10.5, 1.2);
            box_fill(6.0, 10.2, 18.0, 12.6, 1.0);
            seg(12.0, 12.6, 12.0, 20.0);
        }
        Icon::Mini => {
            box_stroke(3.0, 5.0, 21.0, 19.0, 2.0);
            box_fill(11.8, 11.2, 19.0, 17.0, 1.0);
        }
        Icon::Screenshot => {
            box_stroke(3.0, 6.5, 21.0, 19.0, 2.2);
            seg(8.5, 6.5, 10.0, 4.5);
            seg(10.0, 4.5, 14.0, 4.5);
            seg(14.0, 4.5, 15.5, 6.5);
            p.circle_stroke(pt(12.0, 13.0), 3.2 * scale, stroke);
        }
        Icon::More => {
            for x in [6.0, 12.0, 18.0] {
                p.circle_filled(pt(x, 12.0), 1.75 * scale, col);
            }
        }
        Icon::Close => {
            seg(6.0, 6.0, 18.0, 18.0);
            seg(18.0, 6.0, 6.0, 18.0);
        }
        Icon::Search => {
            p.circle_stroke(pt(10.5, 10.5), 6.0 * scale, stroke);
            seg(15.0, 15.0, 20.0, 20.0);
        }
        Icon::Plus => {
            seg(12.0, 5.0, 12.0, 19.0);
            seg(5.0, 12.0, 19.0, 12.0);
        }
        Icon::Trash => {
            seg(4.5, 6.5, 19.5, 6.5);
            seg(9.5, 4.2, 14.5, 4.2);
            box_stroke(6.5, 6.5, 17.5, 19.8, 1.5);
            seg(10.2, 10.0, 10.2, 16.5);
            seg(13.8, 10.0, 13.8, 16.5);
        }
        Icon::Sort => {
            seg(7.5, 5.0, 7.5, 19.0);
            poly_line(&[(4.5, 8.2), (7.5, 5.0), (10.5, 8.2)]);
            seg(16.5, 5.0, 16.5, 19.0);
            poly_line(&[(13.5, 15.8), (16.5, 19.0), (19.5, 15.8)]);
        }
        Icon::DragHandle => {
            for y in [7.0, 12.0, 17.0] {
                p.circle_filled(pt(9.2, y), 1.35 * scale, col);
                p.circle_filled(pt(14.8, y), 1.35 * scale, col);
            }
        }
        Icon::Folder => {
            poly_line(&[(3.0, 7.0), (9.5, 7.0), (11.5, 9.2), (21.0, 9.2), (21.0, 19.0), (3.0, 19.0), (3.0, 7.0)]);
        }
        Icon::Link => {
            arc(9.0, 12.0, 3.8, FRAC_PI_2, PI * 1.5, 8);
            arc(15.0, 12.0, 3.8, -FRAC_PI_2, FRAC_PI_2, 8);
            seg(8.5, 12.0, 15.5, 12.0);
        }
        Icon::History => {
            p.circle_stroke(pt(12.0, 12.0), 8.0 * scale, stroke);
            poly_line(&[(12.0, 7.5), (12.0, 12.2), (15.5, 14.2)]);
        }
        Icon::Bookmark => {
            poly_line(&[(6.0, 4.0), (18.0, 4.0), (18.0, 20.0), (12.0, 15.8), (6.0, 20.0), (6.0, 4.0)]);
        }
        Icon::Lyrics => {
            p.circle_filled(pt(8.0, 17.5), 2.5 * scale, col);
            p.circle_filled(pt(16.5, 15.5), 2.5 * scale, col);
            poly_line(&[(10.2, 17.5), (10.2, 6.5), (18.7, 4.8), (18.7, 15.5)]);
        }
        Icon::WatchTogether => {
            p.circle_stroke(pt(9.0, 9.0), 2.8 * scale, stroke);
            p.circle_stroke(pt(16.2, 9.8), 2.3 * scale, stroke);
            arc(9.0, 18.5, 5.0, PI, 0.0, 8);
            arc(16.2, 18.5, 4.0, PI, 0.0, 8);
        }
        Icon::Remote => {
            box_stroke(7.0, 3.5, 17.0, 20.5, 2.0);
            p.circle_filled(pt(12.0, 17.5), 1.1 * scale, col);
        }
        Icon::Sleep => {
            arc(13.5, 10.5, 7.2, 0.55, PI * 1.38, 12);
            arc(10.5, 12.5, 5.6, 0.35, PI * 1.52, 10);
        }
        Icon::Info => {
            p.circle_stroke(pt(12.0, 12.0), 8.5 * scale, stroke);
            seg(12.0, 11.2, 12.0, 16.5);
            p.circle_filled(pt(12.0, 7.8), 1.15 * scale, col);
        }
        Icon::Warning => {
            poly_line(&[(12.0, 4.0), (20.5, 19.2), (3.5, 19.2), (12.0, 4.0)]);
            seg(12.0, 9.5, 12.0, 14.2);
            p.circle_filled(pt(12.0, 16.8), 1.1 * scale, col);
        }
        Icon::Error => {
            p.circle_stroke(pt(12.0, 12.0), 8.5 * scale, stroke);
            seg(9.0, 9.0, 15.0, 15.0);
            seg(15.0, 9.0, 9.0, 15.0);
        }
        Icon::Check => {
            poly_line(&[(5.0, 12.5), (10.0, 17.5), (19.5, 7.0)]);
        }
        Icon::Undo => {
            poly_line(&[(8.5, 6.0), (4.5, 9.8), (8.5, 13.6)]);
            seg(5.0, 9.8, 14.5, 9.8);
            arc(14.5, 14.3, 4.5, -FRAC_PI_2, FRAC_PI_2, 10);
            seg(10.0, 18.8, 14.5, 18.8);
        }
        Icon::SourceLocal => {
            box_stroke(4.0, 6.5, 20.0, 17.5, 2.0);
            seg(4.0, 13.2, 20.0, 13.2);
            p.circle_filled(pt(16.8, 15.3), 1.0 * scale, col);
        }
        Icon::SourceYoutube => {
            box_stroke(3.0, 5.5, 21.0, 18.5, 3.5);
            poly_fill(&[(10.2, 9.0), (10.2, 15.0), (15.6, 12.0)]);
        }
    }
}

/// 當元件擁有鍵盤 Tab 焦點時繪製 2px `focus` 外框(U7)
pub fn draw_focus_ring(ui: &Ui, rect: Rect, radius: u8, resp: &Response) {
    if resp.has_focus() {
        let th = theme::theme(ui.ctx());
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(2.0, th.palette.focus),
            StrokeKind::Outside,
        );
    }
}

/// 按下時縮小的比例
const PRESS_SHRINK: f32 = 0.06;

/// 滑過 / 按下的過渡進度(0..=1);停下來之後不會再要求重繪
fn press_anim(ui: &Ui, resp: &Response, hovered: bool, down: bool) -> (f32, f32) {
    let secs = crate::motion::secs(crate::motion::FAST);
    let run = |salt: &str, on: bool| ui.ctx().animate_bool_with_time(resp.id.with(salt), on, secs);
    (run("hover", hovered), run("down", down))
}

/// 標準圖示按鈕(視覺 20px,熱區依主題 `button_hit`,自動提供無障礙標籤與快捷鍵提示)
#[allow(dead_code)]
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    let th = theme::theme(ui.ctx());
    icon_button_ex(ui, icon, 20.0, Vec2::splat(th.button_hit), tip, false, false)
}

/// 支援指定是否位於深色影片覆蓋層(`on_overlay`)與是否為啟用狀態(`active`)的圖示鈕
pub fn icon_button_ex(
    ui: &mut Ui,
    icon: Icon,
    icon_px: f32,
    hit_size: Vec2,
    tip: &str,
    on_overlay: bool,
    active: bool,
) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    // 高解析度:圖示隨係數放大,但不超過熱區(留 4px 邊)
    let icon_px = (icon_px * th.scale).min(hit_size.min_elem() - 4.0).max(icon_px.min(hit_size.min_elem()));
    let (rect, resp) = ui.allocate_exact_size(hit_size, Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let hov = enabled && resp.hovered();
        let (hv, dn) = press_anim(ui, &resp, hov, enabled && resp.is_pointer_button_down_on());
        if hv > 0.0 || dn > 0.0 {
            let fill = if on_overlay {
                Color32::from_white_alpha((30.0 * hv.max(dn) + 18.0 * dn).round() as u8)
            } else {
                p.surface_alt.lerp_to_gamma(p.border, dn * 0.5).gamma_multiply(hv.max(dn))
            };
            ui.painter().rect_filled(rect.shrink(dn * th.scale), CornerRadius::same(th.radius.sm), fill);
        }
        let mut col = if active {
            p.accent
        } else if on_overlay {
            if hov { Color32::WHITE } else { p.overlay_text }
        } else {
            p.text
        };
        if !enabled {
            col = col.gamma_multiply(0.4);
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_px * (1.0 - PRESS_SHRINK * dn)));
        paint_icon(ui.painter(), icon_rect, icon, col);
        draw_focus_ring(ui, rect, th.radius.sm, &resp);
        if hov {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    resp.on_hover_text(tip)
}

/// 主播放 / 暫停圓形強調色按鈕(視覺層次最高,預設 40×40 熱區)
pub fn play_button(ui: &mut Ui, paused: bool, tip: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let sz = Vec2::splat(th.play_hit);
    let (rect, resp) = ui.allocate_exact_size(sz, Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tip));

    if ui.is_rect_visible(rect) {
        let hov = resp.hovered();
        let (hv, dn) = press_anim(ui, &resp, hov, resp.is_pointer_button_down_on());
        let k = 1.0 - PRESS_SHRINK * dn;
        ui.painter().circle_filled(rect.center(), rect.width() * 0.5 * k, p.accent.lerp_to_gamma(p.accent_hover, hv));
        // 播放 ⇄ 暫停:兩個圖示交叉淡入淡出
        let play = ui.ctx().animate_bool_with_time(resp.id.with("play"), paused, crate::motion::secs(crate::motion::NORMAL));
        let px = (22.0 * th.scale).min(sz.x - 12.0).max(22.0) * k;
        for (icon, a) in [(Icon::Play, play), (Icon::Pause, 1.0 - play)] {
            if a > 0.0 {
                let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(px * (0.7 + 0.3 * a)));
                paint_icon(ui.painter(), icon_rect, icon, p.text_on_accent.gamma_multiply(a));
            }
        }
        draw_focus_ring(ui, rect, 20, &resp);
        if hov {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    resp.on_hover_text(tip)
}

/// 最上層釘選三態按鈕(不只靠顏色:空心圖釘 / 附播放三角圖釘 / 實心圖釘)
pub fn pin_button(ui: &mut Ui, mode: &str, tip: &str, on_overlay: bool) -> Response {
    let th = theme::theme(ui.ctx());
    let (icon, active) = match mode {
        "always" => (Icon::PinAlways, true),
        "playing" => (Icon::PinPlaying, true),
        _ => (Icon::PinOff, false),
    };
    icon_button_ex(ui, icon, 20.0, Vec2::splat(th.button_hit), tip, on_overlay, active)
}

/// 主要行動按鈕(Primary CTA:強調色實心底 + 自動黑白高對比字)
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let btn = Button::new(RichText::new(label).color(p.text_on_accent).strong())
        .fill(p.accent)
        .corner_radius(CornerRadius::same(th.radius.sm))
        .min_size(Vec2::new(0.0, 32.0));
    let resp = ui.add(btn);
    draw_focus_ring(ui, resp.rect, th.radius.sm, &resp);
    resp
}

/// 次要按鈕(Secondary:`surface_alt` 底 + 細邊框)
pub fn secondary_button(ui: &mut Ui, label: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let btn = Button::new(RichText::new(label).color(p.text))
        .fill(p.surface_alt)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(th.radius.sm))
        .min_size(Vec2::new(0.0, 32.0));
    let resp = ui.add(btn);
    draw_focus_ring(ui, resp.rect, th.radius.sm, &resp);
    resp
}

/// 疊在深色影片覆蓋層(`overlay_scrim`)上的次要按鈕:不論深色或淺色主題皆維持深色半透明底與高對比白字
pub fn overlay_secondary_button(ui: &mut Ui, label: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let btn = Button::new(RichText::new(label).color(p.overlay_text))
        .fill(Color32::from_white_alpha(20))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(55)))
        .corner_radius(CornerRadius::same(th.radius.sm))
        .min_size(Vec2::new(0.0, 32.0));
    let resp = ui.add(btn);
    draw_focus_ring(ui, resp.rect, th.radius.sm, &resp);
    resp
}

/// 危險 / 破壞性動作按鈕(外框與文字採 `danger` Token)
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let btn = Button::new(RichText::new(label).color(p.danger).strong())
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, p.danger))
        .corner_radius(CornerRadius::same(th.radius.sm))
        .min_size(Vec2::new(0.0, 30.0));
    let resp = ui.add(btn);
    draw_focus_ring(ui, resp.rect, th.radius.sm, &resp);
    resp
}

/// 膠囊切換開關(Toggle Switch,支援空白鍵/Enter 切換與螢幕閱讀器狀態回報)
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let desired = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Space) || i.key_pressed(Key::Enter))) {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), *on, label));

    if ui.is_rect_visible(rect) {
        let anim = ui.ctx().animate_bool_with_time(resp.id, *on, crate::motion::secs(crate::motion::FAST));
        let bg = if *on { p.accent } else { p.surface_alt };
        let r = rect.height() * 0.5;
        ui.painter().rect(rect, r, bg, Stroke::new(1.0, if *on { p.accent } else { p.border }), StrokeKind::Inside);
        let knob_x = egui::lerp((rect.left() + r)..=(rect.right() - r), anim);
        let knob_col = if *on { p.text_on_accent } else { p.text };
        ui.painter().circle_filled(Pos2::new(knob_x, rect.center().y), r - 3.0, knob_col);
        draw_focus_ring(ui, rect, 11, &resp);
    }
    resp
}

/// 分段選擇器(Segmented Control,2–5 個互斥選項直接攤開呈現)
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, id_salt: &str, current: &mut T, options: &[(T, &str)]) -> bool {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let mut changed = false;
    ui.push_id(id_salt, |ui| {
        Frame::new()
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(th.radius.sm))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                    for &(val, text) in options {
                        let sel = *current == val;
                        let rt = if sel {
                            RichText::new(text).color(p.text_on_accent).strong().size(th.type_scale[1])
                        } else {
                            RichText::new(text).color(p.text_weak).size(th.type_scale[1])
                        };
                        let btn = Button::new(rt)
                            .fill(if sel { p.accent } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(th.radius.sm.saturating_sub(2)))
                            .min_size(Vec2::new(0.0, 26.0));
                        let r = ui.add(btn);
                        draw_focus_ring(ui, r.rect, th.radius.sm, &r);
                        if r.clicked() && !sel {
                            *current = val;
                            changed = true;
                        }
                    }
                });
            });
    });
    changed
}

/// 設定列左右並排時,說明與控制項之間的距離
const ROW_GAP: f32 = 16.0;

/// 左右並排時說明欄至少要有的寬度
fn row_min_text(total: f32) -> f32 {
    (total * 0.36).max(160.0)
}

/// 設定列放得下時左右並排(純計算):`ctrl` 是控制項實際的大小、`line` 是單行控制項的高度。
/// 太寬或超過一行的控制項(等化器、清單、換行的選項)回傳 `false` = 上下排列
fn row_side_by_side(total: f32, ctrl: Vec2, line: f32) -> bool {
    ctrl.x > 0.0 && ctrl.y <= line * 1.6 && total - ctrl.x - ROW_GAP >= row_min_text(total)
}

/// 設定列的標題、說明與「重設」。標題固定留出「重設」的位置,按鈕出現或消失時版面都不會移動
fn row_text(ui: &mut Ui, title: &str, desc: &str, modified: bool) -> bool {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.spacing_mut().button_padding = Vec2::new(6.0, 1.0);
    ui.spacing_mut().interact_size.y = 0.0;
    let small = th.type_scale[0];
    let reset_size = ui.painter().layout_no_wrap(t!("重設", "Reset").into(), FontId::proportional(small), p.text_weak).size() + Vec2::new(12.0, 2.0);
    let title_w = (ui.available_width() - reset_size.x - ui.spacing().item_spacing.x).max(60.0);
    let title = ui.painter().layout(title.into(), egui::TextStyle::Body.resolve(ui.style()), p.text, title_w);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), title.size().y.max(reset_size.y)), Sense::hover());
    let mut line = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center)));
    line.add(egui::Label::new(title));
    let mut reset = false;
    if modified {
        let btn = Button::new(RichText::new(t!("重設", "Reset")).size(small).color(p.text_weak))
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(4));
        let r = line.add(btn);
        draw_focus_ring(&line, r.rect, 4, &r);
        reset = r.on_hover_text(t!("恢復此項目的預設值", "Restore default for this setting")).clicked();
    }
    if !desc.is_empty() {
        ui.add(egui::Label::new(RichText::new(desc).size(th.type_scale[1]).color(p.text_weak)).wrap());
    }
    reset
}

/// 統一設定列:`標題` + `說明` 在左、控制項在右且垂直置中;放不下或控制項超過一行時改為上下排列。
/// 當 `modified == true` 時顯示「重設」按鈕並於點擊時回傳 `true`。
///
/// 控制項的大小要畫過才知道:依設定列記住上次量到的大小,第一次(或大小改變時)用 `request_discard`
/// 在同一幀重排,畫面上看不到跳動。
pub fn setting_row(
    ui: &mut Ui,
    title: &str,
    desc: &str,
    modified: bool,
    add_ctrl: impl FnOnce(&mut Ui),
) -> bool {
    let id = ui.make_persistent_id(("sp_setting_row", title));
    let total = ui.available_width();
    let line = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body) + 10.0);
    // (控制項大小, 說明文字高度)
    let prev = ui.data(|d| d.get_temp::<(Vec2, f32)>(id));
    // 兩種排列用同一個 id,切換時下拉選單等狀態不會遺失
    let ctrl_ui = UiBuilder::new().scope_id(id.with("ctrl")).accessibility_role(Role::Group).accessibility_label(title);
    let (reset, now) = match prev {
        Some((c, text_h)) if row_side_by_side(total, c, line) => {
            let top = ui.cursor().min;
            let h = c.y.max(text_h).max(line);
            let text_rect = Rect::from_min_size(top + Vec2::new(0.0, (h - text_h) * 0.5), Vec2::new(total - c.x - ROW_GAP, text_h));
            let mut left = ui.new_child(UiBuilder::new().scope_id(id.with("text")).max_rect(text_rect).layout(Layout::top_down(Align::Min)));
            let reset = row_text(&mut left, title, desc, modified);
            // 可用寬度給到上限:控制項變寬時照樣排成一行,才量得到新的寬度
            let room = Vec2::new(total - ROW_GAP - row_min_text(total), c.y);
            let ctrl_rect = Rect::from_min_size(top + Vec2::new(total - c.x, (h - c.y) * 0.5), room);
            let mut right = ui.new_child(ctrl_ui.max_rect(ctrl_rect).layout(Layout::top_down(Align::Min)));
            add_ctrl(&mut right);
            ui.advance_cursor_after_rect(Rect::from_min_size(top, Vec2::new(total, h)));
            (reset, (right.min_rect().size(), left.min_rect().height()))
        }
        _ => {
            let mut now = (Vec2::ZERO, 0.0);
            let reset = ui
                .vertical(|ui| {
                    let text = ui.scope(|ui| row_text(ui, title, desc, modified));
                    let ctrl = ui.scope_builder(ctrl_ui, add_ctrl);
                    now = (ctrl.response.rect.size(), text.response.rect.height());
                    text.inner
                })
                .inner;
            (reset, now)
        }
    };
    let same = prev.is_some_and(|(c, t)| (c - now.0).abs().max_elem() < 0.5 && (t - now.1).abs() < 0.5);
    if !same {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_discard("setting_row size changed");
    }
    reset
}

/// 卡片分組容器(格式塔接近性原則:`16px` 內距 + 圓角邊框,強制內部垂直堆疊與最大寬度限制)
pub fn card(ui: &mut Ui, title: Option<&str>, add_contents: impl FnOnce(&mut Ui)) {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let avail_w = ui.available_width();
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(th.radius.md))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            let inner_w = (avail_w - 34.0).max(120.0);
            ui.vertical(|ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                if let Some(t_str) = title {
                    ui.label(RichText::new(t_str).size(th.type_scale[1]).strong().color(p.text_weak));
                    ui.add_space(6.0);
                }
                add_contents(ui);
            });
        });
}

/// 帶搜尋圖示與一鍵清除鈕的搜尋欄
pub fn search_field(ui: &mut Ui, id_salt: &str, query: &mut String, hint: &str, width: f32) -> Response {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    let mut inner_resp = None;
    Frame::new()
        .fill(p.surface_alt)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(th.radius.sm))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui.painter(), ir, Icon::Search, p.text_weak);
                // 外框 2 + 內距 16 + 圖示 16 + 間距 6;有文字時再加清除鈕與間距
                let clear_space = if query.is_empty() { 0.0 } else { crate::hires::scaled(18.0, th.scale) + 6.0 };
                let te = TextEdit::singleline(query)
                    .id_salt(id_salt)
                    .frame(Frame::NONE)
                    .hint_text(hint)
                    .desired_width((width - 40.0 - clear_space).max(60.0));
                let r = ui.add(te);
                if !query.is_empty() {
                    let (cr, c_resp) = ui.allocate_exact_size(Vec2::splat(crate::hires::scaled(18.0, th.scale)), Sense::click());
                    paint_icon(ui.painter(), cr.shrink(2.0), Icon::Close, if c_resp.hovered() { p.text } else { p.text_weak });
                    if c_resp.on_hover_text(t!("清除搜尋", "Clear search")).clicked() {
                        query.clear();
                    }
                }
                inner_resp = Some(r);
            });
        });
    inner_resp.unwrap()
}

/// 空狀態元件
pub fn empty_state(ui: &mut Ui, icon: Icon, title: &str, subtitle: &str, add_actions: impl FnOnce(&mut Ui)) {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
        paint_icon(ui.painter(), ir, icon, p.accent);
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(th.type_scale[3]).strong().color(p.text));
        if !subtitle.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(subtitle).size(th.type_scale[1]).color(p.text_weak));
        }
        ui.add_space(16.0);
        add_actions(ui);
        ui.add_space(16.0);
    });
}

/// 支援可復原動作(如清單移除後 10 秒復原)的底部 Toast 狀態
#[derive(Clone)]
pub struct Toast {
    pub message: String,
    pub action_label: Option<String>,
    pub action_tag: &'static str,
    pub shown_at: Instant,
    pub duration: Duration,
}

impl Toast {
    #[allow(dead_code)]
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            action_label: None,
            action_tag: "",
            shown_at: Instant::now(),
            duration: Duration::from_secs(4),
        }
    }

    pub fn with_undo(message: impl Into<String>, tag: &'static str) -> Self {
        Self {
            message: message.into(),
            action_label: Some(t!("復原", "Undo").into()),
            action_tag: tag,
            shown_at: Instant::now(),
            duration: Duration::from_secs(10),
        }
    }
}

/// 繪製底部 Toast;若使用者點擊了動作按鈕(例如「復原」),回傳 `Some(action_tag)`
pub fn show_toast(ctx: &egui::Context, slot: &mut Option<Toast>, bottom_offset: f32) -> Option<&'static str> {
    let toast = slot.as_mut()?;
    if toast.shown_at.elapsed() >= toast.duration {
        *slot = None;
        return None;
    }
    let th: Theme = theme::theme(ctx);
    let p = th.palette;
    let mut fired = None;
    let mut close_now = false;

    let area_resp = egui::Area::new(Id::unique("sp_toast_area"))
        .order(Order::Tooltip)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -bottom_offset.max(16.0)))
        .show(ctx, |ui| {
            Frame::new()
                .fill(p.overlay_scrim)
                .stroke(Stroke::new(1.0, Color32::from_white_alpha(45)))
                .corner_radius(CornerRadius::same(20))
                .inner_margin(Margin::symmetric(crate::hires::scaled(16.0, th.scale) as i8, crate::hires::scaled(8.0, th.scale) as i8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(RichText::new(&toast.message).color(p.overlay_text).size(th.type_scale[1]));
                        if let Some(act_lbl) = &toast.action_label {
                            let btn = Button::new(RichText::new(act_lbl).color(p.text_on_accent).strong().size(th.type_scale[0]))
                                .fill(p.accent)
                                .corner_radius(CornerRadius::same(12));
                            if ui.add(btn).clicked() {
                                fired = Some(toast.action_tag);
                            }
                        }
                        let (cr, c_resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                        paint_icon(ui.painter(), cr.shrink(3.0), Icon::Close, p.overlay_text_weak);
                        if c_resp.clicked() {
                            close_now = true;
                        }
                    });
                });
        });

    // 滑鼠停留在 Toast 上時重置計時,避免使用者正要按「復原」時消失
    if area_resp.response.hovered() {
        toast.shown_at = Instant::now();
    } else {
        ctx.request_repaint_after(Duration::from_millis(250));
    }
    if fired.is_some() || close_now {
        *slot = None;
    }
    fired
}

#[derive(Clone, Copy)]
pub enum DialogPos {
    Center,
    TopRight,
}

/// 統一視窗對話框框架(`ui_kit::dialog`):一致的圓角、邊框、最大螢幕範圍保護與 `Esc` 關閉
pub fn dialog(
    ctx: &egui::Context,
    title: &str,
    open: &mut bool,
    default_width: f32,
    default_height: Option<f32>,
    pos: DialogPos,
    resizable: bool,
    add_contents: impl FnOnce(&mut Ui),
) {
    if !*open {
        return;
    }
    let screen = ctx.content_rect();
    let max_w = (screen.width() - 24.0).max(240.0);
    let max_h = (screen.height() - 36.0).max(160.0);

    let mut win = egui::Window::new(title)
        .open(open)
        .collapsible(false)
        .resizable(resizable)
        .default_width(default_width.min(max_w))
        .max_width(max_w)
        .max_height(max_h);

    if let Some(dh) = default_height {
        win = win.default_height(dh.min(max_h));
    }
    win = match pos {
        DialogPos::Center => win.pivot(Align2::CENTER_CENTER).default_pos(screen.center()),
        DialogPos::TopRight => win.pivot(Align2::RIGHT_TOP).default_pos(screen.right_top() + Vec2::new(-16.0, 44.0)),
    };

    win.show(ctx, |ui| {
        add_contents(ui);
    });
}

/// 二次確認對話框:`Some(true)` = 確認、`Some(false)` = 取消、`None` = 尚未決定
pub fn confirm_dialog(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    body: &str,
    confirm_label: &str,
    destructive: bool,
) -> Option<bool> {
    let mut decision = None;
    let mut open = true;
    egui::Window::new(title)
        .id(Id::unique(id_salt))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_max_width(400.0);
            ui.add(egui::Label::new(body).wrap());
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let ok = if destructive {
                    danger_button(ui, confirm_label)
                } else {
                    primary_button(ui, confirm_label)
                };
                if ok.clicked() || (!destructive && ui.input(|i| i.key_pressed(Key::Enter))) {
                    decision = Some(true);
                }
                if secondary_button(ui, t!("取消", "Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    decision = Some(false);
                }
            });
        });
    if !open && decision.is_none() {
        decision = Some(false);
    }
    decision
}

/// 換頁過渡動畫(搬自 `settingswin.rs`,保留 0.18s 柔和淡入上滑,不改變字級)
pub fn page_transition(ui: &mut Ui, id: Id, key: u64) {
    let secs = crate::motion::secs(0.18);
    if secs <= 0.0 {
        return;
    }
    let now = ui.input(|i| i.time);
    let (last, since) = ui.data(|d| d.get_temp::<(u64, f64)>(id)).unwrap_or((key, f64::NEG_INFINITY));
    let since = if last != key { now } else { since };
    ui.data_mut(|d| d.insert_temp(id, (key, since)));
    let t = ((now - since) as f32 / secs).clamp(0.0, 1.0);
    if t < 1.0 {
        let e = 1.0 - (1.0 - t).powi(3);
        ui.set_opacity(e);
        ui.add_space((1.0 - e) * 8.0);
        ui.ctx().request_repaint();
    }
}

pub fn section(ui: &mut Ui, title: &str) {
    let p = theme::palette(ui);
    ui.add_space(8.0);
    ui.label(RichText::new(title).strong().color(p.text));
}

pub fn note(ui: &mut Ui, text: impl Into<String>) {
    let th = theme::theme(ui.ctx());
    ui.add(egui::Label::new(RichText::new(text.into()).size(th.type_scale[1]).color(th.palette.text_weak)).wrap());
}

pub fn warn(ui: &mut Ui, text: impl Into<String>) {
    let th = theme::theme(ui.ctx());
    let p = th.palette;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
        paint_icon(ui.painter(), ir, Icon::Warning, p.warning);
        ui.add(egui::Label::new(RichText::new(text.into()).size(th.type_scale[1]).color(p.warning)).wrap());
    });
}

/// 選單的一列:固定寬度的圖示欄、文字、靠右的狀態與快捷鍵、最右側的勾選 / 子選單箭頭。
/// 沒有圖示的項目文字仍然對齊。
pub struct MenuItem {
    icon: Option<Icon>,
    label: String,
    key: String,
    status: String,
    checked: Option<bool>,
    enabled: bool,
}

impl MenuItem {
    /// 圖示欄、最右側勾選 / 箭頭欄的寬度
    const ICON_W: f32 = 18.0;
    const MARK_W: f32 = 14.0;
    const PAD: f32 = 8.0;

    pub fn new(icon: impl Into<Option<Icon>>, label: impl Into<String>) -> Self {
        Self { icon: icon.into(), label: label.into(), key: String::new(), status: String::new(), checked: None, enabled: true }
    }

    /// 靠右顯示的快捷鍵(空字串 = 沒有)
    pub fn key(mut self, key: String) -> Self {
        self.key = key;
        self
    }

    /// 靠右以強調色顯示的目前狀態,例如「已開啟」(空字串 = 沒有)
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// 可勾選的項目
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        if self.enabled {
            self.row(ui, false)
        } else {
            ui.add_enabled_ui(false, |ui| self.row(ui, false)).inner
        }
    }

    /// 滑過或按下後在旁邊展開子選單
    pub fn submenu<R>(self, ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        let resp = self.row(ui, true);
        SubMenu::new().show(ui, &resp, content).map(|r| r.inner)
    }

    fn row(self, ui: &mut Ui, sub: bool) -> Response {
        let th = theme::theme(ui.ctx());
        let p = th.palette;
        let gap = 8.0;
        let icon_w = crate::hires::scaled(Self::ICON_W, th.scale);
        let small = FontId::proportional(th.type_scale[0]);
        let key = ui.painter().layout_no_wrap(self.key.clone(), small.clone(), p.text_weak);
        let status = ui.painter().layout_no_wrap(self.status.clone(), small, p.accent);
        // 文字以外需要的寬度;文字超出視窗時截斷
        let mut fixed = Self::PAD * 2.0 + icon_w + gap + Self::MARK_W + gap;
        for g in [&key, &status] {
            if !g.is_empty() {
                fixed += g.size().x + gap * 2.0;
            }
        }
        let max_label = (ui.ctx().content_rect().width() - fixed - 48.0).max(80.0);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let mut job = LayoutJob::simple_singleline(self.label.clone(), font, p.text);
        job.wrap = TextWrapping::truncate_at_width(max_label);
        let label = ui.painter().layout_job(job);
        let h = ui.spacing().interact_size.y.max(label.size().y + 8.0);
        let (rect, resp) = ui.allocate_at_least(Vec2::new(fixed + label.size().x, h), Sense::click());

        let open = sub && MenuState::from_ui(ui, |s, _| s.open_item == Some(SubMenu::id_from_widget_id(resp.id)));
        let mut name = self.label.clone();
        if !self.status.is_empty() {
            name += &format!(", {}", self.status);
        }
        if !self.key.is_empty() {
            name += &format!(" ({})", self.key);
        }
        resp.widget_info(|| match self.checked {
            Some(on) => WidgetInfo::selected(Role::MenuItemCheckBox, ui.is_enabled(), on, &name),
            None => WidgetInfo::labeled(Role::MenuItem, ui.is_enabled(), &name),
        });

        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            if open || resp.hovered() || resp.has_focus() {
                painter.rect_filled(rect, CornerRadius::same(th.radius.sm), ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let y = rect.center().y;
            let mut x = rect.left() + Self::PAD;
            if let Some(icon) = self.icon {
                let col = if self.checked == Some(true) { p.accent } else { p.text_weak };
                paint_icon(painter, Rect::from_center_size(Pos2::new(x + icon_w * 0.5, y), Vec2::splat(icon_w)), icon, col);
            }
            x += icon_w + gap;
            painter.galley(Pos2::new(x, y - label.size().y * 0.5), label, p.text);
            let mark = Rect::from_center_size(Pos2::new(rect.right() - Self::PAD - Self::MARK_W * 0.5, y), Vec2::splat(Self::MARK_W));
            if sub {
                let (c, s) = (mark.center(), Stroke::new(1.5, p.text_weak));
                painter.line_segment([c + Vec2::new(-2.0, -4.0), c + Vec2::new(2.0, 0.0)], s);
                painter.line_segment([c + Vec2::new(2.0, 0.0), c + Vec2::new(-2.0, 4.0)], s);
            } else if self.checked == Some(true) {
                paint_icon(painter, mark, Icon::Check, p.accent);
            }
            let mut right = mark.left() - gap;
            for (g, col) in [(key, p.text_weak), (status, p.accent)] {
                if !g.is_empty() {
                    let sz = g.size();
                    painter.galley(Pos2::new(right - sz.x, y - sz.y * 0.5), g, col);
                    right -= sz.x + gap * 2.0;
                }
            }
            // 外框畫在列的範圍內,不會被捲動區裁掉
            draw_focus_ring(ui, rect.shrink(3.5), th.radius.sm, &resp);
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_layout_depends_on_width_and_lines() {
        let line = 30.0;
        // 開關:一般寬度左右並排,很窄時上下排列
        assert!(row_side_by_side(486.0, Vec2::new(40.0, 22.0), line));
        assert!(!row_side_by_side(200.0, Vec2::new(40.0, 22.0), line));
        // 太寬、超過一行、沒有控制項
        assert!(!row_side_by_side(486.0, Vec2::new(320.0, 32.0), line));
        assert!(row_side_by_side(606.0, Vec2::new(320.0, 32.0), line));
        assert!(!row_side_by_side(486.0, Vec2::new(120.0, 62.0), line));
        assert!(!row_side_by_side(486.0, Vec2::ZERO, line));
    }

    /// 在假的視窗裡畫設定列:回傳每一幀(可見的那次)控制項的位置
    fn run_rows(ctx: &egui::Context, width: f32, modified: bool, ctrl: Vec2) -> (Rect, usize) {
        let (mut rect, mut passes) = (Rect::NOTHING, 0);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            passes += 1;
            setting_row(ui, "Title", "Description", modified, |ui| rect = ui.allocate_exact_size(ctrl, Sense::click()).0);
        });
        out.textures_delta.clear();
        (rect, passes)
    }

    #[test]
    fn row_is_final_on_the_first_visible_frame() {
        let ctx = egui::Context::default();
        let (first, passes) = run_rows(&ctx, 500.0, false, Vec2::new(40.0, 22.0));
        assert_eq!(passes, 2, "measured, then laid out in the same frame");
        let (next, passes) = run_rows(&ctx, 500.0, false, Vec2::new(40.0, 22.0));
        assert_eq!((next, passes), (first, 1), "stable afterwards");
        // 「重設」出現時控制項不動
        assert_eq!(run_rows(&ctx, 500.0, true, Vec2::new(40.0, 22.0)).0, first);
        // 控制項變寬:同一幀就靠右對齊;變成多行:改為上下排列
        let wide = run_rows(&ctx, 500.0, true, Vec2::new(90.0, 22.0)).0;
        assert_eq!(wide.right(), first.right());
        let tall = run_rows(&ctx, 500.0, true, Vec2::new(90.0, 80.0)).0;
        assert!(tall.left() < 100.0 && tall.top() > first.top());
    }
}
