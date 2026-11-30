//! 托盘图标与托盘菜单（1:1 对齐原版菜单项）。
//! 菜单点击经原子量转交 gpui 轮询循环执行；勾选状态由托盘线程直接更新。

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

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

pub static TRAY_CMD: AtomicU8 = AtomicU8::new(CMD_NONE);
pub static TRANSLATION_ON: AtomicBool = AtomicBool::new(true);
pub static WORD_SCAN_ON: AtomicBool = AtomicBool::new(true);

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
    let icon = tray_icon::Icon::from_rgba(icon_rgba(), 32, 32)?;

    let mi_taskbar =
        CheckMenuItem::with_id("mode-taskbar", "任务栏模式", true, true, None);
    let mi_floating =
        CheckMenuItem::with_id("mode-floating", "浮窗模式", false, true, None);
    let mi_smtc_mon = MenuItem::with_id("smtc-monitor", "SMTC 监视器", false, None);
    let mi_spectrum_dbg =
        MenuItem::with_id("spectrum-debug", "频谱调试", false, None);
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
        true,
        None,
    );
    let mi_word_scan = CheckMenuItem::with_id(
        "toggle-word-scan",
        "开启/关闭逐字扫描\tAlt+Shift+S",
        true,
        true,
        None,
    );
    let spectrum_sub = Submenu::with_id("show-spectrum", "显示频谱", true);
    for (id, label) in [
        ("spectrum-off", "无"),
        ("spectrum-pure", "仅纯音乐时"),
        ("spectrum-pure-or-none", "纯音乐或没有找到歌词时"),
        ("spectrum-always", "始终"),
    ] {
        let item = CheckMenuItem::with_id(id, label, id == "spectrum-off", false, None);
        spectrum_sub.append(&item)?;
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

    MenuEvent::set_event_handler(Some(Arc::new(|ev: MenuEvent| match ev.id().as_ref() {
        "show-hide" => {
            TRAY_CMD.store(CMD_TOGGLE_VISIBLE, Ordering::SeqCst);
        }
        // 注意：muda 菜单项是 Rc（不跨线程），勾选态同步交给 gpui 侧处理不了——
        // 菜单勾选显示初值，实际开关状态以设置原子量为准
        "toggle-translation" => {
            let now = !TRANSLATION_ON.load(Ordering::SeqCst);
            TRANSLATION_ON.store(now, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TOGGLE_TRANSLATION, Ordering::SeqCst);
        }
        "toggle-word-scan" => {
            let now = !WORD_SCAN_ON.load(Ordering::SeqCst);
            WORD_SCAN_ON.store(now, Ordering::SeqCst);
            TRAY_CMD.store(CMD_TOGGLE_WORD_SCAN, Ordering::SeqCst);
        }
        "settings" => TRAY_CMD.store(CMD_OPEN_SETTINGS, Ordering::SeqCst),
        "exit" => TRAY_CMD.store(CMD_EXIT, Ordering::SeqCst),
        "mode-taskbar" => TRAY_CMD.store(CMD_TASKBAR_MODE, Ordering::SeqCst),
        "mode-floating" => TRAY_CMD.store(CMD_FLOATING_MODE, Ordering::SeqCst),
        id if id.starts_with("offset") => {
            let code = match id {
                "offset--500" => 10u8,
                "offset--100" => 11,
                "offset--reset" => 14,
                "offset+100" => 12,
                "offset+500" => 13,
                _ => 0,
            };
            if code != 0 {
                TRAY_CMD.store(code, Ordering::SeqCst);
            }
        }
        _ => {}
    })));

    TrayIconEvent::set_event_handler(Some(|ev: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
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
}
