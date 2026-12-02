//! 网易云音乐歌词获取：歌曲 ID 精确取词（InfLink 经 SMTC 流派字段提供 NCM-{id}），
//! 无 ID 时按搜索变体查询并按标题/歌手/时长相似度择优。
//! 优先 YRC 逐词，其次 LRC + 翻译。
//!
//! 取词链优先级（与原版 LyricResolutionCoordinator 对齐）：
//!   1. 手动匹配记忆（config.lyric_overrides 的 song_id）
//!   2. 本地 .lrc（记忆的 ID 取词失败时才降级到这里）
//!   3. SMTC 上报的歌曲 ID
//!   4. 标题搜索（可关）；记忆存在时跳过 SMTC ID，避免覆盖用户显式选择
//!
//! 磁盘缓存位于 %APPDATA%\taskbar-lyrics-rs\lyric-cache，命中顺序：内存 > 磁盘 > 网络。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::lyrics::Lyrics;

/// 网易云标题搜索兜底开关（歌曲 ID 精确取词不受影响）。设置页"播放源"可切换。
pub static SEARCH_FALLBACK: AtomicBool = AtomicBool::new(true);

/// 当前曲目时长（毫秒）。UI 切歌时写入，供候选打分使用；0 表示未知。
static TRACK_DURATION_MS: AtomicU64 = AtomicU64::new(0);

/// 写入当前曲目时长（毫秒），用于时长冲突检测。UI 集成点见最终报告。
pub fn set_track_duration_ms(ms: u64) {
    TRACK_DURATION_MS.store(ms, Ordering::SeqCst);
}

/// 读取当前曲目时长（毫秒）。
pub fn track_duration_ms() -> u64 {
    TRACK_DURATION_MS.load(Ordering::SeqCst)
}

// ===== 匹配策略（原版 LyricMatchingPolicy.cs:5-6 的 80/95） =====

/// 低于此分的候选不予录用。
pub const MIN_ACCEPTED_SCORE: i32 = 80;
/// 达到此分即可立即接受，不再尝试更低分的候选。
pub const IMMEDIATE_ACCEPT_SCORE: i32 = 95;
/// 跨文字系统的歌手只是未验证的别名假设，封顶在立即接受线之下。
pub const CROSS_SCRIPT_MAX_SCORE: i32 = IMMEDIATE_ACCEPT_SCORE - 1;
/// 超过此时长差视为时长冲突（原版 DurationConflictThreshold = 20 秒）。
pub const DURATION_CONFLICT_MS: u64 = 20_000;

// ===== 歌词匹配页共享状态（ui 轮询写入，设置页读取） =====

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: u64,
    pub name: String,
    pub artist: String,
    /// 匹配分（0..100）；UI 可展示，取词链据此排序。
    pub score: i32,
    /// 候选时长（毫秒，0 表示接口未提供）。
    pub duration_ms: u64,
    /// 命中该候选的搜索变体 id（exact / normalized / ...）。
    pub variant: String,
}

#[derive(Default, Clone)]
pub struct MatchState {
    pub title: String,
    pub artist: String,
    /// "搜索中…" / "共 N 个候选" / "搜索失败"
    pub status: String,
    pub candidates: Vec<Candidate>,
}

pub static MATCH_STATE: Mutex<MatchState> = Mutex::new(MatchState {
    title: String::new(),
    artist: String::new(),
    status: String::new(),
    candidates: Vec::new(),
});

/// ui 轮询在候选搜索完成后调用。
pub fn set_match_state(title: &str, artist: &str, candidates: Vec<Candidate>) {
    let mut st = MATCH_STATE.lock().unwrap();
    st.title = title.to_string();
    st.artist = artist.to_string();
    st.status = if candidates.is_empty() {
        "没有搜索到候选".to_string()
    } else {
        format!(
            "共 {} 个候选，已按匹配度排序；点击右侧\"使用\"记住该匹配",
            candidates.len()
        )
    };
    st.candidates = candidates;
}

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime")
    })
}

pub(crate) fn client() -> &'static reqwest::Client {
    CLIENT.get_or_init(|| {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::REFERER,
            "https://music.163.com".parse().expect("valid header"),
        );
        headers.insert(
            reqwest::header::COOKIE,
            "os=pc; appver=3.1.44".parse().expect("valid header"),
        );
        reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) taskbar-lyrics-rs/0.1")
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .expect("build reqwest client")
    })
}

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

#[derive(Deserialize, Default)]
pub(crate) struct LyricBox {
    #[serde(default)]
    pub(crate) lyric: String,
}

#[derive(Deserialize, Default)]
pub(crate) struct LyricResponse {
    #[serde(default)]
    pub(crate) lrc: LyricBox,
    #[serde(default)]
    pub(crate) tlyric: LyricBox,
    #[serde(default)]
    pub(crate) yrc: LyricBox,
}

#[derive(Deserialize)]
pub(crate) struct SearchSong {
    pub(crate) id: u64,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) artists: Vec<SearchArtist>,
    /// 搜索接口返回的时长（毫秒），0 表示未提供。
    #[serde(default)]
    pub(crate) duration: u64,
}

#[derive(Deserialize)]
pub(crate) struct SearchArtist {
    #[serde(default)]
    name: String,
}

impl SearchSong {
    pub(crate) fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join("/")
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    #[serde(default)]
    result: Option<SearchResult>,
}

#[derive(Deserialize)]
struct SearchResult {
    #[serde(default)]
    songs: Vec<SearchSong>,
}

pub(crate) async fn lyric_by_id(id: u64) -> anyhow::Result<LyricResponse> {
    let url = format!("https://music.163.com/api/song/lyric?os=pc&id={id}&lv=-1&kv=-1&tv=-1&yv=-1");
    client()
        .get(&url)
        .send()
        .await
        .context("netease lyric request")?
        .error_for_status()
        .context("netease lyric http status")?
        .json::<LyricResponse>()
        .await
        .context("netease lyric decode")
}

