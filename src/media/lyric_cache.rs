//! 歌词磁盘缓存：TTL 过期、LRU/最旧优先淘汰、parser/version 标记失效。
//!
//! 纯函数（[`is_expired`] / [`eviction_keys`] / [`record_is_valid`]）不访问文件系统，
//! 文件 API（[`read_record`] / [`write_record`] / [`sweep`]）供调用方接入缓存读写。

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 默认 TTL：7 天（秒）。
pub const DEFAULT_TTL_SECS: u64 = 7 * 24 * 3600;
pub const DEFAULT_MAX_ENTRIES: usize = 512;
pub const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 与现有 netease 缓存文件名保持一致，便于接线/迁移。
pub const CACHE_FILE_PREFIX: &str = "tlr-v1-";
pub const DEFAULT_PARSER: &str = "taskbar-lyrics-rs/lyrics";
pub const DEFAULT_VERSION: u32 = 2;

/// 缓存策略：`max_entries`/`max_bytes` 为 0 表示不限制，`ttl_secs` 为 0 表示永不过期。
#[derive(Debug, Clone)]
pub struct CachePolicy {
    pub parser: String,
    pub version: u32,
    pub ttl_secs: u64,
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self::new(DEFAULT_PARSER, DEFAULT_VERSION)
    }
}

impl CachePolicy {
    pub fn new(parser: &str, version: u32) -> Self {
        Self {
            parser: parser.to_string(),
            version,
            ttl_secs: DEFAULT_TTL_SECS,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }

    pub fn with_ttl_secs(mut self, ttl_secs: u64) -> Self {
        self.ttl_secs = ttl_secs;
        self
    }

    pub fn with_limits(mut self, max_entries: usize, max_bytes: u64) -> Self {
        self.max_entries = max_entries;
        self.max_bytes = max_bytes;
        self
    }

    /// 从环境变量读配置（TTL/条数/字节），供调用方在配置字段就绪后覆盖。
    pub fn from_env(parser: &str, version: u32) -> Self {
        let mut policy = Self::new(parser, version);
        if let Ok(value) = std::env::var("TASKBAR_LYRICS_CACHE_TTL_SECS") {
            if let Ok(ttl) = value.parse() {
                policy = policy.with_ttl_secs(ttl);
            }
        }
        let mut entries = None;
        let mut bytes = None;
        if let Ok(value) = std::env::var("TASKBAR_LYRICS_CACHE_MAX_ENTRIES") {
            entries = value.parse().ok();
        }
        if let Ok(value) = std::env::var("TASKBAR_LYRICS_CACHE_MAX_BYTES") {
            bytes = value.parse().ok();
        }
        if entries.is_some() || bytes.is_some() {
            let max_entries = entries.unwrap_or(policy.max_entries);
            let max_bytes = bytes.unwrap_or(policy.max_bytes);
            policy = policy.with_limits(max_entries, max_bytes);
        }
        policy
    }
}

/// 写入磁盘的 JSON 信封；`payload` 可以是 `Lyrics` 或带歌曲 ID 的自定义结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheRecord<T> {
    pub parser: String,
    pub version: u32,
    pub key: String,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
    /// 最近命中时间（Unix 秒），用于 LRU。
    pub accessed_at: u64,
    pub payload: T,
}

/// 淘汰判定用的元数据（不含文件内容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntryMeta {
    pub key: String,
    pub created_at: u64,
    pub accessed_at: u64,
    pub bytes: u64,
    /// 仅文件 API 使用；纯函数忽略此字段。
    pub file: PathBuf,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// TTL 判定：时间倒退（系统时钟调整）视为未过期。
pub fn is_expired(created_at: u64, now: u64, ttl_secs: u64) -> bool {
    if ttl_secs == 0 || now < created_at {
        false
    } else {
        now.saturating_sub(created_at) >= ttl_secs
    }
}

/// parser/version 标记是否仍然有效（解析器升级后旧缓存自然失效）。
pub fn marker_matches(parser: &str, version: u32, policy: &CachePolicy) -> bool {
    parser == policy.parser && version == policy.version
}

/// 完整有效性判定：key 一致、标记一致且未过期。
pub fn record_is_valid<T>(
    record: &CacheRecord<T>,
    key: &str,
    policy: &CachePolicy,
    now: u64,
) -> bool {
    record.key == key
        && marker_matches(&record.parser, record.version, policy)
        && !is_expired(record.created_at, now, policy.ttl_secs)
}

