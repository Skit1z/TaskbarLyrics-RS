//! 覆盖窗口定位与样式（Win32）：
//! 任务栏矩形由「屏幕尺寸 - 工作区」推算（不依赖 FindWindow），自己的窗口用
//! EnumWindows 按 PID+标题过滤找到。歌词窗口覆盖任务栏左侧、置顶、可交互但不抢焦点；
//! 全程物理像素，不受 DPI 缩放影响（手册 6.1 模式）。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

mod avoidance;
use avoidance::{effective_occupied_intervals, first_free_interval_fitting, start_uia_worker, taskbar_avoidance_active, MIN_TASKBAR_DISPLAY_LEN};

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

/// 窗口显隐意图：显示时不激活窗口，隐藏时直接隐藏。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Visibility {
    Visible,
    Hidden,
}

/// `place_lyrics` 的放置输入：浮动顶层窗口或嵌入任务栏，以及嵌入失败时是否回退为任务栏贴边窗口。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PlacementInputs {
    pub floating: bool,
    pub taskbar_fallback: bool,
}

/// 显示/隐藏标题为 `title` 的窗口（托盘"显示/隐藏歌词"）。
pub fn set_visible(title: &str, visible: Visibility) {
    let Some(hwnd) = find_own_window(title) else { return };
    // SAFETY: hwnd comes from the cached find_own_window result and is passed by value; ShowWindow reads only Win32 window state and never dereferences Rust memory.
    unsafe {
        let _ = ShowWindow(hwnd, if visible == Visibility::Visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// 显示弹出窗口并重申 `HWND_TOPMOST` Z 序（避免点击任务栏后控制面板被压在后面）。
pub fn show_topmost(title: &str) {
    let Some(hwnd) = valid_own_window(title) else { return };
    // SAFETY: hwnd is a validated own-window handle and every other argument is an integer; SetWindowPos touches only Win32 window state and cannot invalidate Rust memory.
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
        // SAFETY: hwnd is a cached own-process window handle; the calls pass it by value plus a static NUL-terminated UTF-16 literal, so no Rust-owned memory is exposed to Win32.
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
    // SAFETY: center is a POINT passed by value and MonitorFromPoint only queries Win32 display state, so no pointer, alignment or lifetime invariant applies to this call.
    let monitor = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor).map(|info| info.rcWork).unwrap_or_else(|| RECT {
        left: 0,
        top: 0,
        // SAFETY: GetSystemMetrics takes an integer index by value and returns a cached system metric; it reads no caller memory and cannot violate any Rust aliasing rule.
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1),
        // SAFETY: GetSystemMetrics for the vertical metric likewise only reads a system parameter by index; no caller pointer is involved, so the call has no memory-safety precondition.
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
    // SAFETY: position is a default-initialized stack POINT that stays alive and writable across the call, and GetCursorPos writes exactly one POINT through the pointer it receives.
    if unsafe { GetCursorPos(&mut position) }.is_err() { return false; }
    // SAFETY: WindowFromPoint accepts the POINT by value and returns a window handle; it dereferences no caller memory, and a null result is checked immediately afterwards.
    let hit = unsafe { WindowFromPoint(position) };
    !hit.0.is_null() && titles.iter().any(|title| valid_own_window(title) == Some(hit))
}

pub fn overlay_is_visible() -> bool {
    // SAFETY: hwnd was produced by diagnostic_window from a successful FindWindowW, and IsWindowVisible only queries Win32 window state through the handle value.
    diagnostic_window().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd) }.as_bool())
}

