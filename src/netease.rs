//! 网易云音乐歌词获取：歌曲 ID 精确取词（InfLink 经 SMTC 流派字段提供 NCM-{id}），
//! 无 ID 时标题+歌手搜索兜底。优先 YRC 逐词，其次 LRC + 翻译。
//! 取词链：手动匹配记忆（歌词匹配页）> 本地 .lrc 目录 > 歌曲 ID > 标题搜索。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::Context as _;
use serde::Deserialize;

use crate::lyrics::Lyrics;

/// 网易云标题搜索兜底开关（歌曲 ID 精确取词不受影响）。设置页"播放源"可切换。
pub static SEARCH_FALLBACK: AtomicBool = AtomicBool::new(true);

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

// ===== 歌词匹配页共享状态（ui 轮询写入，设置页读取） =====

#[derive(Clone)]
pub struct Candidate {
    pub id: u64,
    pub name: String,
    pub artist: String,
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
        format!("共 {} 个候选，点击右侧\"使用\"记住该匹配", candidates.len())
    };
    st.candidates = candidates;
}

fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime")
    })
}

fn client() -> &'static reqwest::Client {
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

#[derive(Deserialize, Default)]
struct LyricBox {
    #[serde(default)]
    lyric: String,
}

#[derive(Deserialize, Default)]
struct LyricResponse {
    #[serde(default)]
    lrc: LyricBox,
    #[serde(default)]
    tlyric: LyricBox,
    #[serde(default)]
    yrc: LyricBox,
}

#[derive(Deserialize)]
struct SearchSong {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: Vec<SearchArtist>,
}

#[derive(Deserialize)]
struct SearchArtist {
    #[serde(default)]
    name: String,
}

impl SearchSong {
    fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn to_candidate(&self) -> Candidate {
        Candidate {
            id: self.id,
            name: self.name.clone(),
            artist: self.artist_names(),
        }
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

async fn lyric_by_id(id: u64) -> anyhow::Result<LyricResponse> {
    let url = format!("https://music.163.com/api/song/lyric?os=pc&id={id}&lv=-1&kv=-1&tv=-1&yv=-1");
    let resp = client()
        .get(&url)
        .send()
        .await
        .context("netease lyric request")?
        .error_for_status()
        .context("netease lyric http status")?
        .json::<LyricResponse>()
        .await
        .context("netease lyric decode")?;
    Ok(resp)
}

async fn search_web(title: &str, artist: &str, limit: usize) -> anyhow::Result<Vec<SearchSong>> {
    let query = if artist.is_empty() {
        title.to_string()
    } else {
        format!("{title} {artist}")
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

async fn search_song_id(title: &str, artist: &str) -> anyhow::Result<Option<u64>> {
    Ok(search_web(title, artist, 1).await?.first().map(|s| s.id))
}

/// 供后台线程调用的候选列表入口（歌词匹配页）。
pub fn search_candidates_blocking(title: &str, artist: &str) -> Vec<Candidate> {
    runtime().block_on(async {
        search_web(title, artist, 8)
            .await
            .unwrap_or_default()
            .iter()
            .map(|s| s.to_candidate())
            .collect()
    })
}

// ===== 歌词缓存（高级页"清除缓存"；只缓存网络结果，本地/记忆不占位） =====

use std::collections::HashMap;

static LYRICS_CACHE: std::sync::LazyLock<Mutex<HashMap<String, std::sync::Arc<Lyrics>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn cache_get(key: &str) -> Option<std::sync::Arc<Lyrics>> {
    LYRICS_CACHE.lock().unwrap().get(key).cloned()
}

pub fn cache_put(key: String, lyrics: std::sync::Arc<Lyrics>) {
    let mut cache = LYRICS_CACHE.lock().unwrap();
    if cache.len() >= 32 {
        // 简单淘汰：删任意一个（首个）
        if let Some(k) = cache.keys().next().cloned() {
            cache.remove(&k);
        }
    }
    cache.insert(key, lyrics);
}

/// 高级页"清除缓存"：清空歌词缓存。
pub fn clear_cache() {
    LYRICS_CACHE.lock().unwrap().clear();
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
        track: if artist.is_empty() {
            title.to_string()
        } else {
            format!("{} - {}", title, artist)
        },
        ..Default::default()
    };
    if title.trim().is_empty() {
        out.source = "当前无播放曲目".into();
        return out;
    }

    // 1) 记忆
    let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| (o.song_id, o.label.clone())));
    let remembered = remembered.clone();
    if let Some((id, label)) = &remembered {
        out.source = format!("记忆匹配（#{id} {}）", label);
        out.queries.push("歌词匹配页记忆".into());
    }
    // 2) 本地
    if out.source.is_empty() && local_lyrics(title, artist).is_some() {
        out.source = "本地歌词目录".into();
        out.queries.push("Documents\\TaskbarLyrics".into());
    }
    // 3) 网络：ID / 搜索
    let id = if let Some(id) = remembered.map(|(id, _)| id).or(song_id) {
        if out.source.is_empty() {
            out.source = format!("歌曲 ID（InfLink #{id}）");
        }
        Some(id)
    } else if SEARCH_FALLBACK.load(Ordering::SeqCst) {
        let query = if artist.is_empty() {
            title.to_string()
        } else {
            format!("{title} {artist}")
        };
        out.queries.push(format!("搜索：{query}"));
        let candidates = search_candidates_blocking(title, artist);
        out.candidates = candidates.iter().take(5).cloned().collect();
        match candidates.first() {
            Some(c) => {
                out.source = format!("标题搜索（#{}, {} - {}）", c.id, c.name, c.artist);
                Some(c.id)
            }
            None => {
                out.source = "无（没有找到候选）".into();
                None
            }
        }
    } else {
        out.queries.push("搜索兜底已关闭".into());
        out.source = "无（搜索兜底关闭且无 ID）".into();
        None
    };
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
    } else {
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
fn urlencoding_encode(text: &str) -> String {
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

/// 供后台线程调用的同步入口。返回组装好的歌词。
/// 链路：内存缓存 > 手动匹配记忆 > 本地 .lrc > 歌曲 ID（InfLink）> 标题搜索（可关）。
pub fn fetch_lyrics_blocking(
    title: &str,
    artist: &str,
    song_id: Option<u64>,
) -> Option<Lyrics> {
    let key = crate::config::Config::override_key(title, artist);
    if let Some(hit) = cache_get(&key) {
        return Some((*hit).clone());
    }
    let fetched = fetch_uncached(title, artist, song_id);
    if let Some(lyrics) = &fetched {
        cache_put(key, std::sync::Arc::new(lyrics.clone()));
    }
    fetched
}

fn fetch_uncached(title: &str, artist: &str, song_id: Option<u64>) -> Option<Lyrics> {
    runtime().block_on(async move {
        // 1) 手动匹配记忆（歌词匹配页"使用并记住"）
        let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| o.song_id));
        // 2) 本地歌词目录
        if let Some(lyrics) = local_lyrics(title, artist) {
            return Some(lyrics);
        }
        // 3) 歌曲 ID / 标题搜索
        let id = match remembered.or(song_id) {
            Some(id) => Some(id),
            None => {
                if !SEARCH_FALLBACK.load(Ordering::SeqCst) {
                    return None;
                }
                search_song_id(title, artist).await.ok().flatten()
            }
        };
        let id = id?;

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
}
