//! 自绘托盘右键菜单：按原版 `TrayMenuWindow.xaml` 的尺寸、间距与配色复刻。
//! 原版用 WPF  Popup + 低级别鼠标钩子实现；这里用两个无激活顶层 GPUI 窗口
//! （主菜单 + 频谱子菜单），命令直接走托盘命令码，行为与原生托盘菜单一致。
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit as gpui;
use gpui::prelude::FluentBuilder;
use gpui::{
    px, rgb, rgba, point, size, App, AppContext, Bounds, Context, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
};

use crate::playback_state as ui;
use crate::config::SystemTheme;
use crate::{config, overlay, tray};
use windows::Win32::Foundation::{POINT, RECT};

pub const MENU_TITLE: &str = "taskbar-lyrics-rs-tray-menu-v1";
const SPECTRUM_TITLE: &str = "taskbar-lyrics-rs-spectrum-popup-v1";

const MENU_W: f32 = 210.0;
const MENU_H: f32 = 339.0;
const POPUP_W: f32 = 210.0;
const POPUP_H: f32 = 128.0;
/// 原版菜单与子菜单都用 Microsoft YaHei UI。
const MENU_FONT: &str = "Microsoft YaHei UI";

/// 主菜单行圆角位置：首行圆顶、末行圆底，其余行直角。
#[derive(Clone, Copy, Debug)]
struct RowCorners {
    first: bool,
    last: bool,
}

/// 频谱模式行选中态：选中行显示勾选标记。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checked {
    Checked,
    Unchecked,
}

/// 原版 ApplyTheme()：浅色取 Slate 调色板，深色取 #1E1E1E 系列。
struct Palette {
    surface: u32,
    hover: u32,
    pressed: u32,
    text: u32,
    separator: u32,
    track: u32,
    selected: u32,
}

/// gpui `rgba` 接受 0xRRGGBBAA；本项目其它窗口也用这种写法。
const fn solid(color: u32) -> u32 {
    color << 8 | 0xFF
}

fn palette(light: SystemTheme) -> Palette {
    if matches!(light, SystemTheme::Light) {
        Palette {
            surface: 0xF8FAFC,
            hover: 0xE5EAF2,
            pressed: 0xDAE2ED,
            text: 0x0F172A,
            separator: 0xDAE2ED,
            track: 0xE5E7EB,
            selected: 0xFFFFFF,
        }
    } else {
        Palette {
            surface: 0x1E1E1E,
            hover: 0x303030,
            pressed: 0x3A3A3A,
            text: 0xFFFFFF,
            separator: 0x4A4A4A,
            track: 0x141414,
            selected: 0x424242,
        }
    }
}

