//! A tiny native hit target keeps the cover clickable while locked lyrics pass input through.
use std::sync::OnceLock;
use windows::Win32::{Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};

static UNLOCK: OnceLock<isize> = OnceLock::new();

unsafe extern "system" fn unlock_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE { return LRESULT(MA_NOACTIVATE as isize); }
    if msg == WM_LBUTTONUP {
        crate::config::with(true, |c| c.floating_locked = false);
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn unlock_window() -> Option<HWND> {
    let raw = *UNLOCK.get_or_init(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return 0; };
        let name = windows::core::w!("taskbar-lyrics-cover-unlock");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(unlock_proc), hInstance: instance.into(),
            lpszClassName: name, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            name, name, WS_POPUP, 0, 0, 1, 1, None, None, Some(instance.into()), None) else { return 0; };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        hwnd.0 as isize
    });
    (raw != 0).then_some(HWND(raw as *mut _))
}

pub fn hovered() -> bool {
    let Some(raw) = UNLOCK.get() else { return false; };
    if *raw == 0 { return false; }
    unsafe {
        let hwnd = HWND(*raw as *mut _);
        let mut cursor = POINT::default(); let mut bounds = RECT::default();
        IsWindowVisible(hwnd).as_bool() && GetCursorPos(&mut cursor).is_ok() && GetWindowRect(hwnd, &mut bounds).is_ok()
            && cursor.x >= bounds.left && cursor.x < bounds.right && cursor.y >= bounds.top && cursor.y < bounds.bottom
    }
}

pub fn sync(visible: bool, dpi: f32) {
    if !crate::ui::FLOATING_MODE.load(std::sync::atomic::Ordering::Relaxed) && UNLOCK.get().is_none() { return; }
    let Some(owner) = crate::overlay::own_window(crate::OVERLAY_TITLE) else { return; };
    let cfg = crate::config::peek(Clone::clone);
    // With no visible cover retain the input surface, so hiding the cover never traps a locked window.
    let locked = cfg.floating_mode && cfg.floating_locked && cfg.show_cover;
    unsafe {
        let old = GetWindowLongPtrW(owner, GWL_EXSTYLE);
        let new = if locked { old | WS_EX_TRANSPARENT.0 as isize } else { old & !(WS_EX_TRANSPARENT.0 as isize) };
        if old != new { SetWindowLongPtrW(owner, GWL_EXSTYLE, new); }
        if !locked || !visible {
            if let Some(raw) = UNLOCK.get() { if *raw != 0 { let _ = ShowWindow(HWND(*raw as *mut _), SW_HIDE); } }
            return;
        }
        let Some(unlock) = unlock_window() else { return; };
        let mut rect = RECT::default();
        if GetWindowRect(owner, &mut rect).is_err() { return; }
        let scale = cfg.scale_percent as f32 / 100.0 * dpi;
        let cover = (cfg.cover_size.clamp(12.0, 200.0) * scale).round() as i32;
        let margin = (6.0 * scale).round() as i32;
        let x = if cfg.appearance.cover_position == "Right" {
            rect.right - cover - (cfg.cover_gap * scale).round() as i32
        } else { rect.left + margin };
        let _ = SetWindowPos(unlock, Some(HWND_TOPMOST), x, rect.top + margin, cover, cover, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}
