//! 滑鼠操作自訂:滾輪、中鍵、側鍵、單擊、長按加速(`docs/plan-v2.0.md` W4)。只作用在影片區域。

use super::*;
use eframe::egui::{ComboBox, MouseWheelUnit, PointerButton, Slider};

/// 按住多久開始加速
const HOLD_AFTER: Duration = Duration::from_millis(400);
/// 開始加速前移動超過這個距離就是拖曳,不是長按(和 egui 判斷單擊的距離相同)
const HOLD_MOVE: f32 = 6.0;
/// 設定頁可選的長按速度(0 = 不使用)
const HOLD_SPEEDS: [f64; 7] = [0.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0];

// ---------------------------------------------------------------------------
// 滾輪
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Wheel {
    /// 一般滑鼠滾輪轉了幾格(往上為正)
    Notch(i32),
    /// 觸控板雙指滑動:平移畫面
    Pan(Vec2),
}

/// 整數格 = 一般滑鼠滾輪;帶小數或以點為單位 = 觸控板雙指滑動
pub(crate) fn classify_wheel(unit: MouseWheelUnit, delta: Vec2) -> Wheel {
    if unit == MouseWheelUnit::Point {
        return Wheel::Pan(delta);
    }
    let y = delta.y;
    if y.abs() >= 0.99 && (y - y.round()).abs() < 0.01 {
        Wheel::Notch(y.round() as i32)
    } else {
        Wheel::Pan(delta * 40.0)
    }
}

// ---------------------------------------------------------------------------
// 長按加速
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Phase {
    #[default]
    Idle,
    /// 按下了,還沒到長按的時間
    Armed,
    /// 加速中
    Active,
    /// 加速被中斷(失去焦點、開了選單、換片…),但按鍵還沒放開:放開時不能當成單擊
    Spent,
}

struct HoldInput {
    /// 這一幀在影片上按下左鍵
    pressed: bool,
    down: bool,
    moved: f32,
    held: Duration,
    /// 目前的狀態允許加速
    ok: bool,
}

/// 長按的狀態變化。回傳(新狀態, 這次按壓已經用在加速,不要當成單擊)
fn hold_step(p: Phase, i: &HoldInput) -> (Phase, bool) {
    if i.pressed {
        return (if i.ok { Phase::Armed } else { Phase::Idle }, false);
    }
    match p {
        Phase::Idle => (Phase::Idle, false),
        Phase::Armed if !i.down || !i.ok || i.moved > HOLD_MOVE => (Phase::Idle, false),
        Phase::Armed if i.held >= HOLD_AFTER => (Phase::Active, true),
        Phase::Armed => (Phase::Armed, false),
        Phase::Active | Phase::Spent if !i.down => (Phase::Idle, true),
        Phase::Active if i.ok => (Phase::Active, true),
        Phase::Active | Phase::Spent => (Phase::Spent, true),
    }
}

/// 按下當時的狀況
struct Press {
    at: Pos2,
    t0: Instant,
    path: Option<PathBuf>,
    /// 當時已經開著對話框(設定等):之後新開的才算中斷
    dialog: bool,
    /// 按下之後視窗曾經是使用中(按下的那一刻可能還沒收到取得焦點的事件)
    focused: bool,
    /// 使用者原本的速度
    speed: f64,
    /// 上次顯示提示的時間
    osd: Instant,
}

#[derive(Default)]
pub(crate) struct MouseState {
    phase: Phase,
    press: Option<Press>,
    /// 自動測試(SP_DEBUG_NAV 的 ptr:…)要插入的輸入事件與視窗焦點
    inject: Vec<egui::Event>,
    focus: Option<bool>,
}

fn action_label(id: &str) -> &'static str {
    crate::keymap::ACTIONS.iter().find(|d| d.id == id).map_or(t!("不使用", "None"), |d| d.label())
}

fn speed_label(v: f64) -> String {
    if v <= 0.0 { t!("不使用", "Off").into() } else { format!("{v}x") }
}

