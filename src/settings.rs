//! 设置窗口（1:1 对齐原版布局：侧栏 + 页头 + 内容卡片）。
//! 本轮交付：外壳 1:1 + "显示与外观"页核心功能（窗口长度/整体缩放滑杆、显示方式卡片）；
//! 其余页面显示占位，功能按里程碑逐步补齐。

use std::sync::atomic::Ordering;

use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, size, AppContext, Context, Entity, IntoElement, InteractiveElement,
    ParentElement, Render, SharedString, Styled, Window,
};
use gpui::prelude::FluentBuilder;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::StatefulInteractiveElement;
use crate::ui::{FLOATING_MODE, OVERLAY_WIDTH, SCALE_PERCENT};

const SIDEBAR_W: f32 = 210.0;
const BG: u32 = 0xFFFFFF;
const SIDEBAR_ITEM_HOVER: u32 = 0x0A0A0A0E; // ARGB
const SIDEBAR_ITEM_ACTIVE: u32 = 0x14141418; // ARGB
const TEXT_MAIN: u32 = 0x1A1A1A;
const TEXT_SUB: u32 = 0x8A8A8A;
const CARD_BG: u32 = 0xF7F7F7;
const CARD_BORDER: u32 = 0xE4E4E4;

const PAGES: [&str; 10] = [
    "开始使用",
    "播放源",
    "歌词",
    "显示与外观",
    "常规",
    "快捷键",
    "单曲偏移",
    "高级",
    "歌词匹配",
    "关于",
];

pub struct SettingsWindow {
    page: usize,
    width_slider: Entity<SliderState>,
    scale_slider: Entity<SliderState>,
}

static mut SETTINGS_HANDLE: Option<gpui::AnyWindowHandle> = None;