/// 打开 120ms EaseOut 淡入（0→1）；reduced 时直接全显。关闭保持即时，不做淡出。
fn open_opacity(opened_at: Instant, cx: &App) -> f32 {
    if crate::motion::reduces_motion(cx) {
        1.0
    } else {
        crate::motion::ease_out_cubic(
            Instant::now().saturating_duration_since(opened_at).as_secs_f32() / 0.12,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Taskbar,
    Floating,
    Smtc,
    SpectrumDebug,
    ToggleLyrics,
    ToggleTranslation,
    ToggleWordScan,
    Spectrum,
    Offset,
    Settings,
    Exit,
}

struct TrayContextMenu {
    light: SystemTheme,
    scale: f32,
    alive: bool,
    rect: (i32, i32, i32, i32),
    /// 鼠标离开「显示频谱」行和子菜单后开始计时，超过 140ms 自动收起子菜单。
    spectrum_outside: Option<Instant>,
    /// 打开时刻：根 div 据此做 120ms EaseOut 淡入；关闭保持即时（原生菜单惯例）。
    opened_at: Instant,
}

struct SpectrumPopup {
    light: SystemTheme,
    opened_at: Instant,
}

thread_local! {
    static MENU_HANDLE: RefCell<Option<WindowHandle<TrayContextMenu>>> = const { RefCell::new(None) };
    static POPUP_HANDLE: RefCell<Option<WindowHandle<SpectrumPopup>>> = const { RefCell::new(None) };
}

/// 子菜单的物理矩形，供主菜单判断“点击是否落在子菜单内”。
static POPUP_RECT: std::sync::Mutex<Option<(i32, i32, i32, i32)>> = std::sync::Mutex::new(None);

/// 「显示频谱」行在主菜单内的相对位置：48 模式栏 + 1 分隔 + 两行 + 1 分隔 + 三行 = 210。
const SPECTRUM_ROW_TOP: f32 = 210.0;
const SPECTRUM_ROW_HEIGHT: f32 = 32.0;
const SPECTRUM_CLOSE_DELAY: Duration = Duration::from_millis(140);

fn point_inside(rect: (i32, i32, i32, i32)) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut cursor = POINT::default();
    // SAFETY: GetCursorPos writes one POINT into the live local `cursor` and only the success flag is consulted afterwards.
    unsafe { GetCursorPos(&mut cursor) }.is_ok()
        && cursor.x >= rect.0
        && cursor.x < rect.0 + rect.2
        && cursor.y >= rect.1
        && cursor.y < rect.1 + rect.3
}

fn spectrum_row_rect(menu: (i32, i32, i32, i32), scale: f32) -> (i32, i32, i32, i32) {
    let (x, y, width, _) = menu;
    (
        x,
        y + (SPECTRUM_ROW_TOP * scale).round() as i32,
        width,
        (SPECTRUM_ROW_HEIGHT * scale).round() as i32,
    )
}

/// 关闭菜单与频谱子菜单（可从菜单、子菜单的点击事件调用）。
pub(crate) fn close_windows<A: AppContext>(cx: &mut A) {
    POPUP_HANDLE.with(|cell| {
        if let Some(handle) = cell.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
    MENU_HANDLE.with(|cell| {
        if let Some(handle) = cell.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
}

fn popup_options(title: &str, x: i32, y: i32, w: f32, h: f32, scale: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x as f32 / scale), px(y as f32 / scale)),
            size: size(px(w), px(h)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskbarEdge {
    Left,
    Top,
    Right,
    Bottom,
}

/// 在鼠标当前位置打开菜单（浮窗歌词右键 / 诊断预览共用）。
pub(crate) fn open_at_cursor(cx: &mut App, scale: f32, light: SystemTheme) {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, TPM_BOTTOMALIGN, TPM_RIGHTALIGN};
    let mut cursor = POINT::default();
    // SAFETY: GetCursorPos writes into the live local `cursor`, and the early return on error prevents the value from being read otherwise.
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    // 光标在屏幕下半区时向上弹、右半区时向左弹，避免菜单越出工作区。
    let work = overlay::work_area_at(cursor.x, cursor.y);
    let mut flags = 0;
    if cursor.x > (work.left + work.right) / 2 {
        flags |= TPM_RIGHTALIGN.0;
    }
    if cursor.y > (work.top + work.bottom) / 2 {
        flags |= TPM_BOTTOMALIGN.0;
    }
    open_menu(cx, cursor, flags, scale, light);
}

/// 从托盘右键事件打开菜单。`x/y` 是物理像素，`scale` 是兜底 DPI 比例。
pub(crate) fn open(cx: &mut App, x: i32, y: i32, scale: f32, light: SystemTheme) {
    // 优先以托盘图标矩形为锚点，让菜单整体出现在图标上方（原版行为）。
    // 多显示器时 GUID 图标可能在另一块屏幕的任务栏上，只有在图标贴近光标时才采用。
    let icon = tray::icon_rect().filter(|rect| {
        x >= rect.left - 120
            && x <= rect.right + 120
            && y >= rect.top - 120
            && y <= rect.bottom + 120
    });
    let (anchor, flags, dpi_point) = match icon {
        Some(rect) => {
            let center = POINT {
                x: rect.left + (rect.right - rect.left) / 2,
                y: rect.top + (rect.bottom - rect.top) / 2,
            };
            let (anchor, flags) = tray_anchor(rect, taskbar_edge_at(center));
            (anchor, flags, center)
        }
        None => {
            let cursor = POINT { x, y };
            let (anchor, flags) = cursor_anchor(cursor, taskbar_edge_at(cursor));
            (anchor, flags, cursor)
        }
    };
    let scale = monitor_scale_at(dpi_point).unwrap_or(scale);
    open_menu(cx, anchor, flags, scale, light);
}

fn open_menu(cx: &mut App, anchor: POINT, flags: u32, scale: f32, light: SystemTheme) {
    close_windows(cx);
    let scale = scale.clamp(0.5, 4.0);
    let w = (MENU_W * scale).round() as i32;
    let h = (MENU_H * scale).round() as i32;
    let (x, y) = popup_origin(anchor, flags, w, h);
    let rect = (x, y, w, h);
    let opts = popup_options(MENU_TITLE, x, y, MENU_W, MENU_H, scale);
    let handle = match cx.open_window(opts, move |_, cx| cx.new(|cx| TrayContextMenu::new(light, scale, rect, cx))) {
        Ok(handle) => handle,
        Err(error) => {
            crate::log_error!("context menu window: {error}");
            return;
        }
    };
    MENU_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
    overlay::apply_window_rect(MENU_TITLE, x, y, w, h);
    overlay::show_topmost(MENU_TITLE);
}

/// 任务栏停靠边：优先看工作区与显示器区域差；自动隐藏时按离边缘最近的一侧。
fn taskbar_edge_at(point: POINT) -> TaskbarEdge {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    // SAFETY: MonitorFromPoint consumes the POINT by value and returns a monitor handle, so no pointer is involved and a null result is handled below.
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: GetMonitorInfoW fills the live local `info` whose `cbSize` is set to `size_of::<MONITORINFO>()`, so the OS cannot write past its end.
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let (work, full) = (info.rcWork, info.rcMonitor);
        if work.bottom < full.bottom {
            return TaskbarEdge::Bottom;
        }
        if work.top > full.top {
            return TaskbarEdge::Top;
        }
        if work.left > full.left {
            return TaskbarEdge::Left;
        }
        if work.right < full.right {
            return TaskbarEdge::Right;
        }
        let distances = [
            (TaskbarEdge::Left, (point.x - full.left).abs()),
            (TaskbarEdge::Right, (full.right - point.x).abs()),
            (TaskbarEdge::Top, (point.y - full.top).abs()),
            (TaskbarEdge::Bottom, (full.bottom - point.y).abs()),
        ];
        if let Some((edge, _)) = distances.into_iter().min_by_key(|(_, distance)| *distance) {
            return edge;
        }
    }
    TaskbarEdge::Bottom
}

/// 托盘图标的锚点与对齐标志：底边任务栏把菜单放在图标正上方。
fn tray_anchor(rect: RECT, edge: TaskbarEdge) -> (POINT, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{TPM_BOTTOMALIGN, TPM_RIGHTALIGN, TPM_VERTICAL};
    let center_y = rect.top + (rect.bottom - rect.top) / 2;
    match edge {
        TaskbarEdge::Bottom => (
            POINT { x: rect.right, y: rect.top - 1 },
            TPM_RIGHTALIGN.0 | TPM_BOTTOMALIGN.0,
        ),
        TaskbarEdge::Top => (POINT { x: rect.right, y: rect.bottom + 1 }, TPM_RIGHTALIGN.0),
        TaskbarEdge::Left => (POINT { x: rect.right + 1, y: center_y }, TPM_VERTICAL.0),
        TaskbarEdge::Right => (
            POINT { x: rect.left - 1, y: center_y },
            TPM_RIGHTALIGN.0 | TPM_VERTICAL.0,
        ),
    }
}

/// 拿不到托盘图标矩形（图标在溢出面板里）时，退回光标位置。
fn cursor_anchor(cursor: POINT, edge: TaskbarEdge) -> (POINT, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{TPM_BOTTOMALIGN, TPM_RIGHTALIGN, TPM_VERTICAL};
    let flags = match edge {
        TaskbarEdge::Bottom => TPM_RIGHTALIGN.0 | TPM_BOTTOMALIGN.0,
        TaskbarEdge::Top => TPM_RIGHTALIGN.0,
        TaskbarEdge::Left => TPM_VERTICAL.0,
        TaskbarEdge::Right => TPM_RIGHTALIGN.0 | TPM_VERTICAL.0,
    };
    (cursor, flags)
}

/// 交给系统按 TPM_* 对齐并夹到工作区；失败时手动向左上收。
fn popup_origin(anchor: POINT, flags: u32, width: i32, height: i32) -> (i32, i32) {
    use windows::Win32::Foundation::{RECT, SIZE};
    use windows::Win32::UI::WindowsAndMessaging::{CalculatePopupWindowPosition, TPM_WORKAREA};
    let size = SIZE { cx: width, cy: height };
    let exclude = RECT {
        left: anchor.x,
        top: anchor.y,
        right: anchor.x + 1,
        bottom: anchor.y + 1,
    };
    let mut out = RECT::default();
    // SAFETY: CalculatePopupWindowPosition reads only the live `anchor`, `size` and `exclude` locals and writes a single RECT into the live local `out`.
    if unsafe {
        CalculatePopupWindowPosition(
            &anchor,
            &size,
            flags | TPM_WORKAREA.0,
            Some(&exclude),
            &mut out,
        )
    }
    .is_ok()
    {
        return (out.left, out.top);
    }
    let work = overlay::work_area_at(anchor.x, anchor.y);
    let x = (anchor.x - width).clamp(work.left, (work.right - width).max(work.left));
    let y = (anchor.y - height).clamp(work.top, (work.bottom - height).max(work.top));
    (x, y)
}

/// 菜单所在显示器的有效 DPI 比例，保证物理窗口尺寸与 gpui 逻辑尺寸一致。
fn monitor_scale_at(point: POINT) -> Option<f32> {
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    // SAFETY: MonitorFromPoint consumes the POINT by value and returns a monitor handle, so it cannot read or write memory through a pointer.
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    // SAFETY: GetDpiForMonitor writes the two DPI values into the live locals `dpi_x` and `dpi_y`, both of which outlive the call and are checked afterwards.
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.ok()?;
    (dpi_x > 0).then(|| dpi_x as f32 / 96.0)
}

/// 菜单窗体外的按键或 Esc 关闭（原版用低级别鼠标钩子，这里用 70ms 轮询）。
fn dismiss_pressed(menu: (i32, i32, i32, i32)) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    // SAFETY: The block only queries global key state and writes one POINT into the live local `cursor`; no pointer escapes and every call is a plain Win32 query.
    unsafe {
        if GetAsyncKeyState(i32::from(VK_ESCAPE.0)) < 0 {
            return true;
        }
        if GetAsyncKeyState(i32::from(VK_LBUTTON.0)) >= 0
            && GetAsyncKeyState(i32::from(VK_RBUTTON.0)) >= 0
        {
            return false;
        }
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return false;
        }
        let inside = |(x, y, w, h): (i32, i32, i32, i32), pad: i32| {
            cursor.x >= x - pad && cursor.x < x + w + pad
                && cursor.y >= y - pad && cursor.y < y + h + pad
        };
        let popup = *POPUP_RECT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        !inside(menu, 3) && !popup.is_some_and(|rect| inside(rect, 3))
    }
}

impl TrayContextMenu {
    fn new(light: SystemTheme, scale: f32, rect: (i32, i32, i32, i32), cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            // 托盘右键抬起时尚未松开，先让开这一拍再开始轮询。
            cx.background_executor().timer(Duration::from_millis(180)).await;
            loop {
                cx.background_executor().timer(Duration::from_millis(70)).await;
                let should_close = this.update(cx, |menu, cx| {
                    if !menu.alive {
                        return false;
                    }
                    if dismiss_pressed(menu.rect) {
                        menu.close(cx);
                        return true;
                    }
                    // 频谱子菜单：鼠标离开「显示频谱」行和子菜单 140ms 后自动收起。
                    if POPUP_HANDLE.with(|cell| cell.borrow().is_some()) {
                        let menu_rect = overlay::window_rect(MENU_TITLE).unwrap_or(menu.rect);
                        let inside = point_inside(spectrum_row_rect(menu_rect, menu.scale))
                            || POPUP_RECT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some_and(point_inside);
                        if inside {
                            menu.spectrum_outside = None;
                        } else if menu
                            .spectrum_outside
                            .get_or_insert_with(Instant::now)
                            .elapsed()
                            >= SPECTRUM_CLOSE_DELAY
                        {
                            menu.spectrum_outside = None;
                            Self::close_popup(cx);
                        }
                    } else {
                        menu.spectrum_outside = None;
                    }
                    false
                });
                if matches!(should_close, Ok(true)) {
                    // 实体 update 锁已释放，现在可以安全关闭窗口。
                    close_windows(cx);
                    break;
                }
                if !matches!(should_close, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        Self { light, scale, alive: true, rect, spectrum_outside: None, opened_at: Instant::now() }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        // 不在这里关自己：调用方可能正持有本实体的 update 锁。
        self.alive = false;
        Self::close_popup(cx);
    }

    fn close_popup<A: AppContext>(cx: &mut A) {
        *POPUP_RECT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        POPUP_HANDLE.with(|cell| {
            if let Some(handle) = cell.borrow_mut().take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        });
    }

    /// 子菜单相对主菜单右侧/左侧弹出，并像 WPF `Placement="Right"` 一样垂直居中到「显示频谱」行。
    fn open_spectrum(&mut self, cx: &mut Context<Self>) {
        Self::close_popup(cx);
        let (mx, my, mw, _) = overlay::window_rect(MENU_TITLE).unwrap_or((0, 0, 0, 0));
        let pw = (POPUP_W * self.scale).round() as i32;
        let ph = (POPUP_H * self.scale).round() as i32;
        let work = overlay::work_area_at(mx, my);
        let right_space = work.right - (mx + mw);
        let left_space = mx - work.left;
        let open_right = right_space >= pw || right_space >= left_space;
        let x = if open_right { mx + mw + 1 } else { mx - pw - 1 };
        // 模式栏 48 + 分隔 1 + 前两行 64 + 分隔 1 + 前三行 96 = 显示频谱行顶部 210；
        // 128px 子菜单居中到 32px 行上，再上移 (128-32)/2 = 48px。
        let spectrum_row_top = 48.0 + 1.0 + 32.0 * 2.0 + 1.0 + 32.0 * 3.0;
        let y = my + ((spectrum_row_top - (POPUP_H - 32.0) / 2.0) * self.scale).round() as i32;
        let (x, y) = overlay::clamp_rect_origin(x, y, pw, ph, work);
        *POPUP_RECT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((x, y, pw, ph));
        let opts = popup_options(SPECTRUM_TITLE, x, y, POPUP_W, POPUP_H, self.scale);
        let light = self.light;
        let Ok(handle) = cx.open_window(opts, |_, cx| {
            cx.new(|cx| SpectrumPopup::new(light, cx))
        }) else {
            return;
        };
        POPUP_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
        overlay::apply_window_rect(SPECTRUM_TITLE, x, y, pw, ph);
        overlay::show_topmost(SPECTRUM_TITLE);
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Taskbar => {
                ui::FLOATING_MODE.store(false, Ordering::SeqCst);
                tray::post_command(tray::CMD_TASKBAR_MODE);
            }
            Action::Floating => {
                ui::FLOATING_MODE.store(true, Ordering::SeqCst);
                tray::post_command(tray::CMD_FLOATING_MODE);
            }
            Action::Smtc => tray::post_command(tray::CMD_OPEN_MONITOR),
            Action::SpectrumDebug => tray::post_command(tray::CMD_OPEN_SPECTRUM_DEBUG),
            Action::ToggleLyrics => {
                let now = !ui::LYRICS_VISIBLE.load(Ordering::SeqCst);
                ui::LYRICS_VISIBLE.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_VISIBLE);
            }
            Action::ToggleTranslation => {
                let now = !ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
                ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_TRANSLATION);
            }
            Action::ToggleWordScan => {
                let now = !ui::WORD_SCAN_ON.load(Ordering::SeqCst);
                ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_WORD_SCAN);
            }
            Action::Spectrum => {
                self.open_spectrum(cx);
                return;
            }
            Action::Offset => tray::post_command(tray::CMD_OPEN_OFFSET_SETTINGS),
            Action::Settings => tray::post_command(tray::CMD_OPEN_SETTINGS),
            Action::Exit => tray::post_command(tray::CMD_EXIT),
        }
        Self::close_popup(cx);
        MENU_HANDLE.with(|cell| { *cell.borrow_mut() = None; });
        window.remove_window();
    }

    #[expect(clippy::too_many_arguments, reason = "菜单行参数对应主菜单与频谱子菜单共用渲染，拆结构体反而增加两处调用的噪音")]
    fn row(
        &self,
        label: String,
        hotkey: Option<String>,
        tail: Option<String>,
        checked: Option<bool>,
        action: Action,
        corners: RowCorners,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let RowCorners { first, last } = corners;
        let p = palette(self.light);
        let spectrum_row = action == Action::Spectrum;
        // 右侧的快捷键/箭头：原版用 Grid 的第二列，这里用右对齐绝对定位避免
        // 文字节点在 flex 行里被主标签挤到视口外。
        // 快捷键尾注在 hover 底上不用 muted：11px + palette.text（WCAG）。
        let (tail_text, tail_size, tail_color) = if let Some(text) = hotkey {
            (text, 11.0, p.text)
        } else if let Some(text) = tail {
            (text, 12.5, p.text)
        } else {
            (String::new(), 11.0, p.text)
        };
        // 开关行预留 16px 勾选槽（Some 态恒占位，标签不随状态横移）；✓ 与子菜单同风格。
        let mark = if matches!(checked, Some(true)) { "✓" } else { "" };
        let label_w = if checked.is_some() { 92.0 } else { 108.0 };
        let mut row = gpui::div()
            .id(gpui::SharedString::from(format!("tray-menu-{label}")))
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .px(px(16.0))
            .when(first, |d| d.rounded_t(px(8.0)))
            .when(last, |d| d.rounded_b(px(8.0)))
            .text_size(px(12.5))
            .text_color(rgb(p.text))
            .hover(move |s| s.bg(rgba(solid(p.hover))))
            .active(move |s| s.bg(rgba(solid(p.pressed))))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.act(action, window, cx)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && spectrum_row {
                    this.open_spectrum(cx);
                }
            }))
            .when(checked.is_some(), |d| d.child(gpui::div().w(px(16.0)).flex_none().child(mark)))
            .child(gpui::div().w(px(label_w)).min_w_0().child(label));
        if !tail_text.is_empty() {
            row = row.child(
                gpui::div()
                    .w(px(70.0))
                    .text_right()
                    .text_size(px(tail_size))
                    .text_color(rgb(tail_color))
                    .child(tail_text),
            );
        }
        row.into_any_element()
    }

    fn separator(&self) -> gpui::AnyElement {
        let p = palette(self.light);
        gpui::div().h(px(1.0)).w_full().bg(rgba(solid(p.separator))).into_any_element()
    }
}

