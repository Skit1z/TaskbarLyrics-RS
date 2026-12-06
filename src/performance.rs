//! Explicit refresh budgets: scan/transition smoothness stays at 60 Hz; static labels have no animation loop.
use std::time::Duration;
pub fn lyric_frame_interval(transition: bool, scanning: bool, playing: bool) -> Option<Duration> {
    if transition || (playing && scanning) { Some(Duration::from_micros(16_667)) }
    else if playing { Some(Duration::from_millis(100)) }
    else { None }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_paused_lyrics_do_not_schedule_frames() {
        assert_eq!(lyric_frame_interval(false, true, false), None);
        assert_eq!(lyric_frame_interval(false, false, true), Some(Duration::from_millis(100)));
        assert_eq!(lyric_frame_interval(true, false, false), Some(Duration::from_micros(16_667)));
        assert_eq!(lyric_frame_interval(false, true, true), Some(Duration::from_micros(16_667)));
    }
}

/// Debug previews explicitly request audio; ordinary playback only captures visible spectrum content.
pub fn capture_needed(preview: bool, displayed: bool, playing: bool, visible: bool) -> bool {
    preview || (displayed && playing && visible)
}
#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn disabled_hidden_and_paused_spectrum_never_capture() {
        assert!(!capture_needed(false, false, true, true));
        assert!(!capture_needed(false, true, false, true));
        assert!(!capture_needed(false, true, true, false));
        assert!(capture_needed(false, true, true, true));
        assert!(capture_needed(true, false, false, false));
    }
}

static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn record_frame() {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("TLR_PERF_TRACE").is_some()
        || std::env::args().any(|arg| arg == "--smoke-lyrics")) { FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
}
pub fn frame_count() -> u64 { FRAMES.load(std::sync::atomic::Ordering::Relaxed) }
pub fn trace_frames(playing: bool, panel: bool, fetching: bool) {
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
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut bytes, None, None) };
    let record_size = size_of::<SYSTEM_CPU_SET_INFORMATION>();
    if bytes == 0 {
        return false;
    }
    let mut storage = vec![SYSTEM_CPU_SET_INFORMATION::default(); (bytes as usize).div_ceil(record_size)];
    let capacity = bytes;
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
        let record = unsafe { base.add(offset).cast::<SYSTEM_CPU_SET_INFORMATION>().read_unaligned() };
        let size = record.Size as usize;
        if size < record_size || size > bytes as usize - offset {
            return false;
        }
        if record.Type == CpuSetInformation {
            let class = unsafe { record.Anonymous.CpuSet.EfficiencyClass };
            if *first_class.get_or_insert(class) != class {
                return true;
            }
        }
        offset += size;
    }
    false
}

/// 进程 CPU 与内存采样样本（用于设置页「性能」折线图）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessSample {
    pub cpu_percent: f32,
    pub working_set_mb: f32,
    pub private_mb: f32,
}

/// 采样指定进程（默认当前进程，CPUI 子进程可传入主进程 PID）的 CPU 与内存占用并保留最近 60 个样本。
pub struct ProcessMonitor {
    target_pid: Option<u32>,
    logical_cpus: f64,
    last_proc_100ns: Option<u64>,
    last_wall: Option<std::time::Instant>,
    history: std::collections::VecDeque<ProcessSample>,
}

impl ProcessMonitor {
    pub const MAX_SAMPLES: usize = 60;

    pub fn new(target_pid: Option<u32>) -> Self {
        let logical_cpus = logical_cpu_count();
        Self {
            target_pid,
            logical_cpus,
            last_proc_100ns: None,
            last_wall: None,
            history: std::collections::VecDeque::with_capacity(Self::MAX_SAMPLES),
        }
    }

    pub fn pid(&self) -> u32 {
        self.target_pid.unwrap_or_else(std::process::id)
    }

    pub fn history(&self) -> &std::collections::VecDeque<ProcessSample> {
        &self.history
    }

    pub fn latest(&self) -> Option<ProcessSample> {
        self.history.back().copied()
    }

    pub fn clear(&mut self) {
        self.history.clear();
    }

    pub fn sample(&mut self) -> Option<ProcessSample> {
        let (proc_100ns, working_set_mb, private_mb) = query_process_metrics(self.target_pid)?;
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
    unsafe { GetSystemInfo(&mut info) };
    (info.dwNumberOfProcessors.max(1)) as f64
}

fn filetime_to_u64(ft: windows::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn query_process_metrics(target_pid: Option<u32>) -> Option<(u64, f32, f32)> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let owned_handle = if let Some(pid) = target_pid {
        Some(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?)
    } else {
        None
    };
    let handle = owned_handle.unwrap_or_else(|| unsafe { GetCurrentProcess() });

    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let times_ok = unsafe {
        GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
    }.is_ok();

    let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
    mem.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mem_ok = unsafe {
        GetProcessMemoryInfo(
            handle,
            (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            mem.cb,
        )
    }.is_ok();

    if let Some(h) = owned_handle {
        let _ = unsafe { CloseHandle(h) };
    }

    if !times_ok || !mem_ok {
        return None;
    }

    let proc_100ns = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
    let mib = 1024.0 * 1024.0;
    let working_set_mb = mem.WorkingSetSize as f32 / mib;
    let private_mb = mem.PrivateUsage as f32 / mib;
    Some((proc_100ns, working_set_mb, private_mb))
}