pub(crate) async fn search_web(
    title: &str,
    artist: &str,
    limit: usize,
) -> anyhow::Result<Vec<SearchSong>> {
    let query = if artist.trim().is_empty() {
        title.to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    let url = format!(
        "https://music.163.com/api/search/get/web?s={}&type=1&offset=0&limit={limit}",
        urlencoding_encode(&query)
    );
    let resp = client()
        .get(&url)
        .send()
        .await
        .context("netease search request")?
        .error_for_status()
        .context("netease search http status")?
        .json::<SearchResponse>()
        .await
        .context("netease search decode")?;
    Ok(resp.result.map(|r| r.songs).unwrap_or_default())
}

/// 并发查询全部搜索变体，返回 (变体 id, 结果) 列表。
/// `cancel` 置位后放弃尚未完成的变体（在线源多源早停时协作取消）。
pub(crate) async fn search_all_variants(
    variants: Vec<SearchVariant>,
    cancel: &AtomicBool,
) -> Vec<(String, Vec<SearchSong>)> {
    let mut tasks = tokio::task::JoinSet::new();
    for variant in variants {
        let (title, artist, id) = (variant.title, variant.artist, variant.id);
        tasks.spawn(async move {
            let songs = search_web(&title, &artist, 8).await.unwrap_or_default();
            (id, songs)
        });
    }
    let mut out = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if cancel.load(Ordering::SeqCst) {
            tasks.abort_all();
            break;
        }
        if let Ok(pair) = joined {
            out.push(pair);
        }
    }
    out
}

/// 供后台线程调用的候选列表入口（歌词匹配页）。
/// 按匹配分从高到低返回（同分按 id 稳定排序），不再直接返回搜索结果的第一条。
pub fn search_candidates_blocking(title: &str, artist: &str) -> Vec<Candidate> {
    let variants = plan_search_variants(title, artist);
    runtime().block_on(async move {
        let results = search_all_variants(variants, &AtomicBool::new(false)).await;
        let mut candidates = collect_candidates(
            title,
            artist,
            track_duration_ms(),
            &results,
            i32::MIN,
        );
        candidates.truncate(24);
        candidates
    })
}

// ===== 磁盘缓存（委托 crate::lyric_cache：TTL 过期 + LRU 淘汰 + parser/version 校验） =====

const CACHE_PARSER: &str = "taskbar-lyrics-rs/netease";
const MEMORY_CACHE_LIMIT: usize = 32;
const SWEEP_EVERY_WRITES: u64 = 16;

static CACHE_WRITE_COUNT: AtomicU64 = AtomicU64::new(0);

fn disk_cache_policy() -> crate::lyric_cache::CachePolicy {
    crate::lyric_cache::CachePolicy::from_env(CACHE_PARSER, crate::lyric_cache::DEFAULT_VERSION)
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedLyrics {
    #[serde(default)]
    source: String,
    /// 产生结果的歌曲 ID（本地歌词为 None）。
    song_id: Option<u64>,
    lyrics: Lyrics,
}

/// Same disk payload, borrowing the shared document instead of cloning every word.
#[derive(Serialize)]
struct CachedLyricsRef<'a> {
    source: &'a str,
    song_id: Option<u64>,
    lyrics: &'a Lyrics,
}

struct MemoryEntry {
    source: String,
    lyrics: Arc<Lyrics>,
    song_id: Option<u64>,
}

