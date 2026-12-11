//! Click-through controller & cover hit target:
//! GPUI uses `WS_EX_NOREDIRECTIONBITMAP` (DirectComposition), where `WM_NCHITTEST -> HTTRANSPARENT`
//! only passes input within the same thread and NEVER reaches Explorer's taskbar process.
//! Setting `WS_EX_TRANSPARENT` on the overlay makes the lyrics area 100% OS-level click-through
//! to the Windows 11 taskbar (native right-click menu), while a tiny invisible layered target
//! keeps only the cover square interactive (both in embedded mode and locked floating mode).
use std::sync::atomic::{AtomicBool, Ordering};
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};
use windows::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

static EMBEDDED_COVER_CLICKED: AtomicBool = AtomicBool::new(false);

struct CoverTarget {
    hwnd: HWND,
    rect: Option<(i32, i32, i32, i32)>,
    unlock_requested: bool,
}

impl Drop for CoverTarget {
    fn drop(&mut self) {
        // SAFETY: `self.hwnd` is the window created in unlock_window and Drop runs exactly once, so the handle is still valid and owned here and is never used again afterwards.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

thread_local! {
    static TARGETS: RefCell<HashMap<String, CoverTarget>> = RefCell::new(HashMap::new());
}

/// 当前配置下歌词窗口是否应对歌词区开启跨进程鼠标穿透（`WS_EX_TRANSPARENT`）。
pub fn wants_click_through(cfg: &crate::config::Config) -> bool {
    if cfg.floating_mode {
        cfg.floating_locked
    } else {
        !(cfg.enable_control_panel && cfg.control_panel_trigger_lyrics)
    }
}

/// 当前是否由独立封面命中层代理封面悬停/点击。
pub fn cover_target_active() -> bool {
    TARGETS.with_borrow(|targets| {
        targets
            .get(crate::OVERLAY_TITLE)
            // SAFETY: the handle belongs to a CoverTarget held in TARGETS, which only releases it in release(), so while this borrow lives the window is alive and IsWindowVisible merely reads state.
            .is_some_and(|target| unsafe { IsWindowVisible(target.hwnd) }.as_bool())
    })
}

/// 消费一次来自独立封面命中层的嵌入模式点击。
pub fn take_embedded_cover_click() -> bool {
    EMBEDDED_COVER_CLICKED.swap(false, Ordering::SeqCst)
}

// SAFETY: this function is only installed as lpfnWndProc on our own window class, so the system always passes a live HWND together with the original WPARAM and LPARAM of the message.
unsafe extern "system" fn unlock_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let floating = crate::playback_state::FLOATING_MODE.load(Ordering::SeqCst);
    if floating {
        if msg == WM_LBUTTONUP {
            TARGETS.with_borrow_mut(|targets| {
                if let Some(target) = targets.values_mut().find(|target| target.hwnd == hwnd) {
                    target.unlock_requested = true;
                }
            });
            // SAFETY: `hwnd` is the window whose window procedure is running right now, so the system guarantees it stays alive for the whole of this message handler.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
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
    // SAFETY: this is a window procedure invoked by the system with a live `hwnd` and the untouched message parameters, which are forwarded unchanged to the default handler.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn unlock_window() -> Option<CoverTarget> {
    static CLASS: OnceLock<u16> = OnceLock::new();
    // SAFETY: the WNDCLASSW literal and class name stay alive for RegisterClassW, GetModuleHandleW and CreateWindowExW only read them, and the returned HWND is owned by CoverTarget and destroyed in Drop.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let name = windows::core::w!("taskbar-lyrics-cover-unlock");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(unlock_proc),
                hInstance: instance.into(),
                lpszClassName: name,
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            })
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            name,
            name,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        Some(CoverTarget {
            hwnd,
            rect: None,
            unlock_requested: false,
        })
    }
}

pub fn hovered() -> bool {
    hovered_for(crate::OVERLAY_TITLE)
}

pub fn hovered_for(title: &str) -> bool {
    TARGETS.with_borrow(|targets| {
        // SAFETY: `target.hwnd` belongs to a CoverTarget kept alive by the surrounding borrow and `cursor` is a local POINT, so both calls only read state and each result is checked before use.
        targets.get(title).is_some_and(|target| unsafe {
            let mut cursor = POINT::default();
            IsWindowVisible(target.hwnd).as_bool()
                && GetCursorPos(&mut cursor).is_ok()
                && WindowFromPoint(cursor) == target.hwnd
        })
    })
}

pub fn release(title: &str) {
    TARGETS.with_borrow_mut(|targets| {
        targets.remove(title);
    });
}

