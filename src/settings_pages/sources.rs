//! 播放源 / 播放器兼容 页面（agent/sources）。
//!
//! 布局对齐原版深色主题设置窗口：播放器网格（含顺序调整与详情抽屉）+ 本地歌词卡片。
//! 配置字段只有 `source_order` / `local_lyrics_dir` / `search_fallback` / `lyric_overrides`
//! 可用，因此：
//! - 播放器启停与顺序共用 `source_order`（空列表 = 原版内置 8 个来源，浏览器默认关闭）；
//! - 本地歌词目录与搜索兜底直接落盘；
//! - 每个播放器的识别开关 / 同步偏移 / 在线歌词源信任顺序为本次会话的界面状态。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    px, rgb, rgba, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, Styled, Window,
};
use gpui_kit as gpui;

use crate::settings::{card_title, colors, reorder, toggle_row, SettingsWindow};

// ===== 会话内 UI 状态（SettingsWindow 结构体由其它 agent 所有，不能加字段） =====

#[derive(Clone, Debug, PartialEq, Eq)]
enum Drawer {
    Closed,
    Detail(String),
    Add,
}

static DRAWER: Mutex<Drawer> = Mutex::new(Drawer::Closed);
static LOCAL_FIRST: AtomicBool = AtomicBool::new(true);
static ADD_RECOGNITION: AtomicBool = AtomicBool::new(true);

static TRUST: OnceLock<Mutex<Vec<(String, bool)>>> = OnceLock::new();
static OFFSETS: OnceLock<Mutex<BTreeMap<String, i64>>> = OnceLock::new();
static INPUTS: OnceLock<Mutex<Option<Inputs>>> = OnceLock::new();

#[derive(Clone)]
struct Inputs {
    dir: Entity<InputState>,
    name: Entity<InputState>,
    offset: Entity<InputState>,
}

fn trust_slot() -> &'static Mutex<Vec<(String, bool)>> {
    TRUST.get_or_init(|| {
        Mutex::new(vec![
            ("InfLink 精确歌词".to_string(), true),
            ("QQ 音乐在线歌词".to_string(), true),
            ("本地歌词文件".to_string(), true),
            ("标题搜索兜底".to_string(), true),
        ])
    })
}

fn offsets_slot() -> &'static Mutex<BTreeMap<String, i64>> {
    OFFSETS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn inputs_slot() -> &'static Mutex<Option<Inputs>> {
    INPUTS.get_or_init(|| Mutex::new(None))
}

fn offset_for(key: &str) -> i64 {
    *offsets_slot().lock().unwrap().get(key).unwrap_or(&0)
}

fn set_offset_for(key: &str, value: i64) {
    offsets_slot().lock().unwrap().insert(key.to_string(), value.clamp(-5000, 5000));
}

fn set_drawer(drawer: Drawer, cx: &mut Context<SettingsWindow>) {
    *DRAWER.lock().unwrap() = drawer;
    cx.notify();
}

/// 首次点击文本框时才创建 InputState（需要 Window；设置页渲染入口没有 Window 参数）。
fn ensure_inputs(window: &mut Window, cx: &mut Context<SettingsWindow>) {
    if inputs_slot().lock().unwrap().is_some() {
        return;
    }
    let initial_dir = crate::netease::local_lyrics_dir().display().to_string();
    let dir = cx.new(|cx| InputState::new(&mut *window, cx).placeholder("例如 D:\\Music\\Lyrics"));
    dir.update(cx, |state, cx| state.set_value(initial_dir, window, cx));
    cx.subscribe(&dir, |_, input: Entity<InputState>, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
            let app: &App = cx;
            let value = input.read(app).value().to_string();
            crate::config::with(false, |c| {
                c.local_lyrics_dir = if value.trim().is_empty() { None } else { Some(value) }
            });
        }
    })
    .detach();

    let name = cx.new(|cx| InputState::new(&mut *window, cx).placeholder("输入播放器显示名称"));
    cx.subscribe(&name, |_, _, _: &InputEvent, _| {}).detach();

    let offset = cx.new(|cx| InputState::new(&mut *window, cx).placeholder("0"));
    cx.subscribe(&offset, |_, input: Entity<InputState>, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
            let app: &App = cx;
            let text = input.read(app).value().to_string();
            if let Ok(value) = text.trim().parse::<i64>() {
                let key = match DRAWER.lock().unwrap().clone() {
                    Drawer::Detail(key) => key,
                    _ => "default".to_string(),
                };
                set_offset_for(&key, value);
            }
        }
    })
    .detach();

    *inputs_slot().lock().unwrap() = Some(Inputs { dir, name, offset });
}