fn diagnostic_window() -> Option<HWND> {
    let title = windows::core::HSTRING::from(crate::OVERLAY_TITLE);
    // SAFETY: title is a local HSTRING whose NUL-terminated UTF-16 buffer is owned and kept alive for the synchronous FindWindowW call, which only reads it as PCWSTR.
    unsafe { FindWindowW(None, &title) }.ok().or_else(|| {
        for (bar, _) in enumerate_taskbars() {
            // SAFETY: bar is an enumerated taskbar handle and title is the same live HSTRING; both are read-only for this synchronous FindWindowExW lookup and cannot dangle.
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
    // SAFETY: GetWindowLongPtrW takes the validated window handle and a style index by value and returns a style word without reading or writing any Rust-owned memory.
    diagnostic_window().is_some_and(|hwnd| unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0)
}

/// 仅重申置顶 z 序（不动几何）：点击任务栏等把我们压下去时 40ms 内自愈。
/// hwnd 缓存会失效（gpui 可能重建窗口）——SetWindowPos 失败即清缓存重枚举一次。
pub fn ensure_topmost(title: &str) {
    let Some(hwnd) = find_own_window(title) else { return };
    // A child follows Explorer. Reasserting an unchanged topmost position on
    // every poll forces DWM work and can flash during Alt+Tab transitions.
    // SAFETY: the handle was validated by find_own_window, and GetWindowLongPtrW only reads a Win32 style word from it, so no Rust reference or allocation is touched.
    if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0
        // SAFETY: GetWindowLongPtrW reads the extended style word straight from Win32 window state; the cached hwnd is a plain value and no Rust pointer is formed.
        || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0
    { return; }
    // SAFETY: hwnd is a cached own-process window handle and every other argument is an integer; a dead handle only makes SetWindowPos fail, which the caller checks below.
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
        // SAFETY: IsWindow validates the handle value only and never dereferences it, so a stale handle from the cache simply yields FALSE and is handled by the caller.
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            invalidate_cache(title);
            return;
        }
        // SAFETY: the re-enumerated hwnd was just checked with IsWindow, and SetWindowPos receives only that handle value and integer flags, so no Rust memory is involved.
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
    // SAFETY: GetSystemMetrics is a pure parameter query taking an integer index; it reads no caller memory and therefore cannot break Rust aliasing or lifetime guarantees.
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    // SAFETY: the vertical screen metric is fetched the same way: the index is passed by value and the call touches no Rust-owned pointer or reference.
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if screen_w <= 0 || screen_h <= 0 {
        return None;
    }

    let mut area = RECT::default();
    // SAFETY: area is a stack-local RECT whose address is passed as the SPI_GETWORKAREA output buffer; Windows writes exactly one RECT and the binding outlives the call.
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

/// 把 `title` 窗口放到任意物理矩形，保留显隐状态；打开由调用方显式控制。
pub fn apply_window_rect(title: &str, x: i32, y: i32, w: i32, h: i32) -> bool {
    let Some(hwnd) = valid_own_window(title) else { return false };
    place_window(hwnd, x, y, w, h, WindowShow::Hide);
    true
}

pub(crate) fn position_floating_companion(title: &str, bounds: (i32, i32, i32, i32)) -> Option<HWND> {
    let hwnd = valid_own_window(title)?;
    let (left, top, right, bottom) = prepare_window(hwnd);
    let (x, y, width, height) = bounds;
    // SAFETY: hwnd comes from valid_own_window and the geometry arguments are integers, so SetWindowPos only updates Win32 window state and reports failure through its result.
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
    // SAFETY: BeginDeferWindowPos takes only the window count and allocates a Win32-internal batch handle; it reads no caller memory, and the result is matched before use.
    let mut batch = match unsafe { BeginDeferWindowPos(windows.clone().count() as i32) } {
        Ok(batch) => batch,
        Err(_) => return false,
    };
    for hwnd in windows {
        let mut rect = RECT::default();
        // SAFETY: rect is a default-initialized stack RECT that stays alive for the call, and GetWindowRect writes exactly one RECT through the out pointer it is given.
        let result = unsafe { GetWindowRect(hwnd, &mut rect) };
        let (x, y) = if result.is_ok() {
            (rect.left.saturating_add(dx), rect.top.saturating_add(dy))
        } else {
            (0, 0)
        };
        // A vanished companion still has to be submitted to close the batch on error.
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_NOOWNERZORDER
            | if result.is_err() { SWP_NOMOVE } else { Default::default() };
        // SAFETY: batch is the open handle returned by BeginDeferWindowPos above and remains valid until EndDeferWindowPos, while all other arguments are copied values.
        let Ok(next) = (unsafe { DeferWindowPos(batch, hwnd, None, x, y, 0, 0, flags) }) else {
            return false;
        };
        batch = next;
    }
    // SAFETY: batch is the still-open batch handle produced by BeginDeferWindowPos and is consumed exactly once here, after which the handle is no longer used.
    unsafe { EndDeferWindowPos(batch) }.is_ok()
}

/// The floating controls must inherit the lyrics window's native topmost band,
/// then sit immediately above the visible lyrics without activating either HWND.
pub(crate) fn order_floating_controls(controls: HWND, lyrics: HWND) -> bool {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: this block passes only validated window handles and integer flags to Win32, so no Rust pointer is created, stored or dereferenced inside it.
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


pub(crate) fn apply_native_icon(title: &str) {
    if let Some(hwnd) = own_window(title) { crate::icons::apply_native_icon(hwnd); }
}

pub(crate) fn own_window(title: &str) -> Option<HWND> { valid_own_window(title) }

// Our own queued frame signal. Posting this (rather than synchronously drawing)
// avoids nesting GPUI draws while a mouse callback is borrowing app state.
const WM_PANEL_FRAME: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x4c2;
pub(crate) fn request_panel_frame() {
    if let Some(hwnd) = own_window(crate::PANEL_TITLE).or_else(|| own_window("TaskbarLyrics 控制面板预览")) {
        // SAFETY: PostMessageW copies the handle and integer message parameters into the target thread queue; no Rust memory is referenced and a stale handle only returns an error.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_PANEL_FRAME, WPARAM(0), LPARAM(0)) };
    }
}

pub(crate) fn request_overlay_frame(title: &str) {
    if let Some(hwnd) = own_window(title) {
        // SAFETY: the same PostMessageW contract applies: hwnd is an own-window handle and the message parameters are plain integers copied into the window queue.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_PANEL_FRAME, WPARAM(0), LPARAM(0)) };
    }
}

/// 进程完整性 RID（0x3000=Medium、0x4000=High）。跨完整性嵌入（高完整性子窗口进入中完整性
/// Explorer 任务栏）时 SetParent 与显隐均成功，但 DWM 不合成该子窗口表面，画面全空。
fn integrity_rid_of_token(token: windows::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows::Win32::Security::{GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL};
    let mut size = 0u32;
    // SAFETY: size queries write only to the stack-local out parameter; the null buffer with zero length is the documented size-probe form.
    unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut size) }.ok()?;
    let mut buf = vec![0u8; size as usize];
    // SAFETY: buf is sized from the probe above and outlives the synchronous call writing into it.
    unsafe { GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), size, &mut size) }.ok()?;
    // SAFETY: GetTokenInformation returned a valid TOKEN_MANDATORY_LABEL in buf whose Sid points inside buf and stays valid while buf lives.
    let label = unsafe { &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    // SAFETY: label.Sid was set by the API call above to a SID inside buf; reading its first sub-authority while buf lives is in bounds.
    Some(unsafe { (*label.Label.Sid.0.cast::<windows::Win32::Security::SID>()).SubAuthority[0] })
}

fn process_integrity_rid(pid: u32) -> Option<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: OpenProcess/query calls take handles and integers by value; the returned handles are closed below on every path that opened them.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut token = windows::Win32::Foundation::HANDLE::default();
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_ok();
    let rid = if opened { integrity_rid_of_token(token) } else { None };
    if opened {
        // SAFETY: token was successfully opened above and is closed exactly once here.
        let _ = unsafe { CloseHandle(token) };
    }
    // SAFETY: process was successfully opened above and is closed exactly once here.
    let _ = unsafe { CloseHandle(process) };
    rid
}

fn own_integrity_rid() -> Option<u32> {
    static OWN: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *OWN.get_or_init(|| process_integrity_rid(std::process::id()))
}

