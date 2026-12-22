//! 放大銳化著色器(AMD FSR 1:EASU 放大 + RCAS 銳化;`docs/plan-v2.0.md` W4)。
//!
//! 著色器(`shaders/fsr1.glsl`,MIT 授權)交給 mpv 的 `glsl-shaders`,只處理亮度平面,最多放大 2 倍,
//! 其餘由 mpv 的縮放濾鏡(`pick_scalers`)接手。銳利度寫在檔案裡(libmpv 的繪圖 API 不支援著色器參數),
//! 每一階一個檔名:mpv 依路徑快取著色器內容,同名換內容不會重讀。
//! 沒有放大時整個拿掉:有自訂著色器時 mpv 不能走最省的繪圖路徑。

use super::*;

const FSR: &str = include_str!("shaders/fsr1.glsl");
/// 銳利度分成幾階
const STEPS: f32 = 20.0;

/// 套用中的著色器變化
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Variant {
    /// 銳利度 0 ~ 20
    step: u8,
    /// 影片轉了 90° / 270°(mpv 的 OUTPUT 是轉過之後的寬高,亮度平面是轉之前的)
    turned: bool,
}

#[derive(Default)]
pub(crate) struct UpscaleState {
    applied: Option<Variant>,
    /// 這次執行中著色器編譯失敗過(或寫不出檔案):不再使用,關閉再開啟可重試
    failed: Option<Instant>,
}

/// 影片(寬, 高)放進畫面(實體像素)時是不是真的有放大
fn upscaled(video: (i64, i64), view: (f32, f32)) -> bool {
    video.0 > 0 && video.1 > 0 && (view.0 / video.0 as f32).min(view.1 / video.1 as f32) > 1.001
}

impl Variant {
    fn new(sharp: f32, rot: i64) -> Self {
        Variant { step: (sharp.clamp(0.0, 1.0) * STEPS).round() as u8, turned: rot.rem_euclid(180) == 90 }
    }

    fn file_name(self) -> String {
        format!("fsr1-{:02}{}.glsl", self.step, if self.turned { "t" } else { "" })
    }

    fn source(self) -> String {
        // RCAS 的強度單位是「級」:0 最銳利,2 最柔和
        let stops = 2.0 * (1.0 - self.step as f32 / STEPS);
        let s = FSR.replace('\r', "").replace("@STOPS@", &format!("{stops:.2}"));
        if self.turned {
            s.replace("OUTPUT.w", "OUTPUT.?").replace("OUTPUT.h", "OUTPUT.w").replace("OUTPUT.?", "OUTPUT.h")
        } else {
            s
        }
    }

    /// 寫到 %LOCALAPPDATA%\SimplePlayer\shaders(內容相同就不重寫)
    fn write(self) -> Option<PathBuf> {
        let dir = crate::shader_cache_dir()?.with_file_name("shaders");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(self.file_name());
        let mut src = self.source();
        // 測試用:故意寫壞著色器,檢查失敗時的處理
        if std::env::var_os("SP_DEBUG_FSR_BREAK").is_some() {
            src = src.replace("return b * (-b * a + 2.0);", "return broken;");
        }
        if std::fs::read(&path).ok().as_deref() != Some(src.as_bytes()) {
            std::fs::write(&path, &src).ok()?;
        }
        Some(path)
    }
}

/// mpv 的錯誤訊息是不是著色器編譯 / 讀取失敗
fn is_shader_error(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("shader") || t.contains("glsl")
}

impl App {
    /// 每幀(影片區域):依設定、影片與畫面大小決定要不要掛上著色器
    pub(crate) fn upscale_tick(&mut self, rect: Rect, ppp: f32) {
        if self.settings.upscaler != "fsr" {
            self.upscale.failed = None;
        }
        let on = self.settings.upscaler == "fsr" && self.upscale.failed.is_none() && !self.settings.compat_render;
        if on && (!self.st.loaded || self.st.dw <= 0) {
            return; // 換片中:先不動,避免多做一次切換
        }
        let want = (on && self.audio_mode().is_none() && upscaled(self.st.shown(), (rect.width() * ppp, rect.height() * ppp)))
            .then(|| Variant::new(self.settings.upscale_sharp, self.st.rot));
        if want == self.upscale.applied {
            return;
        }
        // change-list 的 append 把整個字串當成一個路徑,不必處理路徑裡的分隔符號
        self.mpv.command_async(&["change-list", "glsl-shaders", "clr", ""]);
        self.upscale.applied = None;
        if let Some(v) = want {
            match v.write() {
                Some(p) => {
                    self.mpv.command_async(&["change-list", "glsl-shaders", "append", &p.to_string_lossy()]);
                    self.upscale.applied = want;
                }
                None => self.upscale_fail(),
            }
        }
        dbg_t(&format!("upscale: {:?}", self.upscale.applied));
        self.redraw.store(true, Ordering::Release);
    }