pub fn toggle_window(cx: &mut gpui::App) {
    unsafe {
        if let Some(handle) = SETTINGS_HANDLE.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return;
        }
    }
    let opts = gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
            None,
            size(px(1180.0), px(760.0)),
            cx,
        ))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("TaskbarLyrics 设置".into()),
            ..Default::default()
        }),
        kind: gpui::WindowKind::Normal,
        is_resizable: true,
        window_min_size: Some(size(px(960.0), px(640.0))),
        ..Default::default()
    };
    eprintln!("[settings] opts.show={:?} focus={:?} kind={:?}", opts.show, opts.focus, opts.kind);
    let opened = gpui_kit::open_window(opts, cx, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    match &opened {
        Ok((handle, _entity)) => {
            eprintln!("[settings] opened ok");
            unsafe {
                SETTINGS_HANDLE = Some(*handle);
            }
        }
        Err(e) => eprintln!("[settings] open failed: {e}"),
    }
    let _ = opened;
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let width_slider = cx.new(|_| {
            SliderState::new()
                .min(100.0)
                .max(800.0)
                .step(1.0)
        });
        width_slider.update(cx, |s, cx| {
            s.set_value(
                gpui_kit::component::slider::SliderValue::Single(
                    OVERLAY_WIDTH.load(Ordering::SeqCst) as f32,
                ),
                window,
                cx,
            );
        });
        let scale_slider = cx.new(|_| {
            SliderState::new()
                .min(25.0)
                .max(300.0)
                .step(5.0)
        });
        scale_slider.update(cx, |s, cx| {
            s.set_value(
                gpui_kit::component::slider::SliderValue::Single(
                    SCALE_PERCENT.load(Ordering::SeqCst) as f32,
                ),
                window,
                cx,
            );
        });
        cx.subscribe(&width_slider, |_, _, event: &SliderEvent, cx| {
            if let Some(v) = slider_value(event) {
                OVERLAY_WIDTH.store(v as i32, Ordering::SeqCst);
                crate::config::with(true, |c| c.overlay_width = v as i32);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&scale_slider, |_, _, event: &SliderEvent, cx| {
            if let Some(v) = slider_value(event) {
                SCALE_PERCENT.store(v as u32, Ordering::SeqCst);
                crate::config::with(true, |c| c.scale_percent = v as u32);
                cx.notify();
            }
        })
        .detach();
        // 会话快照刷新（来源优先级页展示用）：独立 Smtc 连接，2s 一轮
        cx.spawn(async move |this, cx| {
            let mut conn: Option<crate::smtc::Smtc> = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                if conn.is_none() {
                    conn = crate::smtc::Smtc::connect().await.ok();
                }
                let ids = match &conn {
                    Some(s) => s
                        .list_sessions()
                        .await
                        .into_iter()
                        .map(|i| i.app_id)
                        .collect(),
                    None => Vec::new(),
                };
                *crate::smtc::APP_IDS.lock().unwrap() = ids;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        Self {
            page: 3, // 默认落在 显示与外观
            width_slider,
            scale_slider,
        }
    }
}

fn slider_value(event: &SliderEvent) -> Option<f32> {
    match event {
        SliderEvent::Change(v) => Some(v.end()),
        SliderEvent::Release(v) => Some(v.end()),
        _ => None,
    }
}

struct NavItem {
    label: &'static str,
    index: usize,
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page;
        let mut root = gpui::div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT_MAIN))
            .font_family("Microsoft YaHei UI");

        // ===== 侧栏 =====
        let mut sidebar = gpui::div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_W))
            .h_full()
            .bg(rgb(BG))
            .border_r_1()
            .border_color(rgba(CARD_BORDER << 8 | 0x80))
            .pt_3()
            .px_2();

        sidebar = sidebar.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .pb_2()
                .child(
                    gpui::div()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(6.0))
                        .bg(rgb(0x2B2B2B))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(0xFFFFFF))
                        .text_size(px(11.0))
                        .child("TL"),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .child(
                            gpui::div()
                                .text_size(px(12.5))
                                .line_height(px(16.0))
                                .child("TaskbarLyrics"),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .line_height(px(13.0))
                                .text_color(rgb(TEXT_SUB))
                                .child("桌面歌词工具"),
                        ),
                ),
        );

        for (i, label) in PAGES.iter().enumerate() {
            let active = i == page;
            sidebar = sidebar.child(
                gpui::div()
                    .id(SharedString::new(format!("nav-{i}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(32.0))
                    .px_2()
                    .mb(px(1.0))
                    .rounded(px(6.0))
                    .text_size(px(12.5))
                    .when(active, |item| {
                        item.bg(rgba(SIDEBAR_ITEM_ACTIVE))
                    })
                    .hover(|s| s.bg(rgba(SIDEBAR_ITEM_HOVER)))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        this.page = i;
                        cx.notify();
                    }))
                    .child(if active {
                        gpui::div()
                            .text_color(rgb(TEXT_MAIN))
                            .child((*label).to_string())
                            .into_any_element()
                    } else {
                        gpui::div()
                            .text_color(rgba(TEXT_MAIN << 8 | 0xB4))
                            .child((*label).to_string())
                            .into_any_element()
                    }),
            );
        }

        sidebar = sidebar.child(
            gpui::div().flex_1(),
        );
        sidebar = sidebar.child(
            gpui::div()
                .mx_2()
                .mb_2()
                .h(px(32.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(rgb(TEXT_MAIN))
                .hover(|s| s.bg(rgba(SIDEBAR_ITEM_HOVER)))
                .child("⟳ 恢复默认"),
        );

        // ===== 主区 =====
        let page_title = PAGES[page];
        let mut main = gpui::div()
            .id("settings-main")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .pt_4();

        main = main.child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    gpui::div()
                        .text_size(px(20.0))
                        .line_height(px(26.0))
                        .child(page_title.to_string()),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(rgb(TEXT_SUB))
                        .child(subtitle_for(page)),
                ),
        );

        match page {
            3 => main = main.child(appearance_page(self, cx)),
            0 => main = main.child(getting_started_page()),
            1 => main = main.child(sources_page(cx)),
            2 => main = main.child(lyrics_page(cx)),
4 => main = main.child(general_page(cx)),
5 => main = main.child(hotkeys_page()),
6 => main = main.child(offset_page(cx)),
7 => main = main.child(advanced_page(cx)),
8 => main = main.child(matching_page(cx)),
9 => main = main.child(about_page()),
            _ => main = main.child(placeholder_body()),
        }

        root = root
            .child(sidebar)
            .child(main);
        root
    }
}

fn subtitle_for(page: usize) -> String {
    match page {
        0 => "快速了解如何开始使用桌面歌词。".to_string(),
        1 => "管理正在使用的音乐播放器与歌词来源。".to_string(),
        2 => "调整歌词来源、翻译与逐字扫描。".to_string(),
        3 => "调整歌词显示的尺寸、文字、窗口外观与位置，并在歌词窗口中即时检查效果。".to_string(),
        4 => "常规行为与启动设置。".to_string(),
        5 => "全局媒体快捷键。".to_string(),
        6 => "微调歌词时间轴，修正提前或延后。".to_string(),
        7 => "高级参数与调试工具。".to_string(),
        8 => "查看候选歌词并人工修正匹配结果。".to_string(),
        _ => "版本与项目信息。".to_string(),
    }
}