/// 本进程与目标任务栏宿主的完整性是否不一致（任一探测失败时不拦截嵌入）。
fn integrity_mismatch(bar: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: pid is a stack-local u32 that outlives the synchronous query writing into it.
    unsafe { GetWindowThreadProcessId(bar, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    match (own_integrity_rid(), process_integrity_rid(pid)) {
        (Some(own), Some(bar_rid)) => own != bar_rid,
        _ => false,
    }
}

/// Embed the real HWND in Explorer; floating mode uses a fresh top-level window.
/// Returns `NeedsRecreation` when leaving an established cross-process embedding
/// (to floating mode or to a different taskbar HWND), because Windows permanently
/// invalidates the HWND's DWM composition surface on reparent out of Explorer.
pub fn place_lyrics(
    title: &str, x: i32, y: i32, w: i32, h: i32, inputs: PlacementInputs,
) -> PlaceResult {
    let PlacementInputs { floating, taskbar_fallback } = inputs;
    let Some(hwnd) = valid_own_window(title) else { return PlaceResult::Failed };
    let target_info = if floating { None } else { taskbar_target_info().or_else(taskbar_rect_ex) };
    let target_bar = if floating {
        None
    } else {
        target_info
            .map(|info| HWND(info.hwnd as *mut core::ffi::c_void))
            // SAFETY: bar is a non-null HWND copied out of taskbar info, and IsWindow only inspects the handle value, so a destroyed window just reports FALSE.
            .filter(|bar| !bar.0.is_null() && unsafe { IsWindow(Some(*bar)) }.as_bool())
            // SAFETY: the class name is a static NUL-terminated UTF-16 literal with program lifetime, so the PCWSTR handed to FindWindowW can never dangle.
            .or_else(|| unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok())
    };
    if !floating && target_bar.is_none() {
        // 高频调用点：用节流事件记录，避免 shell 重建期间无声失败无从排查。
        crate::log_event!(
            "place-no-taskbar",
            std::time::Duration::from_secs(60),
            "未找到可嵌入的任务栏窗口（Shell_TrayWnd 不存在或无效），歌词暂停放置"
        );
        return PlaceResult::Failed;
    }

    // SAFETY: GetWindowLongPtrW reads the style word for the validated hwnd; the call borrows no Rust memory and simply returns zero for an invalid handle.
    let style_before = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    let is_child = style_before & WS_CHILD.0 as isize != 0;
    // SAFETY: GetAncestor accepts the window handle and flag by value and returns a plain handle; it dereferences no caller memory and a null result is handled below.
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
    // SAFETY: SetPropW stores the HANDLE value as opaque per-window data and never dereferences it; gpui only calls GetPropW and tests the result for null to detect opt-in frame pacing, so this aligned non-null sentinel is a marker, never a live allocation.
    let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetPropW(
            hwnd,
            windows::core::w!("GPUI.BackgroundFramePacing"),
            Some(windows::Win32::Foundation::HANDLE(std::ptr::dangling_mut())),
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
                // SAFETY: rect is a default-initialized stack RECT alive for the synchronous query, and GetWindowRect writes exactly one RECT before the ok()? check.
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

    // 跨完整性嵌入时 DWM 不合成子窗口表面（画面全空），与本进程同完整性的宿主才可嵌入；
    // 不一致时走贴边兜底窗口显示。定位失败原因只记录一次。
    if !floating {
        if let Some(bar) = target_bar {
            if integrity_mismatch(bar) {
                static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !LOGGED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    crate::log_warn!("本程序与 Explorer 完整性级别不一致，任务栏歌词改用贴边窗口显示");
                }
                return if place_top_level_lyrics(hwnd, point, final_w, final_h, comp) {
                    PlaceResult::TaskbarFallback
                } else {
                    PlaceResult::Failed
                };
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

    // SAFETY: every call in this block takes validated window handles and integers by value; the only out pointers are the stack locals point and bar_client, both alive across their calls.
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
                    |error| {
                        let code = error.code().0 as u32;
                        if code == 0x80070005 {
                            format!("SetParent error 0x{code:08X}（任务栏权限高于本程序：请以管理员身份运行，或重启 Explorer）")
                        } else {
                            format!("SetParent error 0x{code:08X}")
                        }
                    },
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
    // SAFETY: the block passes an existing overlay HWND and integer style bits to Win32 only; no Rust references escape and failures surface as a false return value.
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
    // SAFETY: hwnd is a cached own-window handle and all calls take it by value or with integer flags, so nothing here points at Rust memory that could be invalidated.
    unsafe {
        if GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_CHILD.0 as isize == 0 {
            if IsWindowVisible(hwnd).as_bool() {
                ensure_topmost(crate::OVERLAY_TITLE);
                // 贴边兜底的顶层窗口与任务栏同属 TOPMOST band，Explorer 可能把任务栏重新
                // 抬到我们之上、把歌词整个盖住（SetParent 被拒后的降级形态正是如此）。
                // 仅在确实被任务栏压住时抬回 band 顶部：平时零开销，不引发
                // ensure_topmost 注释里要避免的无谓 DWM 重算。
                if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0
                    && taskbar_above_window(hwnd)
                {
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
    // SAFETY: both handles are values supplied by the caller, GetWindowThreadProcessId writes into the local parent_pid that outlives the call, and the RECTs are stack locals.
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
            if pid == parent_pid && IsWindowVisible(curr).as_bool()
                && window_class(curr) == "Windows.UI.Composition.DesktopWindowContentBridge" {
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
        // SAFETY: key is a stack-local HKEY slot whose address is the phkResult output; the registry API writes one handle value there and the result is checked immediately.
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
        // SAFETY: buf is a fixed 32-element u16 stack array and size carries its byte capacity, so RegQueryValueExW writes at most 64 bytes and returns the real length.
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
        // SAFETY: key was successfully opened by RegOpenKeyExW just above and has not been closed on this path, so this is the single matching RegCloseKey call.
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
    if crate::playback_state::FLOATING_MODE.load(std::sync::atomic::Ordering::SeqCst) { return; }
    let mut cursor = POINT::default();
    // SAFETY: cursor is a default-initialized stack POINT kept alive and writable across the call, and GetCursorPos fills exactly that one POINT.
    if unsafe { GetCursorPos(&mut cursor) }.is_err() { return; }
    // 找到光标所在任务栏（兼容主屏 Shell_TrayWnd 与副屏 Shell_SecondaryTrayWnd）
    // SAFETY: the class name is a static wide string literal with program lifetime, so the PCWSTR passed to FindWindowW remains valid for the whole call.
    let mut bar = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok();
    if let Some(primary) = bar {
        let mut rect = RECT::default();
        // SAFETY: primary was returned by FindWindowW and rect is a stack-local RECT alive across the call, which writes exactly one RECT into it.
        if unsafe { GetWindowRect(primary, &mut rect) }.is_ok()
            && !(cursor.x >= rect.left && cursor.x < rect.right && cursor.y >= rect.top && cursor.y < rect.bottom)
        {
            let mut sec = HWND::default();
            // SAFETY: the class name is a static wide literal and sec is either HWND::default or a handle returned by the previous iteration, all passed by value.
            while let Ok(next) = unsafe {
                FindWindowExW(None, Some(sec), windows::core::w!("Shell_SecondaryTrayWnd"), None)
            } {
                if next.0.is_null() { break; }
                let mut r = RECT::default();
                // SAFETY: next is a live handle just returned by FindWindowExW and r is a stack-local RECT that stays alive for this synchronous query.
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
    // SAFETY: bar is a validated taskbar handle and the class name is a static NUL-terminated UTF-16 literal, so no pointer can dangle during this lookup.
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
            // SAFETY: client is a stack-local POINT copied from cursor and remains alive for the call, and ScreenToClient reads and writes exactly that one POINT.
            if unsafe { ScreenToClient(bridge, &mut client) }.as_bool() {
                let lparam = ((client.x as u32 & 0xffff) | ((client.y as u32 & 0xffff) << 16)) as isize;
                // SAFETY: the client coordinates are packed into an integer lparam and bridge was validated above, so PostMessageW only copies plain values into Explorer's queue.
                let _ = unsafe { PostMessageW(Some(bridge), WM_RBUTTONDOWN, WPARAM(0x0002), LPARAM(lparam)) };
                // SAFETY: the button-up message reuses the same validated bridge handle and packed integer lparam, so PostMessageW again copies values only.
                let _ = unsafe { PostMessageW(Some(bridge), WM_RBUTTONUP, WPARAM(0), LPARAM(lparam)) };
                return;
            }
        }
    }

    // Windows 10 回退：直接给 Shell_TrayWnd 发送 WM_CONTEXTMENU
    let coordinates = ((cursor.x as u32 & 0xffff) | ((cursor.y as u32 & 0xffff) << 16)) as isize;
    // SAFETY: bar is a validated taskbar handle and both message parameters are integers packed from cursor, so this call cannot touch any Rust memory.
    let _ = unsafe { PostMessageW(Some(bar), WM_CONTEXTMENU, WPARAM(bar.0 as usize), LPARAM(coordinates)) };
}

/// 读 `title` 窗口的当前物理矩形 (x, y, w, h)（浮窗拖动落盘用）。
pub fn window_rect(title: &str) -> Option<(i32, i32, i32, i32)> {
    let hwnd = find_own_window(title)?;
    let mut rect = RECT::default();
    // SAFETY: rect is a default-initialized local RECT that outlives the call; GetWindowRect writes exactly that struct and any error is mapped to None.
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
    // SAFETY: GetAsyncKeyState takes a virtual-key code by value and returns a status word; it reads no caller memory and has no pointer precondition.
    let down = unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } < 0;
    if down {
        LAST_LBUTTON.store(true, Ordering::SeqCst);
    }
}

pub fn outside_click(panel_title: &str, overlay_title: &str) -> bool {
    // SAFETY: the same holds for this second GetAsyncKeyState call: only an integer key code is passed and no caller memory is accessed.
    let down = unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } < 0;
    let previous = LAST_LBUTTON.swap(down, Ordering::SeqCst);
    if !down || previous {
        return false;
    }
    let mut cursor = POINT::default();
    // SAFETY: cursor is a stack-local POINT that is initialized and stays writable across the synchronous call, which fills exactly one POINT.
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

    // SAFETY: hwnd is an own window validated by the caller; GetWindowTextW writes into the fixed 128-element u16 buffer and the four RECT or POINT outputs are stack locals alive for their calls.
    unsafe {
        let key = hwnd.0 as isize;
        {
            let mut done = CHROME_DONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get_or_insert_with(HashMap::new)
                    .insert(key, comp);
            }
        }

        let comp = FRAME_COMP
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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
    let first = HWND(std::ptr::dangling_mut());
    let second = HWND(2_usize as *mut _);
    assert!(accept_native_lyric_paint(first, now));
    assert!(!accept_native_lyric_paint(first, now + Duration::from_millis(5)));
    assert!(accept_native_lyric_paint(second, now + Duration::from_millis(5)));
    assert!(accept_native_lyric_paint(first, now + Duration::from_millis(16)));
}

static MOVE_CURSOR_HOVER: AtomicBool = AtomicBool::new(false);

/// 移动光标悬停状态：悬停时显示移动光标，未悬停时不干预。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Hover {
    Hovered,
    Unhovered,
}

pub(crate) fn set_move_cursor_hover(hover: Hover) {
    MOVE_CURSOR_HOVER.store(hover == Hover::Hovered, Ordering::Relaxed);
}

// SAFETY: SetWindowSubclass installs this proc only on our own window, and Windows invokes it on the owning UI thread with the original message parameters, so every handle and packed value is valid for the duration of the callback.
unsafe extern "system" fn nonactivating_proc(
    hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, is_panel: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadCursorW, SetCursor, IDC_SIZEALL, MA_NOACTIVATE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_MOUSEACTIVATE, WM_NCDESTROY, WM_SETCURSOR,
    };
    let started = std::time::Instant::now();
    if message == WM_PANEL_FRAME {
        // SAFETY: hwnd is the window currently dispatching to this subclass proc, and DefSubclassProc forwards a synthesised WM_PAINT to the previous proc in the chain with valid parameters.
        unsafe { DefSubclassProc(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_PAINT, WPARAM(0), LPARAM(0)) }
    } else if message == WM_SETCURSOR && MOVE_CURSOR_HOVER.load(Ordering::Relaxed) {
        // SAFETY: IDC_SIZEALL is a predefined system cursor constant, so LoadCursorW with a null module handle returns a shared cursor resource rather than a newly allocated one.
        if let Ok(cursor) = unsafe { LoadCursorW(None, IDC_SIZEALL) } {
            // SAFETY: cursor is the live shared system cursor returned by LoadCursorW just above, and SetCursor only stores that handle for the calling thread without taking ownership.
            unsafe { SetCursor(Some(cursor)) };
            return windows::Win32::Foundation::LRESULT(1);
        }
        // SAFETY: the call forwards this proc's own untouched inputs to the previous subclass procedure, so hwnd and the packed w and l values are exactly those Windows supplied.
        unsafe { DefSubclassProc(hwnd, message, w, l) }
    } else if message == windows::Win32::UI::WindowsAndMessaging::WM_PAINT
        && is_panel == 0 && !accept_native_lyric_paint(hwnd, started)
    {
        // Consume the invalid region so Windows does not immediately issue the
        // same WM_PAINT. GPUI will invalidate again on the next sync signal.
        // SAFETY: ValidateRect receives a live hwnd from the current WM_PAINT dispatch and a null rectangle, which asks the system to clear the whole invalid region.
        let _ = unsafe { windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None) };
        windows::Win32::Foundation::LRESULT(0)
    } else if message == WM_MOUSEACTIVATE {
        windows::Win32::Foundation::LRESULT(MA_NOACTIVATE as isize)
    } else {
        if message == WM_NCDESTROY {
            MOVE_CURSOR_HOVER.store(false, Ordering::Relaxed);
            // SAFETY: the property key is a static wide string literal and hwnd is the window being destroyed, so RemovePropW frees the value stored earlier without touching Rust memory.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::RemovePropW(
                    hwnd, windows::core::w!("GPUI.BackgroundFramePacing"),
                )
            };
            LAST_NATIVE_LYRIC_PAINT.with_borrow_mut(|last| last.remove(&(hwnd.0 as isize)));
            // SAFETY: id is the same subclass id used at install time, so RemoveWindowSubclass removes exactly the reference this proc added and no further callbacks occur.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(nonactivating_proc), id) };
        }
        // Client-area double clicks must toggle again just like a second press.
        // GPUI currently handles only WM_LBUTTONDOWN for its MouseDown callback.
        // SAFETY: the message and its packed parameters are forwarded verbatim to the previous subclass procedure, so they satisfy the same validity contract Windows already guaranteed.
        unsafe { DefSubclassProc(hwnd, if message == WM_LBUTTONDBLCLK { WM_LBUTTONDOWN } else { message }, w, l) }
    }
}

/// 封面命中测试的输入：封面层是否可交互，以及封面靠左还是靠右。
#[cfg(test)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct CoverHitInputs {
    cover_interactive: bool,
    cover_right: bool,
}

#[cfg(test)]
fn is_cover_hit_x(
    x: i32,
    left: i32,
    right: i32,
    inputs: CoverHitInputs,
    cover_band: i32,
) -> bool {
    let CoverHitInputs { cover_interactive, cover_right } = inputs;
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

/// 窗口放置时是否随定位一起显示。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum WindowShow {
    Show,
    Hide,
}

fn place_window(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, show: WindowShow) {
    let comp = prepare_window(hwnd);
    // SAFETY: parent and hwnd are handles validated by the caller, position is a stack-local POINT borrowed by ScreenToClient and then read as integers by SetWindowPos, and no reference outlives the block.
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
            SWP_NOACTIVATE | if show == WindowShow::Show { SWP_SHOWWINDOW } else { Default::default() },
        );
    }
}

/// Whether the real taskbar is on screen and exposed. Notification quiet state
/// does not reliably identify borderless games (and can hide ordinary desktops).
pub fn taskbar_is_visible() -> bool {
    let bar = taskbar_target_info()
        .map(|info| HWND(info.hwnd as *mut core::ffi::c_void))
        // SAFETY: *h is a non-null HWND value taken from cached taskbar info, and IsWindow only queries the handle, so a recycled handle simply reports invalid.
        .filter(|h| !h.0.is_null() && unsafe { IsWindow(Some(*h)) }.as_bool())
        // SAFETY: the class name is a static wide literal with program lifetime, so the PCWSTR given to FindWindowW is valid for the entire synchronous call.
        .or_else(|| unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }.ok());
    let Some(bar) = bar else {
        return false;
    };
    // SAFETY: bar is a validated taskbar handle and IsWindowVisible reads only Win32 window state from the handle value, with no pointer or lifetime precondition.
    if !unsafe { IsWindowVisible(bar) }.as_bool() { return false; }
    // SAFETY: MonitorFromWindow consumes the taskbar handle by value and returns an HMONITOR, dereferencing no Rust memory even when the handle has gone stale.
    let monitor = unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: info is a stack-local MONITORINFO with cbSize preset to its own size, so GetMonitorInfoW writes only within that struct, which stays alive for the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() { return false; }
    let mut bar_rect = RECT::default();
    // SAFETY: bar_rect is a default-initialized local RECT alive across the call, and GetWindowRect writes exactly one RECT before the error is short-circuited.
    if unsafe { GetWindowRect(bar, &mut bar_rect) }.is_err()
        || !taskbar_on_screen(bar_rect, info.rcMonitor)
    { return false; }

    // SAFETY: GetForegroundWindow takes no arguments and returns a nullable handle value, so it cannot violate any Rust aliasing, alignment or lifetime requirement.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() || foreground == bar { return true; }
    let mut fg_pid = 0u32;
    // SAFETY: fg_pid is a stack-local u32 that outlives the call and receives exactly one process id through the optional out pointer.
    unsafe { GetWindowThreadProcessId(foreground, Some(&mut fg_pid)) };
    if fg_pid == std::process::id() { return true; }
    // SAFETY: GetAncestor takes the foreground handle and a flag by value and returns a plain handle; it dereferences no caller memory and null is handled just below.
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    let foreground = if owner.0.is_null() { foreground } else { owner };
    let mut class = [0u16; 128];
    // SAFETY: the API writes at most the 128 UTF-16 units of the stack-local class buffer, and the returned length bounds the slice formed from it.
    let len = unsafe { GetClassNameW(foreground, &mut class) } as usize;
    if is_shell_surface_class(&String::from_utf16_lossy(&class[..len])) {
        return true;
    }
    // 开始菜单/搜索/操作中心等 XAML 弹层的宿主窗口是全屏透明表面，
    // 会被下面的 covers_monitor 误判成全屏应用——按进程名豁免外壳层。
    if is_shell_flyout(foreground) {
        return true;
    }
    // SAFETY: the call compares the monitors of two handle values and dereferences no Rust memory, and an invalid handle just yields the nearest-monitor fallback.
    if unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST) } != monitor {
        return true;
    }
    let mut rect = RECT::default();
    // SAFETY: rect is a local RECT sized for one monitor rectangle and stays alive for the call, whose error is short-circuited before any use.
    if unsafe { GetWindowRect(foreground, &mut rect) }.is_err()
        || !covers_monitor(rect, info.rcMonitor)
    { return true; }

    // A taskbar explicitly raised over a fullscreen window (e.g. Start/menu or
    // auto-hide reveal) may display lyrics. Never raise lyrics over a hidden bar.
    let mut above = bar;
    for _ in 0..1024 {
        // SAFETY: GetWindow only walks the Z order using handle values; above is always a previous return value or the validated taskbar handle, so no Rust memory is read.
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
    // SAFETY: the module name is a static NUL-terminated wide literal and GetModuleHandleW just returns an opaque HMODULE for an already loaded module.
    if let Ok(module) = unsafe { GetModuleHandleW(windows::core::w!("user32.dll")) } {
        // SAFETY: module is the live user32 HMODULE obtained above and the symbol name is a static NUL-terminated byte literal, so the lookup reads only valid memory.
        if let Some(address) = unsafe { GetProcAddress(module, windows::core::s!("SetWindowCompositionAttribute")) } {
            // SAFETY: GetProcAddress returned the address of SetWindowCompositionAttribute, whose documented signature is exactly fn(HWND, *const Data) -> BOOL, and both function pointers have identical size and the system ABI.
            let function: unsafe extern "system" fn(HWND, *const Data) -> windows::core::BOOL = unsafe { std::mem::transmute(address) }; // ohmyrust:allow TRANSMUTE_USAGE reason="FARPROC from GetProcAddress has no typed form in windows-rs; this transmute to the documented signature is the only available conversion"
            let accent = Accent { state: 0, flags: 0, color: 0, animation: 0 };
            let data = Data { attribute: 19, data: &accent, size: std::mem::size_of::<Accent>() };
            // SAFETY: function is that resolved address and data is a repr(C) struct whose attribute, pointer and byte size match WINDOWCOMPOSITIONATTRIBDATA, with accent alive across the call.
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
    // SAFETY: pid is a stack-local u32 that stays alive and writable for the synchronous call, which writes exactly one process id through it.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess takes the access mask and process id by value and returns an owned handle; the let-else disposes of failure without any pointer.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    // SAFETY: buf is a 260-element u16 stack array whose capacity is passed in len, so the API writes at most that many UTF-16 units and updates len with the real length.
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    // SAFETY: handle was successfully opened by OpenProcess just above and no other code holds it, so this single CloseHandle release is the matching cleanup.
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
    /// 任务栏贴靠的边。
    pub edge: Edge,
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
    let width = i64::from((first.right.min(second.right) - first.left.max(second.left)).max(0));
    let height = i64::from((first.bottom.min(second.bottom) - first.top.max(second.top)).max(0));
    width * height
}

fn center_distance_squared(first: RECT, second: RECT) -> i128 {
    let dx = i128::from(first.left) + i128::from(first.right) - i128::from(second.left) - i128::from(second.right);
    let dy = i128::from(first.top) + i128::from(first.bottom) - i128::from(second.top) - i128::from(second.bottom);
    dx * dx + dy * dy
}

/// 同时枚举主/副任务栏（HWND 顺序即 Z 序，便于同分时的稳定 tie-break）。
fn enumerate_taskbars() -> Vec<(HWND, bool)> {
    let mut bars = Vec::new();
    // SAFETY: the class name is a static NUL-terminated UTF-16 literal with program lifetime, so the PCWSTR passed to FindWindowW cannot dangle.
    if let Ok(primary) = unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) } {
        if !primary.0.is_null() {
            bars.push((primary, true));
        }
    }
    let mut after: Option<HWND> = None;
    // 任务栏数量上限，避免 Explorer 异常时的死循环。
    for _ in 0..64 {
        // SAFETY: the class name is a static wide literal and after is either None or a handle returned by the previous iteration, so all inputs stay valid for the call.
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
    // SAFETY: GetForegroundWindow takes no arguments and returns a nullable handle value; the call cannot violate any Rust aliasing, alignment or lifetime guarantee.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return None;
    }
    // SAFETY: GetAncestor accepts the foreground handle and flag by value and returns a plain handle, dereferencing no caller memory; null is handled by the caller.
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    Some(if owner.0.is_null() { foreground } else { owner })
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: info is a stack-local MONITORINFO with cbSize set to size_of the struct, so GetMonitorInfoW writes only within it and the BOOL result gates its use.
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then_some(info)
}

