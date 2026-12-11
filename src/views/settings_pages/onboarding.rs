//! 开始使用 / 关于 页面（agent/onboarding）。
//!
//! 两页对齐原版深色主题的设置窗口：左侧播放器选择 + 右侧说明卡片的引导页，
//! 以及版本信息 + 更新状态 + 开源技术的关于页。播放器选中状态只用于切换说明文案，
//! 不写入 config，不改变实际的播放源设置。

use gpui_kit::StatefulInteractiveElement;
use gpui_kit::component::{button::{Button, ButtonVariants}, Disableable};
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit as gpui;
use gpui::prelude::FluentBuilder;
use gpui_kit::{
    px, rgb, rgba, Context, IntoElement, InteractiveElement, ParentElement, SharedString, Styled,
};

use crate::settings::{colors, LayoutWidth, SettingsInput, SettingsWindow};

/// 引导页当前选中的播放器（仅影响说明文案，不写入配置）。
static SELECTED_PLAYER: AtomicUsize = AtomicUsize::new(0);

/// (名称, 播放器 key, 是否需要插件)；图标由 `crate::icons::player_icon_asset` 提供。
const PLAYERS: [(&str, &str, bool); 9] = [
    ("网易云音乐", "netease", true),
    ("QQ音乐", "qqmusic", false),
    ("酷狗音乐", "kugou", false),
    ("Spotify", "spotify", false),
    ("Apple Music", "applemusic", false),
    ("汽水音乐", "sodamusic", false),
    ("foobar2000", "foobar2000", true),
    ("浏览器", "browser", false),
    ("其他播放器", "other", false),
];

fn setup_guide(key: &str) -> Option<&'static str> {
    match key {
        "netease" => Some("https://github.com/apoint123/inflink-rs"),
        "foobar2000" => Some("https://github.com/ungive/foo_mediacontrol"),
        "kugou" => Some("https://github.com/MoeKoeMusic/MoeKoeMusic"),
        _ => None,
    }
}

const ACCENT: u32 = 0x2B7BD3;
const GREEN: u32 = 0x4ADE80;
const AMBER: u32 = 0xFBBF24;

/// 幽灵按钮（次要操作）：描边 + 悬停高亮 + 真实点击动作。
fn ghost_button(
    label: &'static str, cx: &mut Context<SettingsWindow>,
    action: impl Fn(&mut SettingsWindow, &mut Context<SettingsWindow>) + 'static,
) -> gpui::AnyElement {
    Button::new(SharedString::new(format!("ghost_button-{label}"))).label(crate::i18n::text(label)).ghost()
        .disabled(matches!(label, "检查中…" | "下载中…" | "安装中…" | "重启中…" | "处理中…"))
        .on_click(cx.listener(move |state, _, _, cx| action(state, cx))).into_any_element()
}

/// 主操作按钮（蓝色实心）+ 真实点击动作。
fn primary_button(
    label: &'static str, cx: &mut Context<SettingsWindow>,
    action: impl Fn(&mut SettingsWindow, &mut Context<SettingsWindow>) + 'static,
) -> gpui::AnyElement {
    Button::new(SharedString::new(format!("primary_button-{label}"))).label(crate::i18n::text(label)).primary()
        .disabled(matches!(label, "检查中…" | "下载中…" | "安装中…" | "重启中…" | "处理中…"))
        .on_click(cx.listener(move |state, _, _, cx| action(state, cx))).into_any_element()
}

/// 「检查更新」按钮的样式与可用性输入。
#[derive(Clone, Copy, Debug)]
struct CheckUpdateButtonInput {
    primary: bool,
    enabled: bool,
}

/// 始终保留的「检查更新」按钮：有下载操作时用描边样式，单独出现时用主按钮样式。
fn check_update_button(
    input: CheckUpdateButtonInput,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    let button = Button::new("about-check-update")
        .label(crate::i18n::text("检查更新"))
        .disabled(!input.enabled);
    let button = if input.primary { button.primary() } else { button.outline() };
    button
        .on_click(cx.listener(|_, _, _, cx| {
            crate::updater::trigger_check_async();
            cx.notify();
        }))
        .into_any_element()
}

/// 圆形播放器图标：内嵌原版 PlayerIcons 资源，而不是文字首字母。
fn player_icon(key: &str, size: f32) -> gpui::AnyElement {
    gpui::img(crate::icons::player_icon_asset(key))
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .into_any_element()
}