fn placeholder_body() -> gpui::AnyElement {
    gpui::div()
        .mt_4()
        .p_4()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(CARD_BORDER << 8 | 0xFF))
        .text_color(rgb(TEXT_SUB))
        .text_size(px(12.5))
        .child("该页面正在按原版 1:1 复刻中，敬请期待后续版本。")
        .into_any_element()
}

/// 开关行：点击切换，右侧显示状态。
fn toggle_row(
    title: &'static str,
    desc: &'static str,
    on: bool,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(CARD_BORDER << 8 | 0xFF))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.5)).child(title.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_SUB))
                        .child(desc.to_string()),
                ),
        )
        .child(
            gpui::div()
                .flex_none()
                .w(px(56.0))
                .h(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(rgb(0xFFFFFF))
                .bg(if on { rgb(0x2B7BD3) } else { rgb(0xB9B9B9) })
                .on_mouse_down(gpui::MouseButton::Left, on_click)
                .child(if on { "已开启" } else { "已关闭" }),
        )
        .into_any_element()
}

/// 开始使用：三步引导
fn getting_started_page() -> gpui::AnyElement {
    let steps = [
        ("1", "播放音乐", "打开网易云音乐等播放器播放任意歌曲，任务栏左侧会自动出现歌词与封面。"),
        ("2", "确认系统识别", "歌词依赖系统媒体接口（SMTC）。网易云需安装 InfLink-rs 插件以提供播放进度与歌曲 ID。"),
        ("3", "个性化调整", "托盘右键可切换模式、翻译、逐字扫描与偏移；本页\"显示与外观\"可调整尺寸与缩放。"),
    ];
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    for (num, title, desc) in steps {
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .bg(rgb(0x2B7BD3))
                        .text_color(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .child(num.to_string()),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(gpui::div().text_size(px(12.5)).child(title.to_string()))
                        .child(
                            gpui::div()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT_SUB))
                                .child(desc.to_string()),
                        ),
                ),
        );
    }
    col.into_any_element()
}

/// 播放源：SMTC 播放器说明 + 歌词来源开关
fn sources_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let fallback = crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title("播放器识别", "歌词经 Windows 系统媒体接口自动识别正在播放的曲目，无需逐个配置插件。"));
    let players = [
        ("网易云音乐", "支持 · 需 InfLink-rs 插件补全进度"),
        ("QQ 音乐", "支持 · 完整歌曲信息"),
        ("酷狗音乐", "有限支持 · 部分版本进度不可靠"),
        ("Spotify", "支持 · 歌词由在线来源匹配"),
        ("其他播放器", "视播放器而定，能提供 SMTC 信息即可"),
    ];
    for (name, status) in players {
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .child(gpui::div().text_size(px(12.0)).child(name.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_SUB))
                        .child(status.to_string()),
                ),
        );
    }

    col = col.child(card_title(
        "歌词来源",
        "按歌曲 ID 精确取词（推荐，来自 InfLink），来源关闭时仅按标题搜索。",
    ));
    col = col.child(toggle_row(
        "网易云标题搜索兜底",
        "无歌曲 ID 时按标题与歌手搜索歌词",
        fallback,
        move |_, _, _| {
            let now = !crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
            crate::netease::SEARCH_FALLBACK.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.search_fallback = now);
        },
    ));

    // 来源优先级：多播放器同时播放时按此顺序选择会话（上移/下移即时生效）
    col = col.child(card_title(
        "来源优先级",
        "多个播放器同时播放时，按此顺序选择歌词来源；列表为当前活动的 SMTC 会话。",
    ));
    let order = crate::config::peek(|c| c.source_order.clone());
    let sessions = crate::smtc::APP_IDS.lock().unwrap().clone();
    // 合并展示：配置顺序在前，活动会话中未覆盖的按出现顺序补后（去重）
    let mut merged: Vec<String> = Vec::new();
    for kw in &order {
        if !kw.is_empty() && !merged.contains(kw) {
            merged.push(kw.clone());
        }
    }
    for app in &sessions {
        let kw = app.to_ascii_lowercase();
        if !merged
            .iter()
            .any(|m| kw.contains(m.as_str()) || m.contains(kw.as_str()))
        {
            merged.push(kw);
        }
    }
    if merged.is_empty() {
        col = col.child(
            gpui::div()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .text_size(px(11.5))
                .text_color(rgb(TEXT_SUB))
                .child("没有活动的 SMTC 会话——打开任意音乐播放器后刷新可见。"),
        );
    }
    for (idx, kw) in merged.iter().enumerate() {
        let display = source_label(kw);
        let kw_up = kw.clone();
        let kw_down = kw.clone();
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            gpui::div()
                                .text_size(px(12.0))
                                .child(format!("{}. {}", idx + 1, display)),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_SUB))
                                .child(kw.clone()),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(action_button("上移", move |_, _, _| {
                            crate::config::with(false, |c| {
                                reorder(&mut c.source_order, &kw_up, -1)
                            });
                        }))
                        .child(action_button("下移", move |_, _, _| {
                            crate::config::with(false, |c| {
                                reorder(&mut c.source_order, &kw_down, 1)
                            });
                        })),
                ),
        );
    }

    let _ = cx;
    col.into_any_element()
}

