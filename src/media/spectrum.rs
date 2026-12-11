//! 频谱：WASAPI 环回采集默认输出设备 → FFT → 对数频带映射 → 自适应峰值 / 噪声门 /
//! 输出曲线 → 后端与前端两段 attack-release → 共享条值（覆盖层渲染 + 调试窗口）。
//! 23 个参数全部来自 `config::SpectrumTuningParams`（对齐原版 SpectrumTuningSettings），
//! 采集失败 100ms→2s 退避重试，默认输出设备切换后自动重开采集会话。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::config::SpectrumTuningParams;

const FFT_MAX: usize = 2048;
const CAPTURE_RETRY_BASE_MS: u64 = 100;
const CAPTURE_RETRY_MAX_MS: u64 = 2000;
const DEFAULT_DEVICE_CHECK_MS: u64 = 2000;

/// 前端平滑后的条值 0.0..=1.0（渲染与调试窗口读取）
static BARS: Mutex<Vec<f32>> = Mutex::new(Vec::new());
/// 后端归一化后的条值（调试窗口看裸数据）
static RAW_BARS: Mutex<Vec<f32>> = Mutex::new(Vec::new());
static SAMPLE_RATE: Mutex<u32> = Mutex::new(48_000);
static STARTED: AtomicBool = AtomicBool::new(false);
/// 暂停时条值回落（main/ui 在播放状态变化时调用 `set_playing`）。
static PLAYING: AtomicBool = AtomicBool::new(false);
static DISPLAY_DEMAND: AtomicBool = AtomicBool::new(false);
static DEBUG_DEMAND: AtomicBool = AtomicBool::new(false);
static SETTINGS_DEMAND: AtomicBool = AtomicBool::new(false);
use crate::playback_state::{CAPTURE_THREAD, wake_capture};

// ohmyrust:allow RAW_BOOL_PARAM reason="镜像 AtomicBool 存储的 setter，bool 即存储表示"
pub fn set_display_demand(value: bool) {
    if DISPLAY_DEMAND.swap(value, Ordering::Relaxed) != value { wake_capture(); }
}
// ohmyrust:allow RAW_BOOL_PARAM reason="镜像 AtomicBool 存储的 setter，bool 即存储表示"
pub fn set_settings_demand(value: bool) {
    if SETTINGS_DEMAND.swap(value, Ordering::Relaxed) != value { wake_capture(); }
}
fn capture_needed() -> bool {
    crate::performance::capture_needed(crate::performance::CaptureInputs {
        preview: DEBUG_DEMAND.load(Ordering::Relaxed) || SETTINGS_DEMAND.load(Ordering::Relaxed),
        displayed: DISPLAY_DEMAND.load(Ordering::Relaxed),
        playing: PLAYING.load(Ordering::Relaxed),
        visible: crate::playback_state::LYRICS_VISIBLE.load(Ordering::Relaxed) && !crate::playback_state::TASKBAR_HIDDEN.load(Ordering::Relaxed),
    })
}

/// 自适应峰值持有量（原版 _adaptivePeak）。
static ADAPTIVE_PEAK: Mutex<f64> = Mutex::new(0.06);

/// 播放状态变化：暂停时停止取频谱并让条值平滑回落到 0。
// ohmyrust:allow RAW_BOOL_PARAM reason="镜像 AtomicBool 存储的 setter，bool 即存储表示"
pub fn set_playing(playing: bool) {
    if PLAYING.swap(playing, Ordering::SeqCst) != playing { wake_capture(); }
}

/// 前端视觉参数（最小条高 px / 条高范围 px / 不透明度）供覆盖层渲染使用。
pub fn bar_style() -> (f32, f32, f32) {
    let t = crate::config::spectrum_params();
    (
        t.min_bar_height as f32,
        t.bar_height_range as f32,
        t.bar_opacity as f32,
    )
}

