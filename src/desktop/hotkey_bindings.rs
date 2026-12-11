//! Binding definitions, labels and validation without native registration.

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
                    key = Some(u32::from(bytes[0]));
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
#[cfg(test)]
pub fn default_conflicts() -> Vec<MediaHotkeyAction> {
    conflicting_actions(
        &default_bindings()
            .into_iter()
            .map(|(action, binding, _)| (action, binding))
            .collect::<Vec<_>>(),
    )
}

pub fn binding_enabled(labels: &std::collections::BTreeMap<String, String>, id: i32) -> bool {
    labels.get("__global_enabled__").is_none_or(|v| v != "0")
        && labels.get(&format!("__enabled_{id}__")).is_none_or(|v| v != "0")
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