static LYRICS_CACHE: LazyLock<Mutex<HashMap<String, MemoryEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn insert_memory(cache: &mut HashMap<String, MemoryEntry>, key: String, entry: MemoryEntry) {
    if cache.len() >= MEMORY_CACHE_LIMIT && !cache.contains_key(&key) {
        // 简单淘汰：删任意一个（首个），与原 32 条内存缓存行为一致。
        if let Some(oldest) = cache.keys().next().cloned() {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, entry);
}

fn store_cache(key: &str, lyrics: Arc<Lyrics>, song_id: Option<u64>) {
    store_cache_from(key, lyrics, song_id, "Netease");
}
fn store_cache_from(key: &str, lyrics: Arc<Lyrics>, song_id: Option<u64>, source: &str) {
    let entry = MemoryEntry {
        source: source.to_string(),
        lyrics: lyrics.clone(),
        song_id,
    };
    {
        let mut cache = LYRICS_CACHE.lock().unwrap();
        insert_memory(&mut cache, key.to_string(), entry);
    }
    let dir = disk_cache_dir();
    let policy = disk_cache_policy();
    let now = crate::lyric_cache::now_secs();
    let payload = CachedLyricsRef {
        source,
        song_id,
        lyrics: &lyrics,
    };
    if crate::lyric_cache::write_record(&dir, key, payload, &policy, now).is_ok()
        && CACHE_WRITE_COUNT.fetch_add(1, Ordering::Relaxed).is_multiple_of(SWEEP_EVERY_WRITES)
    {
        let _ = crate::lyric_cache::sweep(&dir, &policy, now);
    }
}

fn read_disk_cache(dir: &Path, key: &str) -> Option<CachedLyrics> {
    let policy = disk_cache_policy();
    let now = crate::lyric_cache::now_secs();
    let record = crate::lyric_cache::read_valid_record::<CachedLyrics>(dir, key, &policy, now)?;
    if now.saturating_sub(record.accessed_at) >= 3600 {
        let _ = crate::lyric_cache::touch_record(dir, key, now);
    }
    Some(record.payload)
}

/// 缓存目录：APPDATA\taskbar-lyrics-rs\lyric-cache（无 APPDATA 时退到临时目录）。
pub fn disk_cache_dir() -> PathBuf {
    crate::lyric_cache::disk_cache_dir()
}

fn cache_file_name(key: &str) -> String {
    crate::lyric_cache::cache_file_name(key)
}

/// 内存缓存命中则直接返回；否则先读磁盘（启动时无需网络），读到后回填内存。
pub fn cache_get(key: &str) -> Option<Arc<Lyrics>> {
    if let Some(entry) = LYRICS_CACHE.lock().unwrap().get(key) {
        return Some(entry.lyrics.clone());
    }
    let cached = read_disk_cache(&disk_cache_dir(), key)?;
    let lyrics = Arc::new(cached.lyrics);
    let mut cache = LYRICS_CACHE.lock().unwrap();
    insert_memory(
        &mut cache,
        key.to_string(),
        MemoryEntry {
            source: cached.source,
            lyrics: lyrics.clone(),
            song_id: cached.song_id,
        },
    );
    Some(lyrics)
}

/// 与 cache_get 相同，但当调用方已有记忆 ID 时拒绝与之冲突的旧缓存（用户改选后强制重取）。
fn cache_get_checked(key: &str, remembered_id: Option<u64>) -> Option<Arc<Lyrics>> {
    if let Some(entry) = LYRICS_CACHE.lock().unwrap().get(key) {
        if !cache_id_conflicts(entry.song_id, remembered_id) {
            return Some(entry.lyrics.clone());
        }
    }
    let cached = read_disk_cache(&disk_cache_dir(), key)?;
    if cache_id_conflicts(cached.song_id, remembered_id) {
        return None;
    }
    let lyrics = Arc::new(cached.lyrics);
    let mut cache = LYRICS_CACHE.lock().unwrap();
    insert_memory(
        &mut cache,
        key.to_string(),
        MemoryEntry {
            source: cached.source,
            lyrics: lyrics.clone(),
            song_id: cached.song_id,
        },
    );
    Some(lyrics)
}

fn cache_id_conflicts(cached: Option<u64>, remembered: Option<u64>) -> bool {
    match remembered {
        Some(id) => cached != Some(id),
        None => false,
    }
}

pub fn source_for(lyrics: &Arc<Lyrics>) -> String {
    LYRICS_CACHE.lock().unwrap().values().find(|entry| Arc::ptr_eq(&entry.lyrics, lyrics))
        .map(|entry| entry.source.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Unknown".into())
}

pub fn cache_put(key: String, lyrics: Arc<Lyrics>) {
    store_cache(&key, lyrics, None);
}

/// 高级页"清除缓存"：清空内存缓存及磁盘上的歌词缓存文件。
pub fn clear_cache() {
    LYRICS_CACHE.lock().unwrap().clear();
    let directory = disk_cache_dir();
    let removed = crate::lyric_cache::clear(&directory);
    let remaining = crate::lyric_cache::list_entries(&directory).len();
    crate::settings::feedback(if remaining == 0 {format!("歌词缓存已清除（{removed} 项）。")}
        else {format!("部分歌词缓存无法删除（剩余 {remaining} 项），请检查目录权限。")});
}

// ===== 匹配诊断（高级页"查找歌词"） =====

#[derive(Clone, Default)]
pub struct MatchDiagnosis {
    /// 当前曲目 "title - artist"
    pub track: String,
    /// 依次尝试的搜索变体
    pub queries: Vec<String>,
    /// 搜索到的候选
    pub candidates: Vec<Candidate>,
    /// 最终命中的来源："记忆匹配" / "本地歌词" / "歌曲 ID" / "标题搜索" / "无"
    pub source: String,
    /// 歌词类型："逐词（卡拉OK滚动）" 或 "整行（无逐字时间轴）"
    pub lyric_type: String,
    /// 选中候选的匹配分（0..100，非搜索来源为 0）。
    pub best_score: i32,
    /// 选中候选的歌曲 ID。
    pub selected_id: Option<u64>,
    /// 命中的搜索变体 id。
    pub variant: String,
    /// 补充说明（缓存命中、候选被拒原因等）。
    pub notes: Vec<String>,
}

/// 高级页展示的诊断结果（"查找歌词"按钮写入）。
pub static MATCH_DIAG: Mutex<Option<MatchDiagnosis>> = Mutex::new(None);

/// 在后台线程复跑取词链并写入 MATCH_DIAG。
pub fn diagnose_into_static(title: String, artist: String, song_id: Option<u64>) {
    let diag = diagnose_blocking(&title, &artist, song_id);
    *MATCH_DIAG.lock().unwrap() = Some(diag);
}

/// 复跑一遍取词链但不落缓存，返回诊断明细。
pub fn diagnose_blocking(title: &str, artist: &str, song_id: Option<u64>) -> MatchDiagnosis {
    let mut out = MatchDiagnosis {
        track: if artist.trim().is_empty() {
            title.to_string()
        } else {
            format!("{} - {}", title.trim(), artist.trim())
        },
        ..Default::default()
    };
    if title.trim().is_empty() {
        out.source = "当前无播放曲目".into();
        return out;
    }

    let key = crate::config::Config::override_key(title, artist);
    if let Some(hit) = cache_get(&key) {
        out.notes.push("缓存命中（内存或磁盘），无需联网".into());
        out.lyric_type = if hit.word_level {
            "逐词（卡拉OK滚动）".into()
        } else {
            "整行（无逐字时间轴，只能整行变色）".into()
        };
    }

    // 1) 记忆（用户显式选择的 ID 优先于 SMTC 上报 ID）
    let remembered = crate::config::peek(|c| {
        c.override_for(title, artist)
            .map(|o| (o.song_id, o.label.clone()))
    });
    if let Some((id, label)) = &remembered {
        out.source = format!("记忆匹配（#{id} {}）", label);
        out.queries.push("歌词匹配页记忆".into());
        out.selected_id = Some(*id);
    }

    // 2) 本地歌词
    if out.source.is_empty() && local_lyrics(title, artist).is_some() {
        out.source = "本地歌词目录".into();
        out.queries.push(format!("本地：{}", local_lyrics_dir().display()));
    }

    // 3) 网络：ID / 多变体搜索并按分数择优
    let id = if let Some((id, _)) = remembered {
        Some(id)
    } else if let Some(id) = song_id {
        if out.source.is_empty() {
            out.source = format!("歌曲 ID（InfLink #{id}）");
        }
        Some(id)
    } else if SEARCH_FALLBACK.load(Ordering::SeqCst) {
        let variants = plan_search_variants(title, artist);
        for variant in &variants {
            out.queries.push(format!(
                "{}: \"{} {}\"",
                variant.id, variant.title, variant.artist
            ));
        }
        out.candidates = search_candidates_blocking(title, artist);
        let best = out
            .candidates
            .iter()
            .filter(|c| c.score >= MIN_ACCEPTED_SCORE)
            .max_by_key(|c| c.score);
        out.best_score = best.map(|c| c.score).unwrap_or(0);
        match best {
            Some(candidate) => {
                out.variant = candidate.variant.clone();
                out.selected_id = Some(candidate.id);
                out.source = format!(
                    "标题搜索（#{}, {} - {}，{} 分）",
                    candidate.id, candidate.name, candidate.artist, candidate.score
                );
                if candidate.score < IMMEDIATE_ACCEPT_SCORE {
                    out.notes.push("最高分未达 95，已录用但非立即接受".into());
                }
                Some(candidate.id)
            }
            None => {
                out.source = format!("无（候选均未达到 {MIN_ACCEPTED_SCORE} 分）");
                None
            }
        }
    } else {
        out.queries.push("搜索兜底已关闭".into());
        out.source = "无（搜索兜底关闭且无 ID）".into();
        None
    };
    out.candidates.truncate(5);

    if let Some(id) = id {
        match runtime().block_on(lyric_by_id(id)) {
            Ok(resp) => {
                let has_yrc = !resp.yrc.lyric.trim().is_empty();
                out.lyric_type = if has_yrc {
                    "逐词（卡拉OK滚动）".into()
                } else {
                    "整行（无逐字时间轴，只能整行变色）".into()
                };
            }
            Err(_) => {
                out.source += "（但该 ID 无歌词）";
                out.lyric_type = "—".into();
            }
        }
    } else if out.lyric_type.is_empty() {
        out.lyric_type = "—".into();
    }
    out
}

// ===== 本地歌词目录 =====

/// 本地歌词目录：config 指定值，缺省 %USERPROFILE%\Documents\TaskbarLyrics。
pub fn local_lyrics_dir() -> PathBuf {
    crate::config::peek(|c| c.local_lyrics_dir.clone())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var("USERPROFILE")
                .map(|home| PathBuf::from(home).join("Documents").join("TaskbarLyrics"))
                .unwrap_or_else(|_| std::env::temp_dir().join("TaskbarLyrics"))
        })
}

