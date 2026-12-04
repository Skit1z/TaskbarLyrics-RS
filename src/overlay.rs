//! 覆盖窗口定位与样式（Win32）：
//! 任务栏矩形由「屏幕尺寸 - 工作区」推算（不依赖 FindWindow），自己的窗口用
//! EnumWindows 按 PID+标题过滤找到。歌词窗口覆盖任务栏左侧、置顶、可交互但不抢焦点；
//! 全程物理像素，不受 DPI 缩放影响（手册 6.1 模式）。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ScreenToClient, HMONITOR,
    MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumChildWindows, EnumWindows, FindWindowExW, FindWindowW,
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetParent, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, WNDCLASSEXW, GA_PARENT, GA_ROOTOWNER,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MSG,
    PBT_APMRESUMEAUTOMATIC, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_DLGFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};

/// `place_lyrics` 的执行结果：跨进程嵌入退出或切换任务栏宿主时，DWM 会永久失效原 HWND 的
/// DirectComposition 合成表面，必须由上层重建窗口而非原地 `SetParent`。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PlaceResult {
    Placed,
    TaskbarFallback,
    NeedsRecreation,
    Failed,
}

/// 显示/隐藏标题为 `title` 的窗口（托盘"显示/隐藏歌词"）。
pub fn set_visible(title: &str, visible: bool) {
    let _span = crate::panel_trace::Span::new(if visible { "native show" } else { "native hide" });
    let Some(hwnd) = find_own_window(title) else { return };
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// 显示弹出窗口并重申 `HWND_TOPMOST` Z 序（避免点击任务栏后控制面板被压在后面）。
pub fn show_topmost(title: &str) {
    let _span = crate::panel_trace::Span::new("native show topmost");
    let Some(hwnd) = valid_own_window(title) else { return };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// 退役即将重建的窗口：先隐藏、清空标题避免与新窗口撞名、再脱离任务栏父级并清缓存。
pub fn retire_window(title: &str) {
    if let Some(hwnd) = find_own_window(title) {
        let key = hwnd.0 as isize;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = SetWindowTextW(hwnd, windows::core::w!(""));
            if GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_CHILD.0 as isize != 0 {
                let _ = SetParent(hwnd, None);
            }
        }
        clear_window_chrome_cache(key);
    }
    invalidate_cache(title);
}

/// 将指定尺寸的顶层窗口坐标夹到所在显示器的工作区内，防止浮窗或控制面板落到屏外。
pub fn clamp_to_work_area(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    clamp_rect_origin(x, y, w, h, work_area_at(x.saturating_add(w / 2), y.saturating_add(h / 2)))
}

pub(crate) fn work_area_at(x: i32, y: i32) -> RECT {
    let center = POINT { x, y };
    let monitor = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor).map(|info| info.rcWork).unwrap_or_else(|| RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1),
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1),
    })
}

pub(crate) fn clamp_rect_origin(x: i32, y: i32, w: i32, h: i32, bounds: RECT) -> (i32, i32) {
    let max_x = (bounds.right - w.max(1)).max(bounds.left);
    let max_y = (bounds.bottom - h.max(1)).max(bounds.top);
    (x.clamp(bounds.left, max_x), y.clamp(bounds.top, max_y))
}

/// Read-only diagnostic used by --check-taskbar, including from another process.
pub(crate) fn pointer_over_floating_group(titles: &[&str]) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WindowFromPoint};

    let mut position = POINT::default();
    if unsafe { GetCursorPos(&mut position) }.is_err() { return false; }
    let hit = unsafe { WindowFromPoint(position) };
    !hit.0.is_null() && titles.iter().any(|title| valid_own_window(title) == Some(hit))
}

pub fn overlay_is_visible() -> bool {
    diagnostic_window().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool())
}

fn diagnostic_window() -> Option<HWND> {
    let title = windows::core::HSTRING::from(crate::OVERLAY_TITLE);
    unsafe { FindWindowW(None, &title) }.ok().or_else(|| {
        for (bar, _) in enumerate_taskbars() {
            if let Ok(found) = unsafe { FindWindowExW(Some(bar), None, None, &title) } {
                if !found.0.is_null() {
                    return Some(found);
                }
            }
        }
        None
    })
}

pub fn overlay_is_embedded() -> bool {
    diagnostic_window().is_some_and(|hwnd| unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0)
}

/// 仅重申置顶 z 序（不动几何）：点击任务栏等把我们压下去时 40ms 内自愈。
/// hwnd 缓存会失效（gpui 可能重建窗口）——SetWindowPos 失败即清缓存重枚举一次。
pub fn ensure_topmost(title: &str) {
    let Some(hwnd) = find_own_window(title) else { return };
    // A child follows Explorer. Reasserting an unchanged topmost position on
    // every poll forces DWM work and can flash during Alt+Tab transitions.
    if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0
        || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0
    { return; }
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    }
    .is_ok();
    if !ok {
        invalidate_cache(title);
        let Some(hwnd) = find_own_window(title) else { return };
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            invalidate_cache(title);
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn invalidate_cache(title: &str) {
    if let Ok(mut cache) = HWND_CACHE.lock() {
        if let Some(cache) = cache.as_mut() { cache.remove(title); }
    }
}

/// DWMWA_BORDER_COLOR 的特殊值：无边框色（SDK 常量 DWMWA_COLOR_NONE = 0xFFFFFFFE）。
const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;

/// 主显示器任务栏矩形（横置任务栏：屏幕底部被工作区让出的那一条）。
/// 若推算结果过小（任务栏可能自动隐藏），返回底部 48px 兜底。
pub fn taskbar_rect() -> Option<RECT> {
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if screen_w <= 0 || screen_h <= 0 {
        return None;
    }

    let mut area = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut area as *mut _ as _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if !ok {
        return None;
    }

    let top = area.bottom.max(0).min(screen_h);
    if screen_h - top < 8 {
        return Some(RECT {
            left: 0,
            top: screen_h - 48,
            right: screen_w,
            bottom: screen_h,
        });
    }
    Some(RECT {
        left: 0,
        top,
        right: screen_w,
        bottom: screen_h,
    })
}

/// 把标题为 `title` 的窗口贴到任务栏左侧（歌词主窗口）。
/// 每次调用都重新对齐任务栏位置并重申置顶（托盘弹层等把 z 序压下去时自愈）。
pub fn apply_overlay(title: &str, width_px: i32) -> bool {
    let Some(rect) = taskbar_rect() else { return false };
    let Some(hwnd) = valid_own_window(title) else { return false };

    let bar_w = rect.right - rect.left;
    let bar_h = rect.bottom - rect.top;
    let horizontal = bar_w >= bar_h;
    let (x, y, w, h) = if horizontal {
        (rect.left, rect.top, width_px.min(bar_w), bar_h)
    } else {
        (rect.right.max(0), 0, width_px, bar_h.max(48))
    };

    place_window(hwnd, x, y, w, h, true);
    true
}

/// 把 `title` 窗口放到任意物理矩形，保留显隐状态；打开由调用方显式控制。
pub fn apply_window_rect(title: &str, x: i32, y: i32, w: i32, h: i32) -> bool {
    let Some(hwnd) = valid_own_window(title) else { return false };
    place_window(hwnd, x, y, w, h, false);
    true
}

pub(crate) fn position_floating_companion(title: &str, bounds: (i32, i32, i32, i32)) -> Option<HWND> {
    let hwnd = valid_own_window(title)?;
    let (left, top, right, bottom) = prepare_window(hwnd);
    let (x, y, width, height) = bounds;
    unsafe { SetWindowPos(hwnd, None, x - left, y - top, width + left + right, height + top + bottom,
        SWP_NOACTIVATE | SWP_NOZORDER) }.ok()?;
    Some(hwnd)
}

pub(crate) fn translate_floating_group(
    windows: [Option<HWND>; 4],
    dx: i32,
    dy: i32,
) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos,
    };

    let windows = windows.into_iter().flatten();
    let mut batch = match unsafe { BeginDeferWindowPos(windows.clone().count() as i32) } {
        Ok(batch) => batch,
        Err(_) => return false,
    };
    for hwnd in windows {
        let mut rect = RECT::default();
        let result = unsafe { GetWindowRect(hwnd, &mut rect) };
        let (x, y) = if result.is_ok() {
            (rect.left.saturating_add(dx), rect.top.saturating_add(dy))
        } else {
            (0, 0)
        };
        // A vanished companion still has to be submitted to close the batch on error.
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_NOOWNERZORDER
            | if result.is_err() { SWP_NOMOVE } else { Default::default() };
        let Ok(next) = (unsafe { DeferWindowPos(batch, hwnd, None, x, y, 0, 0, flags) }) else {
            return false;
        };
        batch = next;
    }
    unsafe { EndDeferWindowPos(batch) }.is_ok()
}

/// The floating controls must inherit the lyrics window's native topmost band,
/// then sit immediately above the visible lyrics without activating either HWND.
pub(crate) fn order_floating_controls(controls: HWND, lyrics: HWND) -> bool {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    unsafe {
        let topmost = |hwnd| GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
        let lyrics_topmost = topmost(lyrics);
        if topmost(controls) != lyrics_topmost
            && SetWindowPos(controls, Some(if lyrics_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0, 0, 0, 0, flags).is_err()
        {
            return false;
        }
        let mut above = GetWindow(lyrics, GW_HWNDPREV).ok();
        while let Some(hwnd) = above {
            if hwnd == controls { return true; }
            if IsWindowVisible(hwnd).as_bool() { break; }
            above = GetWindow(hwnd, GW_HWNDPREV).ok();
        }
        if SetWindowPos(controls, above, 0, 0, 0, 0, flags).is_ok() { return true; }
        let flags = flags | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
        SetWindowPos(controls, Some(if lyrics_topmost { HWND_TOPMOST } else { HWND_BOTTOM }),
            0, 0, 0, 0, flags).is_ok()
            && SetWindowPos(lyrics, Some(controls), 0, 0, 0, 0, flags).is_ok()
    }
}


pub(crate) fn own_window(title: &str) -> Option<HWND> { valid_own_window(title) }

// Our own queued frame signal. Posting this (rather than synchronously drawing)
// avoids nesting GPUI draws while a mouse callback is borrowing app state.
const WM_PANEL_FRAME: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x4c2;
pub(crate) fn request_panel_frame() {
    if let Some(hwnd) = own_window(crate::PANEL_TITLE).or_else(|| own_window("TaskbarLyrics 控制面板预览")) {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_PANEL_FRAME, WPARAM(0), LPARAM(0)) };
    }
}

pub(crate) fn request_overlay_frame(title: &str) {
    if let Some(hwnd) = own_window(title) {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_PANEL_FRAME, WPARAM(0), LPARAM(0)) };
    }
}

/// Diagnostic input stays within this process's own lyric HWND.
pub(crate) fn post_cover_click_for_smoke(x: i32, y: i32, double: bool) -> bool {
    let Some(hwnd) = own_window(crate::OVERLAY_TITLE) else { return false; };
    let position = LPARAM(((x as u32 & 0xffff) | ((y as u32 & 0xffff) << 16)) as isize);
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // Include native activation negotiation; the old message-only test
        // skipped the backend's MA_ACTIVATE override entirely.
        let activated = SendMessageW(hwnd, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM((WM_LBUTTONDOWN as isize) << 16 | HTCLIENT as isize)));
        activated.0 == MA_NOACTIVATE as isize
            && PostMessageW(Some(hwnd), if double { WM_LBUTTONDBLCLK } else { WM_LBUTTONDOWN }, WPARAM(1), position).is_ok()
            && PostMessageW(Some(hwnd), windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP, WPARAM(0), position).is_ok()
    }
}

