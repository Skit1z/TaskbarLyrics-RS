//! Shared playback and overlay state, independent of window ownership.
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU8, Ordering};
use std::sync::OnceLock;

// ===== 用户设置（原子量，设置窗口/托盘共同读写；唯一事实来源，随 config 落盘） =====
pub static SHOW_TRANSLATION: AtomicBool = AtomicBool::new(true);
pub static WORD_SCAN_ON: AtomicBool = AtomicBool::new(true);
pub static LYRICS_VISIBLE: AtomicBool = AtomicBool::new(true);
pub static FLOATING_MODE: AtomicBool = AtomicBool::new(false);
pub static TRACK_OFFSET_MS: AtomicI64 = AtomicI64::new(0);
pub static SEEK_MS: AtomicI64 = AtomicI64::new(-1);
pub static OVERLAY_WIDTH: AtomicI32 = AtomicI32::new(420);
pub static SCALE_PERCENT: AtomicU32 = AtomicU32::new(100);
/// 频谱显示模式：0=无 1=仅纯音乐 2=纯音乐或没找到歌词 3=始终（托盘"显示频谱"）
pub static SPECTRUM_MODE: AtomicU8 = AtomicU8::new(0);
/// 歌词匹配页"使用并记住"后置位：下一轮强制按记忆重取歌词
pub static REFETCH: AtomicBool = AtomicBool::new(false);
/// 高级页"查找歌词"后置位：下一轮复跑匹配诊断写入 netease::MATCH_DIAG
pub static REQUEST_DIAG: AtomicBool = AtomicBool::new(false);
/// Actual taskbar visibility, maintained independently of media/network requests.
pub static TASKBAR_HIDDEN: AtomicBool = AtomicBool::new(true);
/// 减少动效偏好（系统减动效）：UI tick 经 setter 写入，频谱平滑等处读取。
pub static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);
// ohmyrust:allow RAW_BOOL_PARAM reason="镜像 AtomicBool 存储的 setter，bool 即存储表示"
pub fn set_reduced_motion(reduced: bool) { REDUCED_MOTION.store(reduced, Ordering::SeqCst); }

pub(crate) static CAPTURE_THREAD: OnceLock<std::thread::Thread> = OnceLock::new();
pub fn wake_capture() { if let Some(thread) = CAPTURE_THREAD.get() { thread.unpark(); } }

pub static SEARCH_FALLBACK: AtomicBool = AtomicBool::new(true);
