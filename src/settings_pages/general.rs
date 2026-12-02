//! 常规 / 快捷键 / 单曲偏移 / 高级 页面（agent/general）。
//! 视觉对齐原版 Web 设置页：深色卡片 + 行式设置 + 分段控件 + 危险按钮。
use std::sync::atomic::{AtomicU8, Ordering};

use gpui_kit::component::input::Input;
use gpui_kit::{
    div, px, rgb, rgba, AnyElement, Context, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Styled, Window, StatefulInteractiveElement,
};

use crate::config::{TrackOffsetSort, TrackOffsetQuery};
use crate::settings::{self, SettingsWindow};

/// GPUI 的鼠标事件类型别名（保持 listener 闭包签名可读）。
type MouseButtonEvent = gpui_kit::MouseDownEvent;

fn colors() -> settings::ToolColors {
    settings::colors()
}

/// 卡片：圆角容器 + 标题/说明头（下方分隔线）+ 若干设置行。
fn card_with(title: &str, desc: &str, badge: Option<AnyElement>) -> gpui_kit::Div {
    let c = colors();
    let mut head = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_4()
        .w_full()
        .min_w_0()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(rgb(c.text_sub))
                        .child(desc.to_string()),
                ),
        );
    if let Some(badge) = badge {
        head = head.child(badge);
    }
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .child(head)
}

fn card(title: &str, desc: &str) -> gpui_kit::Div {
    card_with(title, desc, None)
}

/// 一行设置：左侧文案，右侧控件。
fn row(label: &str, desc: &str, control: AnyElement) -> AnyElement {
    let c = colors();
    let mut copy = div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(px(150.0))
        .flex_1()
        .child(
            div()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .child(label.to_string()),
        );
    if !desc.is_empty() {
        copy = copy.child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(rgb(c.text_sub))
                .child(desc.to_string()),
        );
    }
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_4()
        .min_h(px(52.0))
        .px_4()
        .py_2()
        .child(copy)
        .child(div().max_w_full().child(control))
        .into_any_element()
}

/// 小徽标：绿=已注册 / 灰=关闭 / 红=危险 / 蓝=信息。
fn badge(text: String, color: u32) -> AnyElement {
    div()
        .px_2()
        .py_1()
        .rounded(px(10.0))
        .bg(rgba((color << 8) | 0x30))
        .text_color(rgb(color))
        .text_size(px(10.0))
        .line_height(px(13.0))
        .child(text)
        .into_any_element()
}

fn toggle(
    on: bool,
    id: impl Into<gpui_kit::ElementId>,
    cx: &mut Context<SettingsWindow>,
    action: impl Fn(&mut SettingsWindow, &MouseButtonEvent, &mut Window, &mut Context<SettingsWindow>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .w(px(36.0))
        .h(px(20.0))
        .rounded_full()
        .flex()
        .items_center()
        .bg(if on {
            rgb(colors().toggle_on)
        } else {
            rgb(colors().toggle_off)
        })
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(action))
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .bg(rgb(0xFFFFFF))
                .ml(if on { px(18.0) } else { px(2.0) }),
        )
        .into_any_element()
}

#[derive(Clone, Copy)]
enum ButtonStyle {
    Secondary,
    Ghost,
    Danger,
}

fn button(
    label: &str,
    id: impl Into<gpui_kit::ElementId>,
    style: ButtonStyle,
    cx: &mut Context<SettingsWindow>,
    action: impl Fn(&mut SettingsWindow, &MouseButtonEvent, &mut Window, &mut Context<SettingsWindow>) + 'static,
) -> AnyElement {
    let c = colors();
    let (bg, hover, text) = match style {
        ButtonStyle::Secondary => (rgb(0x2B7BD3), rgb(0x3D8BE3), rgb(0xFFFFFF)),
        ButtonStyle::Ghost => (rgb(c.card_bg), rgb(0x3F3F46), rgb(c.text_main)),
        ButtonStyle::Danger => (rgb(0x3A1E21), rgb(0x50272C), rgb(0xF87171)),
    };
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1p5()
        .rounded(px(6.0))
        .border_1()
        .border_color(match style {
            ButtonStyle::Danger => rgba(0x80E5484D),
            _ => rgba(c.card_border << 8 | 0xFF),
        })
        .bg(bg)
        .text_size(px(11.0))
        .text_color(text)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_mouse_down(MouseButton::Left, cx.listener(action))
        .child(label.to_string())
        .into_any_element()
}