/// Embed the real HWND in Explorer; floating mode uses a fresh top-level window.
/// Returns `NeedsRecreation` when leaving an established cross-process embedding
/// (to floating mode or to a different taskbar HWND), because Windows permanently
/// invalidates the HWND's DWM composition surface on reparent out of Explorer.
pub fn place_lyrics(
    title: &str, x: i32, y: i32, w: i32, h: i32, floating: bool, taskbar_fallback: bool,
) -> PlaceResult {
    let Some(hwnd) = valid_own_window(title) else { return PlaceResult::Failed };
    let target_info = if floating { None } else { taskbar_target_info().or_else(taskbar_rect_ex) };
    let target_bar = if floating {
        None
    } else {
        target_info
            .map(|info| HWND(info.hwnd as *mut core::ffi::c_void))
            .filter(|bar| !bar.0.is_null() && unsafe { IsWindow(Some(*bar)) }.as_bool())
            .or_else(|| unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok())
    };
    if !floating && target_bar.is_none() {
        return PlaceResult::Failed;
    }

    let style_before = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    let is_child = style_before & WS_CHILD.0 as isize != 0;
    let parent = unsafe { GetAncestor(hwnd, GA_PARENT) };

    // 已经嵌入 Explorer 的窗口不能原地脱离回顶层或跨任务栏换父，否则 DWM 合成表面永久黑屏/不可见。
    if floating && is_child {
        return PlaceResult::NeedsRecreation;
    }
    if let Some(bar) = target_bar {
        if is_child && parent != bar {
            return PlaceResult::NeedsRecreation;
        }
    }

    // Strip GPUI's initial non-client chrome before changing the parent.
    let comp = prepare_window(hwnd);
    // This overlay queues its own animation frames. The backend can slow the
    // periodic fallback without changing the animation deadline or panel cadence.
    let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetPropW(
            hwnd,
            windows::core::w!("GPUI.BackgroundFramePacing"),
            Some(windows::Win32::Foundation::HANDLE(1_usize as *mut _)),
        )
    };
    let mut point = POINT { x, y };
    let mut final_w = w.max(1);
    let mut final_h = h.max(1);

    // 避让区间均已归一化为任务栏相对坐标 [0, axis_len]，兼容负坐标/副屏。
    if !floating && taskbar_avoidance_active() {
        let adjusted = match target_info {
            Some(info) if HWND(info.hwnd as *mut core::ffi::c_void) == target_bar.unwrap_or_default() => {
                Some((HWND(info.hwnd as *mut core::ffi::c_void), info.rect, info.edge))
            }
            _ => target_bar.and_then(|b| {
                let mut rect = RECT::default();
                unsafe { GetWindowRect(b, &mut rect) }.ok()?;
                Some((b, rect, taskbar_edge(rect)))
            }),
        };
        if let Some((query_bar, rect, edge)) = adjusted {
            let (axis_start, axis_end, anchor, needed) = if edge.is_vertical() {
                (rect.top, rect.bottom, y - rect.top, final_h)
            } else {
                (rect.left, rect.right, x - rect.left, final_w)
            };
            let axis_len = axis_end - axis_start;
            if axis_len > 0 && needed > 0 {
                if let Some(occupied) = effective_occupied_intervals(query_bar, rect, edge) {
                    if let Some((start, end)) = first_free_interval_fitting(
                        &occupied,
                        needed,
                        axis_len,
                        anchor,
                        MIN_TASKBAR_DISPLAY_LEN.min(needed),
                    ) {
                        if edge.is_vertical() {
                            point.y = rect.top + start;
                            final_h = (end - start).max(1);
                        } else {
                            point.x = rect.left + start;
                            final_w = (end - start).max(1);
                        }
                    }
                }
            }
        }
    }

    if floating || (taskbar_fallback && !is_child) {
        let placed = place_top_level_lyrics(hwnd, point, final_w, final_h, comp);
        return match (placed, floating) {
            (true, true) => PlaceResult::Placed,
            (true, false) => PlaceResult::TaskbarFallback,
            _ => PlaceResult::Failed,
        };
    }

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let Some(bar) = target_bar else { return PlaceResult::Failed };
        let need_attach = parent != bar || (style & WS_CHILD.0 as isize) == 0;
        if need_attach {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let child_ex = (ex & !(WS_EX_TOOLWINDOW.0 as isize | WS_EX_TOPMOST.0 as isize))
                | WS_EX_NOACTIVATE.0 as isize;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, child_ex);
            let child_style = (style & !(WS_POPUP.0 as isize)) | WS_CHILD.0 as isize | WS_VISIBLE.0 as isize;
            SetWindowLongPtrW(hwnd, GWL_STYLE, child_style);
            #[cfg(debug_assertions)]
            let simulate_denial = std::env::var_os("TL_TEST_TASKBAR_ATTACH_DENIED").is_some();
            #[cfg(not(debug_assertions))]
            let simulate_denial = false;
            let attempted = if simulate_denial {
                Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80070005u32 as i32)))
            } else {
                SetParent(hwnd, Some(bar))
            };
            // The previous parent returned by SetParent can be NULL. Read
            // back the HWND relationship before diagnosing an attach failure.
            if GetAncestor(hwnd, GA_PARENT) != bar {
                let reason = attempted.err().map_or_else(
                    || "parent mismatch".to_owned(),
                    |error| format!("SetParent error 0x{:08X}", error.code().0 as u32),
                );
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_CHILD.0 as isize)) | WS_POPUP.0 as isize);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
                static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !LOGGED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    crate::log_warn!("任务栏歌词无法嵌入，使用任务栏贴边窗口：{reason}");
                }
                return if place_top_level_lyrics(hwnd, point, final_w, final_h, comp) {
                    PlaceResult::TaskbarFallback
                } else {
                    PlaceResult::Failed
                };
            }
            flags |= SWP_FRAMECHANGED;
        }
        if !ScreenToClient(bar, &mut point).as_bool() {
            return PlaceResult::Failed;
        }
        // 子窗口无非客户区边框补偿，且坐标必须夹在父任务栏客户区内避免越界裁切。
        let mut bar_client = RECT::default();
        if GetClientRect(bar, &mut bar_client).is_ok() {
            let bar_w = (bar_client.right - bar_client.left).max(1);
            let bar_h = (bar_client.bottom - bar_client.top).max(1);
            final_w = final_w.min(bar_w);
            final_h = final_h.min(bar_h);
            point.x = point.x.clamp(0, (bar_w - final_w).max(0));
            point.y = point.y.clamp(0, (bar_h - final_h).max(0));
        }
        let ok = SetWindowPos(
            hwnd,
            Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOP),
            point.x,
            point.y,
            final_w,
            final_h,
            flags,
        )
        .is_ok();
        if ok {
            restore_taskbar_child_order(hwnd, bar);
            PlaceResult::Placed
        } else {
            PlaceResult::Failed
        }
    }
}

/// Keep the ordinary taskbar position and hit behavior if Explorer rejects
/// cross-process embedding. This window never takes keyboard focus.
fn place_top_level_lyrics(hwnd: HWND, position: POINT, w: i32, h: i32, comp: (i32, i32, i32, i32)) -> bool {
    unsafe {
        let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let tool = extended | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize;
        if extended != tool {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, tool);
            flags |= SWP_FRAMECHANGED;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let popup = (style & !(WS_CHILD.0 as isize)) | WS_POPUP.0 as isize;
        if style != popup {
            SetWindowLongPtrW(hwnd, GWL_STYLE, popup);
            flags |= SWP_FRAMECHANGED;
        }
        SetWindowPos(
            hwnd, Some(HWND_TOPMOST), position.x - comp.0, position.y - comp.1,
            w + comp.0 + comp.2, h + comp.1 + comp.3, flags,
        ).is_ok()
    }
}

/// Windows 11 上 Explorer 可能把 `DesktopWindowContentBridge` 提到已嵌入的子窗口之上；
/// 在几何未变时定期调用此函数即可将歌词子窗口重新放回遮挡宿主之前。
pub fn restore_taskbar_child_order_for_overlay() {
    let Some(hwnd) = find_own_window(crate::OVERLAY_TITLE) else { return };
    unsafe {
        if GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_CHILD.0 as isize == 0 {
            if IsWindowVisible(hwnd).as_bool() { ensure_topmost(crate::OVERLAY_TITLE); }
            return;
        }
        let parent = GetAncestor(hwnd, GA_PARENT);
        if !parent.0.is_null() {
            restore_taskbar_child_order(hwnd, parent);
        }
    }
}

fn restore_taskbar_child_order(hwnd: HWND, parent: HWND) {
    if !is_windows_11() {
        return;
    }
    unsafe {
        if GetAncestor(hwnd, GA_PARENT) != parent || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let mut window_rect = RECT::default();
        if GetWindowRect(hwnd, &mut window_rect).is_err() {
            return;
        }
        let mut parent_pid = 0u32;
        GetWindowThreadProcessId(parent, Some(&mut parent_pid));
        if parent_pid == 0 {
            return;
        }
        let mut sibling = GetWindow(hwnd, GW_HWNDPREV).ok();
        for _ in 0..64 {
            let Some(curr) = sibling else { break };
            if curr.0.is_null() {
                break;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(curr, Some(&mut pid));
            if pid == parent_pid && IsWindowVisible(curr).as_bool() {
                if window_class(curr) == "Windows.UI.Composition.DesktopWindowContentBridge" {
                    let mut sib_rect = RECT::default();
                    if GetWindowRect(curr, &mut sib_rect).is_ok()
                        && intersection_area(window_rect, sib_rect) > 0
                    {
                        let insert_after = GetWindow(curr, GW_HWNDPREV)
                            .ok()
                            .filter(|h| !h.0.is_null())
                            .unwrap_or(windows::Win32::UI::WindowsAndMessaging::HWND_TOP);
                        let _ = SetWindowPos(
                            hwnd,
                            Some(insert_after),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        return;
                    }
                }
            }
            sibling = GetWindow(curr, GW_HWNDPREV).ok();
        }
    }
}

/// 缓存判断当前系统是否为 Windows 11（Build >= 22000）。
fn is_windows_11() -> bool {
    static IS_WIN11: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS_WIN11.get_or_init(|| {
        // 检查系统注册表 CurrentBuildNumber，避免 GetVersionEx 依赖清单。
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        };
        let mut key = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                windows::core::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                Some(0),
                KEY_READ,
                &mut key,
            )
        };
        if opened.is_err() {
            return true;
        }
        let mut buf = [0u16; 32];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegQueryValueExW(
                key,
                windows::core::w!("CurrentBuildNumber"),
                None,
                None,
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut size),
            )
        };
        unsafe { let _ = RegCloseKey(key); }
        if ok.is_err() {
            return true;
        }
        let len = (size as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..len]);
        text.trim_matches('\0').trim().parse::<u32>().unwrap_or(22000) >= 22000
    })
}

/// Ask Explorer for its actual taskbar context menu at the cursor position.
/// On Windows 11, the XAML taskbar menu is owned by `Windows.UI.Composition.DesktopWindowContentBridge`
/// inside `Shell_TrayWnd` / `Shell_SecondaryTrayWnd`, which responds to `WM_RBUTTONDOWN` + `WM_RBUTTONUP`
/// rather than legacy `WM_CONTEXTMENU` on `Shell_TrayWnd`.
pub fn show_taskbar_context_menu() {
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetCursorPos, WM_RBUTTONDOWN, WM_RBUTTONUP,
    };
    if crate::ui::FLOATING_MODE.load(std::sync::atomic::Ordering::SeqCst) { return; }
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() { return; }
    // 找到光标所在任务栏（兼容主屏 Shell_TrayWnd 与副屏 Shell_SecondaryTrayWnd）
    let mut bar = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok();
    if let Some(primary) = bar {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(primary, &mut rect) }.is_ok()
            && !(cursor.x >= rect.left && cursor.x < rect.right && cursor.y >= rect.top && cursor.y < rect.bottom)
        {
            let mut sec = HWND::default();
            while let Ok(next) = unsafe {
                FindWindowExW(None, Some(sec), windows::core::w!("Shell_SecondaryTrayWnd"), None)
            } {
                if next.0.is_null() { break; }
                let mut r = RECT::default();
                if unsafe { GetWindowRect(next, &mut r) }.is_ok()
                    && cursor.x >= r.left && cursor.x < r.right && cursor.y >= r.top && cursor.y < r.bottom
                {
                    bar = Some(next);
                    break;
                }
                sec = next;
            }
        }
    }
    let Some(bar) = bar else { return; };

    // Windows 11：优先转发给任务栏内的 XAML ContentBridge 子窗口
    if let Ok(bridge) = unsafe {
        FindWindowExW(
            Some(bar),
            None,
            windows::core::w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            None,
        )
    } {
        if !bridge.0.is_null() {
            let mut client = cursor;
            if unsafe { ScreenToClient(bridge, &mut client) }.as_bool() {
                let lparam = ((client.x as u32 & 0xffff) | ((client.y as u32 & 0xffff) << 16)) as isize;
                let _ = unsafe { PostMessageW(Some(bridge), WM_RBUTTONDOWN, WPARAM(0x0002), LPARAM(lparam)) };
                let _ = unsafe { PostMessageW(Some(bridge), WM_RBUTTONUP, WPARAM(0), LPARAM(lparam)) };
                return;
            }
        }
    }

    // Windows 10 回退：直接给 Shell_TrayWnd 发送 WM_CONTEXTMENU
    let coordinates = ((cursor.x as u32 & 0xffff) | ((cursor.y as u32 & 0xffff) << 16)) as isize;
    let _ = unsafe { PostMessageW(Some(bar), WM_CONTEXTMENU, WPARAM(bar.0 as usize), LPARAM(coordinates)) };
}

