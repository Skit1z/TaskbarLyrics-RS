//! Player identities shared by settings and SMTC.

/// 原版 NormalizeSource：把常见 AppUserModelId 折成内置来源名。
pub fn normalize_source(source_app_user_model_id: &str) -> String {
    if source_app_user_model_id.trim().is_empty() {
        return String::new();
    }
    let lower = source_app_user_model_id.trim().to_ascii_lowercase();
    match lower.as_str() {
        "applemusic" | "appleinc.applemusicwin_nzyj5cx40ttqa!app" => return "AppleMusic".into(),
        "sodamusic" | "汽水音乐" | "com.soda.music" => return "SodaMusic".into(),
        "foobar2000" | "foobar2000.exe" => return "Foobar2000".into(),
        _ => {}
    }
    if lower.contains("spotify") {
        "Spotify".into()
    } else if lower.contains("cloudmusic")
        || lower.contains("netease")
        || lower.contains("163music")
        || lower.contains("music.163")
        || lower.contains("wyy")
    {
        "Netease".into()
    } else if lower.contains("qqmusic") {
        "QQMusic".into()
    } else if lower.contains("kugou") {
        "Kugou".into()
    } else if ["msedge", "microsoftedge", "chrome", "firefox", "opera", "brave", "arc", "vivaldi"]
        .iter()
        .any(|browser| lower.contains(browser))
    {
        "Browser".into()
    } else {
        source_app_user_model_id.trim().to_string()
    }
}

/// 内置来源识别顺序（config.source_order 为空时的默认顺序）。
pub const BUILT_IN_SOURCES: [&str; 8] = [
    "QQMusic",
    "Netease",
    "Kugou",
    "Spotify",
    "AppleMusic",
    "SodaMusic",
    "Foobar2000",
    "Browser",
];