/// 目标显示器：前景窗口所在显示器；无前景时退回主显示器。
fn foreground_monitor() -> (HMONITOR, RECT) {
    let monitor = match root_foreground() {
        // SAFETY: hwnd came from root_foreground which already rejected null, and MonitorFromWindow only reads that handle value to pick the nearest monitor.
        Some(hwnd) => unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) },
        // SAFETY: HWND::default() is a null handle value that this API explicitly accepts together with MONITOR_DEFAULTTOPRIMARY to select the primary monitor.
        None => unsafe { MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY) },
    };
    if let Some(info) = monitor_info(monitor) {
        return (monitor, info.rcMonitor);
    }
    let screen = RECT {
        left: 0,
        top: 0,
        // SAFETY: GetSystemMetrics only reads a cached system parameter by index and never touches caller memory, so the call has no memory-safety precondition.
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1),
        // SAFETY: the vertical screen metric is fetched the same way: an integer index is passed by value and no Rust pointer is involved.
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1),
    };
    (monitor, screen)
}

fn monitor_device_name(monitor: HMONITOR) -> Option<String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with a MONITORINFO and cbSize covers the full extended struct, so casting its address to *mut MONITORINFO lets the API write safely within it.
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
                // SAFETY: hwnd is a copied value from the enumerated taskbar list, and MonitorFromWindow performs no dereference of Rust memory for a stale handle.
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
        // SAFETY: rect is a fresh stack-local RECT for each loop iteration and stays writable for the call, while *hwnd is just a copied handle value.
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
    let (hwnd, _is_primary, rect) = match best {
        Some((hwnd, is_primary, _, _, rect)) => (hwnd, is_primary, rect),
        None => {
            let &(hwnd, is_primary) = allowed_bars
                .iter()
                .find(|&&(_, primary)| primary)
                .or_else(|| allowed_bars.first())?;
            let mut rect = RECT::default();
            // SAFETY: rect is default-initialized and alive across the call, and GetWindowRect writes exactly one RECT before failure returns None.
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                return None;
            }
            (hwnd, is_primary, rect)
        }
    };
    // SAFETY: hwnd was selected from taskbar info and MonitorFromWindow consumes it by value, so even a stale handle only produces a monitor result.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let monitor_rect = match monitor_info(monitor) {
        Some(info) => info.rcMonitor,
        None => target_rect,
    };
    Some(TaskbarRectInfo {
        hwnd: hwnd.0 as isize,
        rect,
        monitor_rect,
        edge: taskbar_edge_in(rect, monitor_rect),
    })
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

