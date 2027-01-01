//! 睡眠定時:指定分鐘數後,或播完目前這部後,暫停播放或關閉播放器。
//! 定時結束前 30 秒慢慢把音量降下來(可在設定關閉),結束後音量設定不變。

use super::*;

/// 定時的方式
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SleepMode {
    /// 到這個時間點(總共幾分鐘,顯示用)
    At { deadline: Instant, minutes: u32 },
    /// 播完目前這部
    EndOfFile,
}

#[derive(Default)]
pub struct SleepState {
    pub mode: Option<SleepMode>,
    /// 音量淡出中:開始淡出前的音量
    pub(crate) fade_from: Option<f64>,
    fade_last: Option<(Instant, f64)>,
}

/// 選單上的預設分鐘數
pub const PRESETS: [u32; 7] = [15, 30, 45, 60, 90, 120, 180];
/// 結束前幾秒開始淡出
const FADE_SECS: f64 = 30.0;

/// 剩下的秒數 → 淡出後的音量比例(0..=1)
pub fn fade_ratio(remaining: f64) -> f64 {
    if remaining >= FADE_SECS {
        1.0
    } else {
        (remaining / FADE_SECS).clamp(0.0, 1.0)
    }
}

impl SleepState {
    pub fn remaining(&self) -> Option<Duration> {
        match self.mode {
            Some(SleepMode::At { deadline, .. }) => Some(deadline.saturating_duration_since(Instant::now())),
            _ => None,
        }
    }

    pub fn end_of_file(&self) -> bool {
        self.mode == Some(SleepMode::EndOfFile)
    }

    /// 控制列上的簡短顯示
    pub fn badge(&self) -> Option<String> {
        match self.mode {
            Some(SleepMode::At { .. }) => {
                let r = self.remaining().unwrap_or_default().as_secs();
                Some(tf!("睡眠 {}:{:02}", "Sleep {}:{:02}", r / 60, r % 60))
            }
            Some(SleepMode::EndOfFile) => Some(t!("睡眠:播完這部", "Sleep: after this").to_string()),
            None => None,
        }
    }
}

impl App {
    pub(crate) fn sleep_set(&mut self, mode: Option<SleepMode>) {
        self.sleep_restore_volume();
        let was_eof = self.sleep.end_of_file();
        self.sleep.mode = mode;
        match mode {
            Some(SleepMode::At { minutes, .. }) => self.osd(tf!("睡眠定時:{minutes} 分鐘後{}", "Sleep timer: {} in {minutes} min", self.sleep_action_label())),
            Some(SleepMode::EndOfFile) => {
                // 單檔循環時不會「播完」:定時期間先不循環
                self.mpv.set_str("loop-file", "no");
                self.osd(tf!("睡眠定時:播完這部後{}", "Sleep timer: {} after this one", self.sleep_action_label()));
            }
            None => self.osd(t!("睡眠定時:關閉", "Sleep timer: off")),
        }
        if was_eof && !self.sleep.end_of_file() {
            self.apply_loop();
        }
    }

    pub(crate) fn sleep_minutes(&mut self, minutes: u32) {
        let minutes = minutes.clamp(1, 24 * 60);
        self.sleep_set(Some(SleepMode::At { deadline: Instant::now() + Duration::from_secs(minutes as u64 * 60), minutes }));
    }

