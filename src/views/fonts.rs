//! The same unmodified font files bundled with TaskbarLyrics, registered privately.
//! The *selected* family is app-wide state so the lyric renderer can pick a
//! system font without changing every `gpui::font(...)` call site. When the
//! requested family is not installed, the bundled Source Han Sans SC is used.
use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{OnceLock, RwLock};

pub const FAMILY: &str = "Source Han Sans SC";

/// 全局字体家族：默认即随包字体；`set_family` 会做可用性回退。
/// 保存 `&'static str` 是为了让 `family()` 能直接交给 `gpui::font`。
static FAMILY_STATE: OnceLock<RwLock<&'static str>> = OnceLock::new();

fn family_state() -> &'static RwLock<&'static str> {
    FAMILY_STATE.get_or_init(|| RwLock::new(FAMILY))
}

/// 系统字体是否可用：可用时才选用请求字体，否则回退随包字体。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontAvailability {
    Available,
    Unavailable,
}

/// 纯选择逻辑：空名或明确不可用时使用随包字体。
fn choose_family(name: &str, available: FontAvailability) -> &str {
    let name = name.trim();
    if matches!(available, FontAvailability::Available) && !name.is_empty() && !name.eq_ignore_ascii_case(FAMILY) {
        name
    } else {
        FAMILY
    }
}

/// 系统字体是否安装（Windows 字体注册表）。gpui 本身也会再做一次字形回退。
#[cfg(target_os = "windows")]
fn system_font_available(name: &str) -> bool {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ,
    };

    let subkey = HSTRING::from(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts");
    let mut hkey = HKEY(std::ptr::null_mut());
    // SAFETY: `hkey` is a live stack-local HKEY that the call only writes on success, and `subkey` is an HSTRING whose buffer outlives the call.
    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut count = 0u32;
        let queried = RegQueryInfoKeyW(
            hkey,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&mut count),
            None,
            None,
            None,
            None,
        );
        if queried.is_err() {
            let _ = RegCloseKey(hkey);
            return false;
        }
        let needle = name.trim().to_ascii_lowercase();
        let mut found = false;
        for index in 0..count {
            let mut buffer = [0u16; 256];
            let mut len = buffer.len() as u32;
            if RegEnumValueW(
                hkey,
                index,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }
            let entry = String::from_utf16_lossy(&buffer[..len as usize]).to_ascii_lowercase();
            // 注册表键名形如 "Microsoft YaHei (TrueType)" / "Segoe UI (TrueType)"。
            if entry == needle
                || entry.starts_with(&needle)
                || entry.contains(&format!("{needle} ("))
            {
                found = true;
                break;
            }
        }
        let _ = RegCloseKey(hkey);
        found
    }
}

#[cfg(not(target_os = "windows"))]
fn system_font_available(name: &str) -> bool {
    // 非 Windows 构建无法查询字体注册表，交给 gpui 自身的字形回退。
    !name.trim().is_empty()
}

/// 选择字体家族；不可用时回退内置字体。配置载入与设置页切换都走这里。
pub fn set_family(name: &str) {
    let available = system_font_available(name) || name.trim().eq_ignore_ascii_case(FAMILY);
    let chosen = choose_family(name, if available { FontAvailability::Available } else { FontAvailability::Unavailable });
    let leaked: &'static str = if chosen == FAMILY {
        FAMILY
    } else {
        static INTERNED: OnceLock<std::sync::Mutex<std::collections::HashMap<String, &'static str>>> = OnceLock::new();
        let mut names = INTERNED.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        names.entry(chosen.to_string()).or_insert_with(|| Box::leak(chosen.to_string().into_boxed_str()))
    };
    *family_state().write().unwrap_or_else(|poisoned| poisoned.into_inner()) = leaked;
}

/// 当前生效的字体家族（`gpui::font` 可直接使用）。
pub fn family() -> &'static str {
    *family_state().read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// User-facing weight choice. Bold is the historic default (the original
/// taskbar style uses `--font-weight: 500`, but the Rust port has always
/// shaped with the bundled Bold face).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontWeight {
    Light,
    Regular,
    Medium,
    SemiBold,
    #[default]
    Bold,
}

