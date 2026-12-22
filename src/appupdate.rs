//! 播放器本身的更新:檢查 GitHub 新版、下載、驗證、替換並重開(`docs/plan-v2.0.md` W5)。

use super::*;

impl App {
    /// 每次 logic() 呼叫:定期檢查與背景工作的結果
    pub(crate) fn app_update_tick(&mut self, _ctx: &egui::Context) {}

    /// 有新版時的提示 / 下載進度視窗
    pub(crate) fn app_update_ui(&mut self, _ctx: &egui::Context) {}

    /// 設定視窗「進階」分頁的卡片內容
    pub(crate) fn settings_app_update(&mut self, _ui: &mut egui::Ui, _def: &Settings) {}
}