// ===== 播放器内置资料与启停（共用 config.source_order） =====

/// (展示名, 图标底色, 图标文字, 兼容性说明, 是否默认启用)
fn player_meta(key: &str) -> (&'static str, u32, &'static str, &'static str, bool) {
    match key.to_ascii_lowercase().as_str() {
        "qqmusic" => ("QQ 音乐", 0x12B7F5, "Q", "SMTC 信息完整，在线歌词稳定", true),
        "netease" => ("网易云音乐", 0xE60012, "网", "需 InfLink-rs 插件补全进度与歌曲 ID", true),
        "kugou" => ("酷狗音乐", 0x2F9BFF, "酷", "部分版本进度不可靠", true),
        "spotify" => ("Spotify", 0x1DB954, "S", "标题/歌手可用，歌词走在线匹配", true),
        "applemusic" => ("Apple Music", 0xFA2D48, "A", "SMTC 提供完整曲目信息", true),
        "sodamusic" => ("汽水音乐", 0x8B5CF6, "汽", "SMTC 会话视版本而定", true),
        "foobar2000" => ("foobar2000", 0x3B82F6, "F", "需插件暴露 SMTC 会话", true),
        "browser" => ("浏览器标签页", 0x6B7280, "B", "标签页作为媒体会话时可用", false),
        _ => ("自定义播放器", 0x3F3F46, "?", "自定义来源", true),
    }
}

fn enabled_players() -> Vec<(String, bool)> {
    let order = crate::config::peek(|c| c.source_order.clone());
    smtc_sources()
        .into_iter()
        .map(|key| {
            let on = if order.is_empty() {
                player_meta(&key).4
            } else {
                order.iter().any(|k| k.eq_ignore_ascii_case(&key))
            };
            (key, on)
        })
        .collect()
}

fn smtc_sources() -> Vec<String> {
    crate::smtc::BUILT_IN_SOURCES.iter().map(|k| k.to_string()).collect()
}

fn materialize_order() -> Vec<String> {
    let mut order = crate::config::peek(|c| c.source_order.clone());
    if order.is_empty() {
        order = smtc_sources()
            .into_iter()
            .filter(|k| player_meta(k).4)
            .collect();
    }
    order
}

fn toggle_player(key: &str) {
    let mut order = materialize_order();
    let was_on = order.iter().any(|k| k.eq_ignore_ascii_case(key));
    if was_on {
        order.retain(|k| !k.eq_ignore_ascii_case(key));
    } else if !order.iter().any(|k| k.eq_ignore_ascii_case(key)) {
        order.push(key.to_string());
    }
    crate::config::with(false, |c| c.source_order = order);
    eprintln!("[sources] 播放器 {key} 设为 {}", if was_on { "未启用" } else { "已启用" });
}

fn move_player(key: &str, delta: i32) {
    crate::config::with(false, |c| {
        if c.source_order.is_empty() {
            c.source_order = smtc_sources()
                .into_iter()
                .filter(|k| player_meta(k).4)
                .collect();
        }
        reorder(&mut c.source_order, key, delta);
    });
    eprintln!("[sources] 调整 {key} 的顺序（delta={delta}）");
}

// ===== 通用小控件 =====

