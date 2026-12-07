//! 螢幕大小相關的建議值(純函式 + 一個查詢主螢幕實體像素高度的函式)。

/// 主螢幕的實體像素高度(程式是 per-monitor DPI aware,所以不會被系統縮放虛擬化);查不到回 0。
pub fn primary_height() -> i32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CYSCREEN};
        // SAFETY: GetSystemMetrics 沒有前置條件。
        unsafe { GetSystemMetrics(SM_CYSCREEN) }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// 依螢幕實體高度推薦的串流畫質上限(≥2160→2160、≥1440→1440,其餘 1080)。
/// 網路不夠時仍由 netstat 的自動降級往下調。
pub fn recommended_stream_quality(screen_h: i32) -> &'static str {
    if screen_h >= 2160 {
        "2160"
    } else if screen_h >= 1440 {
        "1440"
    } else {
        "1080"
    }
}

/// demuxer-max-bytes(MiB):螢幕越大、影片碼率越高,快取也跟著放大(128–256MiB 以前的預設是 64MiB,
/// 這裡只在高解析度螢幕上提高,1080p 以下維持 64MiB)。
pub fn demuxer_max_mib(screen_h: i32) -> u32 {
    if screen_h >= 2160 {
        256
    } else if screen_h >= 1440 {
        128
    } else {
        64
    }
}

/// demuxer-max-back-bytes(MiB),約為前向快取的 3/8(原本 64:24)
pub fn demuxer_back_mib(screen_h: i32) -> u32 {
    demuxer_max_mib(screen_h) * 3 / 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_quality_thresholds() {
        assert_eq!(recommended_stream_quality(0), "1080");
        assert_eq!(recommended_stream_quality(1080), "1080");
        assert_eq!(recommended_stream_quality(1439), "1080");
        assert_eq!(recommended_stream_quality(1440), "1440");
        assert_eq!(recommended_stream_quality(2159), "1440");
        assert_eq!(recommended_stream_quality(2160), "2160");
        assert_eq!(recommended_stream_quality(4320), "2160");
    }

    #[test]
    fn demuxer_sizes_scale_with_screen() {
        assert_eq!((demuxer_max_mib(1080), demuxer_back_mib(1080)), (64, 24));
        assert_eq!((demuxer_max_mib(1440), demuxer_back_mib(1440)), (128, 48));
        assert_eq!((demuxer_max_mib(2160), demuxer_back_mib(2160)), (256, 96));
    }
}