/// 应用启动时调用：拉起采集线程（失败只打日志，条值保持空——渲染层自然隐藏）。
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("spectrum-capture".into())
        .spawn(|| {
            let _ = CAPTURE_THREAD.set(std::thread::current());
            let mut backoff = CAPTURE_RETRY_BASE_MS;
            loop {
                while !capture_needed() {
                    // 停采时复用 decay_silence 的前端 fall 平滑回落，全部吸附为 0 后才清空并长 park，
                    // 与预览路径（process_frame 暂停分支）的回落手感一致。
                    let has_bar = {
                        let bars = BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        bars.iter().any(|value| *value > 0.0)
                    };
                    if has_bar {
                        decay_silence();
                        std::thread::park_timeout(std::time::Duration::from_millis(33));
                    } else {
                        BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
                        RAW_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
                        std::thread::park_timeout(std::time::Duration::from_secs(2));
                    }
                }
                match run_capture_session() {
                    Ok(()) => backoff = CAPTURE_RETRY_BASE_MS,
                    Err(e) => {
                        eprintln!("[spectrum] capture session failed: {e}");
                        backoff = (backoff * 2).min(CAPTURE_RETRY_MAX_MS);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(backoff));
            }
        });
    // 采集线程拉不起来时只记录原因：条值保持为空，渲染层自然隐藏频谱。
    if let Err(error) = spawned {
        crate::log_warn!("spawn spectrum capture thread: {error}");
    }
}

/// 平滑后的条值快照。
pub fn bars() -> Vec<f32> {
    BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// 频谱是否有可见信号。静音或衰减到底时不值得按频谱帧率重绘。
pub fn has_signal() -> bool {
    BARS.lock().map(|bars| bars.iter().any(|value| *value > VISIBLE_BAR)).unwrap_or(false)
}

/// 视为可见的条值下限。
const VISIBLE_BAR: f32 = 0.01;

/// 调试窗口：(采样率, 平滑条值, 原始条值)。
pub fn debug_snapshot() -> (u32, Vec<f32>, Vec<f32>) {
    (
        *SAMPLE_RATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
        BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
        RAW_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
    )
}

/// 当前参数（已经按原版 ApplyTuning 的规则钳制）。
fn tuning() -> SpectrumTuningParams {
    crate::config::spectrum_params()
}

// ===== 采集 =====

fn current_default_device_id() -> anyhow::Result<String> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    // SAFETY: COM is already initialized on this capture thread, and CoCreateInstance returns an owned, reference-counted IMMDeviceEnumerator; each interface method returns HRESULT-checked Results, and the PWSTR from GetId is released with CoTaskMemFree immediately after being copied.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let id = device.GetId()?;
        // PWSTR 由 COM 分配；调用方负责释放，失败时留空（跳过本次切换检测）。
        let text = id.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(id.0 as *const std::ffi::c_void));
        Ok(text)
    }
}

