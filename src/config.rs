//! 配置持久化：%APPDATA%\taskbar-lyrics-rs\config.json
//! 启动时载入并推进各原子量；运行期 `with()` 改字段即自动落盘（小文件，改动只在
//! 用户动作时发生，不会高频写盘）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 歌词匹配页"使用并记住"的单条记忆。
#[derive(Serialize, Deserialize, Clone)]
pub struct LyricOverride {
    /// 归一化匹配键：小写、去空白差异的 "title|artist"
    pub key: String,
    pub song_id: u64,
    /// 展示用 "歌名 - 歌手"
    pub label: String,
}

/// 按曲偏移条目：独立于 config.json 存放于 `%APPDATA%\taskbar-lyrics-rs\track-offsets.json`。
/// 所有时间均为 Unix 毫秒，`offset_ms` 正数提前、负数延后，范围 -5000..=5000、10ms 步进。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackOffsetEntry {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    /// 播放器 AppId（SMTC），对应原版 sourceApp
    #[serde(default)]
    pub source_app: String,
    /// 歌词来源（Netease / Local / None 等）
    #[serde(default)]
    pub lyric_source: String,
    #[serde(default)]
    pub offset_ms: i64,
    #[serde(default)]
    pub duration_seconds: f64,
    #[serde(default)]
    pub updated_at: u64,
}

/// 频谱 23 个可调参数（对齐原版 SpectrumTuningSettings.cs:12-34）。
/// 用枚举把设置页滑杆、频谱引擎与单元测试绑到同一份元数据上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpectrumParam {
    SampleWindow,
    UpdateIntervalMs,
    BarCount,
    MinFrequency,
    MaxFrequency,
    FrequencyDistributionBias,
    PeakInitial,
    PeakDecay,
    PeakFloor,
    PeakCeiling,
    NoiseFloor,
    OutputCurve,
    LowBandGain,
    BandGainStep,
    FrequencyWeightBase,
    FrequencyWeightSlope,
    BackendAttack,
    BackendRelease,
    FrontendRise,
    FrontendFall,
    MinBarHeight,
    BarHeightRange,
    BarOpacity,
}

pub const SPECTRUM_PARAMS: [SpectrumParam; 23] = [
    SpectrumParam::SampleWindow,
    SpectrumParam::UpdateIntervalMs,
    SpectrumParam::BarCount,
    SpectrumParam::MinFrequency,
    SpectrumParam::MaxFrequency,
    SpectrumParam::FrequencyDistributionBias,
    SpectrumParam::PeakInitial,
    SpectrumParam::PeakDecay,
    SpectrumParam::PeakFloor,
    SpectrumParam::PeakCeiling,
    SpectrumParam::NoiseFloor,
    SpectrumParam::OutputCurve,
    SpectrumParam::LowBandGain,
    SpectrumParam::BandGainStep,
    SpectrumParam::FrequencyWeightBase,
    SpectrumParam::FrequencyWeightSlope,
    SpectrumParam::BackendAttack,
    SpectrumParam::BackendRelease,
    SpectrumParam::FrontendRise,
    SpectrumParam::FrontendFall,
    SpectrumParam::MinBarHeight,
    SpectrumParam::BarHeightRange,
    SpectrumParam::BarOpacity,
];