/// 纯函数：先剔除过期项，再按 LRU（最近访问最久远者优先）淘汰到条数/总量限额内。
/// 返回的 key 顺序按原始下标升序，便于测试与稳定删除。
pub fn eviction_keys(
    entries: &[CacheEntryMeta],
    policy: &CachePolicy,
    now: u64,
) -> Vec<String> {
    let mut removed = vec![false; entries.len()];
    let mut kept: Vec<usize> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if is_expired(entry.created_at, now, policy.ttl_secs) {
            removed[index] = true;
        } else {
            kept.push(index);
        }
    }
    let mut total_bytes: u64 = kept.iter().map(|&i| entries[i].bytes).sum();
    while (policy.max_entries > 0 && kept.len() > policy.max_entries)
        || (policy.max_bytes > 0 && total_bytes > policy.max_bytes)
    {
        let Some(victim_pos) = kept
            .iter()
            .enumerate()
            .min_by_key(|(pos, index)| {
                (
                    entries[**index].accessed_at,
                    entries[**index].created_at,
                    **index,
                    *pos,
                )
            })
            .map(|(pos, _)| pos)
        else {
            break;
        };
        let victim = kept.remove(victim_pos);
        removed[victim] = true;
        total_bytes = total_bytes.saturating_sub(entries[victim].bytes);
    }
    entries
        .iter()
        .enumerate()
        .filter(|(index, _)| removed[*index])
        .map(|(_, entry)| entry.key.clone())
        .collect()
}

