//! SMTC（系统媒体传输控制）监听：识别正在播放的歌曲与实时进度。
//! 网易云客户端装 InfLink-rs 后会提供每秒进度与流派字段里的歌曲 ID（NCM-{id}）。
//! windows-future 的 IAsyncOperation 是真异步（Completed+waker），直接在 gpui 执行器上 await。
//!
//! 本模块另外收拢了原版的几处策略：时间轴策略选择/Apple Music 连续外推、快照稳定性闸门、
//! 会话优先级、播放器识别/屏蔽、播放控制能力检查与本地封面候选。

use std::future::IntoFuture;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

#[derive(Clone, Default)]
pub struct ActiveTrack {
    pub title: String,
    pub artist: String,
    pub source: String,
    pub duration_ms: u64,
    pub lyric_source: String,
}
pub static ACTIVE_TRACK: Mutex<Option<ActiveTrack>> = Mutex::new(None);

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
    /// 保留原行为；ui.rs 后续可改用 `TimelineStrategyRegistry::select` 的结果。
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

    /// 原版 BuildStableTrackIdentity：Trim + 大写，SongId/Duration 填充期保持稳定。
    pub fn stable_identity(&self) -> String {
        format!(
            "{}|{}|{}",
            identity_part(&self.source),
            identity_part(&self.title),
            identity_part(&self.artist)
        )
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

// ---------------------------------------------------------------------------
// 播放器识别与会话优先级
// ---------------------------------------------------------------------------

pub use crate::player_identity::{BUILT_IN_SOURCES, normalize_source};

/// 原版 IsBlockedSystemSource：系统外壳产生的伪媒体会话不能接管歌词。
pub fn is_blocked_system_source(app_id: &str) -> bool {
    let lower = app_id.to_ascii_lowercase();
    ["explorer", "shellexperiencehost", "searchhost", "startmenuexperiencehost"]
        .iter()
        .any(|blocked| lower.contains(blocked))
}

/// 设置页来源列表展示名：取 `!` 之后的包名并去掉 .exe。
#[cfg(test)]
pub fn player_display_name(app_id: &str) -> String {
    let id = app_id.trim();
    let tail = id.rsplit_once('!').map(|(_, tail)| tail).unwrap_or(id);
    let name = Path::new(tail)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(tail);
    let name = name.trim();
    if name.is_empty() { id.to_string() } else { name.chars().take(80).collect() }
}

/// 进程/AppsFolder AUMID 友好展示名解析：
/// - 常见内置播放器返回中文/标准名称
/// - UWP/AppsFolder AUMID（如 `49752B00.LXMusic_xyz!App`、`Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic`）
///   自动提取可读应用名，去掉 `_publisherId` 与通用 `!App` 尾缀
/// - 桌面进程（如 `MusicBee.exe`）去掉路径与 `.exe` 后缀
pub fn friendly_player_name(app_id: &str) -> String {
    let id = app_id.trim();
    if id.is_empty() {
        return "系统媒体".to_string();
    }
    let lower = id.to_ascii_lowercase();
    if lower.contains("cloudmusic") || lower.contains("netease") {
        return "网易云音乐".to_string();
    } else if lower.contains("qqmusic") {
        return "QQ 音乐".to_string();
    } else if lower.contains("kugou") {
        return "酷狗音乐".to_string();
    } else if lower.contains("spotify") {
        return "Spotify".to_string();
    } else if lower.contains("apple") {
        return "Apple Music".to_string();
    } else if lower.contains("soda") {
        return "汽水音乐".to_string();
    } else if lower.contains("foobar") {
        return "foobar2000".to_string();
    } else if lower.contains("edge") || lower.contains("chrome") || lower.contains("firefox") || lower.contains("browser") {
        return "浏览器".to_string();
    } else if lower.contains("zunemusic") {
        return "Windows 媒体播放器".to_string();
    }

    if let Some(resolved) = crate::icons::native_player_display_name(id) {
        return resolved.chars().take(80).collect();
    }

    let raw = if let Some((pkg, tail)) = id.rsplit_once('!') {
        let tail_lower = tail.trim().to_ascii_lowercase();
        if tail_lower.is_empty() || tail_lower == "app" || tail_lower == "application" || tail_lower == "player" {
            let family = pkg.split('_').next().unwrap_or(pkg);
            family.rsplit_once('.').map(|(_, rhs)| rhs).unwrap_or(family)
        } else {
            tail.rsplit_once('.').map(|(_, rhs)| rhs).unwrap_or(tail)
        }
    } else {
        id
    };
    let name = Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(raw)
        .trim();
    if name.is_empty() {
        "系统媒体".to_string()
    } else {
        name.chars().take(80).collect()
    }
}

/// 选择会话用的最小输入（纯数据，便于单测与 ui 侧复用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCandidate {
    pub app_id: String,
    pub playing: bool,
}

/// 只选择已启用的来源，优先播放中，再按配置顺序选择暂停会话。
/// 未识别的应用须先添加为自定义来源，不能绕过来源开关接管歌词。
pub fn choose_session_index(candidates: &[SessionCandidate], order: &[String]) -> Option<usize> {
    fn rank(app_id: &str, order: &[String]) -> Option<usize> {
        let lower = app_id.to_ascii_lowercase();
        if order.is_empty() {
            None
        } else {
            let source = normalize_source(app_id).to_ascii_lowercase();
            order.iter().position(|keyword| {
                let keyword = keyword.trim().to_ascii_lowercase();
                !keyword.is_empty() && (lower.contains(&keyword) || source.contains(&keyword))
            })
        }
    }

    let usable = |candidate: &SessionCandidate| {
        !candidate.app_id.trim().is_empty() && !is_blocked_system_source(&candidate.app_id)
    };
    let pick = |predicate: &dyn Fn(&SessionCandidate) -> bool| -> Option<usize> {
        candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| usable(c) && predicate(c))
            .min_by_key(|(i, c)| {
                let r = rank(&c.app_id, order).unwrap_or(usize::MAX);
                (r, *i)
            })
            .map(|(i, _)| i)
    };

    pick(&|c| rank(&c.app_id, order).is_some() && c.playing)
        .or_else(|| pick(&|c| rank(&c.app_id, order).is_some()))
}

