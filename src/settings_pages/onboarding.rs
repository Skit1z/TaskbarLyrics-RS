//! 开始使用 / 关于 页面（agent/onboarding）。
//!
//! 两页对齐原版深色主题的设置窗口：左侧播放器选择 + 右侧说明卡片的引导页，
//! 以及版本信息 + 更新状态 + 开源技术的关于页。播放器选中状态只用于切换说明文案，
//! 不写入 config，不改变实际的播放源设置。

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit as gpui;
use gpui::prelude::FluentBuilder;
use gpui_kit::{
    px, rgb, rgba, IntoElement, InteractiveElement, ParentElement, SharedString, Styled,
};

use crate::settings::{action_button, card_title, colors};

/// 引导页当前选中的播放器（仅影响说明文案，不写入配置）。
static SELECTED_PLAYER: AtomicUsize = AtomicUsize::new(0);

/// (名称, 图标缩写, 图标底色, 是否需要插件)
const PLAYERS: [(&str, &str, u32, bool); 9] = [
    ("网易云音乐", "网", 0xE60026, true),
    ("QQ音乐", "Q", 0x31C27C, false),
    ("酷狗音乐", "酷", 0x2F8EF0, false),
    ("Spotify", "S", 0x1DB954, false),
    ("Apple Music", "A", 0xFA243C, false),
    ("汽水音乐", "汽", 0x00B8D4, true),
    ("foobar2000", "f", 0xF08000, true),
    ("浏览器", "浏", 0x8B5CF6, false),
    ("其他播放器", "其", 0x71717A, true),
];

const ACCENT: u32 = 0x2B7BD3;
const GREEN: u32 = 0x4ADE80;
const AMBER: u32 = 0xFBBF24;

/// 幽灵按钮（次要操作）：描边 + 悬停高亮，点击只写日志，不 panic。
fn ghost_button(label: &'static str, action: &'static str) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .px_3()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .bg(rgb(colors().card_bg))
        .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
        .text_size(px(11.5))
        .text_color(rgb(colors().text_main))
        .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
            crate::log_info!("{action}");
        })
        .child(label)
        .into_any_element()
}

/// 圆形播放器图标。
fn player_icon(short: &'static str, color: u32, size: f32, font: f32) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .bg(rgb(color))
        .text_color(rgb(0xFFFFFF))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font))
        .child(short)
        .into_any_element()
}

/// 分隔线。
fn divider() -> gpui::AnyElement {
    gpui::div()
        .h(px(1.0))
        .bg(rgba(colors().card_border << 8 | 0xFF))
        .into_any_element()
}

/// 开始使用：选择播放器 → 查看该播放器的配置说明。
pub(crate) fn getting_started_page() -> gpui::AnyElement {
    let c = colors();
    let selected = SELECTED_PLAYER.load(Ordering::SeqCst).min(PLAYERS.len() - 1);
    let (name, short, icon_color, needs_plugin) = PLAYERS[selected];

    // ===== 左侧：播放器列表 =====
    let mut selector = gpui::div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(300.0))
        .gap_3();

    selector = selector.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                gpui::div()
                    .text_size(px(14.0))
                    .text_color(rgb(c.text_main))
                    .child("选择播放器"),
            )
            .child(
                gpui::div()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(rgba(c.sidebar_item_active))
                    .text_size(px(10.5))
                    .text_color(rgb(c.text_sub))
                    .child(PLAYERS.len().to_string()),
            ),
    );

    // 搜索框：无 cx 的函数签名下用静态样式还原输入框外观（占位文案可见）。
    selector = selector.child(
        gpui::div()
            .h(px(32.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .rounded(px(6.0))
            .border_1()
            .border_color(rgba(c.card_border << 8 | 0xFF))
            .bg(rgb(c.bg))
            .child(
                gpui::div()
                    .text_size(px(14.0))
                    .text_color(rgb(c.text_sub))
                    .child("⌕"),
            )
            .child(
                gpui::div()
                    .text_size(px(11.5))
                    .text_color(rgb(c.text_sub))
                    .child("搜索播放器…"),
            ),
    );

    let mut list = gpui::div().flex().flex_col().gap_1();
    for (i, (player_name, player_short, player_color, _)) in PLAYERS.iter().enumerate() {
        if i == PLAYERS.len() - 1 {
            list = list.child(gpui::div().py_1().child(divider()));
        }
        let active = i == selected;
        let idx = i;
        list = list.child(
            gpui::div()
                .id(SharedString::new(format!("onboarding-player-{i}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(36.0))
                .px_2()
                .rounded(px(6.0))
                .when(active, |row| row.bg(rgba(c.selected_bg)))
                .hover(|row| row.bg(rgba(c.sidebar_item_hover)))
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                    SELECTED_PLAYER.store(idx, Ordering::SeqCst);
                    window.refresh();
                })
                .child(player_icon(player_short, *player_color, 22.0, 10.0))
                .child(
                    gpui::div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.0))
                        .text_color(rgb(c.text_main))
                        .child(*player_name),
                )
                .when(active, |row| {
                    row.child(
                        gpui::div()
                            .flex_none()
                            .text_size(px(13.0))
                            .text_color(rgb(ACCENT))
                            .child("✓"),
                    )
                }),
        );
    }
    selector = selector.child(list);

    // ===== 右侧：播放器详情 =====
    let badge = if needs_plugin {
        ("需配置插件", AMBER)
    } else {
        ("推荐配置", ACCENT)
    };
    let sync_value = if needs_plugin {
        "支持 · 需配置插件"
    } else {
        "支持"
    };
    let prepare_value = if needs_plugin {
        "安装 inlink-rs"
    } else {
        "无需额外配置"
    };
    let (step1, step2) = if needs_plugin {
        (
            "安装 inlink-rs 插件，补全播放进度与歌曲 ID。",
            "播放任意歌曲，确认任务栏歌词正常显示。",
        )
    } else {
        (
            "打开播放器并播放任意歌曲。",
            "在“播放源”页确认该播放器已启用。",
        )
    };

    let mut detail = gpui::div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_3()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg));

    detail = detail.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(player_icon(short, icon_color, 48.0, 18.0))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        gpui::div()
                            .text_size(px(15.0))
                            .text_color(rgb(c.text_main))
                            .child(name),
                    )
                    .child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                gpui::div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgba((badge.1 << 8) | 0x30))
                                    .text_size(px(10.5))
                                    .text_color(rgb(badge.1))
                                    .child(badge.0),
                            )
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(c.text_sub))
                                    .child("选择播放器后查看对应配置说明"),
                            ),
                    ),
            ),
    );

    // 三个兼容性小卡。
    let mut compat = gpui::div().flex().flex_row().gap_2();
    for (label, value, value_color) in [
        ("歌曲识别", "支持", GREEN),
        ("歌词同步", sync_value, if needs_plugin { AMBER } else { GREEN }),
        ("使用准备", prepare_value, c.text_main),
    ] {
        compat = compat.child(
            gpui::div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF))
                .bg(rgb(c.bg))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(label),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.5))
                        .text_color(rgb(value_color))
                        .child(value),
                ),
        );
    }
    detail = detail.child(compat);
    detail = detail.child(divider());

    // 配置步骤。
    detail = detail.child(
        gpui::div()
            .text_size(px(12.5))
            .text_color(rgb(c.text_main))
            .child("配置步骤"),
    );
    let mut steps = gpui::div().flex().flex_col().gap_2();
    for (num, text) in [("1", step1), ("2", step2)] {
        steps = steps.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(22.0))
                        .h(px(22.0))
                        .rounded_full()
                        .bg(rgba(ACCENT << 8 | 0xFF))
                        .text_color(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .child(num),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.5))
                        .text_color(rgb(c.text_sub))
                        .child(text),
                ),
        );
    }
    detail = detail.child(steps);

    // 底部操作与小字说明。
    detail = detail.child(divider());
    detail = detail.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(action_button("查看安装说明", |_, _, _| {
                crate::log_info!("开始使用：查看安装说明");
            }))
            .child(ghost_button("跳过引导", "开始使用：跳过引导")),
    );
    detail = detail.child(
        gpui::div()
            .text_size(px(10.5))
            .text_color(rgb(c.text_sub))
            .child("选择仅用于查看说明，不改变播放器设置。"),
    );

    gpui::div()
        .flex()
        .flex_row()
        .items_start()
        .gap_4()
        .mt_4()
        .child(selector)
        .child(detail)
        .into_any_element()
}

