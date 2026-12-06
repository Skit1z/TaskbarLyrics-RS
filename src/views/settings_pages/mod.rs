//! Settings pages share their retained state through SettingsWindow.
pub mod onboarding;
pub mod sources;
pub mod lyrics;
pub mod appearance;
pub mod general;
pub mod performance;
pub mod spectrum;

mod choice;
use choice::choice;

pub(super) fn card_base() -> gpui_kit::Div {
    use gpui_kit::{px, rgb, rgba, Styled};
    let c = crate::settings::colors();
    gpui_kit::div()
        .p_3()
        .rounded(px(9.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgb(c.card_bg))
}

pub(super) fn section_head(title: &'static str, desc: &'static str) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, IntoElement, ParentElement, Styled};
    gpui_kit::div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(gpui_kit::div().text_size(px(12.5)).child(crate::i18n::text(title)))
        .child(
            gpui_kit::div()
                .text_size(px(10.5))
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
    use gpui_kit::{px, rgb, IntoElement, ParentElement, Styled};
    gpui_kit::div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .child(
            gpui_kit::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(gpui_kit::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                .child(
                    gpui_kit::div()
                        .text_size(px(10.5))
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
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(rgba(c.card_border << 8 | 0x80))
        .child(
            gpui_kit::div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    gpui_kit::div()
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(crate::i18n::text(title)),
                )
                .child(
                    gpui_kit::div()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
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
        .child(head)
}

pub(super) fn titled_card(title: &str, desc: &str) -> gpui_kit::Div {
    card_with(title, desc, None)
}

pub(super) fn row(label: &str, desc: &str, control: gpui_kit::AnyElement) -> gpui_kit::AnyElement {
    use gpui_kit::{px, rgb, IntoElement, ParentElement, Styled};
    let c = crate::settings::colors();
    let mut copy = gpui_kit::div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(px(150.0))
        .flex_1()
        .child(
            gpui_kit::div()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .child(crate::i18n::text(label)),
        );
    if !desc.is_empty() {
        copy = copy.child(
            gpui_kit::div()
                .text_size(px(10.5))
                .line_height(px(14.0))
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
        .gap_4()
        .min_h(px(52.0))
        .px_4()
        .py_2()
        .child(copy)
        .child(gpui_kit::div().max_w_full().child(control))
        .into_any_element()
}

/// The application composes settings pages with the retained window state.
pub(crate) fn toggle_window(cx: &mut gpui_kit::App) {
    crate::settings::toggle_window(cx, render_page);
}

fn render_page(
    settings: &mut crate::settings::SettingsWindow,
    page: usize,
    narrow: bool,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<crate::settings::SettingsWindow>,
) -> gpui_kit::AnyElement {
    match page {
        0 => onboarding::getting_started_page(narrow, cx),
        1 => sources::sources_page(settings, cx),
        2 => lyrics::lyrics_page(narrow, cx),
        3 => appearance::appearance_page(settings, window, cx),
        4 => general::general_page(window, cx),
        5 => general::hotkeys_page(settings, cx),
        6 => general::offset_page(settings, window, cx),
        7 => general::advanced_page(cx),
        8 => lyrics::matching_page(cx),
        9 => onboarding::about_page(narrow, window, cx),
        10 => sources::player_compat_page(),
        11 => appearance::typography_page(settings, window, cx),
        12 => appearance::theme_page(cx),
        13 => spectrum::spectrum_tuning_page(settings, window, cx),
        14 => appearance::display_page(cx),
        15 => performance::performance_page(settings, cx),
        _ => crate::settings::placeholder_body(),
    }
}
