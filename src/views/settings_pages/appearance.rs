//! 显示与外观 / 文字与颜色 / 主题与色板 / 显示器 页面（agent/appearance）。
//!
//! 外观选项写回持久配置并推进 revision；仅折叠、下拉与演示状态保留在会话内。

use gpui_kit::StatefulInteractiveElement;
use gpui_kit::component::{button::{Button, ButtonVariants}, switch::Switch, Sizable};
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::AppContext;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, rgb, rgba, App, Context, Entity, FontWeight, IntoElement, InteractiveElement,
    ParentElement, Styled, TextAlign,
};

use crate::settings::{self, SettingsWindow, SwitchState};

// ============================================================================
// 页内快照：外观字段读取持久配置，折叠与演示字段仅属于当前会话
// ============================================================================

#[derive(Clone, Copy)]
struct LocalAppearance {
    x_anchor: i32,
    y_anchor: i32,
    blur: i32,
    brightness: i32,
    opacity: i32,
    alignment: &'static str,
    cover_position: &'static str,
    text_shadow: bool,
    advanced_open: bool,
    background_open: bool,
}

impl Default for LocalAppearance {
    fn default() -> Self {
        Self {
            x_anchor: 0,
            y_anchor: 50,
            blur: 24,
            brightness: 20,
            opacity: 65,
            alignment: "Left",
            cover_position: "Left",
            text_shadow: true,
            // 预览模式可用 TL_PREVIEW_ADVANCED_OPEN=1 直接展开「高级尺寸微调」，便于截图核对。
            advanced_open: std::env::var_os("TL_PREVIEW_ADVANCED_OPEN").is_some(),
            background_open: false,
        }
    }
}

fn local_state() -> &'static Mutex<LocalAppearance> {
    static STATE: OnceLock<Mutex<LocalAppearance>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LocalAppearance::default()))
}

fn local_read() -> LocalAppearance {
    let mut state = *local_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    crate::config::peek(|c| {
        let a = &c.appearance;
        state.x_anchor = a.x_anchor; state.y_anchor = a.y_anchor;
        state.blur = a.blur; state.brightness = a.brightness; state.opacity = a.opacity;
        state.alignment = match a.alignment.as_str() { "Center" => "Center", "Right" => "Right", _ => "Left" };
        state.cover_position = if a.cover_position == "Right" { "Right" } else { "Left" };
        state.text_shadow = a.text_shadow;
    });
    state
}

fn local_write(f: impl FnOnce(&mut LocalAppearance)) {
    let mut state = local_read();
    f(&mut state);
    *local_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = state;
    crate::config::with(false, |c| {
        c.appearance = crate::config::Appearance { x_anchor: state.x_anchor, y_anchor: state.y_anchor,
            blur: state.blur, brightness: state.brightness, opacity: state.opacity,
            alignment: state.alignment.into(), cover_position: state.cover_position.into(), text_shadow: state.text_shadow };
    });
}

fn set_x_anchor(v: f32) {
    local_write(|l| l.x_anchor = v.round() as i32);
}
fn set_y_anchor(v: f32) {
    local_write(|l| l.y_anchor = v.round() as i32);
}
fn set_blur(v: f32) {
    local_write(|l| l.blur = v.round() as i32);
}
fn set_brightness(v: f32) {
    local_write(|l| l.brightness = v.round() as i32);
}
fn set_opacity(v: f32) {
    local_write(|l| l.opacity = v.round() as i32);
}
fn set_bg_opacity(v: f32) {
    crate::config::with(false, |c| c.background_opacity = v);
}
fn set_cover_gap(v: f32) {
    crate::config::with(false, |c| c.cover_gap = v);
}

// ============================================================================
// 滑杆：尺寸/材质滑杆使用 gpui-kit 原生 Slider（白色拇指），懒创建一次。
// ============================================================================

fn build_appearance_controls(cx: &mut Context<SettingsWindow>) -> settings::PageSliders {
    let mut make = |min: f32, max: f32, step: f32, initial: f32, apply: fn(f32)| {
        let state = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(initial)
        });
        cx.subscribe(&state, move |_, _, event: &SliderEvent, cx| {
            if let Some(value) = settings::slider_value(event) {
                apply(value);
                cx.notify();
            }
        })
        .detach();
        state
    };
    let cfg = crate::config::peek(|c| (c.background_opacity, c.cover_gap));
    let local = local_read();
    settings::PageSliders {
        x_anchor: make(0.0, 100.0, 1.0, local.x_anchor as f32, set_x_anchor),
        y_anchor: make(0.0, 100.0, 1.0, local.y_anchor as f32, set_y_anchor),
        blur: make(0.0, 64.0, 1.0, local.blur as f32, set_blur),
        brightness: make(0.0, 100.0, 1.0, local.brightness as f32, set_brightness),
        opacity: make(0.0, 100.0, 1.0, local.opacity as f32, set_opacity),
        background_opacity: make(0.0, 1.0, 0.05, cfg.0, set_bg_opacity),
        cover_gap: make(0.0, 240.0, 1.0, cfg.1, set_cover_gap),
    }
}

// ============================================================================
// 视觉控件
// ============================================================================

use super::{card_base, section_head, setting_row};

/// 双栏布局下左侧设置列的固定宽度；窗口宽度变化只作用于右侧演示卡片。
const DISPLAY_SETTINGS_WIDTH: f32 = 520.0;

#[track_caller]
fn ghost_button(label: &'static str, cx: &mut Context<SettingsWindow>, on_click: Arc<dyn Fn() + Send + Sync>) -> gpui_kit::AnyElement {
    let location = std::panic::Location::caller();
    Button::new(gpui_kit::SharedString::new(format!("appearance-{}-{label}", location.line()))).label(crate::i18n::text(label)).ghost()
        .on_click(cx.listener(move |_, _, _, cx| {on_click(); cx.notify();})).into_any_element()
}

/// 尺寸读数的一小段：标签 + 高亮数值，换行时作为整体移动。
fn metric(label: &'static str, value: String) -> gpui_kit::AnyElement {
    let c = settings::colors();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .whitespace_nowrap()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(crate::i18n::text(label)),
        )
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(c.text_main))
                .child(value),
        )
        .into_any_element()
}

fn switch_row(label: &'static str, desc: &'static str, state: SwitchState, cx: &mut Context<SettingsWindow>, on_toggle: Arc<dyn Fn() + Send + Sync>) -> gpui_kit::AnyElement {
    setting_row(label, desc,
        Switch::new(gpui_kit::SharedString::new(format!("appearance-switch-{label}"))).checked(state.is_on()).accessibility_label(crate::i18n::text(label))
            .on_change(cx.listener(move |_, _, _, cx| {on_toggle(); cx.notify();})).into_any_element())
}

