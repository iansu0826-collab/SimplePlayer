//! 聲音:10 段等化器與輸出裝置。
//! - 等化器用 lavfi 的 firequalizer(加上前級衰減避免破音),串在音量平衡濾鏡之前;
//!   拖動拉桿時用 af-command 即時改增益,不必重建整條濾鏡鏈(音量平衡的量測不會被重設)
//! - 輸出裝置:觀察 mpv 的 audio-device-list;選的裝置不見了(拔掉耳機)就暫時改用系統預設,
//!   接回來時自動換回去

use super::*;
use crate::features::af_chain;

/// 頻段中心頻率(Hz)
pub const EQ_BANDS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const EQ_MAX_DB: f32 = 12.0;

/// (代號, 名稱, 各頻段增益 dB)
pub const EQ_PRESETS: &[(&str, &str, [f32; 10])] = &[
    ("flat", "平坦", [0.0; 10]),
    ("vocal", "人聲", [-2.0, -2.0, -1.0, 0.0, 2.0, 4.0, 4.0, 3.0, 1.0, 0.0]),
    ("bass", "低音加強", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("treble", "高音加強", [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 4.0, 5.0, 6.0]),
    ("movie", "電影(對白清楚、低音飽滿)", [3.0, 2.0, 1.0, 0.0, 1.0, 3.0, 3.0, 2.0, 1.0, 0.0]),
    ("laptop", "筆電喇叭(補低頻、減刺耳)", [5.0, 4.0, 3.0, 1.0, 0.0, 0.0, 0.0, -1.0, -2.0, -2.0]),
];

pub fn preset_gains(key: &str) -> Option<[f32; 10]> {
    EQ_PRESETS.iter().find(|(k, ..)| *k == key).map(|(_, _, g)| *g)
}

pub fn valid_eq_preset(key: &str) -> bool {
    key == "custom" || preset_gains(key).is_some()
}

/// firequalizer 的 gain_entry 參數
pub fn gain_entry(gains: &[f32; 10]) -> String {
    EQ_BANDS.iter().zip(gains).map(|(f, g)| format!("entry({f},{g:.1})")).collect::<Vec<_>>().join(";")
}

/// 前級衰減:最大的提升量(不衰減會在提升的頻段破音)
pub fn preamp_db(gains: &[f32; 10]) -> f32 {
    -gains.iter().cloned().fold(0.0f32, f32::max)
}

/// 等化器的 mpv af 項目;沒有開或全部 0 dB 時回傳 None(不加濾鏡,省 CPU)
pub fn eq_filter(enabled: bool, gains: &[f32; 10]) -> Option<String> {
    if !enabled || gains.iter().all(|g| g.abs() < 0.05) {
        return None;
    }
    Some(format!(
        "@eq:lavfi=[firequalizer=gain_entry='{}',volume=volume={:.1}dB]",
        gain_entry(gains),
        preamp_db(gains)
    ))
}

/// 目前生效的等化器增益
pub fn effective_gains(s: &Settings) -> [f32; 10] {
    if s.eq_preset == "custom" {
        s.eq_gains
    } else {
        preset_gains(&s.eq_preset).unwrap_or([0.0; 10])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub desc: String,
}

pub fn parse_devices(v: &mpv::Value) -> Vec<Device> {
    v.as_array()
        .iter()
        .filter_map(|d| {
            let name = d.get("name")?.as_str()?.to_string();
            let desc = d.get("description").and_then(|x| x.as_str()).unwrap_or(&name).to_string();
            (!name.is_empty() && name.len() < 1024).then(|| Device { name, desc: crate::features::clip_text(&desc, 120) })
        })
        .take(64)
        .collect()
}

impl App {
    /// 即時更新等化器(拖動拉桿時)。等化器還不在濾鏡鏈裡(或要拿掉)時重建整條鏈
    pub(crate) fn update_eq(&mut self) {
        let gains = effective_gains(&self.settings);
        let want = eq_filter(self.settings.eq_enabled, &gains).is_some();
        if want && self.eq_in_chain {
            let ok = self.mpv.command(&["af-command", "eq", "gain_entry", &gain_entry(&gains), "firequalizer"]).is_ok()
                && self.mpv.command(&["af-command", "eq", "volume", &format!("{:.1}dB", preamp_db(&gains)), "volume"]).is_ok();
            if ok {
                // af-command 只改正在執行的濾鏡;mpv 的 af 選項還是舊值,換檔或切換音軌重建濾鏡時
                // 會回到舊的增益,所以在那之前更新選項(refresh_af_if_stale)
                self.af_stale = true;
                return;
            }
            dbg_t("eq: af-command failed, rebuilding chain");
        }
        if want != self.eq_in_chain || want {
            self.apply_af();
        }
    }

    /// 即時調整過等化器時,在 mpv 重建音訊濾鏡之前(換檔、切換音軌)把 af 選項更新成目前的值
    pub(crate) fn refresh_af_if_stale(&mut self) {
        if self.af_stale {
            self.af_stale = false;
            let af = af_chain(&self.settings);
            if self.mpv.set_str("af", &af) {
                self.eq_in_chain = af.contains("@eq:");
            }
        }
    }

    /// 音訊裝置清單更新(啟動時、插拔裝置時)
    pub(crate) fn on_audio_devices(&mut self, list: Vec<Device>) {
        self.audio_devices = list;
        self.apply_audio_device(true);
    }

    /// 套用設定的輸出裝置;裝置不在清單上時暫時用系統預設
    pub(crate) fn apply_audio_device(&mut self, notify: bool) {
        let want = self.settings.audio_device.clone();
        let present = want == "auto" || self.audio_devices.is_empty() || self.audio_devices.iter().any(|d| d.name == want);
        let target = if present { want.clone() } else { "auto".to_string() };
        let cur = self.mpv.get_string("audio-device").unwrap_or_default();
        if cur == target {
            return;
        }
        self.mpv.set_str("audio-device", &target);
        if notify && !self.audio_devices.is_empty() {
            let name = |n: &str| self.audio_devices.iter().find(|d| d.name == n).map(|d| d.desc.clone()).unwrap_or_else(|| n.to_string());
            if !present {
                self.osd(tf!("找不到「{}」,改用系統預設的輸出裝置", "'{}' not found; using the system default output device", name(&want)));
            } else if cur == "auto" && want != "auto" {
                self.osd(tf!("輸出裝置:{}", "Output device: {}", name(&want)));
            }
        }
        dbg_t(&format!("audio-device: {cur} -> {target}"));
    }

    pub(crate) fn set_audio_device(&mut self, name: &str) {
        self.settings.audio_device = name.to_string();
        self.settings.save();
        self.apply_audio_device(false);
        let desc = self.audio_devices.iter().find(|d| d.name == name).map(|d| d.desc.clone()).unwrap_or_else(|| t!("系統預設", "System default").into());
        self.osd(tf!("輸出裝置:{desc}", "Output device: {desc}"));
    }

    /// 裝置選單(「音軌 / 字幕」選單與設定視窗共用)
    pub(crate) fn audio_device_list_ui(&mut self, ui: &mut egui::Ui) {
        let mut pick = None;
        let cur = self.settings.audio_device.clone();
        if ui.radio(cur == "auto", t!("系統預設", "System default")).clicked() {
            pick = Some("auto".to_string());
        }
        for d in &self.audio_devices {
            if d.name == "auto" {
                continue;
            }
            if ui.radio(cur == d.name, &d.desc).on_hover_text(&d.name).clicked() {
                pick = Some(d.name.clone());
            }
        }
        if cur != "auto" && !self.audio_devices.iter().any(|d| d.name == cur) {
            let p = crate::theme::palette(ui);
            ui.label(RichText::new(t!("選的裝置目前沒有連接,暫時使用系統預設", "The selected device isn't connected; using the system default for now")).small().color(p.warning));
        }
        if let Some(p) = pick.filter(|p| *p != cur) {
            self.set_audio_device(&p);
        }
    }

    /// 設定視窗「聲音」分頁:等化器與輸出裝置
    pub(crate) fn audio_settings_ui(&mut self, ui: &mut egui::Ui) {
        crate::settingswin::section(ui, t!("等化器", "Equalizer"));
        let mut changed = false;
        let mut en = self.settings.eq_enabled;
        if ui.checkbox(&mut en, t!("開啟等化器", "Enable equalizer")).changed() {
            self.settings.eq_enabled = en;
            changed = true;
        }
        ui.add_enabled_ui(self.settings.eq_enabled, |ui| {
            let mut preset = self.settings.eq_preset.clone();
            ui.horizontal(|ui| {
                ui.label(t!("預設", "Preset"));
                let name = |k: &str| EQ_PRESETS.iter().find(|(p, ..)| *p == k).map(|(_, n, _)| crate::i18n::tr(n)).unwrap_or(t!("自訂", "Custom"));
                egui::ComboBox::from_id_salt("eq_preset").selected_text(name(&preset)).width(190.0).show_ui(ui, |ui| {
                    for (k, n, _) in EQ_PRESETS {
                        ui.selectable_value(&mut preset, k.to_string(), crate::i18n::tr(n));
                    }
                    ui.selectable_value(&mut preset, "custom".to_string(), t!("自訂", "Custom"));
                });
                if ui.button(t!("全部歸零", "Reset all to zero")).clicked() {
                    self.settings.eq_gains = [0.0; 10];
                    preset = "custom".into();
                    changed = true;
                }
            });
            if preset != self.settings.eq_preset {
                // 從預設切到自訂時,以目前的曲線為起點
                if preset == "custom" {
                    self.settings.eq_gains = effective_gains(&self.settings);
                }
                self.settings.eq_preset = preset;
                changed = true;
            }
            let mut gains = effective_gains(&self.settings);
            let before = gains;
            ui.horizontal(|ui| {
                for (i, f) in EQ_BANDS.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = 110.0;
                        ui.add(egui::Slider::new(&mut gains[i], -EQ_MAX_DB..=EQ_MAX_DB).vertical().step_by(0.5).show_value(false))
                            .on_hover_text(format!("{:+.1} dB", gains[i]));
                        let label = if *f >= 1000 { format!("{}k", f / 1000) } else { f.to_string() };
                        ui.label(RichText::new(label).small());
                    });
                }
            });
            if gains != before {
                self.settings.eq_gains = gains;
                self.settings.eq_preset = "custom".into();
                changed = true;
            }
        });
        crate::settingswin::note(ui, t!("每段 ±12 dB。會自動降低整體音量,避免提升的頻段破音;和音量平衡可以同時使用。", "±12 dB per band. The overall volume is lowered automatically so boosted bands don't clip; works together with volume levelling."));
        if changed {
            self.update_eq();
            self.settings_dirty = Some(Instant::now());
        }

        crate::settingswin::section(ui, t!("輸出裝置", "Output device"));
        self.audio_device_list_ui(ui);
        crate::settingswin::note(ui, t!("例如 HDMI 螢幕、耳機、喇叭。選的裝置拔掉時自動改用系統預設,接回來時自動換回。", "e.g. an HDMI monitor, headphones or speakers. If the selected device is unplugged the system default is used, and it switches back when reconnected."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_strings() {
        let g = preset_gains("bass").unwrap();
        assert_eq!(preamp_db(&g), -6.0);
        let e = gain_entry(&g);
        assert!(e.starts_with("entry(31,6.0);entry(62,5.0)"));
        assert_eq!(e.matches("entry(").count(), 10);
        let f = eq_filter(true, &g).unwrap();
        assert!(f.starts_with("@eq:lavfi=[firequalizer=gain_entry='entry(31,6.0)"));
        assert!(f.ends_with(",volume=volume=-6.0dB]"));
        assert_eq!(eq_filter(false, &g), None);
        assert_eq!(eq_filter(true, &[0.0; 10]), None);
        // 只有衰減時不需要前級衰減
        assert_eq!(preamp_db(&[-3.0; 10]), 0.0);
    }

    #[test]
    fn presets() {
        assert!(valid_eq_preset("custom") && valid_eq_preset("flat") && !valid_eq_preset("x"));
        for (_, _, g) in EQ_PRESETS {
            assert!(g.iter().all(|v| v.abs() <= EQ_MAX_DB));
        }
    }

    #[test]
    fn devices_from_node() {
        use mpv::Value;
        let dev = |n: &str, d: &str| Value::Map(vec![("name".into(), Value::Str(n.into())), ("description".into(), Value::Str(d.into()))]);
        let v = Value::Array(vec![dev("auto", "Autoselect device"), dev("wasapi/{abc}", "喇叭 (Realtek)"), Value::Map(vec![]), dev("", "x")]);
        let list = parse_devices(&v);
        assert_eq!(list.len(), 2);
        assert_eq!(list[1], Device { name: "wasapi/{abc}".into(), desc: "喇叭 (Realtek)".into() });
    }
}