/// 稳定的 FNV-1a 文件名哈希（与 netease.rs 现有实现一致）。
pub fn cache_key_hash(key: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub fn cache_file_name(key: &str) -> String {
    format!("{}{}.json", CACHE_FILE_PREFIX, cache_key_hash(key))
}

/// `%APPDATA%\taskbar-lyrics-rs\lyric-cache`（无 APPDATA 时退到临时目录）。
pub fn disk_cache_dir() -> PathBuf {
    let root = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    root.join("taskbar-lyrics-rs").join("lyric-cache")
}

/// 读取原始信封（仅校验 key 一致，不校验 TTL/标记）。
pub fn read_record<T: DeserializeOwned>(dir: &Path, key: &str) -> Option<CacheRecord<T>> {
    let text = std::fs::read_to_string(dir.join(cache_file_name(key))).ok()?;
    let record: CacheRecord<T> = serde_json::from_str(&text).ok()?;
    (record.key == key).then_some(record)
}

/// 读取并通过 TTL/parser/version 校验；失败时返回 None（调用方应重新取词）。
pub fn read_valid_record<T: DeserializeOwned>(
    dir: &Path,
    key: &str,
    policy: &CachePolicy,
    now: u64,
) -> Option<CacheRecord<T>> {
    let record = read_record::<T>(dir, key)?;
    record_is_valid(&record, key, policy, now).then_some(record)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 原子写入（临时文件 + rename），返回写入的信封。
pub fn write_record<T: Serialize>(
    dir: &Path,
    key: &str,
    payload: T,
    policy: &CachePolicy,
    now: u64,
) -> std::io::Result<CacheRecord<T>> {
    let record = CacheRecord {
        parser: policy.parser.clone(),
        version: policy.version,
        key: key.to_string(),
        created_at: now,
        accessed_at: now,
        payload,
    };
    let text = serde_json::to_string(&record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    std::fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(
        "{}{}.{}.{}.tmp",
        CACHE_FILE_PREFIX,
        cache_key_hash(key),
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&temporary, &text)?;
    let target = dir.join(cache_file_name(key));
    if target.exists() {
        if let Err(error) = std::fs::remove_file(&target) {
            crate::log_warn!("remove stale cache entry {}: {error}", target.display());
        }
    }
    match std::fs::rename(&temporary, &target) {
        Ok(()) => Ok(record),
        Err(error) => {
            if let Err(cleanup_error) = std::fs::remove_file(&temporary) {
                crate::log_warn!("remove temporary cache file {}: {cleanup_error}", temporary.display());
            }
            Err(error)
        }
    }
}

/// 命中时推进 LRU 时间戳；失败返回 None，不影响调用方。
pub fn touch_record(dir: &Path, key: &str, now: u64) -> Option<u64> {
    let path = dir.join(cache_file_name(key));
    let text = std::fs::read_to_string(&path).ok()?;
    let mut value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value["accessed_at"] = serde_json::json!(now);
    std::fs::write(&path, serde_json::to_string(&value).ok()?).ok()?;
    Some(now)
}

/// 列出缓存目录中的文件元数据（非本模块格式的文件会被忽略）。
pub fn list_entries(dir: &Path) -> Vec<CacheEntryMeta> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let file = entry.path();
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(CACHE_FILE_PREFIX) || !name.ends_with(".json") {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&file) else {
            continue;
        };
        let fallback = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let created_at = value
            .get("created_at")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(fallback);
        let accessed_at = value
            .get("accessed_at")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(created_at);
        let key = value
            .get("key")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        out.push(CacheEntryMeta {
            key,
            created_at,
            accessed_at,
            bytes: metadata.len(),
            file,
        });
    }
    out
}

/// 执行淘汰，返回被删除的 key 列表。调用方可以在启动时或每次写入后调用。
pub fn sweep(dir: &Path, policy: &CachePolicy, now: u64) -> Vec<String> {
    let entries = list_entries(dir);
    let victims = eviction_keys(&entries, policy, now);
    for entry in &entries {
        if victims.contains(&entry.key) {
            if let Err(error) = std::fs::remove_file(&entry.file) {
                crate::log_warn!("remove evicted cache file {}: {error}", entry.file.display());
            }
        }
    }
    victims
}

/// 清空目录内所有缓存文件，返回删除数量。
pub fn clear(dir: &Path) -> usize {
    list_entries(dir)
        .into_iter()
        .filter(|entry| std::fs::remove_file(&entry.file).is_ok())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tlr-cache-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            id
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn meta(key: &str, created_at: u64, accessed_at: u64, bytes: u64) -> CacheEntryMeta {
        CacheEntryMeta {
            key: key.to_string(),
            created_at,
            accessed_at,
            bytes,
            file: PathBuf::from(key),
        }
    }

    #[test]
    fn ttl_boundary_and_marker() {
        let policy = CachePolicy::default();
        assert_eq!(policy.ttl_secs, DEFAULT_TTL_SECS);
        let created = 1_000_000;
        assert!(!is_expired(created, created + DEFAULT_TTL_SECS - 1, DEFAULT_TTL_SECS));
        assert!(is_expired(created, created + DEFAULT_TTL_SECS, DEFAULT_TTL_SECS));
        assert!(!is_expired(created, created, 0)); // 0 = 永不过期
        assert!(!is_expired(created + 10, created, DEFAULT_TTL_SECS)); // 时钟倒退
        assert!(marker_matches(&policy.parser, policy.version, &policy));
        assert!(!marker_matches("other", policy.version, &policy));
        assert!(!marker_matches(&policy.parser, policy.version + 1, &policy));
    }

    #[test]
    fn eviction_prefers_expired_then_lru_then_size() {
        let now = 10_000;
        let policy = CachePolicy::default()
            .with_ttl_secs(100)
            .with_limits(2, 0);
        let entries = vec![
            meta("expired", 1, 9_000, 10), // 过期，必删
            meta("old", 9_950, 9_901, 10), // LRU
            meta("fresh", 9_950, 9_999, 10),
            meta("newest", 9_950, 10_000, 10),
        ];
        assert_eq!(eviction_keys(&entries, &policy, now), vec!["expired", "old"]);

        let fresh_entries = vec![
            meta("a", 9_950, 9_997, 10),
            meta("b", 9_950, 9_998, 10),
            meta("c", 9_950, 9_999, 10),
            meta("d", 9_950, 10_000, 10),
        ];
        let bytes_policy = CachePolicy::default()
            .with_ttl_secs(100)
            .with_limits(0, 25);
        assert_eq!(
            eviction_keys(&fresh_entries, &bytes_policy, now),
            vec!["a", "b"]
        );
    }

    #[test]
    fn record_roundtrip_validation_and_sweep() {
        let dir = temp_dir();
        let policy = CachePolicy::new("test/parser", 7).with_ttl_secs(50);
        let now = 5_000;
        let record = write_record(&dir, "song|key", vec!["a", "b"], &policy, now).unwrap();
        assert_eq!(record.created_at, now);
        assert!(dir.join(cache_file_name("song|key")).is_file());
        assert!(read_valid_record::<Vec<String>>(&dir, "song|key", &policy, now + 49).is_some());
        assert!(read_valid_record::<Vec<String>>(&dir, "song|key", &policy, now + 50).is_none());
        assert!(read_valid_record::<Vec<String>>(
            &dir,
            "song|key",
            &CachePolicy::new("test/parser", 8),
            now,
        )
        .is_none());
        assert_eq!(touch_record(&dir, "song|key", now + 10), Some(now + 10));

        let listed = list_entries(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].key, "song|key");
        assert!(sweep(&dir, &policy, now + 50).contains(&"song|key".to_string()));
        assert!(list_entries(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_file_name_is_stable_and_sanitized() {
        let name = cache_file_name("歌曲|歌手/with:chars");
        assert!(name.starts_with(CACHE_FILE_PREFIX) && name.ends_with(".json"));
        assert!(!name.contains('/') && !name.contains(':'));
        assert_eq!(name, cache_file_name("歌曲|歌手/with:chars"));
        assert_ne!(name, cache_file_name("other key"));
    }
}
