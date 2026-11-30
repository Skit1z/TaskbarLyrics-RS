//! 播放源 / 播放器兼容 页面（agent/sources）。
use gpui_kit::{Context, IntoElement};

use crate::settings::SettingsWindow;

pub(crate) fn sources_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn player_compat_page() -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}
