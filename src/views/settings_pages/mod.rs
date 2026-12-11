//! Settings pages share their retained state through SettingsWindow.
pub mod onboarding;
pub mod sources;
pub mod lyrics;
pub mod appearance;
pub mod general;
pub mod performance;
pub mod spectrum;

mod choice;
mod changelog;
use choice::choice;

pub(super) fn card_base() -> gpui_kit::Div {
    use gpui_kit::{px, rgb, rgba, Styled};
    let c = crate::settings::colors();
    gpui_kit::div()
        .px(px(18.0))
        .py(px(14.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .shadow_sm()
}

pub(super) fn section_head(title: &'static str, desc: &'static str) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, FontWeight, IntoElement, ParentElement, Styled};
    gpui_kit::div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            gpui_kit::div()
                .text_size(px(14.0))
                .line_height(px(18.0))
                .font_weight(FontWeight::BOLD)
                .child(crate::i18n::text(title)),
        )
        .child(
            gpui_kit::div()
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(rgb(crate::settings::colors().text_sub))
                .child(crate::i18n::text(desc)),
        )
        .into_any_element()
}

pub(super) fn setting_row(
    label: &'static str,
    desc: &'static str,
    control: gpui_kit::AnyElement,
) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, rgba, FontWeight, IntoElement, ParentElement, Styled};
    let c = crate::settings::colors();
    gpui_kit::div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .min_h(px(58.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .child(
            gpui_kit::div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .min_w_0()
                .child(
                    gpui_kit::div()
                        .text_size(px(13.0))
                        .line_height(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(crate::i18n::text(label)),
                )
                .child(
                    gpui_kit::div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(crate::settings::colors().text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        )
        .child(control)
        .into_any_element()
}

pub(super) fn card_with(title: &str, desc: &str, badge: Option<gpui_kit::AnyElement>) -> gpui_kit::Div {
    use gpui_kit::{px, rgb, rgba, FontWeight, ParentElement, Styled};
    let c = crate::settings::colors();
    let mut head = gpui_kit::div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_4()
        .w_full()
        .min_w_0()
        .px(px(18.0))
        .pt(px(15.0))
        .pb(px(13.0))
        .border_b_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .child(
            gpui_kit::div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.0))
                .child(
                    gpui_kit::div()
                        .text_size(px(14.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::BOLD)
                        .child(crate::i18n::text(title)),
                )
                .child(
                    gpui_kit::div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        );
    if let Some(badge) = badge {
        head = head.child(badge);
    }
    gpui_kit::div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
        .shadow_sm()
        .child(head)
}

pub(super) fn titled_card(title: &str, desc: &str) -> gpui_kit::Div {
    card_with(title, desc, None)
}

pub(super) fn row(label: &str, desc: &str, control: gpui_kit::AnyElement) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, rgba, FontWeight, IntoElement, ParentElement, Styled};
    let c = crate::settings::colors();
    let mut copy = gpui_kit::div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .min_w(px(150.0))
        .flex_1()
        .child(
            gpui_kit::div()
                .text_size(px(13.0))
                .line_height(px(17.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::i18n::text(label)),
        );
    if !desc.is_empty() {
        copy = copy.child(
            gpui_kit::div()
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(rgb(c.text_sub))
                .child(crate::i18n::text(desc)),
        );
    }
    gpui_kit::div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .min_h(px(58.0))
        .px(px(18.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .child(copy)
        .child(gpui_kit::div().max_w_full().child(control))
        .into_any_element()
}

/// 单选标记的选中状态（歌词模式卡/chip 与单选圆点共用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RadioMark {
    Selected,
    Unselected,
}

impl RadioMark {
    pub(super) fn is_selected(self) -> bool {
        matches!(self, Self::Selected)
    }
}

/// 可选条目是否带边框（chip 带框、分段项靠容器底色区分）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ItemBorder {
    Bordered,
    Borderless,
}

/// 单选圆点（外观模式卡与歌词替代规则共用）：16px 外框，选中时 8px text_main 内点。
pub(super) fn radio_dot(mark: RadioMark) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, rgba, IntoElement, ParentElement, Styled};
    let c = crate::settings::colors();
    let selected = mark.is_selected();
    let mut dot = gpui_kit::div()
        .flex_none()
        .w(px(16.0))
        .h(px(16.0))
        .rounded_full()
        .border_1()
        .border_color(if selected {
            rgba(c.text_main << 8 | 0xFF)
        } else {
            rgba(c.text_sub << 8 | 0xCC)
        });
    if selected {
        dot = dot
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui_kit::div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .rounded_full()
                    .bg(rgb(c.text_main)),
            );
    }
    dot.into_any_element()
}

