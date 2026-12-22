//! 播放時防止螢幕關閉與電腦睡眠(`docs/plan-v2.0.md` W4)。
//!
//! 使用 `SetThreadExecutionState(ES_CONTINUOUS | …)`:要求跟著呼叫的執行緒,執行緒結束(含異常結束)時
//! Windows 自動解除,不需要管理控制代碼。要求只能由同一個執行緒解除,所以一律在主執行緒的 `logic()` 呼叫
//! (最小化、被遮住時也會執行)。

use super::*;

/// 目前向系統要求的狀態
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Awake {
    #[default]
    Off,
    /// 電腦不睡眠,螢幕可以關閉
    System,
    /// 螢幕也保持開啟
    Display,
}

/// 依設定與播放狀態決定要求。`video` = 有看得到的影片(不是純音樂 / 只播聲音)
fn decide(mode: &str, playing: bool, video: bool, minimized: bool) -> Awake {
    if !playing || mode == "off" {
        Awake::Off
    } else if mode == "screen" || (video && !minimized) {
        Awake::Display
    } else {
        Awake::System
    }
}

/// 設定執行緒的狀態;回傳設定前的狀態(0 = 失敗)
#[cfg(windows)]
fn set_state(a: Awake) -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    const CONTINUOUS: u32 = 0x8000_0000;
    const SYSTEM: u32 = 0x1;
    const DISPLAY: u32 = 0x2;
    let flags = CONTINUOUS
        | match a {
            Awake::Off => 0,
            Awake::System => SYSTEM,
            Awake::Display => SYSTEM | DISPLAY,
        };
    unsafe { SetThreadExecutionState(flags) }
}

#[cfg(not(windows))]
fn set_state(_a: Awake) -> u32 {
    0
}

impl App {
    /// 每次 logic() 呼叫:依播放狀態與 `keep_awake` 設定要求 / 解除
    pub(crate) fn power_tick(&mut self, ctx: &egui::Context) {
        // 緩衝中 st.paused 仍是 false,算播放中;播完停在結尾時 mpv(keep-open)會暫停
        let playing = self.st.loaded && !self.st.paused;
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        self.set_awake(decide(&self.settings.keep_awake, playing, self.audio_mode().is_none(), minimized));
    }

    /// 只在狀態改變時呼叫系統
    pub(crate) fn set_awake(&mut self, want: Awake) {
        if want != self.awake {
            let prev = set_state(want);
            dbg_t(&format!("power: {:?} -> {want:?} (previous state 0x{prev:08x})", self.awake));
            self.awake = want;
        }
    }

    pub(crate) fn row_keep_awake(&mut self, ui: &mut egui::Ui, def: &Settings) {
        const MODES: [&str; 3] = ["auto", "screen", "off"];
        let mut i = MODES.iter().position(|m| *m == self.settings.keep_awake).unwrap_or(0);
        let modified = self.settings.keep_awake != def.keep_awake;
        let reset = crate::ui_kit::setting_row(
            ui,
            t!("播放時防止睡眠", "Keep awake while playing"),
            t!("自動:播影片時螢幕不關閉,聽音樂時只防止電腦睡眠;暫停或播完後恢復", "Auto: the screen stays on for video, music only keeps the PC awake; released when paused or finished"),
            modified,
            |ui| {
                crate::ui_kit::segmented(ui, "seg_awake", &mut i, &[(0, t!("自動", "Auto")), (1, t!("一律保持螢幕開啟", "Always keep screen on")), (2, t!("關閉", "Off"))]);
            },
        );
        let v = if reset { def.keep_awake.as_str() } else { MODES[i] };
        if v != self.settings.keep_awake {
            self.settings.keep_awake = v.into();
            self.settings.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_depends_on_content() {
        assert_eq!(decide("auto", true, true, false), Awake::Display);
        assert_eq!(decide("auto", true, false, false), Awake::System);
        // 最小化時看不到影片:螢幕可以關閉,電腦不睡
        assert_eq!(decide("auto", true, true, true), Awake::System);
    }

    #[test]
    fn screen_keeps_display_on_for_everything() {
        for (video, min) in [(true, false), (false, false), (true, true), (false, true)] {
            assert_eq!(decide("screen", true, video, min), Awake::Display);
        }
    }

    #[test]
    fn released_when_not_playing_or_off() {
        for mode in ["auto", "screen", "off"] {
            assert_eq!(decide(mode, false, true, false), Awake::Off);
        }
        assert_eq!(decide("off", true, true, false), Awake::Off);
    }

    /// 系統呼叫:設定後再設定,會回報前一次的狀態(在這個測試執行緒,結束時自動解除)
    #[cfg(windows)]
    #[test]
    fn system_call_round_trip() {
        assert_ne!(set_state(Awake::System), 0);
        assert_eq!(set_state(Awake::Off), 0x8000_0001);
        assert_eq!(set_state(Awake::Off), 0x8000_0000);
    }
}