/// 浏览器可能把媒体地址或页面查询串当作标题；这类值不能作为歌曲检索词。
fn valid_track_title(title: &str) -> bool {
    let title = title.trim();
    let lower = title.to_ascii_lowercase();
    !title.is_empty()
        && !lower.contains("://")
        && !lower.starts_with("www.")
        && !lower.starts_with("blob:")
        && !(title.contains('=') && (title.contains('&') || title.contains('?')))
}

// ---------------------------------------------------------------------------
// 时间轴策略
// ---------------------------------------------------------------------------

/// 会话播放状态：正在播放或已暂停。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Playback {
    Playing,
    Paused,
}

impl Playback {
    fn is_playing(self) -> bool {
        matches!(self, Self::Playing)
    }
}

/// 快照读取对播放状态的要求：缓存快速路径必须正在播放，枚举挑选路径不限。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum PlayingRequirement {
    RequirePlaying,
    AnyState,
}

/// 策略选择所需的一帧输入；`age_ms` 是 SMTC LastUpdatedTime 距今的毫秒数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineInput {
    pub source: String,
    pub title: String,
    pub artist: String,
    pub raw_ms: u64,
    pub playing: bool,
    pub age_ms: u64,
    pub duration_ms: Option<u64>,
}

impl TimelineInput {
    #[cfg(test)]
    pub fn new(source: &str, raw_ms: u64, age_ms: u64, duration_ms: Option<u64>) -> Self {
        Self {
            source: source.to_string(),
            title: String::new(),
            artist: String::new(),
            raw_ms,
            playing: false,
            age_ms,
            duration_ms,
        }
    }
}

pub trait TimelinePositionStrategy: Send {
    #[allow(dead_code, reason = "part of the strategy trait contract: implementations expose a diagnostic name")]
    fn name(&self) -> &'static str;
    fn can_apply(&self, source: &str) -> bool;
    fn extrapolate(&mut self, input: &TimelineInput) -> u64;
    fn on_seek(&mut self, target_ms: u64) {
        let _ = target_ms;
    }
    fn reset(&mut self) {}
}

fn clamp_position(pos: u64, duration_ms: Option<u64>) -> u64 {
    match duration_ms {
        Some(duration) if duration > 0 => pos.min(duration),
        _ => pos,
    }
}

fn extrapolate_position(raw_ms: u64, playing: Playback, age_ms: u64) -> u64 {
    raw_ms.saturating_add(if playing.is_playing() { age_ms } else { 0 })
}

/// 兜底策略：播放中按 LastUpdatedTime 龄外推，暂停时用原样位置。
#[derive(Debug, Default)]
pub struct DefaultExtrapolatedTimelinePositionStrategy;

impl TimelinePositionStrategy for DefaultExtrapolatedTimelinePositionStrategy {
    fn name(&self) -> &'static str { "DefaultExtrapolated" }
    fn can_apply(&self, _source: &str) -> bool { true }
    fn extrapolate(&mut self, input: &TimelineInput) -> u64 {
        clamp_position(
            extrapolate_position(input.raw_ms, if input.playing { Playback::Playing } else { Playback::Paused }, input.age_ms),
            input.duration_ms,
        )
    }
}

/// Spotify / 网易云 / QQ 音乐 / 酷狗：同样使用锚点外推。
#[derive(Debug, Default)]
pub struct CommonExtrapolatedTimelinePositionStrategy;

impl CommonExtrapolatedTimelinePositionStrategy {
    pub fn can_apply_source(source: &str) -> bool {
        let normalized = normalize_source(source).to_ascii_lowercase();
        let lower = source.to_ascii_lowercase();
        ["spotify", "netease", "cloudmusic", "163music", "music.163", "wyy", "qqmusic", "kugou"]
            .iter()
            .any(|k| lower.contains(k) || normalized.contains(k))
    }
}

impl TimelinePositionStrategy for CommonExtrapolatedTimelinePositionStrategy {
    fn name(&self) -> &'static str { "CommonExtrapolated" }
    fn can_apply(&self, source: &str) -> bool { Self::can_apply_source(source) }
    fn extrapolate(&mut self, input: &TimelineInput) -> u64 {
        clamp_position(
            extrapolate_position(input.raw_ms, if input.playing { Playback::Playing } else { Playback::Paused }, input.age_ms),
            input.duration_ms,
        )
    }
}

/// Apple Music 的整秒粗粒度时间轴：维护连续本地时钟，靠多次不同的原始位置做速率校正。
#[derive(Debug)]
pub struct AppleMusicTimelinePositionStrategy {
    identity: String,
    sample_at: Instant,
    position_ms: u64,
    raw_ms: u64,
    age_ms: u64,
    playing: bool,
    rate: f64,
    drift_direction: i8,
    drift_samples: u8,
    seek_target: Option<u64>,
    seek_at: Instant,
}

impl Default for AppleMusicTimelinePositionStrategy {
    fn default() -> Self {
        Self {
            identity: String::new(),
            sample_at: Instant::now(),
            position_ms: 0,
            raw_ms: 0,
            age_ms: 0,
            playing: false,
            rate: 1.0,
            drift_direction: 0,
            drift_samples: 0,
            seek_target: None,
            seek_at: Instant::now(),
        }
    }
}

impl AppleMusicTimelinePositionStrategy {
    const POSITION_RESOLUTION_MS: u64 = 1_000;
    const SEEK_THRESHOLD_MS: i64 = 2_000;
    const SEEK_CONFIRMATION: Duration = Duration::from_secs(2);

    pub fn can_apply_source(source: &str) -> bool {
        normalize_source(source).eq_ignore_ascii_case("AppleMusic") || source.trim().eq_ignore_ascii_case("AppleMusic")
    }

    fn reanchor(&mut self, input: &TimelineInput, now: Instant) -> u64 {
        let age = if input.playing && input.age_ms <= Self::POSITION_RESOLUTION_MS {
            input.age_ms
        } else {
            0
        };
        self.raw_ms = input.raw_ms;
        self.age_ms = input.age_ms;
        self.reset_correction();
        self.commit(input.raw_ms.saturating_add(age), now, if input.playing { Playback::Playing } else { Playback::Paused }, input.duration_ms)
    }

    fn commit(&mut self, position: u64, now: Instant, playing: Playback, duration: Option<u64>) -> u64 {
        self.position_ms = clamp_position(position, duration);
        self.sample_at = now;
        self.playing = playing.is_playing();
        self.position_ms
    }

