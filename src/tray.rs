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
pub const CMD_NOTIFICATION: u8 = 49;

pub static TRAY_CMD: AtomicU8 = AtomicU8::new(CMD_NONE);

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
    *PENDING_NOTIFICATION.lock().unwrap() = Some(Notification {
        title: title.to_string(),
        message: message.to_string(),
        command,
    });
}

/// 无点击动作的普通通知。
pub fn notify_info(title: &str, message: &str) {
    notify(title, message, CMD_NONE);
}

/// 取走待展示通知（只取一次）。
pub fn take_notification() -> Option<Notification> {
    PENDING_NOTIFICATION.lock().unwrap().take()
}

/// 菜单勾选态的纯快照，便于设置页/热键同步而不触碰 muda 的 Rc 句柄。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckState {
    pub floating: bool,
    pub translation: bool,
    pub word_scan: bool,
    pub spectrum_mode: u8,
}

/// 从原子量（唯一事实来源）读取当前勾选态。
pub fn checks() -> CheckState {
    use crate::ui;
    CheckState {
        floating: ui::FLOATING_MODE.load(Ordering::SeqCst),
        translation: ui::SHOW_TRANSLATION.load(Ordering::SeqCst),
        word_scan: ui::WORD_SCAN_ON.load(Ordering::SeqCst),
        spectrum_mode: ui::SPECTRUM_MODE.load(Ordering::SeqCst),
    }
}

/// 主线程调用：把给定的勾选态写入原子量并回写菜单。公开的勾选态同步入口。
pub fn sync_checks_from(state: CheckState) {
    use crate::ui;
    ui::FLOATING_MODE.store(state.floating, Ordering::SeqCst);
    ui::SHOW_TRANSLATION.store(state.translation, Ordering::SeqCst);
    ui::WORD_SCAN_ON.store(state.word_scan, Ordering::SeqCst);
    ui::SPECTRUM_MODE.store(state.spectrum_mode.min(3), Ordering::SeqCst);
    sync_checks();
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

/// 取走并清空当前托盘命令。
pub fn take_command() -> u8 {
    TRAY_CMD.swap(CMD_NONE, Ordering::SeqCst)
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
}

/// gpui 轮询循环调用（主线程）：把开关原子量的真值回写到菜单勾选态。
pub fn sync_checks() {
    use crate::ui;
    ITEMS.with(|cell| {
        if let Some(items) = &*cell.borrow() {
            let floating = ui::FLOATING_MODE.load(Ordering::SeqCst);
            let _ = items.mode_taskbar.set_checked(!floating);
            let _ = items.mode_floating.set_checked(floating);
            let _ = items
                .translation
                .set_checked(ui::SHOW_TRANSLATION.load(Ordering::SeqCst));
            let _ = items
                .word_scan
                .set_checked(ui::WORD_SCAN_ON.load(Ordering::SeqCst));
            let mode = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
            for (i, item) in items.spectrum.iter().enumerate() {
                let _ = item.set_checked(i as u8 == mode);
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
            let inside_rect = x >= 1 && x < 31 && y >= 1 && y < 31;
            let inside = inside_rect && (inside_corner || (x >= 7 && x < 25) || (y >= 7 && y < 25));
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
    use crate::ui;

    let icon = tray_icon::Icon::from_rgba(icon_rgba(), 32, 32)?;

    let floating0 = ui::FLOATING_MODE.load(Ordering::SeqCst);
    let mi_taskbar = CheckMenuItem::with_id("mode-taskbar", "任务栏模式", true, !floating0, None);
    let mi_floating = CheckMenuItem::with_id("mode-floating", "浮窗模式", true, floating0, None);
    let mi_smtc_mon = MenuItem::with_id("smtc-monitor", "SMTC 监视器", true, None);
    let mi_spectrum_dbg = MenuItem::with_id("spectrum-debug", "频谱调试", true, None);
    let mi_show_hide = MenuItem::with_id(
        "show-hide",
        "显示/隐藏歌词\tAlt+Shift+D",
        true,
        None,
    );
    let mi_translation = CheckMenuItem::with_id(
        "toggle-translation",
        "开启/关闭翻译\tAlt+Shift+T",
        true,
        ui::SHOW_TRANSLATION.load(Ordering::SeqCst),
        None,
    );
    let mi_word_scan = CheckMenuItem::with_id(
        "toggle-word-scan",
        "开启/关闭逐字扫描\tAlt+Shift+S",
        true,
        ui::WORD_SCAN_ON.load(Ordering::SeqCst),
        None,
    );
    let spectrum_mode0 = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
    let mut spectrum_items = Vec::new();
    let spectrum_sub = Submenu::with_id("show-spectrum", "显示频谱", true);
    for (i, (id, label)) in [
        ("spectrum-off", "无"),
        ("spectrum-pure", "仅纯音乐时"),
        ("spectrum-pure-or-none", "纯音乐或没有找到歌词时"),
        ("spectrum-always", "始终"),
    ]
    .into_iter()
    .enumerate()
    {
        let item = CheckMenuItem::with_id(id, label, true, i as u8 == spectrum_mode0, None);
        spectrum_sub.append(&item)?;
        spectrum_items.push(item);
    }
    let offset_sub = Submenu::with_id("offset", "调整当前歌曲偏移", true);
    for (id, label) in [
        ("offset--500", "提前 0.5 秒"),
        ("offset--100", "提前 0.1 秒"),
        ("offset--reset", "重置偏移"),
        ("offset+100", "延后 0.1 秒"),
        ("offset+500", "延后 0.5 秒"),
    ] {
        let item = MenuItem::with_id(id, label, true, None);
        offset_sub.append(&item)?;
    }
    let mi_settings = MenuItem::with_id("settings", "设置", true, None);
    let mi_exit = MenuItem::with_id("exit", "退出", true, None);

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
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = ev
        {
            TRAY_CMD.store(CMD_TOGGLE_PANEL, Ordering::SeqCst);
        }
    }));

    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("TaskbarLyrics · 桌面歌词工具")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    Ok(tray)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_visible_pixels() {
        let rgba = icon_rgba();
        let opaque = rgba.chunks_exact(4).filter(|p| p[3] > 200).count();
        let white = rgba.chunks_exact(4).filter(|p| p[3] > 200 && p[0] > 200).count();
        println!("opaque px: {opaque}, white px: {white}");
        assert!(opaque > 500, "图标几乎全透明: {opaque}");
        assert!(white > 50, "白色歌词线缺失: {white}");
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
