//! 介面動畫:長度與開關。跟隨 Windows「協助工具 → 視覺效果 → 動畫效果」,關閉時所有過渡立即完成。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 滑過 / 按下這類最短的過渡
pub const FAST: f32 = 0.10;
/// 出現 / 消失、粗細變化
pub const NORMAL: f32 = 0.15;

/// 0 = 還沒查過、1 = 關、2 = 開
static ENABLED: AtomicU8 = AtomicU8::new(0);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

#[cfg(windows)]
fn system_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};
    let mut on: i32 = 1;
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0) };
    ok == 0 || on != 0
}

#[cfg(not(windows))]
fn system_enabled() -> bool {
    true
}

/// 目前要不要播放介面動畫(系統設定每 2 秒最多重查一次)。`SP_DEBUG_NO_MOTION` 可強制關閉(截圖比對用)
pub fn enabled() -> bool {
    let cached = ENABLED.load(Ordering::Relaxed);
    if let Ok(mut last) = LAST.lock() {
        if cached != 0 && last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return cached == 2;
        }
        *last = Some(Instant::now());
    }
    let on = std::env::var_os("SP_DEBUG_NO_MOTION").is_none() && system_enabled();
    ENABLED.store(if on { 2 } else { 1 }, Ordering::Relaxed);
    on
}

/// 給 `animate_*_with_time` 的秒數:動畫關閉時為 0(立即到位)
pub fn secs(base: f32) -> f32 {
    if enabled() {
        base
    } else {
        0.0
    }
}