impl Render for TrayContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.light);
        let floating = ui::FLOATING_MODE.load(Ordering::SeqCst);
        let opacity = open_opacity(self.opened_at, cx);
        if opacity < 1.0 { window.request_animation_frame(); }
        let lyrics_visible = ui::LYRICS_VISIBLE.load(Ordering::SeqCst);
        let show_translation = ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
        let word_scan = ui::WORD_SCAN_ON.load(Ordering::SeqCst);
        let hotkey = |id: i32| config::peek(|c| config::hotkey_binding_label(&c.hotkey_bindings, id));
        // 选中段是白色（深色主题 #424242）圆角片，未选中段透明，露出轨道底色。
        let segment_bg = |active: bool| if active { solid(p.selected) } else { 0x00000000 };
        let (taskbar_bg, floating_bg) = (segment_bg(!floating), segment_bg(floating));

        gpui::div()
            .id("tray-menu-root")
            .relative()
            .size_full()
            .overflow_hidden()
            .opacity(opacity)
            .font_family(MENU_FONT)
            .child(
                gpui::div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(MENU_W))
                    .h(px(MENU_H))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(rgba(solid(p.surface)))
                    .child(
                        gpui::div()
                            .h(px(48.0))
                            .px(px(8.0))
                            .pt(px(8.0))
                            .child(
                                gpui::div()
                                    .h(px(32.0))
                                    .w_full()
                                    .p(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(rgba(solid(p.track)))
                                    .flex()
                                    .child(
                                        gpui::div()
                                            .id("tray-mode-taskbar")
                                            .w(px(95.0))
                                            .h(px(28.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(rgba(taskbar_bg))
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.text))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(rgba(solid(p.hover))))
                                            .active(move |s| s.bg(rgba(solid(p.pressed))))
                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.act(Action::Taskbar, window, cx)))
                                            .child(
                                                gpui::div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb(p.text))
                                                    .child(crate::i18n::text("任务栏模式")),
                                            ),
                                    )
                                    .child(
                                        gpui::div()
                                            .id("tray-mode-floating")
                                            .w(px(95.0))
                                            .h(px(28.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(rgba(floating_bg))
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.text))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(rgba(solid(p.hover))))
                                            .active(move |s| s.bg(rgba(solid(p.pressed))))
                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.act(Action::Floating, window, cx)))
                                            .child(
                                                gpui::div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb(p.text))
                                                    .child(crate::i18n::text("浮窗模式")),
                                            ),
                                    ),
                            ),
                    )
                    .child(self.separator())
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .child(self.row(crate::i18n::text("SMTC 监视器"), None, None, None, Action::Smtc, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("频谱调试"), None, None, None, Action::SpectrumDebug, RowCorners { first: false, last: false }, cx))
                            .child(self.separator())
                            .child(self.row(crate::i18n::text("显示/隐藏歌词"), Some(hotkey(4)), None, Some(lyrics_visible), Action::ToggleLyrics, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("开启/关闭翻译"), Some(hotkey(5)), None, Some(show_translation), Action::ToggleTranslation, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("开启/关闭逐字扫描"), Some(hotkey(6)), None, Some(word_scan), Action::ToggleWordScan, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("显示频谱"), None, Some("›".into()), None, Action::Spectrum, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("调整当前歌曲偏移"), None, None, None, Action::Offset, RowCorners { first: false, last: false }, cx))
                            .child(self.row(crate::i18n::text("设置"), None, None, None, Action::Settings, RowCorners { first: false, last: false }, cx))
                            .child(self.separator())
                            .child(self.row(crate::i18n::text("退出"), None, None, None, Action::Exit, RowCorners { first: false, last: true }, cx)),
                    ),
            )
    }
}