/// 确保目录存在并返回路径（设置页"打开文件夹"用）。
pub fn ensure_local_dir() -> PathBuf {
    let dir = local_lyrics_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 归一化文件名匹配键：小写、去空白。
fn norm_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 本地目录找 .lrc：优先 "标题 - 歌手.lrc"，其次 "标题.lrc"，再含标题者。
/// 读到的文本交给 lyrics::build，因而同样支持增强 LRC 逐词与重复时间戳译文。
pub fn local_lyrics(title: &str, artist: &str) -> Option<Lyrics> {
    let dir = local_lyrics_dir();
    let entries = std::fs::read_dir(&dir).ok()?;
    let t = norm_key(title);
    let full = norm_key(&format!("{title} - {artist}"));
    let mut best: Option<(i32, Vec<u8>)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("lrc")) != Some(true)
        {
            continue;
        }
        let stem = norm_key(
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
        );
        let score = if stem == full {
            3
        } else if stem == t {
            2
        } else if !t.is_empty() && stem.contains(&t) {
            1
        } else {
            continue;
        };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            if let Ok(bytes) = std::fs::read(&path) {
                best = Some((score, bytes));
            }
        }
    }
    let (_, bytes) = best?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let lyrics = crate::lyrics::build(&text, "", "");
    (!lyrics.lines.is_empty()).then_some(lyrics)
}

/// 极简百分号编码（搜索词基本是中文/ASCII，直接按 UTF-8 字节编码足够）
pub(crate) fn urlencoding_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

// ===== 搜索变体规划（对齐原版 LyricSearchPlanner.cs） =====

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchVariant {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub reasons: Vec<String>,
}

/// 把 "A / B, C feat. D" 展开为独立歌手；空值忽略。
fn expand_artists(artist: &str) -> Vec<String> {
    let chars: Vec<char> = artist.chars().collect();
    let lower: Vec<char> = artist.to_ascii_lowercase().chars().collect();
    let marker = '\u{1f}';
    let mut marked = String::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if matches!(ch, ',' | '/' | '&' | ';' | '、' | '，' | '；') {
            marked.push(marker);
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            let mut next = i;
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            let end = (next + 6).min(chars.len());
            let tail: String = lower[next..end].iter().collect();
            let keyword_len = if tail.starts_with("feat.") || tail.starts_with("feat ") {
                5
            } else if tail.starts_with("ft.") || tail.starts_with("ft ") {
                3
            } else if tail.starts_with("with ") {
                5
            } else {
                0
            };
            if keyword_len > 0 {
                marked.push(marker);
                i = next + keyword_len;
                continue;
            }
        }
        marked.push(ch);
        i += 1;
    }
    let mut out: Vec<String> = Vec::new();
    for piece in marked.split(marker) {
        let piece = piece.trim();
        if !piece.is_empty() && !out.iter().any(|a| a.eq_ignore_ascii_case(piece)) {
            out.push(piece.to_string());
        }
    }
    out
}

/// 生成去重后的变体：exact → normalized → primary-artist → relaxed-title → version-relaxed-title。
pub fn plan_search_variants(title: &str, artist: &str) -> Vec<SearchVariant> {
    let raw_title = title.trim();
    let artists = expand_artists(artist);
    let mut variants: Vec<SearchVariant> = Vec::new();

    let mut add = |id: &str, t: String, a: &[String], reasons: &[&str]| {
        if t.trim().is_empty() {
            return;
        }
        let key = (t.trim().to_string(), a.join(" "));
        if variants
            .iter()
            .any(|v| (v.title.clone(), v.artist.clone()) == key)
        {
            return;
        }
        variants.push(SearchVariant {
            id: id.to_string(),
            title: key.0,
            artist: key.1,
            reasons: reasons.iter().map(|r| r.to_string()).collect(),
        });
    };

    add("exact", raw_title.to_string(), &artists, &[]);

    let normalized_title = normalize_for_search(raw_title);
    let normalized_artists: Vec<String> = artists
        .iter()
        .map(|a| normalize_for_search(a))
        .filter(|a| !a.is_empty())
        .collect();
    if normalized_title != raw_title || normalized_artists != artists {
        let use_artists = if normalized_artists.is_empty() {
            artists.clone()
        } else {
            normalized_artists
        };
        add(
            "normalized",
            normalized_title,
            &use_artists,
            &["punctuation-script-diacritic-normalization"],
        );
    }

    if artists.len() > 1 {
        add(
            "primary-artist",
            raw_title.to_string(),
            &artists[..1],
            &["primary-artist-only"],
        );
    }

    let relaxed = relax_title(raw_title);
    if !relaxed.is_empty() && relaxed != raw_title {
        add(
            "relaxed-title",
            relaxed,
            &artists,
            &["removed-feature-or-bracket-suffix"],
        );
    }

    let version_relaxed = relax_delimited_version_suffix(raw_title);
    if !version_relaxed.is_empty() && version_relaxed != raw_title {
        add(
            "version-relaxed-title",
            version_relaxed,
            &artists,
            &["removed-delimited-version-suffix"],
        );
    }

    variants
}

/// 反复剥离末尾的括号/feat 后缀。
fn relax_title(title: &str) -> String {
    let mut relaxed = title.trim().to_string();
    loop {
        let mut cut = None;
        for (index, ch) in relaxed.char_indices() {
            if matches!(ch, '(' | '[' | '{' | '（' | '【') {
                cut = Some(index);
            }
        }
        if let Some(start) = cut {
            let tail = &relaxed[start..];
            let close_at_end = tail
                .char_indices()
                .find(|(_, c)| is_bracket_close(*c))
                .map(|(index, c)| tail[index + c.len_utf8()..].trim().is_empty());
            if close_at_end == Some(true) {
                relaxed = relaxed[..start].trim().to_string();
                continue;
            }
            // 括号不在末尾：先尝试剥离 feat 后缀，下一轮再处理括号。
        }
        if let Some(start) = feature_start(&relaxed) {
            relaxed = relaxed[..start].trim().to_string();
            continue;
        }
        break;
    }
    relaxed
}