    fn sleep_action_label(&self) -> &'static str {
        if self.settings.sleep_action == "quit" { t!("關閉播放器", "close the player") } else { t!("暫停", "pause") }
    }

    /// 快捷鍵:關閉 → 15 → 30 → 60 → 90 → 120 分鐘 → 播完這部 → 關閉
    pub(crate) fn sleep_cycle(&mut self) {
        let next = match self.sleep.mode {
            None => Some(15),
            Some(SleepMode::At { minutes, .. }) => [30, 60, 90, 120].into_iter().find(|&m| m > minutes),
            Some(SleepMode::EndOfFile) => {
                self.sleep_set(None);
                return;
            }
        };
        match next {
            Some(m) => self.sleep_minutes(m),
            None => self.sleep_set(Some(SleepMode::EndOfFile)),
        }
    }

    fn sleep_restore_volume(&mut self) {
        self.sleep.fade_last = None;
        if let Some(v) = self.sleep.fade_from.take() {
            self.mpv.set_f64("volume", v);
            self.st.volume = v;
        }
    }

    /// 每一幀(含視窗最小化時)呼叫
    pub(crate) fn sleep_tick(&mut self, ctx: &egui::Context) {
        let Some(SleepMode::At { .. }) = self.sleep.mode else { return };
        let remaining = self.sleep.remaining().unwrap_or_default().as_secs_f64();
        if remaining <= 0.0 {
            self.sleep_fire(ctx);
            return;
        }
        if self.settings.sleep_fade && remaining < FADE_SECS && self.st.loaded && !self.st.paused {
            let base = *self.sleep.fade_from.get_or_insert(self.st.volume);
            let vol = base * fade_ratio(remaining);
            let send = match self.sleep.fade_last {
                Some((t, last_v)) => (vol - last_v).abs() >= 0.5 || t.elapsed() >= Duration::from_millis(200),
                None => true,
            };
            if send {
                self.mpv.set_f64("volume", vol);
                self.sleep.fade_last = Some((Instant::now(), vol));
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            // 淡出中被暫停:先恢復音量
            self.sleep_restore_volume();
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// 播完一部時呼叫;回傳 true = 定時已處理(不要接著播下一部)
    pub(crate) fn sleep_on_eof(&mut self) -> bool {
        if !self.sleep.end_of_file() {
            return false;
        }
        if let Some(ctx) = crate::IPC_CTX.get().cloned() {
            self.sleep_fire(&ctx);
        }
        true
    }

    fn sleep_fire(&mut self, ctx: &egui::Context) {
        let was_eof = self.sleep.end_of_file();
        self.sleep.mode = None;
        self.mpv.set_flag("pause", true);
        self.st.paused = true;
        self.sleep_restore_volume();
        if was_eof {
            self.apply_loop();
        }
        dbg_t("sleep timer fired");
        if self.settings.sleep_action == "quit" {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.osd(t!("睡眠定時:已暫停", "Sleep timer: paused"));
        }
    }

    /// 「設定」選單裡的睡眠定時子選單
    pub(crate) fn sleep_menu(&mut self, ui: &mut egui::Ui) {
        let item = crate::ui_kit::MenuItem::new(crate::ui_kit::Icon::Sleep, t!("睡眠定時", "Sleep timer")).status(self.sleep.badge().unwrap_or_default());
        item.submenu(ui, |ui| {
            ui.set_min_width(180.0);
            if ui.selectable_label(self.sleep.mode.is_none(), t!("關閉", "Off")).clicked() {
                self.sleep_set(None);
                ui.close();
            }
            for m in PRESETS {
                let on = matches!(self.sleep.mode, Some(SleepMode::At { minutes, .. }) if minutes == m);
                if ui.selectable_label(on, tf!("{m} 分鐘", "{m} minutes")).clicked() {
                    self.sleep_minutes(m);
                    ui.close();
                }
            }
            if ui.selectable_label(self.sleep.end_of_file(), t!("播完這部", "After this one")).clicked() {
                self.sleep_set(Some(SleepMode::EndOfFile));
                ui.close();
            }
            ui.horizontal(|ui| {
                ui.label(t!("自訂", "Custom"));
                let id = egui::Id::unique("sleep_custom");
                let mut m: u32 = ui.data(|d| d.get_temp(id)).unwrap_or(40);
                ui.add(egui::DragValue::new(&mut m).range(1..=1440).suffix(t!(" 分", " min")));
                ui.data_mut(|d| d.insert_temp(id, m));
                if ui.button(t!("開始", "Start")).clicked() {
                    self.sleep_minutes(m);
                    ui.close();
                }
            });
            ui.separator();
            let mut act = self.settings.sleep_action.clone();
            ui.radio_value(&mut act, "pause".to_string(), t!("時間到:暫停", "When it ends: pause"));
            ui.radio_value(&mut act, "quit".to_string(), t!("時間到:關閉播放器", "When it ends: close the player"));
            if act != self.settings.sleep_action {
                self.settings.sleep_action = act;
                self.settings.save();
            }
            let mut fade = self.settings.sleep_fade;
            if ui.checkbox(&mut fade, t!("結束前 30 秒音量慢慢變小", "Fade out over the last 30 s")).changed() {
                self.settings.sleep_fade = fade;
                self.settings.save();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_curve() {
        assert_eq!(fade_ratio(120.0), 1.0);
        assert_eq!(fade_ratio(30.0), 1.0);
        assert!((fade_ratio(15.0) - 0.5).abs() < 1e-9);
        assert_eq!(fade_ratio(0.0), 0.0);
        assert_eq!(fade_ratio(-3.0), 0.0);
    }

    #[test]
    fn badge_and_remaining() {
        let mut s = SleepState::default();
        assert!(s.badge().is_none());
        s.mode = Some(SleepMode::At { deadline: Instant::now() + Duration::from_secs(125), minutes: 3 });
        let r = s.remaining().unwrap().as_secs();
        assert!((123..=125).contains(&r));
        crate::i18n::apply("en");
        assert!(s.badge().unwrap().starts_with("Sleep 2:0"));
        s.mode = Some(SleepMode::EndOfFile);
        assert!(s.end_of_file() && s.remaining().is_none());
    }
}
