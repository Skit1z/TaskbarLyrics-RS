//! 在线歌词源：网易云 / QQ 音乐 / 酷狗 / LRCLIB 的统一接口。
//!
//! 每个源只需实现 [`LyricProvider`]：`fetch` 在查询上做搜索 + 取词 + 解析，
//! 返回统一结构 [`SourceHit`]（含 [`Lyrics`] 与复用网易云打分器的匹配分）。
//! 并发、超时、取消、重试与早停由 `lyric_resolution` 负责。
//!
//! 公开端点与限制（接口均为非官方/公开 HTTP，随时可能变更）：
//! * 网易云：`music.163.com/api/search/get/web` + `/api/song/lyric`（需 Referer/Cookie）。
//! * QQ：`c.y.qq.com/soso/fcgi-bin/client_search_cp` +
//!   `c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg`（需 Referer `y.qq.com`；
//!   歌词返回 base64，含 `trans` 翻译；QRC 加密歌词不支持）。
//! * 酷狗：`lyrics.kugou.com/search` + `/download`（content 为 base64，charset 可能 gbk；
//!   这里只请求 `format=lrc`，服务端若返回加密 KRC 则跳过）。
//! * LRCLIB：官方 `https://lrclib.net/api/search`（任务书中的旧域名
//!   `https://api.lrclib.net/search` 作为备用）。无需 key，但须带 User-Agent；
//!   只解析 `syncedLyrics`/`plainLyrics`，`lyricsfile` 的逐词 YAML 暂不解析；
//!   搜索接口不接受 duration，故按 ±2 秒在本地过滤。

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Context as _;
use serde::Deserialize;
use serde_json::Value;

use crate::lyrics::Lyrics;
use crate::netease;

/// 统一歌词源标识。顺序即默认并发启动顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LyricSource {
    Netease,
    QqMusic,
    Kugou,
    Lrclib,
}

impl LyricSource {
    /// 全部信任源；自动取词默认并发查询这些源。
    pub const ALL: [LyricSource; 4] = [
        LyricSource::Netease,
        LyricSource::QqMusic,
        LyricSource::Kugou,
        LyricSource::Lrclib,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LyricSource::Netease => "网易云音乐",
            LyricSource::QqMusic => "QQ 音乐",
            LyricSource::Kugou => "酷狗音乐",
            LyricSource::Lrclib => "LRCLIB",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LyricSource::Netease => "netease",
            LyricSource::QqMusic => "qqmusic",
            LyricSource::Kugou => "kugou",
            LyricSource::Lrclib => "lrclib",
        }
    }

    /// 供设置页/配置解析的名称（大小写不敏感，兼容中文名与 `qq`/`qq_music` 写法）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "netease" | "网易云" | "网易云音乐" | "ncm" => Some(Self::Netease),
            "qq" | "qqmusic" | "qq_music" | "qq音乐" => Some(Self::QqMusic),
            "kugou" | "酷狗" | "酷狗音乐" => Some(Self::Kugou),
            "lrclib" | "lrc_lib" => Some(Self::Lrclib),
            _ => None,
        }
    }
}

/// 查询输入；时长为毫秒，0 表示未知。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
}

impl SearchQuery {
    pub fn new(title: &str, artist: &str, duration_ms: u64) -> Self {
        Self {
            title: title.to_string(),
            artist: artist.to_string(),
            duration_ms,
        }
    }
}

/// 搜索阶段的统一候选元数据（不同源的 id/fetch_key 含义不同）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceTrack {
    pub source: LyricSource,
    /// 该源内的稳定标识（网易/QQ/LRCLIB 为字符串 ID，酷狗为歌词 id）。
    pub id: String,
    /// 取词密钥：酷狗为 accesskey，其他源为空。
    pub fetch_key: String,
    pub name: String,
    pub artist: String,
    pub duration_ms: u64,
    /// 复用 `netease::score_match` 得到的 0..100 匹配分。
    pub score: i32,
}

impl SourceTrack {
    pub fn new(
        source: LyricSource,
        id: impl Into<String>,
        name: impl Into<String>,
        artist: impl Into<String>,
        duration_ms: u64,
    ) -> Self {
        Self {
            source,
            id: id.into(),
            fetch_key: String::new(),
            name: name.into(),
            artist: artist.into(),
            duration_ms,
            score: 0,
        }
    }
}