fn segmented_row<T>(
    label: &'static str,
    desc: &'static str,
    options: Vec<(&'static str, T)>,
    current: &T,
    cx: &mut Context<SettingsWindow>,
    on_select: Arc<dyn Fn(T) + Send + Sync>,
) -> gpui_kit::AnyElement
where
    T: PartialEq + Clone + Send + Sync + 'static,
{
    let c = settings::colors();
    let mut group = div()
        .flex()
        .flex_row()
        .items_center()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(c.bg))
        .border_1()
        .border_color(rgb(c.card_border));
    for (display, value) in options {
        let selected = current == &value;
        let on_select = on_select.clone();
        group = group.child(super::selectable_item(
            format!("appearance-segment-{label}-{display}"),
            crate::i18n::text(display),
            if selected { super::RadioMark::Selected } else { super::RadioMark::Unselected },
            super::ItemBorder::Borderless,
            cx,
            move |_, _, cx| {
                on_select(value.clone());
                cx.notify();
            },
        ));
    }
    setting_row(label, desc, group.into_any_element())
}

/// 可展开选项列表；选择后即时生效并收起。
fn dropdown_row(
    label: &'static str,
    mut options: Vec<(String, String)>,
    current: &String,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsWindow>,
    on_select: Arc<dyn Fn(String) + Send + Sync>,
) -> gpui_kit::AnyElement {
    if !options.iter().any(|(_, value)| value == current) {
        options.push((current.clone(), current.clone()));
    }
    let control = super::choice(label, options, Some(current), 176.0, window, cx,
        move |value, _| on_select(value));
    setting_row(label, "选择即时生效", control)
}

fn slider_row(
    label: &'static str,
    desc: &'static str,
    value: String,
    slider: &Entity<SliderState>,
) -> gpui_kit::AnyElement {
    setting_row(
        label,
        desc,
        div()
            .w(px(300.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                Slider::new(slider)
                    .bg(rgb(0x52525B))
                    .text_color(rgb(0xFFFFFF)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(58.0))
                    .text_align(TextAlign::Right)
                    .text_size(px(12.0))
                    .child(value),
            )
            .into_any_element(),
    )
}

/// 折叠区标题的展开状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SectionState {
    Expanded,
    Collapsed,
}

fn collapsed_header(
    title: &'static str,
    summary: String,
    state: SectionState,
    cx: &mut Context<SettingsWindow>,
    on_toggle: Arc<dyn Fn() + Send + Sync>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let click_toggle = on_toggle.clone();
    let key_toggle = on_toggle;
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .id(gpui_kit::SharedString::new(format!("appearance-section-{title}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(
            cx.listener(move |_, _, _, cx| {
                click_toggle();
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |_, ev: &gpui_kit::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_toggle();
                cx.notify();
            }
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_size(px(12.0)).child(crate::i18n::text(title)))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(summary),
                ),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(if state == SectionState::Expanded { "⌃" } else { "⌄" }.to_string()),
        )
        .into_any_element()
}

fn color_swatch(value: &str, size: f32) -> gpui_kit::AnyElement {
    let normalized = crate::config::normalize_hex_color(value)
        .unwrap_or_else(|| "#FF808080".to_string());
    div()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgba(settings::colors().card_border << 8 | 0xFF))
        .bg(settings::parse_hex_rgb(&normalized))
        .into_any_element()
}

// ============================================================================
// 显示与外观
// ============================================================================