/// 频谱引擎实际使用的（已钳制）参数快照。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectrumTuningParams {
    pub sample_window: i32,
    pub update_interval_ms: i32,
    pub bar_count: u32,
    pub min_frequency: f64,
    pub max_frequency: f64,
    pub frequency_distribution_bias: f64,
    pub peak_initial: f64,
    pub peak_decay: f64,
    pub peak_floor: f64,
    pub peak_ceiling: f64,
    pub noise_floor: f64,
    pub output_curve: f64,
    pub low_band_gain: f64,
    pub band_gain_step: f64,
    pub frequency_weight_base: f64,
    pub frequency_weight_slope: f64,
    pub backend_attack: f64,
    pub backend_release: f64,
    pub frontend_rise: f64,
    pub frontend_fall: f64,
    pub min_bar_height: f64,
    pub bar_height_range: f64,
    pub bar_opacity: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProviderPreference {
    pub source: crate::lyric_source::LyricSource,
    pub enabled: bool,
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PlayerSettings {
    #[serde(default)]
    pub offset_ms: i64,
    #[serde(default)]
    pub providers: Vec<ProviderPreference>,
}
impl PlayerSettings {
    pub fn for_player(key: &str) -> Self {
        use crate::lyric_source::LyricSource;
        // Original PlayerSourceSettings promotes the player's own online provider.
        let own = match key.to_ascii_lowercase().as_str() {"qqmusic" => Some(LyricSource::QqMusic), "netease" => Some(LyricSource::Netease), "kugou" => Some(LyricSource::Kugou), _ => None};
        let mut order = vec![LyricSource::QqMusic, LyricSource::Kugou, LyricSource::Netease, LyricSource::Lrclib];
        if let Some(own) = own {order.retain(|s| *s != own); order.insert(0, own);}
        Self {offset_ms: 0, providers: order.into_iter().map(|source| ProviderPreference {source, enabled: true}).collect()}
    }
    pub fn enabled_sources(&self) -> Vec<crate::lyric_source::LyricSource> {
        self.providers.iter().filter(|p| p.enabled).map(|p| p.source).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateDownloadSource {
    Direct,
    GhProxy,
    GhFast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FloatingWindowLayer { Desktop, Window, Fullscreen }

impl Config {
    pub fn selected_displays_only(&self) -> bool {
        self.selected_displays_only.unwrap_or(!self.selected_display_ids.is_empty())
    }

    pub fn floating_layer(&self) -> FloatingWindowLayer {
        self.floating_window_layer.unwrap_or(if self.force_always_on_top {
            FloatingWindowLayer::Fullscreen
        } else {
            FloatingWindowLayer::Window
        })
    }

    pub fn layout_scale_percent(&self) -> u32 {
        if self.floating_mode {
            self.floating_scale_percent.unwrap_or(self.scale_percent)
        } else {
            self.scale_percent
        }.clamp(25, 300)
    }

    pub fn set_layout_scale_percent(&mut self, scale: u32) {
        if self.floating_mode {
            self.floating_scale_percent = Some(scale);
        } else {
            self.floating_scale_percent.get_or_insert(self.scale_percent);
            self.scale_percent = scale;
        }
    }

    pub fn download_source(&self) -> UpdateDownloadSource {
        self.update_download_source.unwrap_or(if self.update_use_gh_proxy {
            UpdateDownloadSource::GhProxy
        } else {
            UpdateDownloadSource::Direct
        })
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    #[serde(default)]
    pub ui_language: String,
    #[serde(default)]
    pub ignored_update_version: String,
    /// 打开应用时自动检查更新（可在「常规 → 启动与后台」关闭）。
    #[serde(default = "default_true")]
    pub check_updates_on_start: bool,
    #[serde(default = "default_true")]
    pub enable_local_lyrics: bool,
    #[serde(default)]
    pub player_settings: BTreeMap<String, PlayerSettings>,
    #[serde(default)]
    pub player_icons: BTreeMap<String, String>,
    #[serde(default)]
    pub source_enabled: BTreeMap<String, bool>,
    #[serde(default)]
    pub floating_mode: bool,
    #[serde(default)]
    pub floating_locked: bool,
    #[serde(default)]
    pub hide_when_idle: bool,
    /// Explicit display rules; None imports the legacy spectrum_mode setting.
    #[serde(default)]
    pub lyric_policy: Option<LyricPolicy>,
    #[serde(default)]
    pub appearance: Appearance,

    #[serde(default = "default_true")]
    pub lyrics_visible: bool,
    #[serde(default = "default_true")]
    pub show_translation: bool,
    #[serde(default = "default_true")]
    pub word_scan: bool,
    #[serde(default = "default_width")]
    pub overlay_width: i32,
    #[serde(default = "default_scale")]
    pub scale_percent: u32,
    /// Older RS configs shared their scale between the two display modes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_scale_percent: Option<u32>,
    #[serde(default)]
    pub offset_ms: i64,
    #[serde(default = "default_true")]
    pub search_fallback: bool,
    /// 浮窗模式下的手动位置（物理像素 x,y）；None = 默认位
    #[serde(default)]
    pub floating_pos: Option<(i32, i32)>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) floating_display_positions: std::collections::BTreeMap<String, crate::floating_displays::Position>,
    /// 浮窗模式宽度（与任务栏模式的 overlay_width 分开，对齐原版 floatingWidth）
    #[serde(default = "default_floating_width")]
    pub floating_width: i32,
    /// 基础字号（缩放前，原版默认 14，范围 6..96，0.1 步进）
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    /// 基础封面大小（缩放前，原版默认 34，范围 12..200）
    #[serde(default = "default_cover_size")]
    pub cover_size: f32,
    /// 基础封面间距（封面与歌词距离，缩放前，0..240）
    #[serde(default = "default_cover_gap")]
    pub cover_gap: f32,
    /// 基础封面圆角（0..100，不超过封面一半）
    #[serde(default = "default_cover_radius")]
    pub cover_radius: f32,
    /// 显示封面
    #[serde(default = "default_true")]
    pub show_cover: bool,
    /// 单行歌词（只显示当前行）
    #[serde(default)]
    pub single_line: bool,
    /// 使用 gh-proxy 镜像加速 GitHub 更新包下载（失败自动回退直连）
    #[serde(default)]
    pub update_use_gh_proxy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_download_source: Option<UpdateDownloadSource>,
    /// 歌词窗口背景（任务栏嵌入模式）
    #[serde(default)]
    pub show_background: bool,
    /// 背景不透明度 0..1（原版默认 0.55）
    #[serde(default = "default_bg_opacity")]
    pub background_opacity: f32,
    /// 歌词窗口边框
    #[serde(default)]
    pub show_border: bool,
    /// SMTC 来源优先级（AppId 小写关键字，如 "cloudmusic"），靠前优先
    #[serde(default)]
    pub source_order: Vec<String>,
    /// Distinguish an explicit empty selection from legacy defaults.
    #[serde(default)]
    pub source_order_custom: bool,
    #[serde(default)]
    pub custom_sources: BTreeMap<String, String>,
    /// 手动匹配记忆（歌词匹配页）
    #[serde(default)]
    pub lyric_overrides: Vec<LyricOverride>,
    /// 本地歌词目录；None = 默认（文档\TaskbarLyrics）
    #[serde(default)]
    pub local_lyrics_dir: Option<String>,
    /// 频谱显示模式：0=无 1=仅纯音乐时 2=纯音乐或没有找到歌词时 3=始终（托盘"显示频谱"）
    #[serde(default)]
    pub spectrum_mode: u8,
    /// 频谱调节（兼容旧配置字段；bar_count/min/max_frequency 见下方 23 参数）
    #[serde(default = "default_bars")]
    pub spectrum_bars: u32,
    #[serde(default = "default_min_freq")]
    pub spectrum_min_freq: f64,
    #[serde(default = "default_max_freq")]
    pub spectrum_max_freq: f64,

    // ===== 频谱 23 参数（名字/默认值对齐 SpectrumTuningSettings.cs:12-34） =====
    #[serde(default = "default_sample_window")]
    pub sample_window: i32,
    #[serde(default = "default_update_interval_ms")]
    pub update_interval_ms: i32,
    #[serde(default = "default_bars")]
    pub bar_count: u32,
    #[serde(default = "default_min_freq")]
    pub min_frequency: f64,
    #[serde(default = "default_max_freq")]
    pub max_frequency: f64,
    #[serde(default = "default_zero")]
    pub frequency_distribution_bias: f64,
    #[serde(default = "default_peak_initial")]
    pub peak_initial: f64,
    #[serde(default = "default_peak_decay")]
    pub peak_decay: f64,
    #[serde(default = "default_peak_floor")]
    pub peak_floor: f64,
    #[serde(default = "default_peak_ceiling")]
    pub peak_ceiling: f64,
    #[serde(default = "default_zero")]
    pub noise_floor: f64,
    #[serde(default = "default_output_curve")]
    pub output_curve: f64,
    #[serde(default = "default_low_band_gain")]
    pub low_band_gain: f64,
    #[serde(default = "default_band_gain_step")]
    pub band_gain_step: f64,
    #[serde(default = "default_frequency_weight_base")]
    pub frequency_weight_base: f64,
    #[serde(default = "default_frequency_weight_slope")]
    pub frequency_weight_slope: f64,
    #[serde(default = "default_backend_attack")]
    pub backend_attack: f64,
    #[serde(default = "default_backend_release")]
    pub backend_release: f64,
    #[serde(default = "default_frontend_rise")]
    pub frontend_rise: f64,
    #[serde(default = "default_frontend_fall")]
    pub frontend_fall: f64,
    #[serde(default = "default_min_bar_height")]
    pub min_bar_height: f64,
    #[serde(default = "default_bar_height_range")]
    pub bar_height_range: f64,
    #[serde(default = "default_bar_opacity")]
    pub bar_opacity: f64,

    // ===== 文字 / 字体 / 色板 / 主题 =====
    /// 歌词字体家族（原版默认随包 Source Han Sans SC）
    #[serde(default = "default_font_family")]
    pub font_family: String,
    /// 歌词字重：Light / Normal / Medium / SemiBold / Bold
    #[serde(default = "default_font_weight")]
    pub font_weight: String,
    /// 前景色模式：System / Background / Dark / Light / Custom
    #[serde(default = "default_foreground_color_mode")]
    pub foreground_color_mode: String,
    /// 自定义前景色（ARGB 十六进制，原版默认 #FFFFFFFF）
    #[serde(default = "default_foreground_color")]
    pub foreground_color: String,
    /// 色板预设（原版设置页预设色）
    #[serde(default = "default_color_palette")]
    pub color_palette: Vec<String>,
    /// 当前色板名（不影响自定义前景色）
    #[serde(default = "default_palette_name")]
    pub color_palette_name: String,
    /// 工具窗口主题：System / Light / Dark
    #[serde(default = "default_tool_window_theme")]
    pub tool_window_theme: String,
    /// 全局快捷键绑定：key 为 `MediaHotkeyAction::id()` 的字符串形式（"1".."9"），
    /// value 为 "Alt+Shift+D" 这类可被 `hotkeys::parse_binding` 解析的标签。
    /// 缺省/非法项在读取时回落到 `hotkeys::default_binding`。
    #[serde(default = "default_hotkey_bindings")]
    pub hotkey_bindings: BTreeMap<String, String>,

    // ===== 控制面板触发 =====
    #[serde(default = "default_true")]
    pub enable_control_panel: bool,
    /// Click / Hover
    #[serde(default = "default_trigger_method")]
    pub control_panel_trigger_method: String,
    #[serde(default = "default_true")]
    pub control_panel_trigger_cover: bool,
    #[serde(default)]
    pub control_panel_trigger_lyrics: bool,
    #[serde(default = "default_true")]
    pub enable_floating_control_panel: bool,
    #[serde(default)]
    pub show_floating_background: bool,
    #[serde(default)]
    pub floating_window_layer: Option<FloatingWindowLayer>,
    #[serde(default = "default_floating_blur")]
    pub floating_panel_blur: f32,
    #[serde(default = "default_floating_brightness")]
    pub floating_panel_brightness: f32,
    #[serde(default = "default_floating_opacity")]
    pub floating_panel_opacity: f32,
    #[serde(default = "default_true")]
    pub force_always_on_top: bool,
    #[serde(default = "default_true")]
    pub taskbar_avoidance_enabled: bool,

    // ===== 显示器选择 / 按曲偏移 =====
    /// 空 = 跟随系统（全部显示器）；非空 = 仅在列出的显示器上显示
    #[serde(default)]
    pub selected_display_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_displays_only: Option<bool>,
    /// 按曲偏移镜像（权威存储见 track-offsets.json）
    #[serde(default)]
    pub track_offsets: Vec<TrackOffsetEntry>,
}

fn default_true() -> bool {
    true
}
fn default_width() -> i32 {
    420
}
pub(crate) fn default_floating_width() -> i32 { 420 }

fn default_floating_blur() -> f32 { 32.0 }
fn default_floating_brightness() -> f32 { 0.25 }
fn default_floating_opacity() -> f32 { 0.55 }

fn default_scale() -> u32 {
    100
}
fn default_bars() -> u32 {
    32
}
fn default_min_freq() -> f64 {
    28.0
}
fn default_max_freq() -> f64 {
    4000.0
}
fn default_font_size() -> f32 {
    14.0
}
fn default_cover_size() -> f32 {
    34.0
}
fn default_cover_gap() -> f32 {
    8.0
}
fn default_cover_radius() -> f32 {
    6.0
}
fn default_bg_opacity() -> f32 {
    0.55
}

/// 为频谱与外观字段生成 serde(default) 函数，避免 30 个样板函数。
macro_rules! default_fn {
    ($name:ident, $ty:ty, $value:expr) => {
        fn $name() -> $ty {
            $value
        }
    };
}
default_fn!(default_zero, f64, 0.0);
default_fn!(default_sample_window, i32, 2048);
default_fn!(default_update_interval_ms, i32, 16);
default_fn!(default_peak_initial, f64, 0.06);
default_fn!(default_peak_decay, f64, 0.85);
default_fn!(default_peak_floor, f64, 0.012);
default_fn!(default_peak_ceiling, f64, 0.8);
default_fn!(default_output_curve, f64, 1.5);
default_fn!(default_low_band_gain, f64, 1.2);
default_fn!(default_band_gain_step, f64, 0.05);
default_fn!(default_frequency_weight_base, f64, 0.92);
default_fn!(default_frequency_weight_slope, f64, 0.01);
default_fn!(default_backend_attack, f64, 0.86);
default_fn!(default_backend_release, f64, 0.48);
default_fn!(default_frontend_rise, f64, 0.70);
default_fn!(default_frontend_fall, f64, 0.35);
default_fn!(default_min_bar_height, f64, 6.0);
default_fn!(default_bar_height_range, f64, 26.0);
default_fn!(default_bar_opacity, f64, 0.8);
default_fn!(default_font_family, String, "Source Han Sans SC".to_string());
default_fn!(default_font_weight, String, "Bold".to_string());
default_fn!(default_foreground_color_mode, String, "System".to_string());
default_fn!(default_foreground_color, String, "#FFFFFFFF".to_string());
default_fn!(
    default_color_palette,
    Vec<String>,
    vec![
        "#FFFFFF".into(),
        "#A1A1AA".into(),
        "#18181B".into(),
        "#EF4444".into(),
        "#F97316".into(),
        "#EAB308".into(),
        "#22C55E".into(),
        "#06B6D4".into(),
        "#3B82F6".into(),
        "#A855F7".into(),
    ]
);
default_fn!(default_palette_name, String, "默认".to_string());
default_fn!(default_tool_window_theme, String, "Dark".to_string());
default_fn!(default_trigger_method, String, "Click".to_string());

/// 默认绑定表由 hotkeys.rs 的 9 个动作生成，避免两处硬编码漂移。
fn default_hotkey_bindings() -> BTreeMap<String, String> {
    crate::hotkey_bindings::default_bindings()
        .into_iter()
        .map(|(action, _, label)| (action.id().to_string(), label.to_string()))
        .collect()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LyricPolicy {
    pub primary: u8, // 0 lyrics, 1 spectrum, 2 text
    pub searching: u8, // 0 fixed text, 1 spectrum, 2 metadata, 3 hidden
    pub instrumental: u8,
    pub not_found: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LyricResolveInputs {
    pub searching: bool,
    pub instrumental: bool,
    pub has_lyrics: bool,
}

impl LyricPolicy {
    /// None means a synced lyric line; Some is a fallback rule.
    pub fn resolve(self, inputs: LyricResolveInputs) -> Option<u8> {
        let LyricResolveInputs { searching, instrumental, has_lyrics } = inputs;
        match self.primary {
            1 => Some(1), 2 => Some(2),
            _ if searching => Some(self.searching),
            _ if instrumental => Some(self.instrumental),
            _ if !has_lyrics => Some(self.not_found),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub x_anchor: i32,
    pub y_anchor: i32,
    pub blur: i32,
    pub brightness: i32,
    pub opacity: i32,
    pub alignment: String,
    pub cover_position: String,
    pub text_shadow: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self { x_anchor: 0, y_anchor: 50, blur: 24, brightness: 20, opacity: 65,
            alignment: "Left".into(), cover_position: "Left".into(), text_shadow: false }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ui_language: String::new(),
            ignored_update_version: String::new(),
            check_updates_on_start: true,
            enable_local_lyrics: true,
            player_settings: BTreeMap::new(),
            player_icons: BTreeMap::new(),
            source_enabled: BTreeMap::new(),
            floating_mode: false,
            floating_locked: false,
            hide_when_idle: false,
            lyric_policy: None,
            appearance: Appearance::default(),
            lyrics_visible: true,
            show_translation: true,
            word_scan: true,
            overlay_width: default_width(),
            scale_percent: default_scale(),
            floating_scale_percent: None,
            offset_ms: 0,
            search_fallback: true,
            floating_pos: None,
            floating_display_positions: Default::default(),
            floating_width: default_floating_width(),
            font_size: default_font_size(),
            cover_size: default_cover_size(),
            cover_gap: default_cover_gap(),
            cover_radius: default_cover_radius(),
            show_cover: true,
            single_line: false,
            update_use_gh_proxy: false,
            update_download_source: None,
            show_background: false,
            background_opacity: default_bg_opacity(),
            show_border: false,
            source_order: Vec::new(),
            source_order_custom: false,
            custom_sources: BTreeMap::new(),
            lyric_overrides: Vec::new(),
            local_lyrics_dir: None,
            spectrum_mode: 0,
            spectrum_bars: default_bars(),
            spectrum_min_freq: default_min_freq(),
            spectrum_max_freq: default_max_freq(),
            sample_window: default_sample_window(),
            update_interval_ms: default_update_interval_ms(),
            bar_count: default_bars(),
            min_frequency: default_min_freq(),
            max_frequency: default_max_freq(),
            frequency_distribution_bias: default_zero(),
            peak_initial: default_peak_initial(),
            peak_decay: default_peak_decay(),
            peak_floor: default_peak_floor(),
            peak_ceiling: default_peak_ceiling(),
            noise_floor: default_zero(),
            output_curve: default_output_curve(),
            low_band_gain: default_low_band_gain(),
            band_gain_step: default_band_gain_step(),
            frequency_weight_base: default_frequency_weight_base(),
            frequency_weight_slope: default_frequency_weight_slope(),
            backend_attack: default_backend_attack(),
            backend_release: default_backend_release(),
            frontend_rise: default_frontend_rise(),
            frontend_fall: default_frontend_fall(),
            min_bar_height: default_min_bar_height(),
            bar_height_range: default_bar_height_range(),
            bar_opacity: default_bar_opacity(),
            font_family: default_font_family(),
            font_weight: default_font_weight(),
            foreground_color_mode: default_foreground_color_mode(),
            foreground_color: default_foreground_color(),
            color_palette: default_color_palette(),
            color_palette_name: default_palette_name(),
            tool_window_theme: default_tool_window_theme(),
            hotkey_bindings: default_hotkey_bindings(),
            enable_control_panel: default_true(),
            control_panel_trigger_method: default_trigger_method(),
            control_panel_trigger_cover: default_true(),
            control_panel_trigger_lyrics: false,
            enable_floating_control_panel: default_true(),
            show_floating_background: false,
            floating_window_layer: None,
            floating_panel_blur: default_floating_blur(),
            floating_panel_brightness: default_floating_brightness(),
            floating_panel_opacity: default_floating_opacity(),
            force_always_on_top: default_true(),
            taskbar_avoidance_enabled: default_true(),
            selected_display_ids: Vec::new(),
            selected_displays_only: None,
            track_offsets: Vec::new(),
        }
    }
}

impl Config {
    pub fn player_key(&self, app: &str) -> String {
        self.custom_sources.keys().find(|key| key.eq_ignore_ascii_case(app)).cloned()
            .unwrap_or_else(|| crate::player_identity::normalize_source(app))
    }
    pub fn player_preferences(&self, app: &str) -> PlayerSettings {
        let key = self.player_key(app);
        let mut settings = self.player_settings.get(&key).cloned().unwrap_or_else(|| PlayerSettings::for_player(&key));
        if settings.providers.len() != 4 || crate::lyric_source::LyricSource::ALL.iter().any(|source| settings.providers.iter().filter(|p| p.source == *source).count() != 1) {
            settings.providers = PlayerSettings::for_player(&key).providers;
        }
        settings.offset_ms = settings.offset_ms.clamp(-5000, 5000);
        settings
    }
    pub fn source_keys(&self) -> Vec<String> {
        let mut keys = self.source_order.clone();
        for key in crate::player_identity::BUILT_IN_SOURCES.iter().map(|s| s.to_string()).chain(self.custom_sources.keys().cloned()) {
            if !keys.iter().any(|v| v.eq_ignore_ascii_case(&key)) { keys.push(key); }
        }
        keys
    }
    pub fn source_is_enabled(&self, key: &str) -> bool {
        self.source_enabled.get(key).copied().unwrap_or_else(|| {
            if self.source_order_custom || !self.source_order.is_empty() {
                self.source_order.iter().any(|v| v.eq_ignore_ascii_case(key))
            } else { !key.eq_ignore_ascii_case("Browser") }
        })
    }
    pub fn materialize_sources(&mut self) {
        let keys = self.source_keys();
        for key in &keys {let on = self.source_is_enabled(key); self.source_enabled.insert(key.clone(), on);}
        self.source_order = keys;
        self.source_order_custom = true;
    }
    pub fn effective_source_order(&self) -> Vec<String> {
        self.source_keys().into_iter().filter(|key| self.source_is_enabled(key)).collect()
    }
    /// 归一化匹配键：小写、把全半角/多余空白折成单空格。
    pub fn override_key(title: &str, artist: &str) -> String {
        fn norm(s: &str) -> String {
            s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
        }
        format!("{}|{}", norm(title), norm(artist))
    }

    pub fn override_for(&self, title: &str, artist: &str) -> Option<&LyricOverride> {
        let key = Self::override_key(title, artist);
        self.lyric_overrides.iter().find(|o| o.key == key)
    }

    /// 按曲偏移的归一化键：标题|歌手|播放器（与歌词匹配键分开，避免跨播放器串偏移）。
    pub fn track_key(title: &str, artist: &str, source_app: &str) -> String {
        fn norm(s: &str) -> String {
            s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
        }
        format!("{}|{}|{}", norm(title), norm(artist), norm(source_app))
    }

    pub fn lyric_offset_key(title: &str, artist: &str, source_app: &str, lyric_source: &str) -> String {
        if lyric_source.is_empty() {Self::track_key(title, artist, source_app)}
        else {format!("{}|{}", Self::track_key(title, artist, source_app), lyric_source.to_ascii_lowercase())}
    }

    /// 原版 NormalizeControlPanelTriggers：至少保留一个可触发区域。
    pub fn normalize_control_panel_triggers(&mut self) {
        if self.control_panel_trigger_method != "Hover" {
            self.control_panel_trigger_method = "Click".into();
        }
        if !self.control_panel_trigger_lyrics
            && (!self.control_panel_trigger_cover || !self.show_cover)
        {
            if self.show_cover {
                self.control_panel_trigger_cover = true;
            } else {
                self.control_panel_trigger_lyrics = true;
            }
        }
    }
}

// ===== 颜色 / 热键 / 主题：供设置页与渲染层共用的纯函数 =====

/// 校验并规范化 `#RGB` / `#RRGGBB` / `#AARRGGBB`，返回统一的 `#AARRGGBB`。
/// 渲染层 `ui::parse_hex_color` 只接受 6/8 位，写回统一格式后可直接消费。
pub fn normalize_hex_color(input: &str) -> Option<String> {
    let hex = input.trim().trim_start_matches('#');
    let expanded = match hex.len() {
        3 => hex
            .chars()
            .map(|c| c.to_string().repeat(2))
            .collect::<String>(),
        6 => hex.to_string(),
        8 => hex.to_string(),
        _ => return None,
    };
    if !expanded.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let argb = match hex.len() {
        3 => format!("FF{expanded}"),
        6 => format!("FF{expanded}"),
        _ => expanded,
    };
    Some(format!("#{}", argb.to_ascii_uppercase()))
}

/// 主题字符串 → 实际明暗。`System` 或未识别值跟随系统。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolTheme {
    Light,
    Dark,
}

/// 系统当前主题，由系统主题探测（`system_uses_light_theme()`）的布尔结果映射而来。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemTheme {
    Light,
    Dark,
}

impl From<bool> for SystemTheme {
    // ohmyrust:allow RAW_BOOL_PARAM reason="From<bool> 是 std From trait 要求的签名，bool 在此一次性映射为 SystemTheme"
    fn from(light: bool) -> Self {
        if light { Self::Light } else { Self::Dark }
    }
}

pub fn resolve_tool_window_theme(theme: &str, system_theme: SystemTheme) -> ToolTheme {
    if theme.trim().eq_ignore_ascii_case("light") {
        return ToolTheme::Light;
    }
    if theme.trim().eq_ignore_ascii_case("dark") {
        return ToolTheme::Dark;
    }
    match system_theme {
        SystemTheme::Light => ToolTheme::Light,
        SystemTheme::Dark => ToolTheme::Dark,
    }
}

/// 取某个动作的绑定标签；配置缺失时回落到 hotkeys.rs 的默认标签。
pub fn hotkey_binding_label(bindings: &BTreeMap<String, String>, action_id: i32) -> String {
    bindings
        .get(&action_id.to_string())
        .cloned()
        .unwrap_or_else(|| {
            crate::hotkey_bindings::MediaHotkeyAction::from_id(action_id)
                .map(|a| {
                    crate::hotkey_bindings::default_bindings()
                        .into_iter()
                        .find(|(action, _, _)| *action == a)
                        .map(|(_, _, label)| label.to_string())
                        .unwrap_or_default()
                })
                .unwrap_or_default()
        })
}

/// 从配置表构造 (动作, 绑定) 列表；非法标签按默认绑定处理。
/// 与 `hotkeys::conflicting_actions` 配合即可在设置页显示冲突。
pub fn resolved_hotkey_bindings(
    bindings: &BTreeMap<String, String>,
) -> Vec<(crate::hotkey_bindings::MediaHotkeyAction, crate::hotkey_bindings::HotkeyBinding)> {
    crate::hotkey_bindings::MediaHotkeyAction::ALL
        .into_iter()
        .filter_map(|action| {
            if !crate::hotkey_bindings::binding_enabled(bindings, action.id()) { return None; }
            let binding = bindings
                .get(&action.id().to_string())
                .and_then(|label| crate::hotkey_bindings::parse_binding(label))
                .or_else(|| (!bindings.contains_key(&action.id().to_string())).then(|| crate::hotkey_bindings::default_binding(action)))?;
            Some((action, binding))
        })
        .collect()
}

/// 写回前校验：合法且不与其它动作冲突时更新一条绑定。
pub fn set_hotkey_binding(bindings: &mut BTreeMap<String, String>, action_id: i32, label: &str) -> bool {
    let Some(action) = crate::hotkey_bindings::MediaHotkeyAction::from_id(action_id) else {
        return false;
    };
    let Some(binding) = crate::hotkey_bindings::parse_binding(label) else {
        return false;
    };
    let mut candidate = bindings.clone();
    candidate.insert(action_id.to_string(), crate::hotkey_bindings::binding_label(binding));
    let before = crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(bindings));
    let after = crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(&candidate));
    // 允许"修复"冲突（改后本动作不再冲突、总冲突数不增），但拒绝制造新冲突。
    if after.contains(&action) || after.len() > before.len() {
        return false;
    }
    *bindings = candidate;
    true
}

// ===== 频谱 23 参数的元数据、钳制与写回 =====

impl SpectrumParam {
    /// 设置页显示名（与原版 SpectrumTuningWindow 的分组一致）。
    pub fn label(self) -> &'static str {
        match self {
            Self::SampleWindow => "采样窗口",
            Self::UpdateIntervalMs => "刷新间隔",
            Self::BarCount => "条数",
            Self::MinFrequency => "最低频率",
            Self::MaxFrequency => "最高频率",
            Self::FrequencyDistributionBias => "频率分布偏置",
            Self::PeakInitial => "初始峰值",
            Self::PeakDecay => "峰值衰减",
            Self::PeakFloor => "峰值下限",
            Self::PeakCeiling => "峰值上限",
            Self::NoiseFloor => "噪声门",
            Self::OutputCurve => "输出曲线",
            Self::LowBandGain => "低频增益",
            Self::BandGainStep => "频带增益步进",
            Self::FrequencyWeightBase => "频率权重基数",
            Self::FrequencyWeightSlope => "频率权重斜率",
            Self::BackendAttack => "后端攻击",
            Self::BackendRelease => "后端释放",
            Self::FrontendRise => "前端上升",
            Self::FrontendFall => "前端回落",
            Self::MinBarHeight => "最小条高",
            Self::BarHeightRange => "条高范围",
            Self::BarOpacity => "条不透明度",
        }
    }

    /// 分组标题：采集 / 频带 / 峰值与曲线 / 平滑 / 视觉。
    pub fn group(self) -> &'static str {
        match self {
            Self::SampleWindow | Self::UpdateIntervalMs | Self::BarCount
            | Self::MinFrequency | Self::MaxFrequency | Self::FrequencyDistributionBias => "采集与频带",
            Self::PeakInitial | Self::PeakDecay | Self::PeakFloor | Self::PeakCeiling
            | Self::NoiseFloor | Self::OutputCurve | Self::LowBandGain | Self::BandGainStep
            | Self::FrequencyWeightBase | Self::FrequencyWeightSlope => "峰值与曲线",
            Self::BackendAttack | Self::BackendRelease | Self::FrontendRise | Self::FrontendFall => "攻击与释放",
            Self::MinBarHeight | Self::BarHeightRange | Self::BarOpacity => "视觉呈现",
        }
    }

    /// (最小值, 最大值, 步进)，对齐 SystemAudioSpectrumService.ApplyTuning 的钳制范围。
    pub fn range(self) -> (f64, f64, f64) {
        match self {
            Self::SampleWindow => (512.0, 2048.0, 512.0),
            Self::UpdateIntervalMs => (16.0, 100.0, 1.0),
            Self::BarCount => (8.0, 32.0, 1.0),
            Self::MinFrequency => (20.0, 19999.0, 1.0),
            Self::MaxFrequency => (21.0, 20000.0, 10.0),
            Self::FrequencyDistributionBias => (-1.0, 1.0, 0.05),
            Self::PeakInitial => (0.004, 0.2, 0.002),
            Self::PeakDecay => (0.85, 0.995, 0.005),
            Self::PeakFloor => (0.003, 0.08, 0.001),
            Self::PeakCeiling => (0.003, 1.0, 0.01),
            Self::NoiseFloor => (0.0, 0.25, 0.005),
            Self::OutputCurve => (0.25, 1.5, 0.05),
            Self::LowBandGain => (0.2, 4.0, 0.05),
            Self::BandGainStep => (-0.05, 0.12, 0.005),
            Self::FrequencyWeightBase => (0.2, 2.5, 0.05),
            Self::FrequencyWeightSlope => (-0.1, 0.2, 0.005),
            Self::BackendAttack => (0.05, 1.0, 0.01),
            Self::BackendRelease => (0.02, 1.0, 0.01),
            Self::FrontendRise => (0.02, 1.0, 0.01),
            Self::FrontendFall => (0.02, 1.0, 0.01),
            Self::MinBarHeight => (0.0, 64.0, 1.0),
            Self::BarHeightRange => (0.0, 200.0, 1.0),
            Self::BarOpacity => (0.0, 1.0, 0.05),
        }
    }

    /// 原版默认值（供"恢复默认"与"修改过的参数"标记使用）。
    pub fn default_value(self) -> f64 {
        let d = Config::default();
        self.value(&d)
    }

    /// 从配置读取（不做钳制，钳制在 `clamp_spectrum`）。
    pub fn value(self, cfg: &Config) -> f64 {
        match self {
            Self::SampleWindow => f64::from(cfg.sample_window),
            Self::UpdateIntervalMs => f64::from(cfg.update_interval_ms),
            Self::BarCount => f64::from(cfg.bar_count),
            Self::MinFrequency => cfg.min_frequency,
            Self::MaxFrequency => cfg.max_frequency,
            Self::FrequencyDistributionBias => cfg.frequency_distribution_bias,
            Self::PeakInitial => cfg.peak_initial,
            Self::PeakDecay => cfg.peak_decay,
            Self::PeakFloor => cfg.peak_floor,
            Self::PeakCeiling => cfg.peak_ceiling,
            Self::NoiseFloor => cfg.noise_floor,
            Self::OutputCurve => cfg.output_curve,
            Self::LowBandGain => cfg.low_band_gain,
            Self::BandGainStep => cfg.band_gain_step,
            Self::FrequencyWeightBase => cfg.frequency_weight_base,
            Self::FrequencyWeightSlope => cfg.frequency_weight_slope,
            Self::BackendAttack => cfg.backend_attack,
            Self::BackendRelease => cfg.backend_release,
            Self::FrontendRise => cfg.frontend_rise,
            Self::FrontendFall => cfg.frontend_fall,
            Self::MinBarHeight => cfg.min_bar_height,
            Self::BarHeightRange => cfg.bar_height_range,
            Self::BarOpacity => cfg.bar_opacity,
        }
    }

    /// 写入配置（纯函数式，便于单测；不落盘、不推进 revision）。
    pub fn apply(self, cfg: &mut Config, value: f64) {
        let (lo, hi, step) = self.range();
        let v = value.clamp(lo, hi);
        let snapped = if step > 0.0 {
            ((v / step).round() * step).clamp(lo, hi)
        } else {
            v
        };
        match self {
            Self::SampleWindow => {
                // 采样窗口只允许 512 / 1024 / 2048（原版 CoerceSampleWindow）
                cfg.sample_window = if v <= 512.0 {
                    512
                } else if v <= 1024.0 {
                    1024
                } else {
                    2048
                };
            }
            Self::UpdateIntervalMs => cfg.update_interval_ms = snapped.round() as i32,
            Self::BarCount => cfg.bar_count = snapped.round() as u32,
            Self::MinFrequency => cfg.min_frequency = snapped,
            Self::MaxFrequency => cfg.max_frequency = snapped,
            Self::FrequencyDistributionBias => cfg.frequency_distribution_bias = snapped,
            Self::PeakInitial => cfg.peak_initial = snapped,
            Self::PeakDecay => cfg.peak_decay = snapped,
            Self::PeakFloor => cfg.peak_floor = snapped,
            Self::PeakCeiling => cfg.peak_ceiling = snapped,
            Self::NoiseFloor => cfg.noise_floor = snapped,
            Self::OutputCurve => cfg.output_curve = snapped,
            Self::LowBandGain => cfg.low_band_gain = snapped,
            Self::BandGainStep => cfg.band_gain_step = snapped,
            Self::FrequencyWeightBase => cfg.frequency_weight_base = snapped,
            Self::FrequencyWeightSlope => cfg.frequency_weight_slope = snapped,
            Self::BackendAttack => cfg.backend_attack = snapped,
            Self::BackendRelease => cfg.backend_release = snapped,
            Self::FrontendRise => cfg.frontend_rise = snapped,
            Self::FrontendFall => cfg.frontend_fall = snapped,
            Self::MinBarHeight => cfg.min_bar_height = snapped,
            Self::BarHeightRange => cfg.bar_height_range = snapped,
            Self::BarOpacity => cfg.bar_opacity = snapped,
        }
    }
}

