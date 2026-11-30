//! The same unmodified font files bundled with TaskbarLyrics, registered privately.
use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

pub const FAMILY: &str = "Source Han Sans SC";

/// User-facing weight choice. Bold is the historic default (the original
/// taskbar style uses `--font-weight: 500`, but the Rust port has always
/// shaped with the bundled Bold face).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontWeight {
    Regular,
    #[default]
    Bold,
}

impl FontWeight {
    pub fn gpui_weight(self) -> gpui_kit::FontWeight {
        match self {
            Self::Regular => gpui_kit::FontWeight::NORMAL,
            Self::Bold => gpui_kit::FontWeight::BOLD,
        }
    }

    fn code(self) -> u8 {
        match self { Self::Regular => 0, Self::Bold => 1 }
    }
}

// The weight is an app-wide presentation setting. Keeping it here (instead of
// adding a field to `Colors`/`Frame`) leaves the existing struct literals in
// ui.rs source-compatible.
static WEIGHT: AtomicU8 = AtomicU8::new(1); // FontWeight::Bold

#[allow(dead_code)] // called from ui.rs/settings once the weight toggle is wired
pub fn set_font_weight(weight: FontWeight) {
    WEIGHT.store(weight.code(), Ordering::Relaxed);
}

pub fn font_weight() -> FontWeight {
    if WEIGHT.load(Ordering::Relaxed) == FontWeight::Regular.code() {
        FontWeight::Regular
    } else {
        FontWeight::Bold
    }
}

pub fn register(cx: &gpui_kit::App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.otf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SourceHanSansSC-Bold.otf")),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_maps_to_the_registered_faces() {
        assert_eq!(FontWeight::Regular.gpui_weight(), gpui_kit::FontWeight::NORMAL);
        assert_eq!(FontWeight::Bold.gpui_weight(), gpui_kit::FontWeight::BOLD);
        assert_eq!(FontWeight::default(), FontWeight::Bold);
        assert_eq!(FontWeight::Regular.code(), 0);
        assert_eq!(FontWeight::Bold.code(), 1);
    }
}