/// 取词完成后的统一结果：元数据 + 已解析歌词。
#[derive(Debug, Clone)]
pub struct SourceHit {
    pub track: SourceTrack,
    pub lyrics: Lyrics,
}

impl SourceHit {
    pub fn score(&self) -> i32 {
        self.track.score
    }

    pub fn source(&self) -> LyricSource {
        self.track.source
    }
}

/// 源适配器。返回的 future 必须是 `Send`，以便被 `tokio::spawn` 并发调度。
pub type SourceFuture<'a> =
    Pin<Box<dyn Future<Output = anyhow::Result<Vec<SourceHit>>> + Send + 'a>>;

pub trait LyricProvider: Send + Sync {
    fn source(&self) -> LyricSource;

    /// 搜索、取词、解析；由调用方施加超时/取消/重试。
    /// `Err` 表示网络或解析失败（可重试），`Ok(vec![])` 表示确实没有候选。
    fn fetch<'a>(&'a self, query: &'a SearchQuery, cancel: &'a AtomicBool) -> SourceFuture<'a>;
}

impl LyricProvider for LyricSource {
    fn source(&self) -> LyricSource {
        *self
    }

    fn fetch<'a>(&'a self, query: &'a SearchQuery, cancel: &'a AtomicBool) -> SourceFuture<'a> {
        match self {
            LyricSource::Netease => Box::pin(fetch_netease(query, cancel)),
            LyricSource::QqMusic => Box::pin(fetch_qq(query, cancel)),
            LyricSource::Kugou => Box::pin(fetch_kugou(query, cancel)),
            LyricSource::Lrclib => Box::pin(fetch_lrclib(query, cancel)),
        }
    }
}

fn cancelled(cancel: &AtomicBool) -> anyhow::Error {
    let _ = cancel;
    anyhow::anyhow!("cancelled by early stop")
}

// ===== HTTP 客户端与通用工具 =====

const USER_AGENT: &str = "taskbar-lyrics-rs/0.1 (https://github.com/taskbar-lyrics/taskbar-lyrics-rs)";
const RETRY_AFTER_CAP: Duration = Duration::from_secs(2);

static QQ_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static KUGOU_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static LRCLIB_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn client(source: LyricSource) -> &'static reqwest::Client {
    match source {
        LyricSource::Netease => netease::client(),
        LyricSource::QqMusic => QQ_CLIENT.get_or_init(|| {
            build_client("https://y.qq.com/")
        }),
        LyricSource::Kugou => KUGOU_CLIENT.get_or_init(|| {
            build_client("https://www.kugou.com/")
        }),
        LyricSource::Lrclib => LRCLIB_CLIENT.get_or_init(|| {
            build_client("https://lrclib.net/")
        }),
    }
}

fn build_client(referer: &str) -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(value) = referer.parse() {
        headers.insert(reqwest::header::REFERER, value);
    }
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(headers)
        // 外层 tokio::time::timeout(5s) 才是真正的截止线；这里仅作兜底。
        .timeout(Duration::from_secs(30))
        .build()
        .expect("build online lyrics http client")
}

/// 百分号编码：空格编码为 `%20`，其余非 unreserved 字节按 UTF-8 逐字节编码。
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 兼容 JSONP（`callback({...})` / `cb({"..."})`）与裸 JSON。
pub fn unwrap_jsonp(body: &str) -> &str {
    let body = body.trim();
    if body.starts_with('{') || body.starts_with('[') {
        return body;
    }
    match (body.find('('), body.rfind(')')) {
        (Some(start), Some(end)) if end > start => body[start + 1..end].trim(),
        _ => body,
    }
}