/// 显示与外观：模式选择、尺寸/位置/播放面板、模式演示、布局与文字样式。
pub(crate) fn appearance_page(
    this: &mut SettingsWindow,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let cfg = crate::config::peek(|c| c.clone());
    let local = local_read();
    // 原版 settings.css：视口 <1100px 时模式演示与设置列改为单列，<720px 时行/模式卡片再堆叠。
    // 内容宽口径：1100 - 220（侧栏）- 56（横向内边距）= 824；720 与全局窄布局阈值一致。
    let display_narrow = this.content_width() < 824.0;
    let page_narrow = this.content_width() < settings::LAYOUT_NARROW_CONTENT;
    let sliders = this.appearance_controls(cx, build_appearance_controls);
    let layout_scale = cfg.layout_scale_percent();
    this.sync_overlay_scale(layout_scale as f32, window, cx);
    let scale_f = layout_scale as f32 / 100.0;

    let mut col = div().flex().flex_col().gap(px(16.0));

    // 顶部提示条：原版 .live-note（muted 底、11px 文案、幽灵按钮）
    col = col.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .min_h(px(52.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(rgba(c.card_border << 8 | 0xFF))
            .bg(rgba(c.sidebar_item_hover))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(c.text_main))
                            .child(crate::i18n::text("设置即时生效")),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text("请直接查看歌词窗口，真实效果会随参数同步更新。")),
                    ),
            )
            .child(ghost_button(
                "显示歌词窗口",
                cx,
                Arc::new(|| {
                    crate::playback_state::LYRICS_VISIBLE.store(true, std::sync::atomic::Ordering::SeqCst);
                    crate::config::with(true, |cfg| cfg.lyrics_visible = true);
                }),
            )),
    );

    // 显示方式 + 模式演示（左右两栏）
    let mode_card = |title: &'static str,
                         desc: &'static str,
                         badge: &'static str,
                         selected: bool,
                         cx: &mut Context<SettingsWindow>,
                         on_select: Arc<dyn Fn() + Send + Sync>| {
        let invoke = on_select.clone();
        let key_select = on_select.clone();
        let owner = cx.weak_entity();
        let taskbar = badge == "任务栏";
        let mut diagram = div()
            .relative()
            .flex_none()
            .w(px(72.0))
            .h(px(48.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgba(c.card_border << 8 | 0xCC))
            .bg(rgb(c.bg));
        if taskbar {
            diagram = diagram
                .child(
                    div()
                        .absolute()
                        .left(px(6.0))
                        .top(px(6.0))
                        .right(px(6.0))
                        .h(px(8.0))
                        .rounded(px(2.0))
                        .bg(rgba(c.card_border << 8 | 0xCC)),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(12.0))
                        .bg(rgba(c.card_border << 8 | 0x99))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .px(px(7.0))
                        .child(div().w(px(8.0)).h(px(8.0)).rounded(px(2.0)).bg(rgb(c.text_sub)))
                        .child(div().flex_1().h(px(4.0)).rounded(px(2.0)).bg(rgb(c.text_sub))),
                );
        } else {
            diagram = diagram.child(
                div()
                    .absolute()
                    .left(px(10.0))
                    .right(px(10.0))
                    .top(px(9.0))
                    .bottom(px(9.0))
                    .rounded(px(5.0))
                    .bg(rgba(c.card_border << 8 | 0x99))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(3.0))
                    .px(px(7.0))
                    .child(div().w_full().h(px(4.0)).rounded(px(2.0)).bg(rgb(c.text_sub)))
                    .child(div().w(px(28.0)).h(px(3.0)).rounded(px(2.0)).bg(rgba(c.text_sub << 8 | 0x99))),
            );
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(14.0))
            .flex_1()
            .min_w_0()
            .min_h(px(96.0))
            .p(px(14.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(if selected {
                rgba(c.toggle_on << 8 | 0x8C)
            } else {
                rgba(c.card_border << 8 | 0xFF)
            })
            .bg(if selected {
                rgba(c.sidebar_item_hover)
            } else {
                rgb(c.card_bg)
            })
            .cursor_pointer()
            .when(!selected, |s| s.hover(|s| s.bg(rgba(c.sidebar_item_hover))))
            .id(gpui_kit::SharedString::new(format!("appearance-mode-{title}")))
            .role(gpui_kit::Role::Button)
            .aria_label(crate::i18n::text(title))
            .on_a11y_action(gpui_kit::AccessibleAction::Click, move |_, _, cx| {
                invoke();
                let _ = owner.update(cx, |_, cx| cx.notify());
            })
            .tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click(
                cx.listener(move |_, _, _, cx| {
                    on_select();
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |_, ev: &gpui_kit::KeyDownEvent, window, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    key_select();
                    cx.notify();
                }
            }))
            .child(diagram)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::text(title)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text(desc)),
                    ),
            )
            .child(super::radio_dot(if selected { super::RadioMark::Selected } else { super::RadioMark::Unselected }))
    };

    // 左侧设置列固定宽度：窗口横向缩放时只让右侧「模式演示」吸收宽度变化，
    // 避免滑杆行、说明文字在缩放过程中换行。
    let mut left_col = div().flex().flex_col().gap_3().min_w_0()
        .when(display_narrow, |d| d.w_full())
        .when(!display_narrow, |d| d.w(px(DISPLAY_SETTINGS_WIDTH)).flex_none());

    col = col.child(
        card_base().flex().flex_col().gap_3().child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .child(section_head(
                    "显示方式",
                    "选择歌词显示的位置，调整当前模式的尺寸、交互与外观。",
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(c.text_sub))
                                .child(crate::i18n::text("模式设置分别保留")),
                        )
                        .child(ghost_button(
                            "恢复此模式默认",
                            cx,
                            Arc::new(|| {
                                crate::config::with(true, |cfg| {
                                    if cfg.floating_mode {
                                        cfg.floating_width = crate::config::default_floating_width();
                                        cfg.set_layout_scale_percent(100);
                                        cfg.enable_floating_control_panel = true;
                                        cfg.show_floating_background = false;
                                        cfg.floating_locked = false;
                                        cfg.floating_pos = None;
                                        cfg.floating_display_positions.clear();
                                        cfg.floating_window_layer = None;
                                        let defaults = crate::config::Config::default();
                                        cfg.floating_panel_blur = defaults.floating_panel_blur;
                                        cfg.floating_panel_brightness = defaults.floating_panel_brightness;
                                        cfg.floating_panel_opacity = defaults.floating_panel_opacity;
                                        return;
                                    } else {
                                        cfg.overlay_width = 420;
                                        cfg.scale_percent = 100;
                                        cfg.taskbar_avoidance_enabled = true;
                                    }
                                    cfg.enable_control_panel = true;
                                    cfg.control_panel_trigger_method = "Click".into();
                                    cfg.control_panel_trigger_cover = true;
                                    cfg.control_panel_trigger_lyrics = false;
                                    cfg.normalize_control_panel_triggers();
                                });
                            }),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .when(page_narrow, |d| d.flex_col()).when(!page_narrow, |d| d.flex_row())
                .gap_3()
                .child(mode_card(
                    "任务栏嵌入",
                    "融入任务栏，随时看见歌词",
                    "任务栏",
                    !cfg.floating_mode,
                    cx,
                    Arc::new(|| {
                        crate::playback_state::FLOATING_MODE.store(false, std::sync::atomic::Ordering::SeqCst);
                        crate::config::with(true, |cfg| cfg.floating_mode = false);
                    }),
                ))
                .child(mode_card(
                    "悬浮窗口",
                    "独立显示，自由摆放与调整",
                    "浮窗",
                    cfg.floating_mode,
                    cx,
                    Arc::new(|| {
                        crate::playback_state::FLOATING_MODE.store(true, std::sync::atomic::Ordering::SeqCst);
                        crate::config::with(true, |cfg| cfg.floating_mode = true);
                    }),
                )),
        ),
    );

    // 尺寸
    let mut size_card = card_base().flex().flex_col().gap_2().child(
        div()
            .text_size(px(13.0))
            .child(crate::i18n::text("尺寸")),
    );
    if !cfg.floating_mode {
        size_card = size_card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .w(px(150.0))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_size(px(12.0)).child(crate::i18n::text("窗口长度")))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(c.text_sub))
                                .child(crate::i18n::text("横向任务栏调整宽度")),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            this.overlay_width_control()
                                .bg(rgb(0x52525B))
                                .text_color(rgb(0xFFFFFF)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(58.0))
                        .text_align(TextAlign::Right)
                        .text_size(px(12.0))
                        .child(format!("{} px", cfg.overlay_width)),
                ),
        );
    }
    if cfg.floating_mode {
        size_card = size_card.child(settings::stepper_row(
            "浮窗宽度",
            "悬浮窗口模式的宽度",
            format!("{} px", cfg.floating_width),
            |cfg| cfg.floating_width = (cfg.floating_width - 20).max(100),
            |cfg| cfg.floating_width = (cfg.floating_width + 20).min(2000),
        ));
    }
    size_card = size_card.child(
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .w(px(150.0))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(12.0)).child(crate::i18n::text("整体缩放")))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text("字号、封面与间距同步缩放")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        this.overlay_scale_control()
                                            .bg(rgb(0x52525B))
                                            .text_color(rgb(0xFFFFFF)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(58.0))
                                    .text_align(TextAlign::Right)
                                    .text_size(px(12.0))
                                    .child(format!("{layout_scale}%")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(metric("字号", format!("{:.0} px", cfg.font_size * scale_f)))
                                    .child(metric("封面", format!("{:.0} px", cfg.cover_size * scale_f)))
                                    .child(metric("间距", format!("{:.0} px", cfg.cover_gap * scale_f))),
                            )
                            .child(
                                Button::new("appearance-reset-layout-scale")
                                    .label(crate::i18n::text("重置100"))
                                    .small()
                                    .rounded(px(6.0))
                                    .bg(rgba(c.sidebar_item_hover))
                                    .border_1()
                                    .border_color(rgba(c.card_border << 8 | 0xFF))
                                    .text_color(rgb(c.text_main))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        crate::playback_state::SCALE_PERCENT.store(100, std::sync::atomic::Ordering::SeqCst);
                                        crate::config::with(true, |cfg| cfg.set_layout_scale_percent(100));
                                        cx.notify();
                                    })),
                            ),
                    ),
            ),
    );
    size_card = size_card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(rgba(c.card_border << 8 | 0x80))
            .pt_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(12.0)).child(crate::i18n::text("高级尺寸微调")))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text("字号 14 / 封面 34 / 间距 8；在整体缩放前生效")),
                    ),
            )
            .child(ghost_button(
                if local.advanced_open { "收起" } else { "展开" },
                cx,
                Arc::new(|| local_write(|l| l.advanced_open = !l.advanced_open)),
            )),
    );
    if local.advanced_open {
        size_card = size_card
            .child(settings::stepper_row(
                "基础字号",
                "范围 6 - 96 px",
                format!("{:.1} px", cfg.font_size),
                |cfg| cfg.font_size = (cfg.font_size - 0.5).max(6.0),
                |cfg| cfg.font_size = (cfg.font_size + 0.5).min(96.0),
            ))
            .child(settings::stepper_row(
                "基础封面大小",
                "范围 12 - 200 px",
                format!("{:.0} px", cfg.cover_size),
                |cfg| cfg.cover_size = (cfg.cover_size - 1.0).max(12.0),
                |cfg| cfg.cover_size = (cfg.cover_size + 1.0).min(200.0),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .w(px(150.0))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_size(px(12.0)).child(crate::i18n::text("基础封面间距")))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(c.text_sub))
                                    .child(crate::i18n::text("缩放前封面与歌词的距离")),
                            ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Slider::new(&sliders.cover_gap)
                                .bg(rgb(0x52525B))
                                .text_color(rgb(0xFFFFFF)),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(58.0))
                            .text_align(TextAlign::Right)
                            .text_size(px(12.0))
                            .child(format!("{:.0} px", cfg.cover_gap)),
                    ),
            )
            .child(settings::stepper_row(
                "基础封面圆角",
                "不超过封面大小的一半",
                format!("{:.0} px", cfg.cover_radius),
                |cfg| cfg.cover_radius = (cfg.cover_radius - 1.0).max(0.0),
                |cfg| cfg.cover_radius = (cfg.cover_radius + 1.0).min(100.0),
            ));
    }
    left_col = left_col.child(size_card);

    // 位置
    let mut position_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(13.0)).child(crate::i18n::text("位置")));
    if !cfg.floating_mode {
        position_card = position_card.child(switch_row(
            "自动避让任务栏图标",
            "歌词自动避开任务栏已占用区域",
            if cfg.taskbar_avoidance_enabled { SwitchState::On } else { SwitchState::Off },
            cx,
            Arc::new(|| {
                crate::config::with(true, |cfg| {
                    cfg.taskbar_avoidance_enabled = !cfg.taskbar_avoidance_enabled
                })
            }),
        ));
        position_card = position_card.child(slider_row(
            "水平锚点",
            "任务栏横向起点",
            format!("{}%", local.x_anchor),
            &sliders.x_anchor,
        ));
        position_card = position_card.child(slider_row(
            "垂直锚点",
            "任务栏纵向位置",
            format!("{}%", local.y_anchor),
            &sliders.y_anchor,
        ));
    }
    if cfg.floating_mode {
        position_card = position_card.child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(crate::i18n::text("悬浮窗口按住歌词区拖动摆放，位置自动记住。")),
        );
    }
    left_col = left_col.child(position_card);

    // 播放控制面板
    let mut panel_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(13.0)).child(crate::i18n::text("播放控制面板")));
    if cfg.floating_mode {
        use crate::config::FloatingWindowLayer;
        panel_card = panel_card
            .child(switch_row("启用播放控制面板", "悬停时显示播放控件。", if cfg.enable_floating_control_panel { SwitchState::On } else { SwitchState::Off }, cx,
                Arc::new(|| crate::config::with(false, |c| c.enable_floating_control_panel = !c.enable_floating_control_panel))))
            .child(switch_row("锁定悬浮窗口", "锁定后鼠标可穿透歌词区域。", if cfg.floating_locked { SwitchState::On } else { SwitchState::Off }, cx,
                Arc::new(|| crate::config::with(false, |c| c.floating_locked = !c.floating_locked))))
            .child(switch_row("始终显示悬浮背景", "收起播放控件后也保留背景。", if cfg.show_floating_background { SwitchState::On } else { SwitchState::Off }, cx,
                Arc::new(|| crate::config::with(false, |c| c.show_floating_background = !c.show_floating_background))))
            .child(setting_row("悬浮窗口层级", "选择悬浮歌词覆盖的窗口范围。", super::choice(
                "悬浮窗口层级",
                [("桌面", FloatingWindowLayer::Desktop), ("普通窗口", FloatingWindowLayer::Window), ("全屏窗口", FloatingWindowLayer::Fullscreen)],
                Some(&cfg.floating_layer()), 150.0, window, cx,
                |layer, _| crate::config::with(false, |c| c.floating_window_layer = Some(layer)),
            )))
            .child(settings::stepper_row("模糊", "悬浮面板背景模糊半径", format!("{:.0}px", cfg.floating_panel_blur),
                |c| c.floating_panel_blur = (c.floating_panel_blur - 2.0).max(0.0),
                |c| c.floating_panel_blur = (c.floating_panel_blur + 2.0).min(64.0)))
            .child(settings::stepper_row("亮度", "悬浮面板背景亮度", format!("{:.0}%", cfg.floating_panel_brightness * 100.0),
                |c| c.floating_panel_brightness = (c.floating_panel_brightness - 0.05).max(0.0),
                |c| c.floating_panel_brightness = (c.floating_panel_brightness + 0.05).min(1.0)))
            .child(settings::stepper_row("不透明度", "悬浮面板底色不透明度", format!("{:.0}%", cfg.floating_panel_opacity * 100.0),
                |c| c.floating_panel_opacity = (c.floating_panel_opacity - 0.05).max(0.0),
                |c| c.floating_panel_opacity = (c.floating_panel_opacity + 0.05).min(1.0)));
    } else {
        panel_card = panel_card.child(switch_row(
            "启用播放控制面板",
            "点击或悬停歌词时展开播放控制",
            if cfg.enable_control_panel { SwitchState::On } else { SwitchState::Off },
            cx,
            Arc::new(|| {
                crate::config::with(false, |cfg| {
                    cfg.enable_control_panel = !cfg.enable_control_panel;
                    cfg.normalize_control_panel_triggers();
                })
            }),
        ));
        panel_card = panel_card.child(segmented_row(
            "触发方式",
            "点击 / 悬停",
            vec![("点击", "Click".to_string()), ("悬停", "Hover".to_string())],
            &cfg.control_panel_trigger_method,
            cx,
            Arc::new(|v: String| {
                crate::config::with(false, |cfg| {
                    cfg.control_panel_trigger_method = v;
                    cfg.normalize_control_panel_triggers();
                })
            }),
        ));
        let cover_trigger = cfg.control_panel_trigger_cover;
        let lyrics_trigger = cfg.control_panel_trigger_lyrics;
        let mut chips = div().flex().flex_row().gap_2();
        for (label, checked, is_cover) in [
            ("封面", cover_trigger, true),
            ("歌词", lyrics_trigger, false),
        ] {
            chips = chips.child(super::selectable_item(
                format!("panel-trigger-{is_cover}"),
                format!("{}  {}", if checked { "☑" } else { "☐" }, label),
                if checked { super::RadioMark::Selected } else { super::RadioMark::Unselected },
                super::ItemBorder::Bordered,
                cx,
                move |_, _, cx| {
                    crate::config::with(false, |cfg| {
                        if is_cover {
                            cfg.control_panel_trigger_cover = !cfg.control_panel_trigger_cover;
                        } else {
                            cfg.control_panel_trigger_lyrics =
                                !cfg.control_panel_trigger_lyrics;
                        }
                        cfg.normalize_control_panel_triggers();
                    });
                    cx.notify();
                },
            ));
        }
        panel_card = panel_card.child(setting_row(
            "触发区域",
            "至少保留一个触发区域",
            chips.into_any_element(),
        ));
        panel_card = panel_card.child(slider_row(
            "模糊",
            "控制面板背景模糊半径",
            format!("{}px", local.blur),
            &sliders.blur,
        ));
        panel_card = panel_card.child(slider_row(
            "亮度",
            "控制面板背景亮度",
            format!("{}%", local.brightness),
            &sliders.brightness,
        ));
        panel_card = panel_card.child(slider_row(
            "不透明度",
            "控制面板底色不透明度",
            format!("{}%", local.opacity),
            &sliders.opacity,
        ));
    }
    left_col = left_col.child(panel_card);

    // 歌词背景与边框（折叠入口）
    let mut bg_card = card_base().flex().flex_col().gap_1();
    bg_card = bg_card.child(collapsed_header(
        "歌词背景与边框",
        format!(
            "背景{} · 边框{}",
            if cfg.show_background { "开" } else { "关" },
            if cfg.show_border { "开" } else { "关" }
        ),
        if local.background_open { SectionState::Expanded } else { SectionState::Collapsed },
        cx,
        Arc::new(|| local_write(|l| l.background_open = !l.background_open)),
    ));
    if local.background_open {
        bg_card = bg_card
            .child(switch_row(
                "显示背景",
                "歌词区域加半透明底色面板",
                if cfg.show_background { SwitchState::On } else { SwitchState::Off },
                cx,
                Arc::new(|| {
                    crate::config::with(true, |cfg| cfg.show_background = !cfg.show_background)
                }),
            ))
            .child(slider_row(
                "背景不透明度",
                "底色深浅",
                format!("{:.0}%", cfg.background_opacity * 100.0),
                &sliders.background_opacity,
            ))
            .child(switch_row(
                "显示边框",
                "歌词区域加 1px 描边",
                if cfg.show_border { SwitchState::On } else { SwitchState::Off },
                cx,
                Arc::new(|| {
                    crate::config::with(true, |cfg| cfg.show_border = !cfg.show_border)
                }),
            ));
    }
    left_col = left_col.child(bg_card);

    // Stream the unmodified original GIF, then hold the final frame until replay.
    let demo = this.demo_preview();
    // 原版 .display-preview-stage 固定 8:5，视频以 contain 方式内嵌。
    let aspect = 8.0 / 5.0;
    let preview = card_base().flex().flex_col().gap_3()
        .w_full()
        .child(div().text_size(px(13.0)).child(crate::i18n::text("模式演示")))
        .child(div().w_full().aspect_ratio(aspect).rounded(px(7.0)).overflow_hidden()
            .bg(rgb(0x101013)).child(demo))
        .child(div().flex().flex_wrap().justify_between().gap_2()
            .child(div().text_size(px(12.0)).child(crate::i18n::text(if cfg.floating_mode { "悬浮窗口" } else { "任务栏嵌入" })))
            .child(div().id("demo-replay").cursor_pointer().px_2().py_1().rounded(px(6.0)).border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF)).text_size(px(11.0)).child(crate::i18n::text("⟳ 重播演示"))
                .tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(|this, _, window, cx| { this.replay_demo(window, cx); }))
                .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        this.replay_demo(window, cx);
                    }
                })))
        .child(div().text_size(px(11.0)).text_color(rgb(c.text_sub))
            .child(crate::i18n::text("打开页面或切换模式时播放一次；演示使用固定示例，实际效果请查看歌词窗口。"))));
    let section = std::rc::Rc::new(std::cell::Cell::new(None));
    let measure = section.clone();
    let preview = if display_narrow { preview.into_any_element() } else {
        // 右侧演示卡片吸收窗口宽度变化，左侧设置列保持固定宽度。
        div().flex_1().min_w_0().child(
            crate::sticky::Sticky { child: preview.into_any_element(), scroll: this.scroll().clone(), section }
                .into_any_element(),
        ).into_any_element()
    };
    let mut layout_row = div().relative().flex()
        .when(display_narrow, |d| d.flex_col()).when(!display_narrow, |d| d.flex_row())
        .gap_3().items_start()
        .child(gpui_kit::canvas(move |bounds, _, _| measure.set(Some(bounds)), |_, _, _, _| {}).absolute().inset_0());
    // 原版单列布局把模式演示放到最上方（CSS `grid-row: 1`）。
    if display_narrow {
        layout_row = layout_row.child(preview).child(left_col);
    } else {
        layout_row = layout_row.child(left_col).child(preview);
    }
    col = col.child(layout_row);



    // 歌词布局
    let mut layout_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(section_head(
            "歌词布局",
            "两种显示模式共用行数、对齐与封面布局。",
        ));
    layout_card = layout_card.child(segmented_row(
        "歌词行数",
        "双行 = 当前行 + 下一行/翻译",
        vec![("双行", false), ("单行", true)],
        &cfg.single_line,
        cx,
        Arc::new(|v: bool| crate::config::with(true, |cfg| cfg.single_line = v)),
    ));
    layout_card = layout_card.child(segmented_row(
        "歌词对齐",
        "左/上、居中、右/下",
        vec![
            ("左 / 上", "Left"),
            ("居中", "Center"),
            ("右 / 下", "Right"),
        ],
        &local.alignment,
        cx,
        Arc::new(|v: &'static str| local_write(|l| l.alignment = v)),
    ));
    let cover_value = if !cfg.show_cover {
        "Hidden"
    } else {
        local.cover_position
    };
    layout_card = layout_card.child(segmented_row(
        "封面",
        "隐藏 / 左侧上方 / 右侧下方",
        vec![
            ("隐藏", "Hidden"),
            ("左侧上方", "Left"),
            ("右侧下方", "Right"),
        ],
        &cover_value,
        cx,
        Arc::new(|v: &'static str| {
            crate::config::with(true, |cfg| cfg.show_cover = v != "Hidden");
            local_write(|l| {
                if v != "Hidden" {
                    l.cover_position = v;
                }
            });
        }),
    ));
    col = col.child(layout_card);

    // 文字样式
    let color_mode = cfg.foreground_color_mode.clone();
    let swatch_value = if color_mode == "Custom" {
        cfg.foreground_color.clone()
    } else {
        "#FFFFFF".to_string()
    };
    let app: &App = cx;
    let typed_color = this.input_value(settings::SettingsInput::Color, app).to_string();
    let mut text_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(section_head(
            "文字样式",
            "字体、字重与颜色在复杂背景下的可读性。",
        ));
    text_card = text_card.child(dropdown_row(
        "字体",
        vec![
            ("思源黑体（内置）".to_string(), "Source Han Sans SC".to_string()),
            ("微软雅黑 UI".to_string(), "Microsoft YaHei UI".to_string()),
            ("微软雅黑".to_string(), "Microsoft YaHei".to_string()),
            ("Segoe UI".to_string(), "Segoe UI".to_string()),
            ("Consolas".to_string(), "Consolas".to_string()),
        ],
        &cfg.font_family,
        window,
        cx,
        Arc::new(|v: String| {
            crate::fonts::set_family(&v);
            crate::config::with(false, |cfg| cfg.font_family = v);
        }),
    ));
    text_card = text_card.child(dropdown_row(
        "字重",
        vec![
            ("细体".to_string(), "Light".to_string()),
            ("常规".to_string(), "Normal".to_string()),
            ("中等".to_string(), "Medium".to_string()),
            ("半粗".to_string(), "SemiBold".to_string()),
            ("粗体".to_string(), "Bold".to_string()),
        ],
        &cfg.font_weight,
        window,
        cx,
        Arc::new(|v: String| crate::config::with(false, |cfg| cfg.font_weight = v)),
    ));
    text_card = text_card.child(dropdown_row(
        "文字颜色",
        vec![
            ("跟随系统".to_string(), "System".to_string()),
            ("跟随背景".to_string(), "Background".to_string()),
            ("深色".to_string(), "Dark".to_string()),
            ("浅色".to_string(), "Light".to_string()),
            ("自定义".to_string(), "Custom".to_string()),
        ],
        &color_mode,
        window,
        cx,
        Arc::new(|v: String| {
            crate::config::with(false, |cfg| {
                cfg.foreground_color_mode = v;
                if cfg.foreground_color_mode == "Light" {
                    cfg.foreground_color = "#FFFFFFFF".into();
                } else if cfg.foreground_color_mode == "Dark" {
                    cfg.foreground_color = "#FF111827".into();
                }
            });
        }),
    ));
    text_card = text_card.child(
        setting_row(
            "自定义颜色",
            "#RGB / #RRGGBB / #AARRGGBB，合法输入立即保存",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(this.input(settings::SettingsInput::Color).w(px(190.0)))
                .child(color_swatch(&swatch_value, 22.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text(format!(
                            "{} {}",
                            typed_color,
                            if crate::config::normalize_hex_color(&typed_color).is_some() {
                                ""
                            } else {
                                "（格式无效）"
                            }
                        ))),
                )
                .into_any_element(),
        ),
    );
    text_card = text_card.child(switch_row(
        "文字阴影",
        "在复杂背景上增强歌词轮廓",
        if local.text_shadow { SwitchState::On } else { SwitchState::Off },
        cx,
        Arc::new(|| local_write(|l| l.text_shadow = !l.text_shadow)),
    ));
    col = col.child(text_card);

    col.into_any_element()
}

