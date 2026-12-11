//! 全局快捷键：原版 MediaHotkeyCatalog 的 9 个动作 + 固定合理绑定。
//! 用 message-only 窗口接收 WM_HOTKEY；gpui 主线程的消息循环会泵到我们的窗口过程，
//! 过程内直接写托盘命令原子量（与托盘菜单同一通路）。
//! 注册状态与绑定冲突可通过 `status_snapshot` / `conflicting_actions` 读取，
//! 设置页的快捷键页用它们展示“已注册 / 被占用 / 冲突”。绑定本身持久化在
//! `config::Config::hotkey_bindings`，写回后再次调用 `install()` 即热重注册。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use windows::core::{PCWSTR, HSTRING};
use windows::Win32::Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, HWND_MESSAGE, WNDCLASSW, WM_HOTKEY,
};

/// 与 MediaHotkeyAction 一一对应的 9 个动作。
pub use crate::hotkey_bindings::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyRegistrationStatus {
    Invalid,
    Occupied,
    Registered,
}

const STATUS_INVALID: u8 = 0;
const STATUS_OCCUPIED: u8 = 1;
const STATUS_REGISTERED: u8 = 2;

static STATUSES: [AtomicU8; 9] = [const { AtomicU8::new(STATUS_INVALID) }; 9];
static LAST_SPECTRUM_MODE: AtomicU8 = AtomicU8::new(3);

fn set_status(action: MediaHotkeyAction, status: HotkeyRegistrationStatus) {
    let code = match status {
        HotkeyRegistrationStatus::Invalid => STATUS_INVALID,
        HotkeyRegistrationStatus::Occupied => STATUS_OCCUPIED,
        HotkeyRegistrationStatus::Registered => STATUS_REGISTERED,
    };
    STATUSES[(action.id() - 1) as usize].store(code, Ordering::SeqCst);
}

pub fn registration_status(action: MediaHotkeyAction) -> HotkeyRegistrationStatus {
    match STATUSES[(action.id() - 1) as usize].load(Ordering::SeqCst) {
        STATUS_REGISTERED => HotkeyRegistrationStatus::Registered,
        STATUS_OCCUPIED => HotkeyRegistrationStatus::Occupied,
        _ => HotkeyRegistrationStatus::Invalid,
    }
}

/// 设置页可轮询的注册状态快照（9 项，顺序与 `MediaHotkeyAction::ALL` 一致）。
pub fn status_snapshot() -> [(MediaHotkeyAction, HotkeyRegistrationStatus); 9] {
    let mut out = [(MediaHotkeyAction::TogglePlayPause, HotkeyRegistrationStatus::Invalid); 9];
    for (slot, action) in MediaHotkeyAction::ALL.into_iter().enumerate() {
        out[slot] = (action, registration_status(action));
    }
    out
}

/// 当前生效的 9 条绑定（配置写回后由 `install()` 重新注册）。
pub fn active_bindings() -> Vec<(MediaHotkeyAction, HotkeyBinding, String)> {
    let labels = crate::config::peek(|c| c.hotkey_bindings.clone());
    MediaHotkeyAction::ALL
        .into_iter()
        .map(|action| {
            let label = crate::config::hotkey_binding_label(&labels, action.id());
            let binding = parse_binding(&label).unwrap_or_else(|| default_binding(action));
            (action, binding, label)
        })
        .collect()
}

const CLASS_NAME: &str = "tlr-hotkey-msg";
/// 消息窗口只创建一次；后续 `install()` 只换绑定，避免重复注册窗口类。
/// 句柄以 usize 保存，避免 windows-rs HWND（裸指针）无法满足静态 Sync。
static HOTKEY_HWND: OnceLock<usize> = OnceLock::new();

