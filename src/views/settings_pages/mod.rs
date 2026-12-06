//! Settings pages share their retained state through SettingsWindow.
pub mod onboarding;
pub mod sources;
pub mod lyrics;
pub mod appearance;
pub mod general;
pub mod spectrum;

mod choice;
use choice::choice;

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
        _ => crate::settings::placeholder_body(),
    }
}