/// 目标任务栏代数：前景窗口跨屏、显示环境变化导致目标 HWND/显示器改变时递增。
/// UI 侧在 50ms tick 里比对它并重新定位，以跟随副任务栏。
pub fn taskbar_target_generation() -> u64 {
    TASKBAR_TARGET_GENERATION.load(Ordering::SeqCst)
}

/// 观察器缓存的目标任务栏信息（句柄/矩形/显示器/贴边）。首次轮询前为 None，
/// 调用方可退回 `taskbar_rect_ex()`。
pub fn taskbar_target_info() -> Option<TaskbarRectInfo> {
    *TASKBAR_TARGET_INFO.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
    // SAFETY: this block owns its window class and its hidden message window; every pointer is a static wide literal or the address of a WNDCLASSEXW or MSG local that outlives the calls, and the message loop exits before those locals drop.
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

// SAFETY: Windows only invokes this window proc on the observer thread with the actual message parameters, and it forwards them unchanged to DefWindowProcW, so each value is valid for the call.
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
    // SAFETY: hwnd is the window receiving this message and message, wparam and lparam are forwarded untouched from the window procedure, so they keep the contract Windows supplied.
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
pub fn cover_vertical_offset(content_height: f32, cover_size: f32, text_shift: f32) -> f32 {
    // `text_shift` 与歌词栈中心相对内容中心的位置一致（双行 +1.5*scale、
    // 单行 -1.0*scale），让封面中心对准文字块中心而非窗口几何中心。
    ((content_height - cover_size) / 2.0 + text_shift).max(0.0)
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

/// `topmost_mode` / `apply_topmost_policy` 的命名输入（两个独立状态位，避免位置传参传错）。
#[derive(Clone, Copy, Debug, Default)]
pub struct TopmostInputs {
    pub fullscreen: bool,
    pub desktop_layer: bool,
}

/// 纯函数：桌面层优先；其次全屏降级；否则置顶。
pub fn topmost_mode(inputs: TopmostInputs) -> TopmostMode {
    if inputs.desktop_layer {
        TopmostMode::Desktop
    } else if inputs.fullscreen {
        TopmostMode::Fullscreen
    } else {
        TopmostMode::Topmost
    }
}

/// 应用 SmartTopmost 策略到 `title` 窗口。与 `ensure_topmost()` 不同：
/// 全屏时退回 NOTOPMOST（让位于全屏应用），桌面层时压到窗口栈底；
/// 嵌入任务栏的子窗口跟随 Explorer，不修改其 Z 序。
pub fn apply_topmost_policy(title: &str, inputs: TopmostInputs) {
    let Some(hwnd) = valid_own_window(title) else { return };
    // SAFETY: GetWindowLongPtrW reads a style word through the validated handle value and never dereferences Rust memory, even if the window has just gone away.
    if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_CHILD.0 as isize != 0 {
        return;
    }
    // SAFETY: the extended style read is the same kind of handle-only query, so no Rust reference, allocation or lifetime is involved.
    let topmost = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
    let insert_after = match topmost_mode(inputs) {
        TopmostMode::Topmost if !topmost => HWND_TOPMOST,
        TopmostMode::Fullscreen if topmost => HWND_NOTOPMOST,
        TopmostMode::Desktop => HWND_BOTTOM,
        _ => return,
    };
    // SAFETY: insert_after is one of the predefined Z-order constants and hwnd is a validated own window, so SetWindowPos receives only a handle value and integers.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(insert_after),
            0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// `lyrics_visibility_decision` 的命名输入（三个独立状态位，避免位置传参传错）。
#[derive(Clone, Copy, Debug, Default)]
pub struct LyricsVisibilityInputs {
    pub taskbar_visible: bool,
    pub fullscreen_app: bool,
    pub shell_layer: bool,
}

/// 纯函数：可见性总判定。外壳弹层不是媒体全屏应用，不应因此隐藏歌词。
pub fn lyrics_visibility_decision(inputs: LyricsVisibilityInputs) -> bool {
    inputs.taskbar_visible && (!inputs.fullscreen_app || inputs.shell_layer)
}

fn window_class(hwnd: HWND) -> String {
    let mut class = [0u16; 128];
    // SAFETY: class is a 128-element u16 stack buffer sized for a class name, and the returned length is clamped before the slice is formed.
    let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    String::from_utf16_lossy(&class[..len.min(class.len())])
}

fn foreground_is_fullscreen_app(hwnd: HWND) -> bool {
    // SAFETY: both queries take the caller-supplied window handle by value and only read Win32 window state, so no Rust pointer is formed and a dead handle just answers FALSE.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: pid is a stack-local u32 kept alive across the synchronous call, which writes at most one process id into it while hwnd is passed by value.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return false;
    }
    if is_shell_surface_class(&window_class(hwnd)) || is_shell_flyout(hwnd) {
        return false;
    }
    // SAFETY: MonitorFromWindow takes the validated handle by value and returns a monitor handle, dereferencing no Rust memory on this path.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(info) = monitor_info(monitor) else { return false };
    let mut rect = RECT::default();
    // SAFETY: rect is a local RECT alive across the boolean expression and GetWindowRect writes exactly one struct into it, with is_ok gating later use.
    unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() && covers_monitor(rect, info.rcMonitor)
}

fn taskbar_above(hwnd: HWND) -> bool {
    for (bar, _) in enumerate_taskbars() {
        let mut above = bar;
        for _ in 0..1024 {
            // SAFETY: GetWindow walks the Z order by handle value only, and above is always a previous return value or the validated taskbar handle.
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

/// 是否有任务栏窗口排在 `hwnd` 上方（顶层 Z 序内向上找不到任务栏即未被遮挡）。
/// 用于贴边兜底顶层窗口的遮挡自愈：`taskbar_above` 判定的是相反方向。
fn taskbar_above_window(hwnd: HWND) -> bool {
    let bars = enumerate_taskbars();
    if bars.is_empty() {
        return false;
    }
    let mut above = hwnd;
    for _ in 0..1024 {
        // SAFETY: the same handle-only Z-order walk applies here, starting from hwnd and moving to previous windows without touching Rust memory.
        let Ok(next) = (unsafe { GetWindow(above, GW_HWNDPREV) }) else { break };
        if next.0.is_null() {
            break;
        }
        if bars.iter().any(|&(bar, _)| bar == next) {
            return true;
        }
        above = next;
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
    lyrics_visibility_decision(LyricsVisibilityInputs { taskbar_visible: true, fullscreen_app: fullscreen, shell_layer })
}

pub(crate) fn fullscreen_app_on_monitor_of(title: &str) -> bool {
    let Some(lyrics) = valid_own_window(title) else { return false; };
    root_foreground().is_some_and(|foreground| {
        // SAFETY: the block passes two validated window handles by value to MonitorFromWindow and compares the returned HMONITOR values, so no Rust memory is dereferenced.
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
        assert_eq!(cover_vertical_offset(48.0, 34.0, 0.0), 7.0);
        assert_eq!(cover_vertical_offset(58.0, 34.0, 0.0), 12.0);
        assert_eq!(cover_vertical_offset(87.0, 51.0, 0.0), 18.0);
        assert_eq!(cover_vertical_offset(40.0, 100.0, 0.0), 0.0);
        // 双行文字栈下移 1.5*scale 时封面同步下移；单行上移 1.0*scale。
        assert_eq!(cover_vertical_offset(48.0, 34.0, 1.5), 8.5);
        assert_eq!(cover_vertical_offset(48.0, 34.0, -1.0), 6.0);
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
        let inputs = |fullscreen, desktop_layer| TopmostInputs { fullscreen, desktop_layer };
        assert_eq!(topmost_mode(inputs(false, false)), TopmostMode::Topmost);
        assert_eq!(topmost_mode(inputs(true, false)), TopmostMode::Fullscreen);
        assert_eq!(topmost_mode(inputs(true, true)), TopmostMode::Desktop);
        assert_eq!(topmost_mode(inputs(false, true)), TopmostMode::Desktop);
    }

    #[test]
    fn visibility_decision_treats_shell_flyout_as_exemption() {
        let inputs = |taskbar_visible, fullscreen_app, shell_layer| LyricsVisibilityInputs { taskbar_visible, fullscreen_app, shell_layer };
        assert!(!lyrics_visibility_decision(inputs(false, false, false)));
        assert!(lyrics_visibility_decision(inputs(true, false, false)));
        assert!(!lyrics_visibility_decision(inputs(true, true, false)));
        assert!(lyrics_visibility_decision(inputs(true, true, true)));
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
    // SAFETY: both DwmSetWindowAttribute calls pass the address of a live stack value with its exact byte size of four, selecting a u32 and a DWM corner-preference value respectively.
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
    // SAFETY: lparam is the *mut FindCtx that find_own_window passed to EnumWindows through LPARAM, so it points at the live stack ctx that outlives the synchronous enumeration.
    let ctx = unsafe { &mut *(lparam.0 as *mut FindCtx) };
    let mut pid = 0u32;
    // SAFETY: pid is a local u32 that stays alive and writable for the call, and hwnd is supplied by the enumeration and not retained afterwards.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != ctx.pid {
        return windows::core::BOOL(1);
    }
    let mut buf = [0u16; 128];
    // SAFETY: buf is a 128-element u16 stack buffer and the API writes at most that many UTF-16 units, with len clamped before the slice is built.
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
    // SAFETY: IsWindow only inspects the handle value and never dereferences it, so a cached handle that has since died just reports FALSE.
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
    // SAFETY: ctx is a live stack FindCtx whose address travels through LPARAM and is dereferenced only inside the synchronous enum_proc callback while this frame is alive.
    unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize)).ok() };
    if ctx.found.is_none() {
        for (bar, _) in enumerate_taskbars() {
            // SAFETY: the same live ctx pointer is reused for a synchronous child enumeration per taskbar, and it cannot outlive this stack frame while the callback runs.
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
    let cache = HWND_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.as_ref()?.get(title).copied().map(|h| HWND(h as *mut core::ffi::c_void))
        // SAFETY: the cached handle is only a pointer-sized value and IsWindow validates it without dereferencing, so a recycled handle simply fails the filter.
        .filter(|hwnd| unsafe { IsWindow(Some(*hwnd)) }.as_bool())
}
fn hwnd_cache_put(title: &str, hwnd: HWND) {
    HWND_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get_or_insert_with(std::collections::HashMap::new)
        .insert(title.to_string(), hwnd.0 as isize);
}