/// 读 `title` 窗口的当前物理矩形 (x, y, w, h)（浮窗拖动落盘用）。
pub fn window_rect(title: &str) -> Option<(i32, i32, i32, i32)> {
    let hwnd = find_own_window(title)?;
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return None;
    }
    Some((rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top))
}

/// 检测“刚按下左键且落在面板与歌词窗口之外”。50ms tick 轮询即可，
/// 不需要全局低级鼠标钩子；覆盖封面与面板自身，避免打开/操作面板时误关。
static LAST_LBUTTON: AtomicBool = AtomicBool::new(false);

/// 消费当前已按下的鼠标左键沿：点击封面打开面板时调用，避免同一次点击在下一 tick 被误判为外部点击而瞬间关闭。
pub fn consume_left_click() {
    let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
    if down {
        LAST_LBUTTON.store(true, Ordering::SeqCst);
    }
}

pub fn outside_click(panel_title: &str, overlay_title: &str) -> bool {
    let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
    let previous = LAST_LBUTTON.swap(down, Ordering::SeqCst);
    if !down || previous {
        return false;
    }
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return false;
    }
    let inside = |title: &str, pad: i32| {
        window_rect(title).is_some_and(|(x, y, w, h)| {
            cursor.x >= x - pad
                && cursor.x < x + w + pad
                && cursor.y >= y - pad
                && cursor.y < y + h + pad
        })
    };
    !inside(panel_title, 4) && !inside(overlay_title, 6)
}

type FrameInsetsMap = std::collections::HashMap<isize, (i32, i32, i32, i32)>;
static CHROME_DONE: Mutex<Option<std::collections::HashSet<isize>>> = Mutex::new(None);
static FRAME_COMP: Mutex<Option<FrameInsetsMap>> = Mutex::new(None);

fn clear_window_chrome_cache(key: isize) {
    if let Ok(mut done) = CHROME_DONE.lock() {
        if let Some(set) = done.as_mut() {
            set.remove(&key);
        }
    }
    if let Ok(mut comp) = FRAME_COMP.lock() {
        if let Some(map) = comp.as_mut() {
            map.remove(&key);
        }
    }
}

/// 关闭（隐藏）窗口样式：去 DWM 边框/圆角 + 不抢焦点 + 剥离非客户区。
/// 注意：不加 WS_EX_TRANSPARENT——歌词区需要接收点击（封面/面板交互）。
/// 样式/DWM 属性只写一次（重复写会引发 DWM 逐帧重算，悬停高亮卡顿）；
/// SetWindowPos 每 tick 保留，用于重申置顶 z 序。
///
/// 文本截断根因：gpui 的 PopUp 窗口带 WS_CAPTION，非客户区吃掉 16×8 物理像素
/// （客户区 404×40），48px 高的任务条只渲染出 40px 视口，歌词行被裁。
/// 处理：首贴时剥掉 caption/边框并 FRAMECHANGED，再量一次残余边框逐 hwnd 记录，
/// 每次摆放按 (左,上,右,下) 补偿——客户区与目标矩形精确重合。
fn prepare_window(hwnd: HWND) -> (i32, i32, i32, i32) {
    use std::collections::{HashMap, HashSet};

    unsafe {
        let key = hwnd.0 as isize;
        {
            let mut done = CHROME_DONE.lock().unwrap();
            let set = done.get_or_insert_with(HashSet::new);
            if set.insert(key) {
                // GPUI unconditionally returns MA_ACTIVATE, overriding even
                // WS_EX_NOACTIVATE. In an Explorer child this activates a
                // different process's taskbar during the cover mouse press.
                let mut title = [0u16; 128];
                let len = GetWindowTextW(hwnd, &mut title) as usize;
                let title = String::from_utf16_lossy(&title[..len]);
                let is_panel = title == crate::PANEL_TITLE || title == "TaskbarLyrics 控制面板预览";
                let _ = windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(nonactivating_proc), 1, usize::from(is_panel));
                let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, old | WS_EX_NOACTIVATE.0 as isize);

                let strip = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0 | WS_DLGFRAME.0;
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(strip as isize)) | WS_POPUP.0 as isize);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                remove_window_chrome(hwnd);
                disable_accent(hwnd);

                // 量残余边框：客户区相对窗口矩形的四向偏移
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let mut pt = POINT { x: 0, y: 0 };
                let _ = ClientToScreen(hwnd, &mut pt);
                let comp = (
                    pt.x - wr.left,
                    pt.y - wr.top,
                    wr.right - (pt.x + cr.right),
                    wr.bottom - (pt.y + cr.bottom),
                );
                FRAME_COMP
                    .lock()
                    .unwrap()
                    .get_or_insert_with(HashMap::new)
                    .insert(key, comp);
            }
        }

        let comp = FRAME_COMP
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .get(&key)
            .copied()
            .unwrap_or((0, 0, 0, 0));
        comp
    }
}

// GPUI invalidates each native window at the monitor's refresh rate, even
// when the scene is clean. Keep native paint available for input and system
// damage, with a separate unthrottled path for explicitly requested frames.
const NATIVE_LYRIC_PAINT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(12);
thread_local! {
    static LAST_NATIVE_LYRIC_PAINT: std::cell::RefCell<std::collections::HashMap<isize, std::time::Instant>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn accept_native_lyric_paint(hwnd: HWND, now: std::time::Instant) -> bool {
    LAST_NATIVE_LYRIC_PAINT.with_borrow_mut(|last| {
        let key = hwnd.0 as isize;
        if last.get(&key).is_some_and(|last| now.duration_since(*last) < NATIVE_LYRIC_PAINT_INTERVAL) {
            return false;
        }
        last.insert(key, now);
        true
    })
}

#[cfg(test)]
#[test]
fn native_lyric_paint_limits_each_window_independently() {
    use std::time::{Duration, Instant};

    let now = Instant::now();
    let first = HWND(1_usize as *mut _);
    let second = HWND(2_usize as *mut _);
    assert!(accept_native_lyric_paint(first, now));
    assert!(!accept_native_lyric_paint(first, now + Duration::from_millis(5)));
    assert!(accept_native_lyric_paint(second, now + Duration::from_millis(5)));
    assert!(accept_native_lyric_paint(first, now + Duration::from_millis(16)));
}

unsafe extern "system" fn nonactivating_proc(
    hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, is_panel: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_MOUSEACTIVATE, MA_NOACTIVATE,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_ACTIVATE, WM_SHOWWINDOW};
    let click = matches!(message, WM_MOUSEACTIVATE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
    if click { crate::panel_trace::input(); }
    let traced = matches!(message, WM_MOUSEACTIVATE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_ACTIVATE | WM_SHOWWINDOW);
    if traced { crate::panel_trace::mark(format_args!("native hwnd={:?} message=0x{message:04x} begin", hwnd.0)); }
    let started = std::time::Instant::now();
    let result = if message == WM_PANEL_FRAME {
        unsafe { DefSubclassProc(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_PAINT, WPARAM(0), LPARAM(0)) }
    } else if message == windows::Win32::UI::WindowsAndMessaging::WM_PAINT
        && if is_panel != 0 { starve_panel_vsync() }
            else { starve_overlay_vsync() || !accept_native_lyric_paint(hwnd, started) }
    {
        // Consume the invalid region so Windows does not immediately issue the
        // same WM_PAINT. GPUI will invalidate again on the next sync signal.
        let _ = unsafe { windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None) };
        windows::Win32::Foundation::LRESULT(0)
    } else if message == WM_MOUSEACTIVATE {
        windows::Win32::Foundation::LRESULT(MA_NOACTIVATE as isize)
    } else {
        if message == WM_NCDESTROY {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::RemovePropW(
                    hwnd, windows::core::w!("GPUI.BackgroundFramePacing"),
                )
            };
            LAST_NATIVE_LYRIC_PAINT.with_borrow_mut(|last| last.remove(&(hwnd.0 as isize)));
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(nonactivating_proc), id) };
        }
        // Client-area double clicks must toggle again just like a second press.
        // GPUI currently handles only WM_LBUTTONDOWN for its MouseDown callback.
        unsafe { DefSubclassProc(hwnd, if message == WM_LBUTTONDBLCLK { WM_LBUTTONDOWN } else { message }, w, l) }
    };
    if traced || started.elapsed().as_millis() >= 100 {
        crate::panel_trace::mark(format_args!("native message=0x{message:04x} end elapsed_ms={:.3}", started.elapsed().as_secs_f64() * 1000.0));
    }
    result
}

fn is_cover_hit_x(
    x: i32,
    left: i32,
    right: i32,
    cover_interactive: bool,
    cover_right: bool,
    cover_band: i32,
) -> bool {
    if !cover_interactive || right <= left {
        return false;
    }
    let band = cover_band.max(1).min(right - left);
    if cover_right {
        x >= right - band
    } else {
        x <= left + band
    }
}

fn starve_panel_vsync() -> bool {
    static STARVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STARVE.get_or_init(|| std::env::args().any(|a| a == "--starve-panel-vsync"))
}

fn starve_overlay_vsync() -> bool {
    static STARVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STARVE.get_or_init(|| std::env::args().any(|a| a == "--starve-overlay-vsync"))
}

fn place_window(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, show: bool) {
    let comp = prepare_window(hwnd);
    unsafe {
        let child = GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_CHILD.0 as isize != 0;
        let mut position = POINT { x, y };
        if child {
            let parent = GetAncestor(hwnd, GA_PARENT);
            let _ = ScreenToClient(parent, &mut position);
        }
        let _ = SetWindowPos(
            hwnd,
            Some(if child { windows::Win32::UI::WindowsAndMessaging::HWND_TOP } else { HWND_TOPMOST }),
            position.x - comp.0,
            position.y - comp.1,
            (w + comp.0 + comp.2).max(w),
            (h + comp.1 + comp.3).max(h),
            SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { Default::default() },
        );
    }
}