/// 歌词页：翻译/逐字扫描开关（与托盘菜单同源）
fn lyrics_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let translation = crate::ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
    let word_scan = crate::ui::WORD_SCAN_ON.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title("显示", "翻译行与逐词卡拉OK效果的开关（与托盘菜单同步）。"));
    col = col.child(toggle_row(
        "显示翻译",
        "当前行下方显示翻译或下一行预览",
        translation,
        move |_, _, _| {
            let now = !crate::ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
            crate::ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.show_translation = now);
        },
    ));
    col = col.child(toggle_row(
        "逐字扫描",
        "关闭后按整行变色（网易云 YRC 逐词源仍可用）",
        word_scan,
        move |_, _, _| {
            let now = !crate::ui::WORD_SCAN_ON.load(Ordering::SeqCst);
            crate::ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.word_scan = now);
        },
    ));

    let _ = cx;
    col.into_any_element()
}

/// 常规页：开机自启
fn general_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let startup = crate::startup::is_enabled();
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(toggle_row(
        "开机自启",
        "登录 Windows 后自动运行 TaskbarLyrics",
        startup,
        move |_, _, _| {
            let now = !crate::startup::is_enabled();
            let _ = crate::startup::set_enabled(now);
        },
    ));
    col.into_any_element()
}

/// 快捷键页：三组已注册热键说明
fn hotkeys_page() -> gpui::AnyElement {
    let rows = [
        ("显示 / 隐藏歌词", "Alt + Shift + D"),
        ("开启 / 关闭翻译", "Alt + Shift + T"),
        ("开启 / 关闭逐字扫描", "Alt + Shift + S"),
    ];
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title("全局快捷键", "已注册为系统级热键，任意窗口前台均可触发。"));
    for (name, keys) in rows {
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                .child(gpui::div().text_size(px(12.0)).child(name.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(TEXT_SUB))
                        .child(keys.to_string()),
                ),
        );
    }
    col.into_any_element()
}

/// 单曲偏移页：当前全局偏移 + 快捷步进
fn offset_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let offset = crate::ui::TRACK_OFFSET_MS.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "歌词偏移",
        "正数延后、负数提前（毫秒）。当前值全局生效，按曲记忆将在后续版本提供。",
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex_none()
                    .w(px(80.0))
                    .text_size(px(14.0))
                    .child(format!("{offset} ms")),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(offset_button("-500", -500, cx))
                    .child(offset_button("-100", -100, cx))
                    .child(offset_button("重置", 0, cx))
                    .child(offset_button("+100", 100, cx))
                    .child(offset_button("+500", 500, cx)),
            ),
    );
    col.into_any_element()
}

fn offset_button(label: &'static str, delta: i64, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .w(px(56.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgba(CARD_BORDER << 8 | 0xFF))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .hover(|s| s.bg(rgba(SIDEBAR_ITEM_HOVER)))
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |_, _, _, cx| {
            let now = if delta == 0 {
                0
            } else {
                (crate::ui::TRACK_OFFSET_MS.load(Ordering::SeqCst) + delta).clamp(-5000, 5000)
            };
            crate::ui::TRACK_OFFSET_MS.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.offset_ms = now);
            cx.notify();
        }))
        .child(label.to_string())
        .into_any_element()
}

/// 关于页
fn about_page() -> gpui::AnyElement {
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x2B2B2B))
                    .text_color(rgb(0xFFFFFF))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .child("TL"),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        gpui::div()
                            .text_size(px(14.0))
                            .child("TaskbarLyrics v0.1.0（GPUI 原生重写版）"),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SUB))
                            .child("任务栏歌词 · 单进程 GPU 渲染 · 内存占用约为原版 1/10"),
                    ),
            ),
    );
    col = col.child(card_title("致谢", "思路与歌词来源参考 ANYNC/TaskbarLyrics；网易云进度依赖 apoint123/InfLink-rs；界面基于 longbridge/gpui-kit。"));
    col.into_any_element()
}

