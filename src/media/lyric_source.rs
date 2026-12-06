//! Stable IDs for configurable lyric providers.

/// 统一歌词源标识。顺序即默认并发启动顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LyricSource {
    Netease,
    QqMusic,
    Kugou,
    Lrclib,
}

impl LyricSource {
    /// 全部信任源；自动取词默认并发查询这些源。
    pub const ALL: [LyricSource; 4] = [
        LyricSource::Netease,
        LyricSource::QqMusic,
        LyricSource::Kugou,
        LyricSource::Lrclib,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LyricSource::Netease => "网易云音乐",
            LyricSource::QqMusic => "QQ 音乐",
            LyricSource::Kugou => "酷狗音乐",
            LyricSource::Lrclib => "LRCLIB",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LyricSource::Netease => "netease",
            LyricSource::QqMusic => "qqmusic",
            LyricSource::Kugou => "kugou",
            LyricSource::Lrclib => "lrclib",
        }
    }

    /// 供设置页/配置解析的名称（大小写不敏感，兼容中文名与 `qq`/`qq_music` 写法）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "netease" | "网易云" | "网易云音乐" | "ncm" => Some(Self::Netease),
            "qq" | "qqmusic" | "qq_music" | "qq音乐" => Some(Self::QqMusic),
            "kugou" | "酷狗" | "酷狗音乐" => Some(Self::Kugou),
            "lrclib" | "lrc_lib" => Some(Self::Lrclib),
            _ => None,
        }
    }
}

