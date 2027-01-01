//! 即時音訊頻譜分析器(供音樂畫面背景「聲波條」使用):
//! - Windows 上使用 WASAPI Loopback(IAudioClient + AUDCLNT_STREAMFLAGS_LOOPBACK)非侵入式擷取正在播放的音訊
//! - 以 2048 點 Hann 視窗 + Radix-2 FFT 計算即時頻譜,依對數頻率切分為 48 個頻段(35 Hz ~ 16 kHz)
//! - 只在音樂畫面使用「聲波條」且播放中時在背景執行;停用或關閉程式時自動停止釋放

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BANDS: usize = 48;
const FFT_SIZE: usize = 2048;

struct Shared {
    bands: [f32; BANDS],
    active: bool,
}

pub struct SpectrumHandle {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
}

impl SpectrumHandle {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared {
            bands: [0.0; BANDS],
            active: false,
        }));
        let stop_bg = stop.clone();
        let shared_bg = shared.clone();
        let _ = std::thread::Builder::new().name("spectrum".into()).spawn(move || {
            capture_loop(stop_bg, shared_bg);
        });
        Self { stop, shared }
    }

    /// 讀取最新 48 頻段強度(0..1)。回傳 true 表示有即時頻譜資料
    pub fn read(&self, out: &mut [f32; BANDS]) -> bool {
        let Ok(g) = self.shared.lock() else { return false };
        if g.active {
            *out = g.bands;
            true
        } else {
            false
        }
    }
}

impl Drop for SpectrumHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---- Radix-2 FFT 與對數頻段能量計算 -----------------------------------------

/// 原地 Radix-2 Cooley-Tukey FFT(`re.len() == im.len()` 必須是 2 的冪次)
fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    // 位元反轉排列
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -std::f32::consts::TAU / len as f32;
        let (wlen_r, wlen_i) = (ang.cos(), ang.sin());
        let mut i = 0;
        while i < n {
            let (mut wr, mut wi) = (1.0f32, 0.0f32);
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }
}

fn hann_window() -> &'static [f32; FFT_SIZE] {
    static HANN: std::sync::OnceLock<[f32; FFT_SIZE]> = std::sync::OnceLock::new();
    HANN.get_or_init(|| {
        let mut w = [0.0f32; FFT_SIZE];
        let denom = (FFT_SIZE - 1) as f32;
        for (i, slot) in w.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / denom).cos());
        }
        w
    })
}

type BinCache = Option<(u32, [(usize, usize); BANDS])>;

fn band_bins(sample_rate: f32) -> [(usize, usize); BANDS] {
    static CACHE: std::sync::OnceLock<Mutex<BinCache>> = std::sync::OnceLock::new();
    let key = sample_rate.to_bits();
    let cell = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cell.lock() {
        if let Some((k, bins)) = *g {
            if k == key {
                return bins;
            }
        }
    }
    let nyquist = (sample_rate * 0.5).max(8000.0);
    let f_min = 35.0f32;
    let f_max = 16000.0f32.min(nyquist * 0.95);
    let ratio = f_max / f_min;
    let bin_hz = sample_rate.max(8000.0) / FFT_SIZE as f32;
    let half = FFT_SIZE / 2;
    let mut bins = [(1usize, 2usize); BANDS];
    for (b, slot) in bins.iter_mut().enumerate() {
        let f0 = f_min * ratio.powf(b as f32 / BANDS as f32);
        let f1 = f_min * ratio.powf((b + 1) as f32 / BANDS as f32);
        let k0 = ((f0 / bin_hz).floor() as usize).clamp(1, half - 1);
        let k1 = ((f1 / bin_hz).ceil() as usize).clamp(k0 + 1, half);
        *slot = (k0, k1);
    }
    if let Ok(mut g) = cell.lock() {
        *g = Some((key, bins));
    }
    bins
}

