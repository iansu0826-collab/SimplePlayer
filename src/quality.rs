//! 畫質選單、畫面調整、音訊濾鏡與音量平衡(AGC)。

use super::*;
use eframe::egui::Slider;
use crate::features::*;

/// 內顯 / 軟體繪圖等弱 GPU(「標準」畫質不做高階濾鏡)
pub(crate) fn gpu_is_weak(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    ["swiftshader", "llvmpipe", "basic render", "softpipe", "hd graphics", "uhd graphics"]
        .iter()
        .any(|k| r.contains(k))
}

/// 「標準」畫質依視窗高度 / 影片高度(皆為實體像素)挑選的濾鏡;`None` = 維持 mpv 預設。
/// - 弱 GPU:一律 fast 等級(bilinear)
/// - 放大 5%~50%:spline36;放大 1.5 倍以上:ewa_lanczossharp
/// - 縮小 5% 以上:mitchell + correct-downscaling
pub(crate) fn pick_scalers(win_h: i64, vid_h: i64, gpu_weak: bool) -> Option<&'static [(&'static str, &'static str)]> {
    if win_h <= 0 || vid_h <= 0 {
        return None;
    }
    if gpu_weak {
        return quality_values("fast");
    }
    // 以千分比比較,避免浮點
    let ratio = win_h * 1000 / vid_h;
    if ratio >= 1500 {
        Some(&[("scale", "ewa_lanczossharp"), ("cscale", "spline36")])
    } else if ratio > 1050 {
        Some(&[("scale", "spline36"), ("cscale", "spline36")])
    } else if ratio < 950 {
        Some(&[("dscale", "mitchell"), ("correct-downscaling", "yes")])
    } else {
        None
    }
}

impl App {
    pub(crate) fn apply_quality(&mut self) {
        let mut failed: Vec<String> = Vec::new();
        match quality_values(&self.settings.render_quality) {
            Some(vals) => {
                for (k, v) in vals {
                    if !self.mpv.set_str(k, v) {
                        failed.push(k.to_string());
                    }
                }
            }
            None => {
                for (k, v) in self.quality_defaults.clone() {
                    if !self.mpv.set_str(&k, &v) {
                        failed.push(k);
                    }
                }
                // 「標準」依視窗 / 影片大小自動挑濾鏡(未知大小或同尺寸時維持 mpv 預設)
                if self.settings.render_quality == "standard" {
                    let win_h = self
                        .mpv
                        .get_string("osd-height")
                        .and_then(|s| s.parse::<i64>().ok())
                        .filter(|h| *h > 0)
                        .unwrap_or(crate::screen::primary_height() as i64);
                    if let Some(vals) = pick_scalers(win_h, self.st.dh, gpu_is_weak(&self.gl_renderer)) {
                        for (k, v) in vals {
                            if !self.mpv.set_str(k, v) {
                                failed.push(k.to_string());
                            }
                        }
                    }
                }
            }
        }
        if !self.mpv.set_flag("deband", self.settings.deband) {
            failed.push("deband".into());
        }
        if !failed.is_empty() {
            self.osd(tf!("部分畫質選項不支援: {}", "Some quality options aren't supported: {}", failed.join(", ")));
        }
        self.redraw.store(true, Ordering::Release);
    }

    pub(crate) fn apply_adjust(&mut self) {
        for (i, k) in ["brightness", "contrast", "saturation", "gamma"].iter().enumerate() {
            self.mpv.set_f64(k, self.adjust[i].round());
        }
        self.redraw.store(true, Ordering::Release);
    }

    pub(crate) fn apply_af(&mut self) {
        self.af_stale = false;
        let af = af_chain(&self.settings);
        if self.mpv.set_str("af", &af) {
            self.eq_in_chain = af.contains("@eq:");
        } else {
            self.osd(t!("音訊濾鏡無法套用", "The audio filter couldn't be applied"));
        }
        self.agc_reset();
    }

    // -----------------------------------------------------------------------
    // YouTube 標準音量:自己的自動增益控制
    //
    // 和 YouTube 一樣依「整體響度」(integrated loudness)決定增益;
    // 影片剛開始、還沒量到足夠內容時先用短期響度。靜音時維持目前增益。
    // -----------------------------------------------------------------------

    pub(crate) fn agc_reset(&mut self) {
        self.agc_gain = 0.0;
        self.agc_valid = false;
        self.agc_pending = false;
        if self.settings.audio_norm == "youtube" {
            self.mpv.command_async(&["af-command", "spgain", "volume", "1.0"]);
        }
    }