fn clamp_f(value: f64, lo: f64, hi: f64) -> f64 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else if value > 0.0 {
        hi
    } else {
        lo
    }
}

/// 纯函数：把任意配置值钳制成引擎可用快照（对齐 ApplyTuning）。
pub fn clamp_spectrum(cfg: &Config) -> SpectrumTuningParams {
    let sample_window = if cfg.sample_window <= 512 {
        512
    } else if cfg.sample_window <= 1024 {
        1024
    } else {
        2048
    };
    let update_interval_ms = clamp_f(f64::from(cfg.update_interval_ms), 16.0, 100.0) as i32;
    let bar_count = clamp_f(f64::from(cfg.bar_count), 8.0, 32.0) as u32;
    let min_frequency = clamp_f(cfg.min_frequency, 20.0, 19999.0);
    let max_frequency = clamp_f(
        cfg.max_frequency,
        min_frequency + 1.0,
        20000.0,
    );
    let peak_floor = clamp_f(cfg.peak_floor, 0.003, 0.08);
    let peak_ceiling = clamp_f(cfg.peak_ceiling, peak_floor, 1.0);
    SpectrumTuningParams {
        sample_window,
        update_interval_ms,
        bar_count,
        min_frequency,
        max_frequency,
        frequency_distribution_bias: clamp_f(cfg.frequency_distribution_bias, -1.0, 1.0),
        peak_initial: clamp_f(cfg.peak_initial, 0.004, 0.2),
        peak_decay: clamp_f(cfg.peak_decay, 0.85, 0.995),
        peak_floor,
        peak_ceiling,
        noise_floor: clamp_f(cfg.noise_floor, 0.0, 0.25),
        output_curve: clamp_f(cfg.output_curve, 0.25, 1.5),
        low_band_gain: clamp_f(cfg.low_band_gain, 0.2, 4.0),
        band_gain_step: clamp_f(cfg.band_gain_step, -0.05, 0.12),
        frequency_weight_base: clamp_f(cfg.frequency_weight_base, 0.2, 2.5),
        frequency_weight_slope: clamp_f(cfg.frequency_weight_slope, -0.1, 0.2),
        backend_attack: clamp_f(cfg.backend_attack, 0.05, 1.0),
        backend_release: clamp_f(cfg.backend_release, 0.02, 1.0),
        frontend_rise: clamp_f(cfg.frontend_rise, 0.02, 1.0),
        frontend_fall: clamp_f(cfg.frontend_fall, 0.02, 1.0),
        min_bar_height: clamp_f(cfg.min_bar_height, 0.0, 64.0),
        bar_height_range: clamp_f(cfg.bar_height_range, 0.0, 200.0),
        bar_opacity: clamp_f(cfg.bar_opacity, 0.0, 1.0),
    }
}