pub fn take_floating_unlock(title: &str) -> bool {
    TARGETS.with_borrow_mut(|targets| {
        targets
            .get_mut(title)
            .is_some_and(|target| std::mem::take(&mut target.unlock_requested))
    })
}

/// 浮动锁定覆盖策略：显式锁定、显式解锁，或沿用配置中的默认锁定状态。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FloatingLockOverride {
    Locked,
    Unlocked,
    Default,
}

pub fn sync(visible: crate::overlay::Visibility, dpi: f32) {
    sync_for(crate::OVERLAY_TITLE, visible, dpi, FloatingLockOverride::Default);
}

pub fn sync_for(title: &str, visible: crate::overlay::Visibility, dpi: f32, floating_lock: FloatingLockOverride) {
    let Some(owner) = crate::overlay::own_window(title) else {
        return;
    };
    let visible = visible == crate::overlay::Visibility::Visible;
    let (floating, click_through, target, scale, cover_size, cover_gap, cover_right, single_line) =
        crate::config::peek(|cfg| {
            let click_through = if cfg.floating_mode {
                match floating_lock {
                    FloatingLockOverride::Locked => true,
                    FloatingLockOverride::Unlocked => false,
                    FloatingLockOverride::Default => cfg.floating_locked,
                }
            } else {
                wants_click_through(cfg)
            };
            let target = visible
                && click_through
                && cfg.show_cover
                && if cfg.floating_mode {
                    click_through
                } else {
                    cfg.enable_control_panel && cfg.control_panel_trigger_cover
                };
            (
                cfg.floating_mode,
                click_through,
                target,
                cfg.layout_scale_percent() as f32 / 100.0 * dpi.max(1.0),
                cfg.cover_size,
                cfg.cover_gap,
                cfg.appearance.cover_position == "Right",
                cfg.single_line,
            )
        });
    // SAFETY: `owner` is a live overlay window returned by own_window, the Get and SetWindowLongPtrW pair only touch its extended style bits, and the nested target handles are owned by TARGETS.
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
        TARGETS.with_borrow_mut(|targets| {
            if !target {
                if let Some(target) = targets.get_mut(title) {
                    if target.rect.take().is_some() {
                        let _ = ShowWindow(target.hwnd, SW_HIDE);
                    }
                }
                return;
            }
            if !targets.contains_key(title) {
                let Some(window) = unlock_window() else {
                    return;
                };
                targets.insert(title.to_owned(), window);
            }
            let Some(target) = targets.get_mut(title) else {
                return;
            };
            let mut rect = RECT::default();
            if GetWindowRect(owner, &mut rect).is_err() {
                return;
            }
            let cover = (cover_size.clamp(12.0, 200.0) * scale).round().max(12.0) as i32;
            let margin = (8.0 * scale).round() as i32;
            let x = if cover_right {
                rect.right - cover - (cover_gap * scale).round() as i32
            } else {
                rect.left + margin
            };
            let y = rect.top
                + crate::overlay::cover_vertical_offset(
                    (rect.bottom - rect.top) as f32,
                    cover as f32,
                    if single_line { -1.0 } else { 1.5 } * scale,
                )
                .round() as i32;
            let bounds = (x, y, cover, cover);
            let visible = IsWindowVisible(target.hwnd).as_bool();
            let covered_by_taskbar = !floating && visible && {
                let center = POINT {
                    x: x + cover / 2,
                    y: y + cover / 2,
                };
                let hit = WindowFromPoint(center);
                hit != target.hwnd
                    && (hit == owner || GetAncestor(hit, GA_ROOT) == GetAncestor(owner, GA_ROOT))
            };
            if (!visible || target.rect != Some(bounds) || covered_by_taskbar)
                && SetWindowPos(
                    target.hwnd,
                    if floating { None } else { Some(HWND_TOPMOST) },
                    x,
                    y,
                    cover,
                    cover,
                    SWP_NOACTIVATE
                        | SWP_SHOWWINDOW
                        | if floating {
                            SWP_NOZORDER
                        } else {
                            Default::default()
                        },
                )
                .is_ok()
                {
                    target.rect = Some(bounds);
                }
            if floating {
                crate::overlay::order_floating_controls(target.hwnd, owner);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_mode_is_click_through_unless_lyrics_trigger_is_enabled() {
        let cfg = crate::config::Config {
            floating_mode: false,
            enable_control_panel: true,
            control_panel_trigger_cover: true,
            control_panel_trigger_lyrics: false,
            ..crate::config::Config::default()
        };
        assert!(wants_click_through(&cfg));

        let mut cfg = crate::config::Config {
            control_panel_trigger_lyrics: true,
            ..cfg
        };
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
