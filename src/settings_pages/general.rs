//! 常规 / 快捷键 / 单曲偏移 / 高级 页面（agent/general）。
use gpui_kit::{Context, IntoElement};

use crate::settings::SettingsWindow;

pub(crate) fn general_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn hotkeys_page(
    _this: &mut SettingsWindow,
    _cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn offset_page(
    _this: &mut SettingsWindow,
    _cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}

pub(crate) fn advanced_page(_cx: &mut Context<SettingsWindow>) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}