fn run_capture_session() -> anyhow::Result<()> {
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    // windows 0.61：CoInitializeEx 返回 HRESULT
    // SAFETY: `CoInitializeEx` only associates this thread with a COM apartment and dereferences no pointers here; the HRESULT is converted to `Result`, and a failure exits via `?` before any matching `CoUninitialize` is armed.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    struct ComSession;
    impl Drop for ComSession {
        fn drop(&mut self) {
            // SAFETY: `CoUninitialize` is this thread's counterpart to the successful `CoInitializeEx` above, runs exactly once because `_com` is a single stack value whose drop runs on the same thread, and takes no pointers at all.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
    let _com = ComSession;

    // SAFETY: Every Win32 call in this block is HRESULT/`Result`-checked and keeps its pointers scoped: `GetMixFormat` returns a unique CoTaskMem block that is dereferenced only while alive and freed once, `GetBuffer` reports `frames[0]` frames of `channels` samples and is read only when the format is float, non-silent and non-null (`n * channels` stays inside that region), and each successful `GetBuffer` is matched by one `ReleaseBuffer` before the next.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let active_device_id = device.GetId().ok().map(|id| {
            let text = id.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(id.0 as *const std::ffi::c_void));
            text
        });
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

        let format_ptr = client.GetMixFormat()?;
        let format = &*format_ptr;
        let sample_rate = format.nSamplesPerSec;
        let channels = format.nChannels.max(1);
        // 只有 32 位 IEEE 浮点才能按 f32 解释采样。EXTENSIBLE（0xFFFE）的 SubFormat
        // 也可能是 16 位 PCM，若仍按 4 字节/采样读取会越界访问音频缓冲。
        let is_float = format.wBitsPerSample == 32
            && (format.wFormatTag == 3 // WAVE_FORMAT_IEEE_FLOAT
                || format.wFormatTag == 0xFFFE); // WAVE_FORMAT_EXTENSIBLE
        if !is_float {
            let (tag, bits) = (format.wFormatTag, format.wBitsPerSample);
            eprintln!("[spectrum] unsupported mix format (tag={tag}, bits={bits}), falling back to silence");
        }
        *SAMPLE_RATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = sample_rate;

        // 200ms 环回缓冲
        let initialized = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            0x0002_0000, // AUDCLNT_STREAMFLAGS_LOOPBACK
            2_000_000,
            0,
            format,
            None,
        );
        windows::Win32::System::Com::CoTaskMemFree(Some(format_ptr as *const _));
        initialized?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        let mut ring = [0.0f32; FFT_MAX];
        let mut ring_pos: usize = 0;
        let mut ring_len: usize = 0;
        let mut fft_input = [0.0f32; FFT_MAX];
        let mut last_process = Instant::now();
        let mut next_device_check = Instant::now()
            + std::time::Duration::from_millis(DEFAULT_DEVICE_CHECK_MS);

        loop {
            if !capture_needed() { client.Stop()?; break; }
            // 尽力而为的设备切换检测：默认输出设备变了就结束本会话，外层退避后重开。
            if Instant::now() >= next_device_check {
                next_device_check = Instant::now()
                    + std::time::Duration::from_millis(DEFAULT_DEVICE_CHECK_MS);
                if let (Some(active), Some(current)) =
                    (active_device_id.as_deref(), current_default_device_id().ok())
                {
                    if !active.is_empty()
                        && !current.is_empty()
                        && !active.eq_ignore_ascii_case(&current)
                    {
                        eprintln!("[spectrum] default render device changed, restarting capture");
                        break;
                    }
                }
            }

            // windows 0.61：GetNextPacketSize 直接返回 Result<u32>
            if capture.GetNextPacketSize()? == 0 {
                // With no new audio samples, do not repeat an FFT over the stale ring buffer.
                if last_process.elapsed() >= std::time::Duration::from_millis(33) { decay_silence(); last_process = Instant::now(); }
                std::thread::sleep(std::time::Duration::from_millis(25));
                continue;
            }
            let mut data = std::ptr::null_mut::<u8>();
            let mut frames = [0u32; 1];
            let mut flags = [0u32; 1];
            capture.GetBuffer(
                &mut data,
                frames.as_mut_ptr(),
                flags.as_mut_ptr(),
                None,
                None,
            )?;
            let n = frames[0] as usize;
            if n > 0 && is_float && flags[0] & 2 == 0 && !data.is_null() {
                let samples = std::slice::from_raw_parts(data as *const f32, n * channels as usize);
                // 多声道下混单声道并直接写入固定容量环形缓冲，避免 Vec::drain 搬移
                let inv_ch = 1.0 / f32::from(channels);
                for chunk in samples.chunks_exact(channels as usize) {
                    let sum: f32 = chunk.iter().sum();
                    ring[ring_pos] = sum * inv_ch;
                    ring_pos = (ring_pos + 1) % FFT_MAX;
                    if ring_len < FFT_MAX {
                        ring_len += 1;
                    }
                }
                let params = tuning();
                let interval = std::time::Duration::from_millis(params.update_interval_ms.max(16) as u64);
                let window = (params.sample_window.max(512) as usize).min(FFT_MAX);
                if last_process.elapsed() >= interval && ring_len >= window {
                    let start = (ring_pos + FFT_MAX - window) % FFT_MAX;
                    let first = (FFT_MAX - start).min(window);
                    fft_input[..first].copy_from_slice(&ring[start..start + first]);
                    if first < window {
                        fft_input[first..window].copy_from_slice(&ring[..window - first]);
                    }
                    process_frame(&fft_input[..window], sample_rate);
                    last_process = Instant::now();
                }
            }
            if n > 0 && (flags[0] & 2 != 0 || data.is_null()) && last_process.elapsed() >= std::time::Duration::from_millis(33) { decay_silence(); last_process = Instant::now(); }
            capture.ReleaseBuffer(n as u32)?;
        }
    }
    Ok(())
}

// ===== FFT + 频带映射 =====