    /// mpv 的錯誤訊息:著色器失敗時停用並告訴使用者。回傳 true = 已處理,不必列進錯誤清單
    pub(crate) fn upscale_on_log(&mut self, text: &str) -> bool {
        // 失敗時 mpv 會把整份著色器原始碼一行一行當成錯誤送來:剛失敗的這段時間一併略過
        if self.upscale.failed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return true;
        }
        if self.upscale.applied.is_none() || !is_shader_error(text) {
            return false;
        }
        dbg_t(&format!("upscale: shader error: {}", text.chars().take(300).collect::<String>()));
        self.upscale_fail();
        true
    }

    fn upscale_fail(&mut self) {
        self.mpv.command_async(&["change-list", "glsl-shaders", "clr", ""]);
        self.upscale.applied = None;
        self.upscale.failed = Some(Instant::now());
        self.redraw.store(true, Ordering::Release);
        self.osd(t!("這台電腦無法使用 FSR 放大銳化,已停用", "FSR upscaling doesn't work on this PC and was turned off"));
    }

    pub(crate) fn row_upscaler(&mut self, ui: &mut egui::Ui, def: &Settings) {
        let mut on = self.settings.upscaler == "fsr";
        let mut pct = (self.settings.upscale_sharp * 100.0).round();
        let modified = self.settings.upscaler != def.upscaler || self.settings.upscale_sharp != def.upscale_sharp;
        let compat = self.settings.compat_render;
        let reset = crate::ui_kit::setting_row(
            ui,
            t!("放大銳化(FSR)", "Upscaling & sharpening (FSR)"),
            t!("影片解析度小於播放畫面時,用 AMD FSR 1 放大並銳化;會增加顯示卡負擔", "Uses AMD FSR 1 to upscale and sharpen when the video is smaller than the picture area; uses more GPU"),
            modified,
            |ui| {
                ui.add_enabled_ui(!compat, |ui| {
                    crate::ui_kit::segmented(ui, "seg_upscaler", &mut on, &[(false, t!("關閉", "Off")), (true, "FSR")]);
                    if on {
                        ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by((100.0 / STEPS) as f64).suffix("%").text(t!("銳利度", "Sharpness")));
                    }
                });
                if compat {
                    crate::ui_kit::warn(ui, t!("相容渲染模式開啟時不能使用", "Not available while compatibility rendering is on"));
                } else if on && self.upscale.failed.is_some() {
                    crate::ui_kit::warn(ui, t!("這台電腦無法執行這個著色器,目前沒有作用;關閉再開啟可重試", "This PC couldn't run the shader, so it has no effect; turn it off and on to retry"));
                } else if on && self.st.loaded && self.upscale.applied.is_none() {
                    crate::ui_kit::note(ui, t!("目前的影片沒有放大,不需要處理", "The current video isn't being upscaled, so nothing is applied"));
                }
            },
        );
        let (kind, sharp) = if reset { (def.upscaler.as_str(), def.upscale_sharp) } else { (if on { "fsr" } else { "off" }, pct / 100.0) };
        if kind != self.settings.upscaler || (sharp - self.settings.upscale_sharp).abs() > 1e-4 {
            self.settings.upscaler = kind.into();
            self.settings.upscale_sharp = sharp;
            self.settings_dirty = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_when_really_upscaled() {
        assert!(upscaled((640, 360), (1280.0, 720.0)));
        assert!(!upscaled((1280, 720), (1280.0, 720.0)));
        assert!(!upscaled((1920, 1080), (1280.0, 720.0)));
        // 視窗比較寬,但高度沒有放大
        assert!(!upscaled((1920, 1080), (2560.0, 1080.0)));
        assert!(!upscaled((0, 0), (1280.0, 720.0)));
    }

    #[test]
    fn sharpness_maps_to_stops() {
        assert!(Variant::new(1.0, 0).source().contains("#define Sharpness 0.00\n"));
        assert!(Variant::new(0.5, 0).source().contains("#define Sharpness 1.00\n"));
        assert!(Variant::new(0.0, 0).source().contains("#define Sharpness 2.00\n"));
        let names: std::collections::HashSet<_> = (0..=20).flat_map(|i| [0, 90].map(|r| Variant::new(i as f32 / 20.0, r).file_name())).collect();
        assert_eq!(names.len(), 42);
    }

    #[test]
    fn embedded_shader_is_complete() {
        let s = Variant::new(0.5, 0).source();
        assert!(s.starts_with("// Copyright (c) 2021-2024 Advanced Micro Devices, Inc.") && s.contains("Permission is hereby granted, free of charge"));
        assert_eq!(s.matches("//!HOOK LUMA\n").count(), 2);
        // vo_gpu 不認得這些(遇到就整個著色器不能用),運算式最多 32 項
        assert!(!s.contains("//!PARAM") && !s.contains('@') && !s.contains('\r'));
        for l in s.lines().filter(|l| l.starts_with("//!WHEN") || l.starts_with("//!WIDTH") || l.starts_with("//!HEIGHT")) {
            assert!(l.split_whitespace().count() <= 33, "{l}");
        }
    }

    #[test]
    fn turned_video_swaps_output_size() {
        let (a, b) = (Variant::new(0.5, 180).source(), Variant::new(0.5, 270).source());
        assert!(a.contains("//!WIDTH OUTPUT.w OUTPUT.w LUMA.w"));
        assert!(b.contains("//!WIDTH OUTPUT.h OUTPUT.h LUMA.w"));
        assert!(b.contains("//!HEIGHT OUTPUT.w OUTPUT.w LUMA.h"));
    }

    #[test]
    fn shader_errors() {
        assert!(is_shader_error("fragment shader compile log (status=0):"));
        assert!(is_shader_error("Failed to parse GLSL"));
        assert!(!is_shader_error("HTTP error 403 Forbidden"));
    }
}
