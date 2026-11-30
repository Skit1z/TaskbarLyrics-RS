//! 全局快捷键：Alt+Shift+D 显示/隐藏歌词、Alt+Shift+T 翻译、Alt+Shift+S 逐字扫描。
//! 用 message-only 窗口接收 WM_HOTKEY；gpui 主线程的消息循环会泵到我们的窗口过程，
//! 过程内直接写托盘命令原子量（与托盘菜单同一通路）。

use std::sync::atomic::Ordering;

use windows::core::{PCWSTR, HSTRING};

use crate::{tray, ui};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, HWND_MESSAGE, MSG, WNDCLASSW, WM_HOTKEY,
    WNDPROC,
};

const HK_SHOW_HIDE: i32 = 1;
const HK_TRANSLATION: i32 = 2;
const HK_WORD_SCAN: i32 = 3;

const CLASS_NAME: &str = "tlr-hotkey-msg";

static mut CLASS_ATOM: u16 = 0;

unsafe extern "system" fn hotkey_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY && wparam.0 != 0 {
        let cmd = match wparam.0 as i32 {
            HK_SHOW_HIDE => {
                let now = !ui::LYRICS_VISIBLE.load(Ordering::SeqCst);
                ui::LYRICS_VISIBLE.store(now, Ordering::SeqCst);
                tray::CMD_TOGGLE_VISIBLE
            }
            HK_TRANSLATION => {
                let now = !ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
                ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
                tray::CMD_TOGGLE_TRANSLATION
            }
            HK_WORD_SCAN => {
                let now = !ui::WORD_SCAN_ON.load(Ordering::SeqCst);
                ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
                tray::CMD_TOGGLE_WORD_SCAN
            }
            _ => tray::CMD_NONE,
        };
        if cmd != tray::CMD_NONE {
            tray::TRAY_CMD.store(cmd, Ordering::SeqCst);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn install() -> anyhow::Result<()> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = HSTRING::from(CLASS_NAME);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hotkey_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let atom = RegisterClassW(&wc);
        if atom == 0 {
            anyhow::bail!("RegisterClassW failed");
        }
        let hwnd = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance.into()),
            None,
        )?;

        register(hwnd, HK_SHOW_HIDE, 0x44)?; // D
        register(hwnd, HK_TRANSLATION, 0x54)?; // T
        register(hwnd, HK_WORD_SCAN, 0x53)?; // S
    }
    Ok(())
}

fn register(hwnd: HWND, id: i32, vk: u32) -> anyhow::Result<()> {
    unsafe {
        RegisterHotKey(Some(hwnd), id, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, vk)
            .map_err(|e| anyhow::anyhow!("RegisterHotKey {id} failed: {e}"))?;
    }
    Ok(())
}
