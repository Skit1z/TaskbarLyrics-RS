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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaHotkeyAction {
    TogglePlayPause = 1,
    PreviousTrack = 2,
    NextTrack = 3,
    ToggleLyricsVisibility = 4,
    ToggleTranslation = 5,
    ToggleWordScanning = 6,
    OffsetBackward = 7,
    OffsetForward = 8,
    ToggleSpectrum = 9,
}

impl MediaHotkeyAction {
    pub const ALL: [Self; 9] = [
        Self::TogglePlayPause,
        Self::PreviousTrack,
        Self::NextTrack,
        Self::ToggleLyricsVisibility,
        Self::ToggleTranslation,
        Self::ToggleWordScanning,
        Self::OffsetBackward,
        Self::OffsetForward,
        Self::ToggleSpectrum,
    ];

    pub fn id(self) -> i32 { self as i32 }

    pub fn from_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::TogglePlayPause => "播放/暂停",
            Self::PreviousTrack => "上一首",
            Self::NextTrack => "下一首",
            Self::ToggleLyricsVisibility => "显示/隐藏歌词",
            Self::ToggleTranslation => "翻译",
            Self::ToggleWordScanning => "逐字扫描",
            Self::OffsetBackward => "歌词提前 0.1 秒",
            Self::OffsetForward => "歌词延后 0.1 秒",
            Self::ToggleSpectrum => "显示频谱",
        }
    }
}

/// Win32 HOT_KEY_MODIFIERS 位（不含 MOD_NOREPEAT，注册时统一加上）。
pub mod modifiers {
    pub const ALT: u32 = 0x0001;
    pub const CONTROL: u32 = 0x0002;
    pub const SHIFT: u32 = 0x0004;
    pub const NOREPEAT: u32 = 0x4000;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub modifiers: u32,
    pub virtual_key: u32,
}

impl HotkeyBinding {
    pub const fn new(modifiers: u32, virtual_key: u32) -> Self {
        Self { modifiers, virtual_key }
    }
    pub const fn alt_shift(vk: u32) -> Self {
        Self::new(modifiers::ALT | modifiers::SHIFT, vk)
    }
    pub const fn ctrl_alt_shift(vk: u32) -> Self {
        Self::new(modifiers::CONTROL | modifiers::ALT | modifiers::SHIFT, vk)
    }
}

/// 固定默认绑定（对齐原版目录，新增动作取未占用的 Alt+Shift 组合）。
pub fn default_binding(action: MediaHotkeyAction) -> HotkeyBinding {
    match action {
        MediaHotkeyAction::TogglePlayPause => HotkeyBinding::alt_shift(0x50), // P
        MediaHotkeyAction::PreviousTrack => HotkeyBinding::alt_shift(0x25), // Left
        MediaHotkeyAction::NextTrack => HotkeyBinding::alt_shift(0x27), // Right
        MediaHotkeyAction::ToggleLyricsVisibility => HotkeyBinding::alt_shift(0x44), // D (原绑定)
        MediaHotkeyAction::ToggleTranslation => HotkeyBinding::alt_shift(0x54), // T (原绑定)
        MediaHotkeyAction::ToggleWordScanning => HotkeyBinding::alt_shift(0x53), // S (原绑定)
        MediaHotkeyAction::OffsetBackward => HotkeyBinding::ctrl_alt_shift(0x25),
        MediaHotkeyAction::OffsetForward => HotkeyBinding::ctrl_alt_shift(0x27),
        MediaHotkeyAction::ToggleSpectrum => HotkeyBinding::alt_shift(0x46), // F
    }
}

