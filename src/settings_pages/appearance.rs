//! 显示与外观 / 文字与颜色 / 主题与色板 / 显示器 页面（agent/appearance）。
//!
//! 所有已有配置字段都直接写回 `crate::config` 并推进 revision；少数字段在原版
//! 设置里存在但 Rust 配置结构尚未提供（锚点/材质/对齐/封面位置/文字阴影），
//! 暂存在本模块的会话状态里，并通过 `config::bump_revision()` 让歌词窗口刷新。

use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::AppContext;
use gpui_kit::component::input::Input;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, rgb, rgba, App, Context, Entity, IntoElement, InteractiveElement, ParentElement,
    Styled, TextAlign,
};

use crate::settings::{self, SettingsWindow};

// ============================================================================
// 会话状态：配置结构尚未覆盖的原版外观字段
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
    demo_tick: u32,
    open_dropdown: Option<&'static str>,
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
            advanced_open: false,
            background_open: false,
            demo_tick: 0,
            open_dropdown: None,
        }
    }
}

fn local_state() -> &'static Mutex<LocalAppearance> {
    static STATE: OnceLock<Mutex<LocalAppearance>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LocalAppearance::default()))
}

fn local_read() -> LocalAppearance {
    let mut state = *local_state().lock().unwrap();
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
    *local_state().lock().unwrap() = state;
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

#[derive(Clone)]
pub(crate) struct PageSliders {
    x_anchor: Entity<SliderState>,
    y_anchor: Entity<SliderState>,
    blur: Entity<SliderState>,
    brightness: Entity<SliderState>,
    opacity: Entity<SliderState>,
    background_opacity: Entity<SliderState>,
    cover_gap: Entity<SliderState>,
}

fn page_sliders(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> PageSliders {
    if let Some(sliders) = &this.appearance_sliders { return sliders.clone(); }
    let sliders = {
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
        PageSliders {
            x_anchor: make(0.0, 100.0, 1.0, local.x_anchor as f32, set_x_anchor),
            y_anchor: make(0.0, 100.0, 1.0, local.y_anchor as f32, set_y_anchor),
            blur: make(0.0, 64.0, 1.0, local.blur as f32, set_blur),
            brightness: make(0.0, 100.0, 1.0, local.brightness as f32, set_brightness),
            opacity: make(0.0, 100.0, 1.0, local.opacity as f32, set_opacity),
            background_opacity: make(0.0, 1.0, 0.05, cfg.0, set_bg_opacity),
            cover_gap: make(0.0, 240.0, 1.0, cfg.1, set_cover_gap),
        }
    };
    this.appearance_sliders = Some(sliders.clone());
    sliders
}

// ============================================================================
// 视觉控件
// ============================================================================

fn card_base() -> gpui_kit::Div {
    let c = settings::colors();
    div()
        .p_3()
        .rounded(px(9.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
}

fn section_head(title: &'static str, desc: &'static str) -> gpui_kit::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(div().text_size(px(12.5)).child(title.to_string()))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(settings::colors().text_sub))
                .child(desc.to_string()),
        )
        .into_any_element()
}

fn setting_row(
    label: &'static str,
    desc: &'static str,
    control: gpui_kit::AnyElement,
) -> gpui_kit::AnyElement {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_size(px(12.0)).child(label.to_string()))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(settings::colors().text_sub))
                        .child(desc.to_string()),
                ),
        )
        .child(control)
        .into_any_element()
}

fn ghost_button(
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: Arc<dyn Fn() + Send + Sync>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    div()
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .text_size(px(11.0))
        .text_color(rgb(c.text_main))
        .hover(|s| s.bg(rgba(c.sidebar_item_hover)))
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                on_click();
                cx.notify();
            }),
        )
        .child(label.to_string())
        .into_any_element()
}