/// 读取当前钳制后的频谱参数（频谱采集线程调用）。
pub fn spectrum_params() -> SpectrumTuningParams {
    peek(clamp_spectrum)
}

/// 写回单个频谱参数：自动落盘并推进 revision。
pub fn set_spectrum_param(param: SpectrumParam, value: f64) {
    with(false, |cfg| param.apply(cfg, value));
}

/// 恢复 23 个频谱参数到原版默认值（不动其它字段）。
pub fn reset_spectrum_tuning() {
    let defaults = Config::default();
    with(false, |cfg| {
        for param in SPECTRUM_PARAMS {
            param.apply(cfg, param.value(&defaults));
        }
    });
}

// ===== 按曲偏移：纯函数（过滤/排序/分页）+ JSON 文件 IO =====

pub const TRACK_OFFSET_MIN: i64 = -5000;
pub const TRACK_OFFSET_MAX: i64 = 5000;
pub const TRACK_OFFSET_STEP: i64 = 10;
pub const TRACK_OFFSET_PAGE_SIZE: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackOffsetSort {
    Updated,
    Title,
    Offset,
}

#[derive(Clone, Copy, Debug)]
pub struct TrackOffsetQuery<'a> {
    pub search: &'a str,
    pub source: &'a str,
    pub sort: TrackOffsetSort,
    pub page: usize,
    pub page_size: usize,
}