/// 关于：版本信息、更新状态与开源技术信息。
pub(crate) fn about_page() -> gpui::AnyElement {
    let c = colors();
    let mut col = gpui::div().flex().flex_col().gap_3().mt_4();

    // 版本卡片。
    let hero = gpui::div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(48.0))
                        .h(px(48.0))
                        .rounded(px(10.0))
                        .bg(rgb(0x2B2B2B))
                        .text_color(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.0))
                        .child("TL"),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            gpui::div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    gpui::div()
                                        .text_size(px(15.0))
                                        .text_color(rgb(c.text_main))
                                        .child("TaskbarLyrics"),
                                )
                                .child(
                                    gpui::div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgba(c.sidebar_item_active))
                                        .text_size(px(10.5))
                                        .text_color(rgb(c.text_sub))
                                        .child("Version 1.7.6"),
                                ),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(11.5))
                                .text_color(rgb(c.text_sub))
                                .child("一款将歌词显示在任务栏空白区域的开源工具。"),
                        ),
                )
                .child(gpui::div().flex_1())
                .child(ghost_button("GitHub 仓库", "关于：打开 GitHub 仓库")),
        )
        .child(divider())
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF))
                .bg(rgb(c.bg))
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded_full()
                        .bg(rgb(GREEN)),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .text_color(rgb(GREEN))
                        .child("当前已是最新版本"),
                )
                .child(gpui::div().flex_1())
                .child(ghost_button("查看更新日志", "关于：查看更新日志"))
                .child(action_button("检查更新", |_, _, _| {
                    crate::log_info!("关于：请求检查更新");
                })),
        );
    col = col.child(hero);

    // 开源与技术：两列信息。
    let mut meta = gpui::div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg));
    meta = meta.child(card_title(
        "开源与技术",
        "许可证、源码地址与本项目实际使用的技术栈。",
    ));

    let mut left = gpui::div().flex().flex_col().flex_1().gap_3();
    for (label, value) in [("开源许可证", "MIT License"), ("界面技术", "GPUI 原生渲染")] {
        left = left.child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(label),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .text_color(rgb(c.text_main))
                        .child(value),
                ),
        );
    }
    let mut right = gpui::div().flex().flex_col().flex_1().gap_3();
    for (label, value) in [("源代码", "GitHub"), ("主要依赖", "gpui-kit / reqwest / tokio")] {
        right = right.child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(label),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .text_color(rgb(c.text_main))
                        .child(value),
                ),
        );
    }
    meta = meta.child(gpui::div().flex().flex_row().gap_4().child(left).child(right));
    col = col.child(meta);

    col.into_any_element()
}