// ============================================================================
// 文字与颜色
// ============================================================================

/// 文字与颜色：字体家族、字重、前景色模式、自定义 hex 与预设色板。
pub(crate) fn typography_page(
    this: &mut SettingsWindow,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let cfg = crate::config::peek(|c| c.clone());
    let app: &App = cx;
    let typed = this.input_value(settings::SettingsInput::Color, app).to_string();
    let preview = crate::config::normalize_hex_color(&typed);
    let local = local_read();

    let mut col = div().flex().flex_col().gap(px(16.0));
    col = col.child(
        card_base()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_head(
                "歌词文字",
                "字体家族与字重直接写入配置，覆盖层渲染即时生效。",
            ))
            .child(dropdown_row(
                "字体",
                vec![
                    ("思源黑体（内置）".to_string(), "Source Han Sans SC".to_string()),
                    ("微软雅黑 UI".to_string(), "Microsoft YaHei UI".to_string()),
                    ("微软雅黑".to_string(), "Microsoft YaHei".to_string()),
                    ("Segoe UI".to_string(), "Segoe UI".to_string()),
                    ("Consolas".to_string(), "Consolas".to_string()),
                ],
                &cfg.font_family,
                window,
                cx,
                Arc::new(|v: String| {
                    crate::fonts::set_family(&v);
                    crate::config::with(false, |cfg| cfg.font_family = v);
                }),
            ))
            .child(dropdown_row(
                "字重",
                vec![
                    ("细体".to_string(), "Light".to_string()),
                    ("常规".to_string(), "Normal".to_string()),
                    ("中等".to_string(), "Medium".to_string()),
                    ("半粗".to_string(), "SemiBold".to_string()),
                    ("粗体".to_string(), "Bold".to_string()),
                ],
                &cfg.font_weight,
                window,
                cx,
                Arc::new(|v: String| crate::config::with(false, |cfg| cfg.font_weight = v)),
            ))
            .child(switch_row(
                "文字阴影",
                "在复杂背景上增强歌词轮廓",
                if local.text_shadow { SwitchState::On } else { SwitchState::Off },
                cx,
                Arc::new(|| local_write(|l| l.text_shadow = !l.text_shadow)),
            )),
    );

    col = col.child(
        card_base()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_head(
                "文字颜色",
                "跟随系统 / 跟随背景 / 深色 / 浅色 / 自定义。",
            ))
            .child(dropdown_row(
                "取色模式",
                vec![
                    ("跟随系统".to_string(), "System".to_string()),
                    ("跟随背景".to_string(), "Background".to_string()),
                    ("深色".to_string(), "Dark".to_string()),
                    ("浅色".to_string(), "Light".to_string()),
                    ("自定义".to_string(), "Custom".to_string()),
                ],
                &cfg.foreground_color_mode,
                window,
                cx,
                Arc::new(|v: String| {
                    crate::config::with(false, |cfg| {
                        cfg.foreground_color_mode = v;
                        if cfg.foreground_color_mode == "Dark" {
                            cfg.foreground_color = "#FF111827".into();
                        } else if cfg.foreground_color_mode == "Light" {
                            cfg.foreground_color = "#FFFFFFFF".into();
                        }
                    });
                }),
            ))
            .child(
                setting_row(
                    "自定义颜色",
                    "合法 hex 输入即时写回配置并预览",
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(this.input(settings::SettingsInput::Color).w(px(210.0)))
                        .child(color_swatch(
                            preview.as_deref().unwrap_or(&cfg.foreground_color),
                            26.0,
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(if preview.is_some() {
                                    rgb(c.text_sub)
                                } else {
                                    rgb(0xDC2626)
                                })
                                .child(match &preview {
                                    Some(value) => format!("预览 {value}"),
                                    None => "颜色格式无效".to_string(),
                                }),
                        )
                        .into_any_element(),
                ),
            ),
    );

    let mut palette_row = div().flex().flex_row().items_center().gap_2();
    for preset in &cfg.color_palette {
        let value = preset.clone();
        let selected = value.eq_ignore_ascii_case(&cfg.foreground_color);
        let swatch_id = format!("appearance-color-{value}");
        let apply_color: Arc<dyn Fn(&mut SettingsWindow, &mut gpui_kit::Window, &mut Context<SettingsWindow>) + Send + Sync> = Arc::new(move |_, _, cx| {
            crate::config::with(false, |cfg| {
                cfg.foreground_color_mode = "Custom".into();
                cfg.foreground_color = value.clone();
            });
            cx.notify();
        });
        let click_apply = apply_color.clone();
        let key_apply = apply_color;
        palette_row = palette_row.child(
            div()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(5.0))
                .border_2()
                .border_color(if selected {
                    rgb(c.text_main)
                } else {
                    rgba(c.card_border << 8 | 0xFF)
                })
                .bg(settings::parse_hex_rgb(preset))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(c.text_main)))
                .id(gpui_kit::SharedString::new(swatch_id)).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
                .on_click(cx.listener(move |this, _, window, cx| click_apply(this, window, cx)))
                .on_key_down(cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        key_apply(this, window, cx);
                    }
                })),
        );
    }
    col = col.child(
        card_base()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_head(
                "预设色板",
                "点击色块设为自定义前景色，当前生效色板见「主题与色板」。",
            ))
            .child(palette_row)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(c.text_sub))
                    .child(crate::i18n::text(format!("当前前景色：{}", cfg.foreground_color))),
            ),
    );
    col.into_any_element()
}