fn mini_button(
    id: impl Into<SharedString>,
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    mini_button_with_cx(id, label, cx, move |_| on_click())
}

/// 与 mini_button 相同，但回调能拿到 Context（用于切换抽屉等需要 notify 的场景）。
fn mini_button_with_cx(
    id: impl Into<SharedString>,
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn(&mut Context<SettingsWindow>) + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .id(id.into())
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded(px(5.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .text_size(px(11.0))
        .text_color(rgb(colors().text_main))
        .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
        .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
            on_click(cx);
            cx.notify();
        }))
        .child(label.to_string())
        .into_any_element()
}

fn toggle_pill(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    on: bool,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.0)).child(title.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child(desc.to_string()),
                ),
        )
        .child(
            gpui::div()
                .id(SharedString::new(id))
                .flex_none()
                .w(px(48.0))
                .h(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .text_color(rgb(0xFFFFFF))
                .bg(if on { rgb(0x22C55E) } else { rgb(0x71717A) })
                .hover(|s| s.opacity(0.9))
                .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                    on_click();
                    cx.notify();
                }))
                .child(if on { "开" } else { "关" }),
        )
        .into_any_element()
}

fn badge(text: &'static str, color: u32) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(rgba(color << 8 | 0x30))
        .border_1()
        .border_color(rgba(color << 8 | 0xA0))
        .text_size(px(10.0))
        .text_color(rgb(color))
        .child(text.to_string())
        .into_any_element()
}

/// 播放器图标：使用原版 PlayerIcons 资源，避免用文字首字母冒充图标。
fn player_icon(key: &str, size: f32) -> gpui::AnyElement {
    gpui::img(crate::icons::player_icon_asset(key))
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .into_any_element()
}

// ===== 播放源页面 =====

