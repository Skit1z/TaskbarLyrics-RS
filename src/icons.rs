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
const CHEVRON_DOWN: &str = r##"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6 8 10.5 12.5 6"/></svg>"##;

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
const TRAY_BLACK: &[u8] = include_bytes!("../assets/player-icons/tray-black.ico");
const TRAY_WHITE: &[u8] = include_bytes!("../assets/player-icons/tray-white.ico");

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
        map.insert("chevron-down.svg", CHEVRON_DOWN);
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

/// 播放器 key/AUMID → GPUI 资源路径：优先内嵌资源，未知播放器尝试从 AppsFolder 或进程 exe 提取原生图标。
pub fn player_icon_source(key: &str) -> SharedString {
    let builtin = player_icon_asset(key);
    if builtin != "player-other.svg" {
        return SharedString::from(builtin);
    }
    if !key.trim().is_empty() && native_player_icon_png(key).is_some() {
        return SharedString::from(format!("native-player-icon/{}", key.trim()));
    }
    SharedString::from("player-other.svg")
}

fn decode_ico_rgba(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    let icon = image::load_from_memory_with_format(bytes, image::ImageFormat::Ico).ok()?;
    let rgba = icon.to_rgba8();
    let rgba = if rgba.width() == size && rgba.height() == size {
        rgba
    } else {
        image::imageops::resize(&rgba, size, size, image::imageops::FilterType::Lanczos3)
    };
    Some(rgba.into_raw())
}

/// 将内嵌的应用图标解码为指定尺寸的 RGBA，供托盘图标使用。
pub fn app_icon_rgba(size: u32) -> Option<Vec<u8>> {
    decode_ico_rgba(APP_ICON, size)
}

/// 托盘线条图标：深色任务栏用白色变体，浅色任务栏用黑色变体。
pub fn tray_icon_rgba(on_dark_taskbar: bool, size: u32) -> Option<Vec<u8>> {
    decode_ico_rgba(if on_dark_taskbar { TRAY_WHITE } else { TRAY_BLACK }, size)
}

#[derive(Clone)]
struct ResolvedShellApp {
    display_name: Option<String>,
    icon_png: Option<Vec<u8>>,
}

static SHELL_APP_CACHE: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, Option<ResolvedShellApp>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

pub fn native_player_display_name(app_id: &str) -> Option<String> {
    resolve_shell_app(app_id).and_then(|app| app.display_name)
}

pub fn native_player_icon_png(app_id: &str) -> Option<Vec<u8>> {
    resolve_shell_app(app_id).and_then(|app| app.icon_png)
}

fn resolve_shell_app(app_id: &str) -> Option<ResolvedShellApp> {
    let key = app_id.trim();
    if key.is_empty() {
        return None;
    }
    if let Ok(cache) = SHELL_APP_CACHE.lock() {
        if let Some(cached) = cache.get(key) {
            return cached.clone();
        }
    }
    let resolved = query_shell_app_windows(key);
    if let Ok(mut cache) = SHELL_APP_CACHE.lock() {
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key.to_string(), resolved.clone());
    }
    resolved
}

fn query_shell_app_windows(app_id: &str) -> Option<ResolvedShellApp> {
    use windows::core::{HSTRING, Interface, PWSTR};
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY,
        SIIGBF_ICONONLY,
    };

    // SAFETY: CoInitializeEx takes an optional reserved pointer and an apartment flag, performs no pointer writes, and its RPC_E_CHANGED_MODE result is irrelevant when the thread is already initialized.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let apps_folder_path = format!("shell:AppsFolder\\{app_id}");
    // SAFETY: The parsing name is a temporary HSTRING that stays alive for the call, the bind context is None, and the returned reference-counted IShellItem is owned; failure folds into None.
    let item: Option<IShellItem> = unsafe {
        SHCreateItemFromParsingName(&HSTRING::from(&apps_folder_path), None).ok()
    };
    let is_apps_folder = item.is_some();
    let item = item.or_else(|| {
        let exe_path = resolve_process_exe_path(app_id)?;
        // SAFETY: Same contract as the call above: the HSTRING temporary is valid for the duration of the call, no bind context is passed, and any error is folded into None before the item is used.
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(&exe_path), None).ok() }
    })?;

    let display_name = if is_apps_folder {
        // SAFETY: item is a live IShellItem obtained above, and GetDisplayName returns ownership of its PWSTR through a Result, so no uninitialized output is ever read.
        unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }
            .ok()
            .map(|pw: PWSTR| {
                // SAFETY: The PWSTR comes from a successful GetDisplayName and is a NUL-terminated COM-allocated string that stays alive until the CoTaskMemFree call below.
                let s = unsafe { pw.to_string() }.unwrap_or_default();
                // SAFETY: The pointer was allocated by the shell with CoTaskMemAlloc, is freed exactly once here, and is never dereferenced or reused after this line.
                unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast())) };
                s.trim().to_string()
            })
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let icon_png = item
        .cast::<IShellItemImageFactory>()
        .ok()
        .and_then(|factory| {
            // SAFETY: factory is a live IShellItemImageFactory cloned by cast, the SIZE is passed by value, and the returned HBITMAP is owned by the caller and handed to hbitmap_to_png for disposal.
            unsafe { factory.GetImage(SIZE { cx: 64, cy: 64 }, SIIGBF_ICONONLY) }.ok()
        })
        .and_then(hbitmap_to_png);

    Some(ResolvedShellApp {
        display_name,
        icon_png,
    })
}