    fn update_correction(&mut self, error_ms: i64) {
        let direction = if error_ms > Self::POSITION_RESOLUTION_MS as i64 {
            1
        } else if error_ms < -(Self::POSITION_RESOLUTION_MS as i64) {
            -1
        } else {
            0
        };
        if direction == 0 {
            self.reset_correction();
            return;
        }
        if direction != self.drift_direction {
            self.rate = 1.0;
        }
        self.drift_samples = if direction == self.drift_direction {
            self.drift_samples.saturating_add(1)
        } else {
            1
        };
        self.drift_direction = direction;
        if self.drift_samples >= 3 {
            let error_s = error_ms as f64 / 1_000.0;
            self.rate = (1.0 + (error_s - f64::from(direction)) / 5.0).clamp(0.95, 1.05);
        }
    }

    fn reset_correction(&mut self) {
        self.rate = 1.0;
        self.drift_direction = 0;
        self.drift_samples = 0;
    }
}

impl TimelinePositionStrategy for AppleMusicTimelinePositionStrategy {
    fn name(&self) -> &'static str { "AppleMusicContinuous" }
    fn can_apply(&self, source: &str) -> bool { Self::can_apply_source(source) }

    fn extrapolate(&mut self, input: &TimelineInput) -> u64 {
        let now = Instant::now();
        let identity = format!("{}|{}|{}", input.source, input.title, input.artist);
        if self.identity != identity {
            self.reset();
            self.identity = identity;
            return self.reanchor(input, now);
        }

        let elapsed_ms = now.saturating_duration_since(self.sample_at).as_millis() as u64;
        let projected = if self.playing && input.playing {
            self.position_ms
                .saturating_add((elapsed_ms as f64 * self.rate).round() as u64)
        } else {
            self.position_ms
        };
        let refreshed = input.age_ms.saturating_add(30) < self.age_ms
            || (input.age_ms == 0 && self.age_ms > 1_000);

        if let Some(target) = self.seek_target {
            let error = (input.raw_ms as i64).saturating_sub(projected as i64);
            if refreshed && error.unsigned_abs() <= Self::POSITION_RESOLUTION_MS {
                self.seek_target = None;
                self.raw_ms = input.raw_ms;
                self.age_ms = input.age_ms;
                return self.commit(projected, now, if input.playing { Playback::Playing } else { Playback::Paused }, input.duration_ms);
            }
            if now.saturating_duration_since(self.seek_at) >= Self::SEEK_CONFIRMATION {
                self.seek_target = None;
                return self.reanchor(input, now);
            }
            let position = if self.playing { projected } else { target };
            return self.commit(position, now, if self.playing && input.playing { Playback::Playing } else { Playback::Paused }, input.duration_ms);
        }

        if !input.playing {
            self.reset_correction();
            if refreshed {
                if input.raw_ms < self.raw_ms
                    || (input.raw_ms as i64 - self.position_ms as i64).unsigned_abs()
                        > Self::POSITION_RESOLUTION_MS
                {
                    self.position_ms = input.raw_ms;
                }
                self.raw_ms = input.raw_ms;
                self.age_ms = input.age_ms;
            }
            return self.commit(self.position_ms, now, Playback::Paused, input.duration_ms);
        }

        if !self.playing {
            if !refreshed {
                return self.commit(self.position_ms, now, Playback::Paused, input.duration_ms);
            }
            if input.raw_ms < self.raw_ms
                || (input.raw_ms as i64 - self.position_ms as i64).unsigned_abs()
                    > Self::POSITION_RESOLUTION_MS
            {
                return self.reanchor(input, now);
            }
            self.raw_ms = input.raw_ms;
            self.age_ms = input.age_ms;
            return self.commit(self.position_ms, now, Playback::Playing, input.duration_ms);
        }

        if refreshed {
            if input.raw_ms != self.raw_ms {
                let error = (input.raw_ms as i64).saturating_sub(projected as i64);
                if input.raw_ms < self.raw_ms || error > Self::SEEK_THRESHOLD_MS {
                    return self.reanchor(input, now);
                }
                self.update_correction(error);
                self.raw_ms = input.raw_ms;
            }
            self.age_ms = input.age_ms;
        }
        self.commit(projected, now, Playback::Playing, input.duration_ms)
    }

    fn on_seek(&mut self, target_ms: u64) {
        let now = Instant::now();
        self.seek_target = Some(target_ms);
        self.seek_at = now;
        self.reset_correction();
        self.position_ms = target_ms;
        self.sample_at = now;
    }