fn card_title(title: &'static str, desc: &'static str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(gpui::div().text_size(px(12.5)).child(title.to_string()))
        .child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(TEXT_SUB))
                .child(desc.to_string()),
        )
        .into_any_element()
}

/// “显示与外观”页（功能版）
fn appearance_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let width_val = OVERLAY_WIDTH.load(Ordering::SeqCst);
    let scale_val = SCALE_PERCENT.load(Ordering::SeqCst);
    let floating = FLOATING_MODE.load(Ordering::SeqCst);

    let mut col = gpui::div().flex().flex_col().gap_3().mt_4();

    // 卡片：设置即时生效
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        gpui::div()
                            .text_size(px(12.5))
                            .child("设置即时生效"),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SUB))
                            .child("请直接查看歌词窗口，真实效果会随参数同步更新。"),
                    ),
            )
            .child(
                gpui::div()
                    .text_size(px(11.5))
                    .text_color(rgb(TEXT_MAIN))
                    .child("显示歌词窗口"),
            ),
    );

    // 卡片：显示方式（两张模式卡）
    let mode_card = |title: &'static str, desc: &'static str, selected: bool| {
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .flex_1()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                rgba(TEXT_MAIN << 8 | 0xFF)
            } else {
                rgba(CARD_BORDER << 8 | 0xFF)
            })
            .when(selected, |card| card.bg(rgba(0x00000008)))
            .child(
                gpui::div()
                    .w(px(44.0))
                    .h(px(30.0))
                    .rounded(px(4.0))
                    .bg(rgba(0x00000010))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.0))
                    .text_color(rgb(TEXT_SUB))
                    .child(if selected { "任务栏" } else { "浮窗" }),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .child(
                        gpui::div()
                            .text_size(px(12.5))
                            .child(title.to_string()),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SUB))
                            .child(desc.to_string()),
                    ),
            )
            .child(
                gpui::div()
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(TEXT_MAIN << 8 | 0xFF))
                    .when(selected, |dot| {
                        dot.flex().items_center().justify_center().child(
                            gpui::div().w(px(8.0)).h(px(8.0)).rounded_full().bg(rgb(TEXT_MAIN)),
                        )
                    }),
            )
            .into_any_element()
    };

    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.5)).child("显示方式"))
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("选择歌词显示的位置，调整当前模式的尺寸、交互与外观。"),
                            ),
                    )
                    .child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(px(11.0))
                            .text_color(rgb(TEXT_SUB))
                            .child("模式设置分别保留"),
                    ),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .child(
                        gpui::div()
                            .id("mode-taskbar")
                            .flex_1()
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|_, _, _, cx| {
                                FLOATING_MODE.store(false, Ordering::SeqCst);
                                crate::config::with(true, |c| {
                                    c.floating_mode = false;
                                    c.floating_pos = None;
                                });
                                cx.notify();
                            }))
                            .child(mode_card("任务栏嵌入", "融入任务栏，随时看见歌词。", !floating)),
                    )
                    .child(
                        gpui::div()
                            .id("mode-floating")
                            .flex_1()
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|_, _, _, cx| {
                                FLOATING_MODE.store(true, Ordering::SeqCst);
                                crate::config::with(true, |c| c.floating_mode = true);
                                cx.notify();
                            }))
                            .child(mode_card("悬浮窗口", "独立显示，自由摆放与调整。", floating)),
                    ),
            ),
    );

    // 卡片：尺寸（窗口长度 + 整体缩放 + 有效值预览 + 重置）
    let (font_base, cover_base, gap_base, radius_base, floating_width) = crate::config::peek(|c| {
        (
            c.font_size, c.cover_size, c.cover_gap, c.cover_radius, c.floating_width,
        )
    });
    let scale_f = scale_val as f32 / 100.0;
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(gpui::div().text_size(px(12.5)).child("尺寸"))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child("窗口长度"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("横向任务栏调宽度。"),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0().child(gpui_kit::component::slider::Slider::new(&this.width_slider)))
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(52.0))
                            .text_size(px(12.0))
                            .text_color(rgb(TEXT_MAIN))
                            .child(format!("{width_val} px")),
                    ),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child("整体缩放"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child(format!(
                                        "字号 {:.1} px · 封面 {:.0} px · 间距 {:.0} px",
                                        font_base * scale_f,
                                        cover_base * scale_f,
                                        gap_base * scale_f
                                    )),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0().child(gpui_kit::component::slider::Slider::new(&this.scale_slider)))
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(52.0))
                            .text_size(px(12.0))
                            .child(format!("{scale_val} %")),
                    )
                    .child(action_button("重置100", |_, _, _| {
                        crate::ui::SCALE_PERCENT.store(100, Ordering::SeqCst);
                        crate::config::with(true, |c| c.scale_percent = 100);
                    })),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child("浮窗宽度"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("悬浮窗口模式的宽度。"),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0())
                    .child(
                        gpui::div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(action_button("−", move |_, _, _| {
                                let v = (crate::config::peek(|c| c.floating_width) - 20).max(200);
                                crate::config::with(true, |c| c.floating_width = v);
                            }))
                            .child(
                                gpui::div()
                                    .w(px(52.0))
                                    .text_size(px(12.0))
                                    .text_color(rgb(TEXT_MAIN))
                                    .child(format!("{floating_width} px")),
                            )
                            .child(action_button("+", move |_, _, _| {
                                let v = (crate::config::peek(|c| c.floating_width) + 20).min(2000);
                                crate::config::with(true, |c| c.floating_width = v);
                            })),
                    ),
            ),
    );

    // 卡片：高级尺寸调整（基础值，缩放前生效；对齐原版 AdvancedSizeAdjustment）
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.5)).child("高级尺寸调整"))
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("在整体缩放之前编辑基础值。"),
                            ),
                    )
                    .child(action_button("重置基础尺寸", |_, _, _| {
                        crate::config::with(true, |c| {
                            c.font_size = 14.0;
                            c.cover_size = 34.0;
                            c.cover_gap = 8.0;
                            c.cover_radius = 6.0;
                        });
                    })),
            )
            .child(stepper_row(
                "基础字号",
                "小数渲染值保留，范围 6 - 96 px",
                format!("{font_base:.1} px"),
                |c| c.font_size = (c.font_size - 0.5).max(6.0),
                |c| c.font_size = (c.font_size + 0.5).min(96.0),
            ))
            .child(stepper_row(
                "基础封面大小",
                "布局对齐到整像素，范围 12 - 200 px",
                format!("{cover_base:.0} px"),
                |c| c.cover_size = (c.cover_size - 1.0).max(12.0),
                |c| c.cover_size = (c.cover_size + 1.0).min(200.0),
            ))
            .child(stepper_row(
                "基础封面间距",
                "缩放前封面与歌词的距离",
                format!("{gap_base:.0} px"),
                |c| c.cover_gap = (c.cover_gap - 1.0).max(0.0),
                |c| c.cover_gap = (c.cover_gap + 1.0).min(240.0),
            ))
            .child(stepper_row(
                "基础封面圆角",
                "不超过基础封面大小的一半",
                format!("{radius_base:.0} px"),
                |c| c.cover_radius = (c.cover_radius - 1.0).max(0.0),
                |c| c.cover_radius = (c.cover_radius + 1.0).min(100.0),
            )),
    );

    // 卡片：歌词布局（单行/双行 + 显示封面）
    let (single_line, show_cover) = crate::config::peek(|c| (c.single_line, c.show_cover));
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(card_title(
                "歌词布局",
                "两种显示模式共用行数、对齐与封面布局。",
            ))
            .child(toggle_row(
                "单行歌词",
                "只显示当前歌词行（关闭 = 双行：当前行 + 翻译或下一行）",
                single_line,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.single_line);
                    crate::config::with(true, |c| c.single_line = now);
                },
            ))
            .child(toggle_row(
                "显示封面",
                "关闭后歌词占满整行",
                show_cover,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_cover);
                    crate::config::with(true, |c| c.show_cover = now);
                },
            )),
    );

    // 卡片：歌词背景与边框（任务栏嵌入模式外观）
    let (show_background, bg_opacity, show_border) = crate::config::peek(|c| {
        (c.show_background, c.background_opacity, c.show_border)
    });
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(card_title(
                "歌词背景与边框",
                "为歌词窗口添加底色面板与描边（默认关）。",
            ))
            .child(toggle_row(
                "显示背景",
                "歌词区域加半透明底色面板",
                show_background,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_background);
                    crate::config::with(true, |c| c.show_background = now);
                },
            ))
            .child(stepper_row(
                "背景不透明度",
                &format!("当前 {:.0}%", bg_opacity * 100.0),
                format!("{:.0} %", bg_opacity * 100.0),
                |c| c.background_opacity = (c.background_opacity - 0.05).max(0.1),
                |c| c.background_opacity = (c.background_opacity + 0.05).min(1.0),
            ))
            .child(toggle_row(
                "显示边框",
                "歌词区域加 1px 描边",
                show_border,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_border);
                    crate::config::with(true, |c| c.show_border = now);
                },
            )),
    );

    // 卡片：位置
    col = col.child(
        gpui::div()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(gpui::div().text_size(px(12.5)).child("位置"))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(TEXT_SUB))
                    .child("任务栏模式固定在任务栏左侧；浮窗模式按住歌词区拖动摆放，位置自动记住。"),
            ),
    );

    col.into_any_element()
}

