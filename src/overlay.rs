//! 覆盖窗口定位与样式（Win32）：
//! 任务栏矩形由「屏幕尺寸 - 工作区」推算（不依赖 FindWindow），自己的窗口用
//! EnumWindows 按 PID+标题过滤找到。歌词窗口覆盖任务栏左侧、置顶、可交互但不抢焦点；
//! 全程物理像素，不受 DPI 缩放影响（手册 6.1 模式）。

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, HWND_TOPMOST,
    SM_CYSCREEN, SM_CXSCREEN, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WS_EX_NOACTIVATE,
};

/// 显示/隐藏标题为 `title` 的窗口（托盘"显示/隐藏歌词"）。
pub fn set_visible(title: &str, visible: bool) {
    let Some(hwnd) = find_own_window(title) else { return };
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}

/// 仅重申置顶 z 序（不动几何）：点击任务栏等把我们压下去时 40ms 内自愈。
/// hwnd 缓存会失效（gpui 可能重建窗口）——SetWindowPos 失败即清缓存重枚举一次。
pub fn ensure_topmost(title: &str) {
    let Some(hwnd) = find_own_window(title) else { return };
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
        if cache.as_ref().is_some_and(|(t, _)| t == title) {
            *cache = None;
        }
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

/// 关闭（隐藏）窗口样式：去 DWM 边框/圆角 + 不抢焦点。
/// 注意：不加 WS_EX_TRANSPARENT——歌词区需要接收点击（封面/面板交互）。
/// 样式/DWM 属性只写一次（重复写会引发 DWM 逐帧重算，悬停高亮卡顿）；
/// SetWindowPos 每 tick 保留，用于重申置顶 z 序。
fn place_window(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static CHROME_DONE: Mutex<Option<HashSet<isize>>> = Mutex::new(None);

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );

        let mut done = CHROME_DONE.lock().unwrap();
        let set = done.get_or_insert_with(HashSet::new);
        if set.insert(hwnd.0 as isize) {
            let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, old | WS_EX_NOACTIVATE.0 as isize);
            remove_window_chrome(hwnd);
        }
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
    if let Some(hwnd) = ctx.found {
        hwnd_cache_put(title, hwnd);
        return Some(hwnd);
    }
    None
}

static HWND_CACHE: std::sync::Mutex<Option<(String, isize)>> = std::sync::Mutex::new(None);
fn hwnd_cache_get(title: &str) -> Option<HWND> {
    let cache = HWND_CACHE.lock().unwrap();
    cache
        .as_ref()
        .filter(|(t, _)| t == title)
        .map(|(_, h)| HWND(h as *const isize as *mut core::ffi::c_void))
}
fn hwnd_cache_put(title: &str, hwnd: HWND) {
    *HWND_CACHE.lock().unwrap() = Some((title.to_string(), hwnd.0 as isize));
}
