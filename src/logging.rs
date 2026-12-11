//! 日志轮转：对齐原版 `Log` / `LogFileWriter` 的核心策略。
//!
//! - 主文件 `%APPDATA%\taskbar-lyrics-rs\logs\app.log`
//! - 单文件到 5 MiB 换下一槽（`app-YYYY-MM-DD.N.log`）；跨天把 `app.log`
//!   归档成 `app-YYYY-MM-DD.log` 并重新从 `app.log` 开始。
//! - 超过 7 天的 `app*.log` 自动删除。写日志失败一律忽略，绝不影响主流程。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

struct State {
    /// 当前 `app.log` 对应的日期（UTC，`YYYY-MM-DD`）。
    date: String,
    /// 当天已经轮转出的槽位序号。
    rotation: u32,
    last_cleanup: Option<SystemTime>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

/// 诊断事件（`event`）的去重状态：同键同内容只记录状态变化，持续状态周期重复。
struct EventState {
    last_message: String,
    last_logged: Option<SystemTime>,
    suppressed: u64,
}

static EVENTS: OnceLock<Mutex<HashMap<String, EventState>>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| {
        Mutex::new(State {
            date: String::new(),
            rotation: 0,
            last_cleanup: None,
        })
    })
}

/// 尽早调用：建目录并在必要时把上一自然日的 `app.log` 归档。
pub fn init() {
    let dir = log_dir();
    if let Err(error) = fs::create_dir_all(&dir) {
        eprintln!("logs directory: {error}");
        return;
    }
    let now = SystemTime::now();
    let mut guard = state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.date = date_string(now);
    guard.rotation = 0;
    guard.last_cleanup = None;
    // 上一次运行留下的旧日志：按文件修改时间归档（不必知道上次运行日期）。
    roll_over_if_stale(&dir, &mut guard, now);
}

/// 日志目录：`%APPDATA%\taskbar-lyrics-rs\logs`（无 APPDATA 时退回临时目录）。
pub fn log_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics-rs").join("logs")
}

/// 追加一行；所有 I/O 错误都静默忽略。
pub fn append(level: &str, message: &str) {
    let _ = append_inner(level, message);
}

/// 诊断事件：同键内容变化立即记录（并补报此前被省略的次数）；
/// 同一状态持续期间每 `interval` 重复一次，其余静默跳过。
/// 用于高频调用的绘制 / 嵌入路径：失败不再无声，成功也不刷屏。
pub fn event(key: &str, interval: Duration, message: &str) {
    let map = EVENTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = guard.entry(key.to_string()).or_insert_with(|| EventState {
        last_message: String::new(),
        last_logged: None,
        suppressed: 0,
    });
    let now = SystemTime::now();
    if entry.last_message != message {
        let suppressed = entry.suppressed;
        entry.suppressed = 0;
        entry.last_logged = Some(now);
        entry.last_message = message.to_string();
        drop(guard);
        if suppressed > 0 {
            append("INFO", &format!("{message}（此前相同状态已省略 {suppressed} 次）"));
        } else {
            append("INFO", message);
        }
        return;
    }
    let due = entry
        .last_logged
        .and_then(|last| now.duration_since(last).ok())
        .is_none_or(|elapsed| elapsed >= interval);
    if due {
        entry.last_logged = Some(now);
        entry.suppressed = 0;
        drop(guard);
        append("INFO", &format!("{message}（持续中，每 {interval:?} 重复一次）"));
    } else {
        entry.suppressed += 1;
    }
}