/// 基础值步进行：标签 + −/值/+（高级尺寸调整）。
fn stepper_row(
    label: &'static str,
    desc: &str,
    value_text: String,
    on_minus: impl Fn(&mut crate::config::Config) + Send + 'static,
    on_plus: impl Fn(&mut crate::config::Config) + Send + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.0)).child(label.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_SUB))
                        .child(desc.to_string()),
                ),
        )
        .child(
            gpui::div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(action_button("−", move |_, _, _| {
                    crate::config::with(true, |c| on_minus(c));
                }))
                .child(
                    gpui::div()
                        .w(px(64.0))
                        .text_align(gpui::TextAlign::Center)
                        .text_size(px(12.0))
                        .text_color(rgb(TEXT_MAIN))
                        .child(value_text),
                )
                .child(action_button("+", move |_, _, _| {
                    crate::config::with(true, |c| on_plus(c));
                })),
        )
        .into_any_element()
}

/// 小按钮（匹配页/来源页动作）
fn action_button(
    label: &'static str,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(rgb(0x2B7BD3))
        .hover(|s| s.bg(rgb(0x3D8BE3)))
        .text_size(px(11.0))
        .text_color(rgb(0xFFFFFF))
        .on_mouse_down(gpui::MouseButton::Left, on_click)
        .child(label.to_string())
        .into_any_element()
}