fn resolve_process_exe_path(app_id: &str) -> Option<String> {
    use std::path::Path;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let candidate = Path::new(app_id);
    if candidate.is_absolute() && candidate.is_file() {
        return Some(app_id.to_string());
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(app_id)
        .trim();
    if stem.is_empty() {
        return None;
    }
    let target_exe = format!("{}.exe", stem.to_ascii_lowercase());

    // SAFETY: CreateToolhelp32Snapshot takes only scalar arguments and returns a snapshot handle; failure yields an invalid handle that .ok()? discards before the handle is used.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = None;
    // SAFETY: snap is the live snapshot handle and entry is a stack PROCESSENTRY32W whose dwSize field is pre-set to its own size, which is what Process32FirstW requires.
    let mut has_entry = unsafe { Process32FirstW(snap, &mut entry) }.is_ok();
    while has_entry {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();
        if exe_name == target_exe {
            if let Ok(proc_handle) =
                // SAFETY: OpenProcess takes only scalar arguments taken from the snapshot record; it may fail for protected processes, and that failure is matched by the Ok/Err check wrapping it.
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) }
            {
                let mut buf = [0u16; 1024];
                let mut size = buf.len() as u32;
                // SAFETY: buf is a 1024-element stack array whose capacity is stored in size, so the callee writes at most that many u16 units and NUL-terminates inside the buffer.
                let ok = unsafe {
                    QueryFullProcessImageNameW(
                        proc_handle,
                        PROCESS_NAME_WIN32,
                        PWSTR(buf.as_mut_ptr()),
                        &mut size,
                    )
                }
                .is_ok();
                // SAFETY: proc_handle was opened by the successful OpenProcess above and is not used afterwards, so the handle is closed exactly once with no other owner.
                let _ = unsafe { CloseHandle(proc_handle) };
                if ok && size > 0 {
                    found = Some(String::from_utf16_lossy(&buf[..size as usize]));
                    break;
                }
            }
        }
        // SAFETY: snap is still open and entry keeps dwSize equal to size_of::<PROCESSENTRY32W>(), so the callee writes only within that stack record.
        has_entry = unsafe { Process32NextW(snap, &mut entry) }.is_ok();
    }
    // SAFETY: The snapshot handle was created by CreateToolhelp32Snapshot above and is closed exactly once here after the enumeration loop has finished.
    let _ = unsafe { CloseHandle(snap) };
    found
}