impl SpectrumPopup {
    fn new(light: SystemTheme, _cx: &mut Context<Self>) -> Self {
        Self { light, opened_at: Instant::now() }
    }

    fn choose(&mut self, mode: u8, window: &mut Window, cx: &mut Context<Self>) {
        ui::SPECTRUM_MODE.store(mode, Ordering::SeqCst);
        tray::post_command(20 + mode);
        *POPUP_RECT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        POPUP_HANDLE.with(|cell| { *cell.borrow_mut() = None; });
        MENU_HANDLE.with(|cell| {
            if let Some(handle) = cell.borrow_mut().take() {
                let _ = handle.update(cx, |_, menu_window, _| menu_window.remove_window());
            }
        });
        window.remove_window();
    }

    fn row(&self, label: String, checked: Checked, mode: u8, cx: &mut Context<Self>) -> gpui::AnyElement {
        let checked = matches!(checked, Checked::Checked);
        let p = palette(self.light);
        gpui::div()
            .id(gpui::SharedString::from(format!("spectrum-mode-{mode}")))
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(16.0))
            .when(mode == 0, |d| d.rounded_t(px(8.0)))
            .when(mode == 3, |d| d.rounded_b(px(8.0)))
            .text_size(px(12.5))
            .text_color(rgb(p.text))
            .cursor_pointer()
            .hover(move |s| s.bg(rgba(solid(p.hover))))
            .active(move |s| s.bg(rgba(solid(p.pressed))))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.choose(mode, window, cx)))
            .child(label)
            .when(checked, |el| el.child(gpui::div().text_size(px(12.5)).child("✓")))
            .into_any_element()
    }
}

