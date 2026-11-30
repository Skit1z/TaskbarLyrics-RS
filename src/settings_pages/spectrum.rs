//! 频谱调参 页面（agent/spectrum-page）。
use gpui_kit::{Context, IntoElement};

use crate::settings::SettingsWindow;

pub(crate) fn spectrum_tuning_page(
    _this: &mut SettingsWindow,
    _cx: &mut Context<SettingsWindow>,
) -> gpui_kit::AnyElement {
    gpui_kit::div().into_any_element()
}
