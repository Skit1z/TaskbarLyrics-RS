//! 网易云音乐歌词获取：歌曲 ID 精确取词（InfLink 经 SMTC 流派字段提供 NCM-{id}），
//! 无 ID 时标题+歌手搜索兜底。优先 YRC 逐词，其次 LRC + 翻译。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use anyhow::Context as _;
use serde::Deserialize;

use crate::lyrics::Lyrics;

/// 网易云标题搜索兜底开关（歌曲 ID 精确取词不受影响）。设置页"播放源"可切换。
pub static SEARCH_FALLBACK: AtomicBool = AtomicBool::new(true);

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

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

async fn search_song_id(title: &str, artist: &str) -> anyhow::Result<Option<u64>> {
    let query = if artist.is_empty() {
        title.to_string()
    } else {
        format!("{title} {artist}")
    };
    let url = format!(
        "https://music.163.com/api/search/get/web?s={}&type=1&offset=0&limit=5",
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

    Ok(resp
        .result
        .and_then(|r| r.songs.into_iter().next().map(|s| s.id)))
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
pub fn fetch_lyrics_blocking(
    title: &str,
    artist: &str,
    song_id: Option<u64>,
) -> Option<Lyrics> {
    runtime().block_on(async move {
        let id = match song_id {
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