/// 原地迭代 radix-2 FFT（f32 复数对）。
fn fft_inplace(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two());
    // 位反转
    let mut j = 0usize;
    for i in 0..n {
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
        let mut m = n >> 1;
        while m > 0 && j & m != 0 {
            j ^= m;
            m >>= 1;
        }
        j |= m;
    }
    // 蝶形
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut start = 0;
        while start < n {
            let mut cwr = 1.0f32;
            let mut cwi = 0.0f32;
            for k in 0..len / 2 {
                let i0 = start + k;
                let i1 = i0 + len / 2;
                let (tr, ti) = (
                    re[i1] * cwr - im[i1] * cwi,
                    re[i1] * cwi + im[i1] * cwr,
                );
                re[i1] = re[i0] - tr;
                im[i1] = im[i0] - ti;
                re[i0] += tr;
                im[i0] += ti;
                let (ncr, nci) = (cwr * wr - cwi * wi, cwr * wi + cwi * wr);
                cwr = ncr;
                cwi = nci;
            }
            start += len;
        }
        len <<= 1;
    }
}

#[derive(Default)]
struct FftWorkspace { re: Vec<f32>, im: Vec<f32>, hann: Vec<f32>, mags: Vec<f32> }
impl FftWorkspace {
    fn calculate(&mut self, samples: &[f32]) -> &[f32] {
        let n = samples.len();
        if self.hann.len() != n {
            self.hann = (0..n).map(|i| if n > 1 { 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (n-1) as f32).cos()) } else { 1.0 }).collect();
            self.re.resize(n, 0.0); self.im.resize(n, 0.0); self.mags.resize(n/2+1, 0.0);
        }
        for ((target, sample), weight) in self.re.iter_mut().zip(samples).zip(&self.hann) { *target = sample * weight; }
        self.im.fill(0.0);
        fft_inplace(&mut self.re, &mut self.im);
        let scale = 2.0 / n.max(1) as f32;
        self.mags[0] = 0.0;
        for (i, mag) in self.mags.iter_mut().enumerate().skip(1) { *mag = (self.re[i]*self.re[i]+self.im[i]*self.im[i]).sqrt()*scale; }
        &self.mags
    }
}
thread_local! { static FFT_WORKSPACE: std::cell::RefCell<FftWorkspace> = std::cell::RefCell::new(FftWorkspace::default()); }

/// 几何频带边界（含频率分布偏置 exponent = 2^bias，对齐原版 CalculateBars）。
fn band_edges(count: usize, min_f: f64, max_f: f64, bias: f64) -> Vec<(f64, f64)> {
    let exponent = 2f64.powf(bias.clamp(-1.0, 1.0));
    let ratio = (max_f / min_f.max(1.0)).max(1.0001);
    (0..count)
        .map(|band| {
            let start = (band as f64 / count as f64).powf(exponent);
            let end = ((band + 1) as f64 / count as f64).powf(exponent);
            (min_f * ratio.powf(start), min_f * ratio.powf(end))
        })
        .collect()
}

#[derive(PartialEq)]
struct BandPlanKey {
    bins: usize,
    sample_rate: u32,
    count: usize,
    min_frequency: f64,
    max_frequency: f64,
    bias: f64,
    weight_base: f64,
    weight_slope: f64,
    low_gain: f64,
    gain_step: f64,
}

struct PlannedBand { bins: std::ops::Range<usize>, gain: f32 }

#[derive(Default)]
struct BackendWorkspace {
    key: Option<BandPlanKey>,
    bands: Vec<PlannedBand>,
    weights: Vec<f64>,
    output: [f32; 32],
}

impl BackendWorkspace {
    fn prepare(&mut self, bins: usize, sample_rate: u32, t: &SpectrumTuningParams) {
        let key = BandPlanKey {
            bins, sample_rate, count: t.bar_count.clamp(8, 32) as usize,
            min_frequency: t.min_frequency, max_frequency: t.max_frequency,
            bias: t.frequency_distribution_bias, weight_base: t.frequency_weight_base,
            weight_slope: t.frequency_weight_slope, low_gain: t.low_band_gain,
            gain_step: t.band_gain_step,
        };
        if self.key.as_ref() == Some(&key) { return; }
        let nyquist = (f64::from(sample_rate) / 2.0).max(1000.0);
        let max_available = 20_000.0f64.min(nyquist * 0.92);
        let max_f = t.max_frequency.clamp(t.min_frequency + 1.0, max_available.max(t.min_frequency + 1.0));
        let min_f = t.min_frequency.clamp(20.0, max_f - 1.0).min(max_f - 1.0);
        let fft_len = (bins.saturating_sub(1) * 2).max(1) as f64;
        self.weights.clear();
        self.weights.extend((0..bins).map(|bin| {
            let freq = bin as f64 * f64::from(sample_rate) / fft_len;
            (t.frequency_weight_base + (freq.max(2.0) / min_f).log2() * t.frequency_weight_slope).max(0.75)
        }));
        self.bands.clear();
        for (band, (start_f, end_f)) in band_edges(key.count, min_f, max_f, key.bias).into_iter().enumerate() {
            let start = ((start_f * fft_len / f64::from(sample_rate)).floor() as usize).max(1).min(bins);
            let end = (((end_f * fft_len / f64::from(sample_rate)).ceil() as usize)
                .min(bins.saturating_sub(1)) + 1).min(bins).max(start);
            self.bands.push(PlannedBand {
                bins: start..end, gain: (t.low_band_gain + band as f64 * t.band_gain_step) as f32,
            });
        }
        self.key = Some(key);
    }