/// 仅当最后一个 " - " 后缀含版本标记时才剥离（保留普通连字符歌名）。
fn relax_delimited_version_suffix(title: &str) -> String {
    let mut last: Option<(usize, usize)> = None;
    for delimiter in [" - ", " – ", " — "] {
        for (index, _) in title.match_indices(delimiter) {
            last = Some((index, index + delimiter.len()));
        }
    }
    match last {
        Some((prefix_end, suffix_start)) if !version_markers(&title[suffix_start..]).is_empty() => {
            title[..prefix_end].trim().to_string()
        }
        _ => title.to_string(),
    }
}

// ===== 候选打分（对齐原版 LyricMatcher.cs / LyricIdentityEvaluator.cs） =====

// 与原版 LyricMatcher.ConflictKeywords 一致（"version" 只作噪声标签，不作冲突标记）。
const CONFLICT_KEYWORDS: [&str; 14] = [
    "live", "remix", "acoustic", "demo", "instrumental", "karaoke", "simlish", "from", "vma",
    "award", "现场", "演唱会", "颁奖", "典礼",
];
const NOISE_KEYWORDS: [&str; 11] = [
    "explicit", "deluxe", "digital", "premium", "album", "edit", "version", "special",
    "anniversary", "studio", "remastered",
];

fn contains_keyword(lower: &str, keyword: &str) -> bool {
    if keyword.is_ascii() {
        let mut offset = 0;
        while let Some(index) = lower[offset..].find(keyword) {
            let start = offset + index;
            let end = start + keyword.len();
            let before = lower[..start].chars().next_back();
            let after = lower[end..].chars().next();
            if before.map(|c| !c.is_ascii_alphanumeric()).unwrap_or(true)
                && after.map(|c| !c.is_ascii_alphanumeric()).unwrap_or(true)
            {
                return true;
            }
            offset = end;
        }
        false
    } else {
        lower.contains(keyword)
    }
}

/// 标题里的版本标记集合（用于硬冲突检测与版本标记惩罚）。
fn version_markers(text: &str) -> Vec<&'static str> {
    let lower = text.to_ascii_lowercase();
    CONFLICT_KEYWORDS
        .iter()
        .copied()
        .filter(|keyword| contains_keyword(&lower, keyword))
        .collect()
}

/// 繁体转简体（覆盖原版 ChineseScriptConverter 的常用回退表，无需外部依赖）。
fn to_simplified(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '後' => '后', '愛' => '爱', '錯' => '错', '過' => '过', '靜' => '静',
            '倫' => '伦', '聽' => '听', '國' => '国', '體' => '体', '語' => '语',
            '夢' => '梦', '時' => '时', '間' => '间', '歡' => '欢', '與' => '与',
            '為' => '为', '會' => '会', '來' => '来', '見' => '见', '這' => '这',
            '樣' => '样', '點' => '点', '聲' => '声', '樂' => '乐', '別' => '别',
            '裡' => '里', '臺' => '台', '妳' => '你',
            '專' => '专', '輯' => '辑', '藝' => '艺', '東' => '东', '車' => '车',
            '馬' => '马', '鳥' => '鸟', '長' => '长', '門' => '门', '開' => '开',
            '關' => '关', '風' => '风', '飛' => '飞', '電' => '电', '話' => '话',
            _ => c,
        })
        .collect()
}

/// 去掉常见拉丁变音符（NFD 的轻量替代，无需 unicode-normalization 依赖）。
fn strip_diacritics(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
            'ç' | 'ć' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
            'ñ' | 'ń' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
            'ý' | 'ÿ' => 'y',
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' => 'A',
            'Ç' | 'Ć' => 'C',
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' => 'E',
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' => 'I',
            'Ñ' | 'Ń' => 'N',
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ō' => 'O',
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' => 'U',
            'Ý' => 'Y',
            _ => c,
        })
        .collect()
}

fn is_bracket_open(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '（' | '【')
}

fn is_bracket_close(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '）' | '】')
}