impl Default for TrackOffsetQuery<'_> {
    fn default() -> Self {
        Self {
            search: "",
            source: "All",
            sort: TrackOffsetSort::Updated,
            page: 1,
            page_size: TRACK_OFFSET_PAGE_SIZE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackOffsetPage {
    pub entries: Vec<TrackOffsetEntry>,
    pub page: usize,
    pub page_count: usize,
    pub total_count: usize,
    pub unfiltered_count: usize,
}

/// 原版 normalize()：钳制到 ±5000 并按 10ms 取整。
pub fn normalize_track_offset(value: i64) -> i64 {
    let clamped = value.clamp(TRACK_OFFSET_MIN, TRACK_OFFSET_MAX);
    ((clamped as f64 / TRACK_OFFSET_STEP as f64).round() as i64) * TRACK_OFFSET_STEP
}

fn matches_search(entry: &TrackOffsetEntry, needle: &str) -> bool {
    let needle = needle.trim().to_lowercase();
    needle.is_empty()
        || entry.title.to_lowercase().contains(&needle)
        || entry.artist.to_lowercase().contains(&needle)
        || entry.key.to_lowercase().contains(&needle)
}

/// 纯函数：按搜索词 + 歌词来源过滤（不修改输入）。
pub fn filter_track_offsets(
    entries: &[TrackOffsetEntry],
    search: &str,
    source: &str,
) -> Vec<TrackOffsetEntry> {
    entries
        .iter()
        .filter(|e| matches_search(e, search))
        .filter(|e| {
            source.is_empty()
                || source == "All"
                || e.lyric_source.eq_ignore_ascii_case(source)
                || e.source_app.eq_ignore_ascii_case(source)
        })
        .cloned()
        .collect()
}

/// 纯函数：排序（最近修改 / 标题 / 偏移）。
pub fn sort_track_offsets(entries: &mut [TrackOffsetEntry], sort: TrackOffsetSort) {
    match sort {
        TrackOffsetSort::Updated => entries.sort_by_key(|a| std::cmp::Reverse(a.updated_at)),
        TrackOffsetSort::Title => entries.sort_by(|a, b| {
            let ka = (a.title.to_lowercase(), a.artist.to_lowercase());
            let kb = (b.title.to_lowercase(), b.artist.to_lowercase());
            ka.cmp(&kb)
        }),
        TrackOffsetSort::Offset => entries.sort_by_key(|a| a.offset_ms),
    }
}

/// 纯函数：过滤 + 排序 + 分页。
pub fn paginate_track_offsets(entries: &[TrackOffsetEntry], query: TrackOffsetQuery<'_>) -> TrackOffsetPage {
    let unfiltered_count = entries.len();
    let mut filtered = filter_track_offsets(entries, query.search, query.source);
    sort_track_offsets(&mut filtered, query.sort);
    let total_count = filtered.len();
    let page_size = query.page_size.clamp(1, 100);
    let page_count = total_count.div_ceil(page_size).max(1);
    let page = query.page.clamp(1, page_count);
    let start = (page - 1) * page_size;
    TrackOffsetPage {
        entries: filtered.into_iter().skip(start).take(page_size).collect(),
        page,
        page_count,
        total_count,
        unfiltered_count,
    }
}

fn track_offsets_dir() -> PathBuf {
    #[cfg(test)]
    let dir = std::env::temp_dir().join(format!("taskbar-lyrics-unit-tests-{}", std::process::id()));
    #[cfg(not(test))]
    let dir = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    dir.join("taskbar-lyrics-rs")
}

pub fn track_offsets_path() -> PathBuf {
    track_offsets_dir().join("track-offsets.json")
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 文件 IO：读失败（无文件/损坏）回退到 config.json 里的镜像字段。
pub fn load_track_offsets_from(path: &std::path::Path) -> Vec<TrackOffsetEntry> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Vec<TrackOffsetEntry>>(&text)
            .unwrap_or_else(|_| peek(|c| c.track_offsets.clone())),
        Err(_) => peek(|c| c.track_offsets.clone()),
    }
}

/// 原子写：先写临时文件再改名，避免中途断电留下半截 JSON。
pub fn save_track_offsets_to(path: &std::path::Path, entries: &[TrackOffsetEntry]) -> bool {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let text = match serde_json::to_string_pretty(entries) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|x| x.to_str()).unwrap_or("json")
    ));
    if std::fs::write(&tmp, text).is_err() {
        return false;
    }
    std::fs::rename(&tmp, path).is_ok()
}

pub fn load_track_offsets() -> Vec<TrackOffsetEntry> {
    load_track_offsets_from(&track_offsets_path())
}

/// 写入文件 + 同步 config.json 镜像 + 推进 revision（设置页统一走这里）。
pub fn save_track_offsets(entries: Vec<TrackOffsetEntry>) -> bool {
    let ok = save_track_offsets_to(&track_offsets_path(), &entries);
    if ok {
        with(false, |cfg| cfg.track_offsets = entries);
    }
    ok
}

