//! 托盘图标与托盘菜单（1:1 对齐原版菜单项）。
//! 菜单点击经原子量转交 gpui 轮询循环执行；开关原子量（ui::*）是唯一事实来源，
//! muda 菜单项是 Rc 不跨线程——勾选态经 thread_local 句柄在 gpui 主线程回写
//! （tray::sync_checks，轮询循环每 8 tick 调一次）。

use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

// 菜单命令（由轮询循环消费）
pub const CMD_NONE: u8 = 0;
pub const CMD_TOGGLE_VISIBLE: u8 = 1;
pub const CMD_TOGGLE_TRANSLATION: u8 = 2;
pub const CMD_TOGGLE_WORD_SCAN: u8 = 3;
pub const CMD_OPEN_SETTINGS: u8 = 4;
pub const CMD_EXIT: u8 = 5;
pub const CMD_TOGGLE_PANEL: u8 = 6;
pub const CMD_FLOATING_MODE: u8 = 7;
pub const CMD_TASKBAR_MODE: u8 = 8;
// 偏移命令：10=-0.5s 11=-0.1s 12=+0.1s 13=+0.5s 14=重置
// 频谱模式：20=无 21=仅纯音乐 22=纯音乐或没找到歌词 23=始终
// 窗口：30=SMTC 监视器 31=频谱调试
pub const CMD_OPEN_MONITOR: u8 = 30;
pub const CMD_OPEN_SPECTRUM_DEBUG: u8 = 31;
// 热键新增动作（由 hotkeys::install 写入，ui.rs 轮询循环消费）
pub const CMD_MEDIA_TOGGLE: u8 = 40;
pub const CMD_MEDIA_PREV: u8 = 41;
pub const CMD_MEDIA_NEXT: u8 = 42;
pub const CMD_MEDIA_SEEK_BACK: u8 = 43;
pub const CMD_MEDIA_SEEK_FORWARD: u8 = 44;
pub const CMD_TOGGLE_DISPLAY_MODE: u8 = 45;
// 偏移 ± 复用已有 10..14 命令段，现有 ui.rs 轮询循环即可消费。
pub const CMD_OFFSET_BACKWARD: u8 = 11; // -0.1 秒
pub const CMD_OFFSET_FORWARD: u8 = 12; // +0.1 秒
pub const CMD_TOGGLE_SPECTRUM: u8 = 48;
// 自绘托盘右键菜单：「调整当前歌曲偏移」打开设置页 6，与原生子菜单共用命令码段以外。
pub const CMD_OPEN_OFFSET_SETTINGS: u8 = 49;

pub static TRAY_CMD: AtomicU8 = AtomicU8::new(CMD_NONE);

/// 托盘右键抬起的物理坐标：自绘菜单由 gpui 轮询循环消费后打开。
static CONTEXT_MENU_REQUEST: std::sync::Mutex<Option<(i32, i32)>> = std::sync::Mutex::new(None);

/// 记录一次托盘右键菜单请求（托盘事件线程调用）。
pub fn request_context_menu(x: i32, y: i32) {
    *CONTEXT_MENU_REQUEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((x, y));
}

/// 取走待打开的自绘菜单坐标（gpui 主线程调用）。
pub fn take_context_menu_request() -> Option<(i32, i32)> {
    CONTEXT_MENU_REQUEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
}

/// 托盘图标当前的物理矩形；图标收进溢出面板或注册失败时返回 None。
pub fn icon_rect() -> Option<windows::Win32::Foundation::RECT> {
    use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
    let identifier = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: windows::Win32::Foundation::HWND::default(),
        uID: 0,
        guidItem: windows::core::GUID::from_u128(*TRAY_GUID),
    };
    // SAFETY: `identifier` is a fully initialized NOTIFYICONIDENTIFIER whose cbSize is set, it is only read during the call, and the resulting RECT is returned by value.
    unsafe { Shell_NotifyIconGetRect(&identifier).ok() }
}

/// 托盘通知：aux 线程可调用，gpui 轮询循环用 `take_notification` 取走并展示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub message: String,
    /// 点击通知后要执行的托盘命令（CMD_NONE = 无动作）。
    pub command: u8,
}