/// 替换括号内容：噪声标签直接删除；版本标记按 preserve_version 决定保留或删除。
fn replace_brackets(text: &str, preserve_version: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if is_bracket_open(chars[index]) {
            let mut depth = 0usize;
            let mut end = index;
            while end < chars.len() {
                if is_bracket_open(chars[end]) {
                    depth += 1;
                } else if is_bracket_close(chars[end]) {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                end += 1;
            }
            if end >= chars.len() {
                out.push(' ');
                index += 1;
                continue;
            }
            let inner: String = chars[index + 1..end].iter().collect();
            let lower = inner.to_ascii_lowercase();
            let noisy = NOISE_KEYWORDS
                .iter()
                .any(|keyword| contains_keyword(&lower, keyword));
            let versioned = version_markers(&inner);
            if !noisy && preserve_version && !versioned.is_empty() {
                out.push(' ');
                out.push_str(&inner);
                out.push(' ');
            } else {
                out.push(' ');
            }
            index = end + 1;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// " feat. X" / " ft. X" / " with X" 的起始位置（大小写不敏感）。
fn feature_start(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    for keyword in [" feat", " ft", " with"] {
        let mut offset = 0;
        while let Some(index) = lower[offset..].find(keyword) {
            let start = offset + index;
            let after = &lower[start + keyword.len()..];
            if after.starts_with('.') || after.starts_with(' ') || after.is_empty() {
                return Some(start);
            }
            offset = start + keyword.len();
        }
    }
    None
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 部分平台把名称按字符空格排版（"R I T U A L"），折叠连续单字符 token。
fn collapse_spaced_char_runs(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut run = String::new();
    for token in text.split(' ') {
        if token.chars().count() == 1 {
            run.push_str(token);
            continue;
        }
        if !run.is_empty() {
            out.push(std::mem::take(&mut run));
        }
        out.push(token.to_string());
    }
    if !run.is_empty() {
        out.push(run);
    }
    out.join(" ")
}

fn normalize_common(text: &str, preserve_version: bool) -> String {
    let lower: String = to_simplified(text)
        .chars()
        .flat_map(|c| c.to_lowercase())
        .collect();
    let deaccented = strip_diacritics(&lower);
    let bracketed = replace_brackets(&deaccented, preserve_version);
    let without_feature = match feature_start(&bracketed) {
        Some(index) => &bracketed[..index],
        None => &bracketed,
    };
    let mut kept = String::new();
    for c in without_feature.chars() {
        if c.is_alphanumeric() || c.is_whitespace() {
            kept.push(c);
        } else {
            kept.push(' ');
        }
    }
    collapse_spaced_char_runs(&collapse_whitespace(&kept))
}

/// 标题比较用归一化：保留方括号内的版本标记，用于版本冲突检测与相似度。
pub fn normalize_title(text: &str) -> String {
    normalize_common(text, true)
}

/// 搜索与歌手比较用归一化：去掉所有括号限定词。
pub fn normalize_for_search(text: &str) -> String {
    normalize_common(text, false)
}

fn jaro(left: &[char], right: &[char]) -> f64 {
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let window = left.len().max(right.len()) / 2;
    let window = window.saturating_sub(1);
    let mut left_match = vec![false; left.len()];
    let mut right_match = vec![false; right.len()];
    let mut matches = 0usize;
    for (i, ch) in left.iter().enumerate() {
        let start = i.saturating_sub(window);
        let end = (i + window + 1).min(right.len());
        for j in start..end {
            if !right_match[j] && *ch == right[j] {
                left_match[i] = true;
                right_match[j] = true;
                matches += 1;
                break;
            }
        }
    }
    if matches == 0 {
        return 0.0;
    }
    let mut transpositions = 0usize;
    let mut j = 0usize;
    for i in 0..left.len() {
        if !left_match[i] {
            continue;
        }
        while j < right.len() && !right_match[j] {
            j += 1;
        }
        if j < right.len() && left[i] != right[j] {
            transpositions += 1;
        }
        j += 1;
    }
    let m = matches as f64;
    (m / left.len() as f64
        + m / right.len() as f64
        + (m - transpositions as f64 / 2.0) / m)
        / 3.0
}

/// Jaro-Winkler：短文本匹配比编辑距离更适合歌名/歌手。
fn jaro_winkler(left: &str, right: &str) -> f64 {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    let similarity = jaro(&a, &b);
    if similarity <= 0.7 {
        return similarity;
    }
    let prefix = a
        .iter()
        .zip(b.iter())
        .take(4)
        .take_while(|(x, y)| x == y)
        .count();
    similarity + 0.1 * prefix as f64 * (1.0 - similarity)
}

fn similarity(left: &str, right: &str) -> f64 {
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    jaro_winkler(left, right)
}

fn comparable_tokens(value: &str) -> HashSet<&str> {
    value
        .split(' ')
        .filter(|token| token.chars().count() >= 2)
        .collect()
}

fn token_overlap(left: &str, right: &str) -> f64 {
    let a = comparable_tokens(left);
    let b = comparable_tokens(right);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let overlap = a.intersection(&b).count() as f64;
    ((overlap / a.len() as f64) + (overlap / b.len() as f64)) / 2.0
}

fn duration_similarity(local_ms: u64, remote_ms: u64) -> f64 {
    if local_ms == 0 || remote_ms == 0 {
        return 0.0;
    }
    let diff = (local_ms as f64 - remote_ms as f64).abs() / 1000.0;
    if diff <= 1.0 {
        1.0
    } else if diff >= 10.0 {
        0.0
    } else {
        1.0 - (diff - 1.0) / 9.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScriptKind {
    Latin,
    Cjk,
}

fn pure_script(text: &str) -> Option<ScriptKind> {
    let mut found: Option<ScriptKind> = None;
    for ch in text.chars() {
        if !ch.is_alphabetic() {
            continue;
        }
        let kind = if ch.is_ascii_alphabetic()
            || ('\u{00c0}'..='\u{024f}').contains(&ch)
        {
            ScriptKind::Latin
        } else if ('\u{3040}'..='\u{30ff}').contains(&ch)
            || ('\u{3400}'..='\u{4dbf}').contains(&ch)
            || ('\u{4e00}'..='\u{9fff}').contains(&ch)
            || ('\u{ac00}'..='\u{d7af}').contains(&ch)
            || ('\u{f900}'..='\u{faff}').contains(&ch)
        {
            ScriptKind::Cjk
        } else {
            return None;
        };
        match found {
            None => found = Some(kind),
            Some(existing) if existing != kind => return None,
            _ => {}
        }
    }
    found
}

fn is_cross_script(left: &str, right: &str) -> bool {
    match (pure_script(left), pure_script(right)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

fn useful_artist(value: &str) -> bool {
    !value.is_empty() && value != "unknown artist"
}

fn unknown_title(value: &str) -> bool {
    value.trim().is_empty() || value.trim().eq_ignore_ascii_case("unknown title")
}

/// 计算候选匹配分（0..100）。标题/歌手/时长加权，版本冲突直接判 0，
/// 时长差超过 20 秒追加惩罚，跨文字系统歌手封顶 94（不立即接受）。
pub fn score_match(
    title: &str,
    artist: &str,
    duration_ms: u64,
    candidate_title: &str,
    candidate_artist: &str,
    candidate_duration_ms: u64,
) -> i32 {
    if unknown_title(title) || unknown_title(candidate_title) {
        return 0;
    }
    // 版本标记惩罚：一方有而另一方没有，或两侧标记不同（Live vs Remix）→ 冲突。
    if version_markers(title) != version_markers(candidate_title) {
        return 0;
    }

    let target_title = normalize_title(title);
    let result_title = normalize_title(candidate_title);
    let target_artist = normalize_for_search(artist);
    let result_artist = normalize_for_search(candidate_artist);
    let title_sim = similarity(&target_title, &result_title);
    let mut artist_sim = similarity(&target_artist, &result_artist);
    let overlap = token_overlap(&target_artist, &result_artist);
    if overlap > 0.0 {
        artist_sim = artist_sim.max(overlap);
    }
    let duration_sim = duration_similarity(duration_ms, candidate_duration_ms);
    let has_artist = useful_artist(&target_artist) && useful_artist(&result_artist);
    let has_duration = duration_ms > 0 && candidate_duration_ms > 0;
    let cross_script = has_artist && is_cross_script(&target_artist, &result_artist);

    // 跨文字系统的歌手名无法比较，视为缺失证据而非 0 分：不参与加权（与原版一致）。
    let score_artist = has_artist && !cross_script;
    let mut total = if score_artist && has_duration {
        title_sim * 0.50 + artist_sim * 0.30 + duration_sim * 0.20
    } else if score_artist {
        title_sim * 0.60 + artist_sim * 0.40
    } else if has_duration {
        title_sim * 0.75 + duration_sim * 0.25
    } else {
        title_sim
    };

    if has_duration && duration_ms.abs_diff(candidate_duration_ms) > DURATION_CONFLICT_MS {
        total *= 0.8;
    }
    if cross_script {
        total = total.min(CROSS_SCRIPT_MAX_SCORE as f64 / 100.0);
    }
    (total * 100.0).round().clamp(0.0, 100.0) as i32
}

/// 候选是否达到录用线（80 分）。
pub fn is_admitted(score: i32) -> bool {
    score >= MIN_ACCEPTED_SCORE
}

/// 对搜索结果打分、去重、降序排序。min_score=80 供自动取词，0 供手动匹配页展示。
pub(crate) fn collect_candidates(
    title: &str,
    artist: &str,
    duration_ms: u64,
    results: &[(String, Vec<SearchSong>)],
    min_score: i32,
) -> Vec<Candidate> {
    let mut by_id: HashMap<u64, Candidate> = HashMap::new();
    for (variant, songs) in results {
        for song in songs {
            let score = score_match(
                title,
                artist,
                duration_ms,
                &song.name,
                &song.artist_names(),
                song.duration,
            );
            if score < min_score {
                continue;
            }
            let candidate = Candidate {
                id: song.id,
                name: song.name.clone(),
                artist: song.artist_names(),
                score,
                duration_ms: song.duration,
                variant: variant.clone(),
            };
            let replace = by_id
                .get(&song.id)
                .map(|existing| candidate.score > existing.score)
                .unwrap_or(true);
            if replace {
                by_id.insert(song.id, candidate);
            }
        }
    }
    let mut out: Vec<Candidate> = by_id.into_values().collect();
    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    out
}

// ===== 取词链 =====

struct FetchOutcome {
    source: String,
    song_id: Option<u64>,
    lyrics: Lyrics,
}

async fn fetch_lyric_by_id(id: u64) -> Option<Lyrics> {
    let resp = lyric_by_id(id).await.ok()?;
    if resp.lrc.lyric.trim().is_empty() && resp.yrc.lyric.trim().is_empty() {
        return None;
    }
    // 网易云对纯音乐返回"纯音乐，请欣赏"占位符——与主版本同样的处理：仍返回，
    // 由 UI 层显示"纯音乐"标签。
    Some(crate::lyrics::build(
        &resp.lrc.lyric,
        &resp.tlyric.lyric,
        &resp.yrc.lyric,
    ))
}

/// 供后台线程调用的同步入口。返回组装好的歌词。
/// 链路：内存/磁盘缓存 > 手动匹配记忆 > 本地 .lrc > SMTC 歌曲 ID > 标题搜索（可关）。
/// 优先级说明见文件头：记忆 ID 高于 SMTC ID 与搜索；本地 .lrc 介于记忆与 SMTC ID 之间；
/// 记忆存在但其 ID 失效时不回退到 SMTC ID（避免覆盖用户显式选择），仍可走本地与搜索。
pub fn fetch_lyrics_blocking(
    title: &str,
    artist: &str,
    song_id: Option<u64>,
) -> Option<Arc<Lyrics>> {
    fetch_lyrics_for_source(title, artist, song_id, "")
}

pub fn fetch_lyrics_for_source(title: &str, artist: &str, song_id: Option<u64>, source: &str) -> Option<Arc<Lyrics>> {
    let (preferences, local_enabled, directory) = crate::config::peek(|c| (c.player_preferences(source), c.enable_local_lyrics, c.local_lyrics_dir.clone()));
    // Automatic cache entries are scoped by source selection, including disabled providers.
    let key = format!("{}|{}|{}|{:?}|{}|{:?}", crate::config::Config::override_key(title, artist), source, local_enabled, preferences.providers, SEARCH_FALLBACK.load(Ordering::SeqCst), directory);
    let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| o.song_id));
    if let Some(hit) = cache_get_checked(&key, remembered) {
        return Some(hit);
    }
    let fetched = fetch_uncached_with_sources(title, artist, song_id, &preferences.enabled_sources(), local_enabled)?;
    let lyrics = Arc::new(fetched.lyrics);
    store_cache_from(&key, lyrics.clone(), fetched.song_id, &fetched.source);
    Some(lyrics)
}

fn fetch_uncached(title: &str, artist: &str, song_id: Option<u64>) -> Option<FetchOutcome> {
    fetch_uncached_with_sources(title, artist, song_id, &crate::config::PlayerSettings::for_player("").enabled_sources(), crate::config::peek(|c| c.enable_local_lyrics))
}

fn fetch_uncached_with_sources(title: &str, artist: &str, song_id: Option<u64>, sources: &[crate::online_sources::LyricSource], local_enabled: bool) -> Option<FetchOutcome> {
    let duration_ms = track_duration_ms();
    let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| o.song_id));

    // 1-3) 记忆 ID > 本地 .lrc > SMTC ID。这些步骤仍在网易云自己的 runtime 内完成。
    let early = runtime().block_on(async {
        if let Some(id) = remembered {
            if let Some(lyrics) = fetch_lyric_by_id(id).await {
                return Some(FetchOutcome {
                    source: "Netease".into(),
                    song_id: Some(id),
                    lyrics,
                });
            }
        }
        if let Some(lyrics) = local_enabled.then(|| local_lyrics(title, artist)).flatten() {
            return Some(FetchOutcome {
                source: "Local".into(),
                song_id: remembered,
                lyrics,
            });
        }
        if remembered.is_none() && sources.first() == Some(&crate::online_sources::LyricSource::Netease) {
            if let Some(id) = song_id {
                if let Some(lyrics) = fetch_lyric_by_id(id).await {
                    return Some(FetchOutcome {
                        source: "Netease".into(),
                        song_id: Some(id),
                        lyrics,
                    });
                }
            }
        }
        None
    });
    if early.is_some() {
        return early;
    }

    // 4) 标题搜索：改走统一多源解析器（网易/QQ/酷狗/LRCLIB 并发、早停、超时重试）。
    //    注意不要嵌套 runtime：resolve_online_blocking 有自己的 runtime。
    if !SEARCH_FALLBACK.load(Ordering::SeqCst) {
        return None;
    }
    let query = crate::online_sources::SearchQuery::new(title, artist, duration_ms);
    let report = crate::lyric_resolution::resolve_online_blocking(
        query,
        sources,
    );
    let hit = report.best?;
    let source_id = if hit.source() == crate::online_sources::LyricSource::Netease {
        hit.track.id.parse().ok()
    } else {
        // 非网易源没有 163 数字 ID：保留用户记忆 ID，避免下次缓存冲突。
        remembered
    };
    Some(FetchOutcome {
        source: format!("{:?}", hit.source()),
        song_id: source_id,
        lyrics: hit.lyrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_basic() {
        assert_eq!(urlencoding_encode("成人"), "%E6%88%90%E4%BA%BA");
        assert_eq!(urlencoding_encode("a b+c"), "a+b%2Bc");
    }

    #[test]
    fn score_exact_match_is_immediately_accepted() {
        let score = score_match("Midnight City", "M83", 244_000, "Midnight City", "M83", 244_000);
        assert!(score >= IMMEDIATE_ACCEPT_SCORE, "score = {score}");
        assert!(is_admitted(score));
    }

    #[test]
    fn score_rejects_one_sided_version_marker() {
        assert_eq!(
            score_match("Midnight City", "M83", 244_000, "Midnight City (Live)", "M83", 244_000),
            0
        );
        assert_eq!(
            score_match("Anti-Hero - ILLENIUM Remix", "Taylor Swift", 267_000,
                "Anti-Hero (Live)", "Taylor Swift", 267_000),
            0
        );
    }

    #[test]
    fn score_keeps_equivalent_version_markers_and_penalizes_duration_conflict() {
        let equivalent = score_match(
            "Anti-Hero - ILLENIUM Remix",
            "Taylor Swift",
            267_000,
            "Anti-Hero (Illenium Remix)",
            "Taylor Swift / ILLENIUM",
            267_000,
        );
        assert!(equivalent >= MIN_ACCEPTED_SCORE, "score = {equivalent}");
        let conflict = score_match("Midnight City", "M83", 244_000, "Midnight City", "M83", 270_000);
        assert!(conflict < equivalent, "conflict = {conflict}, equivalent = {equivalent}");
    }

    #[test]
    fn score_penalizes_wrong_artist_and_caps_cross_script() {
        let wrong_artist = score_match("Midnight City", "M83", 244_000, "Midnight City", "Coldplay", 244_000);
        assert!(!is_admitted(wrong_artist), "score = {wrong_artist}");
        let cross_script = score_match("新宝島", "魚韻", 305_000, "新宝島", "sakanaction", 306_000);
        assert!(is_admitted(cross_script), "score = {cross_script}");
        assert!(cross_script < IMMEDIATE_ACCEPT_SCORE);
        assert!(cross_script <= CROSS_SCRIPT_MAX_SCORE);
    }

    #[test]
    fn normalization_handles_simplified_diacritics_and_spaced_artists() {
        assert_eq!(normalize_for_search("Café, déjà vu!"), "cafe deja vu");
        assert_eq!(normalize_for_search("繁體專輯"), "繁体专辑");
        assert_eq!(normalize_for_search("R I T U A L / Tove Styrke"), "ritual tove styrke");
        assert_eq!(normalize_title("Anti-Hero (Illenium Remix)"), "anti hero illenium remix");
        assert_eq!(normalize_title("Midnight City (Radio Edit)"), "midnight city");
    }

    #[test]
    fn variants_are_planned_deduped_and_relaxed() {
        let variants = plan_search_variants(
            "Signal (Deluxe) feat. Guest",
            "Beyoncé feat. Zoë, Another Artist",
        );

        for id in ["exact", "normalized", "primary-artist", "relaxed-title"] {
            assert!(variants.iter().any(|v| v.id == id), "missing variant {id}");
        }
        let primary = variants.iter().find(|v| v.id == "primary-artist").unwrap();
        assert_eq!(primary.artist, "Beyoncé");
        let relaxed = variants.iter().find(|v| v.id == "relaxed-title").unwrap();
        assert!(!relaxed.title.to_lowercase().contains("deluxe"));
        assert!(!relaxed.title.to_lowercase().contains("feat"));
        let normalized = variants.iter().find(|v| v.id == "normalized").unwrap();
        assert_eq!(normalized.artist, "beyonce zoe another artist");

        let identical = plan_search_variants("Anti-Hero", "Taylor Swift");
        assert_eq!(identical.iter().filter(|v| v.id == "exact").count(), 1);
        assert!(!identical.iter().any(|v| v.id == "relaxed-title"));

        // SMTC 有时只有标题、没有歌手，仍须产生可查询的变体。
        let no_artist = plan_search_variants("歌名", "");
        assert_eq!(no_artist.len(), 1);
        assert_eq!(no_artist[0].title, "歌名");
        assert!(no_artist[0].artist.is_empty());
    }

    #[test]
    fn version_relaxed_variant_only_for_version_suffixes() {
        let versioned = plan_search_variants("Anti-Hero - ILLENIUM Remix", "Taylor Swift");
        let relaxed = versioned.iter().find(|v| v.id == "version-relaxed-title").unwrap();
        assert_eq!(relaxed.title, "Anti-Hero");
        let ordinary = plan_search_variants("Song - Chapter Two", "Artist");
        assert!(!ordinary.iter().any(|v| v.id == "version-relaxed-title"));
    }

    #[test]
    fn cache_file_name_is_sanitized_and_stable() {
        let name = cache_file_name("歌曲|歌手/with:weird?chars");
        assert!(name.starts_with(crate::lyric_cache::CACHE_FILE_PREFIX));
        assert!(name.ends_with(".json"));
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'));
        assert_eq!(name, cache_file_name("歌曲|歌手/with:weird?chars"));
        assert_ne!(name, cache_file_name("other key"));
    }

    #[test]
    fn disk_cache_path_and_envelope_roundtrip() {
        assert!(disk_cache_dir().ends_with("taskbar-lyrics-rs\\lyric-cache")
            || disk_cache_dir().ends_with("taskbar-lyrics-rs/lyric-cache"));
        let lyrics = crate::lyrics::build("[00:01.00]line", "", "");
        let key = "unit-test-cache-key";
        let payload = CachedLyrics {
            source: "Netease".into(),
            song_id: Some(42),
            lyrics,
        };
        let dir = std::env::temp_dir().join("taskbar-lyrics-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        let policy = disk_cache_policy();
        let now = crate::lyric_cache::now_secs();
        let written = crate::lyric_cache::write_record(&dir, key, payload, &policy, now).unwrap();
        let loaded = read_disk_cache(&dir, key).expect("cached lyrics must load");
        assert_eq!(loaded.song_id, Some(42));
        assert_eq!(loaded.lyrics.lines[0].words[0].text, "line");
        // parser/version/key 不匹配时视为未命中。
        let mut broken = written;
        broken.version += 1;
        std::fs::write(dir.join(cache_file_name(key)), serde_json::to_string(&broken).unwrap()).unwrap();
        assert!(read_disk_cache(&dir, key).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
