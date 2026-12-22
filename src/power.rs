//! 播放時防止螢幕關閉與電腦睡眠(`docs/plan-v2.0.md` W4)。

use super::*;

impl App {
    /// 每次 logic() 呼叫:依播放狀態與 `keep_awake` 設定要求 / 解除
    pub(crate) fn power_tick(&mut self) {}

    pub(crate) fn row_keep_awake(&mut self, _ui: &mut egui::Ui, _def: &Settings) {}
}