/// Whether the real taskbar is on screen and exposed. Notification quiet state
/// does not reliably identify borderless games (and can hide ordinary desktops).
pub fn taskbar_is_visible() -> bool {
    let bar = taskbar_target_info()
        .map(|info| HWND(info.hwnd as *mut core::ffi::c_void))
        .filter(|h| !h.0.is_null() && unsafe { IsWindow(Some(*h)) }.as_bool())
        .or_else(|| unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok());
    let Some(bar) = bar else {
        return false;
    };
    if !unsafe { IsWindowVisible(bar) }.as_bool() { return false; }
    let monitor = unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() { return false; }
    let mut bar_rect = RECT::default();
    if unsafe { GetWindowRect(bar, &mut bar_rect) }.is_err()
        || !taskbar_on_screen(bar_rect, info.rcMonitor)
    { return false; }

    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() || foreground == bar { return true; }
    let mut fg_pid = 0u32;
    unsafe { GetWindowThreadProcessId(foreground, Some(&mut fg_pid)) };
    if fg_pid == std::process::id() { return true; }
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    let foreground = if owner.0.is_null() { foreground } else { owner };
    let mut class = [0u16; 128];
    let len = unsafe { GetClassNameW(foreground, &mut class) } as usize;
    if is_shell_surface_class(&String::from_utf16_lossy(&class[..len])) {
        return true;
    }
    // 开始菜单/搜索/操作中心等 XAML 弹层的宿主窗口是全屏透明表面，
    // 会被下面的 covers_monitor 误判成全屏应用——按进程名豁免外壳层。
    if is_shell_flyout(foreground) {
        return true;
    }
    if unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST) } != monitor {
        return true;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(foreground, &mut rect) }.is_err()
        || !covers_monitor(rect, info.rcMonitor)
    { return true; }

    // A taskbar explicitly raised over a fullscreen window (e.g. Start/menu or
    // auto-hide reveal) may display lyrics. Never raise lyrics over a hidden bar.
    let mut above = bar;
    for _ in 0..1024 {
        let Ok(next) = (unsafe { GetWindow(above, GW_HWNDPREV) }) else { return true };
        if next.0.is_null() { return true; }
        if next == foreground { return false; }
        above = next;
    }
    false
}

fn is_shell_surface_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "MultitaskingViewFrame"
        | "TaskSwitcherWnd" | "XamlExplorerHostIslandWindow")
}

// GPUI's Transparent appearance enables legacy AccentBlurBehind. Disable that
// extra blur: Composition owns the material; activation must not change it.
fn disable_accent(hwnd: HWND) {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    #[repr(C)] struct Accent { state: u32, flags: u32, color: u32, animation: u32 }
    #[repr(C)] struct Data { attribute: u32, data: *const Accent, size: usize }
    if let Ok(module) = unsafe { GetModuleHandleW(windows::core::w!("user32.dll")) } {
        if let Some(address) = unsafe { GetProcAddress(module, windows::core::s!("SetWindowCompositionAttribute")) } {
            let function: unsafe extern "system" fn(HWND, *const Data) -> windows::core::BOOL = unsafe { std::mem::transmute(address) };
            let accent = Accent { state: 0, flags: 0, color: 0, animation: 0 };
            let data = Data { attribute: 19, data: &accent, size: std::mem::size_of::<Accent>() };
            let _ = unsafe { function(hwnd, &data) };
        }
    }
}

fn covers_monitor(window: RECT, monitor: RECT) -> bool {
    const TOLERANCE: i32 = 2;
    window.left <= monitor.left + TOLERANCE
        && window.top <= monitor.top + TOLERANCE
        && window.right >= monitor.right - TOLERANCE
        && window.bottom >= monitor.bottom - TOLERANCE
}

/// 前台窗口是否为系统外壳弹出层（开始菜单/搜索/操作中心/输入面板）。
/// 这些 XAML 宿主窗口常以全屏透明表面存在，不是媒体全屏应用。
fn is_shell_flyout(hwnd: HWND) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    let _ = unsafe { CloseHandle(handle) };
    if !ok {
        return false;
    }
    let exe = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
    exe.ends_with("\\startmenuexperiencehost.exe")
        || exe.ends_with("\\searchhost.exe")
        || exe.ends_with("\\shellexperiencehost.exe")
        || exe.ends_with("\\textinputhost.exe")
}

fn taskbar_on_screen(bar: RECT, monitor: RECT) -> bool {
    // Auto-hidden taskbars often leave a 1–2px activation strip on screen.
    let width = bar.right.min(monitor.right) - bar.left.max(monitor.left);
    let height = bar.bottom.min(monitor.bottom) - bar.top.max(monitor.top);
    width > 2 && height > 2
}

// ---------------------------------------------------------------------------
// 任务栏枚举 / 多显示器 / 四边几何
// 对齐原版 EmbeddedTaskbarAnchor.FindTaskbar（641-687）、
// TaskbarPlacementService.ResolveTaskbarBounds（207-252）、EmbeddedTaskbarPosition（19-25）。
// 所有矩形均为物理像素、虚拟桌面坐标；不依赖 DPI 缩放。
// ---------------------------------------------------------------------------

/// 任务栏贴靠的显示器边。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    /// 竖屏任务栏（左/右）沿垂直方向排布歌词。
    pub fn is_vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// `taskbar_rect_ex()` 的公开结果。
#[derive(Copy, Clone, Debug)]
pub struct TaskbarRectInfo {
    /// 选中的 `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` 句柄值（0 无效）。
    pub hwnd: isize,
    /// 任务栏在虚拟桌面上的实际窗口矩形。
    pub rect: RECT,
    /// 该任务栏所在显示器的物理矩形。
    pub monitor_rect: RECT,
    /// 同一显示器的工作区矩形（任务栏让出的区域之外）。
    pub work_area: RECT,
    /// 任务栏贴靠的边。
    pub edge: Edge,
    /// 是否为 `Shell_TrayWnd`（主任务栏）。
    pub primary: bool,
}

fn rect_width(rect: RECT) -> i32 {
    (rect.right - rect.left).max(0)
}

fn rect_height(rect: RECT) -> i32 {
    (rect.bottom - rect.top).max(0)
}

/// 纯函数：仅凭任务栏矩形推断贴靠边。
/// 横条宽 >= 高，靠上/靠下以虚拟桌面原点 (0,0) 为界；副显示器上的精确判定
/// 请用 `taskbar_edge_in(rect, monitor_rect)`（`taskbar_rect_ex()` 内部即用此函数）。
pub fn taskbar_edge(rect: RECT) -> Edge {
    let w = rect_width(rect);
    let h = rect_height(rect);
    if w >= h {
        if rect.top <= h { Edge::Top } else { Edge::Bottom }
    } else if rect.left <= w {
        Edge::Left
    } else {
        Edge::Right
    }
}

/// 纯函数：结合显示器矩形精确判定四边（对负坐标副显示器同样正确）。
pub fn taskbar_edge_in(rect: RECT, monitor: RECT) -> Edge {
    let w = rect_width(rect);
    let h = rect_height(rect);
    if w >= h {
        let to_top = (rect.top - monitor.top).abs();
        let to_bottom = (monitor.bottom - rect.bottom).abs();
        if to_top <= to_bottom { Edge::Top } else { Edge::Bottom }
    } else {
        let to_left = (rect.left - monitor.left).abs();
        let to_right = (monitor.right - rect.right).abs();
        if to_left <= to_right { Edge::Left } else { Edge::Right }
    }
}

/// 纯函数：按锚点百分比把 `width x height` 的歌词窗口放进任务栏矩形。
/// 横条：宽度受任务栏宽度约束、高度占满任务条厚度，沿 X 轴按百分比定位；
/// 竖条：宽度占满任务条厚度（对齐原版 vertical 分支），沿 Y 轴按百分比定位。
/// 返回屏幕物理坐标 `(x, y, w, h)`，始终被夹在任务栏矩形内。
pub fn anchored_position(
    rect: RECT,
    width: i32,
    height: i32,
    anchor_percent: f32,
    edge: Edge,
) -> (i32, i32, i32, i32) {
    let bar_w = rect_width(rect).max(1);
    let bar_h = rect_height(rect).max(1);
    let percent = if anchor_percent.is_finite() { anchor_percent.clamp(0.0, 100.0) } else { 0.0 } / 100.0;
    if edge.is_vertical() {
        let w = bar_w;
        let h = height.clamp(1, bar_h);
        let travel = (bar_h - h).max(0);
        let offset = (travel as f32 * percent).round() as i32;
        let y = rect.top + offset.clamp(0, travel);
        let x = if edge == Edge::Left { rect.left } else { rect.right - w };
        (x, y, w, h)
    } else {
        let w = width.clamp(1, bar_w);
        let h = bar_h;
        let travel = (bar_w - w).max(0);
        let offset = (travel as f32 * percent).round() as i32;
        let x = rect.left + offset.clamp(0, travel);
        let y = if edge == Edge::Top { rect.top } else { rect.bottom - h };
        (x, y, w, h)
    }
}

fn intersection_area(first: RECT, second: RECT) -> i64 {
    let width = (first.right.min(second.right) - first.left.max(second.left)).max(0) as i64;
    let height = (first.bottom.min(second.bottom) - first.top.max(second.top)).max(0) as i64;
    width * height
}

fn center_distance_squared(first: RECT, second: RECT) -> i128 {
    let dx = ((first.left as i64 + first.right as i64) - (second.left as i64 + second.right as i64)) as i128;
    let dy = ((first.top as i64 + first.bottom as i64) - (second.top as i64 + second.bottom as i64)) as i128;
    dx * dx + dy * dy
}

/// 同时枚举主/副任务栏（HWND 顺序即 Z 序，便于同分时的稳定 tie-break）。
fn enumerate_taskbars() -> Vec<(HWND, bool)> {
    let mut bars = Vec::new();
    if let Ok(primary) = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) } {
        if !primary.0.is_null() {
            bars.push((primary, true));
        }
    }
    let mut after: Option<HWND> = None;
    // 任务栏数量上限，避免 Explorer 异常时的死循环。
    for _ in 0..64 {
        let Ok(next) = (unsafe {
            FindWindowExW(None, after, windows::core::w!("Shell_SecondaryTrayWnd"), None)
        }) else { break };
        if next.0.is_null() {
            break;
        }
        bars.push((next, false));
        after = Some(next);
    }
    bars
}

fn root_foreground() -> Option<HWND> {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return None;
    }
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    Some(if owner.0.is_null() { foreground } else { owner })
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then_some(info)
}

/// 目标显示器：前景窗口所在显示器；无前景时退回主显示器。
fn foreground_monitor() -> (HMONITOR, RECT) {
    let monitor = match root_foreground() {
        Some(hwnd) => unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) },
        None => unsafe { MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY) },
    };
    if let Some(info) = monitor_info(monitor) {
        return (monitor, info.rcMonitor);
    }
    let screen = RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1),
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1),
    };
    (monitor, screen)
}

fn monitor_device_name(monitor: HMONITOR) -> Option<String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let name = String::from_utf16_lossy(&info.szDevice)
        .trim_end_matches('\0')
        .to_string();
    (!name.is_empty()).then_some(name)
}

/// 选中前景窗口所在显示器的任务栏：先比与显示器的交集面积，再比中心距离，
/// 完全同分时优先主任务栏。若用户配置了 `selected_display_ids`，仅从已选显示器中挑选。
pub fn taskbar_rect_ex() -> Option<TaskbarRectInfo> {
    let bars = enumerate_taskbars();
    if bars.is_empty() {
        return None;
    }
    let selected_ids = crate::config::peek(|c| c.selected_displays_only().then(|| c.selected_display_ids.clone()));
    let allowed_bars: Vec<(HWND, bool)> = if let Some(selected_ids) = selected_ids {
        let filtered: Vec<(HWND, bool)> = bars
            .iter()
            .copied()
            .filter(|&(hwnd, _)| {
                let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                monitor_device_name(monitor)
                    .is_some_and(|name| selected_ids.iter().any(|id| id.eq_ignore_ascii_case(&name)))
            })
            .collect();
        if filtered.is_empty() {
            bars.iter().copied().find(|(_, primary)| *primary).or_else(|| bars.first().copied()).into_iter().collect()
        } else {
            filtered
        }
    } else {
        bars
    };

    let (_target_monitor, target_rect) = foreground_monitor();
    let mut best: Option<(HWND, bool, i64, i128, RECT)> = None;
    for (hwnd, is_primary) in &allowed_bars {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(*hwnd, &mut rect) }.is_err() {
            continue;
        }
        let area = intersection_area(rect, target_rect);
        if area == 0 {
            continue;
        }
        let distance = center_distance_squared(rect, target_rect);
        let better = match best {
            None => true,
            Some((_, best_primary, best_area, best_distance, _)) => {
                area > best_area
                    || (area == best_area
                        && (distance < best_distance || (distance == best_distance && *is_primary && !best_primary)))
            }
        };
        if better {
            best = Some((*hwnd, *is_primary, area, distance, rect));
        }
    }
    // 前景窗口所在显示器未在已选列表中时，回退到已选列表中优先级最高的任务栏（主任务栏优先）。
    let (hwnd, is_primary, rect) = match best {
        Some((hwnd, is_primary, _, _, rect)) => (hwnd, is_primary, rect),
        None => {
            let &(hwnd, is_primary) = allowed_bars
                .iter()
                .find(|&&(_, primary)| primary)
                .or_else(|| allowed_bars.first())?;
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                return None;
            }
            (hwnd, is_primary, rect)
        }
    };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let (monitor_rect, work_area) = match monitor_info(monitor) {
        Some(info) => (info.rcMonitor, info.rcWork),
        None => (target_rect, target_rect),
    };
    Some(TaskbarRectInfo {
        hwnd: hwnd.0 as isize,
        rect,
        monitor_rect,
        work_area,
        edge: taskbar_edge_in(rect, monitor_rect),
        primary: is_primary,
    })
}