    /// Retains mapping and buffers; peak/noise/curve parameters still apply every frame.
    fn calculate(&mut self, mags: &[f32], sample_rate: u32, t: &SpectrumTuningParams,
                 adaptive_peak: &mut f64) -> &[f32] {
        self.prepare(mags.len(), sample_rate, t);
        let count = self.bands.len();
        let output = &mut self.output[..count];
        output.fill(0.0);
        let mut peak = 0.0f32;
        for (value, band) in output.iter_mut().zip(&self.bands) {
            if band.bins.is_empty() { continue; }
            let mut weighted = 0.0f64;
            for bin in band.bins.clone() { weighted += f64::from(mags[bin]) * self.weights[bin]; }
            *value = (weighted / band.bins.len() as f64) as f32 * band.gain;
            peak = peak.max(*value);
        }
        *adaptive_peak = f64::from(peak).max(*adaptive_peak * t.peak_decay).clamp(t.peak_floor, t.peak_ceiling);
        let denom = adaptive_peak.max(1e-6);
        let noise_floor = t.noise_floor as f32;
        for value in output.iter_mut() {
            let normalized = (*value / denom as f32).clamp(0.0, 1.35);
            let gated = (normalized - noise_floor).max(0.0) / (1.0 - noise_floor).max(0.001);
            *value = gated.powf(t.output_curve as f32).clamp(0.0, 1.0);
        }
        output
    }
}
thread_local! { static BACKEND_WORKSPACE: std::cell::RefCell<BackendWorkspace> = std::cell::RefCell::new(BackendWorkspace::default()); }

#[cfg(test)]
fn backend_bars(mags: &[f32], sample_rate: u32, t: &SpectrumTuningParams, adaptive_peak: &mut f64) -> Vec<f32> {
    BackendWorkspace::default().calculate(mags, sample_rate, t, adaptive_peak).to_vec()
}

/// 前端 attack-release（原版 WebView 的 rise/fall，本实现直接作用于发布条值）。
fn smooth_bars(current: &mut Vec<f32>, target: &[f32], rise: f64, fall: f64) {
    if current.len() != target.len() {
        current.resize(target.len(), 0.0);
    }
    // 减少动效时跳过平滑、直接取目标值；<0.001 的吸附对两条路径统一保留。
    let reduced_motion = crate::playback_state::REDUCED_MOTION.load(Ordering::SeqCst);
    for (value, goal) in current.iter_mut().zip(target.iter()) {
        if reduced_motion {
            *value = *goal;
        } else {
            let k = if *goal > *value { rise } else { fall };
            *value += (*goal - *value) * k as f32;
        }
    }
    for value in current.iter_mut() {
        if *value < 0.001 { *value = 0.0; }
    }
}

/// 一帧 FFT → 后端归一化 → 前端 attack-release → 发布。
fn decay_silence() {
    let t = tuning();
    let count = t.bar_count.clamp(8,32) as usize;
    let zero = [0.0; 32];
    let mut raw = RAW_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()); raw.resize(count,0.0); raw.fill(0.0); drop(raw);
    let mut bars = BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    smooth_bars(&mut bars, &zero[..count], t.frontend_rise, t.frontend_fall);
    for value in bars.iter_mut() { if *value < 0.001 { *value = 0.0; } }
}