fn root() -> gpui_kit::Div {
    div().flex().flex_col().w_full().min_w_0().gap_3().mt_4().pb_8()
}

// ============================================================================
// 常规
// ============================================================================

pub(crate) fn general_page(cx: &mut Context<SettingsWindow>) -> AnyElement {
    let startup = crate::startup::is_enabled();
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    let mut col = root();

    // 启动与后台
    let mut startup_card = card(
        "启动与后台",
        "管理 TaskbarLyrics 的日常行为与后台运行方式。",
    );
    startup_card = startup_card.child(row(
        "开机自动启动",
        "登录 Windows 后自动运行，随时在任务栏显示歌词。",
        toggle(startup, "general-startup", cx, |_, _, _, cx| {
            let now = !crate::startup::is_enabled();
            if let Err(error) = crate::startup::set_enabled(now) {
                eprintln!("[settings] set startup failed: {error}");
            }
            cx.notify();
        }),
    ));
    col = col.child(startup_card);

    // 应用界面
    let mut ui_card = card(
        "应用界面",
        "为设置窗口、SMTC 监视器与频谱调试工具设置统一外观。",
    );
    let mut segments = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .p_1()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF));
    for (label, value) in [
        ("跟随系统", "System"),
        ("浅色", "Light"),
        ("深色", "Dark"),
    ] {
        let selected = theme == value;
        let value: &'static str = value;
        segments = segments.child(
            div()
                .id(SharedString::new(format!("general-theme-{value}")))
                .flex_none()
                .px_3()
                .py_1()
                .rounded(px(5.0))
                .bg(if selected {
                    rgba(colors().sidebar_item_active)
                } else {
                    rgba(0x00000000)
                })
                .text_size(px(11.0))
                .text_color(if selected {
                    rgb(colors().text_main)
                } else {
                    rgb(colors().text_sub)
                })
                .cursor_pointer()
                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |_, _, _, cx| {
                    crate::config::with(false, |c| c.tool_window_theme = value.to_string());
                    crate::settings::sync_component_theme(cx);
                    cx.notify();
                }))
                .child(label.to_string()),
        );
    }
    ui_card = ui_card.child(row(
        "界面主题",
        "统一应用到设置、监视器与频谱调试窗口。",
        segments.into_any_element(),
    ));

    static LANGUAGE_INDEX: AtomicU8 = AtomicU8::new(0);
    const LANGUAGES: [&str; 3] = ["自动检测", "简体中文", "English"];
    let lang = LANGUAGES[(LANGUAGE_INDEX.load(Ordering::SeqCst) as usize).min(LANGUAGES.len() - 1)];
    ui_card = ui_card.child(row(
        "语言 Language",
        "界面语言，默认跟随系统语言自动检测。",
        div()
            .id("general-language")
            .flex_none()
            .w(px(160.0))
            .px_3()
            .py_1p5()
            .rounded(px(6.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0x3F3F46)))
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| {
                let next = (LANGUAGE_INDEX.load(Ordering::SeqCst) + 1) % LANGUAGES.len() as u8;
                LANGUAGE_INDEX.store(next, Ordering::SeqCst);
                cx.notify();
            }))
            .child(lang.to_string())
            .child("▾")
            .into_any_element(),
    ));
    col = col.child(ui_card);
    col.into_any_element()
}

// ============================================================================
// 快捷键
// ============================================================================

/// 主开关保存在 hotkey_bindings 的保留键里（install() 只读取动作 id，不会受影响）。
const HOTKEY_MASTER_KEY: &str = "__global_enabled__";