// ---------------------------------------------------------------------------
// 任务栏占用空间避让
// 对齐原版 TaskbarOccupiedSpaceProvider / TaskbarFreeSpaceLayout /
// NativeTaskbarAutomation.ReadOccupiedBounds。原版走 UIA；Win32 只能看到有 HWND
// 的控件，故这里近似为：任务按钮容器（MSTaskListWClass/TaskList）下若暴露了子
// 按钮就用子按钮矩形，否则（Win10 自绘按钮）退回容器矩形。所有区间是主轴上的
// 物理像素绝对坐标，已裁剪到任务栏矩形内并按起点排序、合并重叠段。
// ---------------------------------------------------------------------------

/// 原版 `TaskbarFreeSpaceLayout` 的 8 单位安全间隙与 100 像素最小展示长度。
const OCCUPANCY_SAFETY_GAP: i32 = 8;
const MIN_TASKBAR_DISPLAY_LEN: i32 = 100;

/// 把绝对屏幕坐标上的占用区间归一化到任务栏主轴相对坐标 `[0, axis_end - axis_start]`。
pub(crate) fn normalize_occupied_to_relative(
    occupied: &[(i32, i32)],
    axis_start: i32,
    axis_end: i32,
) -> Vec<(i32, i32)> {
    let total = axis_end - axis_start;
    if total <= 0 {
        return Vec::new();
    }
    let rel: Vec<(i32, i32)> = occupied
        .iter()
        .filter_map(|&(s, e)| {
            let rs = (s - axis_start).clamp(0, total);
            let re = (e - axis_start).clamp(0, total);
            (re > rs).then_some((rs, re))
        })
        .collect();
    merge_intervals(&rel)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UiaOccupiedSnapshot {
    bar_hwnd: isize,
    edge: Edge,
    axis_start: i32,
    axis_len: i32,
    /// 已归一化为相对任务栏起点的物理像素区间 `[0, axis_len]`。
    intervals: Vec<(i32, i32)>,
}

static UIA_OCCUPIED_CACHE: Mutex<Option<UiaOccupiedSnapshot>> = Mutex::new(None);
static UIA_WORKER_STARTED: Once = Once::new();

/// 获取当前任务栏有效的相对占用区间（`[0, axis_len]`）。
/// - 优先读取后台 MTA UIA 线程的精确快照（兼容 Windows 11 XAML 任务栏）。
/// - Windows 10 无 UIA 快照时回退到归一化后的 Win32 控件枚举。
/// - Windows 11 绝不回退到旧 Win32 `MSTaskSwWClass`/`MSTaskListWClass`（其矩形覆盖整条任务栏，会导致错位）。
fn effective_occupied_intervals(bar: HWND, rect: RECT, edge: Edge) -> Option<Vec<(i32, i32)>> {
    let (axis_start, axis_end) = if edge.is_vertical() {
        (rect.top, rect.bottom)
    } else {
        (rect.left, rect.right)
    };
    let axis_len = axis_end - axis_start;
    if axis_len <= 0 {
        return None;
    }
    if let Ok(cache) = UIA_OCCUPIED_CACHE.lock() {
        if let Some(snap) = cache.as_ref() {
            if snap.bar_hwnd == bar.0 as isize
                && snap.edge == edge
                && (snap.axis_start - axis_start).abs() <= 4
                && (snap.axis_len - axis_len).abs() <= 4
                && !snap.intervals.is_empty()
            {
                return Some(snap.intervals.clone());
            }
        }
    }
    if is_windows_11() {
        return None;
    }
    let raw = taskbar_occupied_intervals(bar, edge);
    if raw.is_empty() {
        return None;
    }
    let rel = normalize_occupied_to_relative(&raw, axis_start, axis_end);
    (!rel.is_empty()).then_some(rel)
}

fn taskbar_alignment_is_centered(status: windows::Win32::Foundation::WIN32_ERROR, value: u32) -> bool {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;

    // Explorer omits TaskbarAl when using Windows 11's default alignment.
    status == ERROR_FILE_NOT_FOUND || (status.is_ok() && value == 1)
}

fn read_taskbar_centered() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows::core::w;

    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("TaskbarAl"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    taskbar_alignment_is_centered(status, value)
}

fn taskbar_centered() -> &'static AtomicBool {
    static CENTERED: std::sync::OnceLock<AtomicBool> = std::sync::OnceLock::new();
    CENTERED.get_or_init(|| AtomicBool::new(is_windows_11() && read_taskbar_centered()))
}

fn taskbar_avoidance_active() -> bool {
    !taskbar_centered().load(Ordering::Relaxed)
        && crate::config::peek(|c| c.taskbar_avoidance_enabled)
}

fn start_uia_worker() {
    UIA_WORKER_STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("taskbar-uia-occupancy".to_string())
            .spawn(uia_occupancy_loop);
    });
}

fn uia_occupancy_loop() {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let automation: Option<IUIAutomation> = unsafe {
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
    };
    let Some(automation) = automation else {
        if com_ok {
            unsafe { CoUninitialize() };
        }
        return;
    };

    let mut last_gen = 0u64;
    loop {
        // Reuse this worker's polling interval to detect alignment changes.
        // Invalidate placement so an already shifted overlay returns to its anchor.
        if is_windows_11() {
            let centered = read_taskbar_centered();
            if taskbar_centered().swap(centered, Ordering::Relaxed) != centered {
                if let Ok(mut cache) = UIA_OCCUPIED_CACHE.lock() {
                    *cache = None;
                }
                TASKBAR_TARGET_GENERATION.fetch_add(1, Ordering::SeqCst);
            }
        }
        let active = crate::ui::LYRICS_VISIBLE.load(Ordering::Relaxed)
            && !crate::ui::TASKBAR_HIDDEN.load(Ordering::Relaxed)
            && !crate::ui::FLOATING_MODE.load(Ordering::Relaxed)
            && taskbar_avoidance_active();
        if active {
            if let Some(info) = taskbar_target_info().or_else(taskbar_rect_ex) {
                let bar = HWND(info.hwnd as *mut core::ffi::c_void);
                if !bar.0.is_null() && unsafe { IsWindow(Some(bar)) }.as_bool() {
                    if let Some(rel) = read_uia_occupied_relative(&automation, bar, info.rect, info.edge) {
                        let (axis_start, axis_end) = if info.edge.is_vertical() {
                            (info.rect.top, info.rect.bottom)
                        } else {
                            (info.rect.left, info.rect.right)
                        };
                        let next = UiaOccupiedSnapshot {
                            bar_hwnd: info.hwnd,
                            edge: info.edge,
                            axis_start,
                            axis_len: axis_end - axis_start,
                            intervals: rel,
                        };
                        let mut changed = false;
                        if let Ok(mut cache) = UIA_OCCUPIED_CACHE.lock() {
                            if cache.as_ref() != Some(&next) {
                                *cache = Some(next);
                                changed = true;
                            }
                        }
                        if changed {
                            TASKBAR_TARGET_GENERATION.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
            }
        }
        // 显示变化时快速复查；稳态按 500ms 轮询，浮窗/关闭避让时退避至 1000ms。
        let sleep_total_ms = if active { 500 } else { 1000 };
        let mut slept = 0;
        while slept < sleep_total_ms {
            std::thread::sleep(std::time::Duration::from_millis(100));
            slept += 100;
            let curr_gen = TASKBAR_GENERATION.load(Ordering::Relaxed);
            if curr_gen != last_gen {
                last_gen = curr_gen;
                break;
            }
        }
    }
}

/// 通过 Windows UI Automation 读取任务栏内 Explorer 拥有的可见交互控件占用区间（归一化至 `[0, axis_len]`）。
/// 对齐原版 `NativeTaskbarAutomation.ReadOccupiedBounds`：只进入 Explorer 拥有的直接子宿主，
/// 绝不遍历嵌入任务栏的第三方窗口（含本程序自己的 GPUI 歌词窗口）。
fn read_uia_occupied_relative(
    automation: &windows::Win32::UI::Accessibility::IUIAutomation,
    bar: HWND,
    bar_rect: RECT,
    edge: Edge,
) -> Option<Vec<(i32, i32)>> {
    use windows::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_R8};
    use windows::Win32::UI::Accessibility::{
        AutomationElementMode_None, TreeScope_Children, TreeScope_Descendants, TreeScope_Element,
        UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
        UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
        UIA_IsOffscreenPropertyId, UIA_ListItemControlTypeId, UIA_ProcessIdPropertyId,
        UIA_SplitButtonControlTypeId,
    };

    let (axis_start, axis_end) = if edge.is_vertical() {
        (bar_rect.top, bar_rect.bottom)
    } else {
        (bar_rect.left, bar_rect.right)
    };
    if axis_end <= axis_start {
        return None;
    }

    let mut owner_pid = 0u32;
    unsafe { GetWindowThreadProcessId(bar, Some(&mut owner_pid)) };
    if owner_pid == 0 {
        return None;
    }

    let root = unsafe { automation.ElementFromHandle(bar) }.ok()?;
    let explorer_only = unsafe {
        automation.CreatePropertyCondition(UIA_ProcessIdPropertyId, &VARIANT::from(owner_pid as i32))
    }
    .ok()?;
    let visible = unsafe {
        automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
    }
    .ok()?;

    let interactive_types = [
        UIA_ButtonControlTypeId.0 as i32,
        UIA_CheckBoxControlTypeId.0 as i32,
        UIA_SplitButtonControlTypeId.0 as i32,
        UIA_EditControlTypeId.0 as i32,
        UIA_ListItemControlTypeId.0 as i32,
        UIA_ComboBoxControlTypeId.0 as i32,
    ];
    let mut interactive = unsafe {
        automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(interactive_types[0]))
    }
    .ok()?;
    for &ct in &interactive_types[1..] {
        let next = unsafe {
            automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(ct))
        }
        .ok()?;
        interactive = unsafe { automation.CreateOrCondition(&interactive, &next) }.ok()?;
    }
    let vis_interactive = unsafe { automation.CreateAndCondition(&visible, &interactive) }.ok()?;
    let controls_cond = unsafe { automation.CreateAndCondition(&explorer_only, &vis_interactive) }.ok()?;

    let cache = unsafe { automation.CreateCacheRequest() }.ok()?;
    unsafe {
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        cache.SetTreeScope(TreeScope_Element).ok()?;
        cache.SetAutomationElementMode(AutomationElementMode_None).ok()?;
    }

    let mut raw: Vec<(i32, i32)> = Vec::new();
    let extract_rect = |val: &VARIANT| -> Option<RECT> {
        let vt = unsafe { val.Anonymous.Anonymous.vt };
        if (vt.0 & VT_ARRAY.0) == 0 || (vt.0 & VT_R8.0) == 0 {
            return None;
        }
        let psa = unsafe { val.Anonymous.Anonymous.Anonymous.parray };
        if psa.is_null() {
            return None;
        }
        let lbound = unsafe { SafeArrayGetLBound(psa, 1) }.ok()?;
        let ubound = unsafe { SafeArrayGetUBound(psa, 1) }.ok()?;
        if ubound - lbound + 1 < 4 {
            return None;
        }
        let mut data: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe { SafeArrayAccessData(psa, &mut data) }.ok()?;
        let coords = unsafe { core::slice::from_raw_parts(data as *const f64, 4) };
        let res = if coords.iter().all(|v| v.is_finite()) && coords[2] > 0.0 && coords[3] > 0.0 {
            Some(RECT {
                left: coords[0].floor() as i32,
                top: coords[1].floor() as i32,
                right: (coords[0] + coords[2]).ceil() as i32,
                bottom: (coords[1] + coords[3]).ceil() as i32,
            })
        } else {
            None
        };
        let _ = unsafe { SafeArrayUnaccessData(psa) };
        res
    };

    let mut push_rect = |r: RECT| {
        let intersects = r.right > bar_rect.left
            && r.left < bar_rect.right
            && r.bottom > bar_rect.top
            && r.top < bar_rect.bottom;
        if intersects {
            if let Some(span) = projected_interval(r, edge, axis_start, axis_end) {
                // 过滤几乎覆盖整条任务栏的容器节点，避免误把背景容器当成图标占用。
                let span_len = span.1 - span.0;
                let total_len = axis_end - axis_start;
                if total_len > 0 && span_len < (total_len * 9 / 10) {
                    raw.push(span);
                }
            }
        }
    };

    let hosts = unsafe { root.FindAll(TreeScope_Children, &explorer_only) }.ok()?;
    let host_count = unsafe { hosts.Length() }.ok()?;
    for hi in 0..host_count {
        let Ok(host) = (unsafe { hosts.GetElement(hi) }) else { continue };
        if let (Ok(ct_v), Ok(off_v)) = (
            unsafe { host.GetCurrentPropertyValue(UIA_ControlTypePropertyId) },
            unsafe { host.GetCurrentPropertyValue(UIA_IsOffscreenPropertyId) },
        ) {
            let ct = i32::try_from(&ct_v).unwrap_or(-1);
            let off = bool::try_from(&off_v).unwrap_or(true);
            if !off && interactive_types.contains(&ct) {
                if let Ok(rect_v) = unsafe { host.GetCurrentPropertyValue(UIA_BoundingRectanglePropertyId) } {
                    if let Some(r) = extract_rect(&rect_v) {
                        push_rect(r);
                    }
                }
            }
        }
        if let Ok(controls) = unsafe { host.FindAllBuildCache(TreeScope_Descendants, &controls_cond, &cache) } {
            let count = unsafe { controls.Length() }.unwrap_or(0);
            for idx in 0..count {
                if let Ok(ctrl) = unsafe { controls.GetElement(idx) } {
                    if let Ok(rect_v) = unsafe { ctrl.GetCachedPropertyValue(UIA_BoundingRectanglePropertyId) } {
                        if let Some(r) = extract_rect(&rect_v) {
                            push_rect(r);
                        }
                    }
                }
            }
        }
    }

    if raw.is_empty() {
        return None;
    }
    let rel = normalize_occupied_to_relative(&raw, axis_start, axis_end);
    (!rel.is_empty()).then_some(rel)
}

