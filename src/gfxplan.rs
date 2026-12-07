//! 繪圖相關的「純決策」函式(不碰 GL / mpv,方便單元測試):
//! - mpv 渲染目標(FBO)的像素格式
//! - 硬體解碼直通(interop)與 ANGLE 的選擇

use eframe::glow;

/// mpv 渲染目標紋理的格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FboFmt {
    Rgba8,
    /// 10 位元色彩(2 位元 alpha)。ES3 / GL3 都可當成彩色附件。
    Rgb10A2,
}

impl FboFmt {
    /// glTexImage2D 的 internalformat(同時也是傳給 mpv 的 internal_format,讓 dither-depth=auto 知道位元深度)
    pub fn internal(self) -> u32 {
        match self {
            FboFmt::Rgba8 => glow::RGBA8,
            FboFmt::Rgb10A2 => glow::RGB10_A2,
        }
    }
    pub fn pixel_type(self) -> u32 {
        match self {
            FboFmt::Rgba8 => glow::UNSIGNED_BYTE,
            FboFmt::Rgb10A2 => glow::UNSIGNED_INT_2_10_10_10_REV,
        }
    }
    #[cfg(test)]
    pub fn bits(self) -> u32 {
        match self {
            FboFmt::Rgba8 => 8,
            FboFmt::Rgb10A2 => 10,
        }
    }
}

/// 依序嘗試的 FBO 格式(最後一個一定是 RGBA8,保證有退路)。
///
/// 目前 egui/eframe 的視窗後緩衝是 8 位元,mpv 畫好的 FBO 最後還是會被量化成 8 位元;
/// 若 FBO 是 10 位元,mpv 會抖動(dither)到 10 位元,再被 egui 直接截成 8 位元,反而比
/// 直接抖動到 8 位元更容易出現色帶,還多花頻寬。所以預設只用 RGBA8(並把 internal_format
/// 告訴 mpv,讓 dither-depth=auto 以 8 位元抖動)。只有後緩衝 >= 10 位元、或使用者用
/// SP_FBO_FORMAT=rgb10a2 明確指定時才試 10 位元。`compat` 為相容模式,一律 RGBA8。
pub fn fbo_candidates(present_bits: u32, compat: bool, override_env: Option<&str>) -> Vec<FboFmt> {
    if compat {
        return vec![FboFmt::Rgba8];
    }
    let want10 = match override_env.map(|s| s.trim().to_ascii_lowercase()) {
        Some(s) if s == "rgb10a2" || s == "10" => true,
        Some(s) if s == "rgba8" || s == "8" => false,
        _ => present_bits >= 10,
    };
    if want10 {
        vec![FboFmt::Rgb10A2, FboFmt::Rgba8]
    } else {
        vec![FboFmt::Rgba8]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

/// 由 GL_RENDERER 字串判斷廠商。ANGLE 的字串長得像
/// "ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11 vs_5_0 ps_5_0, D3D11)"。
pub fn gpu_vendor(gl_renderer: &str) -> GpuVendor {
    let u = gl_renderer.to_ascii_uppercase();
    if u.contains("NVIDIA") || u.contains("GEFORCE") || u.contains("QUADRO") {
        GpuVendor::Nvidia
    } else if u.contains("AMD") || u.contains("RADEON") || u.contains("ATI ") {
        GpuVendor::Amd
    } else if u.contains("INTEL") {
        GpuVendor::Intel
    } else {
        GpuVendor::Other
    }
}

/// mpv 的 gpu-hwdec-interop。
/// - ANGLE(EGL):d3d11-egl,NVIDIA / AMD / Intel 的 D3D11VA 都能零複製
/// - 原生 OpenGL + NVIDIA:cuda(NVDEC 直通)
/// - 其他:沒有可用的直通,只用複製模式("no" 避免白白載入各種 interop)
pub fn hwdec_interop(is_angle: bool, gl_renderer: &str) -> &'static str {
    if is_angle {
        "d3d11-egl"
    } else if gpu_vendor(gl_renderer) == GpuVendor::Nvidia {
        "cuda"
    } else {
        "no"
    }
}

/// 啟動時是否要求 EGL(ANGLE)後端:設定選 d3d11 且 ANGLE 的 DLL 在場。
/// AMD / Intel 只有走 ANGLE 才有 D3D11VA 零複製,所以預設(d3d11)就優先 ANGLE。
pub fn prefer_egl(render_backend: &str, angle_present: bool) -> bool {
    render_backend == "d3d11" && angle_present
}

/// 這組(後端, 廠商)能不能零複製解碼。
pub fn zero_copy_possible(is_angle: bool, gl_renderer: &str) -> bool {
    hwdec_interop(is_angle, gl_renderer) != "no"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fbo_default_is_8bit_with_fallback_chain() {
        assert_eq!(fbo_candidates(8, false, None), vec![FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(10, false, None), vec![FboFmt::Rgb10A2, FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(10, true, None), vec![FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(8, false, Some("rgb10a2")), vec![FboFmt::Rgb10A2, FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(10, false, Some("RGBA8")), vec![FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(8, true, Some("rgb10a2")), vec![FboFmt::Rgba8]);
        assert_eq!(fbo_candidates(8, false, Some("junk")), vec![FboFmt::Rgba8]);
        for p in [8, 10] {
            assert_eq!(*fbo_candidates(p, false, Some("10")).last().unwrap(), FboFmt::Rgba8);
        }
    }

    #[test]
    fn fbo_format_enums() {
        assert_eq!(FboFmt::Rgba8.internal(), 0x8058);
        assert_eq!(FboFmt::Rgb10A2.internal(), 0x8059);
        assert_eq!(FboFmt::Rgb10A2.bits(), 10);
        assert_eq!(FboFmt::Rgba8.bits(), 8);
    }

    #[test]
    fn vendor_detection() {
        assert_eq!(gpu_vendor("ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11 vs_5_0 ps_5_0, D3D11)"), GpuVendor::Amd);
        assert_eq!(gpu_vendor("ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11, D3D11)"), GpuVendor::Intel);
        assert_eq!(gpu_vendor("NVIDIA GeForce RTX 4070/PCIe/SSE2"), GpuVendor::Nvidia);
        assert_eq!(gpu_vendor("llvmpipe"), GpuVendor::Other);
    }

    #[test]
    fn interop_selection() {
        let amd = "ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11, D3D11)";
        assert_eq!(hwdec_interop(true, amd), "d3d11-egl");
        assert_eq!(hwdec_interop(true, "ANGLE (Intel, UHD, D3D11)"), "d3d11-egl");
        assert_eq!(hwdec_interop(false, "NVIDIA GeForce GTX"), "cuda");
        assert_eq!(hwdec_interop(false, "AMD Radeon"), "no");
        assert_eq!(hwdec_interop(false, "Intel(R) UHD"), "no");
        assert!(zero_copy_possible(true, amd));
        assert!(!zero_copy_possible(false, amd));
    }

    #[test]
    fn egl_preference() {
        assert!(prefer_egl("d3d11", true));
        assert!(!prefer_egl("d3d11", false));
        assert!(!prefer_egl("opengl", true));
    }
}
