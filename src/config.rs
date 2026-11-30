//! 配置持久化：%APPDATA%\taskbar-lyrics-rs\config.json
//! 启动时载入并推进各原子量；运行期 `with()` 改字段即自动落盘（小文件，改动只在
//! 用户动作时发生，不会高频写盘）。

use serde::{Deserialize, Serialize};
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

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    #[serde(default)]
    pub floating_mode: bool,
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
    #[serde(default)]
    pub offset_ms: i64,
    #[serde(default = "default_true")]
    pub search_fallback: bool,
    /// 浮窗模式下的手动位置（物理像素 x,y）；None = 默认位
    #[serde(default)]
    pub floating_pos: Option<(i32, i32)>,
    /// 浮窗模式宽度（与任务栏模式的 overlay_width 分开，对齐原版 floatingWidth）
    #[serde(default = "default_width")]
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
    /// 手动匹配记忆（歌词匹配页）
    #[serde(default)]
    pub lyric_overrides: Vec<LyricOverride>,
    /// 本地歌词目录；None = 默认（文档\TaskbarLyrics）
    #[serde(default)]
    pub local_lyrics_dir: Option<String>,
    /// 频谱显示模式：0=无 1=仅纯音乐时 2=纯音乐或没有找到歌词时 3=始终（托盘"显示频谱"）
    #[serde(default)]
    pub spectrum_mode: u8,
    /// 频谱调节（对齐原版 SpectrumTuningSettings 默认值）
    #[serde(default = "default_bars")]
    pub spectrum_bars: u32,
    #[serde(default = "default_min_freq")]
    pub spectrum_min_freq: f64,
    #[serde(default = "default_max_freq")]
    pub spectrum_max_freq: f64,
}

fn default_true() -> bool {
    true
}
fn default_width() -> i32 {
    420
}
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

impl Default for Config {
    fn default() -> Self {
        Self {
            floating_mode: false,
            lyrics_visible: true,
            show_translation: true,
            word_scan: true,
            overlay_width: default_width(),
            scale_percent: default_scale(),
            offset_ms: 0,
            search_fallback: true,
            floating_pos: None,
            floating_width: default_width(),
            font_size: default_font_size(),
            cover_size: default_cover_size(),
            cover_gap: default_cover_gap(),
            cover_radius: default_cover_radius(),
            show_cover: true,
            single_line: false,
            show_background: false,
            background_opacity: default_bg_opacity(),
            show_border: false,
            source_order: Vec::new(),
            lyric_overrides: Vec::new(),
            local_lyrics_dir: None,
            spectrum_mode: 0,
            spectrum_bars: default_bars(),
            spectrum_min_freq: default_min_freq(),
            spectrum_max_freq: default_max_freq(),
        }
    }
}

impl Config {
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
}

static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(0);

pub fn revision() -> u64 { REVISION.load(Ordering::SeqCst) }

fn slot() -> &'static Mutex<Config> {
    CONFIG.get_or_init(|| Mutex::new(Config::default()))
}

fn config_path() -> PathBuf {
    let dir = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    dir.join("taskbar-lyrics-rs").join("config.json")
}

/// 启动载入：读盘失败（无文件/损坏）用默认值；随后推进各运行原子量。
pub fn load() {
    let mut cfg = Config::default();
    if let Ok(text) = std::fs::read_to_string(config_path()) {
        if let Ok(parsed) = serde_json::from_str::<Config>(&text) {
            cfg = parsed;
        }
    }
    apply_atomics(&cfg);
    *slot().lock().unwrap() = cfg;
}

/// 读盘后的值推进运行期原子量（ui/netease 的 static）。
fn apply_atomics(cfg: &Config) {
    use crate::ui;
    use crate::netease;
    ui::FLOATING_MODE.store(cfg.floating_mode, Ordering::SeqCst);
    ui::LYRICS_VISIBLE.store(cfg.lyrics_visible, Ordering::SeqCst);
    ui::SHOW_TRANSLATION.store(cfg.show_translation, Ordering::SeqCst);
    ui::WORD_SCAN_ON.store(cfg.word_scan, Ordering::SeqCst);
    ui::OVERLAY_WIDTH.store(cfg.overlay_width, Ordering::SeqCst);
    ui::SCALE_PERCENT.store(cfg.scale_percent, Ordering::SeqCst);
    ui::TRACK_OFFSET_MS.store(cfg.offset_ms, Ordering::SeqCst);
    ui::SPECTRUM_MODE.store(cfg.spectrum_mode.min(3), Ordering::SeqCst);
    netease::SEARCH_FALLBACK.store(cfg.search_fallback, Ordering::SeqCst);
}

/// 读访问（不落盘）。
pub fn peek<R>(f: impl FnOnce(&Config) -> R) -> R {
    let cfg = slot().lock().unwrap();
    f(&cfg)
}

/// 改访问：改完自动落盘；`sync_atomics=true` 时同步推进原子量
/// （改运行开关的场景用 true，纯数据如匹配记忆用 false）。
pub fn with<R>(sync_atomics: bool, f: impl FnOnce(&mut Config) -> R) -> R {
    let mut cfg = slot().lock().unwrap();
    let r = f(&mut cfg);
    save(&cfg);
    if sync_atomics {
        apply_atomics(&cfg);
    }
    REVISION.fetch_add(1, Ordering::SeqCst);
    r
}

fn save(cfg: &Config) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(&path, text);
    }
}