fn hotkeys_enabled() -> bool {
    crate::config::peek(|c| {
        c.hotkey_bindings
            .get(HOTKEY_MASTER_KEY)
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

fn hotkey_action_enabled(action_id: i32) -> bool {
    let key = format!("__enabled_{action_id}__");
    crate::config::peek(|c| {
        c.hotkey_bindings
            .get(&key)
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

#[cfg(target_os = "windows")]
fn hotkey_window() -> Option<windows::Win32::Foundation::HWND> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, HWND_MESSAGE};
    let class = HSTRING::from("tlr-hotkey-msg");
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, PCWSTR(class.as_ptr()), None).ok() }
}

fn unregister_hotkey(action_id: i32) {
    #[cfg(target_os = "windows")]
    if let Some(hwnd) = hotkey_window() {
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(
                Some(hwnd),
                action_id,
            );
        }
    }
}

fn apply_hotkey_state() {
    if hotkeys_enabled() {
        if let Err(error) = crate::hotkeys::install() {
            eprintln!("[settings] hotkey install failed: {error}");
        }
    } else {
        for action in crate::hotkeys::MediaHotkeyAction::ALL {
            unregister_hotkey(action.id());
        }
    }
}

pub(crate) fn hotkeys_page(
    this: &mut SettingsWindow,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    use crate::hotkeys::{self, MediaHotkeyAction};

    let enabled = hotkeys_enabled();
    let bindings = hotkeys::active_bindings();
    let statuses = hotkeys::status_snapshot();
    // 先把输入框文本读完再创建 listener，避免 `&App` 与 `&mut Context` 的借用冲突。
    let typed_values: Vec<String> = this
        .hotkey_inputs
        .iter()
        .map(|input| input.read(cx).value().to_string())
        .collect();
    let mut col = root();

    let mut card_el = card_with(
        "全局快捷键",
        "控制播放与歌词显示；禁用时保留绑定，但不向系统注册。",
        Some(badge(
            if enabled { "已启用".into() } else { "已禁用".into() },
            if enabled { 0x4ADE80 } else { 0xA1A1AA },
        )),
    );
    card_el = card_el.child(row(
        "启用全局快捷键",
        "关闭后保留所有绑定，但取消系统热键注册。",
        toggle(enabled, "hotkey-master", cx, |_, _, _, cx| {
            let now = !hotkeys_enabled();
            crate::config::with(false, |c| {
                c.hotkey_bindings.insert(
                    HOTKEY_MASTER_KEY.to_string(),
                    if now { "1" } else { "0" }.to_string(),
                );
            });
            apply_hotkey_state();
            cx.notify();
        }),
    ));

    for (index, (action, _, label)) in bindings.iter().enumerate() {
        let action_id = action.id();
        let action_enabled = hotkey_action_enabled(action_id);
        let typed = typed_values[index].clone();
        let status = if !enabled || !action_enabled {
            ("已禁用".to_string(), 0xA1A1AA)
        } else if hotkeys::parse_binding(&typed).is_none() {
            ("未绑定 / 无效".to_string(), 0xF87171)
        } else {
            match statuses[index].1 {
                hotkeys::HotkeyRegistrationStatus::Registered => ("已注册".to_string(), 0x4ADE80),
                hotkeys::HotkeyRegistrationStatus::Occupied => ("被占用".to_string(), 0xFBBF24),
                hotkeys::HotkeyRegistrationStatus::Invalid => ("无效".to_string(), 0xF87171),
            }
        };
        let mut controls = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(180.0)).child(Input::new(&this.hotkey_inputs[index])))
            .child(badge(status.0, status.1))
            .child(toggle(
                action_enabled,
                SharedString::new(format!("hotkey-row-{action_id}")),
                cx,
                move |_, _, _, cx| {
                    let now = !hotkey_action_enabled(action_id);
                    let key = format!("__enabled_{action_id}__");
                    crate::config::with(false, |c| {
                        c.hotkey_bindings
                            .insert(key.clone(), if now { "1" } else { "0" }.to_string());
                    });
                    if now && hotkeys_enabled() {
                        if let Err(error) = hotkeys::install() {
                            eprintln!("[settings] hotkey install failed: {error}");
                        }
                    } else {
                        unregister_hotkey(action_id);
                    }
                    cx.notify();
                },
            ));

        let input = this.hotkey_inputs[index].clone();
        controls = controls.child(button(
            "清空",
            SharedString::new(format!("hotkey-clear-{action_id}")),
            ButtonStyle::Ghost,
            cx,
            move |_, _, window, cx| {
                crate::config::with(false, |c| {
                    c.hotkey_bindings
                        .insert(action_id.to_string(), String::new());
                });
                input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                unregister_hotkey(action_id);
                cx.notify();
            },
        ));

        let input = this.hotkey_inputs[index].clone();
        let default_label =
            hotkeys::binding_label(hotkeys::default_binding(MediaHotkeyAction::from_id(action_id).unwrap_or(*action)));
        controls = controls.child(button(
            "恢复",
            SharedString::new(format!("hotkey-reset-{action_id}")),
            ButtonStyle::Ghost,
            cx,
            move |_, _, window, cx| {
                crate::config::with(false, |c| {
                    crate::config::set_hotkey_binding(
                        &mut c.hotkey_bindings,
                        action_id,
                        &default_label,
                    );
                });
                input.update(cx, |state, cx| {
                    state.set_value(default_label.clone(), window, cx)
                });
                if hotkeys_enabled() && hotkey_action_enabled(action_id) {
                    if let Err(error) = hotkeys::install() {
                        eprintln!("[settings] hotkey install failed: {error}");
                    }
                }
                cx.notify();
            },
        ));

        card_el = card_el.child(row(
            action.display_name(),
            &format!("保存的绑定：{label}"),
            controls.into_any_element(),
        ));
    }
    col = col.child(card_el);
    col.into_any_element()
}