fn append_inner(level: &str, message: &str) -> std::io::Result<()> {
    let dir = log_dir();
    fs::create_dir_all(&dir)?;
    let now = SystemTime::now();
    let today = date_string(now);

    let mut guard = state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.date != today {
        // 跨天：把 app.log 归档成 app-<旧日期>.log，再从新的 app.log 开始。
        if !guard.date.is_empty() {
            rotate(&dir, &guard.date, guard.rotation);
        } else {
            roll_over_if_stale(&dir, &mut guard, now);
        }
        guard.date = today.clone();
        guard.rotation = 0;
    }
    cleanup_expired(&dir, &mut guard, now);

    let mut path = active_path(&dir, &today, guard.rotation);
    // 5 MiB 上限：把当前文件挪走，换下一槽继续写。
    while fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0) >= MAX_FILE_BYTES {
        rotate(&dir, &today, guard.rotation);
        guard.rotation = guard.rotation.saturating_add(1);
        path = active_path(&dir, &today, guard.rotation);
        if guard.rotation > 1024 {
            return Ok(()); // 防御性上限，避免异常目录导致死循环
        }
    }

    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "[{}] [{level}] {message}", timestamp_string(now))
}

fn active_path(dir: &Path, date: &str, rotation: u32) -> PathBuf {
    if rotation == 0 {
        dir.join("app.log")
    } else {
        dir.join(format!("app-{date}.{rotation}.log"))
    }
}

/// 把当前槽位改名归档；归档名冲突时追加 `-1`、`-2` 后缀。
fn rotate(dir: &Path, date: &str, rotation: u32) {
    let from = active_path(dir, date, rotation);
    if !from.exists() {
        return;
    }
    let stem = if rotation == 0 {
        format!("app-{date}")
    } else {
        format!("app-{date}.{rotation}")
    };
    let mut candidate = dir.join(format!("{stem}.log"));
    for extra in 1..1000 {
        if !candidate.exists() {
            break;
        }
        candidate = dir.join(format!("{stem}-{extra}.log"));
    }
    // rename 保留原文件的修改时间，7 天清理据此判断，无需改写时间戳。
    // best-effort: 此处由 append_inner 持锁调用，再写日志会重入 logger 死锁，故丢弃结果。
    let _best_effort = fs::rename(&from, &candidate);
}

/// 首次使用 app.log 时，若它属于更早的自然日则先归档。
fn roll_over_if_stale(dir: &Path, guard: &mut State, now: SystemTime) {
    let path = dir.join("app.log");
    let Ok(modified) = fs::metadata(&path).and_then(|meta| meta.modified()) else {
        return;
    };
    let today_start = start_of_today(now);
    if modified < today_start {
        let stale_date = date_string(modified);
        rotate(dir, &stale_date, 0);
        guard.rotation = 0;
    }
}

fn cleanup_expired(dir: &Path, guard: &mut State, now: SystemTime) {
    let due = guard.last_cleanup.is_none_or(|last| {
        now.duration_since(last).unwrap_or(Duration::ZERO) >= CLEANUP_INTERVAL
    });
    if !due {
        return;
    }
    guard.last_cleanup = Some(now);
    let cutoff = now.checked_sub(RETENTION);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|name| name == "app.log") {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("app") || !name.ends_with(".log") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if cutoff.is_some_and(|cutoff| modified < cutoff) {
            // best-effort: 由 append_inner 持锁调用，写日志会重入 logger 死锁。
            let _best_effort = fs::remove_file(path);
        }
    }
}

fn start_of_today(now: SystemTime) -> SystemTime {
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    now.checked_sub(Duration::from_secs(secs % 86_400))
        .unwrap_or(UNIX_EPOCH)
}

fn date_string(time: SystemTime) -> String {
    let secs = i64::try_from(time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()).unwrap_or(0);
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

fn timestamp_string(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let (year, month, day) = civil_from_days(i64::try_from(secs / 86_400).unwrap_or(0));
    let within = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}",
        within / 3600,
        (within % 3600) / 60,
        within % 60,
        duration.subsec_millis()
    )
}

/// Howard Hinnant 的 civil_from_days：UNIX 天数 → (年, 月, 日)。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // 0..146096
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (if m <= 2 { y + 1 } else { y }, u32::try_from(m).unwrap_or(0), u32::try_from(d).unwrap_or(0))
}