    /// 偵錯:每秒印出濾鏡輸出的瞬間響度(-120 以下 = 沒有聲音)
    /// 偵錯(SP_DEBUG_IP):每秒印出 mpv 的畫面同步 / 插幀狀態
    pub(crate) fn ip_debug_tick(&mut self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("SP_DEBUG_IP").is_some()) || !self.st.loaded || self.ip_debug_last.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.ip_debug_last = Instant::now();
        let g = |k: &str| self.mpv.get_string(k).unwrap_or_else(|| "-".into());
        eprintln!(
            "ip pos={:.1} interpolation={} video-sync={} display-sync-active={} vsync-ratio={} est-display-fps={} display-fps={} container-fps={} mistimed={} delayed={} drops={} speed-corr={}",
            self.st.pos,
            g("interpolation"),
            g("video-sync"),
            g("display-sync-active"),
            g("vsync-ratio"),
            g("estimated-display-fps"),
            g("display-fps"),
            g("container-fps"),
            g("mistimed-frame-count"),
            g("vo-delayed-frame-count"),
            g("frame-drop-count"),
            g("video-speed-correction"),
        );
    }

    pub(crate) fn af_debug_tick(&mut self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("SP_DEBUG_AF").is_some()) || !self.st.loaded {
            return;
        }
        if self.af_debug_last.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.af_debug_last = Instant::now();
        let out = self.mpv.get_string("af-metadata/outmeter").unwrap_or_default();
        let m = serde_json::from_str::<serde_json::Value>(&out).ok().and_then(|v| v.get("lavfi.r128.M").and_then(|x| x.as_str()).map(str::to_string));
        let apts = self.mpv.get_f64("audio-pts").unwrap_or(f64::NAN);
        let ao = self.mpv.get_string("current-ao").unwrap_or_default();
        let params = self.mpv.get_string("audio-out-params/samplerate").unwrap_or_default();
        eprintln!("af-out idx={} pos={:.1} apts={apts:.1} paused={} M={:?} aid={} ao={ao} rate={params} vol={} mute={}", self.idx, self.st.pos, self.st.paused, m, self.aid, self.st.volume, self.st.mute);
    }

    pub(crate) fn agc_tick(&mut self) {
        if self.settings.audio_norm != "youtube" || !self.st.loaded || self.st.paused {
            return;
        }
        let wait = if self.agc_pending { Duration::from_millis(1000) } else { Duration::from_millis(200) };
        if self.agc_last.elapsed() >= wait {
            self.mpv.get_string_async("af-metadata/spmeter", AGC_UD);
            self.agc_pending = true;
            self.agc_last = Instant::now();
        }
    }

    pub(crate) fn agc_on_reply(&mut self, json: &str) {
        self.agc_pending = false;
        if self.settings.audio_norm != "youtube" {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
        let num = |k: &str| v.get(k).and_then(|x| x.as_str()).and_then(|x| x.trim().parse::<f64>().ok()).filter(|x| x.is_finite());
        let (i, st) = (num("lavfi.r128.I"), num("lavfi.r128.S"));
        // -60 LUFS 以下視為靜音 / 尚無資料
        let loud = i.filter(|x| *x > -60.0).or(st.filter(|x| *x > -60.0));
        let Some(l) = loud else { return };
        let target = (TARGET_LUFS - l).clamp(MAX_CUT_DB, MAX_BOOST_DB);
        let new_gain = if self.agc_valid {
            // 不對稱平滑:降低要快(每次 2 dB,約每秒 10 dB),放大要慢(每次 0.3 dB,約每秒 1.5 dB)。
            // 安靜的前奏量到很低的響度時不會一下子放大太多,等副歌進來再靠限幅器硬壓而破音。
            self.agc_gain + (target - self.agc_gain).clamp(-AGC_CUT_STEP_DB, AGC_BOOST_STEP_DB)
        } else {
            // 第一次量到:需要降低就直接降,需要放大則從 0 dB 慢慢加上去
            target.min(0.0)
        };
        self.agc_valid = true;
        if (new_gain - self.agc_gain).abs() > 0.05 || std::env::var_os("SP_DEBUG_LOG").is_some() {
            if std::env::var_os("SP_DEBUG_LOG").is_some() {
                eprintln!("agc I={i:?} S={st:?} target={target:.1}dB gain={new_gain:.1}dB");
            }
            self.agc_gain = new_gain;
            self.mpv.command_async(&["af-command", "spgain", "volume", &format!("{new_gain:.2}dB")]);
        }
    }

    pub(crate) fn apply_stream_quality(&mut self) {
        let f = self.ytdl_fmt();
        self.mpv.set_str("ytdl-format", &f);
        // 正在播放串流:從目前位置重新載入以套用新畫質
        if self.cur_path.as_deref().map(is_url_path).unwrap_or(false) && self.st.loaded {
            self.reload_stream_at(self.st.pos);
            self.osd(t!("以新畫質重新載入串流…", "Reloading the stream at the new quality…"));
        }
    }

    /// 使用者手動選擇串流畫質(清除自動降級的暫時覆寫並存檔)
    pub(crate) fn set_user_stream_quality(&mut self, sq: &str) {
        self.net.clear_override();
        self.settings.stream_quality = sq.to_string();
        self.apply_stream_quality();
        self.settings.save();
    }

    pub(crate) fn quality_menu(&mut self, ui: &mut egui::Ui) {
        crate::ui_kit::MenuItem::new(crate::ui_kit::Icon::Video, t!("畫面", "Video")).submenu(ui, |ui| {
            self.quality_popup_ui(ui);
        });
    }

    pub(crate) fn quality_popup_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(248.0);
        let max_h = (ui.ctx().content_rect().height() - 120.0).max(160.0);
        egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
            self.transform_menu(ui);
            ui.separator();
            ui.label(RichText::new(t!("渲染品質", "Rendering quality")).strong());
            let mut q = self.settings.render_quality.clone();
            ui.radio_value(&mut q, "fast".to_string(), t!("流暢(低耗電,適合弱顯示卡)", "Smooth (low power, for weaker GPUs)"));
            ui.radio_value(&mut q, "standard".to_string(), t!("標準(mpv 預設)", "Standard (mpv default)"));
            ui.radio_value(&mut q, "high".to_string(), t!("高品質(較耗顯示卡)", "High quality (heavier on the GPU)"));
            if q != self.settings.render_quality {
                self.settings.render_quality = q;
                self.apply_quality();
                self.settings.save();
            }
            let mut db = self.settings.deband;
            if ui.checkbox(&mut db, t!("去色帶(改善漸層的條紋)", "Deband (reduces banding in gradients)")).changed() {
                self.settings.deband = db;
                self.apply_quality();
                self.settings.save();
            }
            ui.separator();

            ui.label(RichText::new(t!("串流畫質(YouTube 等)", "Stream quality (YouTube etc.)")).strong());
            let mut sq = self.settings.stream_quality.clone();
            let mut picked_manual = false;
            for (v, l) in [
                ("best", t!("最佳", "Best")),
                ("2160", "2160p (4K)"),
                ("1440", "1440p"),
                ("1080", "1080p"),
                ("720", "720p"),
                ("480", "480p"),
                ("audio", t!("僅音訊", "Audio only")),
            ] {
                if ui.radio_value(&mut sq, v.to_string(), l).clicked() {
                    picked_manual = true;
                }
            }
            if let Some(ovr) = self.net.quality_override.as_deref() {
                let p = crate::theme::palette(ui);
                ui.label(
                    RichText::new(tf!(
                        "目前因網路不穩暫時改用 {}",
                        "Temporarily using {} due to unstable network",
                        crate::netstat::quality_label(ovr)
                    ))
                    .small()
                    .color(p.warning),
                );
            }
            let mut auto_low = self.settings.stream_auto_lower;
            if ui
                .checkbox(
                    &mut auto_low,
                    t!(
                        "依網路狀況自動調整畫質(不會超過上面選的畫質)",
                        "Adjust quality automatically for network conditions (up to the choice above)"
                    ),
                )
                .changed()
            {
                self.settings.stream_auto_lower = auto_low;
                if !auto_low && self.net.quality_override.is_some() {
                    self.net.clear_override();
                    self.apply_stream_quality();
                }
                self.settings.save();
            }
            ui.add_space(4.0);
            ui.label(RichText::new(t!("AV1 編碼", "AV1 codec")).strong());
            let mut am = self.settings.av1_mode.clone();
            ui.radio_value(&mut am, "auto".to_string(), t!("自動(顯示卡不能硬體解碼時避開)", "Auto (avoid when the GPU can't hardware-decode it)"));
            ui.radio_value(&mut am, "avoid".to_string(), t!("一律避開", "Always avoid"));
            ui.radio_value(&mut am, "allow".to_string(), t!("不避開", "Don't avoid"));
            let via = self.settings.av1_hw_via.as_str();
            let status = match (self.settings.av1_hw, self.settings.av1_hw_gpu == self.gl_renderer) {
                (Some(true), true) => t!("這張顯示卡:可以硬體解碼 AV1", "This GPU: can hardware-decode AV1"),
                (Some(false), true) if via.starts_with("nvdec") || via.starts_with("cuda") => {
                    t!("AV1 只能交給 NVIDIA 獨顯解碼(會喚醒獨顯、較耗電):自動模式會避開", "AV1 can only be decoded by the NVIDIA discrete GPU (wakes it up, uses more power): auto mode avoids it")
                }
                (Some(false), true) => t!("這張顯示卡:無法硬體解碼 AV1(自動模式會避開)", "This GPU: can't hardware-decode AV1 (auto mode avoids it)"),
                _ => t!("這張顯示卡:尚未偵測(第一次播放 AV1 串流時偵測)", "This GPU: not detected yet (detected the first time an AV1 stream plays)"),
            };
            ui.label(RichText::new(status).small().weak());
            if sq != self.settings.stream_quality || am != self.settings.av1_mode || (picked_manual && self.net.quality_override.is_some()) {
                self.net.clear_override();
                self.settings.stream_quality = sq;
                self.settings.avoid_av1 = am == "avoid";
                self.settings.av1_mode = am;
                self.apply_stream_quality();
                self.settings.save();
            }
            ui.separator();

            ui.label(RichText::new(t!("畫面調整", "Picture adjustments")).strong());
            let mut changed = false;
            for (i, name) in [t!("亮度", "Brightness"), t!("對比", "Contrast"), t!("飽和度", "Saturation"), "Gamma"].iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{name:<4}"));
                    ui.spacing_mut().slider_width = 150.0;
                    changed |= ui.add(Slider::new(&mut self.adjust[i], -50.0..=50.0).step_by(1.0)).changed();
                });
            }
            if ui.button(t!("重設畫面調整", "Reset picture adjustments")).clicked() {
                self.adjust = [0.0; 4];
                changed = true;
            }
            if changed {
                self.apply_adjust();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(v: Option<&'static [(&'static str, &'static str)]>, k: &str) -> Option<&'static str> {
        v?.iter().find(|(kk, _)| *kk == k).map(|(_, v)| *v)
    }

    #[test]
    fn pick_scalers_unknown_or_same_size_keeps_defaults() {
        assert!(pick_scalers(0, 1080, false).is_none());
        assert!(pick_scalers(1080, 0, false).is_none());
        assert!(pick_scalers(1080, 1080, false).is_none());
        assert!(pick_scalers(1080, 1040, false).is_none());
    }

    #[test]
    fn pick_scalers_upscale_tiers() {
        assert_eq!(val(pick_scalers(1440, 1080, false), "scale"), Some("spline36"));
        assert_eq!(val(pick_scalers(2160, 1080, false), "scale"), Some("ewa_lanczossharp"));
        assert_eq!(val(pick_scalers(2160, 720, false), "scale"), Some("ewa_lanczossharp"));
    }

    #[test]
    fn pick_scalers_downscale_uses_correct_downscaling() {
        let v = pick_scalers(1080, 2160, false);
        assert_eq!(val(v, "dscale"), Some("mitchell"));
        assert_eq!(val(v, "correct-downscaling"), Some("yes"));
        assert_eq!(val(v, "scale"), None);
    }

    #[test]
    fn pick_scalers_weak_gpu_falls_back_to_fast() {
        for (w, v) in [(2160, 1080), (1080, 2160), (1080, 1080)] {
            let r = pick_scalers(w, v, true);
            assert_eq!(val(r, "scale"), Some("bilinear"));
            assert_eq!(val(r, "dscale"), Some("bilinear"));
        }
        assert!(pick_scalers(0, 1080, true).is_none());
    }

    #[test]
    fn weak_gpu_detection() {
        assert!(gpu_is_weak("ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0)"));
        assert!(gpu_is_weak("Google SwiftShader"));
        assert!(!gpu_is_weak("ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Direct3D11)"));
        assert!(!gpu_is_weak("ANGLE (Intel, Intel(R) Arc(TM) A770 Direct3D11)"));
    }
}
