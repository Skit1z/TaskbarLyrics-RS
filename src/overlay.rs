//! 覆盖窗口定位与样式（Win32）：
//! 任务栏矩形由「屏幕尺寸 - 工作区」推算（不依赖 FindWindow），自己的窗口用
//! EnumWindows 按 PID+标题过滤找到。歌词窗口覆盖任务栏左侧、置顶、可交互但不抢焦点；
//! 全程物理像素，不受 DPI 缩放影响（手册 6.1 模式）。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, ScreenToClient, GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, EnumChildWindows, FindWindowExW, FindWindowW,
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetParent, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WNDCLASSEXW, GA_ROOTOWNER,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MSG,
    PBT_APMRESUMEAUTOMATIC, SM_CYSCREEN, SM_CXSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_FRAMECHANGED, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_DLGFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME, GA_PARENT,
};

/// 显示/隐藏标题为 `title` 的窗口（托盘"显示/隐藏歌词"）。
pub fn set_visible(title: &str, visible: bool) {
    let _span = crate::panel_trace::Span::new(if visible { "native show" } else { "native hide" });
    let Some(hwnd) = find_own_window(title) else { return };
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// Read-only diagnostic used by --check-taskbar, including from another process.
pub fn overlay_is_visible() -> bool {
    diagnostic_window().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool())
}

fn diagnostic_window() -> Option<HWND> {
    let title = windows::core::HSTRING::from(crate::OVERLAY_TITLE);
    unsafe { FindWindowW(None, &title) }.ok().or_else(|| {
        let bar = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok()?;
        unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowExW(Some(bar), None, None, &title) }.ok()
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

    place_window(hwnd, x, y, w, h);
    true
}

/// 把 `title` 窗口放到任意物理矩形（控制面板：任务栏上方）。
pub fn apply_window_rect(title: &str, x: i32, y: i32, w: i32, h: i32) -> bool {
    let Some(hwnd) = valid_own_window(title) else { return false };
    place_window(hwnd, x, y, w, h);
    true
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

/// Embed the real HWND in Explorer; floating mode restores the desktop parent.
pub fn place_lyrics(x: i32, y: i32, w: i32, h: i32, floating: bool) -> bool {
    let Some(hwnd) = valid_own_window(crate::OVERLAY_TITLE) else { return false };
    let bar = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok();
    if !floating && bar.is_none() { return false; }
    // Strip GPUI's initial non-client chrome before changing the parent.
    let comp = prepare_window(hwnd);
    let parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
    let mut point = POINT { x, y };
    // 占用空间避让：优先按观察器缓存的目标任务栏（可能是副任务栏）查询，
    // 找不到可用空隙时保持传入坐标不变。横条调 X，竖条调 Y。
    if !floating {
        let adjusted = match taskbar_target_info().or_else(taskbar_rect_ex) {
            Some(info) => Some((HWND(info.hwnd as *mut core::ffi::c_void), info.rect, info.edge)),
            None => bar.and_then(|b| {
                let mut rect = RECT::default();
                unsafe { GetWindowRect(b, &mut rect) }.ok()?;
                Some((b, rect, taskbar_edge(rect)))
            }),
        };
        if let Some((query_bar, rect, edge)) = adjusted {
            let (axis_start, axis_end, anchor, needed) = if edge.is_vertical() {
                (rect.top, rect.bottom, y - rect.top, h)
            } else {
                (rect.left, rect.right, x - rect.left, w)
            };
            if axis_end > axis_start && needed > 0 {
                let occupied = taskbar_occupied_intervals(query_bar, edge);
                if let Some((start, _)) =
                    first_free_interval(&occupied, needed, axis_end - axis_start, anchor)
                {
                    if edge.is_vertical() {
                        point.y = rect.top + start;
                    } else {
                        point.x = rect.left + start;
                    }
                }
            }
        }
    }
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if floating {
            if style & WS_CHILD.0 as isize != 0 {
                if SetParent(hwnd, None).is_err() { return false; }
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_CHILD.0 as isize)) | WS_POPUP.0 as isize);
            }
        } else if let Some(bar) = bar {
            if parent != bar || style & WS_CHILD.0 as isize == 0 {
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_POPUP.0 as isize)) | WS_CHILD.0 as isize);
                if SetParent(hwnd, Some(bar)).is_err() { return false; }
            }
            if !ScreenToClient(bar, &mut point).as_bool() { return false; }
        }
        let insert_after = if floating { HWND_TOPMOST } else { windows::Win32::UI::WindowsAndMessaging::HWND_TOP };
        SetWindowPos(hwnd, Some(insert_after), point.x - comp.0, point.y - comp.1,
            w + comp.0 + comp.2, h + comp.1 + comp.3,
            SWP_NOACTIVATE | SWP_SHOWWINDOW).is_ok()
    }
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
    let inside = |title: &str| {
        window_rect(title).is_some_and(|(x, y, w, h)| {
            cursor.x >= x && cursor.x < x + w && cursor.y >= y && cursor.y < y + h
        })
    };
    !inside(panel_title) && !inside(overlay_title)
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
    use std::sync::Mutex;
    static CHROME_DONE: Mutex<Option<HashSet<isize>>> = Mutex::new(None);
    // (left, top, right, bottom)：非客户区在窗口矩形内占用的物理像素
    type FrameInsetsMap = HashMap<isize, (i32, i32, i32, i32)>;
    static FRAME_COMP: Mutex<Option<FrameInsetsMap>> = Mutex::new(None);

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