/// 合并同轴占用区间：排序后把重叠或相接的段并为一个。
pub(crate) fn merge_intervals(intervals: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut sorted: Vec<(i32, i32)> = intervals
        .iter()
        .copied()
        .filter(|&(start, end)| end > start)
        .collect();
    sorted.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// 把矩形投影到任务栏主轴（横条取 X，竖条取 Y），裁剪到 `[axis_start, axis_end]`。
fn projected_interval(rect: RECT, edge: Edge, axis_start: i32, axis_end: i32) -> Option<(i32, i32)> {
    let (start, end) = if edge.is_vertical() {
        (rect.top, rect.bottom)
    } else {
        (rect.left, rect.right)
    };
    let start = start.max(axis_start).min(axis_end);
    let end = end.max(axis_start).min(axis_end);
    (end > start).then_some((start, end))
}

/// Win32 近似查询：`bar` 下被任务栏按钮/托盘占用的主轴区间。
/// 返回空切片表示"未知"（没有可见控件），调用方应保持原位置而不是认为整条空闲。
pub fn taskbar_occupied_intervals(bar: HWND, edge: Edge) -> Vec<(i32, i32)> {
    let mut bar_rect = RECT::default();
    if unsafe { GetWindowRect(bar, &mut bar_rect) }.is_err() {
        return Vec::new();
    }
    let (axis_start, axis_end) = if edge.is_vertical() {
        (bar_rect.top, bar_rect.bottom)
    } else {
        (bar_rect.left, bar_rect.right)
    };
    if axis_end <= axis_start {
        return Vec::new();
    }

    // EnumChildWindows 遍历所有后代（含托盘图标按钮），上限防止 Explorer 异常时爆表。
    let mut children: Vec<HWND> = Vec::with_capacity(128);
    unsafe {
        let _ = EnumChildWindows(
            Some(bar),
            Some(collect_child_proc),
            LPARAM(&mut children as *mut _ as isize),
        );
    }

    let mut raw: Vec<(i32, i32)> = Vec::new();
    for &child in &children {
        let class = window_class(child);
        // 按钮容器单独处理（用其子按钮，或自绘时退回容器矩形）。
        if is_buttons_container(&class)
            || !unsafe { IsWindowVisible(child) }.as_bool()
            || !is_occupied_taskbar_class(&class)
        {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(child, &mut rect) }.is_err() {
            continue;
        }
        // 交叉轴也必须与任务栏相交，避免把弹层里的控件算进来。
        let intersects = if edge.is_vertical() {
            rect.right > bar_rect.left && rect.left < bar_rect.right
        } else {
            rect.bottom > bar_rect.top && rect.top < bar_rect.bottom
        };
        if intersects {
            if let Some(span) = projected_interval(rect, edge, axis_start, axis_end) {
                raw.push(span);
            }
        }
    }

    // 任务列表容器横跨整片按钮区；有可见子按钮 HWND 时以子按钮为准（保留段间空隙），
    // 没有时（按钮自绘，无 HWND）用容器矩形代表这片区域已占用。
    for &child in &children {
        if !is_buttons_container(&window_class(child)) {
            continue;
        }
        let has_child_button = children.iter().any(|&candidate| {
            candidate != child
                && unsafe { IsWindowVisible(candidate) }.as_bool()
                && unsafe { GetAncestor(candidate, GA_PARENT) } == child
                && is_occupied_taskbar_class(&window_class(candidate))
        });
        if has_child_button {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(child, &mut rect) }.is_ok() {
            if let Some(span) = projected_interval(rect, edge, axis_start, axis_end) {
                raw.push(span);
            }
        }
    }

    merge_intervals(&raw)
}

unsafe extern "system" fn collect_child_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let children = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    if children.len() < 512 {
        children.push(hwnd);
    }
    windows::core::BOOL(1)
}

/// 任务栏上视为"已占用"的控件类（UIA 的 Button/CheckBox/ListItem/ComboBox/Edit
/// 在 Win32 侧的近似）。不含按钮容器本身。
fn is_occupied_taskbar_class(class: &str) -> bool {
    matches!(
        class,
        "ToolbarWindow32"
            | "MSTaskSwWClass"
            | "Button"
            | "Start"
            | "TrayClockWClass"
            | "SysPager"
            | "TrayNotifyWnd"
    )
}

fn is_buttons_container(class: &str) -> bool {
    matches!(class, "MSTaskListWClass" | "TaskList")
}

/// 纯函数：在 `[0,total]` 轴上找一段长度 `needed`、离 `anchor` 最近的空闲区间。
/// 占用区间按原版规则裁剪、加安全间隙并合并；返回相对轴起点的 `(start, start+needed)`。
/// 找不到（needed 非法/超过 total/没有足够宽的空隙）时返回 None。
pub fn first_free_interval(
    occupied: &[(i32, i32)],
    needed: i32,
    total: i32,
    anchor: i32,
) -> Option<(i32, i32)> {
    first_free_interval_fitting(occupied, needed, total, anchor, needed)
}

/// 与原版 `TaskbarFreeSpaceLayout.TryPlace` 对齐：若空闲缝隙宽度介于 `[min_length, needed)`，
/// 允许收缩窗口长度以贴合空白区（避免直接重叠任务栏图标）；找不到至少 `min_length` 的空隙时返回 None。
pub fn first_free_interval_fitting(
    occupied: &[(i32, i32)],
    needed: i32,
    total: i32,
    anchor: i32,
    min_length: i32,
) -> Option<(i32, i32)> {
    let min_len = min_length.max(1);
    if needed <= 0 || total <= 0 || needed < min_len || min_len > total {
        return None;
    }
    let mut blocked: Vec<(i32, i32)> = Vec::with_capacity(occupied.len());
    for &(start, end) in occupied {
        if end <= start || end <= 0 || start >= total {
            continue;
        }
        let clipped_start = start.max(0).min(total);
        let clipped_end = end.max(0).min(total);
        let expanded_start = (clipped_start - OCCUPANCY_SAFETY_GAP).max(0);
        let expanded_end = (clipped_end + OCCUPANCY_SAFETY_GAP).min(total);
        if expanded_end > expanded_start {
            blocked.push((expanded_start, expanded_end));
        }
    }
    let blocked = merge_intervals(&blocked);

    let mut best: Option<(i32, i32, i32)> = None; // (start, length, distance)
    let mut gap_start = 0;
    for &(start, end) in &blocked {
        consider_gap(gap_start, start, needed, min_len, total, anchor, &mut best);
        gap_start = end;
    }
    consider_gap(gap_start, total, needed, min_len, total, anchor, &mut best);

    best.map(|(start, len, _)| (start, start + len))
}

fn consider_gap(
    gap_start: i32,
    gap_end: i32,
    needed: i32,
    min_length: i32,
    total: i32,
    anchor: i32,
    best: &mut Option<(i32, i32, i32)>,
) {
    let gap_len = gap_end.saturating_sub(gap_start);
    if gap_len < min_length {
        return;
    }
    let length = needed.min(gap_len);
    let candidate = anchor.clamp(gap_start, gap_end - length);
    // 与原版 CompareDistance 一致：anchor<0 取最靠前，anchor>total 取最靠后，
    // 其余取离 anchor 最近的段；同距离时优先更宽的空隙，再取起点更小的（稳定）。
    let distance = if anchor < 0 {
        candidate
    } else if anchor > total {
        -candidate
    } else {
        (candidate - anchor).abs()
    };
    let better = match *best {
        None => true,
        Some((best_start, best_len, best_distance)) => {
            distance < best_distance
                || (distance == best_distance
                    && (length > best_len || (length == best_len && candidate < best_start)))
        }
    };
    if better {
        *best = Some((candidate, length, distance));
    }
}

// ---------------------------------------------------------------------------
// 任务栏变化观察器
// 原版 DisplayEnvironmentObserver：隐藏的顶层通知窗口（消息窗口收不到广播），
// 监听 WM_DISPLAYCHANGE / TaskbarCreated / WM_SETTINGCHANGE / 唤醒。
// ---------------------------------------------------------------------------

static TASKBAR_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 目标（前景显示器）任务栏变化代数，与显示环境通知代数分开计数。
static TASKBAR_TARGET_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 观察器线程写入、UI 线程读取的目标任务栏快照。
static TASKBAR_TARGET_INFO: Mutex<Option<TaskbarRectInfo>> = Mutex::new(None);
/// 观察器用定时器轮询前景窗口跨屏导致的目标重选（无对应系统广播）。
const TARGET_POLL_TIMER: usize = 1;
const TARGET_POLL_MS: u32 = 100;
static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);
static OBSERVER_STARTED: Once = Once::new();

/// 启动后台任务栏变化观察器。幂等：任意次数、任意线程调用只会启动一个。
pub fn start_taskbar_observer() {
    OBSERVER_STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("taskbar-observer".to_string())
            .spawn(observer_loop);
    });
    start_uia_worker();
}

/// 当前任务栏/显示器环境代数；每次相关通知递增。供 UI 侧缓存失效使用。
pub fn taskbar_generation() -> u64 {
    TASKBAR_GENERATION.load(Ordering::SeqCst)
}