impl FontWeight {
    pub fn gpui_weight(self) -> gpui_kit::FontWeight {
        match self {
            Self::Light => gpui_kit::FontWeight::LIGHT,
            Self::Regular => gpui_kit::FontWeight::NORMAL,
            Self::Medium => gpui_kit::FontWeight::MEDIUM,
            Self::SemiBold => gpui_kit::FontWeight::SEMIBOLD,
            Self::Bold => gpui_kit::FontWeight::BOLD,
        }
    }

    fn code(self) -> u8 {
        match self { Self::Regular => 0, Self::Bold => 1, Self::Light => 2, Self::Medium => 3, Self::SemiBold => 4 }
    }
}

// The weight is an app-wide presentation setting. Keeping it here (instead of
// adding a field to `Colors`/`Frame`) leaves the existing struct literals in
// ui.rs source-compatible.
static WEIGHT: AtomicU8 = AtomicU8::new(1); // FontWeight::Bold

pub fn set_font_weight(weight: FontWeight) {
    WEIGHT.store(weight.code(), Ordering::Relaxed);
}

pub fn font_weight() -> FontWeight {
    match WEIGHT.load(Ordering::Relaxed) {
        0 => FontWeight::Regular, 2 => FontWeight::Light, 3 => FontWeight::Medium,
        4 => FontWeight::SemiBold, _ => FontWeight::Bold,
    }
}

static REGISTERED_FACES: AtomicU8 = AtomicU8::new(0);

/// Locate an external asset under `<exe_dir>/assets/<rel>`, falling back to
/// `<cwd>/assets/<rel>` and `CARGO_MANIFEST_DIR/assets/<rel>` (for `cargo run`/`test`).
pub fn find_asset(rel: &str) -> Option<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("assets").join(rel);
            if p.is_file() { return Some(p); }
        }
    }
    let cwd = std::path::Path::new("assets").join(rel);
    if cwd.is_file() { return Some(cwd); }
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(rel);
    if manifest.is_file() { return Some(manifest); }
    None
}

pub fn ensure_weight(cx: &gpui_kit::App, weight: FontWeight) -> anyhow::Result<()> {
    // 仅在使用内置思源黑体时加载 ~16MB OTF 字库；选用系统字体时跳过以节省常驻内存。
    if family() != FAMILY {
        return Ok(());
    }
    let bold = matches!(weight, FontWeight::Bold | FontWeight::SemiBold);
    let bit = if bold { 2 } else { 1 };
    if REGISTERED_FACES.load(Ordering::Relaxed) & bit != 0 { return Ok(()); }
    let rel = if bold { "fonts/SourceHanSansSC-Bold.otf" } else { "fonts/SourceHanSansSC-Regular.otf" };
    let Some(path) = find_asset(rel) else {
        // Without-font build or missing bundled font: fall back to system UI font cleanly.
        if family() == FAMILY {
            set_family("Microsoft YaHei UI");
        }
        return Ok(());
    };
    let data = std::fs::read(&path)?;
    cx.text_system().add_fonts(vec![Cow::Owned(data)])?;
    REGISTERED_FACES.fetch_or(bit, Ordering::Relaxed);
    Ok(())
}
/// 注册字脸的粗细：随包粗体面或常规面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisteredFace {
    Bold,
    Regular,
}

pub fn register(cx: &gpui_kit::App, face: RegisteredFace) -> anyhow::Result<()> {
    ensure_weight(cx, match face { RegisteredFace::Bold => FontWeight::Bold, RegisteredFace::Regular => FontWeight::Regular })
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

    #[test]
    fn family_selection_falls_back_to_bundled_font() {
        assert_eq!(choose_family("   ", FontAvailability::Available), FAMILY);
        assert_eq!(choose_family("Not Installed", FontAvailability::Unavailable), FAMILY);
        assert_eq!(choose_family(FAMILY, FontAvailability::Unavailable), FAMILY);
        assert_eq!(choose_family("Microsoft YaHei UI", FontAvailability::Available), "Microsoft YaHei UI");
    }

    #[test]
    fn family_is_app_wide_and_restorable() {
        let before = family();
        set_family("Definitely Missing Font");
        assert_eq!(family(), FAMILY);
        set_family(FAMILY);
        assert_eq!(family(), FAMILY);
        *family_state().write().unwrap() = before;
    }
}