/// 新增或按 key 覆盖一条偏移（key 相同视为同一首歌）。
pub fn upsert_track_offset(mut entry: TrackOffsetEntry) -> Vec<TrackOffsetEntry> {
    entry.key = if entry.key.is_empty() {
        Config::track_key(&entry.title, &entry.artist, &entry.source_app)
    } else {
        entry.key
    };
    entry.offset_ms = normalize_track_offset(entry.offset_ms);
    entry.updated_at = now_millis();
    let mut entries = load_track_offsets();
    entries.retain(|e| e.key != entry.key);
    entries.push(entry);
    let _ = save_track_offsets(entries.clone());
    entries
}

/// 按曲设置偏移；返回最新完整列表。
pub fn set_track_offset(
    title: &str,
    artist: &str,
    source_app: &str,
    lyric_source: &str,
    duration_seconds: f64,
    offset_ms: i64,
) -> Vec<TrackOffsetEntry> {
    upsert_track_offset(TrackOffsetEntry {
        key: Config::lyric_offset_key(title, artist, source_app, lyric_source),
        title: title.to_string(),
        artist: artist.to_string(),
        source_app: source_app.to_string(),
        lyric_source: lyric_source.to_string(),
        offset_ms,
        duration_seconds,
        updated_at: now_millis(),
    })
}

pub fn delete_track_offset(key: &str) -> Vec<TrackOffsetEntry> {
    let mut entries = load_track_offsets();
    entries.retain(|e| e.key != key);
    let _ = save_track_offsets(entries.clone());
    entries
}

pub fn player_offset_for(source: &str) -> i64 {
    peek(|c| c.player_preferences(source).offset_ms.clamp(-5000, 5000))
}

pub fn track_offset_for_lyrics(title: &str, artist: &str, source: &str, lyric_source: &str) -> i64 {
    let entries = load_track_offsets();
    let key = Config::lyric_offset_key(title, artist, source, lyric_source);
    let legacy = Config::track_key(title, artist, source);
    entries.iter().find(|e| e.key == key).or_else(|| entries.iter().find(|e| e.key == legacy))
        .map(|e| e.offset_ms).unwrap_or_else(|| peek(|c| c.offset_ms)).clamp(-5000, 5000)
}
pub fn effective_offset_for_lyrics(title: &str, artist: &str, source: &str, lyric_source: &str) -> i64 {
    player_offset_for(source) + track_offset_for_lyrics(title, artist, source, lyric_source)
}

static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(0);

pub fn revision() -> u64 { REVISION.load(Ordering::SeqCst) }

fn slot() -> &'static Mutex<Config> {
    CONFIG.get_or_init(|| Mutex::new(Config::default()))
}

fn config_path() -> PathBuf {
    #[cfg(test)]
    let dir = std::env::temp_dir().join(format!("taskbar-lyrics-unit-tests-{}", std::process::id()));
    #[cfg(not(test))]
    let dir = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    dir.join("taskbar-lyrics-rs").join("config.json")
}

/// 启动载入：读盘失败（无文件/损坏）用默认值；随后推进各运行原子量。
pub fn load() {
    let mut cfg = load_config_from(&config_path());
    for icon in cfg.player_icons.values_mut() {
        if icon.starts_with("data:image/") {
            *icon = icon.split_once(',').and_then(|(header, data)| {
                ["data:image/png;base64", "data:image/jpeg;base64", "data:image/webp;base64"].contains(&header)
                    .then(|| crate::text_encoding::base64_decode(data)).flatten()
            }).and_then(|bytes| crate::icons::import_player_icon(&bytes).ok()).unwrap_or_default();
        }
    }
    cfg.player_icons.retain(|_, path| !path.is_empty());
    crate::i18n::apply_preference(&cfg.ui_language);
    // 字体家族是全局呈现状态：启动载入后同步一次（不可用的系统字体由 fonts 回退内置）。
    crate::fonts::set_family(&cfg.font_family);
    apply_atomics(&cfg);
    *slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = cfg;
}

/// 读盘后的值推进运行期原子量（ui/netease 的 static）。
fn apply_atomics(cfg: &Config) {
    use crate::playback_state as ui;
    ui::FLOATING_MODE.store(cfg.floating_mode, Ordering::SeqCst);
    ui::LYRICS_VISIBLE.store(cfg.lyrics_visible, Ordering::SeqCst);
    ui::SHOW_TRANSLATION.store(cfg.show_translation, Ordering::SeqCst);
    ui::WORD_SCAN_ON.store(cfg.word_scan, Ordering::SeqCst);
    ui::OVERLAY_WIDTH.store(cfg.overlay_width, Ordering::SeqCst);
    ui::SCALE_PERCENT.store(cfg.layout_scale_percent(), Ordering::SeqCst);
    ui::TRACK_OFFSET_MS.store(cfg.offset_ms, Ordering::SeqCst);
    ui::SPECTRUM_MODE.store(cfg.spectrum_mode.min(3), Ordering::SeqCst);
    crate::playback_state::wake_capture();
    crate::playback_state::SEARCH_FALLBACK.store(cfg.search_fallback, Ordering::SeqCst);
}

/// 读访问（不落盘）。
pub fn peek<R>(f: impl FnOnce(&Config) -> R) -> R {
    let cfg = slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&cfg)
}

/// 改访问：改完异步合并落盘（不持全局锁做磁盘 I/O）；`sync_atomics=true` 时同步推进原子量
/// （改运行开关的场景用 true，纯数据如匹配记忆用 false）。
// ohmyrust:allow RAW_BOOL_PARAM reason="全仓上百调用点的同步范围组合子，bool 表示是否同步推进原子量；改枚举需全仓改动，收益为零"
pub fn with<R>(sync_atomics: bool, f: impl FnOnce(&mut Config) -> R) -> R {
    let (r, snapshot) = {
        let mut cfg = slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let old_mode = cfg.spectrum_mode;
        let old_policy = cfg.lyric_policy;
        let r = f(&mut cfg);
        // A legacy tray command explicitly changes the mode; allow it to replace the page policy.
        if cfg.spectrum_mode != old_mode && cfg.lyric_policy == old_policy { cfg.lyric_policy = None; }
        if sync_atomics {
            apply_atomics(&cfg);
        }
        REVISION.fetch_add(1, Ordering::SeqCst);
        (r, cfg.clone())
    };
    schedule_save(snapshot);
    r
}

// One serialized writer owns disk access. It reads the latest model after coalescing,
// so concurrent callers cannot enqueue an older snapshot over a newer setting.
static SAVE_SIGNAL: OnceLock<std::sync::mpsc::Sender<()>> = OnceLock::new();
static SAVE_LOCK: Mutex<()> = Mutex::new(());
static SAVE_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn save_error() -> Option<String> { SAVE_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() }

fn schedule_save(_cfg: Config) {
    let sender = SAVE_SIGNAL.get_or_init(|| {
        // Unbounded on purpose: this is a coalescing wake-up signal, the writer drains the
        // queue with `try_recv` after each wake, and a bounded send could block the UI thread.
        // ohmyrust:allow UNBOUNDED_CHANNEL reason="coalescing save wake-up signal: the writer drains the queue with try_recv after each wake, and a bounded send could block the UI thread"
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new().name("config-writer".into()).spawn(move || {
            while receiver.recv().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(150));
                while receiver.try_recv().is_ok() {}
                if let Err(error) = flush() {
                    crate::log_warn!("config flush after save signal failed: {error}");
                }
            }
        });
        if let Err(error) = started { *SAVE_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error.to_string()); }
        sender
    });
    if sender.send(()).is_err() {
        // The writer thread is gone (failed to start or panicked): persist synchronously.
        if let Err(error) = flush() {
            crate::log_warn!("config flush after writer failure: {error}");
        }
    }
}

/// Serialize with the background writer and persist the current model before exit.
pub fn flush() -> anyhow::Result<()> {
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = peek(Clone::clone);
    let result = save_config_to(&config_path(), &cfg);
    *SAVE_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = result.as_ref().err().map(ToString::to_string);
    result
}

fn load_config_from(path: &std::path::Path) -> Config {
    let read = |p: &std::path::Path| std::fs::read(p).ok().and_then(|bytes| serde_json::from_slice::<Config>(&bytes).ok());
    if let Some(cfg) = read(path) { return cfg; }
    if path.exists() {
        // Preserve the damaged file even if the next user action writes new settings.
        if let Err(error) = std::fs::copy(path, path.with_extension(format!("damaged-{}.json", now_millis()))) {
            crate::log_warn!("preserve damaged config {}: {error}", path.display());
        }
        *SAVE_ERROR.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some("配置文件损坏，已保留副本并尝试恢复备份。".into());
    }
    read(&path.with_extension("json.bak")).unwrap_or_default()
}