unsafe extern "system" fn nonactivating_proc(
    hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, is_panel: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_MOUSEACTIVATE, MA_NOACTIVATE,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_ACTIVATE, WM_SHOWWINDOW,
        WM_NCHITTEST, HTTRANSPARENT};
    // 任务栏嵌入模式下，未开启“歌词区触发控制面板”时让非封面区域返回 HTTRANSPARENT，
    // 使右键/左键原生穿透至 Windows 11 任务栏（可直接弹出“任务管理器 / 任务栏设置”菜单）。
    if is_panel == 0
        && message == WM_NCHITTEST
        && !crate::ui::FLOATING_MODE.load(std::sync::atomic::Ordering::Relaxed)
        && !crate::config::peek(|c| c.enable_control_panel && c.control_panel_trigger_lyrics)
    {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            let x = (l.0 & 0xffff) as i16 as i32;
            let h = (rect.bottom - rect.top).max(0);
            let cover_interactive = crate::config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover);
            let cover_hit_right = if cover_interactive { rect.left + h + 12 } else { rect.left };
            if x > cover_hit_right {
                return windows::Win32::Foundation::LRESULT(HTTRANSPARENT as isize);
            }
        }
    }
    let click = matches!(message, WM_MOUSEACTIVATE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
    if click { crate::panel_trace::input(); }
    let traced = matches!(message, WM_MOUSEACTIVATE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_ACTIVATE | WM_SHOWWINDOW);
    if traced { crate::panel_trace::mark(format_args!("native hwnd={:?} message=0x{message:04x} begin", hwnd.0)); }
    let started = std::time::Instant::now();
    let result = if message == WM_PANEL_FRAME && is_panel != 0 {
        unsafe { DefSubclassProc(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_PAINT, WPARAM(0), LPARAM(0)) }
    } else if is_panel != 0 && message == windows::Win32::UI::WindowsAndMessaging::WM_PAINT && starve_panel_vsync() {
        // Regression injection: generated WM_PAINT can be delayed while the UI
        // thread still handles input/timers. Only our queued signal may draw.
        let _ = unsafe { windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None) };
        windows::Win32::Foundation::LRESULT(0)
    } else if message == WM_MOUSEACTIVATE {
        windows::Win32::Foundation::LRESULT(MA_NOACTIVATE as isize)
    } else {
        if message == WM_NCDESTROY { let _ = unsafe { RemoveWindowSubclass(hwnd, Some(nonactivating_proc), id) }; }
        // Client-area double clicks must toggle again just like a second press.
        // GPUI currently handles only WM_LBUTTONDOWN for its MouseDown callback.
        unsafe { DefSubclassProc(hwnd, if message == WM_LBUTTONDBLCLK { WM_LBUTTONDOWN } else { message }, w, l) }
    };
    if traced || started.elapsed().as_millis() >= 100 {
        crate::panel_trace::mark(format_args!("native message=0x{message:04x} end elapsed_ms={:.3}", started.elapsed().as_secs_f64() * 1000.0));
    }
    result
}