static PENDING_NOTIFICATION: std::sync::Mutex<Option<Notification>> = std::sync::Mutex::new(None);

/// 记录一条通知（title/message 按原版 ShowNotification 的参数顺序）。
pub fn notify(title: &str, message: &str, command: u8) {
    *PENDING_NOTIFICATION.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Notification {
        title: title.to_string(),
        message: message.to_string(),
        command,
    });
}

/// 无点击动作的普通通知。
pub fn notify_info(title: &str, message: &str) {
    notify(title, message, CMD_NONE);
}

/// 托盘图标的稳定身份：菜单由 tray-icon 创建，气泡由我们用同一 GUID
/// 调 `Shell_NotifyIconW(NIM_MODIFY)`，两者指向同一个系统托盘图标。
// A fresh identity for each process avoids Windows pinning a fixed GUID to an old executable path.
static TRAY_GUID: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ^ ((u128::from(std::process::id())) << 96)
});

fn copy_wide(dst: &mut [u16], text: &str) {
    let units: Vec<u16> = text.encode_utf16().take(dst.len().saturating_sub(1)).collect();
    dst[..units.len()].copy_from_slice(&units);
}

/// tray-icon 的隐藏窗口类；找到本进程的那个窗口后把 hWnd 一并交给 Shell，
/// 即使某些 Windows 版本在 NIF_GUID 下仍校验 hWnd，气泡也能落在实际图标上。
#[cfg(target_os = "windows")]
// SAFETY: EnumWindows invokes this callback with `lparam` set to the `&mut (u32, Option<HWND>)` supplied by tray_window_handle, so the pointee is valid, aligned and uniquely borrowed while it runs.
unsafe extern "system" fn find_tray_window(
    hwnd: windows::Win32::Foundation::HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};
    // SAFETY: `lparam` is the pointer to the live `(u32, Option<HWND>)` stack tuple passed by tray_window_handle, and this callback runs synchronously while that value is exclusively borrowed.
    let state = unsafe { &mut *(lparam.0 as *mut (u32, Option<windows::Win32::Foundation::HWND>)) };
    let mut pid = 0u32;
    // SAFETY: `hwnd` is a live window handle handed over by EnumWindows and `pid` is a local out-parameter owned by this stack frame.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != state.0 {
        return BOOL(1);
    }
    let mut name = [0u16; 64];
    // SAFETY: `name` is a local sixty-four element buffer whose exact length is passed, so GetClassNameW writes at most that many u16 units and returns how many it stored.
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    if len > 0 && String::from_utf16_lossy(&name[..len as usize]).eq_ignore_ascii_case("tray_icon_app") {
        state.1 = Some(hwnd);
        BOOL(0)
    } else {
        BOOL(1)
    }
}

#[cfg(target_os = "windows")]
fn tray_window_handle() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    // SAFETY: GetCurrentProcessId takes no pointers and always succeeds for the calling process, so the value needs no further validation before being stored in the tuple.
    let mut state = (unsafe { GetCurrentProcessId() }, None);
    // SAFETY: `state` is a stack tuple that outlives this synchronous EnumWindows call, its address is passed as LPARAM, and find_tray_window expects exactly that pointee type.
    unsafe {
        let _ = EnumWindows(
            Some(find_tray_window),
            LPARAM(&mut state as *mut _ as isize),
        );
    }
    state.1
}

#[cfg(target_os = "windows")]
fn guid_icon_registered() -> bool {
    use windows::core::GUID;
    use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_GUID, NIM_MODIFY, NOTIFYICONDATAW};

    let Some(hwnd) = tray_window_handle() else { return false };
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uFlags: NIF_GUID,
        guidItem: GUID::from_u128(*TRAY_GUID),
        ..Default::default()
    };
    // SAFETY: `data` is a zero-initialized NOTIFYICONDATAW with cbSize and hWnd filled in, and NIM_MODIFY only reads it for the duration of this synchronous call.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool()
}