fn save_config_to(path: &std::path::Path, cfg: &Config) -> anyhow::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
    let text = serde_json::to_vec_pretty(cfg)?;
    let temporary = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(&text)?;
    file.sync_all()?;
    drop(file);
    if let Ok(old) = std::fs::read(path) {
        if serde_json::from_slice::<Config>(&old).is_ok() {
            std::fs::write(path.with_extension("json.bak"), old)?;
        }
    }
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_rules_round_trip_and_resolve_independently() {
        let mut cfg = Config {
            lyric_policy: Some(LyricPolicy { primary: 0, searching: 0, instrumental: 2, not_found: 1 }),
            hide_when_idle: true,
            floating_locked: true,
            ..Config::default()
        };
        cfg.appearance.alignment = "Right".into();
        let loaded: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(loaded.hide_when_idle && loaded.floating_locked);
        assert_eq!(loaded.appearance.alignment, "Right");
        let p = loaded.lyric_policy.unwrap();
        assert_eq!(p.resolve(LyricResolveInputs { searching: true, instrumental: false, has_lyrics: false }), Some(0));
        assert_eq!(p.resolve(LyricResolveInputs { searching: false, instrumental: true, has_lyrics: true }), Some(2));
        assert_eq!(p.resolve(LyricResolveInputs { searching: false, instrumental: false, has_lyrics: false }), Some(1));
        assert_eq!(p.resolve(LyricResolveInputs { searching: false, instrumental: false, has_lyrics: true }), None);
        assert_eq!(LyricPolicy { primary: 2, ..p }.resolve(LyricResolveInputs { searching: false, instrumental: false, has_lyrics: true }), Some(2));
        let legacy: Config = serde_json::from_str(r#"{"spectrum_mode":2}"#).unwrap();
        assert!(legacy.lyric_policy.is_none());
    }

    #[test]
    fn floating_layout_scale_is_independent_and_inherits_legacy_value() {
        let mut cfg: Config = serde_json::from_str(r#"{"scale_percent":125}"#).unwrap();
        cfg.set_layout_scale_percent(100);
        assert_eq!(cfg.layout_scale_percent(), 100);
        cfg.floating_mode = true;
        assert_eq!(cfg.layout_scale_percent(), 125);
        cfg.set_layout_scale_percent(150);
        cfg.floating_mode = false;
        assert_eq!(cfg.layout_scale_percent(), 100);
    }

    #[test]
    fn download_source_preserves_legacy_config_and_prefers_explicit_choice() {
        let mut config: Config = serde_json::from_str(r#"{"update_use_gh_proxy":true}"#).unwrap();
        assert_eq!(config.download_source(), UpdateDownloadSource::GhProxy);

        for source in [UpdateDownloadSource::GhFast, UpdateDownloadSource::Direct] {
            config.update_download_source = Some(source);
            let saved = serde_json::to_string(&config).unwrap();
            let reloaded: Config = serde_json::from_str(&saved).unwrap();
            assert_eq!(reloaded.download_source(), source);
        }
    }

    #[test]
    fn defaults_match_original() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.sample_window, 2048);
        assert_eq!(cfg.update_interval_ms, 16);
        assert_eq!(cfg.bar_count, 32);
        assert_eq!(cfg.min_frequency, 28.0);
        assert_eq!(cfg.max_frequency, 4000.0);
        assert_eq!(cfg.frequency_distribution_bias, 0.0);
        assert_eq!(cfg.peak_initial, 0.06);
        assert_eq!(cfg.peak_decay, 0.85);
        assert_eq!(cfg.peak_floor, 0.012);
        assert_eq!(cfg.peak_ceiling, 0.8);
        assert_eq!(cfg.noise_floor, 0.0);
        assert_eq!(cfg.output_curve, 1.5);
        assert_eq!(cfg.low_band_gain, 1.2);
        assert_eq!(cfg.band_gain_step, 0.05);
        assert_eq!(cfg.frequency_weight_base, 0.92);
        assert_eq!(cfg.frequency_weight_slope, 0.01);
        assert_eq!(cfg.backend_attack, 0.86);
        assert_eq!(cfg.backend_release, 0.48);
        assert_eq!(cfg.frontend_rise, 0.70);
        assert_eq!(cfg.frontend_fall, 0.35);
        assert_eq!(cfg.min_bar_height, 6.0);
        assert_eq!(cfg.bar_height_range, 26.0);
        assert_eq!(cfg.bar_opacity, 0.8);
        assert_eq!(cfg.font_family, "Source Han Sans SC");
        assert_eq!(cfg.font_weight, "Bold");
        assert_eq!(cfg.foreground_color_mode, "System");
        assert_eq!(cfg.foreground_color, "#FFFFFFFF");
        assert_eq!(cfg.tool_window_theme, "Dark");
        assert_eq!(cfg.control_panel_trigger_method, "Click");
        assert!(cfg.enable_control_panel && cfg.control_panel_trigger_cover);
        assert!(!cfg.control_panel_trigger_lyrics);
        assert!(cfg.selected_display_ids.is_empty());
        assert!(cfg.track_offsets.is_empty());
        assert_eq!(cfg.color_palette.len(), 10);
        assert_eq!(SPECTRUM_PARAMS.len(), 23);
    }

    #[test]
    fn floating_default_preserves_saved_widths() {
        let defaults = Config::default();
        let missing: Config = serde_json::from_str("{}").unwrap();
        let saved: Config = serde_json::from_str(r#"{"floating_width":360,"overlay_width":560}"#).unwrap();

        assert_eq!(defaults.floating_width, 420);
        assert_eq!(missing.floating_width, defaults.floating_width);
        assert_eq!(missing.overlay_width, 420);
        assert_eq!(saved.floating_width, 360);
        assert_eq!(saved.overlay_width, 560);
    }

    #[test]
    fn missing_fields_in_partial_json_use_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"spectrum_bars":16,"font_size":20.0}"#).unwrap();
        assert_eq!(cfg.spectrum_bars, 16);
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.bar_count, 32);
        assert_eq!(cfg.peak_initial, 0.06);
        assert_eq!(cfg.font_family, "Source Han Sans SC");
    }

    #[test]
    fn spectrum_params_are_clamped_like_original_apply_tuning() {
        let cfg = Config {
            bar_count: 200,
            min_frequency: 1.0,
            max_frequency: 99_999.0,
            peak_floor: 0.5,
            peak_ceiling: 0.1,
            noise_floor: 9.0,
            output_curve: 99.0,
            backend_attack: -3.0,
            sample_window: 777,
            update_interval_ms: 1,
            band_gain_step: 5.0,
            ..Config::default()
        };
        let tuned = clamp_spectrum(&cfg);
        assert_eq!(tuned.bar_count, 32);
        assert_eq!(tuned.min_frequency, 20.0);
        assert_eq!(tuned.max_frequency, 20_000.0);
        assert_eq!(tuned.peak_floor, 0.08);
        assert!(tuned.peak_ceiling >= tuned.peak_floor);
        assert_eq!(tuned.noise_floor, 0.25);
        assert_eq!(tuned.output_curve, 1.5);
        assert_eq!(tuned.backend_attack, 0.05);
        assert_eq!(tuned.sample_window, 1024); // 原版 CoerceSampleWindow: <=1024 => 1024
        assert_eq!(tuned.update_interval_ms, 16);
        assert_eq!(tuned.band_gain_step, 0.12);
    }

    #[test]
    fn spectrum_param_apply_snaps_to_step_and_bounds() {
        let mut cfg = Config::default();
        SpectrumParam::BarCount.apply(&mut cfg, 100.0);
        assert_eq!(cfg.bar_count, 32);
        SpectrumParam::MinFrequency.apply(&mut cfg, 1.0);
        assert_eq!(cfg.min_frequency, 20.0);
        SpectrumParam::PeakDecay.apply(&mut cfg, 0.913);
        assert!((cfg.peak_decay - 0.915).abs() < 1e-9);
        SpectrumParam::SampleWindow.apply(&mut cfg, 700.0);
        assert_eq!(cfg.sample_window, 1024);
        SpectrumParam::BarOpacity.apply(&mut cfg, -1.0);
        assert_eq!(cfg.bar_opacity, 0.0);
    }

    #[test]
    fn track_offset_normalization_and_track_key() {
        assert_eq!(normalize_track_offset(12), 10);
        assert_eq!(normalize_track_offset(-12), -10);
        assert_eq!(normalize_track_offset(9_999), 5_000);
        assert_eq!(normalize_track_offset(-9_999), -5_000);
        assert_eq!(
            Config::track_key(" Hello  World ", "Artist", "cloudmusic"),
            "hello world|artist|cloudmusic"
        );
    }

    fn sample_entry(i: usize) -> TrackOffsetEntry {
        TrackOffsetEntry {
            key: format!("song{i}|artist|netease"),
            title: format!("Song {i}"),
            artist: "Artist".into(),
            source_app: "cloudmusic".into(),
            lyric_source: if i.is_multiple_of(2) { "Netease" } else { "Local" }.into(),
            offset_ms: (i as i64) * 100,
            duration_seconds: 200.0,
            updated_at: i as u64,
        }
    }

    #[test]
    fn track_offset_filter_sort_and_paginate() {
        let entries: Vec<_> = (0..15).map(sample_entry).collect();
        let all = paginate_track_offsets(
            &entries,
            TrackOffsetQuery {
                page: 2,
                page_size: 5,
                ..Default::default()
            },
        );
        assert_eq!(all.unfiltered_count, 15);
        assert_eq!(all.total_count, 15);
        assert_eq!(all.page_count, 3);
        assert_eq!(all.entries.len(), 5);
        assert_eq!(all.entries[0].title, "Song 9"); // 最近修改优先

        let netease = paginate_track_offsets(
            &entries,
            TrackOffsetQuery {
                search: "song 1",
                source: "Netease",
                sort: TrackOffsetSort::Title,
                page_size: 50,
                ..Default::default()
            },
        );
        assert!(netease.total_count > 0);
        assert!(netease.entries.iter().all(|e| e.lyric_source == "Netease"));
        assert!(netease.entries.iter().all(|e| e.title.to_lowercase().contains("song 1")));

        let by_offset = paginate_track_offsets(
            &entries,
            TrackOffsetQuery {
                sort: TrackOffsetSort::Offset,
                page_size: 50,
                ..Default::default()
            },
        );
        assert_eq!(by_offset.entries.first().unwrap().offset_ms, 0);
    }

    #[test]
    fn track_offsets_file_round_trip_and_upsert() {
        let path = std::env::temp_dir().join(format!(
            "tlyrics-offset-test-{}-{}.json",
            std::process::id(),
            now_millis()
        ));
        let _ = std::fs::remove_file(&path);
        let entries = vec![sample_entry(1), sample_entry(2)];
        assert!(save_track_offsets_to(&path, &entries));
        let loaded = load_track_offsets_from(&path);
        assert_eq!(loaded, entries);

        let mut updated = sample_entry(1);
        updated.offset_ms = 550;
        let mut merged = loaded;
        merged.retain(|e| e.key != updated.key);
        merged.push(updated);
        assert!(save_track_offsets_to(&path, &merged));
        let loaded = load_track_offsets_from(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.iter().find(|e| e.title == "Song 1").unwrap().offset_ms, 550);
        let _ = std::fs::remove_file(&path);
        assert!(load_track_offsets_from(&path).is_empty());
    }

    #[test]
    fn hex_colors_accept_rgb_rgb_and_argb() {
        assert_eq!(normalize_hex_color("#fff"), Some("#FFFFFFFF".into()));
        assert_eq!(normalize_hex_color("#f0a"), Some("#FFFF00AA".into()));
        assert_eq!(normalize_hex_color("#112233"), Some("#FF112233".into()));
        assert_eq!(normalize_hex_color("#80112233"), Some("#80112233".into()));
        assert_eq!(normalize_hex_color("  #AbCdEf  "), Some("#FFABCDEF".into()));
        assert_eq!(normalize_hex_color("112233"), Some("#FF112233".into()));
        assert_eq!(normalize_hex_color("#12"), None);
        assert_eq!(normalize_hex_color("#12345"), None);
        assert_eq!(normalize_hex_color("#GGGGGG"), None);
        assert_eq!(normalize_hex_color("#123456789"), None);
    }

    #[test]
    fn tool_window_theme_maps_light_dark_and_system() {
        assert_eq!(resolve_tool_window_theme("Light", SystemTheme::Dark), ToolTheme::Light);
        assert_eq!(resolve_tool_window_theme("dark", SystemTheme::Light), ToolTheme::Dark);
        assert_eq!(resolve_tool_window_theme("System", SystemTheme::Light), ToolTheme::Light);
        assert_eq!(resolve_tool_window_theme("System", SystemTheme::Dark), ToolTheme::Dark);
        assert_eq!(resolve_tool_window_theme("unknown", SystemTheme::Dark), ToolTheme::Dark);
    }

    #[test]
    fn hotkey_defaults_align_with_hotkeys_module() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.hotkey_bindings.len(), 9);
        for (action, binding, label) in crate::hotkey_bindings::default_bindings() {
            assert_eq!(cfg.hotkey_bindings.get(&action.id().to_string()), Some(&label.to_string()));
            assert_eq!(crate::hotkey_bindings::parse_binding(label), Some(binding));
        }
        assert!(crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(&cfg.hotkey_bindings)).is_empty());
    }

    #[test]
    fn hotkey_bindings_reject_invalid_and_conflicting_updates() {
        let mut bindings = default_hotkey_bindings();
        // 非法标签与未知名动作都写不进去。
        assert!(!set_hotkey_binding(&mut bindings, 4, "Alt"));
        assert!(!set_hotkey_binding(&mut bindings, 99, "Alt+Shift+A"));
        // 与现有动作冲突（ToggleTranslation 的 Alt+Shift+T）写不进去。
        assert!(!set_hotkey_binding(&mut bindings, 4, "Alt+Shift+T"));
        assert_eq!(hotkey_binding_label(&bindings, 4), "Alt+Shift+D");
        // 自由且可解析的新绑定立即生效，标签被规范化。
        assert!(set_hotkey_binding(&mut bindings, 4, "ctrl+alt+k"));
        assert_eq!(hotkey_binding_label(&bindings, 4), "Ctrl+Alt+K");
        assert_eq!(
            resolved_hotkey_bindings(&bindings)[3].1,
            crate::hotkey_bindings::HotkeyBinding::new(
                crate::hotkey_bindings::modifiers::CONTROL | crate::hotkey_bindings::modifiers::ALT,
                u32::from(b'K')
            )
        );
        assert!(crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(&bindings)).is_empty());
        // Missing entries use defaults; explicitly invalid/unassigned entries stay unregistered.
        bindings.remove("5");
        bindings.insert("6".into(), "not a binding".into());
        assert_eq!(hotkey_binding_label(&bindings, 5), "Alt+Shift+T");
        assert_eq!(hotkey_binding_label(&bindings, 6), "not a binding");
        assert!(!resolved_hotkey_bindings(&bindings).iter().any(|(a, _)| *a == crate::hotkey_bindings::MediaHotkeyAction::ToggleWordScanning));

        // 手工写坏的冲突表可以被"重置"逐步修复。
        let mut broken = default_hotkey_bindings();
        broken.insert("4".into(), "Alt+Shift+T".into());
        assert!(crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(&broken)).len() >= 2);
        assert!(set_hotkey_binding(&mut broken, 4, "Alt+Shift+D"));
        assert!(crate::hotkey_bindings::conflicting_actions(&resolved_hotkey_bindings(&broken)).is_empty());
    }
}