/// 极简 base64 解码（无外部依赖）：忽略空白，兼容 URL-safe 的 `-`/`_`。
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn digit(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let value = digit(byte)?;
        acc = (acc << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

/// 按 charset 标签解码字节；未知标签按 UTF-8 处理。
pub fn decode_charset(bytes: &[u8], label: &str) -> String {
    let lowered = label.trim().to_ascii_lowercase();
    let label = match lowered.as_str() {
        "utf8" | "utf-8" | "" => "utf-8",
        "gb2312" => "gbk",
        other => other,
    };
    let encoding = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// QQ/酷狗歌词字段：先按 base64 解码，失败（或不是 UTF-8）时按原文返回，
/// 因而同时兼容 `nobase64=1` 的明文响应。
fn decode_base64_or_plain(raw: &str) -> String {
    match base64_decode(raw) {
        Some(bytes) if !bytes.is_empty() => {
            match String::from_utf8(bytes) {
                Ok(text) if !text.trim().is_empty() => text,
                _ => raw.to_string(),
            }
        }
        _ => raw.to_string(),
    }
}

fn json_value(body: &str) -> anyhow::Result<Value> {
    serde_json::from_str(unwrap_jsonp(body)).context("decode JSON response")
}

fn value_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn value_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// 酷狗的 duration 有时是秒、有时是毫秒；小于 1000 视为秒。
fn normalize_duration(value: u64) -> u64 {
    if value > 0 && value < 1000 {
        value * 1000
    } else {
        value
    }
}

async fn get_text(
    source: LyricSource,
    url: &str,
    cancel: &AtomicBool,
) -> anyhow::Result<String> {
    if cancel.load(Ordering::SeqCst) {
        return Err(cancelled(cancel));
    }
    let response = client(source)
        .get(url)
        .send()
        .await
        .with_context(|| format!("{} request", source.label()))?;
    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::SERVICE_UNAVAILABLE
    {
        // 429/503 的 Retry-After 交给 lyric_resolution 的退避重试；封顶避免长阻塞。
        let delay = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .map(|secs| Duration::from_secs(secs.min(2)))
            .unwrap_or(RETRY_AFTER_CAP);
        tokio::time::sleep(delay).await;
    }
    let text = response
        .text()
        .await
        .with_context(|| format!("{} response body", source.label()))?;
    if !status.is_success() {
        anyhow::bail!("{} HTTP {status}", source.label());
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(cancelled(cancel));
    }
    Ok(text)
}

fn score_tracks(tracks: &mut [SourceTrack], query: &SearchQuery) {
    for track in tracks {
        track.score = netease::score_match(
            &query.title,
            &query.artist,
            query.duration_ms,
            &track.name,
            &track.artist,
            track.duration_ms,
        );
    }
}

fn admitted_tracks(mut tracks: Vec<SourceTrack>, query: &SearchQuery) -> Vec<SourceTrack> {
    score_tracks(&mut tracks, query);
    tracks.retain(|t| netease::is_admitted(t.score));
    tracks.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    tracks.truncate(4);
    tracks
}

fn make_hit(track: SourceTrack, lyrics: Lyrics) -> SourceHit {
    SourceHit { track, lyrics }
}

// ===== 网易云 =====

async fn fetch_netease(query: &SearchQuery, cancel: &AtomicBool) -> anyhow::Result<Vec<SourceHit>> {
    if !netease::SEARCH_FALLBACK.load(Ordering::SeqCst) {
        return Ok(Vec::new());
    }
    let variants = netease::plan_search_variants(&query.title, &query.artist);
    let results = netease::search_all_variants(variants, cancel).await;
    let songs: Vec<netease::SearchSong> = results
        .into_iter()
        .flat_map(|(_, songs)| songs)
        .collect();
    let mut tracks: Vec<SourceTrack> = songs
        .into_iter()
        .map(|song| {
            SourceTrack::new(
                LyricSource::Netease,
                song.id.to_string(),
                song.name.clone(),
                song.artist_names(),
                song.duration,
            )
        })
        .collect();
    // 去重：同一 ID 只保留一次。
    let mut seen = std::collections::HashSet::new();
    tracks.retain(|t| seen.insert(t.id.clone()));
    let tracks = admitted_tracks(tracks, query);

    let mut hits = Vec::new();
    for track in tracks {
        if cancel.load(Ordering::SeqCst) {
            return Err(cancelled(cancel));
        }
        let id: u64 = match track.id.parse() {
            Ok(id) => id,
            Err(_) => continue,
        };
        if let Ok(response) = netease::lyric_by_id(id).await {
            let lyrics = crate::lyrics::build(
                &response.lrc.lyric,
                &response.tlyric.lyric,
                &response.yrc.lyric,
            );
            if !lyrics.lines.is_empty() {
                hits.push(make_hit(track, lyrics));
            }
        }
        if hits.iter().any(|h| h.score() >= netease::IMMEDIATE_ACCEPT_SCORE) {
            break;
        }
    }
    Ok(hits)
}

// ===== QQ 音乐 =====

pub fn qq_search_url(title: &str, artist: &str, limit: usize) -> String {
    let keyword = if artist.trim().is_empty() {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?format=json&p=1&n={limit}&w={}",
        url_encode(&keyword)
    )
}

pub fn qq_lyric_url(mid: &str) -> String {
    format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?format=json&nosign=1&g_tk=5381&inCharset=utf8&outCharset=utf-8&songmid={}",
        url_encode(mid)
    )
}

/// 解析 QQ 搜索响应，兼容 JSONP 包装、`data.song.list` 与 `song.list` 两种形状。
pub fn parse_qq_search(body: &str) -> Vec<SourceTrack> {
    let Ok(value) = json_value(body) else {
        return Vec::new();
    };
    let Some(list) = value
        .pointer("/data/song/list")
        .or_else(|| value.pointer("/song/list"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let mid = value_string(item.get("songmid"));
            if mid.is_empty() {
                return None;
            }
            let name = value_string(item.get("songname").or_else(|| item.get("title")));
            let artist = item
                .get("singer")
                .and_then(Value::as_array)
                .map(|singers| {
                    singers
                        .iter()
                        .filter_map(|s| {
                            let n = value_string(s.get("name"));
                            (!n.is_empty()).then_some(n)
                        })
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default();
            let duration_ms = value_u64(item.get("interval")) * 1000;
            Some(SourceTrack::new(
                LyricSource::QqMusic,
                mid,
                name,
                artist,
                duration_ms,
            ))
        })
        .collect()
}

/// 解析 QQ 歌词响应：返回 (LRC, 翻译 LRC)，字段为 base64（兼容明文）。
pub fn parse_qq_lyric(body: &str) -> Option<(String, String)> {
    let value = json_value(body).ok()?;
    let lyric = value_string(value.get("lyric"));
    if lyric.is_empty() {
        return None;
    }
    let trans = value_string(value.get("trans"));
    Some((decode_base64_or_plain(&lyric), decode_base64_or_plain(&trans)))
}

async fn fetch_qq(query: &SearchQuery, cancel: &AtomicBool) -> anyhow::Result<Vec<SourceHit>> {
    let url = qq_search_url(&query.title, &query.artist, 8);
    let body = get_text(LyricSource::QqMusic, &url, cancel).await?;
    let tracks = admitted_tracks(parse_qq_search(&body), query);

    let mut hits = Vec::new();
    for track in tracks {
        if cancel.load(Ordering::SeqCst) {
            return Err(cancelled(cancel));
        }
        let lyric_url = qq_lyric_url(&track.id);
        // 单条歌词失败不拖垮整个源，继续尝试下一个候选。
        let Ok(body) = get_text(LyricSource::QqMusic, &lyric_url, cancel).await else {
            continue;
        };
        if let Some((lrc, trans)) = parse_qq_lyric(&body) {
            let lyrics = crate::lyrics::build(&lrc, &trans, "");
            if !lyrics.lines.is_empty() {
                hits.push(make_hit(track, lyrics));
            }
        }
        if hits.iter().any(|h| h.score() >= netease::IMMEDIATE_ACCEPT_SCORE) {
            break;
        }
    }
    Ok(hits)
}

// ===== 酷狗 =====

pub fn kugou_search_url(title: &str, artist: &str, duration_ms: u64) -> String {
    let keyword = if artist.trim().is_empty() {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    format!(
        "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={}&duration={}&hash=",
        url_encode(&keyword),
        duration_ms
    )
}

pub fn kugou_download_url(id: &str, accesskey: &str) -> String {
    format!(
        "https://lyrics.kugou.com/download?ver=1&client=pc&id={}&accesskey={}&format=lrc&charset=utf-8",
        url_encode(id),
        url_encode(accesskey)
    )
}

/// 解析酷狗搜索结果；`id` 与 `accesskey` 需一起用于下载。
pub fn parse_kugou_search(body: &str) -> Vec<SourceTrack> {
    let Ok(value) = json_value(body) else {
        return Vec::new();
    };
    let status = value_u64(value.get("status"));
    let info = value_string(value.get("info"));
    if status != 200 && !info.eq_ignore_ascii_case("OK") {
        return Vec::new();
    }
    let Some(list) = value.get("candidates").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let id = value_string(item.get("id"));
            if id.is_empty() {
                return None;
            }
            let mut track = SourceTrack::new(
                LyricSource::Kugou,
                &id,
                value_string(item.get("song")),
                value_string(item.get("artist")),
                normalize_duration(value_u64(item.get("duration"))),
            );
            track.fetch_key = value_string(item.get("accesskey"));
            Some(track)
        })
        .collect()
}

/// 解析酷狗下载响应：base64 content + charset；加密 KRC 返回 `None`。
pub fn parse_kugou_download(body: &str) -> Option<(String, String)> {
    let value = json_value(body).ok()?;
    if value_u64(value.get("status")) != 200 {
        return None;
    }
    let fmt = value_string(value.get("fmt")).to_ascii_lowercase();
    if fmt == "krc" {
        return None;
    }
    let content = value_string(value.get("content"));
    let bytes = base64_decode(&content)?;
    let charset = value_string(value.get("charset"));
    let lrc = decode_charset(&bytes, &charset);
    let trans = value
        .get("transcontent")
        .and_then(|v| v.as_str())
        .and_then(base64_decode)
        .map(|bytes| decode_charset(&bytes, &charset))
        .unwrap_or_default();
    Some((lrc, trans))
}

async fn fetch_kugou(query: &SearchQuery, cancel: &AtomicBool) -> anyhow::Result<Vec<SourceHit>> {
    let url = kugou_search_url(&query.title, &query.artist, query.duration_ms);
    let body = get_text(LyricSource::Kugou, &url, cancel).await?;
    let tracks = admitted_tracks(parse_kugou_search(&body), query);

    let mut hits = Vec::new();
    for track in tracks {
        if cancel.load(Ordering::SeqCst) || track.fetch_key.is_empty() {
            continue;
        }
        let download_url = kugou_download_url(&track.id, &track.fetch_key);
        let Ok(body) = get_text(LyricSource::Kugou, &download_url, cancel).await else {
            continue;
        };
        if let Some((lrc, trans)) = parse_kugou_download(&body) {
            let lyrics = crate::lyrics::build(&lrc, &trans, "");
            if !lyrics.lines.is_empty() {
                hits.push(make_hit(track, lyrics));
            }
        }
        if hits.iter().any(|h| h.score() >= netease::IMMEDIATE_ACCEPT_SCORE) {
            break;
        }
    }
    // 搜到候选但歌词不可用属于正常空结果，不触发上层重试。
    Ok(hits)
}

// ===== LRCLIB =====

pub fn lrclib_search_url(title: &str, artist: &str) -> String {
    format!(
        "https://lrclib.net/api/search?track_name={}&artist_name={}",
        url_encode(title.trim()),
        url_encode(artist.trim())
    )
}

/// 旧域名备用端点；当前官方端点见 [`lrclib_search_url`]。
pub fn lrclib_legacy_search_url(title: &str, artist: &str) -> String {
    format!(
        "https://api.lrclib.net/search?track_name={}&artist_name={}",
        url_encode(title.trim()),
        url_encode(artist.trim())
    )
}

#[derive(Debug, Clone, Deserialize)]
pub struct LrclibRecord {
    #[serde(default)]
    pub id: u64,
    #[serde(default, rename = "trackName", alias = "name")]
    pub track_name: String,
    #[serde(default, rename = "artistName")]
    pub artist_name: String,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default, rename = "syncedLyrics")]
    pub synced_lyrics: Option<String>,
    #[serde(default, rename = "plainLyrics")]
    pub plain_lyrics: Option<String>,
}

impl LrclibRecord {
    /// 纯音乐/无歌词记录返回空文本。
    pub fn lrc_text(&self) -> String {
        if self.instrumental {
            return String::new();
        }
        self.synced_lyrics
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.plain_lyrics.as_deref())
            .unwrap_or_default()
            .to_string()
    }
}

