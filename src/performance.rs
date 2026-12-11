//! Explicit refresh budgets: scan/transition smoothness stays at 60 Hz; static labels have no animation loop.
use std::time::Duration;
/// `lyric_frame_interval` 的命名输入：三个独立状态位用字段名区分，避免位置传参传错顺序。
#[derive(Clone, Copy, Debug, Default)]
pub struct LyricFrameInputs {
    pub transition: bool,
    pub scanning: bool,
    pub playing: bool,
}

pub fn lyric_frame_interval(inputs: LyricFrameInputs) -> Option<Duration> {
    let LyricFrameInputs { transition, scanning, playing } = inputs;
    if transition || (playing && scanning) { Some(Duration::from_micros(16_667)) }
    else if playing { Some(Duration::from_millis(100)) }
    else { None }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_paused_lyrics_do_not_schedule_frames() {
        let inputs = |transition, scanning, playing| LyricFrameInputs { transition, scanning, playing };
        assert_eq!(lyric_frame_interval(inputs(false, true, false)), None);
        assert_eq!(lyric_frame_interval(inputs(false, false, true)), Some(Duration::from_millis(100)));
        assert_eq!(lyric_frame_interval(inputs(true, false, false)), Some(Duration::from_micros(16_667)));
        assert_eq!(lyric_frame_interval(inputs(false, true, true)), Some(Duration::from_micros(16_667)));
    }
}

/// `capture_needed` 的命名输入：四个独立状态位用字段名区分，避免位置传参传错顺序。
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureInputs {
    pub preview: bool,
    pub displayed: bool,
    pub playing: bool,
    pub visible: bool,
}

/// Debug previews explicitly request audio; ordinary playback only captures visible spectrum content.
pub fn capture_needed(inputs: CaptureInputs) -> bool {
    let CaptureInputs { preview, displayed, playing, visible } = inputs;
    preview || (displayed && playing && visible)
}
#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn disabled_hidden_and_paused_spectrum_never_capture() {
        let inputs = |preview, displayed, playing, visible| CaptureInputs { preview, displayed, playing, visible };
        assert!(!capture_needed(inputs(false, false, true, true)));
        assert!(!capture_needed(inputs(false, true, false, true)));
        assert!(!capture_needed(inputs(false, true, true, false)));
        assert!(capture_needed(inputs(false, true, true, true)));
        assert!(capture_needed(inputs(true, false, false, false)));
    }
}

static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn record_frame() {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("TLR_PERF_TRACE").is_some()) {
        FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}
/// `trace_frames` 的命名输入：三个独立状态位用字段名区分，避免位置传参传错顺序。
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceInputs {
    pub playing: bool,
    pub panel: bool,
    pub fetching: bool,
}

pub fn trace_frames(inputs: TraceInputs) {
    let TraceInputs { playing, panel, fetching } = inputs;
    if std::env::var_os("TLR_PERF_TRACE").is_some() {
        eprintln!("[perf] frames_per_2s={} playing={playing} panel={panel} fetching={fetching}", FRAMES.swap(0, std::sync::atomic::Ordering::Relaxed));
    }
}
/// Ask Windows for efficiency-oriented scheduling on heterogeneous CPUs.
pub fn prefer_efficiency_cores() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        ProcessPowerThrottling, SetProcessInformation,
    };

    if !has_mixed_cpu_efficiency_classes() {
        return;
    }
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    };
    // Unsupported OS builds and rejected requests keep normal OS scheduling.
    // SAFETY: The pointer is taken from a fully initialized stack PROCESS_POWER_THROTTLING_STATE whose size_of is passed as the length, and failure only means normal OS scheduling stays in effect.
    let _ = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
}

fn has_mixed_cpu_efficiency_classes() -> bool {
    use windows::Win32::System::SystemInformation::{
        CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };

    let mut bytes = 0;
    // SAFETY: A null buffer with zero length is the documented way to query the required size, and bytes is a live stack u32 that receives that size.
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut bytes, None, None) };
    let record_size = size_of::<SYSTEM_CPU_SET_INFORMATION>();
    if bytes == 0 {
        return false;
    }
    let mut storage = vec![SYSTEM_CPU_SET_INFORMATION::default(); (bytes as usize).div_ceil(record_size)];
    let capacity = bytes;
    // SAFETY: storage owns ceil(capacity/record_size) records, which is at least capacity bytes, so the pointer and byte length handed to the query stay inside that allocation.
    if !unsafe {
        GetSystemCpuSetInformation(Some(storage.as_mut_ptr()), capacity, &mut bytes, None, None)
    }.as_bool() || bytes > capacity {
        return false;
    }

    let base = storage.as_ptr().cast::<u8>();
    let mut offset = 0;
    let mut first_class = None;
    while bytes as usize - offset >= record_size {
        // Windows prefixes each variable-sized record with its own byte count.
        // SAFETY: base points at the storage buffer, offset advances only by whole records while at least record_size bytes remain, and read_unaligned tolerates the 4-byte record alignment.
        let record = unsafe { base.add(offset).cast::<SYSTEM_CPU_SET_INFORMATION>().read_unaligned() };
        let size = record.Size as usize;
        if size < record_size || size > bytes as usize - offset {
            return false;
        }
        if record.Type == CpuSetInformation {
            // SAFETY: record is a by-value copy whose Type field was just checked to be CpuSetInformation, so the union variant read here is the one the OS actually populated.
            let class = unsafe { record.Anonymous.CpuSet.EfficiencyClass };
            if *first_class.get_or_insert(class) != class {
                return true;
            }
        }
        offset += size;
    }
    false
}