/// 將 2048 點單聲道 PCM(-1..1)轉為 48 個對數頻段(35 Hz ~ 16 kHz)的 0..1 強度
pub fn compute_bands(samples: &[f32; FFT_SIZE], sample_rate: f32) -> [f32; BANDS] {
    let mut re = [0.0f32; FFT_SIZE];
    let mut im = [0.0f32; FFT_SIZE];
    let hann = hann_window();
    for i in 0..FFT_SIZE {
        re[i] = samples[i] * hann[i];
    }
    fft_in_place(&mut re, &mut im);

    let bins = band_bins(sample_rate);
    let scale = 2.0 / (FFT_SIZE as f32 * 0.5); // Hann 視窗補償

    let mut out = [0.0f32; BANDS];
    for (b, slot) in out.iter_mut().enumerate() {
        let (k0, k1) = bins[b];
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for k in k0..k1 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * scale;
            sum_sq += mag * mag;
            if mag > peak {
                peak = mag;
            }
        }
        let rms = (sum_sq / (k1 - k0) as f32).sqrt();
        // 混合均方根與峰值,並加上溫和的高頻聽感補償(+3 dB/octave 左右)
        let combined = rms * 0.65 + peak * 0.35;
        let db = 20.0 * (combined.max(1e-6)).log10();
        let tilt = (b as f32 / BANDS as f32) * 10.0;
        *slot = ((db + 58.0 + tilt) / 52.0).clamp(0.0, 1.0);
    }
    out
}

// ---- Windows WASAPI Loopback 擷取 -------------------------------------------

#[cfg(windows)]
fn capture_loop(stop: Arc<AtomicBool>, shared: Arc<Mutex<Shared>>) {
    use windows::Win32::System::Com::*;

    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let mut ring = [0.0f32; FFT_SIZE];
    let mut ring_pos = 0usize;

    while !stop.load(Ordering::Relaxed) {
        if let Err(()) = run_wasapi_session(&stop, &shared, &mut ring, &mut ring_pos) {
            if let Ok(mut g) = shared.lock() {
                g.active = false;
            }
            for _ in 0..25 {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    if com_ok {
        unsafe {
            CoUninitialize();
        }
    }
}

#[cfg(windows)]
fn run_wasapi_session(stop: &AtomicBool, shared: &Mutex<Shared>, ring: &mut [f32; FFT_SIZE], ring_pos: &mut usize) -> Result<(), ()> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;

    const WAVE_FORMAT_PCM_TAG: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
    // KSDATAFORMAT_SUBTYPE_PCM & KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    const SUBTYPE_PCM: windows::core::GUID = windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    const SUBTYPE_IEEE_FLOAT: windows::core::GUID = windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|_| ())?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|_| ())?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|_| ())?;
        let pwfx = client.GetMixFormat().map_err(|_| ())?;
        if pwfx.is_null() {
            return Err(());
        }
        let wf = std::ptr::read_unaligned(pwfx);
        let channels = wf.nChannels.max(1) as usize;
        let sample_rate = wf.nSamplesPerSec.max(8000) as f32;
        let bits = wf.wBitsPerSample;
        let ext_sub = if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG && wf.cbSize >= 22 {
            let ext = std::ptr::read_unaligned(pwfx as *const WAVEFORMATEXTENSIBLE);
            Some(ext.SubFormat)
        } else {
            None
        };
        let is_float = (wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32) || (ext_sub == Some(SUBTYPE_IEEE_FLOAT) && bits == 32);
        let is_i16 = (wf.wFormatTag == WAVE_FORMAT_PCM_TAG || ext_sub == Some(SUBTYPE_PCM)) && bits == 16;

        let init_res = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 200_000, 0, pwfx, None);
        CoTaskMemFree(Some(pwfx as *const _));
        init_res.map_err(|_| ())?;

        let capture: IAudioCaptureClient = client.GetService().map_err(|_| ())?;
        client.Start().map_err(|_| ())?;

        if let Ok(mut g) = shared.lock() {
            g.active = true;
        }

        let mut linear = [0.0f32; FFT_SIZE];
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(16));
            let mut got_audio = false;
            loop {
                let pkt = match capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => {
                        let _ = client.Stop();
                        return Err(());
                    }
                };
                if pkt == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if capture.GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None).is_err() {
                    let _ = client.Stop();
                    return Err(());
                }
                let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();
                let nframes = frames as usize;
                if silent {
                    for _ in 0..nframes {
                        ring[*ring_pos] = 0.0;
                        *ring_pos = (*ring_pos + 1) % FFT_SIZE;
                    }
                } else if is_float {
                    if let Some(byte_len) = nframes.checked_mul(channels).and_then(|n| n.checked_mul(4)) {
                        let bytes = std::slice::from_raw_parts(data_ptr, byte_len);
                        for frame in bytes.chunks_exact(channels * 4) {
                            let mut sum = 0.0f32;
                            for &ch in frame.as_chunks::<4>().0 {
                                let v = f32::from_ne_bytes(ch);
                                if v.is_finite() {
                                    sum += v;
                                }
                            }
                            ring[*ring_pos] = (sum / channels as f32).clamp(-1.0, 1.0);
                            *ring_pos = (*ring_pos + 1) % FFT_SIZE;
                        }
                    }
                } else if is_i16 {
                    if let Some(byte_len) = nframes.checked_mul(channels).and_then(|n| n.checked_mul(2)) {
                        let bytes = std::slice::from_raw_parts(data_ptr, byte_len);
                        for frame in bytes.chunks_exact(channels * 2) {
                            let mut sum = 0.0f32;
                            for &ch in frame.as_chunks::<2>().0 {
                                sum += i16::from_ne_bytes(ch) as f32 / 32768.0;
                            }
                            ring[*ring_pos] = (sum / channels as f32).clamp(-1.0, 1.0);
                            *ring_pos = (*ring_pos + 1) % FFT_SIZE;
                        }
                    }
                }
                let _ = capture.ReleaseBuffer(frames);
                got_audio = true;
            }
            if got_audio {
                let first = FFT_SIZE - *ring_pos;
                linear[..first].copy_from_slice(&ring[*ring_pos..]);
                linear[first..].copy_from_slice(&ring[..*ring_pos]);
                let bands = compute_bands(&linear, sample_rate);
                if let Ok(mut g) = shared.lock() {
                    g.bands = bands;
                    g.active = true;
                }
            } else {
                // 沒收到封包(靜音時 WASAPI Loopback 會暫停送包):緩慢歸零
                if let Ok(mut g) = shared.lock() {
                    for v in &mut g.bands {
                        *v *= 0.82;
                    }
                }
            }
        }
        let _ = client.Stop();
        Ok(())
    }
}