/// 快捷鍵說明裡的滑鼠操作(依目前的設定;沒有使用的不列)
pub(crate) fn help_rows(s: &Settings) -> Vec<(String, String)> {
    let mut v: Vec<(&str, String)> = Vec::new();
    if s.click_pause {
        v.push((t!("單擊畫面", "Click the video"), t!("播放 / 暫停", "Play / pause").into()));
    }
    v.push((t!("雙擊畫面 / Esc", "Double-click / Esc"), t!("全螢幕 / 離開全螢幕或迷你模式", "Fullscreen / leave fullscreen or mini mode").into()));
    if s.hold_speed > 0.0 {
        v.push((t!("按住畫面", "Hold on the video"), tf!("以 {}x 播放,放開恢復", "Play at {}x until released", s.hold_speed)));
    }
    match s.wheel_action.as_str() {
        "volume" => v.push((t!("滾輪", "Wheel"), tf!("音量 ±{}%", "Volume ±{}%", s.wheel_volume))),
        "seek" => v.push((t!("滾輪", "Wheel"), tf!("快轉 / 倒退 {} 秒", "Forward / back {} s", s.wheel_seek))),
        _ => {}
    }
    v.push((t!("觸控板捏合 / Ctrl+滾輪", "Touchpad pinch / Ctrl+wheel"), t!("縮放 (1x ~ 10x)", "Zoom (1x – 10x)").into()));
    v.push((t!("雙指滑動 / 左鍵拖曳", "Two-finger swipe / left-drag"), t!("平移(縮放後)", "Pan (when zoomed)").into()));
    for (k, id) in [
        (t!("滑鼠中鍵", "Middle click"), &s.mouse_middle),
        (t!("滑鼠側鍵(後)", "Side button (back)"), &s.mouse_back),
        (t!("滑鼠側鍵(前)", "Side button (forward)"), &s.mouse_forward),
    ] {
        if !id.is_empty() {
            v.push((k, action_label(id).into()));
        }
    }
    v.into_iter().map(|(k, d)| (k.to_string(), d)).collect()
}

impl App {
    /// 影片上的滾輪(Ctrl+滾輪由呼叫端的縮放處理)
    pub(crate) fn mouse_wheel(&mut self, events: &[egui::Event]) {
        let mut n = 0;
        for ev in events {
            if let egui::Event::MouseWheel { unit, delta, modifiers, .. } = ev {
                if modifiers.ctrl || modifiers.command {
                    continue; // Ctrl+滾輪 = 觸控板捏合,由 zoom_delta 處理
                }
                match classify_wheel(*unit, *delta) {
                    Wheel::Notch(y) => n += y,
                    Wheel::Pan(d) => self.off += d,
                }
            }
        }
        if n != 0 {
            match self.settings.wheel_action.as_str() {
                "volume" => self.set_volume(self.st.volume + self.settings.wheel_volume * n as f64),
                "seek" => self.seek_rel(self.settings.wheel_seek * n as f64),
                _ => {}
            }
        }
    }

    /// 影片上的中鍵與側鍵
    pub(crate) fn mouse_buttons(&mut self, ctx: &egui::Context, resp: &egui::Response) {
        let s = &self.settings;
        let id = [(PointerButton::Middle, &s.mouse_middle), (PointerButton::Extra1, &s.mouse_back), (PointerButton::Extra2, &s.mouse_forward)]
            .into_iter()
            .find_map(|(btn, id)| resp.clicked_by(btn).then_some(id));
        if let Some(d) = id.and_then(|id| crate::keymap::ACTIONS.iter().find(|d| d.id == *id)) {
            self.run_action(d.act, ctx);
        }
    }

    /// 現在可不可以(繼續)用長按加速
    fn hold_ok(&self, ctx: &egui::Context) -> bool {
        let Some(p) = &self.mouse.press else { return false };
        let live = self.st.dur <= 0.0 || self.cur_path.as_deref().is_some_and(|c| crate::sites::is_live_url(&c.to_string_lossy()));
        let (lost, touch) = ctx.input(|i| {
            let vp = i.viewport();
            ((p.focused && vp.focused == Some(false)) || vp.minimized == Some(true), i.any_touches())
        });
        self.settings.hold_speed > 0.0
            && self.st.loaded
            && !self.st.paused
            && !live
            && self.zoom <= 1.0
            && !self.is_mini()
            // 一起看時速度會同步給其他人:不使用
            && !self.wt.active()
            && self.cur_path == p.path
            && !lost
            // 觸控長按是開右鍵選單
            && !touch
            && !egui::Popup::is_any_open(ctx)
            && (p.dialog || !self.any_dialog_open())
    }