// SAFETY: A window procedure registered for our own class; the system passes a live HWND plus the message words, which are forwarded unchanged to DefWindowProcW after the WM_HOTKEY branch.
unsafe extern "system" fn hotkey_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY && wparam.0 != 0 {
        if let Some(action) = MediaHotkeyAction::from_id(wparam.0 as i32) {
            handle_action(action);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn toggle_atomic(flag: &std::sync::atomic::AtomicBool) -> bool {
    let now = !flag.load(Ordering::SeqCst);
    flag.store(now, Ordering::SeqCst);
    now
}

fn handle_action(action: MediaHotkeyAction) {
    use crate::{tray, playback_state as ui};
    match action {
        // 媒体命令需 ui.rs 轮询循环转给 Smtc（见交付说明的集成点）。
        MediaHotkeyAction::TogglePlayPause => tray::post_command(tray::CMD_MEDIA_TOGGLE),
        MediaHotkeyAction::PreviousTrack => tray::post_command(tray::CMD_MEDIA_PREV),
        MediaHotkeyAction::NextTrack => tray::post_command(tray::CMD_MEDIA_NEXT),
        MediaHotkeyAction::ToggleLyricsVisibility => {
            toggle_atomic(&ui::LYRICS_VISIBLE);
            tray::post_command(tray::CMD_TOGGLE_VISIBLE);
        }
        MediaHotkeyAction::ToggleTranslation => {
            toggle_atomic(&ui::SHOW_TRANSLATION);
            tray::post_command(tray::CMD_TOGGLE_TRANSLATION);
        }
        MediaHotkeyAction::ToggleWordScanning => {
            toggle_atomic(&ui::WORD_SCAN_ON);
            tray::post_command(tray::CMD_TOGGLE_WORD_SCAN);
        }
        // 复用现有偏移命令码 11/12，ui.rs 无需改动即可落盘。
        MediaHotkeyAction::OffsetBackward => tray::post_command(tray::CMD_OFFSET_BACKWARD),
        MediaHotkeyAction::OffsetForward => tray::post_command(tray::CMD_OFFSET_FORWARD),
        MediaHotkeyAction::ToggleSpectrum => {
            let current = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
            let next = if current == 0 {
                LAST_SPECTRUM_MODE.load(Ordering::SeqCst).min(3)
            } else {
                LAST_SPECTRUM_MODE.store(current.min(3), Ordering::SeqCst);
                0
            };
            ui::SPECTRUM_MODE.store(next, Ordering::SeqCst);
            // 20..23 是 ui.rs 现有的频谱命令段，立即持久化并通知重绘。
            tray::post_command(20 + next);
        }
    }
}

pub fn install() -> anyhow::Result<()> {
    let labels = crate::config::peek(|c| c.hotkey_bindings.clone());
    let bindings: Vec<_> = active_bindings().into_iter()
        .filter(|(a, _, label)| binding_enabled(&labels, a.id()) && parse_binding(label).is_some())
        .collect();
    let invalid: Vec<MediaHotkeyAction> = MediaHotkeyAction::ALL
        .into_iter()
        .filter(|action| {
            labels
                .get(&action.id().to_string())
                .is_some_and(|label| parse_binding(label).is_none())
        })
        .collect();
    let conflicts = conflicting_actions(
        &bindings.iter().map(|(a, b, _)| (*a, *b)).collect::<Vec<_>>(),
    );
    let blocked: Vec<MediaHotkeyAction> = invalid
        .into_iter()
        .chain(conflicts.iter().copied())
        .collect();
    for action in MediaHotkeyAction::ALL {
        set_status(action, if blocked.contains(&action) {
            HotkeyRegistrationStatus::Invalid
        } else {
            HotkeyRegistrationStatus::Occupied
        });
    }

    // 消息窗口复用：重注册只 UnregisterHotKey + RegisterHotKey，不重复建窗口。
    let hwnd = if let Some(raw) = HOTKEY_HWND.get() {
        HWND(*raw as *mut std::ffi::c_void)
    } else {
        // SAFETY: The block registers a class from a fully initialized stack WNDCLASSW and creates one message-only window, and every pointer handed to Win32 points at locals or statics that outlive each call.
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
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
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
            let _ = HOTKEY_HWND.set(hwnd.0 as usize);
            hwnd
        }
    };

    // SAFETY: hwnd is the message window created or cached just above and lives for the process lifetime, so UnregisterHotKey and RegisterHotKey always receive a valid handle and take only scalar arguments.
    unsafe {
        for action in MediaHotkeyAction::ALL {
            let _ = UnregisterHotKey(Some(hwnd), action.id());
        }
        for (action, binding, label) in bindings {
            if blocked.contains(&action) { continue; }
            match register(hwnd, action, binding) {
                Ok(()) => set_status(action, HotkeyRegistrationStatus::Registered),
                Err(error) => {
                    set_status(action, HotkeyRegistrationStatus::Occupied);
                    eprintln!("hotkey {} ({label}) not registered: {error}", action.display_name());
                }
            }
        }
    }
    Ok(())
}

fn register(hwnd: HWND, action: MediaHotkeyAction, binding: HotkeyBinding) -> anyhow::Result<()> {
    // SAFETY: hwnd is the caller's live message window and the id, modifiers and virtual key are plain integers, so RegisterHotKey only records process-wide state and errors become anyhow errors via map_err.
    unsafe {
        RegisterHotKey(
            Some(hwnd),
            action.id(),
            HOT_KEY_MODIFIERS(binding.modifiers | modifiers::NOREPEAT),
            binding.virtual_key,
        )
        .map_err(|e| anyhow::anyhow!("RegisterHotKey {} failed: {e}", action.display_name()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bindings_have_unique_ids_and_virtual_keys() {
        assert_eq!(MediaHotkeyAction::ALL.len(), 9);
        let mut ids = std::collections::HashSet::new();
        for action in MediaHotkeyAction::ALL {
            assert!(ids.insert(action.id()));
            assert_eq!(MediaHotkeyAction::from_id(action.id()), Some(action));
        }
        assert!(default_conflicts().is_empty());
    }

    #[test]
    fn conflict_detection_finds_duplicate_bindings() {
        let bindings = [
            (MediaHotkeyAction::ToggleTranslation, HotkeyBinding::alt_shift(0x54)),
            (MediaHotkeyAction::ToggleWordScanning, HotkeyBinding::alt_shift(0x54)),
        ];
        assert_eq!(
            conflicting_actions(&bindings),
            vec![MediaHotkeyAction::ToggleTranslation, MediaHotkeyAction::ToggleWordScanning]
        );
    }

    #[test]
    fn binding_parser_accepts_fixed_bindings() {
        for (_, binding, label) in default_bindings() {
            assert_eq!(parse_binding(label), Some(binding), "binding label: {label}");
        }
        assert_eq!(parse_binding("Alt+Shift+9"), Some(HotkeyBinding::alt_shift(u32::from(b'9'))));
        assert_eq!(parse_binding("Alt"), None);
    }

    #[test]
    fn binding_label_is_parseable_and_canonical() {
        let binding = parse_binding("ctrl+alt+k").unwrap();
        assert_eq!(binding_label(binding), "Ctrl+Alt+K");
        assert_eq!(parse_binding(&binding_label(binding)), Some(binding));
    }
}