    fn reset(&mut self) {
        self.identity.clear();
        self.seek_target = None;
        self.playing = false;
        self.reset_correction();
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineStrategyKind {
    Default,
    Common,
    AppleMusic,
}

/// 策略枚举：同一套 trait 接口，Apple 变体内部持有连续时钟与速率校正状态。
pub enum TimelineStrategy {
    Default(DefaultExtrapolatedTimelinePositionStrategy),
    Common(CommonExtrapolatedTimelinePositionStrategy),
    AppleMusic(AppleMusicTimelinePositionStrategy),
}

impl Default for TimelineStrategy {
    fn default() -> Self { Self::Default(DefaultExtrapolatedTimelinePositionStrategy) }
}

impl TimelineStrategy {
    #[cfg(test)]
    pub fn kind(&self) -> TimelineStrategyKind {
        match self {
            Self::Default(_) => TimelineStrategyKind::Default,
            Self::Common(_) => TimelineStrategyKind::Common,
            Self::AppleMusic(_) => TimelineStrategyKind::AppleMusic,
        }
    }
}

impl TimelinePositionStrategy for TimelineStrategy {
    fn name(&self) -> &'static str {
        match self {
            Self::Default(s) => s.name(),
            Self::Common(s) => s.name(),
            Self::AppleMusic(s) => s.name(),
        }
    }
    fn can_apply(&self, source: &str) -> bool {
        match self {
            Self::Default(s) => s.can_apply(source),
            Self::Common(s) => s.can_apply(source),
            Self::AppleMusic(s) => s.can_apply(source),
        }
    }
    fn extrapolate(&mut self, input: &TimelineInput) -> u64 {
        match self {
            Self::Default(s) => s.extrapolate(input),
            Self::Common(s) => s.extrapolate(input),
            Self::AppleMusic(s) => s.extrapolate(input),
        }
    }
    fn on_seek(&mut self, target_ms: u64) {
        match self {
            Self::Default(s) => s.on_seek(target_ms),
            Self::Common(s) => s.on_seek(target_ms),
            Self::AppleMusic(s) => s.on_seek(target_ms),
        }
    }
    fn reset(&mut self) {
        match self {
            Self::Default(s) => s.reset(),
            Self::Common(s) => s.reset(),
            Self::AppleMusic(s) => s.reset(),
        }
    }
}

/// ui.rs 后续接入点：按来源（以及明显异常的时间轴）选策略。
pub fn strategy_for(source: &str, raw_ms: u64, age_ms: u64, duration: Option<u64>) -> TimelineStrategy {
    let _ = (raw_ms, age_ms);
    // 原始位置明显超出总时长时，时间轴不可信，退回兜底外推。
    if duration.is_some_and(|total| total > 0 && raw_ms > total.saturating_add(1_000)) {
        return TimelineStrategy::default();
    }
    if AppleMusicTimelinePositionStrategy::can_apply_source(source) {
        TimelineStrategy::AppleMusic(AppleMusicTimelinePositionStrategy::default())
    } else if CommonExtrapolatedTimelinePositionStrategy::can_apply_source(source) {
        TimelineStrategy::Common(CommonExtrapolatedTimelinePositionStrategy)
    } else {
        TimelineStrategy::default()
    }
}

#[derive(Default)]
struct RegistryState {
    strategy: TimelineStrategy,
    last_identity: String,
    last_position: Option<u64>,
    last_age_ms: u64,
    was_playing: bool,
}


/// 有状态选择器：跨轮询保持同一策略实例（Apple 的速率校正依赖历史样本）。
#[derive(Default)]
pub struct TimelineStrategyRegistry {
    state: Mutex<RegistryState>,
}

impl TimelineStrategyRegistry {
    pub fn new() -> Self { Self::default() }

    pub fn select(&self, input: &TimelineInput) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.strategy.can_apply(&input.source) {
            state.strategy.reset();
            state.strategy = strategy_for(
                &input.source,
                input.raw_ms,
                input.age_ms,
                input.duration_ms,
            );
        }
        let selected = state.strategy.extrapolate(input);
        let identity = format!("{}|{}|{}", input.source, input.title, input.artist);
        let position = match state.last_position {
            None => selected,
            Some(_last) if identity != state.last_identity => selected,
            Some(last) => {
                // 暂停时旧时间轴重复上报的前跳不能让扫描条倒退/跳动。
                if !input.playing && input.age_ms >= state.last_age_ms {
                    let advance = selected.saturating_sub(last);
                    if advance <= 1_000 { last } else { selected }
                } else if input.playing && !state.was_playing
                    && input.age_ms >= state.last_age_ms
                {
                    last
                } else {
                    selected
                }
            }
        };
        state.last_identity = identity;
        state.last_position = Some(position);
        state.last_age_ms = input.age_ms;
        state.was_playing = input.playing;
        position
    }

    pub fn notify_seek(&self, target_ms: u64) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.strategy.on_seek(target_ms);
        state.last_position = Some(target_ms);
    }
}

// ---------------------------------------------------------------------------
// 快照稳定性闸门（纯函数）
// ---------------------------------------------------------------------------

pub const WEAK_HOLD_MS: u64 = 750;
pub const MAX_WEAK_HOLD_MS: u64 = 1_500;

fn identity_part(value: &str) -> String {
    value.trim().to_uppercase()
}

