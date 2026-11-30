//! 显示与外观 / 文字与颜色 / 主题与色板 / 显示器 页面（agent/appearance）。
use gpui_kit::{Context, IntoElement};

use crate::settings::SettingsWindow;

pub(crate) fn appearance_page(
    _this: &mut SettingsWindow,
    _cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn typography_page(
    _this: &mut SettingsWindow,
    _cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn theme_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn display_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}
