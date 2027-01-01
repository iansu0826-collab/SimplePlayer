//! 影像處理選項:HDR 色調映射(在 SDR 螢幕上看 HDR 影片)與去交錯。
//! 都是 mpv 選項,啟動時與設定改變時套用,不需要重新開檔。

use super::*;
use crate::settingswin::toggle_row;
use crate::ui_kit::setting_row;

/// 色調映射演算法(mpv 的 tone-mapping)
pub const TONE_MAPPINGS: &[(&str, &str, &str)] = &[
    ("auto", "自動", "mpv 預設(目前為 BT.2390 或 spline,依版本而定)"),
    ("bt.2390", "BT.2390", "ITU 建議的曲線,亮部過渡自然,適合大多數影片"),
    ("spline", "Spline", "保留較多中間調的對比"),
    ("hable", "Hable", "電影感,暗部稍深"),
    ("mobius", "Mobius", "接近原始亮度,亮部較容易過曝"),
    ("reinhard", "Reinhard", "簡單柔和,整體偏暗"),
    ("clip", "直接裁切", "不壓縮亮部(超出範圍的直接變白),用來比較"),
];

/// 目標亮度(nits);0 = 自動(依螢幕回報的值,通常是 203 nits)
pub const TARGET_PEAKS: &[u32] = &[0, 100, 150, 203, 300, 400, 600, 800, 1000];

pub const DEINTERLACE: &[(&str, &str)] = &[("auto", "自動(依影片標示)"), ("yes", "一律開啟"), ("no", "關閉")];

pub fn valid_tone_mapping(v: &str) -> bool {
    TONE_MAPPINGS.iter().any(|(k, ..)| *k == v)
}

pub fn valid_peak(v: u32) -> bool {
    TARGET_PEAKS.contains(&v)
}

pub fn valid_deinterlace(v: &str) -> bool {
    DEINTERLACE.iter().any(|(k, _)| *k == v)
}

/// 「動態峰值偵測」選項:"auto"(mpv 預設)| "yes" | "no"
pub fn valid_compute_peak(v: &str) -> bool {
    matches!(v, "auto" | "yes" | "no")
}

impl App {
    pub(crate) fn apply_video_opts(&mut self) {
        let s = &self.settings;
        let peak = if s.target_peak == 0 { "auto".to_string() } else { s.target_peak.to_string() };
        let mut failed = Vec::new();
        for (k, v) in [
            ("tone-mapping", s.tone_mapping.clone()),
            ("target-peak", peak),
            ("hdr-compute-peak", s.hdr_compute_peak.clone()),
            ("deinterlace", s.deinterlace.clone()),
        ] {
            if !self.mpv.set_str(k, &v) {
                failed.push(k);
            }
        }
        // 舊版 libmpv 不認得 deinterlace=auto:改用 no(交錯影片很少見,需要時可選「一律開啟」)
        if failed.contains(&"deinterlace") && self.settings.deinterlace == "auto" && self.mpv.set_str("deinterlace", "no") {
            failed.retain(|k| *k != "deinterlace");
        }
        if !failed.is_empty() {
            self.osd(tf!("部分畫面選項不支援: {}", "Some video options aren't supported: {}", failed.join(", ")));
        }
        self.redraw.store(true, Ordering::Release);
    }

