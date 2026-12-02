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
