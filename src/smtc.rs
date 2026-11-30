//! SMTC（系统媒体传输控制）监听：识别正在播放的歌曲与实时进度。
//! 网易云客户端装 InfLink-rs 后会提供每秒进度与流派字段里的歌曲 ID（NCM-{id}）。
//! windows-future 的 IAsyncOperation 是真异步（Completed+waker），直接在 gpui 执行器上 await。

use std::future::IntoFuture;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::IRandomAccessStreamReference;

#[derive(Debug, Clone)]
pub enum MediaCmd {
    Toggle,
    Next,
    Prev,
}

/// 设置页来源优先级展示用：当前会话 AppId 快照（SettingsWindow 每 2s 刷新）
pub static APP_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Clone)]
pub struct TrackSnapshot {
    pub title: String,
    pub artist: String,
    /// 网易云歌曲 ID（InfLink 写入流派字段 NCM-{id}）
    pub song_id: Option<u64>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub source: String,
    pub thumb: Option<IRandomAccessStreamReference>,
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

/// SMTC 监视器/设置页用的只读会话明细。
#[derive(Clone)]
pub struct SessionInfo {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// SMTC 报告的位置（锚定在 LastUpdatedTime）
    pub raw_position_ms: u64,
    /// LastUpdatedTime 距今的毫秒数
    pub age_ms: u64,
    /// 报告位置 + 播放龄
    pub extrapolated_ms: u64,
    pub duration_ms: Option<u64>,
    pub song_id: Option<u64>,
}

pub struct Smtc {
    manager: GlobalSystemMediaTransportControlsSessionManager,
    /// 最近一次识别到的会话（用于发送播放控制命令）。
    current: Mutex<Option<GlobalSystemMediaTransportControlsSession>>,
}

impl Smtc {
    pub async fn connect() -> windows::core::Result<Self> {
        let manager =
            GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.into_future().await?;
        Ok(Self {
            manager,
            current: Mutex::new(None),
        })
    }

    /// 全部会话明细（监视器/设置页；不触碰 current，不产生命令副作用）。
    pub async fn list_sessions(&self) -> Vec<SessionInfo> {
        let sessions = match self.manager.GetSessions() {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let count = sessions.Size().unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(session) = sessions.GetAt(i) else { continue };
            let app_id = session
                .SourceAppUserModelId()
                .map(|h| h.to_string())
                .unwrap_or_default();
            let Ok(op) = session.TryGetMediaPropertiesAsync() else { continue };
            let Ok(props) = op.into_future().await else { continue };
            let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
            let artist = props.Artist().map(|a| a.to_string()).unwrap_or_default();
            let playing = session
                .GetPlaybackInfo()
                .ok()
                .and_then(|info| info.PlaybackStatus().ok())
                .is_some_and(|status| {
                    matches!(
                        status,
                        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
                    )
                });
            let timeline = match session.GetTimelineProperties() {
                Ok(t) => t,
                Err(_) => continue,
            };
            let raw_position_ms = (timeline.Position().map(|p| p.Duration).unwrap_or(0) / 10_000).max(0) as u64;
            let now_ticks = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                / 100
                + 116_444_736_000_000_000;
            let age_ms = timeline
                .LastUpdatedTime()
                .ok()
                .map(|updated| {
                    now_ticks.saturating_sub(updated.UniversalTime.max(0) as u128) / 10_000
                })
                .unwrap_or(0)
                .min(u64::MAX as u128) as u64;
            let duration_ms = (timeline.EndTime().map(|e| e.Duration).unwrap_or(0) > 0)
                .then(|| (timeline.EndTime().map(|e| e.Duration).unwrap_or(0) / 10_000).max(0) as u64);
            let mut song_id = None;
            if let Ok(genres) = props.Genres() {
                for genre in genres {
                    if let Some(id) = genre.to_string().strip_prefix("NCM-") {
                        song_id = id.trim().parse::<u64>().ok();
                        break;
                    }
                }
            }
            out.push(SessionInfo {
                app_id,
                title,
                artist,
                playing,
                raw_position_ms,
                age_ms,
                extrapolated_ms: extrapolate_position(raw_position_ms, playing, age_ms),
                duration_ms,
                song_id,
            });
        }
        out
    }