fn primary_button(
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: Arc<dyn Fn() + Send + Sync>,
) -> gpui_kit::AnyElement {
    div()
        .flex_none()
        .px_3()
        .py_1()
        .rounded(px(6.0))
        .bg(rgb(0x2B7BD3))
        .text_size(px(11.5))
        .text_color(rgb(0xFFFFFF))
        .hover(|s| s.bg(rgb(0x3D8BE3)))
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                on_click();
                cx.notify();
            }),
        )
        .child(label.to_string())
        .into_any_element()
}

fn switch_row(
    label: &'static str,
    desc: &'static str,
    on: bool,
    cx: &mut Context<SettingsWindow>,
    on_toggle: Arc<dyn Fn() + Send + Sync>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_size(px(12.0)).child(label.to_string()))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(desc.to_string()),
                ),
        )
        .child(
            div()
                .flex_none()
                .w(px(38.0))
                .h(px(22.0))
                .rounded_full()
                .flex()
                .items_center()
                .p(px(2.0))
                .when(on, |s| s.justify_end().bg(rgb(0x2B7BD3)))
                .when(!on, |s| s.justify_start().bg(rgba(c.card_border << 8 | 0xFF)))
                .hover(|s| s.opacity(0.9))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        on_toggle();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded_full()
                        .bg(rgb(0xFFFFFF)),
                ),
        )
        .into_any_element()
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
        .bg(rgb(0x1F1F22))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0x80));
    for (display, value) in options {
        let selected = current == &value;
        let value = value.clone();
        let on_select = on_select.clone();
        group = group.child(
            div()
                .px_2()
                .py_1()
                .rounded(px(5.0))
                .text_size(px(11.0))
                .when(selected, |s| {
                    s.bg(rgb(0x3F3F46))
                        .text_color(rgb(0xFFFFFF))
                        .shadow_sm()
                })
                .when(!selected, |s| s.text_color(rgb(c.text_sub)))
                .hover(|s| s.text_color(rgb(c.text_main)))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        on_select(value.clone());
                        cx.notify();
                    }),
                )
                .child(display.to_string()),
        );
    }
    setting_row(label, desc, group.into_any_element())
}

/// 可展开选项列表；选择后即时生效并收起。
fn dropdown_row(
    label: &'static str,
    options: Vec<(String, String)>,
    current: &str,
    cx: &mut Context<SettingsWindow>,
    on_select: Arc<dyn Fn(String) + Send + Sync>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let display = options
        .iter()
        .find(|(_, value)| value == current)
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| current.to_string());
    let expanded = local_read().open_dropdown == Some(label);
    let mut control = div().flex().flex_col().w(px(230.0)).gap_1()
        .child(div().px_2().py_1().rounded(px(6.0)).border_1()
            .border_color(rgba(c.card_border << 8 | 0xFF)).text_size(px(11.5))
            .cursor_pointer().child(format!("{}  ⌄", display))
            .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(move |_, _, _, cx| {
                local_state().lock().unwrap().open_dropdown = if expanded { None } else { Some(label) }; cx.notify();
            })));
    if expanded {
        for (name, value) in options {
            let selected = value == current;
            let apply = on_select.clone();
            control = control.child(div().px_2().py_1().rounded(px(4.0)).text_size(px(11.5))
                .when(selected, |d| d.bg(rgba(c.selected_bg)))
                .hover(|d| d.bg(rgba(c.sidebar_item_hover))).cursor_pointer().child(name)
                .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(move |_, _, _, cx| {
                    apply(value.clone()); local_state().lock().unwrap().open_dropdown = None; cx.notify();
                })));
        }
    }
    setting_row(label, "选择即时生效", control.into_any_element())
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
                    .text_size(px(11.5))
                    .child(value),
            )
            .into_any_element(),
    )
}