/// 可选条目（chip / 分段项共用）：选中底色不被 hover 覆盖，未选中才 hover，统一键盘激活。
pub(super) fn selectable_item(
    id: String,
    label: String,
    mark: RadioMark,
    border: ItemBorder,
    cx: &mut gpui_kit::Context<crate::settings::SettingsWindow>,
    on_activate: impl Fn(&mut crate::settings::SettingsWindow, &mut gpui_kit::Window, &mut gpui_kit::Context<crate::settings::SettingsWindow>) + 'static,
) -> gpui_kit::AnyElement {
    use gpui_kit::prelude::FluentBuilder;
    use gpui_kit::{px, rgb, rgba, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled};
    use std::rc::Rc;
    let c = crate::settings::colors();
    let selected = mark.is_selected();
    let action = Rc::new(on_activate);
    let click_action = action.clone();
    let key_action = action;
    gpui_kit::div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_h(px(28.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .when(matches!(border, ItemBorder::Bordered), |s| {
            s.border_1().border_color(if selected {
                rgba(c.text_main << 8 | 0xFF)
            } else {
                rgba(c.card_border << 8 | 0xFF)
            })
        })
        .when(selected, |s| s.bg(rgba(c.selected_bg)))
        .when(!selected, |s| s.hover(|s| s.bg(rgba(c.sidebar_item_hover))))
        .text_size(px(11.0))
        .text_color(if selected { rgb(c.text_main) } else { rgb(c.text_sub) })
        .cursor_pointer()
        .id(gpui_kit::SharedString::new(id))
        .tab_index(0)
        .focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(cx.listener(move |this, _, window, cx| click_action(this, window, cx)))
        .on_key_down(cx.listener(move |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_action(this, window, cx);
            }
        }))
        .child(label)
        .into_any_element()
}

/// The application composes settings pages with the retained window state.
pub(crate) fn toggle_window(cx: &mut gpui_kit::App) {
    crate::settings::toggle_window(cx, render_page);
}

/// 托盘自绘菜单「调整当前歌曲偏移」：打开设置并直达单曲偏移页。
pub(crate) fn open_offset_settings(cx: &mut gpui_kit::App) {
    crate::settings::open_window_at(cx, render_page, 6);
}

fn render_page(
    settings: &mut crate::settings::SettingsWindow,
    page: usize,
    width: crate::settings::LayoutWidth,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<crate::settings::SettingsWindow>,
) -> gpui_kit::AnyElement {
    match page {
        0 => onboarding::getting_started_page(settings, width, cx),
        1 => sources::sources_page(settings, cx),
        2 => lyrics::lyrics_page(width, cx),
        3 => appearance::appearance_page(settings, window, cx),
        4 => general::general_page(window, cx),
        5 => general::hotkeys_page(settings, cx),
        6 => general::offset_page(settings, window, cx),
        7 => general::advanced_page(cx),
        8 => lyrics::matching_page(cx),
        9 => onboarding::about_page(width, window, cx),
        10 => sources::player_compat_page(),
        11 => appearance::typography_page(settings, window, cx),
        12 => appearance::theme_page(cx),
        13 => spectrum::spectrum_tuning_page(settings, window, cx),
        14 => appearance::display_page(cx),
        15 => performance::performance_page(settings, cx),
        _ => crate::settings::placeholder_body(),
    }
}