    /// 影片區域每幀呼叫(在字幕長按之後)。回傳 true = 這次按壓用在加速,不要當成單擊 / 雙擊
    pub(crate) fn hold_ui(&mut self, ui: &egui::Ui, resp: &egui::Response) -> bool {
        let (down, just, pos) = ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_pressed(), i.pointer.interact_pos()));
        // 按在字幕上是拖曳字幕;迷你模式的邊緣是調整視窗大小
        let pressed = just && resp.is_pointer_button_down_on() && self.sub_press.is_none() && !self.mini_edge_press;
        if pressed {
            self.hold_restore(); // 上一次的放開沒收到
            let now = Instant::now();
            self.mouse.press = Some(Press {
                at: pos.unwrap_or_default(),
                t0: now,
                path: self.cur_path.clone(),
                dialog: self.any_dialog_open(),
                focused: false,
                speed: self.st.speed,
                osd: now,
            });
        }
        if let Some(p) = &mut self.mouse.press {
            p.focused |= ui.input(|i| i.viewport().focused == Some(true));
        }
        let (moved, held) = self.mouse.press.as_ref().map_or((0.0, Duration::ZERO), |p| (pos.map_or(0.0, |q| (q - p.at).length()), p.t0.elapsed()));
        let ok = self.hold_ok(ui.ctx());
        let (next, used) = hold_step(self.mouse.phase, &HoldInput { pressed, down, moved, held, ok });
        if self.mouse.phase == Phase::Active && next != Phase::Active {
            self.hold_restore();
        }
        if next == Phase::Active {
            let start = self.mouse.phase != Phase::Active;
            let v = self.settings.hold_speed;
            if start {
                self.apply_speed(v);
            }
            // 按住的期間一直顯示
            if let Some(p) = self.mouse.press.as_mut().filter(|p| start || p.osd.elapsed() > Duration::from_secs(1)) {
                p.osd = Instant::now();
                self.osd(tf!("{}x 播放中(放開恢復)", "Playing at {}x (release to stop)", v));
            }
        }
        self.mouse.phase = next;
        match next {
            Phase::Idle => self.mouse.press = None,
            Phase::Armed => ui.ctx().request_repaint_after(HOLD_AFTER.saturating_sub(held)),
            _ => {}
        }
        used
    }

    /// logic() 每次呼叫:視窗看不到時不會執行 `hold_ui`,中斷的條件也要在這裡檢查
    pub(crate) fn hold_tick(&mut self, ctx: &egui::Context) {
        if self.mouse.phase == Phase::Active && !self.hold_ok(ctx) {
            self.hold_restore();
        }
    }

    /// 加速中的話恢復使用者原本的速度(按鍵還沒放開:Spent)
    fn hold_restore(&mut self) {
        if self.mouse.phase == Phase::Active {
            if let Some(v) = self.mouse.press.as_ref().map(|p| p.speed) {
                self.apply_speed(v);
                self.osd(tf!("速度 {:.2}x", "Speed {:.2}x", v));
            }
            self.mouse.phase = Phase::Spent;
        }
    }

    fn apply_speed(&mut self, v: f64) {
        self.mpv.set_f64_async("speed", v); // 換片中同步設定會卡住介面約 0.2 秒
        self.st.speed = v;
        dbg_t(&format!("hold: speed {v}"));
    }

    // ---- 自動測試 ----------------------------------------------------------

    /// SP_DEBUG_NAV 的 `ptr:`:move:x:y(影片區域的比例)、down:鍵、up:鍵、wheel:格、pan:點、focus:0/1
    pub(crate) fn debug_pointer(&mut self, spec: &str) {
        let p: Vec<&str> = spec.split(':').collect();
        let num = |i: usize| p.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.5);
        let modifiers = egui::Modifiers::NONE;
        let wheel = |unit, y| egui::Event::MouseWheel { unit, delta: Vec2::new(0.0, y), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown, modifiers };
        match p[0] {
            "move" => {
                self.dbg_ptr = self.vrect.min + self.vrect.size() * Vec2::new(num(1), num(2));
                self.mouse.inject.push(egui::Event::PointerMoved(self.dbg_ptr));
            }
            "down" | "up" => {
                let button = match p.get(1).copied() {
                    Some("middle") => PointerButton::Middle,
                    Some("back") => PointerButton::Extra1,
                    Some("forward") => PointerButton::Extra2,
                    _ => PointerButton::Primary,
                };
                self.mouse.inject.push(egui::Event::PointerButton { pos: self.dbg_ptr, button, pressed: p[0] == "down", modifiers });
            }
            "wheel" => self.mouse.inject.push(wheel(MouseWheelUnit::Line, num(1))),
            "pan" => self.mouse.inject.push(wheel(MouseWheelUnit::Point, num(1))),
            "focus" => self.mouse.focus = Some(p.get(1) == Some(&"1")),
            _ => {}
        }
    }

    pub(crate) fn debug_inject(&mut self, raw: &mut egui::RawInput) {
        raw.events.append(&mut self.mouse.inject);
        if let Some(f) = self.mouse.focus {
            raw.focused = f;
            raw.viewports.entry(raw.viewport_id).or_default().focused = Some(f);
        }
    }

    // ---- 設定頁 ------------------------------------------------------------

    /// 設定視窗「播放」分頁的滑鼠操作卡片內容
    pub(crate) fn settings_mouse(&mut self, ui: &mut egui::Ui, def: &Settings) {
        use crate::ui_kit::{segmented, setting_row, toggle};
        let mut dirty = false;

        const WHEEL: [&str; 3] = ["volume", "seek", "off"];
        let s = &mut self.settings;
        let mut i = WHEEL.iter().position(|w| *w == s.wheel_action).unwrap_or(0);
        let modified = s.wheel_action != def.wheel_action || s.wheel_volume != def.wheel_volume || s.wheel_seek != def.wheel_seek;
        if setting_row(ui, t!("滾輪", "Wheel"), t!("在影片上轉動滾輪的動作與每格幅度(Ctrl+滾輪一律是縮放)", "What the wheel does over the video and how much per notch (Ctrl+wheel always zooms)"), modified, |ui| {
            if segmented(ui, "seg_wheel", &mut i, &[(0, t!("音量", "Volume")), (1, t!("快轉 / 倒退", "Seek")), (2, t!("不使用", "Off"))]) {
                s.wheel_action = WHEEL[i].into();
                dirty = true;
            }
            let slider = match i {
                0 => Slider::new(&mut s.wheel_volume, 1.0..=20.0).suffix("%"),
                1 => Slider::new(&mut s.wheel_seek, 1.0..=60.0).suffix(t!(" 秒", " s")),
                _ => return,
            };
            dirty |= ui.add(slider.step_by(1.0).fixed_decimals(0).text(t!("每格", "Per notch"))).changed();
        }) {
            (s.wheel_action, s.wheel_volume, s.wheel_seek) = (def.wheel_action.clone(), def.wheel_volume, def.wheel_seek);
            dirty = true;
        }

        for (salt, title, desc, cur, d) in [
            ("mouse_middle", t!("中鍵", "Middle button"), t!("在影片上按下滾輪", "Pressing the wheel over the video"), &mut s.mouse_middle, &def.mouse_middle),
            ("mouse_back", t!("側鍵(後)", "Side button (back)"), t!("滑鼠側面靠近手腕的按鍵", "The side button nearer your wrist"), &mut s.mouse_back, &def.mouse_back),
            ("mouse_forward", t!("側鍵(前)", "Side button (forward)"), t!("滑鼠側面靠近指尖的按鍵", "The side button nearer your fingertip"), &mut s.mouse_forward, &def.mouse_forward),
        ] {
            ui.separator();
            let modified = cur != d;
            if setting_row(ui, title, desc, modified, |ui| {
                ComboBox::from_id_salt(salt).selected_text(action_label(cur)).width(220.0).height(320.0).show_ui(ui, |ui| {
                    dirty |= ui.selectable_value(cur, String::new(), t!("不使用", "None")).changed();
                    for a in crate::keymap::ACTIONS {
                        dirty |= ui.selectable_value(cur, a.id.to_string(), a.label()).changed();
                    }
                });
            }) {
                cur.clone_from(d);
                dirty = true;
            }
        }

        ui.separator();
        let modified = s.click_pause != def.click_pause;
        if setting_row(ui, t!("單擊播放 / 暫停", "Click to play / pause"), t!("關閉後單擊影片沒有動作,雙擊仍是全螢幕", "When off, a single click does nothing; double-click still toggles fullscreen"), modified, |ui| {
            dirty |= toggle(ui, &mut s.click_pause, t!("單擊播放 / 暫停", "Click to play / pause")).changed();
        }) {
            s.click_pause = def.click_pause;
            dirty = true;
        }

        ui.separator();
        let modified = s.hold_speed != def.hold_speed;
        if setting_row(ui, t!("長按加速", "Hold to speed up"), t!("按住影片時暫時改變速度,放開恢復(直播、迷你模式、放大畫面與一起看時不作用)", "Changes the speed while you hold the video, back to normal on release (not for live streams, mini mode, a zoomed picture or Watch together)"), modified, |ui| {
            ComboBox::from_id_salt("hold_speed").selected_text(speed_label(s.hold_speed)).width(120.0).show_ui(ui, |ui| {
                for v in HOLD_SPEEDS {
                    dirty |= ui.selectable_value(&mut s.hold_speed, v, speed_label(v)).changed();
                }
            });
        }) {
            s.hold_speed = def.hold_speed;
            dirty = true;
        }
        if dirty {
            self.settings_dirty = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_notch_or_touchpad() {
        let c = |u, x, y| classify_wheel(u, Vec2::new(x, y));
        assert_eq!(c(MouseWheelUnit::Line, 0.0, 1.0), Wheel::Notch(1));
        assert_eq!(c(MouseWheelUnit::Line, 0.0, -3.0), Wheel::Notch(-3));
        assert_eq!(c(MouseWheelUnit::Line, 0.0, 0.25), Wheel::Pan(Vec2::new(0.0, 10.0)));
        assert_eq!(c(MouseWheelUnit::Line, 1.0, 0.0), Wheel::Pan(Vec2::new(40.0, 0.0)));
        assert_eq!(c(MouseWheelUnit::Point, 0.0, 120.0), Wheel::Pan(Vec2::new(0.0, 120.0)));
    }

    fn at(ms: u64) -> HoldInput {
        HoldInput { pressed: false, down: true, moved: 0.0, held: Duration::from_millis(ms), ok: true }
    }

    #[test]
    fn long_press_speeds_up_until_release() {
        let (p, used) = hold_step(Phase::Idle, &HoldInput { pressed: true, ..at(0) });
        assert_eq!((p, used), (Phase::Armed, false));
        assert_eq!(hold_step(p, &at(399)), (Phase::Armed, false));
        assert_eq!(hold_step(p, &at(400)), (Phase::Active, true));
        // 加速後移動滑鼠不影響
        assert_eq!(hold_step(Phase::Active, &HoldInput { moved: 200.0, ..at(900) }), (Phase::Active, true));
        assert_eq!(hold_step(Phase::Active, &HoldInput { down: false, ..at(950) }), (Phase::Idle, true));
    }

    #[test]
    fn short_click_and_drag_are_untouched() {
        assert_eq!(hold_step(Phase::Armed, &HoldInput { down: false, ..at(120) }), (Phase::Idle, false));
        // 放開的那一幀才超過時間:仍是單擊
        assert_eq!(hold_step(Phase::Armed, &HoldInput { down: false, ..at(500) }), (Phase::Idle, false));
        assert_eq!(hold_step(Phase::Armed, &HoldInput { moved: 7.0, ..at(200) }), (Phase::Idle, false));
        assert_eq!(hold_step(Phase::Idle, &at(5000)), (Phase::Idle, false));
    }

    #[test]
    fn not_allowed_means_normal_click() {
        assert_eq!(hold_step(Phase::Idle, &HoldInput { pressed: true, ok: false, ..at(0) }), (Phase::Idle, false));
        assert_eq!(hold_step(Phase::Armed, &HoldInput { ok: false, ..at(500) }), (Phase::Idle, false));
    }

    #[test]
    fn interrupted_hold_does_not_click_on_release() {
        let (p, used) = hold_step(Phase::Active, &HoldInput { ok: false, ..at(600) });
        assert_eq!((p, used), (Phase::Spent, true));
        // 條件恢復也不再加速
        assert_eq!(hold_step(p, &at(5000)), (Phase::Spent, true));
        assert_eq!(hold_step(p, &HoldInput { down: false, ..at(5100) }), (Phase::Idle, true));
        // 沒收到放開,又按了一次
        assert_eq!(hold_step(Phase::Spent, &HoldInput { pressed: true, ..at(0) }), (Phase::Armed, false));
    }

    #[test]
    fn help_follows_settings() {
        let mut s = Settings::default();
        let rows = help_rows(&s);
        assert!(rows.iter().any(|(_, d)| d.contains('5') && d.contains('%')));
        assert!(rows.iter().any(|(_, d)| d == action_label("zoom_reset")));
        let n = rows.len();
        (s.click_pause, s.hold_speed) = (false, 0.0);
        s.wheel_action = "off".into();
        s.mouse_middle.clear();
        assert_eq!(help_rows(&s).len(), n - 4);
        s.mouse_back = "mute".into();
        assert!(help_rows(&s).iter().any(|(_, d)| d == action_label("mute")));
    }
}