// ============================================================================
// 主题与色板
// ============================================================================

/// 主题与色板：工具窗口明暗主题 + 整组预设色板。
pub(crate) fn theme_page(cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let (theme, palette_name) = crate::config::peek(|cfg| {
        (cfg.tool_window_theme.clone(), cfg.color_palette_name.clone())
    });

    let mut col = div().flex().flex_col().gap(px(16.0));
    col = col.child(
        card_base().flex().flex_col().gap_2().child(section_head(
            "工具窗口主题",
            "System 跟随系统明暗，Light / Dark 强制指定。",
        )),
    );
    let mut theme_row = div().flex().flex_row().gap_2();
    for (label, icon, value) in [
        ("跟随系统", "◐", "System"),
        ("浅色", "☀", "Light"),
        ("深色", "☾", "Dark"),
    ] {
        let selected = theme == value;
        let v = value.to_string();
        let theme_id = format!("appearance-theme-{v}");
        let apply_theme: Arc<dyn Fn(&mut SettingsWindow, &mut gpui_kit::Window, &mut Context<SettingsWindow>) + Send + Sync> = Arc::new(move |_, _, cx| {
            crate::config::with(false, |cfg| cfg.tool_window_theme = v.clone());
            cx.notify();
        });
        let click_apply = apply_theme.clone();
        let key_apply = apply_theme;
        theme_row = theme_row.child(
            card_base()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .w(px(150.0))
                .cursor_pointer()
                .when(selected, |s| s.border_color(rgba(c.text_main << 8 | 0xFF)))
                .id(gpui_kit::SharedString::new(theme_id)).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
                .on_click(cx.listener(move |this, _, window, cx| click_apply(this, window, cx)))
                .on_key_down(cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        key_apply(this, window, cx);
                    }
                }))
                .child(
                    div()
                        .w(px(44.0))
                        .h(px(30.0))
                        .rounded(px(6.0))
                        .bg(rgb(if value == "Light" {
                            0xF4F4F5
                        } else {
                            0x27272A
                        }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.0))
                        .text_color(if value == "Light" {
                            rgb(0x18181B)
                        } else {
                            rgb(0xFFFFFF)
                        })
                        .child(icon.to_string()),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(if selected {
                            rgb(c.text_main)
                        } else {
                            rgb(c.text_sub)
                        })
                        .child(crate::i18n::text(label)),
                ),
        );
    }
    col = col.child(theme_row);

    col = col.child(
        card_base().flex().flex_col().gap_2().child(section_head(
            "色板预设",
            "一键切换整组提示色；自定义前景色不受影响。",
        )),
    );
    let palettes: &[(&str, &[&str])] = &[
        (
            "默认",
            &[
                "#FFFFFF", "#A1A1AA", "#18181B", "#EF4444", "#F97316", "#EAB308", "#22C55E",
                "#06B6D4", "#3B82F6", "#A855F7",
            ],
        ),
        (
            "夜色",
            &[
                "#E2E8F0", "#64748B", "#0F172A", "#F87171", "#FB923C", "#FACC15", "#4ADE80",
                "#22D3EE", "#60A5FA", "#C084FC",
            ],
        ),
        (
            "晴空",
            &[
                "#0F172A", "#475569", "#F8FAFC", "#DC2626", "#EA580C", "#CA8A04", "#16A34A",
                "#0891B2", "#2563EB", "#9333EA",
            ],
        ),
        (
            "森林",
            &[
                "#ECFDF5", "#6EE7B7", "#064E3B", "#FCA5A5", "#FDBA74", "#FDE047", "#34D399",
                "#5EEAD4", "#93C5FD", "#D8B4FE",
            ],
        ),
    ];
    for (name, swatches) in palettes {
        let selected = palette_name == *name;
        let list: Vec<String> = swatches.iter().map(|s| s.to_string()).collect();
        let name_owned = name.to_string();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .py_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(12.0)).child(name.to_string()))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text(if selected {
                                "当前色板".to_string()
                            } else {
                                format!("{} 色", list.len())
                            })),
                    ),
            );
        let mut swatch_row = div().flex().flex_row().gap_1();
        for color in swatches.iter().take(8) {
            swatch_row = swatch_row.child(
                div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(c.card_border << 8 | 0xFF))
                    .bg(settings::parse_hex_rgb(color)),
            );
        }
        row = row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(swatch_row)
                .child(ghost_button(
                    if selected { "已应用" } else { "应用" },
                    cx,
                    Arc::new(move || {
                        crate::config::with(false, |cfg| {
                            cfg.color_palette_name = name_owned.clone();
                            cfg.color_palette = list.clone();
                        });
                    }),
                )),
        );
        col = col.child(card_base().child(row));
    }
    col.into_any_element()
}

