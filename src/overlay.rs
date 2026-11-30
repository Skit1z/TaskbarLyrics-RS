//! 覆盖窗口定位与样式（Win32）：
//! 任务栏矩形由「屏幕尺寸 - 工作区」推算（不依赖 FindWindow），自己的窗口用
//! EnumWindows 按 PID+标题过滤找到。歌词窗口覆盖任务栏左侧、置顶、可交互但不抢焦点；
//! 全程物理像素，不受 DPI 缩放影响（手册 6.1 模式）。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, ScreenToClient, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, EnumChildWindows, FindWindowW, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow,
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, GA_ROOTOWNER, GW_HWNDPREV,
    PostMessageW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE,
    HWND_TOPMOST, SM_CYSCREEN, SM_CXSCREEN, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SWP_NOACTIVATE, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOWNOACTIVATE, WS_BORDER, WS_CAPTION, WS_CHILD, WS_DLGFRAME, WS_EX_NOACTIVATE,
    WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME, WM_CONTEXTMENU, GA_PARENT,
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
pub fn show_taskbar_context_menu() {
    if crate::ui::FLOATING_MODE.load(std::sync::atomic::Ordering::SeqCst) { return; }
    let Ok(bar) = (unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }) else { return };
    let mut cursor = POINT::default();
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor) }.is_err() { return; }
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
    static FRAME_COMP: Mutex<Option<HashMap<isize, (i32, i32, i32, i32)>>> = Mutex::new(None);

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
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_ACTIVATE, WM_SHOWWINDOW};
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
        if message == WM_NCDESTROY { unsafe { RemoveWindowSubclass(hwnd, Some(nonactivating_proc), id) }; }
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