fn process_frame(samples: &[f32], sample_rate: u32) {
    let t = tuning();
    let count = t.bar_count.clamp(8, 32) as usize;
    let mut adaptive = *ADAPTIVE_PEAK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    if !PLAYING.load(Ordering::SeqCst) && !DEBUG_DEMAND.load(Ordering::Relaxed) && !SETTINGS_DEMAND.load(Ordering::Relaxed) {
        // 暂停回落：清零原始值，条值按前端 fall 平滑归零，不跑 FFT。
        adaptive = t.peak_initial.max(t.peak_floor);
        let zero = [0.0f32; 32];
        let zeros = &zero[..count];
        let mut raw = RAW_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        raw.resize(count, 0.0); raw.fill(0.0); drop(raw);
        let mut bars = BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        smooth_bars(&mut bars, zeros, t.frontend_rise, t.frontend_fall);
        drop(bars);
        *ADAPTIVE_PEAK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = adaptive;
        return;
    }

    FFT_WORKSPACE.with(|fft| {
        let mut fft = fft.borrow_mut();
        let mags = fft.calculate(samples);
        BACKEND_WORKSPACE.with(|backend| {
            let mut backend = backend.borrow_mut();
            let output = backend.calculate(mags, sample_rate, &t, &mut adaptive);
            let mut raw = RAW_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            raw.resize(output.len(), 0.0); raw.copy_from_slice(output); drop(raw);
            smooth_bars(&mut BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), output, t.frontend_rise, t.frontend_fall);
        });
    });
    *ADAPTIVE_PEAK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = adaptive;
}

// ===== 频谱调试窗口（托盘"频谱调试"，原版 SpectrumTuningWindow 对位） =====

use gpui_kit as gpui;
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::{
    px, rgb, size, AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, TitlebarOptions, WindowBounds, WindowKind, WindowOptions,
};

use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};

use crate::config::SpectrumParam;

struct SpectrumDebug {
    /// 23 个参数滑杆，按原版分组渲染；全部直接写回 config 并推进 revision。
    sliders: Vec<(SpectrumParam, Entity<SliderState>)>,
    _refresh_task: gpui::Task<()>,
}

impl Drop for SpectrumDebug {
    fn drop(&mut self) { DEBUG_DEMAND.store(false, Ordering::Relaxed); wake_capture(); }
}

static mut DEBUG_HANDLE: Option<gpui::AnyWindowHandle> = None;

impl SpectrumDebug {
    fn new(window: &mut gpui::Window, cx: &mut Context<Self>) -> Self {
        DEBUG_DEMAND.store(true, Ordering::Relaxed);
        wake_capture();
        let cfg = crate::config::peek(|c| c.clone());
        let mut sliders = Vec::new();
        for param in crate::config::SPECTRUM_PARAMS {
            let (min, max, step) = param.range();
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(min as f32)
                    .max(max as f32)
                    .step(step as f32)
            });
            slider.update(cx, |s, cx| {
                s.set_value(
                    SliderValue::Single(param.value(&cfg) as f32),
                    window,
                    cx,
                );
            });
            cx.subscribe(&slider, move |_, _, ev: &SliderEvent, cx| {
                if let Some(v) = slider_end(ev) {
                    crate::config::set_spectrum_param(param, f64::from(v));
                    cx.notify();
                }
            })
            .detach();
            sliders.push((param, slider));
        }

        // 调试窗口自刷新（渲染条形预览 + 数值行）
        let refresh_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() { break; }
            }
        });

        Self { sliders, _refresh_task: refresh_task }
    }
}

fn slider_end(ev: &SliderEvent) -> Option<f32> {
    match ev {
        SliderEvent::Change(v) | SliderEvent::Release(v) => Some(v.end()),
    }
}

fn slider_row(label: &str, slider: &Entity<SliderState>, value_text: String) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            gpui::div()
                .w(px(88.0))
                .flex_none()
                .text_size(px(12.0))
                .child(crate::i18n::text(label)),
        )
        .child(gpui::div().flex_1().min_w(px(96.0)).child(gpui_kit::component::slider::Slider::new(slider).w_full()))
        .child(
            gpui::div()
                .w(px(72.0))
                .flex_none()
                .text_size(px(11.0))
                .text_color(rgb(0x64748B))
                .child(value_text),
        )
        .into_any_element()
}

