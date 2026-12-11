//! 多源并发解析：并发取词、早停、超时取消与重试。
//!
//! 设计要点：
//! * 所有信任源同时启动（默认 [`LyricSource::ALL`]），每个源一次完整尝试受
//!   [`SOURCE_TIMEOUT`]（5 秒，与原版 OnlineSourceTimeout 一致）约束。
//! * 网络错误/超时按退避重试 1 次（共 2 次尝试）；成功但空结果不重试。
//! * 任一候选分数 >= [`EARLY_ACCEPT_SCORE`]（95）立即广播协作取消，并 abort 其余任务。
//! * 最终按分数取最佳；低于 [`REJECT_BELOW_SCORE`]（80）全部拒绝。
//!
//! 状态机 [`ResolutionState`] 是纯逻辑，可脱离网络单测；`resolve_online` 只负责
//! 把事件喂给它并执行 `ResolutionDecision::CancelAll`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::task::JoinSet;

use crate::netease;
use crate::online_sources::{LyricProvider, LyricSource, OnlineProvider, SearchQuery, SourceHit};

/// 单个源单次尝试的超时。
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(5);
/// 失败重试的退避时间。
pub const RETRY_BACKOFF: Duration = Duration::from_millis(300);
/// 每个源最多尝试次数（首次 + 1 次重试）。
pub const MAX_ATTEMPTS: u32 = 2;
/// 达到该分数立即停止其他源。
pub const EARLY_ACCEPT_SCORE: i32 = netease::IMMEDIATE_ACCEPT_SCORE;
/// 低于该分数的候选一律拒绝。
pub const REJECT_BELOW_SCORE: i32 = netease::MIN_ACCEPTED_SCORE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceOutcome {
    /// 成功返回 N 个候选（可能全部低于录用线）。
    Ok { hits: usize },
    TimedOut,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceAttempt {
    pub source: LyricSource,
    /// 实际尝试次数（1 或 2）。
    pub attempts: u32,
    pub outcome: SourceOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionStatus {
    Found,
    /// 有候选，但全部低于 80 分。
    Rejected,
    /// 所有源都超时且没有任何候选。
    Timeout,
    /// 所有源都没有候选也没有失败。
    NoCandidate,
    /// 启动前已取消或全部被协作取消。
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ResolutionReport {
    #[allow(dead_code, reason = "diagnostic field: final resolution status for callers that report the outcome")]
    pub status: ResolutionStatus,
    pub best: Option<SourceHit>,
    /// 是否因高分候选提前终止了其他源。
    #[allow(dead_code, reason = "diagnostic field: records whether a high-score hit stopped the search early")]
    pub early_stop: bool,
    #[allow(dead_code, reason = "diagnostic field: human-readable notes about the resolution path")]
    pub notes: Vec<String>,
}

// ===== 可测试的纯状态机 =====

#[derive(Debug)]
pub enum ResolutionEvent {
    Hits {
        source: LyricSource,
        hits: Vec<SourceHit>,
        attempts: u32,
    },
    Failed {
        source: LyricSource,
        attempts: u32,
        timed_out: bool,
        cancelled: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionDecision {
    Continue,
    /// 立刻取消/中止其他源。
    CancelAll,
}

#[derive(Debug, Default)]
pub struct ResolutionState {
    trust_order: Option<Vec<LyricSource>>,
    pub best: Option<SourceHit>,
    pub attempts: Vec<SourceAttempt>,
    pub early_stop: bool,
    /// 曾经收到的（未达标的）候选数，用于区分 Rejected / NoCandidate。
    pub hits_seen: usize,
    timed_out_sources: usize,
    error_sources: usize,
    cancelled_sources: usize,
}

impl ResolutionState {
    pub fn with_order(order: &[LyricSource]) -> Self {
        Self {trust_order: Some(order.to_vec()), ..Self::default()}
    }
    fn preference(&self, hit: &SourceHit) -> (bool, std::cmp::Reverse<usize>, i32) {
        let rank = self.trust_order.as_ref().and_then(|order| order.iter().position(|s| *s == hit.source())).unwrap_or(0);
        (hit.score() >= EARLY_ACCEPT_SCORE, std::cmp::Reverse(rank), hit.score())
    }
    pub fn apply(&mut self, event: ResolutionEvent) -> ResolutionDecision {
        match event {
            ResolutionEvent::Hits {
                source,
                hits,
                attempts,
            } => {
                self.attempts.push(SourceAttempt {
                    source,
                    attempts,
                    outcome: SourceOutcome::Ok { hits: hits.len() },
                });
                for hit in hits {
                    self.hits_seen += 1;
                    if !netease::is_admitted(hit.score()) {
                        continue;
                    }
                    let replace = self
                        .best
                        .as_ref()
                        .map(|old| self.preference(&hit) > self.preference(old))
                        .unwrap_or(true);
                    if replace {
                        self.best = Some(hit);
                    }
                }
            }
            ResolutionEvent::Failed {
                source,
                attempts,
                timed_out,
                cancelled,
            } => {
                let outcome = if cancelled {
                    self.cancelled_sources += 1;
                    SourceOutcome::Cancelled
                } else if timed_out {
                    self.timed_out_sources += 1;
                    SourceOutcome::TimedOut
                } else {
                    self.error_sources += 1;
                    SourceOutcome::Error
                };
                self.attempts.push(SourceAttempt {
                    source,
                    attempts,
                    outcome,
                });
            }
        }
        if self.best.as_ref().is_some_and(|hit| {
            hit.score() >= EARLY_ACCEPT_SCORE && self.trust_order.as_ref().is_none_or(|order| {
                order.iter().take_while(|source| **source != hit.source())
                    .all(|source| self.attempts.iter().any(|attempt| attempt.source == *source))
            })
        }) {
            self.early_stop = true;
            return ResolutionDecision::CancelAll;
        }
        ResolutionDecision::Continue
    }

    pub fn status(&self) -> ResolutionStatus {
        if self.best.is_some() {
            ResolutionStatus::Found
        } else if self.cancelled_sources > 0 && self.attempts.len() == self.cancelled_sources {
            ResolutionStatus::Cancelled
        } else if self.hits_seen > 0 {
            ResolutionStatus::Rejected
        } else if self.attempts.len() == self.timed_out_sources && self.timed_out_sources > 0 {
            ResolutionStatus::Timeout
        } else {
            ResolutionStatus::NoCandidate
        }
    }

    pub fn into_report(self, elapsed_ms: u64) -> ResolutionReport {
        let status = self.status();
        let mut notes = Vec::new();
        if self.early_stop {
            notes.push(format!(
                "候选达到 {EARLY_ACCEPT_SCORE} 分，已取消其余在线源"
            ));
        }
        if status == ResolutionStatus::Rejected {
            notes.push(format!(
                "候选最高分低于 {REJECT_BELOW_SCORE}，已拒绝"
            ));
        }
        if self.timed_out_sources > 0 {
            notes.push(format!("{} 个源超时", self.timed_out_sources));
        }
        let _ = elapsed_ms;
        ResolutionReport {
            status,
            best: self.best,
            early_stop: self.early_stop,
            notes,
        }
    }
}

// ===== 并发调度 =====

/// 单源尝试：每次尝试独立超时；失败退避后重试一次。
async fn resolve_one<P: LyricProvider + ?Sized>(
    provider: &P,
    query: &SearchQuery,
    cancel: &Arc<AtomicBool>,
) -> ResolutionEvent {
    resolve_one_with(provider, query, cancel, SOURCE_TIMEOUT, RETRY_BACKOFF).await
}

/// 可注入超时/退避的内核（单测用短时长，生产走常量）。
async fn resolve_one_with<P: LyricProvider + ?Sized>(
    provider: &P,
    query: &SearchQuery,
    cancel: &Arc<AtomicBool>,
    timeout: Duration,
    backoff: Duration,
) -> ResolutionEvent {
    let source = provider.source();
    let mut attempts = 0u32;
    let mut last_timed_out = false;
    for attempt in 1..=MAX_ATTEMPTS {
        attempts = attempt;
        if cancel.load(Ordering::SeqCst) {
            return ResolutionEvent::Failed {
                source,
                attempts,
                timed_out: false,
                cancelled: true,
            };
        }
        let future = provider.fetch(query, cancel.as_ref());
        match tokio::time::timeout(timeout, future).await {
            Ok(Ok(hits)) => {
                return ResolutionEvent::Hits {
                    source,
                    hits,
                    attempts,
                }
            }
            Ok(Err(error)) => {
                last_timed_out = false;
                if cancel.load(Ordering::SeqCst) {
                    return ResolutionEvent::Failed {
                        source,
                        attempts,
                        timed_out: false,
                        cancelled: true,
                    };
                }
                // 错误仅在仍有重试机会时记录；do not log in library code.
                let _ = error;
            }
            Err(_) => {
                last_timed_out = true;
                if cancel.load(Ordering::SeqCst) {
                    return ResolutionEvent::Failed {
                        source,
                        attempts,
                        timed_out: false,
                        cancelled: true,
                    };
                }
            }
        }
        if attempt < MAX_ATTEMPTS {
            tokio::time::sleep(backoff).await;
        }
    }
    ResolutionEvent::Failed {
        source,
        attempts,
        timed_out: last_timed_out,
        cancelled: cancel.load(Ordering::SeqCst),
    }
}

/// 并发解析：所有信任源一起跑，高分早停，失败退避重试，按分数取最佳。
pub async fn resolve_online(query: SearchQuery, sources: &[LyricSource]) -> ResolutionReport {
    let started = Instant::now();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut tasks = JoinSet::new();
    let mut owners = std::collections::HashMap::new();
    for &source in sources {
        let task_query = query.clone();
        let task_cancel = cancel.clone();
        let id = tasks.spawn(async move {
            resolve_one(&OnlineProvider(source), &task_query, &task_cancel).await
        });
        owners.insert(id.id(), source);
    }

    let mut state = ResolutionState::with_order(sources);
    while let Some(joined) = tasks.join_next_with_id().await {
        match joined {
            Ok((id, event)) => {
                let _ = owners.remove(&id);
                if state.apply(event) == ResolutionDecision::CancelAll {
                    cancel.store(true, Ordering::SeqCst);
                    tasks.abort_all();
                    break;
                }
            }
            Err(error) => {
                let source = owners
                    .remove(&error.id())
                    .unwrap_or(LyricSource::Netease);
                state.apply(ResolutionEvent::Failed {
                    source,
                    attempts: 1,
                    timed_out: false,
                    cancelled: false,
                });
            }
        }
    }
    cancel.store(true, Ordering::SeqCst);
    drop(tasks);
    state.into_report(started.elapsed().as_millis() as u64)
}

fn runtime() -> &'static tokio::runtime::Runtime {
    crate::netease::runtime()
}

/// 同步门面，供 UI 后台线程调用。若已在 tokio runtime 中，则用独立线程避免嵌套 block_on 恐慌。
pub fn resolve_online_blocking(query: SearchQuery, sources: &[LyricSource]) -> ResolutionReport {
    if tokio::runtime::Handle::try_current().is_ok() {
        let sources = sources.to_vec();
        return std::thread::scope(move |scope| {
            let handle = scope.spawn(move || runtime().block_on(resolve_online(query, &sources)));
            match handle.join() {
                Ok(report) => report,
                // 解析线程 panic 时给出空结果，避免把崩溃传染到调用它的 UI 线程。
                Err(_) => {
                    crate::log_error!("lyric resolution thread panicked");
                    ResolutionReport {
                        status: ResolutionStatus::NoCandidate,
                        best: None,
                        early_stop: false,
                        notes: vec!["歌词解析线程异常退出".to_string()],
                    }
                }
            }
        });
    }
    runtime().block_on(resolve_online(query, sources))
}

struct FetchOutcome {
    source: String,
    song_id: Option<u64>,
    lyrics: crate::lyrics::Lyrics,
}

/// 供后台线程调用的同步入口。返回组装好的歌词。
/// 链路：内存/磁盘缓存 > 手动匹配记忆 > 本地 .lrc > SMTC 歌曲 ID > 标题搜索（可关）。
/// 优先级说明见文件头：记忆 ID 高于 SMTC ID 与搜索；本地 .lrc 介于记忆与 SMTC ID 之间；
/// 记忆存在但其 ID 失效时不回退到 SMTC ID（避免覆盖用户显式选择），仍可走本地与搜索。
pub fn fetch_lyrics_for_source(title: &str, artist: &str, song_id: Option<u64>, source: &str) -> Option<Arc<crate::lyrics::Lyrics>> {
    let (preferences, local_enabled, directory) = crate::config::peek(|c| (c.player_preferences(source), c.enable_local_lyrics, c.local_lyrics_dir.clone()));
    // Automatic cache entries are scoped by source selection, including disabled providers.
    let key = format!("{}|{}|{}|{:?}|{}|{:?}", crate::config::Config::override_key(title, artist), source, local_enabled, preferences.providers, crate::playback_state::SEARCH_FALLBACK.load(Ordering::SeqCst), directory);
    let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| o.song_id));
    if let Some(hit) = netease::cache_get_checked(&key, remembered) {
        return Some(hit);
    }
    let fetched = fetch_uncached_with_sources(title, artist, song_id, &preferences.enabled_sources(), if local_enabled { LocalLyricsPolicy::Enabled } else { LocalLyricsPolicy::Disabled })?;
    let lyrics = Arc::new(fetched.lyrics);
    netease::store_cache_from(&key, lyrics.clone(), fetched.song_id, &fetched.source);
    Some(lyrics)
}

/// 本地歌词查找开关：启用时尝试本地 .lrc 文件，禁用时跳过。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum LocalLyricsPolicy {
    Enabled,
    Disabled,
}

fn fetch_uncached_with_sources(title: &str, artist: &str, song_id: Option<u64>, sources: &[crate::online_sources::LyricSource], local_enabled: LocalLyricsPolicy) -> Option<FetchOutcome> {
    let duration_ms = netease::track_duration_ms();
    let remembered = crate::config::peek(|c| c.override_for(title, artist).map(|o| o.song_id));

    // 1-3) 记忆 ID > 本地 .lrc > SMTC ID。这些步骤仍在网易云自己的 runtime 内完成。
    let early = netease::runtime().block_on(async {
        if let Some(id) = remembered {
            if let Some(lyrics) = netease::fetch_lyric_by_id(id).await {
                return Some(FetchOutcome {
                    source: "Netease".into(),
                    song_id: Some(id),
                    lyrics,
                });
            }
        }
        if let Some(lyrics) = (local_enabled == LocalLyricsPolicy::Enabled).then(|| netease::local_lyrics(title, artist)).flatten() {
            return Some(FetchOutcome {
                source: "Local".into(),
                song_id: remembered,
                lyrics,
            });
        }
        if remembered.is_none() && sources.first() == Some(&crate::online_sources::LyricSource::Netease) {
            if let Some(id) = song_id {
                if let Some(lyrics) = netease::fetch_lyric_by_id(id).await {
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
    if !crate::playback_state::SEARCH_FALLBACK.load(Ordering::SeqCst) {
        return None;
    }
    let query = crate::online_sources::SearchQuery::new(title, artist, duration_ms);
    let report = resolve_online_blocking(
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
    use crate::lyrics::{Line, Lyrics, Word};
    use crate::online_sources::SourceTrack;

    #[test]
    fn trust_order_waits_for_higher_sources_and_prefers_high_confidence_then_trust() {
        let mut state = ResolutionState::with_order(&[LyricSource::QqMusic, LyricSource::Kugou, LyricSource::Netease]);
        assert_eq!(state.apply(event_hits(LyricSource::Netease, &[100])), ResolutionDecision::Continue);
        assert_eq!(state.apply(event_hits(LyricSource::Kugou, &[96])), ResolutionDecision::Continue);
        assert_eq!(state.apply(event_hits(LyricSource::QqMusic, &[84])), ResolutionDecision::CancelAll);
        assert_eq!(state.best.as_ref().unwrap().source(), LyricSource::Kugou);
        let mut fallback = ResolutionState::with_order(&[LyricSource::QqMusic, LyricSource::Kugou]);
        fallback.apply(event_hits(LyricSource::Kugou, &[94]));
        fallback.apply(event_hits(LyricSource::QqMusic, &[81]));
        assert_eq!(fallback.best.as_ref().unwrap().source(), LyricSource::QqMusic);
    }

    #[test]
    fn reordered_trust_and_higher_source_failure_do_not_select_by_response_speed() {
        let mut state = ResolutionState::with_order(&[LyricSource::Lrclib, LyricSource::QqMusic]);
        assert_eq!(state.apply(event_hits(LyricSource::QqMusic, &[100])), ResolutionDecision::Continue);
        assert_eq!(state.apply(failed(LyricSource::Lrclib, FailureCause::TimedOut)), ResolutionDecision::CancelAll);
        assert_eq!(state.best.unwrap().source(), LyricSource::QqMusic);
    }

    fn hit(source: LyricSource, score: i32) -> SourceHit {
        let mut track = SourceTrack::new(source, format!("{score}"), "t", "a", 0);
        track.score = score;
        SourceHit {
            track,
            lyrics: Lyrics {
                lines: vec![Line {
                    start_ms: 0,
                    end_ms: 1000,
                    words: vec![Word {
                        start_ms: 0,
                        end_ms: 1000,
                        text: "lyric".into(),
                    }],
                    translation: None,
                }],
                word_level: false,
            },
        }
    }

    fn event_hits(source: LyricSource, scores: &[i32]) -> ResolutionEvent {
        ResolutionEvent::Hits {
            source,
            hits: scores.iter().map(|&s| hit(source, s)).collect(),
            attempts: 1,
        }
    }

    /// 失败原因分类：超时失败或其它错误失败。
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    #[expect(dead_code, reason = "Other 保留与 TimedOut 对称的失败分类（failed() 为统一构造入口），当前无构造点")]
    enum FailureCause {
        TimedOut,
        Other,
    }

    fn failed(source: LyricSource, timed_out: FailureCause) -> ResolutionEvent {
        ResolutionEvent::Failed {
            source,
            attempts: 2,
            timed_out: timed_out == FailureCause::TimedOut,
            cancelled: false,
        }
    }

    #[test]
    fn state_picks_highest_admitted_score() {
        let mut state = ResolutionState::default();
        assert_eq!(
            state.apply(event_hits(LyricSource::Netease, &[82, 70])),
            ResolutionDecision::Continue
        );
        assert_eq!(
            state.apply(event_hits(LyricSource::QqMusic, &[88, 76])),
            ResolutionDecision::Continue
        );
        assert_eq!(state.best.as_ref().unwrap().score(), 88);
        assert_eq!(state.status(), ResolutionStatus::Found);
    }

    #[test]
    fn state_early_stops_at_95() {
        let mut state = ResolutionState::default();
        assert_eq!(
            state.apply(event_hits(LyricSource::Kugou, &[95])),
            ResolutionDecision::CancelAll
        );
        assert!(state.early_stop);
        let report = state.into_report(1200);
        assert_eq!(report.status, ResolutionStatus::Found);
        assert_eq!(report.best.unwrap().score(), 95);
        assert!(report.notes.iter().any(|n| n.contains("取消其余")));
    }

    #[test]
    fn state_rejects_below_80_and_handles_timeouts() {
        let mut state = ResolutionState::default();
        state.apply(event_hits(LyricSource::Netease, &[79, 60]));
        assert_eq!(state.status(), ResolutionStatus::Rejected);
        let report = state.into_report(900);
        assert!(report.best.is_none());
        assert!(report.notes.iter().any(|n| n.contains("拒绝")));

        let mut state = ResolutionState::default();
        state.apply(failed(LyricSource::QqMusic, FailureCause::TimedOut));
        state.apply(failed(LyricSource::Kugou, FailureCause::TimedOut));
        assert_eq!(state.status(), ResolutionStatus::Timeout);
        assert_eq!(state.attempts.len(), 2);
        assert!(state
            .attempts
            .iter()
            .all(|a| a.outcome == SourceOutcome::TimedOut && a.attempts == 2));
    }

    #[test]
    fn state_records_cancellation_and_empty_results() {
        let mut state = ResolutionState::default();
        state.apply(ResolutionEvent::Failed {
            source: LyricSource::Netease,
            attempts: 1,
            timed_out: false,
            cancelled: true,
        });
        assert_eq!(state.status(), ResolutionStatus::Cancelled);
        state.apply(event_hits(LyricSource::Lrclib, &[]));
        assert_eq!(state.status(), ResolutionStatus::NoCandidate);
    }

    struct HangingProvider;
    impl LyricProvider for HangingProvider {
        fn source(&self) -> LyricSource {
            LyricSource::Netease
        }
        fn fetch<'a>(
            &'a self,
            _query: &'a SearchQuery,
            _cancel: &'a AtomicBool,
        ) -> crate::online_sources::SourceFuture<'a> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok(Vec::new())
            })
        }
    }

    #[tokio::test]
    async fn timeout_retries_once_then_reports_failure() {
        let cancel = Arc::new(AtomicBool::new(false));
        let event = resolve_one_with(
            &HangingProvider,
            &SearchQuery::default(),
            &cancel,
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await;
        match event {
            ResolutionEvent::Failed {
                attempts: 2,
                timed_out: true,
                ..
            } => {}
            other => panic!("unexpected event: {other:?}"),
        }
        // 协作取消标记下发后，后续尝试立即终止。
        cancel.store(true, Ordering::SeqCst);
        let event = resolve_one_with(
            &HangingProvider,
            &SearchQuery::default(),
            &cancel,
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await;
        assert!(matches!(
            event,
            ResolutionEvent::Failed {
                cancelled: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn resolve_online_aborts_when_cancelled() {
        let cancel = Arc::new(AtomicBool::new(true));
        let query = SearchQuery::new("t", "a", 0);
        let event = resolve_one(&OnlineProvider(LyricSource::Netease), &query, &cancel).await;
        match event {
            ResolutionEvent::Failed {
                cancelled: true, ..
            } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn resolve_online_with_no_sources_is_empty() {
        let report = resolve_online(SearchQuery::default(), &[]).await;
        assert_eq!(report.status, ResolutionStatus::NoCandidate);
        assert!(report.best.is_none());
        assert!(!report.early_stop);
    }
}
