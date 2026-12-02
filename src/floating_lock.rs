//! Click-through controller & cover hit target:
//! GPUI uses `WS_EX_NOREDIRECTIONBITMAP` (DirectComposition), where `WM_NCHITTEST -> HTTRANSPARENT`
//! only passes input within the same thread and NEVER reaches Explorer's taskbar process.
//! Setting `WS_EX_TRANSPARENT` on the overlay makes the lyrics area 100% OS-level click-through
//! to the Windows 11 taskbar (native right-click menu), while a tiny invisible layered target
//! keeps only the cover square interactive (both in embedded mode and locked floating mode).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::{Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};

static UNLOCK: OnceLock<isize> = OnceLock::new();
static COVER_TARGET_ACTIVE: AtomicBool = AtomicBool::new(false);
static EMBEDDED_COVER_CLICKED: AtomicBool = AtomicBool::new(false);
static LAST_TARGET_RECT: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

/// 当前配置下歌词窗口是否应对歌词区开启跨进程鼠标穿透（`WS_EX_TRANSPARENT`）。
pub fn wants_click_through(cfg: &crate::config::Config) -> bool {
    if cfg.floating_mode {
        cfg.floating_locked && cfg.show_cover
    } else {
        !(cfg.enable_control_panel && cfg.control_panel_trigger_lyrics)
    }
}

/// 当前是否由独立封面命中层代理封面悬停/点击。
pub fn cover_target_active() -> bool {
    COVER_TARGET_ACTIVE.load(Ordering::Relaxed)
}

/// 消费一次来自独立封面命中层的嵌入模式点击。
pub fn take_embedded_cover_click() -> bool {
    EMBEDDED_COVER_CLICKED.swap(false, Ordering::SeqCst)
}

unsafe extern "system" fn unlock_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE { return LRESULT(MA_NOACTIVATE as isize); }
    let floating = crate::ui::FLOATING_MODE.load(Ordering::SeqCst);
    if floating {
        if msg == WM_LBUTTONUP {
            crate::config::with(true, |c| c.floating_locked = false);
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            COVER_TARGET_ACTIVE.store(false, Ordering::Relaxed);
            if let Ok(mut last) = LAST_TARGET_RECT.lock() { *last = None; }
            return LRESULT(0);
        }
    } else {
        if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
            crate::overlay::consume_left_click();
            EMBEDDED_COVER_CLICKED.store(true, Ordering::SeqCst);
            return LRESULT(0);
        }
        if msg == WM_RBUTTONUP {
            crate::overlay::show_taskbar_context_menu();
            return LRESULT(0);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn unlock_window() -> Option<HWND> {
    let raw = *UNLOCK.get_or_init(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return 0; };
        let name = windows::core::w!("taskbar-lyrics-cover-unlock");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(unlock_proc),
            hInstance: instance.into(),
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        });
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            name,
            name,
            WS_POPUP,
            0, 0, 1, 1,
            None, None, Some(instance.into()), None,
        ) else { return 0; };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        hwnd.0 as isize
    });
    (raw != 0).then_some(HWND(raw as *mut _))
}

pub fn hovered() -> bool {
    let Some(raw) = UNLOCK.get() else { return false; };
    if *raw == 0 || !COVER_TARGET_ACTIVE.load(Ordering::Relaxed) { return false; }
    unsafe {
        let hwnd = HWND(*raw as *mut _);
        let mut cursor = POINT::default();
        let mut bounds = RECT::default();
        IsWindowVisible(hwnd).as_bool()
            && GetCursorPos(&mut cursor).is_ok()
            && GetWindowRect(hwnd, &mut bounds).is_ok()
            && cursor.x >= bounds.left
            && cursor.x < bounds.right
            && cursor.y >= bounds.top
            && cursor.y < bounds.bottom
    }
}

pub fn sync(visible: bool, dpi: f32) {
    let Some(owner) = crate::overlay::own_window(crate::OVERLAY_TITLE) else { return; };
    let cfg = crate::config::peek(Clone::clone);
    let click_through = wants_click_through(&cfg);
    let need_cover_target = visible && click_through && cfg.show_cover && if cfg.floating_mode {
        cfg.floating_locked
    } else {
        cfg.enable_control_panel && cfg.control_panel_trigger_cover
    };
    unsafe {
        let old = GetWindowLongPtrW(owner, GWL_EXSTYLE);
        let new = if click_through {
            old | WS_EX_TRANSPARENT.0 as isize
        } else {
            old & !(WS_EX_TRANSPARENT.0 as isize)
        };
        if old != new {
            SetWindowLongPtrW(owner, GWL_EXSTYLE, new);
        }
        if !need_cover_target {
            COVER_TARGET_ACTIVE.store(false, Ordering::Relaxed);
            if let Ok(mut last) = LAST_TARGET_RECT.lock() { *last = None; }
            if let Some(raw) = UNLOCK.get() {
                if *raw != 0 {
                    let _ = ShowWindow(HWND(*raw as *mut _), SW_HIDE);
                }
            }
            return;
        }
        let Some(unlock) = unlock_window() else { return; };
        let mut rect = RECT::default();
        if GetWindowRect(owner, &mut rect).is_err() { return; }
        let scale = cfg.scale_percent as f32 / 100.0 * dpi.max(1.0);
        let cover = (cfg.cover_size.clamp(12.0, 200.0) * scale).round().max(12.0) as i32;
        let margin = (6.0 * scale).round() as i32;
        let x = if cfg.appearance.cover_position == "Right" {
            rect.right - cover - (cfg.cover_gap * scale).round() as i32
        } else {
            rect.left + margin
        };
        let y = rect.top + crate::overlay::cover_vertical_offset((rect.bottom - rect.top) as f32, cover as f32).round() as i32;
        let target = (x, y, cover, cover);
        let already_shown = IsWindowVisible(unlock).as_bool();
        let unchanged = LAST_TARGET_RECT.lock().ok().is_some_and(|g| *g == Some(target));
        let covered_by_taskbar = already_shown && {
            let center = POINT { x: x + cover / 2, y: y + cover / 2 };
            let hit = WindowFromPoint(center);
            hit != unlock
                && (hit == owner || GetAncestor(hit, GA_ROOT) == GetAncestor(owner, GA_ROOT))
        };
        if !already_shown || !unchanged || covered_by_taskbar {
            let _ = SetWindowPos(
                unlock,
                Some(HWND_TOPMOST),
                x,
                y,
                cover,
                cover,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if let Ok(mut last) = LAST_TARGET_RECT.lock() { *last = Some(target); }
        }
        COVER_TARGET_ACTIVE.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_mode_is_click_through_unless_lyrics_trigger_is_enabled() {
        let mut cfg = crate::config::Config::default();
        cfg.floating_mode = false;
        cfg.enable_control_panel = true;
        cfg.control_panel_trigger_cover = true;
        cfg.control_panel_trigger_lyrics = false;
        assert!(wants_click_through(&cfg));

        cfg.control_panel_trigger_lyrics = true;
        assert!(!wants_click_through(&cfg));

        cfg.enable_control_panel = false;
        assert!(wants_click_through(&cfg));

        cfg.floating_mode = true;
        cfg.floating_locked = false;
        assert!(!wants_click_through(&cfg));

        cfg.floating_locked = true;
        cfg.show_cover = true;
        assert!(wants_click_through(&cfg));
    }
}