pub(crate) fn sources_page(cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    let drawer = DRAWER.lock().unwrap().clone();
    let players = enabled_players();
    let enabled_count = players.iter().filter(|(_, on)| *on).count();
    let fallback = crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
    let local_first = LOCAL_FIRST.load(Ordering::SeqCst);
    let dir = crate::netease::local_lyrics_dir().display().to_string();
    let overrides = crate::config::peek(|c| c.lyric_overrides.clone());
    let sessions = crate::smtc::APP_IDS.lock().unwrap().clone();
    let inputs = inputs_slot().lock().unwrap().clone();

    let mut left = gpui::div().flex().flex_col().gap_3().flex_1().min_w_0();

    // 顶部状态条：绿点表示 SMTC 监听已就绪。
    left = left.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .bg(rgb(colors().card_bg))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(gpui::div().w(px(7.0)).h(px(7.0)).rounded_full().bg(rgb(0x22C55E)))
                    .child(
                        gpui::div()
                            .text_size(px(11.5))
                            .text_color(rgb(colors().text_sub))
                            .child("SMTC 监听中"),
                    ),
            )
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(format!("检测到 {} 个媒体会话", sessions.len())),
            ),
    );

    // 播放器网格。
    let mut grid = gpui::div().flex().flex_row().flex_wrap().gap_2();
    for (key, on) in &players {
        let (name, _, _, note, _) = player_meta(key);
        let (id_gear, id_up, id_down, id_toggle) = (
            format!("sources-gear-{key}"),
            format!("sources-up-{key}"),
            format!("sources-down-{key}"),
            format!("sources-enable-{key}"),
        );
        let key_gear = key.clone();
        let key_toggle = key.clone();
        let key_up = key.clone();
        let key_down = key.clone();
        let note = note.to_string();
        grid = grid.child(
            gpui::div()
                .id(SharedString::new(format!("sources-player-{key}")))
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(10.0))
                .bg(rgb(colors().card_bg))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .when(*on, |card| card.bg(rgba(colors().selected_bg)))
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(player_icon(key, 30.0))
                        .child(
                            gpui::div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    gpui::div()
                                        .text_size(px(12.5))
                                        .text_ellipsis()
                                        .child(name.to_string()),
                                )
                                .child(
                                    gpui::div()
                                        .text_size(px(10.5))
                                        .text_color(if *on { rgb(0x22C55E) } else { rgb(colors().text_sub) })
                                        .child(if *on { "已启用 · 同步" } else { "未启用" }),
                                ),
                        )
                        .child(
                            gpui::div()
                                .id(SharedString::new(id_gear))
                                .flex_none()
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                                    set_drawer(Drawer::Detail(key_gear.clone()), cx);
                                }))
                                .child("⚙"),
                        ),
                )
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .text_ellipsis()
                        .child(note),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            gpui::div()
                                .id(SharedString::new(id_toggle))
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(if *on { rgb(0x143D28) } else { rgb(0x3F3F46) })
                                .text_size(px(10.0))
                                .text_color(if *on { rgb(0x6EE7A8) } else { rgb(colors().text_sub) })
                                .hover(|s| s.opacity(0.85))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                                    toggle_player(&key_toggle);
                                    cx.notify();
                                }))
                                .child(if *on { "已启用" } else { "启用" }),
                        )
                        .child(
                            gpui::div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child({
                                    let key = key_up.clone();
                                    mini_button(
                                        id_up.clone(),
                                        "↑",
                                        cx,
                                        move || move_player(&key, -1),
                                    )
                                })
                                .child({
                                    let key = key_down.clone();
                                    mini_button(
                                        id_down.clone(),
                                        "↓",
                                        cx,
                                        move || move_player(&key, 1),
                                    )
                                }),
                        ),
                ),
        );
    }

    left = left.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(10.0))
            .bg(rgb(colors().card_bg))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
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
                            .child(gpui::div().text_size(px(14.0)).child("播放器"))
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child("拖动卡片调整同时播放时的选择顺序；点击齿轮配置歌词源与同步偏移。"),
                            ),
                    )
                    .child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child(format!("{enabled_count}/{} 个已启用", players.len())),
                            )
                            .child(mini_button_with_cx("sources-add-player", "+ 添加播放器", cx, |cx| {
                                eprintln!("[sources] 打开添加播放器抽屉");
                                set_drawer(Drawer::Add, cx);
                            })),
                    ),
            )
            .child(grid),
    );

    // 本地歌词。
    let dir_field = match &inputs {
        Some(inputs) => gpui::div().flex_1().min_w_0().child(Input::new(&inputs.dir)).into_any_element(),
        None => gpui::div()
            .id(SharedString::new("sources-dir-init"))
            .flex_1()
            .min_w_0()
            .h(px(28.0))
            .px_2()
            .rounded(px(5.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .flex()
            .items_center()
            .text_size(px(11.0))
            .text_color(rgb(colors().text_sub))
            .text_ellipsis()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, window, cx| {
                ensure_inputs(window, cx);
            }))
            .child(if dir.is_empty() { "点击输入本地歌词目录".to_string() } else { dir.clone() })
            .into_any_element(),
    };
    let browse_dir = dir.clone();
    left = left.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(px(10.0))
            .bg(rgb(colors().card_bg))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().flex().flex_col().gap_0p5()
                .child(gpui::div().text_size(px(14.0)).child("本地歌词"))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child("优先从音乐所在目录匹配同名歌词文件。"),
                ))
            .child(toggle_pill(
                "sources-local-first",
                "优先使用本地歌词",
                "支持 .lrc、.qrc 和 .krc 文件。",
                local_first,
                cx,
                || {
                    let now = !LOCAL_FIRST.load(Ordering::SeqCst);
                    LOCAL_FIRST.store(now, Ordering::SeqCst);
                    eprintln!("[sources] 优先使用本地歌词 = {now}");
                },
            ))
            .child(toggle_row(
                "网易云标题搜索兜底",
                "无歌曲 ID 时按标题与歌手搜索歌词（SEARCH_FALLBACK）",
                fallback,
                move |_, _, _| {
                    let now = !crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
                    crate::netease::SEARCH_FALLBACK.store(now, Ordering::SeqCst);
                    crate::config::with(true, |c| c.search_fallback = now);
                },
            ))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(gpui::div().flex_none().min_w(px(80.0)).text_size(px(12.0)).child("本地音乐目录"))
                    .child(dir_field)
                    .child(mini_button("sources-browse", "浏览", cx, move || {
                        if browse_dir.trim().is_empty() {
                            let default = crate::netease::local_lyrics_dir().display().to_string();
                            crate::config::with(false, |c| c.local_lyrics_dir = Some(default.clone()));
                        }
                        let dir = crate::netease::ensure_local_dir();
                        eprintln!("[sources] 浏览本地音乐目录: {}", dir.display());
                        let _ = std::process::Command::new("explorer").arg(dir).spawn();
                    })),
            ),
    );

    // 手动匹配记忆展示。
    left = left.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(px(10.0))
            .bg(rgb(colors().card_bg))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().flex().flex_col().gap_0p5()
                .child(gpui::div().text_size(px(14.0)).child("手动匹配记忆"))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child("「歌词匹配」页里使用并记住的结果，按标题 + 歌手优先生效。"),
                ))
            .child(if overrides.is_empty() {
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child("还没有记忆，可在「歌词匹配」页手动指定。")
                    .into_any_element()
            } else {
                let mut rows = gpui::div().flex().flex_col().gap_1();
                for o in overrides.iter().take(6) {
                    let key = o.key.clone();
                    rows = rows.child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .p_2()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(rgba(colors().card_border << 8 | 0xFF))
                            .child(gpui::div().text_size(px(11.5)).child(o.label.clone()))
                            .child(mini_button(
                                format!("sources-override-remove-{}", key),
                                "移除",
                                cx,
                                move || {
                                    crate::config::with(false, |c| {
                                        c.lyric_overrides.retain(|x| x.key != key);
                                    });
                                    crate::ui::REFETCH.store(true, Ordering::SeqCst);
                                },
                            )),
                    );
                }
                rows.into_any_element()
            }),
    );

    let mut root = gpui::div().flex().flex_row().flex_wrap().items_start().gap_3();
    root = root.child(left);
    match drawer {
        Drawer::Detail(ref key) => root = root.child(detail_drawer(key, cx)),
        Drawer::Add => root = root.child(add_drawer(cx)),
        Drawer::Closed => {}
    }
    root.into_any_element()
}

