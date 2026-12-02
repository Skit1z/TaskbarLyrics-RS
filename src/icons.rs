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

/// 播放器图标（取自原版 TaskbarLyrics 的 PlayerIcons 资源，随程序一起嵌入）。
const PLAYER_NETEASE: &[u8] = include_bytes!("../assets/player-icons/netease.png");
const PLAYER_QQ: &[u8] = include_bytes!("../assets/player-icons/qq.png");
const PLAYER_KUGOU: &[u8] = include_bytes!("../assets/player-icons/kugou.png");
const PLAYER_SPOTIFY: &[u8] = include_bytes!("../assets/player-icons/spotify.png");
const PLAYER_APPLE: &[u8] = include_bytes!("../assets/player-icons/apple.png");
const PLAYER_SODA: &[u8] = include_bytes!("../assets/player-icons/soda.png");
const PLAYER_FOOBAR: &[u8] = include_bytes!("../assets/player-icons/foobar.png");
const PLAYER_BROWSER: &[u8] = include_bytes!("../assets/player-icons/browser.png");
const PLAYER_OTHER: &[u8] = include_bytes!("../assets/player-icons/other.svg");
const APP_ICON: &[u8] = include_bytes!("../assets/player-icons/app-icon.ico");

pub struct PanelAssets {
    map: HashMap<&'static str, &'static str>,
    binary: HashMap<&'static str, &'static [u8]>,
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
        let mut binary = HashMap::new();
        binary.insert("player-netease.png", PLAYER_NETEASE);
        binary.insert("player-qq.png", PLAYER_QQ);
        binary.insert("player-kugou.png", PLAYER_KUGOU);
        binary.insert("player-spotify.png", PLAYER_SPOTIFY);
        binary.insert("player-apple.png", PLAYER_APPLE);
        binary.insert("player-soda.png", PLAYER_SODA);
        binary.insert("player-foobar.png", PLAYER_FOOBAR);
        binary.insert("player-browser.png", PLAYER_BROWSER);
        binary.insert("player-other.svg", PLAYER_OTHER);
        binary.insert("app-icon.ico", APP_ICON);
        Self { map, binary }
    }
}

/// 播放器 key → 内嵌图标资源名（供设置页面与封面回退使用）。
pub fn player_icon_asset(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    match lower.as_str() {
        "netease" | "网易云音乐" | "cloudmusic" => "player-netease.png",
        "qqmusic" | "qq音乐" | "qq 音乐" => "player-qq.png",
        "kugou" | "酷狗音乐" => "player-kugou.png",
        "spotify" => "player-spotify.png",
        "applemusic" | "apple music" => "player-apple.png",
        "sodamusic" | "汽水音乐" => "player-soda.png",
        "foobar2000" => "player-foobar.png",
        "browser" | "浏览器" => "player-browser.png",
        _ if lower.contains("cloudmusic") || lower.contains("netease") => "player-netease.png",
        _ if lower.contains("qqmusic") => "player-qq.png",
        _ if lower.contains("kugou") => "player-kugou.png",
        _ if lower.contains("spotify") => "player-spotify.png",
        _ if lower.contains("apple") => "player-apple.png",
        _ if lower.contains("soda") => "player-soda.png",
        _ if lower.contains("foobar") => "player-foobar.png",
        _ => "player-other.svg",
    }
}

impl AssetSource for PanelAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path {
            "lock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/lock.svg")))),
            "unlock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/unlock.svg")))),
            _ => {}
        }

        if let Some(data) = self.binary.get(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(*data)));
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

/// Set both caption and Alt-Tab/taskbar icons from the executable's embedded resource.
pub fn apply_native_icon(title: &str) {
    use std::sync::{Mutex, OnceLock};
    use windows::core::PCWSTR;
    use windows::Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};
    static ICONS: OnceLock<(isize, isize)> = OnceLock::new();
    static ASSIGNED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    let Some(hwnd) = crate::overlay::own_window(title) else { return; };
    let mut assigned = ASSIGNED.lock().unwrap();
    if assigned.contains(&(hwnd.0 as isize)) { return; }
    let (small, big) = *ICONS.get_or_init(|| unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return (0,0); };
        let load = |size| LoadImageW(Some(module.into()), PCWSTR(std::ptr::dangling::<u16>()), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|handle| handle.0 as isize).unwrap_or(0);
        (load(GetSystemMetrics(SM_CXSMICON)), load(GetSystemMetrics(SM_CXICON)))
    });
    if small == 0 || big == 0 { return; }
    unsafe {
        SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small)));
        SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big)));
    }
    assigned.push(hwnd.0 as isize);
}

/// Validate and retain an uploaded icon independently of the original file.
pub fn import_player_icon(bytes: &[u8]) -> Result<String, String> {
    use sha2::Digest;
    if bytes.is_empty() || bytes.len() > 128 * 1024 {return Err("图标须小于等于 128 KB。".into());}
    let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) {return Err("支持 PNG、JPEG、WebP 图标。".into());}
    let reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if width > 4096 || height > 4096 {return Err("图标尺寸不能超过 4096×4096。".into());}
    let image = image::load_from_memory_with_format(&bytes, format).map_err(|e| e.to_string())?.thumbnail(128, 128);
    #[cfg(test)]
    let directory = std::env::temp_dir().join(format!("taskbar-lyrics-unit-icons-{}", std::process::id()));
    #[cfg(not(test))]
    let directory = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("taskbar-lyrics-rs/player-icons");
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let file = directory.join(format!("{:x}.png", sha2::Sha256::digest(&bytes)));
    image.save(&file).map_err(|e| e.to_string())?;
    Ok(file.display().to_string())
}

#[cfg(test)]
mod uploaded_icon_tests {
    use super::*;
    #[test]
    fn uploaded_icons_reject_invalid_data_and_survive_the_original_file() {
        assert!(import_player_icon(b"not an image").is_err());
        assert!(import_player_icon(&vec![0u8; 128*1024+1]).is_err());
        let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]));
        let mut buffer = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image).write_to(&mut buffer, image::ImageFormat::Png).unwrap();
        let path = import_player_icon(buffer.get_ref()).unwrap();
        drop(buffer);
        let decoded = image::open(&path).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [10, 20, 30, 255]);
    }
}