impl Render for SpectrumDebug {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        _window.set_window_title(&crate::i18n::text("频谱调试"));
        crate::overlay::apply_native_icon(&crate::i18n::text("频谱调试"));
        use crate::config;
        let cfg = config::peek(|c| c.clone());
        let tuned = config::spectrum_params();
        let (_rate, values, raws) = debug_snapshot();

        let mut col = gpui::div()
            .id("spectrum-debug-scroll")
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .p_4()
            .overflow_y_scroll()
            .bg(rgb(0x0A0A0A))
            .text_color(rgb(0xF8FAFC))
            .font_family(crate::fonts::family());

        col = col.child(
            gpui::div()
                .text_size(px(14.0))
                .text_color(rgb(0x34D399))
                .child(crate::i18n::text(format!(
                    "频谱调试 · {} 条 / {} Hz - {} Hz / {:.0}ms",
                    tuned.bar_count, tuned.min_frequency as u32,
                    tuned.max_frequency as u32, tuned.update_interval_ms
                ))),
        );
        col = col.child(
            gpui::div()
                .text_size(px(10.5))
                .text_color(rgb(0x94A3B8))
                .child("23 项参数与设置页「频谱调参」共用，改动自动保存并即时生效。"),
        );

        let mut group = "";
        for (param, slider) in &self.sliders {
            if param.group() != group {
                group = param.group();
                col = col.child(
                    gpui::div()
                        .mt_1()
                        .text_size(px(11.5))
                        .text_color(rgb(0x34D399))
                        .child(group.to_string()),
                );
            }
            let value = param.value(&cfg);
            col = col.child(slider_row(
                param.label(),
                slider,
                format!("{value:.4}").trim_end_matches('0').trim_end_matches('.').to_string(),
            ));
        }

        // 条形预览（canvas 手绘，1:1 展示当前条值；canvas 需 'static，数据克隆进闭包）
        let preview_values = values.clone();
        let preview = gpui::canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                let h = f32::from(bounds.size.height);
                let w = f32::from(bounds.size.width);
                let n = preview_values.len().max(1);
                let bw = w / n as f32;
                for (i, v) in preview_values.iter().enumerate() {
                    let bh = (v * h).max(2.0);
                    window.paint_quad(gpui::fill(
                        gpui::Bounds {
                            origin: gpui::point(
                                bounds.origin.x + gpui::px(i as f32 * bw + 1.0),
                                bounds.origin.y + gpui::px(h - bh),
                            ),
                            size: gpui::size(gpui::px(bw - 2.0), gpui::px(bh)),
                        },
                        gpui::rgba(0x34D399E6),
                    ));
                }
            },
        )
        .h(px(120.0))
        .w_full()
        .rounded(px(6.0))
        .bg(rgb(0x141414));
        col = col.child(preview);

        // 数值行（平滑值/原始值 对照，调试用）
        for (i, (v, r)) in values.iter().zip(raws.iter()).enumerate() {
            if i >= 32 {
                break;
            }
            col = col.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .font_family("Consolas")
                    .text_size(px(10.5))
                    .child(
                        gpui::div()
                            .w(px(40.0))
                            .text_color(rgb(0x64748B))
                            .child(format!("#{:<2}", i + 1)),
                    )
                    .child(
                        gpui::div()
                            .w(px(90.0))
                            .child(crate::i18n::text(format!("平滑 {:.3}", v))),
                    )
                    .child(
                        gpui::div()
                            .w(px(90.0))
                            .text_color(rgb(0x94A3B8))
                            .child(crate::i18n::text(format!("原始 {:.3}", r))),
                    ),
            );
        }

        col.into_any_element()
    }
}