/// 分隔线。
fn divider() -> gpui::AnyElement {
    gpui::div()
        .h(px(1.0))
        .bg(rgba(colors().card_border << 8 | 0x80))
        .into_any_element()
}

/// 开始使用：选择播放器 → 查看该播放器的配置说明。
pub(crate) fn getting_started_page(this: &SettingsWindow, width: LayoutWidth, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let c = colors();
    let app: &gpui::App = cx;
    let query = this.input_value(SettingsInput::OnboardingSearch, app).to_string().to_lowercase();
    let selected = SELECTED_PLAYER.load(Ordering::SeqCst).min(PLAYERS.len() - 1);
    let (name, key, needs_plugin) = PLAYERS[selected];

    // ===== 左侧：播放器列表 =====
    let mut selector = gpui::div()
        .flex()
        .flex_col()
        .flex_none()
        .when(!width.is_narrow(), |d| d.w(px(228.0)).border_r_1().border_color(rgba(c.card_border << 8 | 0xFF)))
        .when(width.is_narrow(), |d| d.w_full())
        .px(px(12.0))
        .pt(px(20.0))
        .pb(px(12.0))
        .gap(px(12.0));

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
                    .child(crate::i18n::text("选择播放器")),
            )
            .child(
                gpui::div()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(rgba(c.sidebar_item_active))
                    .text_size(px(11.0))
                    .text_color(rgb(c.text_sub))
                    .child(PLAYERS.len().to_string()),
            ),
    );

    // 搜索框：真实 Input（状态在 SettingsWindow），输入即过滤下方播放器列表。
    selector = selector.child(
        gpui::div()
            .w_full()
            .child(this.input(SettingsInput::OnboardingSearch)),
    );

    let mut list = gpui::div().flex().flex_col().gap_1();
    let mut shown = 0usize;
    for (i, (player_name, player_key, _)) in PLAYERS.iter().enumerate() {
        if !query.is_empty()
            && !player_name.to_lowercase().contains(&query)
            && !player_key.contains(&query)
        {
            continue;
        }
        if i == PLAYERS.len() - 1 && shown > 0 {
            list = list.child(gpui::div().py_1().child(divider()));
        }
        shown += 1;
        let active = i == selected;
        let idx = i;
        list = list.child(
            gpui::div()
                .id(SharedString::new(format!("onboarding-player-{i}")))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .h(px(36.0))
                .px_2()
                .rounded(px(6.0))
                .when(active, |row| row.bg(rgba(c.selected_bg)))
                .when(!active, |row| row.hover(|row| row.bg(rgba(c.sidebar_item_hover))))
                .cursor_pointer()
                .tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( move |_, window, _| {
                    SELECTED_PLAYER.store(idx, Ordering::SeqCst);
                    window.refresh();
                })
                .on_key_down(move |ev: &gpui::KeyDownEvent, window, _| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        SELECTED_PLAYER.store(idx, Ordering::SeqCst);
                        window.refresh();
                    }
                })
                .child(player_icon(player_key, 22.0))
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
    if shown == 0 {
        list = list.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(crate::i18n::text("没有匹配的播放器，换个关键词试试。")),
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
    let prepare_value = if key == "foobar2000" { "安装 foo_mediacontrol" } else if needs_plugin {
        "安装 inflink-rs"
    } else {
        "无需额外配置"
    };
    let (step1, step2) = if key == "foobar2000" {
        ("下载与 foobar2000 版本匹配的 foo_mediacontrol 插件。", "按官方说明安装后，重启播放器并播放歌曲。")
    } else if needs_plugin {
        (
            "安装 inflink-rs 插件，补全播放进度与歌曲 ID。",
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
        .when(width.is_narrow(), |d| d.w_full().flex_none())
        .when(!width.is_narrow(), |d| d.flex_1())
        .min_w_0()
        .gap_3()
        .px(px(28.0))
        .py(px(24.0));

    detail = detail.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(player_icon(key, 48.0))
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
                                    .text_size(px(11.0))
                                    .text_color(rgb(badge.1))
                                    .child(badge.0),
                            )
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(c.text_sub))
                                    .child(crate::i18n::text("选择播放器后查看对应配置说明")),
                            ),
                    ),
            ),
    );

    // 三个兼容性小卡。
    let mut compat = gpui::div().flex().flex_wrap().gap_2();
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
                .min_w(px(125.0))
                .gap_1()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF))
                .bg(rgb(c.bg))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text(label)),
                )
                .child(
                    gpui::div()
                        .text_size(px(12.0))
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
            .text_size(px(13.0))
            .text_color(rgb(c.text_main))
            .child(crate::i18n::text("配置步骤")),
    );
    let mut steps = gpui::div().flex().flex_col().gap_2();
    for (num, text) in [("1", step1), ("2", step2)] {
        steps = steps.child(
            gpui::div()
                .flex()
                .flex_row()
                .flex_wrap()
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
                        .flex_1().min_w_0()
                        .text_size(px(11.0))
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
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(primary_button(if setup_guide(key).is_some() { "查看安装说明" } else { "显示歌词" }, cx, move |_, cx| {
                if let Some(url) = setup_guide(key) { cx.open_url(url); }
                else { crate::config::with(true, |c| c.lyrics_visible = true); cx.notify(); }
            }))
            .child(Button::new("skip-setup-guide").ghost().label(crate::i18n::text("跳过引导"))
                .on_click(cx.listener(|this, _, window, cx| this.navigate(1, window, cx)))),
    );
    detail = detail.child(
        gpui::div()
            .text_size(px(11.0))
            .text_color(rgb(c.text_sub))
            .child(crate::i18n::text("选择仅用于查看说明，不改变播放器设置。")),
    );

    gpui::div()
        .flex()
        .when(width.is_narrow(), |d| d.flex_col())
        .when(!width.is_narrow(), |d| d.flex_row())
        .items_stretch()
        .w_full()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .shadow_sm()
        .overflow_hidden()
        .child(selector)
        .child(detail)
        .into_any_element()
}