fn collapsed_header(
    title: &'static str,
    summary: String,
    open: bool,
    cx: &mut Context<SettingsWindow>,
    on_toggle: Arc<dyn Fn() + Send + Sync>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                on_toggle();
                cx.notify();
            }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_size(px(12.0)).child(title.to_string()))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(summary),
                ),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(if open { "⌃" } else { "⌄" }.to_string()),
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
    cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let cfg = crate::config::peek(|c| c.clone());
    let local = local_read();
    let narrow = this.content_narrow;
    let sliders = page_sliders(this, cx);
    let scale_f = cfg.scale_percent as f32 / 100.0;

    let mut col = div().flex().flex_col().gap_3().mt_4();

    // 顶部提示条
    col = col.child(
        card_base()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(c.text_main))
                            .child("设置即时生效"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child("请直接查看歌词窗口，真实效果会随参数同步更新。"),
                    ),
            )
            .child(primary_button(
                "显示歌词窗口",
                cx,
                Arc::new(|| {
                    crate::ui::LYRICS_VISIBLE.store(true, std::sync::atomic::Ordering::SeqCst);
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
        card_base()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .when(selected, |s| s.bg(rgba(c.selected_bg)))
            .border_color(if selected {
                rgba(c.text_main << 8 | 0xFF)
            } else {
                rgba(c.card_border << 8 | 0xFF)
            })
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    on_select();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(58.0))
                    .h(px(38.0))
                    .rounded(px(5.0))
                    .bg(rgb(0x1F1F22))
                    .border_1()
                    .border_color(rgba(c.card_border << 8 | 0xFF))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.5))
                    .text_color(rgb(c.text_sub))
                    .child(badge.to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(12.0)).child(title.to_string()))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child(desc.to_string()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(15.0))
                    .h(px(15.0))
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        rgba(c.text_main << 8 | 0xFF)
                    } else {
                        rgba(c.card_border << 8 | 0xFF)
                    })
                    .when(selected, |dot| {
                        dot.flex().items_center().justify_center().child(
                            div()
                                .w(px(7.0))
                                .h(px(7.0))
                                .rounded_full()
                                .bg(rgb(0xFFFFFF)),
                        )
                    }),
            )
    };

    let mut left_col = div().flex().flex_col().gap_3().flex_1().min_w_0();

    left_col = left_col.child(
        card_base().flex().flex_col().gap_3().child(
            div()
                .flex()
                .flex_row()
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
                                .text_size(px(10.5))
                                .text_color(rgb(c.text_sub))
                                .child("模式设置分别保留"),
                        )
                        .child(ghost_button(
                            "恢复此模式默认",
                            cx,
                            Arc::new(|| {
                                crate::config::with(true, |cfg| {
                                    if cfg.floating_mode {
                                        cfg.floating_width = 420;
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
                .flex_row()
                .gap_3()
                .child(mode_card(
                    "任务栏嵌入",
                    "融入任务栏，随时看见歌词",
                    "任务栏",
                    !cfg.floating_mode,
                    cx,
                    Arc::new(|| {
                        crate::ui::FLOATING_MODE.store(false, std::sync::atomic::Ordering::SeqCst);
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
                        crate::ui::FLOATING_MODE.store(true, std::sync::atomic::Ordering::SeqCst);
                        crate::config::with(true, |cfg| cfg.floating_mode = true);
                    }),
                )),
        ),
    );

    // 尺寸
    let mut size_card = card_base().flex().flex_col().gap_2().child(
        div()
            .text_size(px(12.5))
            .child("尺寸".to_string()),
    );
    size_card = size_card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .w(px(110.0))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(12.0)).child("窗口长度"))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child("横向任务栏调整宽度"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Slider::new(&this.width_slider)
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
    if cfg.floating_mode {
        size_card = size_card.child(settings::stepper_row(
            "浮窗宽度",
            "悬浮窗口模式的宽度",
            format!("{} px", cfg.floating_width),
            |cfg| cfg.floating_width = (cfg.floating_width - 20).max(200),
            |cfg| cfg.floating_width = (cfg.floating_width + 20).min(2000),
        ));
    }
    size_card = size_card.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .w(px(110.0))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(12.0)).child("整体缩放"))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child(format!(
                                "字号 {:.0} · 封面 {:.0} · 间距 {:.0}",
                                cfg.font_size * scale_f,
                                cfg.cover_size * scale_f,
                                cfg.cover_gap * scale_f
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Slider::new(&this.scale_slider)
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
                    .child(format!("{}%", cfg.scale_percent)),
            )
            .child(ghost_button(
                "重置100",
                cx,
                Arc::new(|| {
                    crate::ui::SCALE_PERCENT.store(100, std::sync::atomic::Ordering::SeqCst);
                    crate::config::with(true, |cfg| cfg.scale_percent = 100);
                }),
            )),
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
                    .child(div().text_size(px(11.5)).child("高级尺寸微调"))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child("字号 14 / 封面 34 / 间距 8；在整体缩放前生效"),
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
            .child(slider_row(
                "基础封面间距",
                "缩放前封面与歌词的距离",
                format!("{:.0} px", cfg.cover_gap),
                &sliders.cover_gap,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_size(px(12.0)).child("基础封面圆角"))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(c.text_sub))
                                    .child("不超过封面大小的一半"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(ghost_button(
                                "−",
                                cx,
                                Arc::new(|| {
                                    crate::config::with(false, |cfg| {
                                        cfg.cover_radius = (cfg.cover_radius - 1.0).max(0.0)
                                    })
                                }),
                            ))
                            .child(
                                div()
                                    .w(px(58.0))
                                    .text_align(TextAlign::Center)
                                    .child(format!("{:.0} px", cfg.cover_radius)),
                            )
                            .child(ghost_button(
                                "+",
                                cx,
                                Arc::new(|| {
                                    crate::config::with(false, |cfg| {
                                        cfg.cover_radius = (cfg.cover_radius + 1.0).min(100.0)
                                    })
                                }),
                            )),
                    ),
            );
    }
    left_col = left_col.child(size_card);

    // 位置
    let mut position_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(12.5)).child("位置".to_string()));
    position_card = position_card.child(switch_row(
        "自动避让任务栏图标",
        "歌词自动避开任务栏已占用区域",
        cfg.taskbar_avoidance_enabled,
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
    if cfg.floating_mode {
        position_card = position_card.child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(c.text_sub))
                .child("悬浮窗口按住歌词区拖动摆放，位置自动记住。"),
        );
    }
    left_col = left_col.child(position_card);

    // 播放控制面板
    let mut panel_card = card_base()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(12.5)).child("播放控制面板".to_string()));
    panel_card = panel_card.child(switch_row(
        "启用播放控制面板",
        "点击或悬停歌词时展开播放控制",
        cfg.enable_control_panel,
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
        chips = chips.child(
            div()
                .px_3()
                .py_1()
                .rounded(px(6.0))
                .border_1()
                .border_color(if checked {
                    rgba(c.text_main << 8 | 0xFF)
                } else {
                    rgba(c.card_border << 8 | 0xFF)
                })
                .bg(if checked {
                    rgba(c.selected_bg)
                } else {
                    rgba(0x00000000)
                })
                .text_size(px(11.0))
                .text_color(if checked {
                    rgb(c.text_main)
                } else {
                    rgb(c.text_sub)
                })
                .cursor_pointer()
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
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
                    }),
                )
                .child(format!("{}  {}", if checked { "☑" } else { "☐" }, label)),
        );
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
    left_col = left_col.child(panel_card);

    // 模式演示（右栏）
    let preview_lines = if local.demo_tick % 2 == 0 {
        ["♪ 歌词第一行", "歌词第二行"]
    } else {
        ["♪ 歌词正在播放", "下一行即将出现"]
    };
    let preview = card_base()
        .flex()
        .flex_col()
        .gap_2()
        .when(!narrow, |d| d.w(px(270.0)))
        .when(narrow, |d| d.w_full())
        .flex_none()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(div().text_size(px(12.5)).child("模式演示"))
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(rgb(0x3F3F46))
                        .text_size(px(10.0))
                        .text_color(rgb(c.text_sub))
                        .child("固定示例"),
                ),
        )
        .child(
            div()
                .h(px(170.0))
                .rounded(px(7.0))
                .bg(rgb(0x101013))
                .border_1()
                .border_color(rgba(c.card_border << 8 | 0xFF))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .w(px(160.0))
                        .h(px(58.0))
                        .rounded(px(6.0))
                        .bg(rgb(0x2B2B30))
                        .border_1()
                        .border_color(rgba(c.card_border << 8 | 0xFF))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(5.0))
                                .bg(rgb(0x3F3F46))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .child("♪"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(0xFFFFFF))
                                        .child(preview_lines[0]),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(rgb(0xA1A1AA))
                                        .child(preview_lines[1]),
                                ),
                        ),
                )
                .child(
                    div()
                        .w(px(220.0))
                        .h(px(30.0))
                        .rounded(px(4.0))
                        .bg(rgb(0x27272A))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(rgb(c.text_sub))
                                .child("任务栏"),
                        )
                        .child(
                            div()
                                .w(px(70.0))
                                .h(px(14.0))
                                .rounded_full()
                                .bg(rgb(0x3F3F46))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(8.0))
                                .child("◀  ●  ▶"),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .child(if cfg.floating_mode {
                                    "悬浮窗口"
                                } else {
                                    "任务栏嵌入"
                                }
                                .to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(c.text_sub))
                                .child(if cfg.floating_mode {
                                    "独立显示，自由摆放与调整"
                                } else {
                                    "歌词留在任务栏，控制面板就近展开"
                                }
                                .to_string()),
                        ),
                )
                .child(ghost_button(
                    "重播演示",
                    cx,
                    Arc::new(|| local_write(|l| l.demo_tick = l.demo_tick.wrapping_add(1))),
                )),
        );

    col = col.child(
        div()
            .flex()
            .when(narrow, |d| d.flex_col())
            .when(!narrow, |d| d.flex_row())
            .gap_3()
            .items_start()
            .child(left_col)
            .child(preview),
    );

    // 歌词背景与边框（折叠入口）
    let mut bg_card = card_base().flex().flex_col().gap_1();
    bg_card = bg_card.child(collapsed_header(
        "歌词背景与边框",
        format!(
            "背景{} · 边框{}",
            if cfg.show_background { "开" } else { "关" },
            if cfg.show_border { "开" } else { "关" }
        ),
        local.background_open,
        cx,
        Arc::new(|| local_write(|l| l.background_open = !l.background_open)),
    ));
    if local.background_open {
        bg_card = bg_card
            .child(switch_row(
                "显示背景",
                "歌词区域加半透明底色面板",
                cfg.show_background,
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
                cfg.show_border,
                cx,
                Arc::new(|| {
                    crate::config::with(true, |cfg| cfg.show_border = !cfg.show_border)
                }),
            ));
    }
    col = col.child(bg_card);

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
    let typed_color = this.color_input.read(app).value().to_string();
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
                .child(Input::new(&this.color_input).w(px(190.0)))
                .child(color_swatch(&swatch_value, 22.0))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child(format!(
                            "{} {}",
                            typed_color,
                            if crate::config::normalize_hex_color(&typed_color).is_some() {
                                ""
                            } else {
                                "（格式无效）"
                            }
                        )),
                )
                .into_any_element(),
        ),
    );
    text_card = text_card.child(switch_row(
        "文字阴影",
        "在复杂背景上增强歌词轮廓",
        local.text_shadow,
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
    cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    let c = settings::colors();
    let cfg = crate::config::peek(|c| c.clone());
    let app: &App = cx;
    let typed = this.color_input.read(app).value().to_string();
    let preview = crate::config::normalize_hex_color(&typed);
    let local = local_read();

    let mut col = div().flex().flex_col().gap_3().mt_4();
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
                cx,
                Arc::new(|v: String| crate::config::with(false, |cfg| cfg.font_weight = v)),
            ))
            .child(switch_row(
                "文字阴影",
                "在复杂背景上增强歌词轮廓",
                local.text_shadow,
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
                        .child(Input::new(&this.color_input).w(px(210.0)))
                        .child(color_swatch(
                            preview.as_deref().unwrap_or(&cfg.foreground_color),
                            26.0,
                        ))
                        .child(
                            div()
                                .text_size(px(10.5))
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
                .bg(settings::parse_hex_rgb(&value))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(c.text_main)))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        crate::config::with(false, |cfg| {
                            cfg.foreground_color_mode = "Custom".into();
                            cfg.foreground_color = value.clone();
                        });
                        cx.notify();
                    }),
                ),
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
                    .text_size(px(10.5))
                    .text_color(rgb(c.text_sub))
                    .child(format!("当前前景色：{}", cfg.foreground_color)),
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

    let mut col = div().flex().flex_col().gap_3().mt_4();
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
        theme_row = theme_row.child(
            card_base()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .w(px(150.0))
                .cursor_pointer()
                .when(selected, |s| s.border_color(rgba(c.text_main << 8 | 0xFF)))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        crate::config::with(false, |cfg| cfg.tool_window_theme = v.clone());
                        cx.notify();
                    }),
                )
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
                        .text_size(px(11.5))
                        .text_color(if selected {
                            rgb(c.text_main)
                        } else {
                            rgb(c.text_sub)
                        })
                        .child(label.to_string()),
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
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child(if selected {
                                "当前色板".to_string()
                            } else {
                                format!("{} 色", list.len())
                            }),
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
    let selected = crate::config::peek(|cfg| cfg.selected_display_ids.clone());
    let displays = settings::available_displays();
    let all_mode = selected.is_empty();
    let displays_for_mode = displays.clone();

    let mut col = div().flex().flex_col().gap_3().mt_4();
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
                Arc::new(move |all: bool| {
                    let available = displays_for_mode.clone();
                    crate::config::with(true, |cfg| {
                        if all {
                            cfg.selected_display_ids.clear();
                        } else if cfg.selected_display_ids.is_empty() {
                            // 切到"指定显示器"时默认全选，避免出现空选择却仍处于指定模式。
                            cfg.selected_display_ids = available;
                        }
                    });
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
                    .child(div().text_size(px(12.5)).child("已连接显示器"))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(c.text_sub))
                            .child(if all_mode {
                                format!(
                                    "已连接 {} 台显示器，歌词将在全部显示器显示。",
                                    displays.len()
                                )
                            } else {
                                format!(
                                    "已选择 {}/{} 台显示器。",
                                    selected.len(),
                                    displays.len()
                                )
                            }),
                    ),
            )
            .when(displays.is_empty(), |card| {
                card.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child("未能枚举显示器，可稍后重试或直接编辑配置中的 selected_display_ids。"),
                )
            }),
    );

    for (index, id) in displays.iter().enumerate() {
        let checked = selected.iter().any(|s| s == id);
        let value = id.clone();
        let primary = index == 0;
        col = col.child(
            card_base()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .cursor_pointer()
                .when(checked, |card| card.border_color(rgba(c.text_main << 8 | 0xFF)))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        crate::config::with(true, |cfg| {
                            if let Some(pos) =
                                cfg.selected_display_ids.iter().position(|s| s == &value)
                            {
                                cfg.selected_display_ids.remove(pos);
                            } else {
                                cfg.selected_display_ids.push(value.clone());
                            }
                        });
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .child(format!("显示器 {} · {}", index + 1, id)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(c.text_sub))
                                .child(if primary {
                                    "主显示器 · 系统默认"
                                } else {
                                    if checked { "已启用" } else { "未启用" }
                                }
                                .to_string()),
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