#[cfg(not(windows))]
fn capture_loop(_stop: Arc<AtomicBool>, _shared: Arc<Mutex<Shared>>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_detects_low_and_high_sine_tones() {
        let sr = 48000.0;
        // 100 Hz 低音正弦波 → 能量集中在低頻(前段)
        let mut low = [0.0f32; FFT_SIZE];
        for (i, v) in low.iter_mut().enumerate() {
            *v = (std::f32::consts::TAU * 100.0 * i as f32 / sr).sin() * 0.8;
        }
        let b_low = compute_bands(&low, sr);
        let low_peak = b_low.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap().0;
        assert!(low_peak < 16, "100Hz peak should be in bass bands, got {low_peak}");
        assert!(b_low[low_peak] > 0.7);

        // 4000 Hz 高音正弦波 → 能量集中在高頻(後段)
        let mut high = [0.0f32; FFT_SIZE];
        for (i, v) in high.iter_mut().enumerate() {
            *v = (std::f32::consts::TAU * 4000.0 * i as f32 / sr).sin() * 0.8;
        }
        let b_high = compute_bands(&high, sr);
        let high_peak = b_high.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap().0;
        assert!(high_peak > 30, "4000Hz peak should be in treble bands, got {high_peak}");
        assert!(b_high[high_peak] > 0.7);

        // 全靜音 → 全部為 0
        let silent = [0.0f32; FFT_SIZE];
        assert!(compute_bands(&silent, sr).iter().all(|&v| v == 0.0));
    }
}