/// 通知 Windows 回收冷页/已释放堆页，降低空闲或关闭工具窗口后的常驻工作集。
pub fn trim_working_set() {
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: EmptyWorkingSet receives the current-process pseudo-handle, which is always valid and must not be closed, and a failure is deliberately ignored.
    let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
}

/// 进程 CPU 与内存采样样本（用于设置页「性能」折线图）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessSample {
    pub cpu_percent: f32,
    pub working_set_mb: f32,
    pub private_mb: f32,
}

/// 采样当前进程的 CPU 与内存占用并保留最近 60 个样本。
pub struct ProcessMonitor {
    logical_cpus: f64,
    last_proc_100ns: Option<u64>,
    last_wall: Option<std::time::Instant>,
    history: std::collections::VecDeque<ProcessSample>,
}

impl ProcessMonitor {
    pub const MAX_SAMPLES: usize = 60;

    pub fn new() -> Self {
        Self {
            logical_cpus: logical_cpu_count(),
            last_proc_100ns: None,
            last_wall: None,
            history: std::collections::VecDeque::with_capacity(Self::MAX_SAMPLES),
        }
    }

    pub fn pid(&self) -> u32 {
        std::process::id()
    }

    pub fn history(&self) -> &std::collections::VecDeque<ProcessSample> {
        &self.history
    }

    pub fn clear(&mut self) {
        self.history.clear();
    }

    pub fn sample(&mut self) -> Option<ProcessSample> {
        let (proc_100ns, working_set_mb, private_mb) = query_current_process_metrics()?;
        let now = std::time::Instant::now();
        let cpu_percent = match (self.last_proc_100ns, self.last_wall) {
            (Some(prev_proc), Some(prev_wall)) => {
                let wall_secs = now.duration_since(prev_wall).as_secs_f64();
                let delta_100ns = proc_100ns.saturating_sub(prev_proc) as f64;
                if wall_secs > 0.01 {
                    ((delta_100ns / (wall_secs * 10_000_000.0 * self.logical_cpus)) * 100.0)
                        .clamp(0.0, 100.0) as f32
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        self.last_proc_100ns = Some(proc_100ns);
        self.last_wall = Some(now);

        let sample = ProcessSample { cpu_percent, working_set_mb, private_mb };
        if self.history.len() >= Self::MAX_SAMPLES {
            self.history.pop_front();
        }
        self.history.push_back(sample);
        Some(sample)
    }
}

fn logical_cpu_count() -> f64 {
    use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    let mut info = SYSTEM_INFO::default();
    // SAFETY: info is a fully default-initialized stack SYSTEM_INFO, a valid writable destination that GetSystemInfo fills exactly once with no extra pointer obligations.
    unsafe { GetSystemInfo(&mut info) };
    f64::from(info.dwNumberOfProcessors.max(1))
}

fn filetime_to_u64(ft: windows::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn query_current_process_metrics() -> Option<(u64, f32, f32)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    // SAFETY: GetCurrentProcess returns a process pseudo-handle that is always valid for this process and must never be closed, so no ownership is transferred here.
    let handle = unsafe { GetCurrentProcess() };
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: handle is the live pseudo-handle and all four outputs are separate initialized stack FILETIMEs that the callee writes once; failure short-circuits through the ? operator.
    unsafe {
        GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
    }

    let mut mem = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: mem is a stack PROCESS_MEMORY_COUNTERS_EX whose cb is set to its own size, which is larger than the PROCESS_MEMORY_COUNTERS prefix the callee writes.
    unsafe {
        GetProcessMemoryInfo(
            handle,
            (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            mem.cb,
        )
        .ok()?;
    }

    let proc_100ns = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
    let mib = 1024.0 * 1024.0;
    Some((
        proc_100ns,
        mem.WorkingSetSize as f32 / mib,
        mem.PrivateUsage as f32 / mib,
    ))
}