    /// 設定視窗「畫面」分頁:HDR 與去交錯
    pub(crate) fn video_opts_ui(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let def = Settings::default();
        let mut tm = self.settings.tone_mapping.clone();
        if setting_row(ui, t!("HDR 色調映射", "HDR tone mapping"), t!("在一般螢幕上播放 HDR 影片時,把亮部壓縮到螢幕範圍", "Compresses HDR highlights to fit a regular display"), tm != def.tone_mapping, |ui| {
            let cur = TONE_MAPPINGS.iter().find(|(k, ..)| *k == tm).map(|(_, n, _)| crate::i18n::tr(n)).unwrap_or(t!("自動", "Auto"));
            egui::ComboBox::from_id_salt("tone_mapping").selected_text(cur).width(150.0).show_ui(ui, |ui| {
                for (k, name, tip) in TONE_MAPPINGS {
                    ui.selectable_value(&mut tm, k.to_string(), crate::i18n::tr(name)).on_hover_text(crate::i18n::tr(tip));
                }
            });
        }) {
            tm = def.tone_mapping.clone();
        }
        ui.separator();
        let mut peak = self.settings.target_peak;
        if setting_row(ui, t!("HDR 目標亮度", "HDR target brightness"), t!("畫面太暗時調低(例如 100~150),太亮或過曝時調高", "Lower it if the picture is too dark (e.g. 100–150), raise it if too bright"), peak != def.target_peak, |ui| {
            let label = |v: u32| if v == 0 { t!("自動", "Auto").to_string() } else { format!("{v} nits") };
            egui::ComboBox::from_id_salt("target_peak").selected_text(label(peak)).width(150.0).show_ui(ui, |ui| {
                for v in TARGET_PEAKS {
                    ui.selectable_value(&mut peak, *v, label(*v));
                }
            });
        }) {
            peak = def.target_peak;
        }
        ui.separator();
        let mut cp = self.settings.hdr_compute_peak == "yes";
        let cp_before = cp;
        toggle_row(ui, t!("HDR 動態峰值偵測", "HDR dynamic peak detection"), t!("逐場景量測亮度,亮暗切換時更自然(稍微多用顯示卡)", "Measures brightness per scene for smoother changes (uses slightly more GPU)"), &mut cp, false);
        if tm != self.settings.tone_mapping || peak != self.settings.target_peak || cp != cp_before {
            self.settings.tone_mapping = tm;
            self.settings.target_peak = peak;
            if cp != cp_before {
                self.settings.hdr_compute_peak = if cp { "yes" } else { "auto" }.into();
            }
            changed = true;
        }
        ui.separator();
        let mut di = self.settings.deinterlace.clone();
        if setting_row(ui, t!("去交錯", "Deinterlacing"), t!("消除電視錄影、DVD(1080i / 576i)移動時的梳狀條紋;自動只處理標示為交錯的畫面", "Removes comb-like stripes in TV recordings and DVDs (1080i / 576i); auto only processes frames marked as interlaced"), di != def.deinterlace, |ui| {
            let cur = DEINTERLACE.iter().find(|(k, _)| *k == di).map(|(_, n)| crate::i18n::tr(n)).unwrap_or(t!("自動", "Auto"));
            egui::ComboBox::from_id_salt("deinterlace").selected_text(cur).width(170.0).show_ui(ui, |ui| {
                for (k, name) in DEINTERLACE {
                    ui.selectable_value(&mut di, k.to_string(), crate::i18n::tr(name));
                }
            });
        }) {
            di = def.deinterlace.clone();
        }
        if di != self.settings.deinterlace {
            self.settings.deinterlace = di;
            changed = true;
        }
        if changed {
            self.apply_video_opts();
            self.settings.save();
        }
    }

    /// Tab 播放資訊用:HDR 色調映射與去交錯的狀態
    pub(crate) fn video_opts_info(&self, is_hdr: bool) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if is_hdr {
            let name = TONE_MAPPINGS.iter().find(|(k, ..)| *k == self.settings.tone_mapping).map(|(_, n, _)| crate::i18n::tr(n)).unwrap_or(t!("自動", "Auto"));
            let peak = if self.settings.target_peak == 0 { t!("自動", "Auto").to_string() } else { format!("{} nits", self.settings.target_peak) };
            let dynamic = if self.settings.hdr_compute_peak == "yes" { t!("、動態峰值", ", dynamic peak") } else { "" };
            out.push((t!("色調映射", "Tone mapping"), tf!("{name},目標 {peak}{dynamic}", "{name}, target {peak}{dynamic}")));
        }
        let active = self.mpv.get_string("deinterlace-active").map(|v| v == "yes");
        let state = match (self.settings.deinterlace.as_str(), active) {
            (_, Some(true)) => t!("去交錯中", "deinterlacing"),
            ("no", _) => t!("關閉", "Off"),
            _ => t!("未啟用(逐行掃描影片)", "off (progressive video)"),
        };
        out.push((t!("去交錯", "Deinterlacing"), state.to_string()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        assert!(valid_tone_mapping("bt.2390"));
        assert!(!valid_tone_mapping("bt.2390;rm"));
        assert!(valid_peak(0) && valid_peak(203) && !valid_peak(5000));
        assert!(valid_deinterlace("auto") && !valid_deinterlace("maybe"));
        assert!(valid_compute_peak("yes") && !valid_compute_peak(""));
    }
}