fn hbitmap_to_png(hbmp: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };

    let mut bmp = BITMAP::default();
    // SAFETY: bmp is a stack BITMAP and the size passed equals size_of::<BITMAP>(), so GetObjectW writes at most that many bytes into a correctly aligned destination buffer.
    let got = unsafe {
        GetObjectW(
            hbmp.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bmp as *mut BITMAP).cast()),
        )
    };
    let w = u32::try_from(bmp.bmWidth.clamp(1, 256)).unwrap_or(1);
    let h = u32::try_from(bmp.bmHeight.abs().clamp(1, 256)).unwrap_or(1);
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight == 0 {
        // SAFETY: hbmp is the HBITMAP produced by IShellItemImageFactory::GetImage and owned by this function, so deleting it on the early-return path is that single owner releasing it.
        let _ = unsafe { DeleteObject(hbmp.into()) };
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: i32::try_from(w).unwrap_or(1),
            biHeight: -i32::try_from(h).unwrap_or(1), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; usize::try_from(w * h * 4).unwrap_or(0)];
    // SAFETY: CreateCompatibleDC takes only an optional source DC and returns a fresh DC handle; an invalid result is detected by is_invalid() before the handle is used at all.
    let hdc = unsafe { CreateCompatibleDC(None) };
    let lines = if !hdc.is_invalid() {
        // SAFETY: bgra holds exactly w*h*4 bytes as declared by the 32-bpp top-down BITMAPINFOHEADER, hdc is verified non-invalid, and hbmp stays alive until after the conversion.
        unsafe {
            GetDIBits(
                hdc,
                hbmp,
                0,
                h,
                Some(bgra.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        }
    } else {
        0
    };
    if !hdc.is_invalid() {
        // SAFETY: hdc was created by CreateCompatibleDC above, is checked for validity, and is not used after this point, so it is released exactly once.
        let _ = unsafe { DeleteDC(hdc) };
    }
    // SAFETY: hbmp is still owned by this function after GetDIBits has finished reading it, and this is the only deletion on the success path.
    let _ = unsafe { DeleteObject(hbmp.into()) };
    if lines == 0 {
        return None;
    }
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // BGRA -> RGBA
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&bgra, w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

impl AssetSource for PanelAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(app_id) = path.strip_prefix("native-player-icon/") {
            if let Some(png) = native_player_icon_png(app_id) {
                return Ok(Some(std::borrow::Cow::Owned(png)));
            }
            return Ok(Some(std::borrow::Cow::Borrowed(PLAYER_OTHER)));
        }
        match path {
            "lock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/lock.svg")))),
            "unlock.svg" => return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!("../assets/unlock.svg")))),
            _ => {}
        }

        if let Some(data) = self.binary.get(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(*data)));
        }
        if let Some(svg) = self.map.get(path) {
            return Ok(Some(std::borrow::Cow::Owned(svg.as_bytes().to_vec())));
        }
        // gpui-component 的窗口按钮、对话框关闭等内置图标来自 gpui-kit 默认资源；
        // 本项目自带 AssetSource 覆盖了全部路径，必须显式回退，否则这些图标会
        // 静默加载失败（按钮可见但图标空白）。
        match gpui_kit::assets::Assets::new("").load(path) {
            Ok(Some(data)) => Ok(Some(data)),
            _ => Ok(None),
        }
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Set both caption and Alt-Tab/taskbar icons from the executable's embedded resource.
#[expect(clippy::manual_dangling_ptr, reason = "1 是 MAKEINTRESOURCE 资源 ID 而非空指针，改 dangling() 会导致图标加载失败")]
pub fn apply_native_icon(hwnd: windows::Win32::Foundation::HWND) {
    use std::sync::{Mutex, OnceLock};
    use windows::core::PCWSTR;
    use windows::Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};
    static ICONS: OnceLock<(isize, isize)> = OnceLock::new();
    static ASSIGNED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
    let mut assigned = ASSIGNED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if assigned.contains(&(hwnd.0 as isize)) { return; }
    // SAFETY: The closure only calls Win32 loaders that return owned HICON or HINSTANCE values: the module handle is for this process, MAKEINTRESOURCE(1) is a constant id, and the icons are cached for the process lifetime.
    let (small, big) = *ICONS.get_or_init(|| unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return (0,0); };
        // build.rs 把 app-icon.ico 以资源 ID 1 嵌入；MAKEINTRESOURCE(1) 才能加载到图标组。
        let load = |size| LoadImageW(Some(module.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|handle| handle.0 as isize).unwrap_or(0);
        (load(GetSystemMetrics(SM_CXSMICON)), load(GetSystemMetrics(SM_CXICON)))
    });
    if small == 0 || big == 0 { return; }
    // SAFETY: hwnd is the caller's live window and both icon handles come from LoadImageW and are retained in ICONS, so the WM_SETICON messages receive valid handles and no borrowed pointers.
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
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) {return Err("支持 PNG、JPEG、WebP 图标。".into());}
    let reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if width > 4096 || height > 4096 {return Err("图标尺寸不能超过 4096×4096。".into());}
    let image = image::load_from_memory_with_format(bytes, format).map_err(|e| e.to_string())?.thumbnail(128, 128);
    #[cfg(test)]
    let directory = std::env::temp_dir().join(format!("taskbar-lyrics-unit-icons-{}", std::process::id()));
    #[cfg(not(test))]
    let directory = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("taskbar-lyrics-rs/player-icons");
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let file = directory.join(format!("{:x}.png", sha2::Sha256::digest(bytes)));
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
