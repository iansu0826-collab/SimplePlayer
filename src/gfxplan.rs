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
/// NVIDIA 例外:實測 RTX 3050 Ti(驅動 617.70)上,ANGLE 顯示 NV12 畫面(所有硬體解碼的輸出)會花屏,
/// 軟體解碼轉成 NV12 也一樣;原生 OpenGL 正常,而且 NVDEC 只有在 OpenGL 才能直通。
pub fn prefer_egl(render_backend: &str, angle_present: bool, default_gpu_nvidia: bool) -> bool {
    render_backend == "d3d11" && angle_present && !default_gpu_nvidia
}

/// 系統分給本程式的預設顯示卡(DXGI 的第一張,會依 Windows 圖形設定改變)是不是 NVIDIA。
/// 只列舉、不建立裝置。`SP_DEBUG_NVIDIA_ANGLE` 設定時一律當作不是(測試 NVIDIA + ANGLE 用)。
#[cfg(windows)]
pub fn default_gpu_is_nvidia() -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    if std::env::var_os("SP_DEBUG_NVIDIA_ANGLE").is_some() {
        return false;
    }
    unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()
            .and_then(|f| f.EnumAdapters1(0))
            .and_then(|a| a.GetDesc1())
            .is_ok_and(|d| d.VendorId == 0x10DE)
    }
}

#[cfg(not(windows))]
pub fn default_gpu_is_nvidia() -> bool {
    false
}

/// 這組(後端, 廠商)能不能零複製解碼。
pub fn zero_copy_possible(is_angle: bool, gl_renderer: &str) -> bool {
    hwdec_interop(is_angle, gl_renderer) != "no"
}

/// 預設顯示卡不能用時,讓 ANGLE 改試其他顯示卡(vendor/glutin)。
///
/// Windows 圖形設定選「高效能」時,預設顯示卡是獨顯;驅動和獨顯失聯(GPU is lost)後,
/// Direct3D 11 裝置建不起來,OpenGL 也只剩內建的 1.1 版,程式會打不開。
/// 這裡只登記函式,真的失敗時才會列舉顯示卡,不影響正常啟動。
#[cfg(windows)]
pub fn install_adapter_fallback() {
    let _ = glutin::api::egl::display::ANGLE_FALLBACK_ADAPTERS.set(hardware_adapters);
}

/// 這次啟動是否因為預設顯示卡不能用而換了顯示卡
pub fn used_adapter_fallback() -> bool {
    #[cfg(windows)]
    return glutin::api::egl::display::ANGLE_USED_FALLBACK.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(windows))]
    false
}

/// 所有硬體顯示卡的 LUID(高位, 低位),依系統的順序;不含軟體繪圖(WARP)。
#[cfg(windows)]
fn hardware_adapters() -> Vec<(i32, u32)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    let mut out = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = adapter.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                out.push((d.AdapterLuid.HighPart, d.AdapterLuid.LowPart));
            }
        }
    }
    out
}

/// ANGLE 的 GL_RENDERER → 顯示卡名稱:"ANGLE (AMD, AMD Radeon(TM) Graphics (0x00001638) Direct3D11 …" → "AMD Radeon(TM) Graphics"
pub fn adapter_name(gl_renderer: &str) -> &str {
    let s = gl_renderer.strip_prefix("ANGLE (").and_then(|s| s.split_once(", ")).map_or(gl_renderer, |(_, s)| s);
    let end = [" (0x", " Direct3D"].iter().filter_map(|m| s.find(m)).min().unwrap_or(s.len());
    &s[..end]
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
    fn adapter_names() {
        let amd = "ANGLE (AMD, AMD Radeon(TM) Graphics (0x00001638) Direct3D11 vs_5_0 ps_5_0, D3D11-31.0.21927.6001)";
        assert_eq!(adapter_name(amd), "AMD Radeon(TM) Graphics");
        assert_eq!(adapter_name("ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11, D3D11)"), "Intel(R) UHD Graphics 630");
        assert_eq!(adapter_name("NVIDIA GeForce RTX 4070/PCIe/SSE2"), "NVIDIA GeForce RTX 4070/PCIe/SSE2");
    }

    #[test]
    fn egl_preference() {
        assert!(prefer_egl("d3d11", true, false));
        assert!(!prefer_egl("d3d11", true, true));
        assert!(!prefer_egl("d3d11", false, false));
        assert!(!prefer_egl("opengl", true, false));
    }
}