fn starve_panel_vsync() -> bool {
    static STARVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STARVE.get_or_init(|| std::env::args().any(|a| a == "--starve-panel-vsync"))
}

fn place_window(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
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
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Whether the real taskbar is on screen and exposed. Notification quiet state
/// does not reliably identify borderless games (and can hide ordinary desktops).
pub fn taskbar_is_visible() -> bool {
    let Ok(bar) = (unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }) else {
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

/// 选中前景窗口所在显示器的任务栏：先比与显示器的交集面积，再比中心距离，
/// 完全同分时优先主任务栏。算法与原版 `FindTaskbar`（641-687）一致。
pub fn taskbar_rect_ex() -> Option<TaskbarRectInfo> {
    let bars = enumerate_taskbars();
    if bars.is_empty() {
        return None;
    }
    let (_target_monitor, target_rect) = foreground_monitor();
    let mut best: Option<(HWND, bool, i64, i128, RECT)> = None;
    for (hwnd, is_primary) in bars {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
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
                        && (distance < best_distance || (distance == best_distance && is_primary && !best_primary)))
            }
        };
        if better {
            best = Some((hwnd, is_primary, area, distance, rect));
        }
    }
    let (hwnd, is_primary, _, _, rect) = best?;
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

/// 原版 `TaskbarFreeSpaceLayout` 的 8 单位安全间隙（这里按物理像素计）。
const OCCUPANCY_SAFETY_GAP: i32 = 8;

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
    if needed <= 0 || total <= 0 || needed > total {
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

    let mut best: Option<(i32, i32)> = None; // (start, distance)
    let mut gap_start = 0;
    for &(start, end) in &blocked {
        consider_gap(gap_start, start, needed, total, anchor, &mut best);
        gap_start = end;
    }
    consider_gap(gap_start, total, needed, total, anchor, &mut best);

    best.map(|(start, _)| (start, start + needed))
}

fn consider_gap(
    gap_start: i32,
    gap_end: i32,
    needed: i32,
    total: i32,
    anchor: i32,
    best: &mut Option<(i32, i32)>,
) {
    if gap_end.saturating_sub(gap_start) < needed {
        return;
    }
    let candidate = anchor.clamp(gap_start, gap_end - needed);
    // 与原版 CompareDistance 一致：anchor<0 取最靠前，anchor>total 取最靠后，
    // 其余取离 anchor 最近的段；同距离时取起点更小的（稳定）。
    let distance = if anchor < 0 {
        candidate
    } else if anchor > total {
        -candidate
    } else {
        (candidate - anchor).abs()
    };
    let better = match *best {
        None => true,
        Some((best_start, best_distance)) => {
            distance < best_distance || (distance == best_distance && candidate < best_start)
        }
    };
    if better {
        *best = Some((candidate, distance));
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
    let insert_after = match topmost_mode(fullscreen, desktop_layer) {
        TopmostMode::Topmost => HWND_TOPMOST,
        TopmostMode::Fullscreen => HWND_NOTOPMOST,
        TopmostMode::Desktop => HWND_BOTTOM,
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

#[cfg(test)]
mod overlay_strategy_tests {
    use super::*;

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
        if let Ok(bar) = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) } {
            let _ = unsafe { EnumChildWindows(Some(bar), Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize)) };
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