// ===== 抽屉 =====

fn drawer_header(title: &str, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .pb_2()
        .mb_1()
        .child(gpui::div().text_size(px(14.0)).child(title.to_string()))
        .child(
            gpui::div()
                .id(SharedString::new("sources-drawer-close"))
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| {
                    set_drawer(Drawer::Closed, cx);
                }))
                .child("✕"),
        )
        .into_any_element()
}

fn compat_card(title: &'static str, desc: &'static str, supported: bool) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .p_2()
        .rounded(px(8.0))
        .bg(rgb(colors().bg))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(gpui::div().text_size(px(11.5)).child(title.to_string()))
        .child(badge(if supported { "支持" } else { "有限" }, if supported { 0x22C55E } else { 0xF59E0B }))
        .child(
            gpui::div()
                .text_size(px(10.0))
                .text_color(rgb(colors().text_sub))
                .child(desc.to_string()),
        )
        .into_any_element()
}

fn text_field(
    id: &'static str,
    kind: FieldKind,
    fallback_text: String,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    let inputs = inputs_slot().lock().unwrap().clone();
    match (inputs, kind) {
        (Some(inputs), FieldKind::Dir) => {
            gpui::div().flex_1().min_w_0().child(Input::new(&inputs.dir)).into_any_element()
        }
        (Some(inputs), FieldKind::Name) => {
            gpui::div().flex_1().min_w_0().child(Input::new(&inputs.name)).into_any_element()
        }
        (Some(inputs), FieldKind::Offset) => {
            gpui::div().min_w(px(100.0)).child(Input::new(&inputs.offset)).into_any_element()
        }
        (None, _) => gpui::div()
            .id(SharedString::new(id))
            .min_w(px(if kind == FieldKind::Dir { 200.0 } else { 100.0 }))
            .flex_1()
            .h(px(28.0))
            .px_2()
            .rounded(px(5.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .flex()
            .items_center()
            .text_size(px(11.0))
            .text_color(rgb(colors().text_sub))
            .text_ellipsis()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, window, cx| {
                ensure_inputs(window, cx);
            }))
            .child(fallback_text)
            .into_any_element(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Dir,
    Name,
    Offset,
}

fn trust_list(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let mut col = gpui::div().flex().flex_col().gap_1();
    let trust = trust_slot().lock().unwrap().clone();
    for (idx, (name, on)) in trust.iter().enumerate() {
        let n = name.clone();
        let up = name.clone();
        let down = name.clone();
        let up_id = format!("sources-trust-up-{idx}");
        let down_id = format!("sources-trust-down-{idx}");
        let toggle_id = format!("sources-trust-toggle-{idx}");
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(px(6.0))
                .bg(rgb(colors().bg))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(gpui::div().text_size(px(11.0)).text_color(rgb(colors().text_sub)).child("⠿"))
                .child(gpui::div().flex_1().min_w_0().text_size(px(11.5)).text_ellipsis().child(name.clone()))
                .child(
                    gpui::div()
                        .id(SharedString::new(toggle_id))
                        .flex_none()
                        .w(px(34.0))
                        .h(px(18.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.0))
                        .text_color(rgb(0xFFFFFF))
                        .bg(if *on { rgb(0x22C55E) } else { rgb(0x71717A) })
                        .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                            let mut trust = trust_slot().lock().unwrap();
                            if let Some(row) = trust.iter_mut().find(|(k, _)| *k == n) {
                                row.1 = !row.1;
                            }
                            drop(trust);
                            cx.notify();
                        }))
                        .child(if *on { "开" } else { "关" }),
                )
                .child({
                    let n = up.clone();
                    mini_button(up_id, "↑", cx, move || {
                        let mut trust = trust_slot().lock().unwrap();
                        if idx > 0 {
                            trust.swap(idx - 1, idx);
                        }
                        let _ = &n;
                    })
                })
                .child({
                    let n = down.clone();
                    mini_button(down_id, "↓", cx, move || {
                        let mut trust = trust_slot().lock().unwrap();
                        if idx + 1 < trust.len() {
                            trust.swap(idx, idx + 1);
                        }
                        let _ = &n;
                    })
                }),
        );
    }
    col.into_any_element()
}