/// 打开/关闭频谱调试窗口（托盘命令 31）。
pub fn toggle_debug_window(cx: &mut gpui::App) {
    // SAFETY: `DEBUG_HANDLE` is only ever read or written by this function, which runs solely on the gpui foreground thread from tray/button event handlers, so no other thread can alias it; `.copied()` leaves no reference behind.
    let existing = unsafe {
        #[expect(static_mut_refs, reason = "the debug HANDLE is read once on the UI thread and copied out before the guard drops")]
        DEBUG_HANDLE.as_ref().copied()
    };
    if let Some(handle) = existing {
        if handle.update(cx, |_, window, _| window.remove_window()).is_ok() {
            // SAFETY: Clearing the same `static mut DEBUG_HANDLE` on the gpui foreground thread; the window was just removed successfully, and `AnyWindowHandle` is a plain `Copy` id that owns no resource to double-free.
            unsafe { DEBUG_HANDLE = None };
            return;
        }
    }
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(420.0), px(620.0)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("频谱调试".into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        is_resizable: true,
        window_min_size: Some(size(px(340.0), px(400.0))),
        ..Default::default()
    };
    if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, |window, cx| {
        cx.new(|cx| SpectrumDebug::new(window, cx))
    }) {
        // SAFETY: Storing the freshly created window handle into the same `static mut DEBUG_HANDLE` from the gpui foreground thread that is the only reader/writer of it, so the write cannot race with any borrow.
        unsafe { DEBUG_HANDLE = Some(handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_workspace_reuses_buffers_and_resolves_the_known_sine_bin() {
        let input: Vec<f32> = (0..512).map(|i| (2.0*std::f32::consts::PI*16.0*i as f32/512.0).sin()).collect();
        let mut workspace = FftWorkspace::default();
        let spectrum = workspace.calculate(&input);
        let peak = spectrum.iter().enumerate().max_by(|a,b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(peak,16);
        assert!((spectrum[16]-0.5).abs() < 0.01);
        let buffers = (workspace.re.as_ptr(), workspace.im.as_ptr(), workspace.hann.as_ptr(), workspace.mags.as_ptr());
        workspace.calculate(&input);
        assert_eq!(buffers, (workspace.re.as_ptr(), workspace.im.as_ptr(), workspace.hann.as_ptr(), workspace.mags.as_ptr()));
    }

    #[test]
    fn fft_of_sine_peaks_at_right_bin() {
        let n = 256;
        let freq_cycles = 16; // bin 16
        let mut re: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq_cycles as f32 * i as f32 / n as f32).sin())
            .collect();
        let mut im = vec![0.0f32; n];
        fft_inplace(&mut re, &mut im);
        let mags: Vec<f32> = (0..n / 2)
            .map(|i| (re[i] * re[i] + im[i] * im[i]).sqrt())
            .collect();
        let peak = mags
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .unwrap();
        assert!(peak == 16 || peak == 15 || peak == 17, "peak bin {peak}");
    }

    #[test]
    fn band_mapping_covers_log_range() {
        let edges = band_edges(8, 28.0, 4000.0, 0.0);
        assert_eq!(edges.len(), 8);
        assert!((edges.first().unwrap().0 - 28.0).abs() < 1e-6);
        assert!((edges.last().unwrap().1 - 4000.0).abs() < 1e-6);
        for pair in edges.windows(2) {
            assert!((pair[0].1 - pair[1].0).abs() < 1e-6);
        }
        // 偏置为正时低频段被压缩、高频段被拉宽（与原版 2^bias 一致）
        let biased = band_edges(8, 28.0, 4000.0, 1.0);
        assert!(biased[0].1 < edges[0].1);
    }

    #[test]
    fn backend_bars_apply_peak_noise_curve_and_bar_count() {
        let mut t = crate::config::clamp_spectrum(&crate::config::Config::default());
        let mags = vec![0.08f32; 1025];
        let mut peak = 0.06;
        let normal = backend_bars(&mags, 48_000, &t, &mut peak);
        assert_eq!(normal.len(), 32);
        assert!(normal.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));

        let mut gated = t;
        gated.noise_floor = 0.25;
        let with_gate = backend_bars(&mags, 48_000, &gated, &mut peak);
        assert!(with_gate.iter().zip(&normal).all(|(a, b)| a <= b));

        let mut curved = t;
        curved.output_curve = 0.25;
        let with_curve = backend_bars(&mags, 48_000, &curved, &mut peak);
        assert!(with_curve.iter().zip(&normal).all(|(a, b)| a >= b));

        t.bar_count = 8;
        t.min_frequency = 20.0;
        t.max_frequency = 20_000.0;
        assert_eq!(backend_bars(&mags, 48_000, &t, &mut peak).len(), 8);
    }

    #[test]
    fn attack_and_release_use_configured_rates() {
        let mut current = vec![0.0f32, 1.0];
        let target = vec![1.0f32, 0.0];
        smooth_bars(&mut current, &target, 0.5, 0.1);
        assert!((current[0] - 0.5).abs() < 1e-6);
        assert!((current[1] - 0.9).abs() < 1e-6);
    }
}