/// 原生托盘气泡（Win32 `Shell_NotifyIconW` + `NOTIFYICONDATAW` 的 NIF_INFO）。
/// 返回是否成功交给系统；失败时仍回落到进程内通知队列，保持原有行为不丢消息。
pub fn show_balloon(title: &str, message: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::core::GUID;
        use windows::Win32::UI::Shell::{
            Shell_NotifyIconW, NIF_GUID, NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW,
            NOTIFYICONDATAW_0,
        };
        let Some(hwnd) = tray_window_handle() else { return false; };
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uFlags: NIF_INFO | NIF_GUID,
            ..Default::default()
        };
        data.guidItem = GUID::from_u128(*TRAY_GUID);
        data.dwInfoFlags = NIIF_INFO;
        data.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 5_000 };
        copy_wide(&mut data.szInfoTitle, &crate::i18n::text(title));
        copy_wide(&mut data.szInfo, &crate::i18n::text(message));
        // SAFETY: `data` was fully populated with cbSize, hWnd, the GUID and the copied NIF_INFO strings, and Shell_NotifyIconW only reads it before returning its BOOL result.
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            return true;
        }
        // tray-icon 注册的图标默认使用 uID = 1，不带 NIF_GUID；回退到 uID = 1 投递原生气泡。
        data.uFlags = NIF_INFO;
        data.guidItem = GUID::zeroed();
        data.uID = 1;
        // SAFETY: `data` is the same initialized NOTIFYICONDATAW with uFlags and uID adjusted to the tray-icon fallback identity, and it stays valid until this call returns.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, message);
        false
    }
}

/// 取走待展示通知（只取一次）。
pub fn take_notification() -> Option<Notification> {
    PENDING_NOTIFICATION.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
}

/// 菜单 id → 频谱模式（0..3）。
pub fn spectrum_mode_for_id(id: &str) -> u8 {
    match id {
        "spectrum-pure" => 1,
        "spectrum-pure-or-none" => 2,
        "spectrum-always" => 3,
        _ => 0,
    }
}

/// 菜单 id → 歌词偏移命令码（10..14），0 = 无效 id。
pub fn offset_code_for_id(id: &str) -> u8 {
    match id {
        "offset--500" => 10,
        "offset--100" => 11,
        "offset+100" => 12,
        "offset+500" => 13,
        "offset--reset" => 14,
        _ => 0,
    }
}

/// 发布托盘命令（供热键/设置页复用的统一入口）。
pub fn post_command(cmd: u8) {
    TRAY_CMD.store(cmd, Ordering::SeqCst);
}