/// AppId 关键字 → 展示名。
fn source_label(kw: &str) -> String {
    let k = kw.to_ascii_lowercase();
    if k.contains("cloudmusic") {
        return "网易云音乐".into();
    }
    if k.contains("qqmusic") {
        return "QQ 音乐".into();
    }
    if k.contains("kugou") {
        return "酷狗音乐".into();
    }
    if k.contains("kuwo") {
        return "酷我音乐".into();
    }
    if k.contains("spotify") {
        return "Spotify".into();
    }
    if k.contains("foobar") {
        return "foobar2000".into();
    }
    kw.to_string()
}

/// 把关键字在顺序表里移动一格；不存在则插入到 0/-1 位（上移=新增优先）。
fn reorder(list: &mut Vec<String>, kw: &str, delta: i32) {
    if let Some(pos) = list.iter().position(|x| x == kw) {
        let new = (pos as i32 + delta).clamp(0, list.len() as i32 - 1) as usize;
        list.remove(pos);
        list.insert(new, kw.to_string());
    } else if delta < 0 {
        list.insert(0, kw.to_string());
    } else {
        list.push(kw.to_string());
    }
}

/// 歌词匹配页：当前歌曲搜索候选 + "使用并记住" + 已记住清单 + 本地歌词目录
fn matching_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let st = crate::netease::MATCH_STATE.lock().unwrap().clone();
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title(
        "当前歌曲",
        "自动匹配不对时，从候选中手动指定一首并记住；下次同一曲目直接生效。",
    ));
    let track_label = if st.title.is_empty() {
        "未在播放".to_string()
    } else {
        format!("{} - {}", st.title, st.artist)
    };
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(gpui::div().text_size(px(12.0)).child(track_label))
            .child(action_button("重新搜索", |_, _, _| {
                crate::ui::REFETCH.store(true, Ordering::SeqCst);
            })),
    );

    if !st.candidates.is_empty() {
        col = col.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(TEXT_SUB))
                .child(st.status.clone()),
        );
        let (t, a) = (st.title.clone(), st.artist.clone());
        for cand in &st.candidates {
            let label = format!("{} - {}", cand.name, cand.artist);
            let (t, a) = (t.clone(), a.clone());
            let id = cand.id;
            let cand_label = label.clone();
            col = col.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                    .child(gpui::div().text_size(px(12.0)).child(label))
                    .child(action_button("使用", move |_, _, _| {
                        crate::config::with(false, |c| {
                            let key = crate::config::Config::override_key(&t, &a);
                            c.lyric_overrides.retain(|o| o.key != key);
                            c.lyric_overrides.push(crate::config::LyricOverride {
                                key,
                                song_id: id,
                                label: cand_label.clone(),
                            });
                        });
                        crate::ui::REFETCH.store(true, Ordering::SeqCst);
                    })),
            );
        }
    } else {
        col = col.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(TEXT_SUB))
                .child("切换歌曲或点\"重新搜索\"获取候选列表。"),
        );
    }

    // 已记住清单
    let remembered = crate::config::peek(|c| c.lyric_overrides.clone());
    if !remembered.is_empty() {
        col = col.child(card_title("已记住的匹配", "按「标题 + 歌手」生效，优先于歌曲 ID 与搜索。"));
        for o in remembered {
            let key = o.key.clone();
            col = col.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgba(CARD_BORDER << 8 | 0xFF))
                    .child(gpui::div().text_size(px(12.0)).child(o.label.clone()))
                    .child(action_button("移除", move |_, _, _| {
                        crate::config::with(false, |c| {
                            c.lyric_overrides.retain(|x| x.key != key);
                        });
                        crate::ui::REFETCH.store(true, Ordering::SeqCst);
                    })),
            );
        }
    }

    // 本地歌词目录
    let dir = crate::netease::local_lyrics_dir();
    col = col.child(card_title(
        "本地歌词",
        "目录里的 .lrc 优先于在线来源（文件名含歌名即可识别，「标题 - 歌手.lrc」最精确）。",
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(
                gpui::div()
                    .text_size(px(11.5))
                    .text_color(rgb(TEXT_SUB))
                    .child(dir.display().to_string()),
            )
            .child(action_button("打开文件夹", move |_, _, _| {
                let dir = crate::netease::ensure_local_dir();
                let _ = std::process::Command::new("explorer").arg(dir).spawn();
            })),
    );

    let _ = cx;
    col.into_any_element()
}