/// 允许调用方（例如 ui.rs 自己探测到任务栏重建）显式推进代数。
pub fn note_taskbar_change() {
    TASKBAR_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// 目标任务栏代数：前景窗口跨屏、显示环境变化导致目标 HWND/显示器改变时递增。
/// UI 侧在 50ms tick 里比对它并重新定位，以跟随副任务栏。
pub fn taskbar_target_generation() -> u64 {
    TASKBAR_TARGET_GENERATION.load(Ordering::SeqCst)
}

/// 观察器缓存的目标任务栏信息（句柄/矩形/显示器/贴边）。首次轮询前为 None，
/// 调用方可退回 `taskbar_rect_ex()`。
pub fn taskbar_target_info() -> Option<TaskbarRectInfo> {
    *TASKBAR_TARGET_INFO.lock().unwrap()
}

/// 重新解析 `taskbar_rect_ex()` 的目标；仅在句柄或所在显示器变化时推进代数，
/// 避免矩形抖动导致每帧都被 UI 当作"目标已变"重定位。
fn refresh_target() {
    let Some(info) = taskbar_rect_ex() else { return };
    let mut changed = false;
    if let Ok(mut cached) = TASKBAR_TARGET_INFO.lock() {
        let different = match *cached {
            None => true,
            Some(old) => old.hwnd != info.hwnd || old.monitor_rect != info.monitor_rect,
        };
        if different { changed = true; }
        *cached = Some(info);
    }
    if changed {
        TASKBAR_TARGET_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
}

fn observer_loop() {
    unsafe {
        let class = windows::core::w!("TaskbarLyrics.TaskbarObserver");
        TASKBAR_CREATED_MESSAGE.store(RegisterWindowMessageW(windows::core::w!("TaskbarCreated")), Ordering::Relaxed);
        let window_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(observer_wndproc),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        if RegisterClassExW(&window_class) == 0 {
            return;
        }
        // WS_POPUP + NOACTIVATE + TOOLWINDOW：零尺寸隐藏顶层窗口，仍能收广播。
        let Ok(window) = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class,
            class,
            WS_POPUP,
            0, 0, 0, 0,
            None, None, None, None,
        ) else { return };
        let _ = SetTimer(Some(window), TARGET_POLL_TIMER, TARGET_POLL_MS, None);
        refresh_target(); // 启动时播种目标，UI 首次 tick 即可读到有效信息。
        let mut message = MSG::default();
        loop {
            let status = GetMessageW(&mut message, None, 0, 0);
            if status.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = KillTimer(Some(window), TARGET_POLL_TIMER);
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window);
    }
}

unsafe extern "system" fn observer_wndproc(
    hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    let taskbar_created = TASKBAR_CREATED_MESSAGE.load(Ordering::Relaxed);
    let changed = message == WM_DISPLAYCHANGE
        || message == WM_SETTINGCHANGE
        || (taskbar_created != 0 && message == taskbar_created)
        || (message == WM_POWERBROADCAST && wparam.0 == PBT_APMRESUMEAUTOMATIC as usize);
    if message == WM_TIMER && wparam.0 == TARGET_POLL_TIMER {
        refresh_target(); // 前景窗口跨屏没有系统广播，靠定时轮询发现目标变化。
    }
    if changed {
        TASKBAR_GENERATION.fetch_add(1, Ordering::SeqCst);
        // 显示环境变化可能重排/重建副任务栏，立即重选目标而不等下一次轮询。
        refresh_target();
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

// ---------------------------------------------------------------------------
// 布局高度 / 置顶策略 / 显隐策略
// 对齐原版 LyricsLayoutMetrics（93-198）、SmartTopmostPolicy（28-60）、
// LyricsRegionVisibilityController。
// ---------------------------------------------------------------------------

const BASE_TEXT_VERTICAL_SPACING: f32 = 12.0;
const BASE_WINDOW_MINIMUM_HEIGHT: f32 = 36.0;
const BASE_WINDOW_VERTICAL_SPACING: f32 = 10.0;
const SINGLE_LINE_FONT_MULTIPLIER: f32 = 1.4;

/// 与原版 `LyricsLayoutMetrics.DesiredWindowHeight` 的单/双行比例一致：
/// 单行字号 x1.4、文本高度 x1.15；双行文本高度 x2.15；加 12*scale 行距，
/// 再与 36*scale 最小高度、封面+10*scale 间距取最大并向上取整。
/// `line_count <= 1` 视为单行，`cover_size <= 0` 视为不显示封面。
pub fn cover_vertical_offset(content_height: f32, cover_size: f32) -> f32 {
    ((content_height - cover_size) / 2.0).max(0.0)
}

pub fn desired_overlay_height(line_count: usize, font_size: f32, scale_percent: u32, cover_size: f32) -> i32 {
    let scale = (scale_percent as f32).clamp(25.0, 300.0) / 100.0;
    let single = line_count <= 1;
    let base_font = if font_size.is_finite() { font_size.clamp(6.0, 96.0) } else { 14.0 };
    let base_cover = if cover_size.is_finite() { cover_size.clamp(12.0, 200.0) } else { 34.0 };
    let font_size = base_font * scale * if single { SINGLE_LINE_FONT_MULTIPLIER } else { 1.0 };
    let text_height = font_size * if single { 1.15 } else { 2.15 } + BASE_TEXT_VERTICAL_SPACING * scale;
    let minimum_height = BASE_WINDOW_MINIMUM_HEIGHT * scale;
    let cover_height = if cover_size > 0.0 {
        (base_cover * scale).round() + BASE_WINDOW_VERTICAL_SPACING * scale
    } else {
        0.0
    };
    text_height.max(minimum_height).max(cover_height).ceil().max(1.0) as i32
}

/// SmartTopmost 的三种结果：普通窗口置顶、全屏降级、桌面层（不做置顶）。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TopmostMode {
    Topmost,
    Fullscreen,
    Desktop,
}

/// 纯函数：桌面层优先；其次全屏降级；否则置顶。
pub fn topmost_mode(fullscreen: bool, desktop_layer: bool) -> TopmostMode {
    if desktop_layer {
        TopmostMode::Desktop
    } else if fullscreen {
        TopmostMode::Fullscreen
    } else {
        TopmostMode::Topmost
    }
}

/// 应用 SmartTopmost 策略到 `title` 窗口。与 `ensure_topmost()` 不同：
/// 全屏时退回 NOTOPMOST（让位于全屏应用），桌面层时压到窗口栈底；
/// 嵌入任务栏的子窗口跟随 Explorer，不修改其 Z 序。
pub fn apply_topmost_policy(title: &str, fullscreen: bool, desktop_layer: bool) {
    let Some(hwnd) = valid_own_window(title) else { return };
    if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0 {
        return;
    }
    let topmost = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
    let insert_after = match topmost_mode(fullscreen, desktop_layer) {
        TopmostMode::Topmost if !topmost => HWND_TOPMOST,
        TopmostMode::Fullscreen if topmost => HWND_NOTOPMOST,
        TopmostMode::Desktop => HWND_BOTTOM,
        _ => return,
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(insert_after),
            0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// 纯函数：可见性总判定。外壳弹层不是媒体全屏应用，不应因此隐藏歌词。
pub fn lyrics_visibility_decision(taskbar_visible: bool, fullscreen_app: bool, shell_layer: bool) -> bool {
    taskbar_visible && (!fullscreen_app || shell_layer)
}

fn window_class(hwnd: HWND) -> String {
    let mut class = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    String::from_utf16_lossy(&class[..len.min(class.len())])
}

fn foreground_is_fullscreen_app(hwnd: HWND) -> bool {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return false;
    }
    if is_shell_surface_class(&window_class(hwnd)) || is_shell_flyout(hwnd) {
        return false;
    }
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(info) = monitor_info(monitor) else { return false };
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() && covers_monitor(rect, info.rcMonitor)
}

fn taskbar_above(hwnd: HWND) -> bool {
    for (bar, _) in enumerate_taskbars() {
        let mut above = bar;
        for _ in 0..1024 {
            let Ok(next) = (unsafe { GetWindow(above, GW_HWNDPREV) }) else { break };
            if next.0.is_null() {
                break;
            }
            if next == hwnd {
                return true;
            }
            above = next;
        }
    }
    false
}

/// 供 ui.rs 调用的综合显隐判定：任务栏可见 && 非全屏应用 && 非外壳弹出层。
/// 保留 `taskbar_is_visible()` 既有语义（含"任务栏被显式抬到全屏窗口之上"的例外）。
pub fn lyrics_region_visible() -> bool {
    if !taskbar_is_visible() {
        return false;
    }
    let Some(foreground) = root_foreground() else { return true };
    let shell_layer = is_shell_flyout(foreground) || is_shell_surface_class(&window_class(foreground));
    let fullscreen = foreground_is_fullscreen_app(foreground) && !taskbar_above(foreground);
    lyrics_visibility_decision(true, fullscreen, shell_layer)
}

/// 供 ui.rs 的 SmartTopmost 策略使用：前台是否为真实全屏应用（已排除外壳弹层与最小窗口）。
pub fn fullscreen_app_active() -> bool {
    root_foreground().is_some_and(|hwnd| {
        foreground_is_fullscreen_app(hwnd) && !taskbar_above(hwnd)
    })
}

pub(crate) fn fullscreen_app_on_monitor_of(title: &str) -> bool {
    let Some(lyrics) = valid_own_window(title) else { return false; };
    root_foreground().is_some_and(|foreground| {
        let same_monitor = unsafe {
            MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST)
                == MonitorFromWindow(lyrics, MONITOR_DEFAULTTONEAREST)
        };
        same_monitor && foreground_is_fullscreen_app(foreground) && !taskbar_above(foreground)
    })
}

#[cfg(test)]
mod overlay_strategy_tests {
    use super::*;
    #[test]
    fn cover_and_native_hit_target_center_at_every_taskbar_height() {
        assert_eq!(cover_vertical_offset(48.0, 34.0), 7.0);
        assert_eq!(cover_vertical_offset(58.0, 34.0), 12.0);
        assert_eq!(cover_vertical_offset(87.0, 51.0), 18.0);
        assert_eq!(cover_vertical_offset(40.0, 100.0), 0.0);
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn taskbar_edge_handles_all_four_sides() {
        assert_eq!(taskbar_edge(rect(0, 1032, 1920, 1080)), Edge::Bottom);
        assert_eq!(taskbar_edge(rect(0, 0, 1920, 48)), Edge::Top);
        assert_eq!(taskbar_edge(rect(0, 0, 48, 1080)), Edge::Left);
        assert_eq!(taskbar_edge(rect(1872, 0, 1920, 1080)), Edge::Right);
        assert!(Edge::Left.is_vertical() && Edge::Right.is_vertical());
        assert!(!Edge::Top.is_vertical() && !Edge::Bottom.is_vertical());
    }

    #[test]
    fn taskbar_edge_in_handles_negative_monitor_origins() {
        let left_monitor = rect(-1920, 0, 0, 1080);
        assert_eq!(taskbar_edge_in(rect(-1920, 1032, 0, 1080), left_monitor), Edge::Bottom);
        assert_eq!(taskbar_edge_in(rect(-48, 0, 0, 1080), left_monitor), Edge::Right);
        let upper_monitor = rect(0, -1080, 1920, 0);
        assert_eq!(taskbar_edge_in(rect(0, -1080, 1920, -1032), upper_monitor), Edge::Top);
        assert_eq!(taskbar_edge_in(rect(0, -48, 1920, 0), upper_monitor), Edge::Bottom);
    }

    #[test]
    fn anchored_position_clamps_and_maps_percentages() {
        let bottom = rect(0, 1032, 1920, 1080);
        assert_eq!(anchored_position(bottom, 420, 48, 0.0, Edge::Bottom), (0, 1032, 420, 48));
        assert_eq!(anchored_position(bottom, 420, 48, 50.0, Edge::Bottom), (750, 1032, 420, 48));
        assert_eq!(anchored_position(bottom, 420, 48, 100.0, Edge::Bottom), (1500, 1032, 420, 48));
        assert_eq!(anchored_position(bottom, 9999, 999, -10.0, Edge::Bottom), (0, 1032, 1920, 48));
        assert_eq!(anchored_position(rect(0, 0, 1920, 48), 420, 48, 25.0, Edge::Top), (375, 0, 420, 48));

        // 竖条：宽度占满任务条厚度，沿 Y 轴按百分比。
        assert_eq!(anchored_position(rect(0, 0, 48, 1080), 420, 300, 0.0, Edge::Left), (0, 0, 48, 300));
        assert_eq!(anchored_position(rect(0, 0, 48, 1080), 420, 300, 50.0, Edge::Left), (0, 390, 48, 300));
        assert_eq!(anchored_position(rect(1872, 0, 1920, 1080), 420, 300, 100.0, Edge::Right), (1872, 780, 48, 300));
    }

    #[test]
    fn taskbar_scoring_prefers_large_intersection_then_center_distance() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(intersection_area(rect(0, 1032, 1920, 1080), monitor), 1920 * 48);
        assert_eq!(intersection_area(rect(1920, 0, 3840, 1080), monitor), 0);
        let near = rect(0, 1032, 1920, 1080);
        let far = rect(-1920, 1032, 0, 1080);
        assert!(center_distance_squared(near, monitor) < center_distance_squared(far, monitor));
    }

    #[test]
    fn desired_height_matches_single_and_double_line_proportions() {
        // 单行字号 x1.4，文本 x1.15；双行 x2.15。
        assert_eq!(desired_overlay_height(1, 14.0, 100, 12.0), 36);
        assert_eq!(desired_overlay_height(2, 14.0, 100, 12.0), 43);
        // 封面高度（含 10*scale 间距）主导，缩放同步生效。
        assert_eq!(desired_overlay_height(2, 14.0, 100, 34.0), 44);
        assert_eq!(desired_overlay_height(2, 14.0, 150, 34.0), 66);
        // 缩放越界按 25..300 夹取，cover_size<=0 视为无封面。
        assert_eq!(desired_overlay_height(2, 14.0, 0, 0.0), 11);
        assert_eq!(desired_overlay_height(1, 14.0, 100, 0.0), 36);
    }

    #[test]
    fn topmost_policy_matches_smart_topmost() {
        assert_eq!(topmost_mode(false, false), TopmostMode::Topmost);
        assert_eq!(topmost_mode(true, false), TopmostMode::Fullscreen);
        assert_eq!(topmost_mode(true, true), TopmostMode::Desktop);
        assert_eq!(topmost_mode(false, true), TopmostMode::Desktop);
    }

    #[test]
    fn visibility_decision_treats_shell_flyout_as_exemption() {
        assert!(!lyrics_visibility_decision(false, false, false));
        assert!(lyrics_visibility_decision(true, false, false));
        assert!(!lyrics_visibility_decision(true, true, false));
        assert!(lyrics_visibility_decision(true, true, true));
    }
}

#[cfg(test)]
mod taskbar_avoidance_tests {
    use super::*;

    #[test]
    fn windows_11_alignment_defaults_to_center_only_for_missing_value() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};

        assert!(taskbar_alignment_is_centered(ERROR_SUCCESS, 1));
        assert!(taskbar_alignment_is_centered(ERROR_FILE_NOT_FOUND, 0));
        assert!(!taskbar_alignment_is_centered(ERROR_SUCCESS, 0));
        assert!(!taskbar_alignment_is_centered(ERROR_SUCCESS, 2));
        assert!(!taskbar_alignment_is_centered(ERROR_ACCESS_DENIED, 1));
    }

    #[test]
    fn merge_intervals_coalesces_overlaps_and_drops_empty_ranges() {
        assert_eq!(
            merge_intervals(&[(300, 400), (0, 100), (90, 180), (500, 600)]),
            vec![(0, 180), (300, 400), (500, 600)]
        );
        // 零长区间被丢弃；负数区间保留（调用方 first_free_interval 会裁剪）。
        assert_eq!(merge_intervals(&[(10, 10), (-5, -1)]), vec![(-5, -1)]);
    }

    #[test]
    fn first_free_interval_picks_gap_closest_to_anchor() {
        let occupied = [(0, 100), (300, 400)];
        // 8px 间隙后剩余 (108,292) 与 (408,500)；anchor=120 落在第一段内。
        assert_eq!(first_free_interval(&occupied, 80, 500, 120), Some((120, 200)));
        // 偏好靠右时选择第二段，并夹到该段右边界。
        assert_eq!(first_free_interval(&occupied, 80, 500, 450), Some((420, 500)));
    }

    #[test]
    fn first_free_interval_merges_nearby_blocks_and_honours_safety_margin() {
        // 两段被 8px 间隙合并为 (92,268)，只剩 (0,92) 和 (268,400)。
        let occupied = [(100, 200), (180, 260)];
        assert_eq!(first_free_interval(&occupied, 50, 400, 270), Some((270, 320)));
        // 中间 40px 缝隙被间隙吃掉后放不下 60px 歌词。
        assert_eq!(first_free_interval(&[(0, 200), (240, 500)], 60, 500, 220), None);
    }

    #[test]
    fn first_free_interval_rejects_impossible_requests() {
        assert_eq!(first_free_interval(&[], 0, 500, 0), None);
        assert_eq!(first_free_interval(&[], -10, 500, 0), None);
        assert_eq!(first_free_interval(&[], 501, 500, 0), None);
        assert_eq!(first_free_interval(&[(0, 500)], 10, 500, 250), None);
    }

    #[test]
    fn first_free_interval_handles_out_of_range_anchors() {
        let occupied = [(200, 300)];
        // anchor<0：最靠前的间隙优先。
        assert_eq!(first_free_interval(&occupied, 50, 500, -100), Some((0, 50)));
        // anchor>total：最靠后的间隙优先。
        assert_eq!(first_free_interval(&occupied, 50, 500, 999), Some((450, 500)));
    }

    #[test]
    fn normalize_occupied_handles_secondary_monitor_origins() {
        // 右侧副屏任务栏 [1920, 3840]，图标占用 [1920, 2100] 与 [3600, 3840]
        let rel = normalize_occupied_to_relative(&[(1920, 2100), (3600, 3840)], 1920, 3840);
        assert_eq!(rel, vec![(0, 180), (1680, 1920)]);
        assert_eq!(first_free_interval(&rel, 420, 1920, 0), Some((188, 608)));

        // 左侧负坐标副屏 [-1920, 0]，图标占用 [-1920, -1700]
        let neg = normalize_occupied_to_relative(&[(-1920, -1700)], -1920, 0);
        assert_eq!(neg, vec![(0, 220)]);
        assert_eq!(first_free_interval(&neg, 420, 1920, 0), Some((228, 648)));
    }

    #[test]
    fn first_free_interval_fitting_shrinks_into_narrower_gap() {
        // 居中任务栏图标 [600, 1320]，左侧空白 [0, 592] 可以放下 420；若申请 700 则收缩到 592。
        let occupied = [(600, 1320), (1650, 1920)];
        assert_eq!(first_free_interval_fitting(&occupied, 700, 1920, 0, 100), Some((0, 592)));
        assert_eq!(first_free_interval_fitting(&occupied, 420, 1920, 0, 100), Some((0, 420)));
    }

    #[test]
    fn cover_hit_test_supports_both_left_and_right_cover_positions() {
        assert!(is_cover_hit_x(110, 100, 520, true, false, 60));
        assert!(!is_cover_hit_x(200, 100, 520, true, false, 60));
        assert!(is_cover_hit_x(500, 100, 520, true, true, 60));
        assert!(!is_cover_hit_x(110, 100, 520, true, true, 60));
        assert!(!is_cover_hit_x(110, 100, 520, false, false, 60));
    }

    #[test]
    fn clamp_rect_origin_keeps_windows_inside_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        assert_eq!(clamp_rect_origin(-50, -20, 420, 48, work), (0, 0));
        assert_eq!(clamp_rect_origin(1800, 1010, 420, 48, work), (1500, 984));
        assert_eq!(clamp_rect_origin(200, 300, 420, 48, work), (200, 300));
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    #[test]
    fn alt_tab_surface_is_not_a_fullscreen_game() {
        assert!(is_shell_surface_class("MultitaskingViewFrame"));
        assert!(is_shell_surface_class("XamlExplorerHostIslandWindow"));
        assert!(!is_shell_surface_class("RiotWindowClass"));
        assert!(!is_shell_surface_class("Chrome_WidgetWin_1"));
    }
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn borderless_fullscreen_covers_monitor_but_maximized_window_does_not() {
        let monitor = rect(0, 0, 1920, 1080);
        assert!(covers_monitor(monitor, monitor));
        assert!(covers_monitor(rect(-8, -8, 1928, 1088), monitor));
        assert!(!covers_monitor(rect(-8, -8, 1928, 1040), monitor));
        assert!(!covers_monitor(rect(1920, 0, 3840, 1080), monitor));
    }

    #[test]
    fn auto_hidden_taskbar_strip_is_not_visible() {
        let monitor = rect(0, 0, 1920, 1080);
        assert!(taskbar_on_screen(rect(0, 1032, 1920, 1080), monitor));
        assert!(!taskbar_on_screen(rect(0, 1078, 1920, 1126), monitor));
        assert!(!taskbar_on_screen(rect(0, 1080, 1920, 1128), monitor));
        let left_monitor = rect(-1920, 0, 0, 1080);
        assert!(taskbar_on_screen(rect(-1920, 1032, 0, 1080), left_monitor));
    }
}