// ============================================================================
// 单曲偏移
// ============================================================================

fn format_ms(value: i64) -> String {
    if value == 0 {
        "0 ms".to_string()
    } else {
        format!("{:+} ms", value)
    }
}

fn format_duration(ms: u64) -> String {
    if ms == 0 {
        return "未知时长".to_string();
    }
    let seconds = ms / 1000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn relative_time(timestamp: u64) -> String {
    if timestamp == 0 {
        return "—".to_string();
    }
    let elapsed = crate::config::now_millis().saturating_sub(timestamp) / 1000;
    if elapsed < 60 {
        "刚刚".to_string()
    } else if elapsed < 3600 {
        format!("{} 分钟前", elapsed / 60)
    } else if elapsed < 86400 {
        format!("{} 小时前", elapsed / 3600)
    } else {
        format!("{} 天前", elapsed / 86400)
    }
}

fn source_name(kw: &str) -> String {
    if kw.is_empty() {
        "未知来源".to_string()
    } else {
        settings::source_label(kw)
    }
}

fn offset_cell(label: &str, value: i64) -> AnyElement {
    let c = colors();
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .min_w(px(96.0))
        .child(
            div()
                .text_size(px(10.0))
                .text_color(rgb(c.text_sub))
                .child(label.to_string()),
        )
        .child(
            div()
                .px_3()
                .py_1()
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF))
                .text_size(px(12.0))
                .child(format_ms(value)),
        )
        .into_any_element()
}