/// “高级”页：诊断工具 / 数据维护 / 歌词匹配诊断（对齐原版 advanced 页）。
fn advanced_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    // 卡片：诊断工具
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(card_title(
                "诊断工具",
                "帮助排查播放同步与频谱问题。",
            ))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child("SMTC 时间线监视器"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("打开临时监视窗口；关闭即停止运行。"),
                            ),
                    )
                    .child(action_button("打开监视器", |_, _, cx| {
                        crate::monitor::toggle_window(cx);
                    })),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child("频谱调参"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("滑杆实时调整频谱参数，改动自动保存。"),
                            ),
                    )
                    .child(action_button("打开调参", |_, _, cx| {
                        crate::spectrum::toggle_debug_window(cx);
                    })),
            ),
    );

    // 卡片：数据维护
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(CARD_BORDER << 8 | 0xFF))
            .child(card_title(
                "数据维护",
                "清除缓存不会删除应用设置。",
            ))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child("歌词与封面缓存"))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(TEXT_SUB))
                                    .child("清除后首次匹配会略慢。"),
                            ),
                    )
                    .child(action_button("清除缓存", |_, _, _| {
                        crate::netease::clear_cache();
                    })),
            ),
    );

    // 卡片：歌词匹配诊断
    let diag = crate::netease::MATCH_DIAG.lock().unwrap().clone();
    let mut diag_card = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(CARD_BORDER << 8 | 0xFF))
        .child(card_title(
            "歌词匹配",
            "为当前 SMTC 曲目查找歌词候选并对比匹配链路。",
        ))
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_SUB))
                        .child("尚未运行——点击\"查找歌词\"查看匹配明细。"),
                )
                .child(action_button("查找歌词", |_, _, _| {
                    crate::ui::REQUEST_DIAG.store(true, std::sync::atomic::Ordering::SeqCst);
                })),
        );
    if let Some(d) = &diag {
        diag_card = diag_card
            .child(row_kv("当前曲目", &d.track))
            .child(row_kv("搜索变体", &d.queries.join(" → ")))
            .child(row_kv(
                "匹配结果",
                &if d.candidates.is_empty() {
                    "无".into()
                } else {
                    d.candidates
                        .iter()
                        .map(|c| format!("#{} {} - {}", c.id, c.name, c.artist))
                        .collect::<Vec<_>>()
                        .join("；")
                },
            ))
            .child(row_kv("最终结果", &d.source))
            .child(row_kv("歌词类型", &d.lyric_type));
    }
    col = col.child(diag_card);

    let _ = cx;
    col.into_any_element()
}

/// 键值行（高级页诊断明细）。
fn row_kv(label: &str, value: &str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            gpui::div()
                .w(px(64.0))
                .flex_none()
                .text_size(px(11.0))
                .text_color(rgb(TEXT_SUB))
                .child(label.to_string()),
        )
        .child(
            gpui::div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .text_color(rgb(TEXT_MAIN))
                .child(value.to_string()),
        )
        .into_any_element()
}
