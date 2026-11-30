//! SMTC（系统媒体传输控制）监听：识别正在播放的歌曲与实时进度。
//! 网易云客户端装 InfLink-rs 后会提供每秒进度与流派字段里的歌曲 ID（NCM-{id}）。
//! windows-future 的 IAsyncOperation 是真异步（Completed+waker），直接在 gpui 执行器上 await。

use std::future::IntoFuture;
use std::time::Instant;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

#[derive(Debug, Clone)]
pub struct TrackSnapshot {
    pub title: String,
    pub artist: String,
    /// 网易云歌曲 ID（InfLink 写入流派字段 NCM-{id}）
    pub song_id: Option<u64>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub observed_at: Instant,
}

impl TrackSnapshot {
    /// 插值后的当前进度（播放中按经过时间外推）。
    pub fn effective_position_ms(&self) -> u64 {
        let mut pos = self.position_ms;
        if self.playing {
            pos += self.observed_at.elapsed().as_millis() as u64;
        }
        if let Some(total) = self.duration_ms {
            pos = pos.min(total);
        }
        pos
    }

    /// 歌曲身份键：优先歌曲 ID，其次 标题|歌手。
    pub fn key(&self) -> String {
        match self.song_id {
            Some(id) => format!("ncm:{id}"),
            None => format!("t:{}|{}", self.title, self.artist),
        }
    }
}

pub struct Smtc {
    manager: GlobalSystemMediaTransportControlsSessionManager,
}

impl Smtc {
    pub async fn connect() -> windows::core::Result<Self> {
        let manager =
            GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.into_future().await?;
        Ok(Self { manager })
    }

    /// 轮询一次。优先网易云会话；无网易云时退回第一个可读会话。
    pub async fn poll(&self) -> Option<TrackSnapshot> {
        let sessions = self.manager.GetSessions().ok()?;
        let count = sessions.Size().unwrap_or(0);
        let mut fallback = None;

        for i in 0..count {
            let Ok(session) = sessions.GetAt(i) else { continue };
            let source = session
                .SourceAppUserModelId()
                .map(|h| h.to_string())
                .unwrap_or_default();
            let is_netease = source.to_ascii_lowercase().contains("cloudmusic");

            if is_netease {
                if let Some(snapshot) = read_session(&session).await {
                    return Some(snapshot);
                }
            } else if fallback.is_none() {
                if let Some(snapshot) = read_session(&session).await {
                    fallback = Some(snapshot);
                }
            }
        }

        fallback
    }
}

async fn read_session(
    session: &GlobalSystemMediaTransportControlsSession,
) -> Option<TrackSnapshot> {
    let op = session.TryGetMediaPropertiesAsync().ok()?;
    let props = op.into_future().await.ok()?;

    let title = props.Title().ok()?.to_string();
    if title.trim().is_empty() {
        return None;
    }
    let artist = props.Artist().map(|a| a.to_string()).unwrap_or_default();

    // 流派字段携带 NCM-{id}（InfLink 写入）
    let mut song_id = None;
    if let Ok(genres) = props.Genres() {
        for genre in genres {
            if let Some(id) = genre.to_string().strip_prefix("NCM-") {
                song_id = id.trim().parse::<u64>().ok();
                break;
            }
        }
    }

    let playing = matches!(
        session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
    );

    let timeline = session.GetTimelineProperties().ok()?;
    let position_ms = (timeline.Position().ok()?.Duration / 10_000).max(0) as u64;
    let end = timeline.EndTime().ok()?.Duration;
    let duration_ms = (end > 0).then(|| (end / 10_000).max(0) as u64);

    Some(TrackSnapshot {
        title,
        artist,
        song_id,
        playing,
        position_ms,
        duration_ms,
        observed_at: Instant::now(),
    })
}