    /// 轮询一次。按配置的来源顺序挑会话（空 = 网易云优先）；无匹配退回第一个可读会话。
    /// 选中的会话会保存下来供 send_command 使用。
    pub async fn poll(&self) -> Option<TrackSnapshot> {
        let order = crate::config::peek(|c| c.source_order.clone());
        let sessions = self.manager.GetSessions().ok()?;
        let count = sessions.Size().unwrap_or(0);

        // 先按优先级挑会话（order 空 = 默认网易云优先）
        let mut chosen: Option<GlobalSystemMediaTransportControlsSession> = None;
        let mut fallback: Option<GlobalSystemMediaTransportControlsSession> = None;
        'outer: for keyword in order.iter().chain(std::iter::once(&"cloudmusic".to_string())) {
            let kw = keyword.to_ascii_lowercase();
            for i in 0..count {
                let Ok(session) = sessions.GetAt(i) else { continue };
                let source = session
                    .SourceAppUserModelId()
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                if source.to_ascii_lowercase().contains(&kw) {
                    chosen = Some(session);
                    break 'outer;
                }
            }
        }
        let session = match chosen {
            Some(s) => s,
            None => {
                for i in 0..count {
                    if let Ok(session) = sessions.GetAt(i) {
                        fallback = Some(session);
                        break;
                    }
                }
                fallback?
            }
        };
        *self.current.lock().unwrap() = Some(session.clone());
        let source = session
            .SourceAppUserModelId()
            .map(|h| h.to_string())
            .unwrap_or_default();
        read_session(&session, source).await
    }

    /// 进度条跳转（SMTC 位置以 100ns 为单位）。
    pub async fn change_position(&self, pos_ms: u64) {
        let session = self.current.lock().unwrap().clone();
        let Some(session) = session else { return };
        if let Ok(op) = session.TryChangePlaybackPositionAsync((pos_ms * 10_000) as i64) {
            let _ = op.into_future().await;
        }
    }

    pub async fn send_command(&self, cmd: MediaCmd) {
        let session = self.current.lock().unwrap().clone();
        let Some(session) = session else { return };
        let op = match cmd {
            MediaCmd::Toggle => session.TryTogglePlayPauseAsync(),
            MediaCmd::Next => session.TrySkipNextAsync(),
            MediaCmd::Prev => session.TrySkipPreviousAsync(),
        };
        if let Ok(op) = op {
            let _ = op.into_future().await;
        }
    }
}

async fn read_session(
    session: &GlobalSystemMediaTransportControlsSession,
    source: String,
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
    let raw_position_ms = (timeline.Position().ok()?.Duration / 10_000).max(0) as u64;
    // Position belongs to LastUpdatedTime, not to this poll. Re-anchoring an old
    // whole-second position at every 300ms poll makes the scan run backwards.
    let observed_at = Instant::now();
    let now_ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() / 100 + 116_444_736_000_000_000;
    let age_ms = timeline.LastUpdatedTime().ok().map(|updated| {
        now_ticks.saturating_sub(updated.UniversalTime.max(0) as u128) / 10_000
    }).unwrap_or(0).min(u64::MAX as u128) as u64;
    let position_ms = extrapolate_position(raw_position_ms, playing, age_ms);
    let end = timeline.EndTime().ok()?.Duration;
    let duration_ms = (end > 0).then(|| (end / 10_000).max(0) as u64);

    let thumb = props.Thumbnail().ok();

    Some(TrackSnapshot {
        title,
        artist,
        song_id,
        playing,
        position_ms,
        duration_ms,
        source,
        thumb,
        observed_at,
    })
}

fn extrapolate_position(raw_ms: u64, playing: bool, age_ms: u64) -> u64 {
    raw_ms.saturating_add(if playing { age_ms } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_timeline_samples_do_not_rewind_the_scan() {
        let positions: Vec<_> = (0..4)
            .map(|poll| extrapolate_position(10_000, true, poll * 300))
            .collect();
        assert_eq!(positions, [10_000, 10_300, 10_600, 10_900]);
        assert_eq!(extrapolate_position(11_000, true, 200), 11_200);
    }

    #[test]
    fn pause_and_seek_use_the_reported_position() {
        assert_eq!(extrapolate_position(10_000, false, 9_000), 10_000);
        assert_eq!(extrapolate_position(2_000, true, 20), 2_020);
    }
}