/// 托盘菜单项句柄（Rc，仅主线程触碰——gpui 轮询/托盘事件都在主线程）。
struct Items {
    mode_taskbar: CheckMenuItem,
    mode_floating: CheckMenuItem,
    translation: CheckMenuItem,
    word_scan: CheckMenuItem,
    spectrum: Vec<CheckMenuItem>,
}
thread_local! {
    static ITEMS: RefCell<Option<Items>> = const { RefCell::new(None) };
    static TRAY_HANDLE: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    // 自绘菜单接管右键后仍保留原生菜单对象，避免 CheckMenuItem 句柄提前释放。
    static NATIVE_MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

/// 主动销毁托盘图标句柄（程序退出前调用，避免在系统托盘残留幽灵图标）。
pub fn shutdown() {
    TRAY_HANDLE.with(|cell| {
        let _ = cell.borrow_mut().take();
    });
}

/// 保管主线程托盘句柄，避免 `std::mem::forget` 导致退出时图标无法回收。
pub fn retain(tray: TrayIcon) {
    TRAY_HANDLE.with(|cell| {
        *cell.borrow_mut() = Some(tray);
    });
}

pub fn reload_language() {
    if !TRAY_HANDLE.with(|cell| cell.borrow().is_some()) { return; }
    shutdown();
    match init() {Ok(tray) => retain(tray), Err(error) => crate::log_error!("tray language reload: {error}")}
}

/// gpui 轮询循环调用（主线程）：把开关原子量的真值回写到菜单勾选态。
pub fn sync_checks() {
    use crate::playback_state as ui;
    ITEMS.with(|cell| {
        if let Some(items) = &*cell.borrow() {
            let floating = ui::FLOATING_MODE.load(Ordering::SeqCst);
            items.mode_taskbar.set_checked(!floating);
            items.mode_floating.set_checked(floating);
            items
                .translation
                .set_checked(ui::SHOW_TRANSLATION.load(Ordering::SeqCst));
            items
                .word_scan
                .set_checked(ui::WORD_SCAN_ON.load(Ordering::SeqCst));
            let mode = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
            for (i, item) in items.spectrum.iter().enumerate() {
                item.set_checked(i as u8 == mode);
            }
        }
    });
}

/// 生成托盘图标：圆角深底 + 三条白色歌词线。
fn icon_rgba() -> Vec<u8> {
    let size = 32u32;
    let mut img = image::RgbaImage::new(size, size);
    let r = 7.0f32;
    for y in 0..size {
        for x in 0..size {
            // 圆角矩形判定
            let (cx, cy) = (
                (x as f32 - r).max(0.0).max(x as f32 - (31.0 - r)),
                (y as f32 - r).max(0.0).max(y as f32 - (31.0 - r)),
            );
            let inside_corner = (cx * cx + cy * cy).sqrt() <= r;
            let inside_rect = (1..31).contains(&x) && (1..31).contains(&y);
            let inside = inside_rect && (inside_corner || (7..25).contains(&x) || (7..25).contains(&y));
            let px = img.get_pixel_mut(x, y);
            if inside {
                // 深底圆角方块
                *px = image::Rgba([31, 31, 31, 242]);
            } else {
                *px = image::Rgba([0, 0, 0, 0]);
            }
        }
    }
    // 三条白色歌词线（第三条短一点，模拟歌词行）
    for (y0, x0, x1) in [(9u32, 7u32, 25u32), (15, 7, 25), (21, 7, 18)] {
        for y in y0..y0 + 3 {
            for x in x0..x1 {
                let px = img.get_pixel_mut(x, y);
                *px = image::Rgba([237, 237, 237, 255]);
            }
        }
    }
    img.into_raw()
}

pub fn init() -> anyhow::Result<TrayIcon> {
    use crate::playback_state as ui;

    // 托盘图标使用 logo 的线条变体，按任务栏深浅色选择黑/白版本；解码失败时回退完整应用图标。
    let on_dark_taskbar = !crate::ui::system_uses_light_theme();
    let icon = tray_icon::Icon::from_rgba(
        crate::icons::tray_icon_rgba(on_dark_taskbar, 32)
            .or_else(|| crate::icons::app_icon_rgba(32))
            .unwrap_or_else(|| {
                crate::log_warn!("应用图标解码失败，托盘回退到内置占位图标");
                icon_rgba()
            }),
        32,
        32,
    )?;

    let floating0 = ui::FLOATING_MODE.load(Ordering::SeqCst);
    let mi_taskbar = CheckMenuItem::with_id("mode-taskbar", crate::i18n::text("任务栏模式"), true, !floating0, None);
    let mi_floating = CheckMenuItem::with_id("mode-floating", crate::i18n::text("浮窗模式"), true, floating0, None);
    let mi_smtc_mon = MenuItem::with_id("smtc-monitor", crate::i18n::text("SMTC 监视器"), true, None);
    let mi_spectrum_dbg = MenuItem::with_id("spectrum-debug", crate::i18n::text("频谱调试"), true, None);
    let mi_show_hide = MenuItem::with_id(
        "show-hide",
        crate::i18n::text("显示/隐藏歌词\tAlt+Shift+D"),
        true,
        None,
    );
    let mi_translation = CheckMenuItem::with_id(
        "toggle-translation",
        crate::i18n::text("开启/关闭翻译\tAlt+Shift+T"),
        true,
        ui::SHOW_TRANSLATION.load(Ordering::SeqCst),
        None,
    );
    let mi_word_scan = CheckMenuItem::with_id(
        "toggle-word-scan",
        crate::i18n::text("开启/关闭逐字扫描\tAlt+Shift+S"),
        true,
        ui::WORD_SCAN_ON.load(Ordering::SeqCst),
        None,
    );
    let spectrum_mode0 = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
    let mut spectrum_items = Vec::new();
    let spectrum_sub = Submenu::with_id("show-spectrum", crate::i18n::text("显示频谱"), true);
    for (i, (id, label)) in [
        ("spectrum-off", "无"),
        ("spectrum-pure", "仅纯音乐时"),
        ("spectrum-pure-or-none", "纯音乐或没有找到歌词时"),
        ("spectrum-always", "始终"),
    ]
    .into_iter()
    .enumerate()
    {
        let item = CheckMenuItem::with_id(id, crate::i18n::text(label), true, i as u8 == spectrum_mode0, None);
        spectrum_sub.append(&item)?;
        spectrum_items.push(item);
    }
    let offset_sub = Submenu::with_id("offset", crate::i18n::text("调整当前歌曲偏移"), true);
    for (id, label) in [
        ("offset--500", "提前 0.5 秒"),
        ("offset--100", "提前 0.1 秒"),
        ("offset--reset", "重置偏移"),
        ("offset+100", "延后 0.1 秒"),
        ("offset+500", "延后 0.5 秒"),
    ] {
        let item = MenuItem::with_id(id, crate::i18n::text(label), true, None);
        offset_sub.append(&item)?;
    }
    let mi_settings = MenuItem::with_id("settings", crate::i18n::text("设置"), true, None);
    let mi_exit = MenuItem::with_id("exit", crate::i18n::text("退出"), true, None);

    ITEMS.with(|cell| {
        *cell.borrow_mut() = Some(Items {
            mode_taskbar: mi_taskbar.clone(),
            mode_floating: mi_floating.clone(),
            translation: mi_translation.clone(),
            word_scan: mi_word_scan.clone(),
            spectrum: spectrum_items,
        });
    });

    let menu = Menu::new();
    menu.append(&mi_taskbar)?;
    menu.append(&mi_floating)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_smtc_mon)?;
    menu.append(&mi_spectrum_dbg)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_show_hide)?;
    menu.append(&mi_translation)?;
    menu.append(&mi_word_scan)?;
    menu.append(&spectrum_sub)?;
    menu.append(&offset_sub)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_settings)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_exit)?;

    NATIVE_MENU.with(|cell| *cell.borrow_mut() = Some(menu.clone()));

    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| match ev.id().as_ref() {
        "show-hide" => {
            let now = !ui::LYRICS_VISIBLE.load(Ordering::SeqCst);
            ui::LYRICS_VISIBLE.store(now, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TOGGLE_VISIBLE, Ordering::SeqCst);
        }
        // 开关原子量在事件线程直接翻转（唯一事实来源），命令只触发持久化/重绘
        "toggle-translation" => {
            let now = !ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
            ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TOGGLE_TRANSLATION, Ordering::SeqCst);
        }
        "toggle-word-scan" => {
            let now = !ui::WORD_SCAN_ON.load(Ordering::SeqCst);
            ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TOGGLE_WORD_SCAN, Ordering::SeqCst);
        }
        "settings" => TRAY_CMD.store(CMD_OPEN_SETTINGS, Ordering::SeqCst),
        "exit" => TRAY_CMD.store(CMD_EXIT, Ordering::SeqCst),
        "mode-taskbar" => {
            ui::FLOATING_MODE.store(false, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TASKBAR_MODE, Ordering::SeqCst);
        }
        "mode-floating" => {
            ui::FLOATING_MODE.store(true, Ordering::SeqCst);
            TRAY_CMD.store(CMD_FLOATING_MODE, Ordering::SeqCst);
        }
        "smtc-monitor" => TRAY_CMD.store(CMD_OPEN_MONITOR, Ordering::SeqCst),
        "spectrum-debug" => TRAY_CMD.store(CMD_OPEN_SPECTRUM_DEBUG, Ordering::SeqCst),
        id if id.starts_with("spectrum-") => {
            let mode = spectrum_mode_for_id(id);
            ui::SPECTRUM_MODE.store(mode, Ordering::SeqCst);
            TRAY_CMD.store(20 + mode, Ordering::SeqCst);
        }
        id if id.starts_with("offset") => {
            let code = offset_code_for_id(id);
            if code != 0 {
                TRAY_CMD.store(code, Ordering::SeqCst);
            }
        }
        _ => {}
    })));

    TrayIconEvent::set_event_handler(Some(|ev: TrayIconEvent| {
        match ev {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => TRAY_CMD.store(CMD_TOGGLE_PANEL, Ordering::SeqCst),
            // 原版托盘右键是自绘 WPF 菜单；这里不挂载原生菜单，改由 gpui 弹出同款窗口。
            TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Up,
                position,
                ..
            } => request_context_menu(position.x.round() as i32, position.y.round() as i32),
            _ => {}
        }
    }));

    const TOOLTIP: &str = "TaskbarLyrics · 桌面歌词工具";
    let mut last_err = String::new();
    for attempt in 0..5 {
        let mut builder = TrayIconBuilder::new()
            .with_icon(icon.clone())
            .with_tooltip(TOOLTIP)
            .with_menu_on_left_click(false);
        if attempt == 0 {
            builder = builder.with_guid(*TRAY_GUID);
        }

        match builder.build() {
            Ok(tray) if attempt == 0 && guid_icon_registered() => return Ok(tray),
            Ok(tray) if attempt != 0 && tray.set_tooltip(Some(TOOLTIP)).is_ok() => {
                return Ok(tray);
            }
            Ok(_) => {
                last_err = "Explorer did not register the notification icon".to_owned();
                if attempt == 0 {
                    crate::log_warn!("托盘图标注册未获确认，改用窗口身份重试");
                    continue;
                }
            }
            Err(error) => last_err = error.to_string(),
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    Err(anyhow::anyhow!(
        "tray icon build failed after retries: {}",
        last_err
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_uses_app_logo() {
        let rgba = crate::icons::app_icon_rgba(32).expect("embedded app icon should decode");
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let opaque = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 200).count();
        // 新 logo 笔画为青/白/灰色，以绿色分量识别亮笔画。
        let bright = rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 200 && p[1] > 180).count();
        assert!(opaque > 500, "图标几乎全透明: {opaque}");
        assert!(bright > 20, "logo 亮色笔画缺失: {bright}");
        for on_dark_taskbar in [false, true] {
            let tray = crate::icons::tray_icon_rgba(on_dark_taskbar, 32).expect("tray icon variant should decode");
            assert_eq!(tray.len(), 32 * 32 * 4);
            let strokes = tray.as_chunks::<4>().0.iter().filter(|p| p[3] > 200).count();
            assert!(strokes > 80, "托盘线条变体几乎全透明: {strokes} (on_dark_taskbar={on_dark_taskbar})");
        }
    }

    #[test]
    fn notification_is_consumed_once() {
        let _ = take_notification();
        notify("封面已更新", "来自本地文件", CMD_TOGGLE_VISIBLE);
        let expected = Notification {
            title: "封面已更新".into(),
            message: "来自本地文件".into(),
            command: CMD_TOGGLE_VISIBLE,
        };
        assert_eq!(take_notification(), Some(expected));
        assert_eq!(take_notification(), None);
    }

    #[test]
    fn balloon_text_is_bounded_by_native_buffers() {
        let mut title = [0u16; 4];
        copy_wide(&mut title, "Hello");
        assert_eq!(&title, &[u16::from(b'H'), u16::from(b'e'), u16::from(b'l'), 0]);
        let mut body = [0u16; 8];
        copy_wide(&mut body, "中文气泡");
        assert_eq!(String::from_utf16_lossy(&body[..4]), "中文气泡");
    }

    #[test]
    fn menu_ids_map_to_spectrum_and_offset_commands() {
        assert_eq!(spectrum_mode_for_id("spectrum-off"), 0);
        assert_eq!(spectrum_mode_for_id("spectrum-pure-or-none"), 2);
        assert_eq!(spectrum_mode_for_id("spectrum-always"), 3);
        assert_eq!(offset_code_for_id("offset--500"), 10);
        assert_eq!(offset_code_for_id("offset--reset"), 14);
        assert_eq!(offset_code_for_id("offset+500"), 13);
        assert_eq!(offset_code_for_id("unknown"), 0);
    }
}