fn normalize_general(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

fn normalize_artist(value: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in value.trim().chars() {
        if ch.is_whitespace() {
            pending_space = true;
        } else if [';', '/', ',', '、', '&'].contains(&ch) {
            while out.ends_with(' ') { out.pop(); }
            out.push(ch);
            pending_space = false;
        } else {
            if pending_space && !out.is_empty() && !out.ends_with([';', '/', ',', '、', '&']) {
                out.push(' ');
            }
            out.push(ch.to_ascii_uppercase());
            pending_space = false;
        }
    }
    out.trim().to_string()
}

fn split_artists(normalized: &str) -> Vec<&str> {
    normalized
        .split([';', '/', ',', '、', '&'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// 只在「同一个歌手、同一首歌的歌手元数据轻微波动」时返回 true。
pub fn is_weak_artist_change(previous: &str, candidate: &str) -> bool {
    let current_artist = normalize_artist(previous);
    let new_artist = normalize_artist(candidate);
    if current_artist == new_artist {
        // 分隔符周围空白变化只改了展示格式（稳定身份仍不同），属于弱变更。
        return identity_part(previous) != identity_part(candidate);
    }
    if current_artist.is_empty() {
        return false;
    }
    if new_artist.is_empty() || new_artist == "UNKNOWN ARTIST" {
        return current_artist != "UNKNOWN ARTIST";
    }
    let current_parts = split_artists(&current_artist);
    let new_parts = split_artists(&new_artist);
    if new_parts.is_empty() || new_parts.len() >= current_parts.len() {
        return false;
    }
    new_parts.iter().all(|part| current_parts.contains(part))
}

/// 纯函数版稳定性闸门：弱元数据变更 hold 750ms（最多 1500ms），强变更立即放行。
/// `prev` 是上一次已发布的快照；`next.observed_at` 作为弱变更首次被观察到的时刻。
pub fn should_publish(prev: Option<&TrackSnapshot>, next: &TrackSnapshot, now: Instant) -> bool {
    let Some(prev) = prev else { return true };
    // 无播放/空标题直接放行，清掉待定身份。
    if next.title.trim().is_empty() {
        return true;
    }
    if normalize_general(&prev.source) != normalize_general(&next.source)
        || normalize_general(&prev.title) != normalize_general(&next.title)
    {
        return true;
    }
    if let (Some(old), Some(new)) = (prev.song_id, next.song_id) {
        if old != new { return true; }
    }
    // 身份恢复（格式化波动消失）也立即放行。
    if prev.stable_identity() == next.stable_identity() {
        return true;
    }
    if !is_weak_artist_change(&prev.artist, &next.artist) {
        return true;
    }

    let started_at = prev
        .observed_at
        .max(next.observed_at.min(now));
    let quiet_deadline = started_at + Duration::from_millis(WEAK_HOLD_MS);
    let maximum_deadline = prev.observed_at + Duration::from_millis(MAX_WEAK_HOLD_MS);
    now >= quiet_deadline.min(maximum_deadline)
}

// ---------------------------------------------------------------------------
// 本地封面候选（只列路径，不解码）
// ---------------------------------------------------------------------------

/// 按原版 LocalMediaCoverProvider 的文件名习惯列出候选封面：歌曲名、`歌手 - 歌曲名`
/// 与 `cover/folder/front/album` 边车文件，扩展名 jpg/jpeg/png/webp。
/// `dir=None` 时只读 config.local_lyrics_dir（无配置则 %USERPROFILE%\Documents\TaskbarLyrics）。
pub fn local_cover_candidates(title: &str, artist: &str, dir: Option<&str>) -> Vec<PathBuf> {
    if title.trim().is_empty() || title.trim().eq_ignore_ascii_case("Unknown Title") {
        return Vec::new();
    }
    let base = match dir {
        Some(dir) => PathBuf::from(dir),
        None => crate::config::peek(|c| c.local_lyrics_dir.clone())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var("USERPROFILE")
                    .map(|home| PathBuf::from(home).join("Documents").join("TaskbarLyrics"))
                    .unwrap_or_else(|_| std::env::temp_dir())
            }),
    };
    if base.as_os_str().is_empty() {
        return Vec::new();
    }

    fn safe_stem(value: &str) -> String {
        value
            .trim()
            .chars()
            .map(|ch| if ['\\', '/', ':', '*', '?', '"', '<', '>', '|'].contains(&ch) { '_' } else { ch })
            .collect()
    }

    let title_stem = safe_stem(title);
    let mut stems = vec![
        title_stem.clone(),
        format!("{} - {}", safe_stem(artist), title_stem),
        format!("[{}] {}", safe_stem(artist), title_stem),
        format!("{} - {}", title_stem, safe_stem(artist)),
    ];
    stems.extend(["cover", "folder", "front", "album"].map(str::to_string));

    let mut out = Vec::new();
    for stem in stems {
        if stem.trim().is_empty() {
            continue;
        }
        for ext in ["jpg", "jpeg", "png", "webp"] {
            let path = base.join(format!("{stem}.{ext}"));
            if path.is_file() && !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// SMTC 会话
// ---------------------------------------------------------------------------

pub struct Smtc {
    manager: GlobalSystemMediaTransportControlsSessionManager,
    /// 最近一次识别到的会话（用于发送播放控制命令）。
    current: Mutex<Option<GlobalSystemMediaTransportControlsSession>>,
    /// 跨轮询保持 Apple Music 策略状态。
    timeline: TimelineStrategyRegistry,
    /// 当前会话的媒体属性缓存，供轮询快速路径复用。
    cache: Mutex<Option<SessionCache>>,
    /// 轮询计数：定期跳过快速路径，重新枚举会话以校验来源选择。
    polls: Mutex<u32>,
}

/// 每隔多少轮轮询做一次完整会话枚举（300 ms × 4 ≈ 1.2 s）。
const ENUM_SESSIONS_EVERY: u32 = 4;
/// 媒体属性（标题、歌手、封面）的常规重读间隔（轮）；时间轴出现换曲迹象时立即重读。
const MEDIA_PROPS_EVERY: u32 = 3;
/// 进度回退超过该值视为换曲或播放列表跳转。
const REWIND_TRACK_CHANGE_MS: u64 = 2_000;

#[derive(Clone)]
struct MediaProps {
    title: String,
    artist: String,
    song_id: Option<u64>,
    thumb: Option<IRandomAccessStreamReference>,
}

struct SessionCache {
    session: GlobalSystemMediaTransportControlsSession,
    app_id: String,
    props: MediaProps,
    position_ms: u64,
    duration_ms: Option<u64>,
    /// 距上次成功读取媒体属性的轮数。
    media_age: u32,
    config_revision: u64,
}

impl Smtc {
    pub async fn connect() -> windows::core::Result<Self> {
        let manager =
            GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.into_future().await?;
        Ok(Self {
            manager,
            current: Mutex::new(None),
            timeline: TimelineStrategyRegistry::new(),
            cache: Mutex::new(None),
            polls: Mutex::new(0),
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
            let age_ms = timeline_age_ms(&timeline);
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
                extrapolated_ms: extrapolate_position(raw_position_ms, if playing { Playback::Playing } else { Playback::Paused }, age_ms),
                duration_ms,
                song_id,
            });
        }
        out
    }

    /// 按启用来源挑选有效歌曲；无效网页会话不能挡住后续播放器。
    /// 当前会话播放期间走快速路径：不枚举会话，只读它的播放状态与时间轴。
    pub async fn poll(&self) -> Option<TrackSnapshot> {
        if let Some(snapshot) = self.poll_cached_session().await {
            return Some(snapshot);
        }
        let (order, disabled_custom) = crate::config::peek(|c| (c.effective_source_order(), c.custom_sources.keys().filter(|key| !c.source_is_enabled(key)).cloned().collect::<Vec<_>>()));
        let sessions = self.manager.GetSessions().ok()?;
        let count = sessions.Size().unwrap_or(0);
        let mut candidates = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(session) = sessions.GetAt(i) else { continue };
            let app_id = session
                .SourceAppUserModelId()
                .map(|h| h.to_string())
                .unwrap_or_default();
            if is_blocked_system_source(&app_id) {
                continue;
            }
            if disabled_custom.iter().any(|key| key.eq_ignore_ascii_case(&app_id)) {continue;}
            let playing = playback_status(&session).unwrap_or(Playback::Paused).is_playing();
            candidates.push((session, SessionCandidate { app_id, playing }));
        }
        while let Some(index) = choose_session_index(
            &candidates.iter().map(|(_, c)| c.clone()).collect::<Vec<_>>(), &order,
        ) {
            let (session, candidate) = candidates.remove(index);
            if let Some(snapshot) = self.snapshot_for(&session, candidate.app_id, PlayingRequirement::AnyState).await {
                *self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session.clone());
                return Some(snapshot);
            }
        }
        *self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        None
    }

    /// 快速路径：缓存的会话仍在播放时，只读播放状态与时间轴，避免每轮枚举会话和重取媒体属性。
    async fn poll_cached_session(&self) -> Option<TrackSnapshot> {
        let (session, source) = {
            let mut polls = self.polls.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *polls = polls.wrapping_add(1);
            if (*polls).is_multiple_of(ENUM_SESSIONS_EVERY) {
                return None;
            }
            let cache = self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let cache = cache.as_ref()?;
            if cache.config_revision != crate::config::revision() { return None; }
            (cache.session.clone(), cache.app_id.clone())
        };
        let snapshot = self.snapshot_for(&session, source, PlayingRequirement::RequirePlaying).await?;
        *self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session);
        Some(snapshot)
    }

    /// 读取一个会话并生成快照。`require_playing` 为真时，非播放状态交给调用方重新挑选会话。
    /// 命中缓存时先读时间轴：出现换曲迹象或到期才重新读取媒体属性。
    async fn snapshot_for(
        &self,
        session: &GlobalSystemMediaTransportControlsSession,
        source: String,
        require_playing: PlayingRequirement,
    ) -> Option<TrackSnapshot> {
        let config_revision = crate::config::revision();
        let cached = {
            let cache = self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.as_ref().filter(|cache| cache.session == *session && cache.app_id == source)
                .map(|cache| (cache.props.clone(), cache.position_ms, cache.duration_ms, cache.media_age))
        };
        let Some(playing) = playback_status(session) else {
            *self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            return None;
        };
        if require_playing == PlayingRequirement::RequirePlaying && !playing.is_playing() {
            return None;
        }
        let Some((raw_position_ms, age_ms, duration_ms, has_anchor)) = read_timeline(session) else {
            *self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            return None;
        };
        // 幽灵会话（常见于 InfLink 重建）：既没有有效时间轴锚点，也没有总时长。
        // 播放中会把几百年的“播放龄”外推进度；跳过后让调用方尝试下一个会话。
        if !timeline_is_usable(if has_anchor { Anchor::HasAnchor } else { Anchor::NoAnchor }, duration_ms) {
            *self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            return None;
        }
        let (mut media_age, props) = match &cached {
            Some((props, position_ms, cached_duration, age)) => {
                let track_changed = raw_position_ms.saturating_add(REWIND_TRACK_CHANGE_MS) < *position_ms
                    || duration_ms != *cached_duration;
                let age = age.saturating_add(1);
                let refresh = track_changed || age >= MEDIA_PROPS_EVERY;
                (age, if refresh { None } else { Some(props.clone()) })
            }
            None => (0, None),
        };
        let props = match props {
            Some(props) => props,
            None => match read_media_props(session).await {
                Some(props) => { media_age = 0; props }
                // 读取失败时沿用上一次的属性，时间轴仍然可用。
                None => cached.as_ref().map(|(props, _, _, _)| props.clone())?,
            },
        };
        let snapshot = self.build_snapshot(playing, raw_position_ms, age_ms, duration_ms, &props, source.clone())?;
        *self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(SessionCache {
            session: session.clone(),
            app_id: source,
            position_ms: raw_position_ms,
            duration_ms,
            props,
            media_age,
            config_revision,
        });
        Some(snapshot)
    }

    fn build_snapshot(
        &self,
        playing: Playback,
        raw_position_ms: u64,
        age_ms: u64,
        duration_ms: Option<u64>,
        props: &MediaProps,
        source: String,
    ) -> Option<TrackSnapshot> {
        if !valid_track_title(&props.title) {
            return None;
        }
        let position_ms = if duration_ms.is_none() {
            // 无总时长时保留旧行为（时间轴本身不应被策略改变）。
            extrapolate_position(raw_position_ms, playing, age_ms)
        } else {
            // Position belongs to LastUpdatedTime, not to this poll. Re-anchoring an old
            // whole-second position at every 300ms poll makes the scan run backwards.
            let input = TimelineInput {
                source: source.clone(),
                title: props.title.clone(),
                artist: props.artist.clone(),
                raw_ms: raw_position_ms,
                playing: playing.is_playing(),
                age_ms,
                duration_ms,
            };
            self.timeline.select(&input)
        };
        Some(TrackSnapshot {
            title: props.title.clone(),
            artist: props.artist.clone(),
            song_id: props.song_id,
            playing: playing.is_playing(),
            position_ms,
            duration_ms,
            source,
            thumb: props.thumb.clone(),
            observed_at: Instant::now(),
        })
    }

    /// 当前会话是否允许 seek（windows-rs 0.61: PlaybackInfo.Controls.IsPlaybackPositionEnabled）。
    pub fn seek_supported(&self) -> bool {
        let Some(session) = self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else { return false };
        let Ok(info) = session.GetPlaybackInfo() else { return false };
        let Ok(controls) = info.Controls() else { return false };
        controls.IsPlaybackPositionEnabled().unwrap_or(false)
    }

    /// 进度条跳转（SMTC 位置以 100ns 为单位）；clamp 到时间轴的 [start,end]。
    pub async fn change_position(&self, pos_ms: u64) {
        let Some(session) = self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else { return };
        if !self.seek_supported() {
            return;
        }
        let timeline = session.GetTimelineProperties().ok();
        let start_ms = timeline
            .as_ref()
            .and_then(|t| t.StartTime().ok())
            .map(|s| (s.Duration / 10_000).max(0) as u64)
            .unwrap_or(0);
        let end_ms = timeline
            .as_ref()
            .and_then(|t| t.EndTime().ok())
            .filter(|e| e.Duration > 0)
            .map(|e| (e.Duration / 10_000).max(0) as u64);
        let target_ms = match end_ms {
            Some(end) if end >= start_ms => pos_ms.clamp(start_ms, end),
            _ => pos_ms.max(start_ms),
        };
        if let Ok(op) = session.TryChangePlaybackPositionAsync((target_ms * 10_000) as i64) {
            if op.into_future().await.unwrap_or(false) {
                self.timeline.notify_seek(target_ms);
            }
        }
    }

    pub async fn send_command(&self, cmd: MediaCmd) {
        let session = self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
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

/// LastUpdatedTime 是 FILETIME 的 100ns 滴答；用系统时间算龄并夹到非负。
/// 1601 年默认值（UniversalTime = 0）或超过 1 小时的旧锚点不可信，直接按 0 处理，
/// 避免播放中的幽灵会话把几百年的“播放龄”加到进度上。
const MAX_PLAUSIBLE_TIMELINE_AGE_MS: u64 = 60 * 60 * 1000;

fn timeline_age_from_ticks(now_ticks: u128, updated_ticks: i64) -> u64 {
    if updated_ticks <= 0 {
        return 0;
    }
    let age = now_ticks.saturating_sub(updated_ticks as u128) / 10_000;
    if age > u128::from(MAX_PLAUSIBLE_TIMELINE_AGE_MS) {
        0
    } else {
        age as u64
    }
}

/// 没有时间轴锚点且没有总时长的会话是 InfLink 等插件重建后残留的幽灵会话，
/// 不能用来显示进度；有其他会话时应当跳过。
/// 时间轴是否有有效锚点：有锚点或有总时长时时间轴可用。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Anchor {
    HasAnchor,
    NoAnchor,
}

fn timeline_is_usable(has_anchor: Anchor, duration_ms: Option<u64>) -> bool {
    has_anchor == Anchor::HasAnchor || duration_ms.is_some()
}

fn timeline_age_ms(timeline: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionTimelineProperties) -> u64 {
    let now_ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() / 100 + 116_444_736_000_000_000;
    timeline
        .LastUpdatedTime()
        .ok()
        .map(|updated| timeline_age_from_ticks(now_ticks, updated.UniversalTime))
        .unwrap_or(0)
}

fn playback_status(session: &GlobalSystemMediaTransportControlsSession) -> Option<Playback> {
    Some(if matches!(
        session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
    ) { Playback::Playing } else { Playback::Paused })
}

/// 原始进度、时间轴距今的毫秒数、总时长，以及时间轴是否有有效锚点。
fn read_timeline(
    session: &GlobalSystemMediaTransportControlsSession,
) -> Option<(u64, u64, Option<u64>, bool)> {
    let timeline_props = session.GetTimelineProperties().ok()?;
    let raw_position_ms = (timeline_props.Position().ok()?.Duration / 10_000).max(0) as u64;
    let age_ms = timeline_age_ms(&timeline_props);
    let has_anchor = timeline_props
        .LastUpdatedTime()
        .ok()
        .is_some_and(|updated| updated.UniversalTime > 0);
    let end = timeline_props.EndTime().ok()?.Duration;
    let duration_ms = (end > 0).then(|| (end / 10_000).max(0) as u64);
    Some((raw_position_ms, age_ms, duration_ms, has_anchor))
}

async fn read_media_props(session: &GlobalSystemMediaTransportControlsSession) -> Option<MediaProps> {
    let op = session.TryGetMediaPropertiesAsync().ok()?;
    let props = op.into_future().await.ok()?;
    let title = props.Title().ok()?.to_string();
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
    let thumb = props.Thumbnail().ok();
    Some(MediaProps { title, artist, song_id, thumb })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(artist: &str, observed_at: Instant) -> TrackSnapshot {
        TrackSnapshot {
            title: "Beautiful Times".into(),
            artist: artist.into(),
            song_id: None,
            playing: true,
            position_ms: 10_000,
            duration_ms: Some(180_000),
            source: "Netease".into(),
            thumb: None,
            observed_at,
        }
    }

    #[test]
    fn invalid_or_ancient_timeline_ages_are_ignored() {
        let now = 116_444_736_000_000_000u128 + 10_000_000_000_000;
        assert_eq!(timeline_age_from_ticks(now, 0), 0);
        assert_eq!(timeline_age_from_ticks(now, -1), 0);
        let one_second_ago = (now - 10_000_000) as i64;
        assert_eq!(timeline_age_from_ticks(now, one_second_ago), 1_000);
        let too_old = (now - (u128::from(MAX_PLAUSIBLE_TIMELINE_AGE_MS) + 1) * 10_000) as i64;
        assert_eq!(timeline_age_from_ticks(now, too_old), 0);
    }

    #[test]
    fn ghost_sessions_without_anchor_or_duration_are_rejected() {
        assert!(!timeline_is_usable(Anchor::NoAnchor, None));
        assert!(timeline_is_usable(Anchor::HasAnchor, None));
        assert!(timeline_is_usable(Anchor::NoAnchor, Some(200_000)));
    }

    #[test]
    fn repeated_timeline_samples_do_not_rewind_the_scan() {
        let positions: Vec<_> = (0..4)
            .map(|poll| extrapolate_position(10_000, Playback::Playing, poll * 300))
            .collect();
        assert_eq!(positions, [10_000, 10_300, 10_600, 10_900]);
        assert_eq!(extrapolate_position(11_000, Playback::Playing, 200), 11_200);
    }

    #[test]
    fn pause_and_seek_use_the_reported_position() {
        assert_eq!(extrapolate_position(10_000, Playback::Paused, 9_000), 10_000);
        assert_eq!(extrapolate_position(2_000, Playback::Playing, 20), 2_020);
    }

    #[test]
    fn strategy_selection_matches_source_identity() {
        assert_eq!(
            strategy_for("cloudmusic", 1_000, 20, Some(60_000)).kind(),
            TimelineStrategyKind::Common
        );
        assert_eq!(
            strategy_for("AppleInc.AppleMusicWin_nzyj5cx40ttqa!app", 1_000, 20, Some(60_000)).kind(),
            TimelineStrategyKind::AppleMusic
        );
        assert_eq!(
            strategy_for("unknown-player", 1_000, 20, Some(60_000)).kind(),
            TimelineStrategyKind::Default
        );
        // 明显越界的时间轴退回兜底策略。
        assert_eq!(
            strategy_for("cloudmusic", 90_000, 20, Some(60_000)).kind(),
            TimelineStrategyKind::Default
        );
    }

    #[test]
    fn default_and_common_strategies_extrapolate_and_clamp() {
        let mut strategy = strategy_for("cloudmusic", 11_900, 200, Some(12_000));
        let input = TimelineInput {
            playing: true,
            ..TimelineInput::new("cloudmusic", 11_900, 200, Some(12_000))
        };
        assert_eq!(strategy.extrapolate(&input), 12_000);
        let paused = TimelineInput { playing: false, age_ms: 9_000, ..input };
        assert_eq!(strategy.extrapolate(&paused), 11_900);
    }

    #[test]
    fn apple_strategy_reanchors_then_slews_with_distinct_samples() {
        let mut apple = AppleMusicTimelinePositionStrategy::default();
        let mut input = TimelineInput::new("AppleMusic", 42_000, 100, Some(180_000));
        input.title = "Song".into();
        input.artist = "Artist".into();
        input.playing = true;
        assert_eq!(apple.extrapolate(&input), 42_100);

        // 两帧相同的整秒位置只推进本地时钟，不重新锚定。
        apple.sample_at = Instant::now() - Duration::from_millis(500);
        assert_eq!(apple.extrapolate(&input), 42_600);

        // 连续三次同向且超过整秒量化误差的偏差后启用速率校正（rate > 1）。
        for _ in 0..3 {
            apple.update_correction(1_100);
        }
        assert!(apple.rate > 1.0 && apple.rate <= 1.05, "rate={}", apple.rate);

        // 大幅前跳重新锚定，不用旧时钟反向追赶。
        input.raw_ms = 90_000;
        input.age_ms = 10;
        assert_eq!(apple.extrapolate(&input), 90_010);

        apple.on_seek(30_000);
        assert_eq!(apple.seek_target, Some(30_000));
        apple.reset();
        assert_eq!(apple.seek_target, None);
    }

    #[test]
    fn first_snapshot_and_stable_identity_are_published() {
        let now = Instant::now();
        let prev = snapshot("Owl City / Lindsey Stirling", now - Duration::from_millis(500));
        assert!(should_publish(None, &prev, now));
        let same = snapshot("Owl City / Lindsey Stirling", now);
        assert!(should_publish(Some(&prev), &same, now));
    }

    #[test]
    fn weak_artist_change_is_held_then_published_after_quiet_period() {
        let now = Instant::now();
        let prev = snapshot("Owl City / Lindsey Stirling", now - Duration::from_millis(900));
        let degraded = snapshot("Owl City", now - Duration::from_millis(60));
        assert!(!should_publish(Some(&prev), &degraded, now));
        let late = snapshot("Owl City", now - Duration::from_millis(760));
        assert!(should_publish(Some(&prev), &late, now));
    }

    #[test]
    fn maximum_hold_caps_repeated_weak_candidates() {
        let now = Instant::now();
        let prev = snapshot("Owl City / Lindsey Stirling / Carly Rae", now - Duration::from_millis(1_600));
        let latest = snapshot("Owl City", now - Duration::from_millis(50));
        assert!(should_publish(Some(&prev), &latest, now));
        assert!(is_weak_artist_change("Owl City / Lindsey Stirling", "Owl City/Lindsey Stirling"));
        assert!(is_weak_artist_change("Owl City / Lindsey Stirling", "Unknown Artist"));
    }

    #[test]
    fn strong_metadata_changes_are_published_immediately() {
        let now = Instant::now();
        let mut prev = snapshot("Owl City / Lindsey Stirling", now - Duration::from_millis(60));
        let mut next = snapshot("Owl City", now);
        next.title = "Other Title".into();
        assert!(should_publish(Some(&prev), &next, now));

        next = snapshot("Different Artist", now);
        assert!(should_publish(Some(&prev), &next, now));

        prev.song_id = Some(11);
        next = snapshot("Owl City", now);
        next.song_id = Some(22);
        assert!(should_publish(Some(&prev), &next, now));

        next.title.clear();
        assert!(should_publish(Some(&prev), &next, now));
    }

    #[test]
    fn session_priority_only_allows_enabled_sources() {
        let order = vec!["qqmusic".to_string()];
        let sessions = vec![
            SessionCandidate { app_id: "cloudmusic.exe".into(), playing: true },
            SessionCandidate { app_id: "QQMusic".into(), playing: false },
            SessionCandidate { app_id: "unknown-player".into(), playing: true },
        ];
        assert_eq!(choose_session_index(&sessions, &order), Some(1));
        assert_eq!(choose_session_index(&sessions, &[]), None);
        assert_eq!(choose_session_index(&sessions[2..], &order), None);
        assert_eq!(choose_session_index(&sessions[2..], &["unknown-player".into()]), Some(0));

        let enabled_playing = vec![
            SessionCandidate { app_id: "cloudmusic.exe".into(), playing: true },
            SessionCandidate { app_id: "QQMusic".into(), playing: true },
        ];
        assert_eq!(choose_session_index(&enabled_playing, &order), Some(1));
    }

    #[test]
    fn webpage_addresses_and_query_strings_are_not_song_titles() {
        for title in ["", "https://ak.hypergryph.com/", "blob:media", "www.example.com/audio.mp3",
            "show_404_page=false&all_game_uuid=33a0a6296a2"] {
            assert!(!valid_track_title(title), "{title}");
        }
        for title in ["明日方舟", "Beautiful Times", "Question?", "A=B", "Rock & Roll"] {
            assert!(valid_track_title(title), "{title}");
        }
    }

    #[test]
    fn blocked_system_sources_are_never_selected() {
        let sessions = vec![
            SessionCandidate { app_id: "explorer.exe".into(), playing: true },
            SessionCandidate { app_id: "ShellExperienceHost".into(), playing: true },
        ];
        assert_eq!(choose_session_index(&sessions, &[]), None);
        assert!(is_blocked_system_source("SearchHost"));
        assert!(!is_blocked_system_source("cloudmusic"));
    }

    #[test]
    fn default_order_prefers_netease_and_display_name_strips_exe() {
        let sessions = vec![
            SessionCandidate { app_id: "spotify".into(), playing: true },
            SessionCandidate { app_id: "cloudmusic".into(), playing: true },
        ];
        assert_eq!(choose_session_index(&sessions, &crate::config::Config::default().effective_source_order()), Some(1));
        assert_eq!(player_display_name("app!cloudmusic.exe"), "cloudmusic");
        assert_eq!(normalize_source("NeteaseCloudMusic"), "Netease");
    }

    #[test]
    fn local_cover_candidates_use_expected_names_and_extensions() {
        let dir = std::env::temp_dir().join(format!("tlr-cover-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for name in ["cover.png", "Owl City - Beautiful Times.jpg", "Beautiful Times.webp"] {
            let _ = std::fs::write(dir.join(name), b"fake");
        }
        let found = local_cover_candidates("Beautiful Times", "Owl City", Some(dir.to_str().unwrap()));
        let names: Vec<_> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(
            names,
            ["Beautiful Times.webp", "Owl City - Beautiful Times.jpg", "cover.png"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
