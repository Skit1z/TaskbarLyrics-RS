//! 歌词 / 歌词匹配 页面（agent/lyrics-pages）。
use gpui_kit::{Context, IntoElement};

use crate::settings::SettingsWindow;

pub(crate) fn lyrics_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn matching_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}