/// 关于：当前项目（TaskbarLyrics RS）的版本、目标与技术信息。
pub(crate) fn about_page(width: LayoutWidth, window: &mut gpui::Window, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let c = colors();
    let mut col = gpui::div().flex().flex_col().w_full().gap(px(16.0));

    // ===== 产品卡片：58px TL 标记 + 19px 标题 + 版本徽章 + 更新条 =====
    let mut hero = gpui::div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .shadow_sm()
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.0))
                .p(px(20.0))
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(58.0))
                        .h(px(58.0))
                        .rounded(px(14.0))
                        .border_1()
                        .border_color(rgba(c.card_border << 8 | 0x99))
                        .bg(rgba(c.selected_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("TL"),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(200.0))
                        .gap(px(4.0))
                        .child(
                            gpui::div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    gpui::div()
                                        .text_size(px(19.0))
                                        .line_height(px(24.0))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child("TaskbarLyrics"),
                                )
                                .child(
                                    gpui::div()
                                        .h(px(22.0))
                                        .px(px(8.0))
                                        .rounded_full()
                                        .bg(rgba(c.sidebar_item_hover))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(c.text_sub))
                                        .child(format!("Version {}", crate::settings::display_version())),
                                ),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(12.0))
                                .line_height(px(19.0))
                                .text_color(rgb(c.text_sub))
                                .child(crate::i18n::text(
                                    "利用任务栏闲置区域显示歌词的轻量、现代桌面歌词工具。",
                                )),
                        ),
                )
                .child(
                    Button::new("about-github")
                        .label(format!("{}  ↗", crate::i18n::text("GitHub 仓库")))
                        .outline()
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.open_url("https://github.com/Skit1z/TaskbarLyrics-RS");
                        })),
                ),
        );

    let update_state = crate::updater::latest_ui_state();
    let (status_dot, status_text, release_url, is_busy, can_install, download_ratio, is_retry) =
        match &update_state {
            crate::updater::UpdateUiState::Idle => (
                GREEN,
                "更新器已就绪（点击右侧检查更新）".to_string(),
                "https://github.com/Skit1z/TaskbarLyrics-RS/releases".to_string(),
                false,
                false,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Checking => (
                c.toggle_on,
                "正在检查 GitHub Releases 最新版本…".to_string(),
                "https://github.com/Skit1z/TaskbarLyrics-RS/releases".to_string(),
                true,
                false,
                None,
                false,
            ),
            crate::updater::UpdateUiState::UpToDate(ver) => (
                GREEN,
                format!("当前已是最新版本（v{ver}）"),
                "https://github.com/Skit1z/TaskbarLyrics-RS/releases".to_string(),
                false,
                false,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Available(info) => (
                c.toggle_on,
                format!("发现新版本 {}（当前 v{}）", info.tag, info.current_version),
                info.release_url.clone(),
                false,
                true,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Downloading { info, downloaded, total } => {
                let ratio = if *total > 0 {
                    Some((*downloaded as f32 / *total as f32).clamp(0.0, 1.0))
                } else {
                    None
                };
                (
                    c.toggle_on,
                    crate::updater::format_download_progress(&info.tag, *downloaded, *total),
                    info.release_url.clone(),
                    true,
                    false,
                    ratio,
                    false,
                )
            }
            crate::updater::UpdateUiState::Ready { info, .. } => (
                GREEN,
                format!("{} 已下载并校验，可稍后重启并更新", info.tag),
                info.release_url.clone(),
                false,
                true,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Installing { info } => (
                c.toggle_on,
                format!("正在校验并安装 {}，请稍候…", info.tag),
                info.release_url.clone(),
                true,
                false,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Restarting { tag } => (
                GREEN,
                format!("{tag} 已就绪，正在自动打开新版本…"),
                "https://github.com/Skit1z/TaskbarLyrics-RS/releases".to_string(),
                true,
                false,
                None,
                false,
            ),
            crate::updater::UpdateUiState::Error { message, available } => (
                0xD97706,
                format!("检查或更新失败：{message}"),
                available
                    .as_ref()
                    .map(|i| i.release_url.clone())
                    .unwrap_or_else(|| "https://github.com/Skit1z/TaskbarLyrics-RS/releases".to_string()),
                false,
                available.is_some(),
                None,
                available.is_some(),
            ),
        };
    let changelog_url = release_url;
    let ignored = matches!(
        &update_state,
        crate::updater::UpdateUiState::Available(info)
            if crate::updater::is_version_ignored(&info.version)
    );
    let status_dot = if ignored { c.text_sub } else { status_dot };
    let status_text = if ignored {
        match &update_state {
            crate::updater::UpdateUiState::Available(info) => format!(
                "{} 的版本提醒已关闭（当前 v{}），仍可检查后续版本",
                info.tag, info.current_version
            ),
            _ => status_text,
        }
    } else {
        status_text
    };
    let mut update_row = gpui::div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(
            gpui::div()
                .flex_none()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .bg(rgb(status_dot)),
        )
        .child(
            gpui::div()
                .flex_1()
                .min_w(px(180.0))
                .text_size(px(13.0))
                .line_height(px(18.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(c.text_main))
                .child(status_text),
        )
        .child(
            Button::new("about-changelog")
                .label(crate::i18n::text("查看更新日志"))
                .outline()
                .on_click(cx.listener(move |_, _, window, cx| {
                    super::changelog::open(window, cx, changelog_url.clone(), c);
                })),
        );
    let ready = matches!(update_state, crate::updater::UpdateUiState::Ready { .. });
    let checking = matches!(update_state, crate::updater::UpdateUiState::Checking);
    let download_label = if ready { "重启并更新" } else if is_retry { "重试下载" } else { "下载更新" };

    if can_install && !ignored {
        // 只在未关闭提醒时提供「关闭此版本提醒」；关闭后不再出现恢复按钮。
        if let crate::updater::UpdateUiState::Available(info) = &update_state {
            let ver = info.version.clone();
            update_row = update_row.child(ghost_button(
                "关闭此版本提醒",
                cx,
                move |_, cx| {
                    crate::updater::ignore_version(&ver);
                    cx.notify();
                },
            ));
        }
        update_row = update_row.child(primary_button(download_label, cx, |_, cx| {
            crate::updater::trigger_update_async();
            cx.notify();
        }));
        // 下载按钮从「检查更新」左侧引出，检查按钮始终保留在最右侧。
        update_row = update_row.child(check_update_button(CheckUpdateButtonInput { primary: false, enabled: !ready }, cx));
    } else if is_busy {
        let busy_label = match &update_state {
            crate::updater::UpdateUiState::Checking => "检查中…",
            crate::updater::UpdateUiState::Downloading { .. } => "下载中…",
            crate::updater::UpdateUiState::Installing { .. } => "安装中…",
            crate::updater::UpdateUiState::Restarting { .. } => "重启中…",
            _ => "处理中…",
        };
        update_row = update_row.child(primary_button(busy_label, cx, |_, _| {}));
        if !checking {
            update_row = update_row.child(check_update_button(CheckUpdateButtonInput { primary: false, enabled: false }, cx));
        }
    } else {
        // 没有可下载版本时，检查按钮保持主按钮样式；已关闭提醒的版本也走这里。
        update_row = update_row.child(check_update_button(CheckUpdateButtonInput { primary: true, enabled: true }, cx));
    }

    let mut update_section = gpui::div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .px(px(20.0))
        .py(px(14.0))
        .border_t_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .bg(rgba(c.bg << 8 | 0xFF))
        .child(update_row);
    if let Some(ratio) = download_ratio {
        update_section = update_section.child(
            gpui::div()
                .w_full()
                .h(px(6.0))
                .rounded_full()
                .overflow_hidden()
                .bg(rgba(c.card_border << 8 | 0x80))
                .child(
                    gpui::div()
                        .h_full()
                        .w(gpui::relative(ratio))
                        .rounded_full()
                        .bg(rgb(c.toggle_on)),
                ),
        );
    }
    use crate::config::{Config, UpdateDownloadSource};
    let source = crate::config::peek(Config::download_source);
    update_section = update_section.child(
        gpui::div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .pt_1()
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(c.text_sub))
                    .child(crate::i18n::text("下载加速")),
            )
            .child(super::choice(
                "下载加速",
                [
                    ("无（GitHub 直连）", UpdateDownloadSource::Direct),
                    ("gh-proxy.org", UpdateDownloadSource::GhProxy),
                    ("GHFast (ghfast.top)", UpdateDownloadSource::GhFast),
                ],
                Some(&source),
                180.0,
                window,
                cx,
                |source, _| {
                    crate::config::with(false, |cfg| {
                        cfg.update_download_source = Some(source);
                        cfg.update_use_gh_proxy = source == UpdateDownloadSource::GhProxy;
                    })
                },
            )),
    );
    hero = hero.child(update_section);
    col = col.child(hero);

    // ===== 开源与技术：2×2 信息网格 =====
    let cell = |label: &'static str, value: String| {
        gpui::div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .flex_1()
            .min_w(px(180.0))
            .px(px(20.0))
            .py(px(14.0))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(rgb(c.text_sub))
                    .child(crate::i18n::text(label)),
            )
            .child(
                gpui::div()
                    .text_size(px(13.0))
                    .line_height(px(18.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(c.text_main))
                    .child(value),
            )
    };
    let meta = gpui::div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .bg(rgb(c.card_bg))
        .shadow_sm()
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(18.0))
                .pt(px(15.0))
                .pb(px(13.0))
                .border_b_1()
                .border_color(rgba(c.card_border << 8 | 0x80))
                .child(
                    gpui::div()
                        .text_size(px(14.0))
                        .line_height(px(18.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(crate::i18n::t("UI_OpenSourceTechnology")),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text("项目源代码、许可证和主要技术信息。")),
                ),
        )
        .child(
            gpui::div()
                .flex()
                .when(width.is_narrow(), |d| d.flex_col())
                .when(!width.is_narrow(), |d| d.flex_row())
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .border_r_1()
                        .border_color(rgba(c.card_border << 8 | 0x80))
                        .child(cell("开源许可证", "MIT License".to_string()))
                        .child(
                            cell("源代码", "github.com/Skit1z/TaskbarLyrics-RS".to_string())
                                .border_t_1()
                                .border_color(rgba(c.card_border << 8 | 0x80)),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(cell("界面技术", "Rust + GPUI".to_string()))
                        .child(
                            cell("主要依赖", "gpui-kit / windows-rs / reqwest / tokio".to_string())
                                .border_t_1()
                                .border_color(rgba(c.card_border << 8 | 0x80)),
                        ),
                ),
        );
    col = col.child(meta);

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installation_buttons_use_the_original_player_guides() {
        assert_eq!(setup_guide("netease"), Some("https://github.com/apoint123/inflink-rs"));
        assert_eq!(setup_guide("foobar2000"), Some("https://github.com/ungive/foo_mediacontrol"));
        assert_eq!(setup_guide("spotify"), None);
    }
}
