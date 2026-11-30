//! The same unmodified font files bundled with TaskbarLyrics, registered privately.
use std::borrow::Cow;

pub const FAMILY: &str = "Source Han Sans SC";

pub fn register(cx: &gpui_kit::App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.otf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SourceHanSansSC-Bold.otf")),
    ])
}