fn detail_drawer(key: &str, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let (name, _, _, note, _) = player_meta(key);
    let on = enabled_players()
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, on)| *on)
        .unwrap_or(false);
    let key_toggle = key.to_string();
    let key_reset = key.to_string();
    let offset = offset_for(key);
    let recognized = ADD_RECOGNITION.load(Ordering::SeqCst);

    gpui::div()
        .id(SharedString::new(format!("sources-detail-{key}")))
        .flex_1()
        .min_w(px(280.0))
        .max_w(px(360.0))
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded(px(10.0))
        .bg(rgb(colors().card_bg))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(drawer_header(name, cx))
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(player_icon(key, 30.0))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(note.to_string()),
                ),
        )
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(gpui::div().text_size(px(12.5)).child("兼容性参考"))
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(compat_card("SMTC 识别", "系统媒体接口读取曲目", true))
                        .child(compat_card("歌词来源", "在线 + 本地歌词", true))
                        .child(compat_card("进度同步", "部分版本可能偏移", false)),
                ),
        )
        .child(toggle_pill(
            "sources-detail-recognition",
            "播放器识别",
            "启用后作为歌词来源参与选择",
            recognized || on,
            cx,
            move || {
                let now = !recognized;
                ADD_RECOGNITION.store(now, Ordering::SeqCst);
                let current = enabled_players()
                    .iter()
                    .find(|(k, _)| k == &key_toggle)
                    .map(|(_, on)| *on)
                    .unwrap_or(false);
                if current != now {
                    toggle_player(&key_toggle);
                }
                eprintln!("[sources] {key_toggle} 播放器识别 = {now}");
            },
        ))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(gpui::div().text_size(px(12.5)).child("歌词同步偏移"))
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(text_field(
                            "sources-offset-init",
                            FieldKind::Offset,
                            offset.to_string(),
                            cx,
                        ))
                        .child(gpui::div().text_size(px(11.0)).text_color(rgb(colors().text_sub)).child("ms"))
                        .child(mini_button("sources-offset-reset", "恢复推荐偏移", cx, move || {
                            set_offset_for(&key_reset, 0);
                            eprintln!("[sources] {key_reset} 偏移恢复为 0 ms");
                        })),
                )
                .child(
                    gpui::div()
                        .text_size(px(10.0))
                        .text_color(rgb(colors().text_sub))
                        .child("正数延后、负数提前；范围 ±5000 ms。"),
                ),
        )
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(gpui::div().text_size(px(12.5)).child("在线歌词源信任顺序"))
                .child(trust_list(cx)),
        )
        .into_any_element()
}