#[cfg(test)]
mod interaction_regressions {
    use super::*;
    use crate::{hotkey_bindings::MediaHotkeyAction, lyric_source::LyricSource};

    #[test]
    fn clearing_one_shortcut_preserves_other_bindings_and_disabled_flags() {
        let mut labels = default_hotkey_bindings();
        labels.insert("6".into(), "".into());
        assert_eq!(hotkey_binding_label(&labels, 6), "");
        let active = resolved_hotkey_bindings(&labels);
        assert_eq!(active.len(), 8);
        assert!(!active.iter().any(|(a, _)| *a == MediaHotkeyAction::ToggleWordScanning));
        labels.insert("__enabled_1__".into(), "0".into());
        assert_eq!(resolved_hotkey_bindings(&labels).len(), 7);
        let loaded: BTreeMap<String, String> = serde_json::from_str(&serde_json::to_string(&labels).unwrap()).unwrap();
        assert!(!crate::hotkey_bindings::binding_enabled(&loaded, 1));
        labels.insert("__global_enabled__".into(), "0".into());
        assert!(resolved_hotkey_bindings(&labels).is_empty());
    }

    #[test]
    fn disabling_every_player_stays_empty_and_reenabling_keeps_priority() {
        let mut cfg = Config::default();
        cfg.materialize_sources();
        let priority = cfg.source_order.clone();
        for key in cfg.source_keys() {cfg.source_enabled.insert(key, false);}
        assert!(cfg.effective_source_order().is_empty());
        let mut loaded: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(loaded.effective_source_order().is_empty());
        loaded.source_enabled.insert("Netease".into(), true);
        assert_eq!(loaded.effective_source_order(), vec!["Netease"]);
        assert_eq!(loaded.source_order, priority);
        assert!(!Config::default().effective_source_order().iter().any(|k| k == "Browser"));
    }

    #[test]
    fn adding_real_session_preserves_enabled_players_and_independent_preferences() {
        let mut cfg = Config::default();
        cfg.materialize_sources();
        let previous = cfg.effective_source_order();
        let id = "Example.MediaPlayer!App".to_string();
        cfg.custom_sources.insert(id.clone(), "My player".into());
        cfg.source_order.push(id.clone()); cfg.source_enabled.insert(id.clone(), false);
        assert_eq!(cfg.effective_source_order(), previous);
        cfg.source_enabled.insert(id.clone(), true);
        assert_eq!(&cfg.effective_source_order()[..previous.len()], previous);
        let mut preference = PlayerSettings::for_player("");
        preference.offset_ms = 350; preference.providers.reverse(); preference.providers[0].enabled = false;
        cfg.player_settings.insert(id.clone(), preference.clone());
        cfg.ui_language = "Zh-Hant".into(); cfg.enable_local_lyrics = false;
        let loaded: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(loaded.player_key(&id), id);
        assert_eq!(loaded.player_preferences(&id).providers, preference.providers);
        assert_eq!(loaded.player_preferences(&id).offset_ms, 350);
        assert_eq!(loaded.player_preferences("QQMusic.exe").offset_ms, 0);
        assert_eq!(loaded.ui_language, "Zh-Hant"); assert!(!loaded.enable_local_lyrics);
    }

    #[test]
    fn provider_defaults_match_original_player_source_settings() {
        assert_eq!(PlayerSettings::for_player("Spotify").enabled_sources(), vec![LyricSource::QqMusic, LyricSource::Kugou, LyricSource::Netease, LyricSource::Lrclib]);
        assert_eq!(PlayerSettings::for_player("Netease").enabled_sources()[0], LyricSource::Netease);
        assert_eq!(PlayerSettings::for_player("Kugou").enabled_sources()[0], LyricSource::Kugou);
        let mut cfg = Config::default();
        cfg.player_settings.insert("Netease".into(), PlayerSettings {offset_ms: i64::MAX, providers: Vec::new()});
        assert_eq!(cfg.player_preferences("cloudmusic.exe").offset_ms, 5000);
        assert_eq!(cfg.player_preferences("cloudmusic.exe").providers.len(), 4);
    }

    #[test]
    fn track_offsets_distinguish_player_and_lyric_provider() {
        let key = Config::lyric_offset_key("Song", "Artist", "QQMusic", "Netease");
        assert_ne!(key, Config::lyric_offset_key("Song", "Artist", "QQMusic", "Local"));
        assert_ne!(key, Config::lyric_offset_key("Song", "Artist", "Spotify", "Netease"));
        assert_eq!(key, Config::lyric_offset_key(" song ", "artist", "qqmusic", "NETEASE"));
    }

    #[test]
    fn atomic_config_replacement_recovers_last_valid_backup() {
        let path = config_path().with_file_name("backup-regression.json");
        let mut cfg = Config {font_size: 17.0, ..Config::default()};
        save_config_to(&path, &cfg).unwrap();
        cfg.font_size = 21.0; save_config_to(&path, &cfg).unwrap();
        assert_eq!(load_config_from(&path).font_size, 21.0);
        std::fs::write(&path, "{interrupted").unwrap();
        assert_eq!(load_config_from(&path).font_size, 17.0);
        assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("backup-regression.damaged-")));
    }

    #[test]
    fn queued_settings_are_durable_before_exit_flush_returns() {
        let original = peek(Clone::clone);
        with(false, |c| c.font_size = 37.0);
        flush().unwrap();
        let loaded: Config = serde_json::from_slice(&std::fs::read(config_path()).unwrap()).unwrap();
        assert_eq!(loaded.font_size, 37.0);
        with(false, |c| *c = original); flush().unwrap();
    }
}