impl Render for SpectrumPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.light);
        let mode = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
        let opacity = open_opacity(self.opened_at, cx);
        if opacity < 1.0 { window.request_animation_frame(); }
        gpui::div()
            .id("spectrum-popup-root")
            .relative()
            .size_full()
            .overflow_hidden()
            .opacity(opacity)
            .font_family(MENU_FONT)
            .child(
                gpui::div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(POPUP_W))
                    .h(px(POPUP_H))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(rgba(solid(p.surface)))
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .child(self.row(crate::i18n::text("关闭"), if mode == 0 { Checked::Checked } else { Checked::Unchecked }, 0, cx))
                            .child(self.row(crate::i18n::text("仅纯音乐时"), if mode == 1 { Checked::Checked } else { Checked::Unchecked }, 1, cx))
                            .child(self.row(crate::i18n::text("纯音乐或没有找到歌词时"), if mode == 2 { Checked::Checked } else { Checked::Unchecked }, 2, cx))
                            .child(self.row(crate::i18n::text("始终"), if mode == 3 { Checked::Checked } else { Checked::Unchecked }, 3, cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_geometry_matches_original_xaml() {
        // TrayMenuWindow.xaml: 210×339；子菜单 4 行 × 32px = 128px。
        assert_eq!((MENU_W, MENU_H), (210.0, 339.0));
        assert_eq!((POPUP_W, POPUP_H), (210.0, 128.0));
    }

    #[test]
    fn bottom_taskbar_menu_opens_above_the_icon() {
        use windows::Win32::UI::WindowsAndMessaging::{TPM_BOTTOMALIGN, TPM_RIGHTALIGN};
        let icon = RECT {
            left: 1700,
            top: 1032,
            right: 1724,
            bottom: 1056,
        };
        let (anchor, flags) = tray_anchor(icon, TaskbarEdge::Bottom);
        // 右下角对齐图标右上角再上移 1px：菜单完全落在任务栏上方。
        assert_eq!((anchor.x, anchor.y), (1724, 1031));
        assert_eq!(flags, TPM_RIGHTALIGN.0 | TPM_BOTTOMALIGN.0);
    }

    #[test]
    fn light_palette_matches_original_apply_theme() {
        let p = palette(SystemTheme::Light);
        assert_eq!(p.surface, 0xF8FAFC);
        assert_eq!(p.hover, 0xE5EAF2);
        assert_eq!(p.pressed, 0xDAE2ED);
        assert_eq!(p.text, 0x0F172A);
        assert_eq!(p.separator, 0xDAE2ED);
        assert_eq!(p.track, 0xE5E7EB);
        assert_eq!(p.selected, 0xFFFFFF);
    }
}
