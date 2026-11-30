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
                .min(50.0)
                .max(200.0)
                .step(1.0)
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

    // 卡片：尺寸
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
                                    .child("横向调整宽度。"),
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
                                        "字号 {} px · 封面 {} px",
                                        (14.0 * scale_val as f32 / 100.0) as i32,
                                        (36.0 * scale_val as f32 / 100.0) as i32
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
                    ),
            ),
    );

    // 卡片：位置（占位）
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
                    .child("任务栏模式下歌词保留在任务栏，播放面板在附近独立出现。对齐微调将随 M5 一并提供。"),
            ),
    );

    col.into_any_element()
}