pub fn parse_lrclib_search(body: &str) -> Vec<LrclibRecord> {
    serde_json::from_str::<Vec<LrclibRecord>>(unwrap_jsonp(body)).unwrap_or_default()
}

async fn fetch_lrclib(query: &SearchQuery, cancel: &AtomicBool) -> anyhow::Result<Vec<SourceHit>> {
    let url = lrclib_search_url(&query.title, &query.artist);
    let body = match get_text(LyricSource::Lrclib, &url, cancel).await {
        Ok(body) if serde_json::from_str::<Vec<LrclibRecord>>(unwrap_jsonp(&body)).is_ok() => body,
        // 旧域名兜底（对老用户/地区 DNS 生效）；失败仍走 429 重试逻辑。
        _ => {
            let legacy = lrclib_legacy_search_url(&query.title, &query.artist);
            get_text(LyricSource::Lrclib, &legacy, cancel).await?
        }
    };
    let records = parse_lrclib_search(&body);
    let tracks: Vec<SourceTrack> = records
        .iter()
        .filter(|r| {
            // 搜索接口不接受 duration；时长已知时按 ±2 秒过滤。
            query.duration_ms == 0
                || r.duration <= 0.0
                || (r.duration * 1000.0 - query.duration_ms as f64).abs() <= 2000.0
        })
        .map(|r| {
            SourceTrack::new(
                LyricSource::Lrclib,
                r.id.to_string(),
                &r.track_name,
                &r.artist_name,
                (r.duration * 1000.0) as u64,
            )
        })
        .collect();
    let tracks = admitted_tracks(tracks, query);

    // admitted_tracks 会排序，因此这里用候选 id 回查原始记录。
    let mut hits = Vec::new();
    for track in tracks {
        if cancel.load(Ordering::SeqCst) {
            return Err(cancelled(cancel));
        }
        let id: u64 = match track.id.parse() {
            Ok(id) => id,
            Err(_) => continue,
        };
        let Some(record) = records.iter().find(|r| r.id == id) else {
            continue;
        };
        let lrc = record.lrc_text();
        if lrc.is_empty() {
            continue;
        }
        let lyrics = crate::lyrics::build(&lrc, "", "");
        if !lyrics.lines.is_empty() {
            hits.push(make_hit(track, lyrics));
        }
        if hits.iter().any(|h| h.score() >= netease::IMMEDIATE_ACCEPT_SCORE) {
            break;
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_parse_and_labels() {
        assert_eq!(LyricSource::parse(" QQ音乐 "), Some(LyricSource::QqMusic));
        assert_eq!(LyricSource::parse("kugou"), Some(LyricSource::Kugou));
        assert_eq!(LyricSource::parse("LRCLIB"), Some(LyricSource::Lrclib));
        assert_eq!(LyricSource::parse("ncm"), Some(LyricSource::Netease));
        assert_eq!(LyricSource::parse("nope"), None);
        assert_eq!(LyricSource::QqMusic.label(), "QQ 音乐");
        assert_eq!(LyricSource::ALL.len(), 4);
    }

    #[test]
    fn url_encoding_and_construction() {
        assert_eq!(url_encode("a b&c"), "a%20b%26c");
        assert_eq!(url_encode("中文"), "%E4%B8%AD%E6%96%87");
        let qq = qq_search_url("海阔天空", "Beyond", 8);
        assert!(qq.starts_with("https://c.y.qq.com/soso/fcgi-bin/client_search_cp?"));
        assert!(qq.contains("n=8"));
        assert!(qq.contains("%E6%B5%B7%E9%98%94%E5%A4%A9%E7%A9%BA"));
        let lyric = qq_lyric_url("004Z2I3P2xGSdP");
        assert_eq!(
            lyric,
            "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?format=json&nosign=1&g_tk=5381&inCharset=utf8&outCharset=utf-8&songmid=004Z2I3P2xGSdP"
        );
        let kg = kugou_search_url("Test Song", "Artist", 233_000);
        assert!(kg.starts_with("https://lyrics.kugou.com/search?"));
        assert!(kg.contains("keyword=Test%20Song%20Artist"));
        assert!(kg.contains("duration=233000"));
        let dl = kugou_download_url("123", "key/with+chars");
        assert!(dl.contains("id=123"));
        assert!(dl.contains("accesskey=key%2Fwith%2Bchars"));
        assert!(dl.contains("format=lrc&charset=utf-8"));
        let lrclib = lrclib_search_url("I Want to Live", "Borislav Slavov");
        assert_eq!(
            lrclib,
            "https://lrclib.net/api/search?track_name=I%20Want%20to%20Live&artist_name=Borislav%20Slavov"
        );
        assert!(lrclib_legacy_search_url("a", "b").starts_with("https://api.lrclib.net/search?"));
    }

    #[test]
    fn jsonp_and_base64_helpers() {
        assert_eq!(unwrap_jsonp("callback({\"a\":1})"), "{\"a\":1}");
        assert_eq!(unwrap_jsonp(" {\"a\":1} "), "{\"a\":1}");
        assert_eq!(base64_decode("YWJj").unwrap(), b"abc");
        assert_eq!(base64_decode(&"Y Q==".replace(' ', "")).unwrap(), b"a");
        assert_eq!(base64_decode("!bad"), None); // 非法字符
        assert_eq!(decode_charset(&base64_decode("xOO6ww==").unwrap(), "gbk"), "你好");
        assert_eq!(decode_charset(b"abc", "utf8"), "abc");
    }

    #[test]
    fn parse_qq_search_and_lyric() {
        let body = r#"callback({"code":0,"data":{"song":{"list":[
            {"songid":123,"songmid":"mid-1","songname":"海阔天空","singer":[{"name":"Beyond"},{"name":"X"}],"interval":305},
            {"songid":124,"songmid":"mid-2","songname":"No Artist","singer":[],"interval":0}
        ]}}})"#;
        let tracks = parse_qq_search(body);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, "mid-1");
        assert_eq!(tracks[0].artist, "Beyond/X");
        assert_eq!(tracks[0].duration_ms, 305_000);
        assert_eq!(tracks[1].artist, "");

        let lyric = format!(
            "{{\"code\":0,\"lyric\":\"{}\",\"trans\":\"{}\"}}",
            base64_encode_for_test("[00:01.00]hello\n"),
            base64_encode_for_test("[00:01.00]你好\n")
        );
        let (lrc, trans) = parse_qq_lyric(&lyric).unwrap();
        assert_eq!(lrc, "[00:01.00]hello\n");
        assert_eq!(trans, "[00:01.00]你好\n");
        assert_eq!(parse_qq_lyric("{}"), None);
    }

    #[test]
    fn parse_kugou_search_and_download() {
        let body = r#"{"status":200,"info":"OK","candidates":[
            {"id":"987","accesskey":"abc+def","song":"光るなら","artist":"goose house","duration":233},
            {"id":"988","accesskey":"k","song":"x","artist":"y","duration":233000}
        ]}"#;
        let tracks = parse_kugou_search(body);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, "987");
        assert_eq!(tracks[0].fetch_key, "abc+def");
        assert_eq!(tracks[0].duration_ms, 233_000);
        assert_eq!(tracks[1].duration_ms, 233_000);
        assert!(parse_kugou_search(r#"{"status":500,"candidates":[]}"#).is_empty());

        let download = format!(
            "{{\"status\":200,\"charset\":\"utf8\",\"fmt\":\"lrc\",\"content\":\"{}\"}}",
            base64_encode_for_test("[00:10.00]你好\n")
        );
        let (lrc, trans) = parse_kugou_download(&download).unwrap();
        assert_eq!(lrc, "[00:10.00]你好\n");
        assert!(trans.is_empty());
        assert_eq!(
            parse_kugou_download(r#"{"status":200,"fmt":"krc","content":"YQ=="}"#),
            None
        );
    }

    #[test]
    fn parse_lrclib_records() {
        let body = r#"[
          {"id":3396226,"trackName":"I Want to Live","artistName":"Borislav Slavov","duration":233,"instrumental":false,"syncedLyrics":"[00:17.12]I feel your breath\n","plainLyrics":"I feel your breath"},
          {"id":9,"trackName":"Instrumental","artistName":"X","duration":100,"instrumental":true,"syncedLyrics":null,"plainLyrics":null}
        ]"#;
        let records = parse_lrclib_search(body);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].lrc_text(), "[00:17.12]I feel your breath\n");
        assert!(records[1].lrc_text().is_empty());
        assert!(parse_lrclib_search("not json").is_empty());
    }

    #[test]
    fn query_scoring_and_admission() {
        let query = SearchQuery::new("I Want to Live", "Borislav Slavov", 233_000);
        let mut tracks = vec![
            SourceTrack::new(
                LyricSource::Lrclib,
                "1",
                "I Want to Live",
                "Borislav Slavov",
                233_000,
            ),
            SourceTrack::new(LyricSource::Lrclib, "2", "Unrelated", "Nobody", 10_000),
        ];
        score_tracks(&mut tracks, &query);
        assert!(tracks[0].score >= netease::IMMEDIATE_ACCEPT_SCORE);
        assert!(tracks[1].score < netease::MIN_ACCEPTED_SCORE);
        let admitted = admitted_tracks(tracks, &query);
        assert_eq!(admitted.len(), 1);
        assert_eq!(admitted[0].id, "1");
    }

    /// 测试用的最小 base64 编码器（生产代码只需要解码）。
    pub(crate) fn base64_encode_for_test(input: &str) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = input.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
            let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
            let packed = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[((packed >> 18) & 63) as usize] as char);
            out.push(ALPHABET[((packed >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[((packed >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[(packed & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }
}