// ============================================================================
// 显示器
// ============================================================================

/// 显示器：空列表 = 全部显示器，非空 = 仅在列出的显示器上显示歌词。
pub(crate) fn display_page(cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let (selected, all_mode) = crate::config::peek(|cfg| (cfg.selected_display_ids.clone(), !cfg.selected_displays_only()));
    let displays = settings::available_displays();
    let connected_selected = displays.iter().filter(|id| selected.iter().any(|item| item.eq_ignore_ascii_case(id))).count();

    let mut col = div().flex().flex_col().gap(px(16.0));
    col = col.child(
        card_base()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_head(
                "显示范围",
                "两种显示模式共用显示器选择；改动即时生效。",
            ))
            .child(segmented_row(
                "显示模式",
                "全部显示器 / 指定显示器",
                vec![("所有显示器", true), ("指定显示器", false)],
                &all_mode,
                cx,
                Arc::new(|all: bool| {
                    crate::config::with(true, |cfg| cfg.selected_displays_only = Some(!all));
                }),
            )),
    );

    col = col.child(
        card_base()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(13.0)).child(crate::i18n::text("已连接显示器")))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text(if all_mode {
                                format!(
                                    "已连接 {} 台显示器。",
                                    displays.len()
                                )
                            } else if connected_selected == 0 {
                                "选中的显示器均不可用，使用主显示器。".to_owned()
                            } else {
                                format!("已选择 {}/{} 台显示器。", connected_selected, displays.len())
                            })),
                    ),
            )
            .when(displays.is_empty(), |card| {
                card.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text("未能枚举显示器，可稍后重试或直接编辑配置中的 selected_display_ids。")),
                )
            }),
    );

    for (index, id) in displays.iter().enumerate() {
        let checked = all_mode || selected.iter().any(|s| s.eq_ignore_ascii_case(id));
        let value = id.clone();
        let displays_for_selection = displays.clone();
        let primary = index == 0;
        let monitor_id = format!("appearance-monitor-{value}");
        let toggle_display: Arc<dyn Fn(&mut SettingsWindow, &mut gpui_kit::Window, &mut Context<SettingsWindow>) + Send + Sync> = Arc::new(move |_, _, cx| {
            crate::config::with(true, |cfg| {
                if !cfg.selected_displays_only() {
                    cfg.selected_displays_only = Some(true);
                    cfg.selected_display_ids = displays_for_selection.clone();
                }
                if let Some(pos) =
                    cfg.selected_display_ids.iter().position(|s| s.eq_ignore_ascii_case(&value))
                {
                    cfg.selected_display_ids.remove(pos);
                } else {
                    cfg.selected_display_ids.push(value.clone());
                }
            });
            cx.notify();
        });
        let click_toggle = toggle_display.clone();
        let key_toggle = toggle_display;
        col = col.child(
            card_base()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .cursor_pointer()
                .when(checked, |card| card.border_color(rgba(c.text_main << 8 | 0xFF)))
                .id(gpui_kit::SharedString::new(monitor_id)).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
                .on_click(cx.listener(move |this, _, window, cx| click_toggle(this, window, cx)))
                .on_key_down(cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        key_toggle(this, window, cx);
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .child(crate::i18n::text(format!("显示器 {} · {}", index + 1, id))),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(c.text_sub))
                                .child(crate::i18n::text(if primary {
                                    "主显示器 · 系统默认"
                                } else {
                                    if checked { "已启用" } else { "未启用" }
                                })),
                        ),
                )
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(if checked {
                            rgb(0x2B7BD3)
                        } else {
                            rgba(c.card_border << 8 | 0xFF)
                        })
                        .bg(if checked {
                            rgb(0x2B7BD3)
                        } else {
                            rgba(0x00000000)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(rgb(0xFFFFFF))
                        .child(if checked { "✓" } else { "" }.to_string()),
                ),
        );
    }
    col.into_any_element()
}