/// 去掉 Win11 的 1px 边框与自动圆角（覆盖层要和任务栏融为一体）。
fn remove_window_chrome(hwnd: HWND) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &DWMWA_COLOR_NONE as *const u32 as *const _,
            4,
        );
        let prefer = DWMWCP_DONOTROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &prefer as *const _ as *const _,
            4,
        );
    }
}

extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut FindCtx) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != ctx.pid {
        return windows::core::BOOL(1);
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    let title = String::from_utf16_lossy(&buf[..len.min(128)]);
    if title == ctx.title {
        ctx.found = Some(hwnd);
        return windows::core::BOOL(0);
    }
    windows::core::BOOL(1)
}

struct FindCtx {
    pid: u32,
    title: String,
    found: Option<HWND>,
}

/// 查找并校验窗口句柄仍有效（IsWindow）；失效则清缓存重新枚举。
fn valid_own_window(title: &str) -> Option<HWND> {
    let hwnd = find_own_window(title)?;
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        invalidate_cache(title);
        return find_own_window(title);
    }
    Some(hwnd)
}

fn find_own_window(title: &str) -> Option<HWND> {
    // 缓存命中直接返回（EnumWindows 全表遍历较重，平滑帧每 40ms 调用不起）
    if let Some(hwnd) = hwnd_cache_get(title) {
        return Some(hwnd);
    }
    let mut ctx = FindCtx {
        pid: std::process::id(),
        title: title.to_string(),
        found: None,
    };
    unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize)).ok() };
    if ctx.found.is_none() {
        for (bar, _) in enumerate_taskbars() {
            let _ = unsafe { EnumChildWindows(Some(bar), Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize)) };
            if ctx.found.is_some() {
                break;
            }
        }
    }
    if let Some(hwnd) = ctx.found {
        hwnd_cache_put(title, hwnd);
        return Some(hwnd);
    }
    None
}

static HWND_CACHE: std::sync::Mutex<Option<std::collections::HashMap<String, isize>>> = std::sync::Mutex::new(None);
fn hwnd_cache_get(title: &str) -> Option<HWND> {
    let cache = HWND_CACHE.lock().unwrap();
    cache.as_ref()?.get(title).copied().map(|h| HWND(h as *mut core::ffi::c_void))
        .filter(|hwnd| unsafe { IsWindow(Some(*hwnd)) }.as_bool())
}
fn hwnd_cache_put(title: &str, hwnd: HWND) {
    HWND_CACHE.lock().unwrap().get_or_insert_with(std::collections::HashMap::new)
        .insert(title.to_string(), hwnd.0 as isize);
}