/// 只写日志（stderr 静默）。
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::logging::append("INFO", &format!($($arg)*))
    };
}

/// 节流诊断事件：状态变化立即记录，持续状态每 `interval` 重复（防高频刷屏）。
#[macro_export]
macro_rules! log_event {
    ($key:expr, $interval:expr, $($arg:tt)*) => {
        $crate::logging::event($key, $interval, &format!($($arg)*))
    };
}

/// 写日志（stderr 静默）。
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::logging::append("WARN", &format!($($arg)*))
    };
}

/// 同时写 stderr 和日志，用于替换 `main.rs` 的 `eprintln!`。
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        eprintln!("{line}");
        $crate::logging::append("ERROR", &line);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_epoch_and_leap_day() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(17_330), (2017, 6, 13));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn date_and_timestamp_format() {
        assert_eq!(date_string(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            timestamp_string(UNIX_EPOCH + Duration::from_millis(1234)),
            "1970-01-01 00:00:01.234"
        );
    }

    #[test]
    fn active_path_names() {
        let dir = Path::new("logs");
        assert_eq!(active_path(dir, "2026-11-30", 0), dir.join("app.log"));
        assert_eq!(
            active_path(dir, "2026-11-30", 2),
            dir.join("app-2026-11-30.2.log")
        );
    }

    #[test]
    fn retention_constant_is_seven_days() {
        assert_eq!(RETENTION, Duration::from_secs(7 * 24 * 60 * 60));
        assert_eq!(MAX_FILE_BYTES, 5 * 1024 * 1024);
    }

    #[test]
    fn writes_rotates_and_cleans_logs() {
        let dir = std::env::temp_dir().join(format!(
            "taskbar-lyrics-log-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let previous = std::env::var_os("APPDATA");
        std::env::set_var("APPDATA", &dir);

        init();
        append("INFO", "first line");
        let app_log = log_dir().join("app.log");
        let text = fs::read_to_string(&app_log).expect("read app.log");
        assert!(text.contains("[INFO] first line"));

        // 诊断事件：状态变化立即记录并补报省略次数，同状态静默跳过。
        event("test-event", Duration::from_secs(3600), "状态 A");
        event("test-event", Duration::from_secs(3600), "状态 A"); // 同状态 → 跳过
        event("test-event", Duration::from_secs(3600), "状态 A"); // 同状态 → 再跳过
        event("test-event", Duration::from_secs(3600), "状态 B"); // 变化 → 立即记录并补报
        let text = fs::read_to_string(&app_log).expect("read app.log after events");
        assert!(text.contains("状态 A"));
        assert!(text.contains("此前相同状态已省略 2 次"));
        assert!(text.contains("状态 B"));

        // 造一个超过 5 MiB 的日志，下一次追加应触发轮转。
        let big = "x".repeat(MAX_FILE_BYTES as usize + 8);
        fs::write(&app_log, big).expect("write big log");
        append("WARN", "after rotation");
        let rotated = fs::read_dir(log_dir())
            .expect("read log dir")
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with("app-") && name.ends_with(".log"))
            });
        assert!(rotated, "oversized app.log should be archived");

        // 超过 7 天的归档日志应被清理。
        let stale = log_dir().join("app-2000-01-01.log");
        fs::write(&stale, "old").expect("write stale log");
        let old_time = SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        OpenOptions::new()
            .write(true)
            .open(&stale)
            .and_then(|file| file.set_modified(old_time))
            .expect("set stale mtime");
        // 强制下一次追加执行清理（init 已把 last_cleanup 置为 None，但这里显式复位）。
        state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cleanup = None;
        append("ERROR", "cleanup pass");
        assert!(!stale.exists(), "stale log should be removed");

        match previous {
            Some(value) => std::env::set_var("APPDATA", value),
            None => std::env::remove_var("APPDATA"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