pub fn default_bindings() -> [(MediaHotkeyAction, HotkeyBinding, &'static str); 9] {
    [
        (MediaHotkeyAction::TogglePlayPause, default_binding(MediaHotkeyAction::TogglePlayPause), "Alt+Shift+P"),
        (MediaHotkeyAction::PreviousTrack, default_binding(MediaHotkeyAction::PreviousTrack), "Alt+Shift+Left"),
        (MediaHotkeyAction::NextTrack, default_binding(MediaHotkeyAction::NextTrack), "Alt+Shift+Right"),
        (MediaHotkeyAction::ToggleLyricsVisibility, default_binding(MediaHotkeyAction::ToggleLyricsVisibility), "Alt+Shift+D"),
        (MediaHotkeyAction::ToggleTranslation, default_binding(MediaHotkeyAction::ToggleTranslation), "Alt+Shift+T"),
        (MediaHotkeyAction::ToggleWordScanning, default_binding(MediaHotkeyAction::ToggleWordScanning), "Alt+Shift+S"),
        (MediaHotkeyAction::OffsetBackward, default_binding(MediaHotkeyAction::OffsetBackward), "Ctrl+Alt+Shift+Left"),
        (MediaHotkeyAction::OffsetForward, default_binding(MediaHotkeyAction::OffsetForward), "Ctrl+Alt+Shift+Right"),
        (MediaHotkeyAction::ToggleSpectrum, default_binding(MediaHotkeyAction::ToggleSpectrum), "Alt+Shift+F"),
    ]
}

/// 解析 "Alt+Shift+P" / "Ctrl+Alt+Shift+Left" 这类绑定字符串。
pub fn parse_binding(text: &str) -> Option<HotkeyBinding> {
    let mut mods = 0u32;
    let mut key = None;
    for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        let upper = part.to_uppercase();
        match upper.as_str() {
            "ALT" => mods |= modifiers::ALT,
            "CTRL" | "CONTROL" => mods |= modifiers::CONTROL,
            "SHIFT" => mods |= modifiers::SHIFT,
            "LEFT" => key = Some(0x25),
            "RIGHT" => key = Some(0x27),
            "UP" => key = Some(0x26),
            "DOWN" => key = Some(0x28),
            "SPACE" => key = Some(0x20),
            "HOME" => key = Some(0x24),
            "END" => key = Some(0x23),
            _ => {
                if key.is_some() {
                    return None;
                }
                let bytes = upper.as_bytes();
                if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
                    key = Some(bytes[0] as u32);
                } else {
                    let number = upper.strip_prefix('F')?;
                    let n = number.parse::<u32>().ok()?;
                    if (1..=24).contains(&n) { key = Some(0x70 + n - 1) } else { return None }
                }
            }
        }
    }
    if mods == 0 { None } else { key.map(|vk| HotkeyBinding::new(mods, vk)) }
}

/// 找出绑定冲突的动作（相同 modifiers + 相同 vk）。默认绑定应为空。
pub fn conflicting_actions(bindings: &[(MediaHotkeyAction, HotkeyBinding)]) -> Vec<MediaHotkeyAction> {
    let mut out: Vec<MediaHotkeyAction> = Vec::new();
    for (i, (action, binding)) in bindings.iter().enumerate() {
        for (other_action, other_binding) in bindings.iter().skip(i + 1) {
            if binding == other_binding {
                if !out.contains(action) { out.push(*action); }
                if !out.contains(other_action) { out.push(*other_action); }
            }
        }
    }
    out
}

/// 当前绑定冲突（默认绑定用）。
pub fn default_conflicts() -> Vec<MediaHotkeyAction> {
    conflicting_actions(
        &default_bindings()
            .into_iter()
            .map(|(action, binding, _)| (action, binding))
            .collect::<Vec<_>>(),
    )
}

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

impl HotkeyRegistrationStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Registered => "已注册",
            Self::Occupied => "被占用",
            Self::Invalid => "无效",
        }
    }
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
    use crate::{tray, ui};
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

pub fn binding_enabled(labels: &std::collections::BTreeMap<String, String>, id: i32) -> bool {
    labels.get("__global_enabled__").is_none_or(|v| v != "0")
        && labels.get(&format!("__enabled_{id}__")).is_none_or(|v| v != "0")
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

/// 把绑定格式化为可解析的规范标签（设置页重置按钮也用它）。
pub fn binding_label(binding: HotkeyBinding) -> String {
    let mut parts = Vec::new();
    if binding.modifiers & modifiers::CONTROL != 0 { parts.push("Ctrl"); }
    if binding.modifiers & modifiers::ALT != 0 { parts.push("Alt"); }
    if binding.modifiers & modifiers::SHIFT != 0 { parts.push("Shift"); }
    let key = match binding.virtual_key {
        0x25 => "Left".to_string(),
        0x27 => "Right".to_string(),
        vk => char::from_u32(vk).map(|c| c.to_string()).unwrap_or_else(|| format!("VK({vk:#x})")),
    };
    format!("{}+{}", parts.join("+"), key)
}

fn register(hwnd: HWND, action: MediaHotkeyAction, binding: HotkeyBinding) -> anyhow::Result<()> {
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
        assert_eq!(parse_binding("Alt+Shift+9"), Some(HotkeyBinding::alt_shift(b'9' as u32)));
        assert_eq!(parse_binding("Alt"), None);
    }

    #[test]
    fn binding_label_is_parseable_and_canonical() {
        let binding = parse_binding("ctrl+alt+k").unwrap();
        assert_eq!(binding_label(binding), "Ctrl+Alt+K");
        assert_eq!(parse_binding(&binding_label(binding)), Some(binding));
    }
}
