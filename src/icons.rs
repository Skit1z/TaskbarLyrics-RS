//! 内嵌控制面板图标（SVG 取自原版 .NET 的 ControlPanel，视觉对齐原版）。
//! 手册 3.2：AssetSource.load 返回 Cow::Owned；list 带 path 参数。

use std::collections::HashMap;

use gpui_kit::{AssetSource, SharedString};

const PREV: &str = r##"<svg viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M18.1 5.2c.8-.5 1.9.1 1.9 1.1v11.4c0 1-1.1 1.6-1.9 1.1l-8.5-5.7a1.3 1.3 0 0 1 0-2.2l8.5-5.7Z"/><path d="M5 5.5v13"/></svg>"##;
const NEXT: &str = r##"<svg viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5.9 5.2C5.1 4.7 4 5.3 4 6.3v11.4c0 1 1.1 1.6 1.9 1.1l8.5-5.7a1.3 1.3 0 0 0 0-2.2L5.9 5.2Z"/><path d="M19 5.5v13"/></svg>"##;
const PLAY: &str = r##"<svg viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.6c0-.95 1.05-1.5 1.83-.97l9 6.18c.82.56.82 1.82 0 2.38l-9 6.18C9.05 19.9 8 19.35 8 18.4V5.6Z"/></svg>"##;
const PAUSE: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M8 5.5v13m8-13v13"/></svg>"##;
const NOTE: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/></svg>"##;
const COVER_PANEL: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><path d="M7 9h10M7 15h4"/><circle cx="16" cy="15" r="1.4"/></svg>"##;

pub struct PanelAssets {
    map: HashMap<&'static str, &'static str>,
}

impl PanelAssets {
    pub fn new() -> Self {
        let mut map = HashMap::new();
        map.insert("prev.svg", PREV);
        map.insert("next.svg", NEXT);
        map.insert("play.svg", PLAY);
        map.insert("pause.svg", PAUSE);
        map.insert("note.svg", NOTE);
        map.insert("cover-panel.svg", COVER_PANEL);
        Self { map }
    }
}

impl AssetSource for PanelAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path {
            "lock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/lock.svg")))),
            "unlock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/unlock.svg")))),
            _ => {}
        }

        Ok(self
            .map
            .get(path)
            .map(|svg| std::borrow::Cow::Owned(svg.as_bytes().to_vec())))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