fn add_drawer(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let sessions = crate::smtc::APP_IDS.lock().unwrap().clone();
    let recognized = ADD_RECOGNITION.load(Ordering::SeqCst);
    let app: &App = cx;
    let name_preview = inputs_slot()
        .lock()
        .unwrap()
        .clone()
        .map(|i| i.name.read(app).value().to_string())
        .unwrap_or_default();

    let mut session_list = gpui::div().flex().flex_col().gap_1();
    if sessions.is_empty() {
        session_list = session_list.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child("暂无媒体会话，打开播放器后刷新。"),
        );
    }
    for session in sessions.iter().take(8) {
        session_list = session_list.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(px(6.0))
                .bg(rgb(colors().bg))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(player_icon("other", 30.0))
                .child(
                    gpui::div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.0))
                        .text_ellipsis()
                        .child(session.clone()),
                ),
        );
    }

    gpui::div()
        .id(SharedString::new("sources-add-drawer"))
        .flex_1()
        .min_w(px(280.0))
        .max_w(px(360.0))
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded(px(10.0))
        .bg(rgb(colors().card_bg))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(drawer_header("添加播放器", cx))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(gpui::div().text_size(px(12.5)).child("检测到媒体会话"))
                        .child(mini_button("sources-refresh-sessions", "刷新", cx, || {
                            crate::ui::REFETCH.store(true, Ordering::SeqCst);
                            eprintln!("[sources] 刷新媒体会话列表");
                        })),
                )
                .child(session_list),
        )
        .child(toggle_pill(
            "sources-add-recognition",
            "播放器识别",
            "启用后监听该播放器的媒体会话",
            recognized,
            cx,
            || {
                let now = !ADD_RECOGNITION.load(Ordering::SeqCst);
                ADD_RECOGNITION.store(now, Ordering::SeqCst);
                eprintln!("[sources] 新播放器识别 = {now}");
            },
        ))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(gpui::div().flex_none().w(px(80.0)).text_size(px(12.0)).child("显示名称"))
                        .child(text_field("sources-name-init", FieldKind::Name, name_preview.clone(), cx)),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(gpui::div().flex_none().w(px(80.0)).text_size(px(12.0)).child("图标"))
                        .child(mini_button("sources-upload-icon", "上传图标", cx, || {
                            eprintln!("[sources] 图标上传入口：当前版本使用彩色圆 + 字母近似");
                        }))
                        .child(
                            gpui::div()
                                .text_size(px(10.0))
                                .text_color(rgb(colors().text_sub))
                                .child("支持 PNG / ICO（当前版本以字母图标代替）"),
                        ),
                ),
        )
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_2()
                .child(gpui::div().text_size(px(12.5)).child("在线歌词源信任顺序"))
                .child(trust_list(cx)),
        )
        .child(
            gpui::div()
                .id(SharedString::new("sources-add-confirm"))
                .flex_none()
                .h(px(30.0))
                .rounded(px(6.0))
                .bg(rgb(0x2B7BD3))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(rgb(0xFFFFFF))
                .hover(|s| s.bg(rgb(0x3D8BE3)))
                .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| {
                    let app: &App = cx;
                    let name = inputs_slot()
                        .lock()
                        .unwrap()
                        .clone()
                        .map(|i| i.name.read(app).value().to_string())
                        .unwrap_or_default();
                    let name = if name.trim().is_empty() { "自定义播放器".to_string() } else { name };
                    let key = name.trim().to_ascii_lowercase().replace(' ', "");
                    crate::config::with(false, |c| {
                        if !c.source_order.iter().any(|k| k.eq_ignore_ascii_case(&key)) {
                            c.source_order.push(key.clone());
                        }
                    });
                    eprintln!("[sources] 已添加播放器 {name}（来源关键字 {key}）");
                    set_drawer(Drawer::Closed, cx);
                }))
                .child("添加"),
        )
        .into_any_element()
}

