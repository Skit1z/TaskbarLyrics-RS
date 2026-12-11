//! SMTC 监视器窗口（托盘"SMTC 监视器"）：列出全部 SMTC 会话的只读明细——
//! AppId/标题/歌手/状态/原始位置/更新龄/外推位置/时长/歌曲 ID。对齐原版的
//! SmtcTimelineMonitorWindow（暗底 #0A0A0A、亮字 #F8FAFC、640×535）。
//! 自带独立 Smtc 连接与 200ms 轮询，不干扰覆盖层的会话选择与命令副作用。

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit as gpui;
use gpui_kit::{
    px, rgb, size, AppContext, Bounds, Context, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::smtc;

static MONITOR_OPEN: AtomicBool = AtomicBool::new(false);

struct MonitorWindow {
    sessions: Vec<smtc::SessionInfo>,
    refresh_task: Option<gpui::Task<()>>,
}

fn fmt_ms(ms: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{}",
        ms / 3_600_000,
        (ms % 3_600_000) / 60_000,
        (ms % 60_000) / 1000,
        ms % 1000
    )
}

impl MonitorWindow {
    fn start(&mut self, cx: &mut Context<Self>) {
        // Smtc 不 Clone（内含发送命令用的会话句柄），连接与轮询都留在本异步闭包里，
        // 只把纯数据快照推进实体。
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let mut smtc: Option<smtc::Smtc> = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                if smtc.is_none() {
                    smtc = smtc::Smtc::connect().await.ok();
                }
                let sessions = match &smtc {
                    Some(s) => s.list_sessions().await,
                    None => Vec::new(),
                };
                if this.update(cx, |state, cx| {
                    state.sessions = sessions;
                    cx.notify();
                }).is_err() { break; }
            }
        }));
    }
}

impl Render for MonitorWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        _window.set_window_title(&crate::i18n::text("SMTC Monitor"));
        crate::overlay::apply_native_icon(&crate::i18n::text("SMTC Monitor"));
        const FG: u32 = 0xF8FAFC;
        const DIM: u32 = 0x94A3B8;
        const ACCENT: u32 = 0x34D399;

        let mut col = gpui::div()
            .flex()
            .flex_col()
            .h_full()
            .w_full()
            .bg(rgb(0x0A0A0A))
            .p_3()
            .font_family(crate::fonts::family())
            .text_size(px(12.0))
            .text_color(rgb(FG));

        col = col.child(
            gpui::div()
                .text_size(px(14.0))
                .text_color(rgb(ACCENT))
                .child("SMTC Timeline Monitor · 系统媒体会话明细"),
        );

        if self.sessions.is_empty() {
            col = col.child(
                gpui::div()
                    .mt_2()
                    .text_color(rgb(DIM))
                    .child("没有活动的 SMTC 会话（播放器未在播放或未注册系统媒体控制）"),
            );
            return col.into_any_element();
        }

        for (idx, s) in self.sessions.iter().enumerate() {
            let status = if s.playing { "Playing" } else { "Paused" };
            let status_color = if s.playing { ACCENT } else { DIM };
            let card = gpui::div()
                .flex()
                .flex_col()
                .mt_2()
                .p_2()
                .rounded(px(6.0))
                .bg(rgb(0x141414))
                .child(row("会话", &format!("#{}  {}", idx + 1, s.app_id), FG))
                .child(row("标题", &s.title, FG))
                .child(row("歌手", &s.artist, FG))
                .child(row("状态", status, status_color))
                .child(row("原始位置", &fmt_ms(s.raw_position_ms), FG))
                .child(row("更新龄", &format!("{} ms", s.age_ms), FG))
                .child(row("外推位置", &fmt_ms(s.extrapolated_ms), FG))
                .child(row(
                    "时长",
                    &s.duration_ms.map(fmt_ms).unwrap_or_else(|| "—".into()),
                    FG,
                ))
                .child(row(
                    "歌曲ID",
                    &s.song_id.map(|id| id.to_string()).unwrap_or_else(|| "—".into()),
                    if s.song_id.is_some() { ACCENT } else { DIM },
                ));
            col = col.child(card);
        }

        col.into_any_element()
    }
}

fn row(label: &str, value: &str, color: u32) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .child(
            gpui::div()
                .w(px(72.0))
                .flex_none()
                .text_color(rgb(0x64748B))
                .child(crate::i18n::text(label)),
        )
        .child(gpui::div().font_family("Consolas").text_color(rgb(color)).child(value.to_string()))
        .into_any_element()
}

static mut MONITOR_HANDLE: Option<gpui::AnyWindowHandle> = None;

/// 打开/关闭监视器窗口（托盘命令，主线程）。
pub fn toggle_window(cx: &mut gpui::App) {
    // SAFETY: 仅 gpui 主线程触碰（托盘命令经轮询循环消费）
    let existing = unsafe {
        #[expect(static_mut_refs, reason = "the monitor HANDLE is only read here and copied out before any other thread can update it")]
        MONITOR_HANDLE.as_ref().copied()
    };
    if let Some(handle) = existing {
        if handle.update(cx, |_, window, _| window.remove_window()).is_ok() {
            // SAFETY: MONITOR_HANDLE is a static mut written only from this main-thread-only function, and the write stores a plain Option value while no other access is in flight.
            unsafe { MONITOR_HANDLE = None };
            MONITOR_OPEN.store(false, Ordering::SeqCst);
            return;
        }
    }

    let bounds = Bounds {
        origin: gpui_kit::point(px(80.0), px(120.0)),
        size: size(px(640.0), px(535.0)),
    };
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("SMTC Timeline Monitor".into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        window_min_size: Some(size(px(520.0), px(340.0))),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    if let Ok(handle) = cx.open_window(opts, |_window, cx| {
        cx.new(|cx| {
            let mut win = MonitorWindow { sessions: Vec::new(), refresh_task: None };
            win.start(cx);
            win
        })
    }) {
        // SAFETY: The static mut handle is written here on the gpui main thread, matching the read at the top of this function and the serialization documented on it.
        unsafe { MONITOR_HANDLE = Some(handle.into()) };
        MONITOR_OPEN.store(true, Ordering::SeqCst);
    }
}