pub(crate) fn offset_page(
    this: &mut SettingsWindow,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let search = this.offset_search.read(cx).value().to_string();
    let entries = crate::config::load_track_offsets();
    let page = crate::config::paginate_track_offsets(
        &entries,
        TrackOffsetQuery {
            search: &search,
            source: &this.offset_source,
            sort: this.offset_sort,
            page: this.offset_page,
            page_size: 8,
        },
    );
    this.offset_page = page.page;
    let (page_no, page_count) = (page.page, page.page_count);
    let mut col = root();

    // 当前歌曲 + 三列偏移摘要
    let mut current_card = card(
        "当前歌曲",
        "偏移按歌曲与歌词来源分别保存，播放同一首歌时优先于全局偏移。",
    );
    let track = crate::netease::MATCH_STATE.lock().unwrap().clone();
    if track.title.is_empty() {
        current_card = current_card.child(
            div()
                .px_4()
                .py_5()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.0))
                        .child("等待播放".to_string()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child("播放任意歌曲后即可在此调整它的单曲偏移。"),
                )
                .into_any_element(),
        );
    } else {
        let source_app = crate::smtc::APP_IDS
            .lock()
            .unwrap()
            .first()
            .cloned()
            .unwrap_or_default();
        let duration = crate::netease::track_duration_ms();
        let key = crate::config::Config::track_key(&track.title, &track.artist, &source_app);
        let player_offset = crate::config::peek(|c| c.offset_ms);
        let track_offset = crate::config::track_offset_for(&key).unwrap_or(0);
        let effective = player_offset + track_offset;
        let lyric_source = if track.candidates.is_empty() {
            "搜索中".to_string()
        } else {
            "网易云".to_string()
        };
        let identity = div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(track.title.clone()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(colors().text_sub))
                    .child(format!(
                        "{} · {}",
                        if track.artist.is_empty() {
                            "未知歌手"
                        } else {
                            &track.artist
                        },
                        format_duration(duration)
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(badge(source_name(&source_app), 0xA1A1AA))
                    .child(badge(
                        format!("歌词来源 {lyric_source}"),
                        0x60A5FA,
                    )),
            );

        let mut summary = div().flex().flex_row().flex_wrap().items_center().gap_4();
        summary = summary
            .child(offset_cell("播放器偏移", player_offset))
            .child(offset_cell("单曲偏移", track_offset))
            .child(offset_cell("最终效果", effective));

        let (title, artist) = (track.title.clone(), track.artist.clone());
        let (source, lyric) = (source_app.clone(), lyric_source.clone());
        let mut stepper = div().flex().flex_row().items_center().gap_2();
        stepper = stepper.child(button(
            "−",
            "current-offset-minus",
            ButtonStyle::Secondary,
            cx,
            {
                let (t, a, s, l) = (title.clone(), artist.clone(), source.clone(), lyric.clone());
                move |_, _, _, cx| {
                    crate::config::set_track_offset(
                        &t,
                        &a,
                        &s,
                        &l,
                        duration as f64 / 1000.0,
                        crate::config::normalize_track_offset(track_offset - 100),
                    );
                    cx.notify();
                }
            },
        ));
        stepper = stepper.child(
            div()
                .w(px(84.0))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .text_align(gpui_kit::TextAlign::Center)
                .text_size(px(12.0))
                .child(format!("{track_offset} ms")),
        );
        stepper = stepper.child(button(
            "+",
            "current-offset-plus",
            ButtonStyle::Secondary,
            cx,
            {
                let (t, a, s, l) = (title.clone(), artist.clone(), source.clone(), lyric.clone());
                move |_, _, _, cx| {
                    crate::config::set_track_offset(
                        &t,
                        &a,
                        &s,
                        &l,
                        duration as f64 / 1000.0,
                        crate::config::normalize_track_offset(track_offset + 100),
                    );
                    cx.notify();
                }
            },
        ));
        stepper = stepper.child(button(
            "恢复为 0",
            "current-offset-reset",
            ButtonStyle::Ghost,
            cx,
            {
                let (t, a, s, l) = (title.clone(), artist.clone(), source.clone(), lyric.clone());
                move |_, _, _, cx| {
                    crate::config::set_track_offset(
                        &t,
                        &a,
                        &s,
                        &l,
                        duration as f64 / 1000.0,
                        0,
                    );
                    cx.notify();
                }
            },
        ));

        current_card = current_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_4()
                .px_4()
                .py_3()
                .child(identity)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .items_end()
                        .child(summary)
                        .child(stepper),
                )
                .into_any_element(),
        );
    }
    col = col.child(current_card);

    // 已配置歌曲：搜索 / 来源 / 排序 / 列表 / 分页 / 清除
    let mut list_card = card_with(
        "已配置歌曲",
        "搜索、调整或删除按曲保存的歌词偏移；正数提前歌词，负数延后。",
        Some(badge(
            format!("{} 首", page.unfiltered_count),
            0x60A5FA,
        )),
    );
    const SOURCES: [(&str, &str); 6] = [
        ("全部来源", "All"),
        ("网易云", "Netease"),
        ("本地", "Local"),
        ("网易云播放器", "cloudmusic"),
        ("QQ 音乐播放器", "qqmusic"),
        ("Spotify", "spotify"),
    ];
    const SORTS: [(&str, TrackOffsetSort); 3] = [
        ("最近修改", TrackOffsetSort::Updated),
        ("标题", TrackOffsetSort::Title),
        ("偏移", TrackOffsetSort::Offset),
    ];
    let source_label = SOURCES
        .iter()
        .find(|(_, v)| *v == this.offset_source)
        .map(|(l, _)| *l)
        .unwrap_or("全部来源");
    let sort_label = SORTS
        .iter()
        .find(|(_, v)| *v == this.offset_sort)
        .map(|(l, _)| *l)
        .unwrap_or("最近修改");
    let dropdown = |id: &'static str, label: String| {
        div()
            .id(id)
            .flex_none()
            .w(px(120.0))
            .px_2p5()
            .py_1p5()
            .rounded(px(6.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
            .child(label)
            .child("▾")
    };
    let toolbar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_4()
        .py_3()
        .child(div().flex_1().min_w(px(160.0)).child(Input::new(&this.offset_search)))
        .child(
            dropdown("offset-source-dropdown", source_label.to_string())
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    let current = SOURCES
                        .iter()
                        .position(|(_, v)| *v == this.offset_source)
                        .unwrap_or(0);
                    this.offset_source = SOURCES[(current + 1) % SOURCES.len()].1.to_string();
                    this.offset_page = 1;
                    cx.notify();
                })),
        )
        .child(
            dropdown("offset-sort-dropdown", sort_label.to_string())
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    let current = SORTS
                        .iter()
                        .position(|(_, v)| *v == this.offset_sort)
                        .unwrap_or(0);
                    this.offset_sort = SORTS[(current + 1) % SORTS.len()].1;
                    this.offset_page = 1;
                    cx.notify();
                })),
        );
    list_card = list_card.child(toolbar.into_any_element());

    if page.entries.is_empty() {
        list_card = list_card.child(
            div()
                .px_4()
                .py_8()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.0))
                        .child(if page.unfiltered_count == 0 {
                            "还没有配置过单曲偏移"
                        } else {
                            "没有匹配的记录"
                        }),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child(if page.unfiltered_count == 0 {
                            "在上方当前歌曲处调整，或从托盘菜单修改偏移。"
                        } else {
                            "换个关键词或来源试试。"
                        }),
                )
                .into_any_element(),
        );
    } else {
        list_card = list_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(rgba(colors().card_border << 8 | 0x80))
                .text_size(px(10.0))
                .text_color(rgb(colors().text_sub))
                .child(div().flex_1().child("歌曲"))
                .child(div().w(px(90.0)).child("歌词来源"))
                .child(div().w(px(80.0)).child("偏移"))
                .child(div().w(px(90.0)).child("最近修改"))
                .child(div().w(px(150.0)).child("操作"))
                .into_any_element(),
        );
        for entry in &page.entries {
            let title = entry.title.clone();
            let artist = entry.artist.clone();
            let source_app = entry.source_app.clone();
            let lyric_source = entry.lyric_source.clone();
            let duration = entry.duration_seconds;
            let value = entry.offset_ms;
            let key = entry.key.clone();
            let mut actions = div().flex().flex_row().items_center().gap_1().w(px(150.0));
            actions = actions.child(button(
                "−",
                SharedString::new(format!("entry-minus-{key}")),
                ButtonStyle::Ghost,
                cx,
                {
                    let (t, a, s, l) = (
                        title.clone(),
                        artist.clone(),
                        source_app.clone(),
                        lyric_source.clone(),
                    );
                    move |_, _, _, cx| {
                        crate::config::set_track_offset(
                            &t,
                            &a,
                            &s,
                            &l,
                            duration,
                            crate::config::normalize_track_offset(value - 100),
                        );
                        cx.notify();
                    }
                },
            ));
            actions = actions.child(button(
                "+",
                SharedString::new(format!("entry-plus-{key}")),
                ButtonStyle::Ghost,
                cx,
                {
                    let (t, a, s, l) = (
                        title.clone(),
                        artist.clone(),
                        source_app.clone(),
                        lyric_source.clone(),
                    );
                    move |_, _, _, cx| {
                        crate::config::set_track_offset(
                            &t,
                            &a,
                            &s,
                            &l,
                            duration,
                            crate::config::normalize_track_offset(value + 100),
                        );
                        cx.notify();
                    }
                },
            ));
            actions = actions.child(button(
                "删除",
                SharedString::new(format!("entry-delete-{key}")),
                ButtonStyle::Danger,
                cx,
                move |_, _, _, cx| {
                    crate::config::delete_track_offset(&key);
                    cx.notify();
                },
            ));
            list_card = list_card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .min_h(px(50.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .child(if title.is_empty() {
                                        "未知歌曲".to_string()
                                    } else {
                                        title.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child(format!(
                                        "{} · {} · {}",
                                        if artist.is_empty() {
                                            "未知歌手"
                                        } else {
                                            &artist
                                        },
                                        source_name(&source_app),
                                        format_duration((duration * 1000.0) as u64)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .text_size(px(10.5))
                            .text_color(rgb(colors().text_sub))
                            .child(source_name(&lyric_source)),
                    )
                    .child(div().w(px(80.0)).text_size(px(11.0)).child(format_ms(value)))
                    .child(
                        div()
                            .w(px(90.0))
                            .text_size(px(10.0))
                            .text_color(rgb(colors().text_sub))
                            .child(relative_time(entry.updated_at)),
                    )
                    .child(actions)
                    .into_any_element(),
            );
        }
    }

    list_card = list_card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(rgba(colors().card_border << 8 | 0x80))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(button(
                        "上一页",
                        "offset-prev-page",
                        ButtonStyle::Ghost,
                        cx,
                        |this, _, _, cx| {
                            this.offset_page = this.offset_page.saturating_sub(1).max(1);
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(format!("{page_no} / {page_count}")),
                    )
                    .child(button(
                        "下一页",
                        "offset-next-page",
                        ButtonStyle::Ghost,
                        cx,
                        move |this, _, _, cx| {
                            this.offset_page = (this.offset_page + 1).min(page_count);
                            cx.notify();
                        },
                    )),
            )
            .child(button(
                "清除全部偏移",
                "offset-clear-all",
                ButtonStyle::Danger,
                cx,
                |_, _, _, cx| {
                    let _ = crate::config::save_track_offsets(Vec::new());
                    cx.notify();
                },
            ))
            .into_any_element(),
    );
    col = col.child(div().id("offset-records-scroll").w_full().overflow_x_scroll().child(list_card.min_w(px(720.0))));
    col.into_any_element()
}

// ============================================================================
// 高级
// ============================================================================

pub(crate) fn advanced_page(cx: &mut Context<SettingsWindow>) -> AnyElement {
    let mut col = root();

    let mut diagnostics = card(
        "诊断工具",
        "帮助排查播放同步、SMTC 时间轴与频谱相关问题。",
    );
    diagnostics = diagnostics.child(row(
        "SMTC 时间轴监视器",
        "打开临时监视窗口，关闭即停止运行。",
        button(
            "打开监视",
            "advanced-open-monitor",
            ButtonStyle::Secondary,
            cx,
            |_, _, _, cx| crate::monitor::toggle_window(cx),
        ),
    ));
    diagnostics = diagnostics.child(row(
        "频谱调试",
        "打开频谱调试窗口，实时查看参数与频谱表现。",
        button(
            "打开调试",
            "advanced-open-spectrum",
            ButtonStyle::Secondary,
            cx,
            |_, _, _, cx| crate::spectrum::toggle_debug_window(cx),
        ),
    ));
    col = col.child(diagnostics);

    let mut maintenance = card(
        "数据维护",
        "清除缓存不会删除应用设置或已保存的单曲偏移。",
    );
    maintenance = maintenance.child(row(
        "歌词与封面缓存",
        "清除后首次匹配歌词与封面可能稍慢。",
        button(
            "清除缓存",
            "advanced-clear-cache",
            ButtonStyle::Danger,
            cx,
            |_, _, _, _| crate::netease::clear_cache(),
        ),
    ));
    col = col.child(maintenance);
    col.into_any_element()
}