// ===== 播放器兼容页 =====

pub(crate) fn player_compat_page() -> gpui_kit::AnyElement {
    let rows: &[(&str, &str, &str, &str)] = &[
        ("网易云音乐", "cloudmusic", "完整", "需 InfLink-rs 补全精确进度与歌曲 ID"),
        ("QQ 音乐", "qqmusic", "完整", "SMTC 提供标题/歌手/进度"),
        ("酷狗音乐", "kugou", "有限", "部分版本进度不可靠，可用标题搜索兜底"),
        ("酷我音乐", "kuwo", "有限", "取决于播放器注册的 SMTC 信息"),
        ("Spotify", "spotify", "完整", "标题/歌手可用，歌词走在线匹配"),
        ("foobar2000", "foobar", "有限", "需插件暴露 SMTC 会话"),
        ("浏览器标签页", "chrome/msedge", "有限", "标签页作为媒体会话时可用"),
        ("其他播放器", "", "视情况", "只要提供 SMTC 信息即可识别"),
    ];

    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "识别能力一览",
        "歌词经 Windows 系统媒体接口（SMTC）读取；来源优先级在「播放源」页调整。",
    ));
    for (name, app_id, level, note) in rows {
        let color = if *level == "完整" { 0x22C55E } else { 0xF59E0B };
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(8.0))
                .bg(rgb(colors().card_bg))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .flex_1()
                        .min_w_0()
                        .child(gpui::div().text_size(px(12.5)).child((*name).to_string()))
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .text_color(rgb(colors().text_sub))
                                .child(format!(
                                    "{note} · AppId 关键字：{}",
                                    if app_id.is_empty() { "—" } else { app_id }
                                )),
                        ),
                )
                .child(badge(
                    if *level == "完整" { "支持" } else { "有限支持" },
                    color,
                )),
        );
    }
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_1()
            .p_4()
            .rounded(px(8.0))
            .bg(rgb(colors().card_bg))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().text_size(px(12.5)).child("提升兼容性"))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child("1. 在「播放源」页确认目标播放器已启用，并用齿轮设置歌词同步偏移。"),
            )
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child("2. 网易云音乐安装 InfLink-rs 插件可获得精确进度与歌曲 ID。"),
            )
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child("3. 进度不可靠时开启标题搜索兜底，或使用「歌词匹配」页手动指定。"),
            ),
    );
    col.into_any_element()
}

