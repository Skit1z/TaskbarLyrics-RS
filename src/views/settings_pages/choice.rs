use std::{rc::Rc, time::Instant};

use gpui_kit::base::{
    DeferredPopover, GlobalState, Placement, Positioner, Select,
    actions::{Confirm, SelectDown, SelectUp},
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Bounds, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Pixels, Radians, Role, SharedString, StatefulInteractiveElement, Styled,
    Transformation, Window, canvas, deferred, div, px, svg,
};

use crate::motion::{Easing, Motion};

struct ChoiceState {
    trigger: FocusHandle,
    list: FocusHandle,
    bounds: Bounds<Pixels>,
    registration: Option<DeferredPopover>,
    active: usize,
    popup: Motion,
    arrow: Motion,
}

/// 选择下拉浮层的展开状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupOpen {
    Open,
    Closed,
}

impl PopupOpen {
    fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

impl ChoiceState {
    fn is_open(&self) -> bool {
        self.registration.is_some()
    }

    fn set_open(&mut self, state: PopupOpen, selected: Option<usize>, cx: &mut Context<Self>) {
        let open = state.is_open();
        if self.is_open() == open {
            return;
        }
        self.registration = open.then(|| GlobalState::register_deferred_popover(cx));
        if open {
            self.active = selected.unwrap_or(0);
        }
        let now = Instant::now();
        let immediate = cx.reduce_motion() || crate::settings::system_reduces_motion();
        let target = if open { 1.0 } else { 0.0 };
        self.popup
            .target(target, 120, Easing::EaseOut, now, immediate);
        self.arrow
            .target(target, 160, Easing::EaseOut, now, immediate);
        cx.notify();
    }
}

pub(super) fn choice<T: PartialEq + Clone + 'static>(
    label: &'static str,
    options: impl IntoIterator<Item = (impl AsRef<str>, T)>,
    current: Option<&T>,
    width: f32,
    window: &mut Window,
    cx: &mut Context<crate::settings::SettingsWindow>,
    on_select: impl Fn(T, &mut App) + 'static,
) -> AnyElement {
    let options: Rc<[_]> = options
        .into_iter()
        .map(|(name, value)| (SharedString::from(crate::i18n::text(name)), value))
        .collect::<Vec<_>>()
        .into();
    let selected =
        current.and_then(|current| options.iter().position(|(_, value)| value == current));
    let state = window.use_keyed_state(
        SharedString::from(format!("settings-choice-{label}")),
        cx,
        |window, cx| {
            let list = cx.focus_handle();
            cx.on_focus_out(&list, window, |state: &mut ChoiceState, _, _, cx| {
                state.set_open(PopupOpen::Closed, None, cx)
            })
            .detach();
            ChoiceState {
                trigger: cx.focus_handle(),
                list,
                bounds: Bounds::default(),
                registration: None,
                active: 0,
                popup: Motion::new(0.0),
                arrow: Motion::new(0.0),
            }
        },
    );
    let motion = state.read(cx);
    let now = Instant::now();
    let open = motion.is_open();
    let reduced = cx.reduce_motion();
    let opacity = if reduced {
        if open { 1.0 } else { 0.0 }
    } else {
        motion.popup.value(now)
    };
    let rotation = if reduced {
        opacity
    } else {
        motion.arrow.value(now)
    };
    let bounds = motion.bounds;
    let active = motion.active;
    let trigger_focus = motion.trigger.clone();
    let list_focus = motion.list.clone();
    if !reduced && (motion.popup.active(now) || motion.arrow.active(now)) {
        window.request_animation_frame();
    }

    let value = selected
        .map(|index| options[index].0.clone())
        .unwrap_or_else(|| crate::i18n::text("自定义").into());
    let change_open = {
        let state = state.clone();
        move |open, _: &mut Window, cx: &mut App| {
            state.update(cx, |state, cx| state.set_open(if open { PopupOpen::Open } else { PopupOpen::Closed }, selected, cx));
        }
    };
    let choose = {
        let state = state.clone();
        let options = options.clone();
        let on_select = Rc::new(on_select);
        move |index: usize, window: &mut Window, cx: &mut App| {
            if let Some((_, value)) = options.get(index) {
                state.update(cx, |state, cx| {
                    state.set_open(PopupOpen::Closed, selected, cx);
                    state.trigger.focus(window, cx);
                });
                on_select(value.clone(), cx);
            }
        }
    };

    let theme = cx.theme();
    let mut select = Select::new(label)
        .w(px(width))
        .open(open)
        .disabled(options.is_empty())
        .focus_handle(&trigger_focus)
        .content_focus_handle(&list_focus)
        .accessibility_label(crate::i18n::text(label))
        .accessibility_value(value.clone())
        .on_open_change(change_open.clone())
        .child(
            div()
                .id("trigger")
                .h(px(32.0))
                .pl(px(11.0))
                .pr(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .border_1()
                .rounded(px(7.0))
                .bg(theme.secondary)
                .when(open, |trigger| trigger.bg(theme.secondary_hover))
                .when(!options.is_empty(), |trigger| trigger.hover(move |trigger| trigger.bg(theme.secondary_hover)))
                .when(options.is_empty(), |trigger| trigger.opacity(0.55))
                .text_color(theme.foreground)
                .text_size(px(12.0))
                .font_family(crate::fonts::FAMILY)
                .font_weight(FontWeight::MEDIUM)
                .when(!options.is_empty(), |trigger| trigger.cursor_pointer())
                .border_color(if open || trigger_focus.is_focused(window) {
                    theme.ring
                } else {
                    theme.border
                })
                .on_click({
                    let list_focus = list_focus.clone();
                    let trigger_focus = trigger_focus.clone();
                    let change_open = change_open.clone();
                    let enabled = !options.is_empty();
                    move |_, window, cx| {
                        if enabled {
                            change_open(!open, window, cx);
                            if open {
                                trigger_focus.focus(window, cx);
                            } else {
                                list_focus.focus(window, cx);
                            }
                        }
                    }
                })
                .child(div().min_w_0().truncate().child(value))
                .child(
                    svg()
                        .path("chevron-down.svg")
                        .size(px(12.0))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .with_transformation(Transformation::rotate(Radians(
                            std::f32::consts::PI * rotation,
                        ))),
                )
                .child(
                    // 绝对定位的测量探针填满触发器的 padding box；dilate(1)
                    // 把 1px 边框也算进去，浮层才能与触发器等宽。
                    {
                        let probe_state = state.clone();
                        canvas(
                            move |bounds, _, cx| {
                                probe_state.update(cx, |state, cx| {
                                    let bounds = bounds.dilate(px(1.0));
                                    if state.bounds != bounds {
                                        state.bounds = bounds;
                                        if state.is_open() {
                                            cx.notify();
                                        }
                                    }
                                })
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                    },
                ),
        );

    if open || opacity > 0.0 {
        let mut list = div()
            .id("options")
            .relative()
            .top(px(-3.0 * (1.0 - opacity)))
            .opacity(opacity)
            .min_w(bounds.size.width)
            .max_w(px(360.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.input)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(px(12.0))
            .font_family(crate::fonts::FAMILY)
            .shadow_md();
        if open {
            let count = options.len();
            list = list
                .role(Role::ListBox)
                .track_focus(&list_focus)
                .occlude()
                .on_mouse_down_out({
                    let change_open = change_open.clone();
                    let trigger_focus = trigger_focus.clone();
                    let list_focus = list_focus.clone();
                    move |event, window, cx| {
                        if !bounds.contains(&event.position) {
                            change_open(false, window, cx);
                            if list_focus.is_focused(window) {
                                trigger_focus.focus(window, cx);
                            }
                        }
                    }
                })
                .on_action({
                    let choose = choose.clone();
                    move |_: &Confirm, window, cx| {
                        cx.stop_propagation();
                        choose(active, window, cx);
                    }
                })
                .on_action({
                    let state = state.clone();
                    move |_: &SelectDown, _, cx| {
                        state.update(cx, |state, cx| {
                            state.active = (state.active + 1).min(count.saturating_sub(1));
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                })
                .on_action(move |_: &SelectUp, _, cx| {
                    state.update(cx, |state, cx| {
                        state.active = state.active.saturating_sub(1);
                        cx.notify();
                    });
                    cx.stop_propagation();
                })
                .on_key_down({
                    let change_open = change_open.clone();
                    let list_focus = list_focus.clone();
                    move |ev: &gpui_kit::KeyDownEvent, window, cx| {
                        if ev.keystroke.key.as_str() == "escape" {
                            window.prevent_default();
                            cx.stop_propagation();
                            change_open(false, window, cx);
                            if list_focus.is_focused(window) {
                                trigger_focus.focus(window, cx);
                            }
                        }
                    }
                });
        }
        for (index, (title, _)) in options.iter().enumerate() {
            let row = div()
                .relative()
                .flex()
                .items_center()
                .h(px(32.0))
                .px(px(12.0))
                .rounded(px(5.0))
                .whitespace_nowrap()
                .when(active == index, |row| {
                    row.bg(theme.accent).text_color(theme.accent_foreground)
                })
                .when(selected == Some(index), |row| {
                    row.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(8.0))
                            .w(px(3.0))
                            .h(px(16.0))
                            .rounded(px(2.0))
                            .bg(if active == index {
                                theme.accent_foreground
                            } else {
                                theme.foreground
                            }),
                    )
                })
                .child(div().whitespace_nowrap().child(title.clone()));
            list = if open {
                list.child(
                    row.id(index)
                        .role(Role::ListBoxOption)
                        .aria_label(title.clone())
                        .aria_selected(selected == Some(index))
                        .when(active == index, |row| row.aria_active_descendant())
                        .hover(|row| row.bg(theme.accent).text_color(theme.accent_foreground))
                        .on_click({
                            let choose = choose.clone();
                            move |_, window, cx| choose(index, window, cx)
                        }),
                )
            } else {
                list.child(row)
            };
        }
        select = select.child(
            deferred(
                Positioner::side(bounds)
                    .placement(Placement::Bottom)
                    .offset(px(4.0))
                    .child(list),
            )
            .with_priority(2),
        );
    }
    select.into_any_element()
}
