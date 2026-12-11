//! 原版 `settings.json` → Rust `config.json` 的一次性迁移。
//!
//! 在 `config::load()` 之前调用：只在 Rust 配置尚不存在时写入映射后的 JSON，
//! 因此不会覆盖用户已经保存过的 Rust 配置。字段对应关系来自原版
//! `AppSettings.cs` / `SettingsStore.cs`（旧版为 PascalCase 键名）。

use serde_json::{json, Map, Value};
use std::path::PathBuf;

/// 检查旧版配置并按需生成 `config.json`。任何读取/解析错误都静默跳过。
pub fn migrate() {
    let legacy_path = legacy_settings_path();
    let Ok(text) = std::fs::read_to_string(&legacy_path) else {
        return;
    };
    let Ok(legacy) = serde_json::from_str::<Value>(&text) else {
        crate::log_warn!("legacy settings unreadable: {}", legacy_path.display());
        return;
    };
    let mapped = map_legacy(&legacy);
    if mapped.as_object().is_some_and(Map::is_empty) {
        return;
    }

    let target = config_path();
    if target.exists() {
        // Backfill only newly implemented features; never overwrite an existing Rust preference.
        let Ok(bytes) = std::fs::read(&target) else {return;};
        let Ok(mut current) = serde_json::from_slice::<Value>(&bytes) else {return;};
        let Some(object) = current.as_object_mut() else {return;};
        let mut changed = false;
        for key in ["ui_language", "enable_local_lyrics", "player_settings", "custom_sources", "player_icons", "source_enabled"] {
            if !object.contains_key(key) {
                if let Some(value) = mapped.get(key) {object.insert(key.into(), value.clone()); changed = true;}
            }
        }
        if changed {
            if let Ok(bytes) = serde_json::to_vec_pretty(&current) {
                let temporary = target.with_extension("json.migrate.tmp");
                if std::fs::write(&temporary, bytes).is_ok() {let _ = std::fs::copy(&target, target.with_extension("json.bak")); let _ = std::fs::rename(temporary, target);}
            }
        }
        return;
    }
    if let Some(parent) = target.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            crate::log_warn!("create config directory {}: {error}", parent.display());
        }
    }
    match serde_json::to_string_pretty(&mapped) {
        Ok(text) => {
            if std::fs::write(&target, text).is_ok() {
                crate::log_info!(
                    "migrated legacy settings {} -> {}",
                    legacy_path.display(),
                    target.display()
                );
            }
        }
        Err(error) => crate::log_warn!("legacy settings serialization: {error}"),
    }
}

fn legacy_settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("TaskbarLyrics").join("settings.json")
}

fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics-rs").join("config.json")
}

/// 纯映射函数：旧版键名 → 当前 `config::Config` 的 snake_case 字段。
/// 只输出确实存在的旧键，缺失字段交给 `Config` 的 serde 默认值。
pub fn map_legacy(root: &Value) -> Value {
    let mut out = Map::new();

    copy_bool(&mut out, root, "UseFloatingWindow", "floating_mode");
    if let Some(mode) = get(root, "LyricsDisplayMode", "lyrics_display_mode") {
        let selected = match (mode.as_str(), mode.as_u64()) {
            (Some("Selected" | "selected"), _) | (_, Some(1)) => Some(true),
            (Some("All" | "all"), _) | (_, Some(0)) => Some(false),
            _ => None,
        };
        if let Some(selected) = selected { out.insert("selected_displays_only".into(), json!(selected)); }
    }
    if let Some(ids) = get(root, "SelectedDisplayIds", "selected_display_ids").and_then(Value::as_array) {
        let ids: Vec<_> = ids.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).collect();
        out.insert("selected_display_ids".into(), json!(ids));
    }
    copy_bool(&mut out, root, "ShowLyricsOnStartup", "lyrics_visible");
    copy_bool(&mut out, root, "ShowLyricTranslation", "show_translation");
    copy_bool(&mut out, root, "EnableWordScanning", "word_scan");
    copy_bool(&mut out, root, "EnableLocalLyrics", "enable_local_lyrics");
    if let Some(value) = root.get("UiLanguage").and_then(Value::as_str) {out.insert("ui_language".into(), json!(crate::i18n::normalize(value)));}
    copy_bool(&mut out, root, "ShowCover", "show_cover");
    copy_bool(&mut out, root, "SingleLineLyrics", "single_line");
    copy_bool(&mut out, root, "ShowBackground", "show_background");
    copy_bool(&mut out, root, "ShowBorder", "show_border");
    if let Some(ignored) = get(root, "IgnoredUpdateVersion", "ignored_update_version").and_then(Value::as_str) {
        if !ignored.trim().is_empty() {
            out.insert("ignored_update_version".into(), json!(ignored.trim()));
        }
    }

    copy_int(&mut out, root, "WindowWidth", "overlay_width");
    copy_int(&mut out, root, "FloatingWindowWidth", "floating_width");
    copy_uint(&mut out, root, "LyricsLayoutScalePercent", "scale_percent");
    copy_uint(&mut out, root, "FloatingLyricsLayoutScalePercent", "floating_scale_percent");
    copy_bool(&mut out, root, "EnableFloatingControlPanel", "enable_floating_control_panel");
    copy_bool(&mut out, root, "ShowFloatingBackground", "show_floating_background");
    copy_bool(&mut out, root, "ForceAlwaysOnTop", "force_always_on_top");
    copy_float(&mut out, root, "FloatingPanelBlurAmount", "floating_panel_blur");
    copy_float(&mut out, root, "FloatingPanelBrightness", "floating_panel_brightness");
    copy_float(&mut out, root, "FloatingPanelTintOpacity", "floating_panel_opacity");
    if let Some(layer) = get(root, "FloatingWindowLayer", "floating_window_layer") {
        let layer = match (layer.as_str(), layer.as_u64()) {
            (Some("Desktop" | "desktop"), _) | (_, Some(0)) => Some("desktop"),
            (Some("Window" | "window"), _) | (_, Some(1)) => Some("window"),
            (Some("Fullscreen" | "fullscreen"), _) | (_, Some(2)) => Some("fullscreen"),
            _ => None,
        };
        if let Some(layer) = layer { out.insert("floating_window_layer".into(), json!(layer)); }
    }
    copy_int(&mut out, root, "LyricOffsetMilliseconds", "offset_ms");
    copy_float(&mut out, root, "FontSize", "font_size");
    copy_float(&mut out, root, "CoverSize", "cover_size");
    copy_float(&mut out, root, "CoverGap", "cover_gap");
    copy_float(&mut out, root, "CoverCornerRadius", "cover_radius");
    copy_float(&mut out, root, "BackgroundOpacity", "background_opacity");

    if let Some(order) = get(root, "SourceRecognitionOrder", "source_order").and_then(Value::as_array) {
        let names: Vec<&str> = order.iter().filter_map(Value::as_str).collect();
        if !names.is_empty() {
            out.insert("source_order".into(), json!(names));
        }
    }
    if root.get("SourceRecognitionOrder").is_some() || root.as_object().is_some_and(|o| o.keys().any(|k| k.starts_with("Enable"))) {
        let mut enabled = Map::new();
        for source in crate::smtc::BUILT_IN_SOURCES {
            let legacy = format!("Enable{source}");
            enabled.insert(source.into(), json!(root.get(&legacy).and_then(Value::as_bool).unwrap_or(source != "Browser")));
        }
        if let Some(custom) = root.get("CustomPlayerSources").and_then(Value::as_array) {
            for item in custom {if let Some(id) = item.get("SourceAppUserModelId").and_then(Value::as_str) {enabled.insert(id.into(), json!(item.get("Enabled").and_then(Value::as_bool).unwrap_or(true)));}}
        }
        out.insert("source_enabled".into(), enabled.into());
    }
    if let Some(custom) = root.get("CustomPlayerSources").and_then(Value::as_array) {
        let mut names = Map::new(); let mut icons = Map::new();
        for item in custom {
            if let Some(id) = item.get("SourceAppUserModelId").and_then(Value::as_str) {
                names.insert(id.into(), json!(item.get("DisplayName").and_then(Value::as_str).unwrap_or(id)));
                if let Some(icon) = item.get("IconDataUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {icons.insert(id.into(), json!(icon));}
            }
        }
        out.insert("custom_sources".into(), names.into()); out.insert("player_icons".into(), icons.into());
    }
    if let Some(players) = root.get("PlayerSources").and_then(Value::as_object) {
        let mut preferences = Map::new();
        for (key, settings) in players {
            let mut prefs = crate::config::PlayerSettings::for_player(key);
            prefs.offset_ms = settings.get("LyricOffsetMilliseconds").and_then(Value::as_i64).unwrap_or(0).clamp(-5000, 5000);
            if let Some(list) = settings.get("LyricProviders").and_then(Value::as_array) {
                let mapped: Vec<_> = list.iter().filter_map(|p| {
                    use crate::online_sources::LyricSource;
                    let source = match p.get("ProviderId")?.as_str()?.to_ascii_lowercase().as_str() {"qqmusic" => LyricSource::QqMusic, "netease" => LyricSource::Netease, "kugou" => LyricSource::Kugou, "lrclib" => LyricSource::Lrclib, _ => return None};
                    Some(crate::config::ProviderPreference {source, enabled: p.get("Enabled").and_then(Value::as_bool).unwrap_or(true)})
                }).collect();
                if mapped.len() == 4 && crate::online_sources::LyricSource::ALL.iter().all(|s| mapped.iter().filter(|p| p.source == *s).count() == 1) {prefs.providers = mapped;}
            }
            match serde_json::to_value(prefs) {
                Ok(value) => { preferences.insert(key.clone(), value); }
                Err(error) => crate::log_warn!("legacy player settings for {key} could not be converted: {error}"),
            }
        }
        out.insert("player_settings".into(), preferences.into());
    }
    if let Some(folders) = get(root, "LocalMusicFolders", "local_lyrics_dir").and_then(Value::as_array) {
        if let Some(first) = folders.iter().find_map(Value::as_str) {
            out.insert("local_lyrics_dir".into(), json!(first));
        }
    }
    if let (Some(x), Some(y)) = (
        number(root, "XOffset").and_then(|n| i32::try_from(n as i64).ok()),
        number(root, "YOffset").and_then(|n| i32::try_from(n as i64).ok()),
    ) {
        out.insert("floating_pos".into(), json!([x, y]));
    }

    migrate_taskbar_presentation(root, &mut out);
    migrate_spectrum(root, &mut out);
    Value::Object(out)
}

/// 旧版 `TaskbarEmbeddingEnabled` / `EmbeddedTaskbarWidth` 的换算
/// （对齐 `SettingsStore.MigrateTaskbarPresentation`）。
fn migrate_taskbar_presentation(root: &Value, out: &mut Map<String, Value>) {
    if get(root, "UseFloatingWindow", "floating_mode").is_some() {
        return;
    }
    if let Some(embedded) = get(root, "TaskbarEmbeddingEnabled", "taskbar_embedding_enabled")
        .and_then(Value::as_bool)
    {
        out.insert("floating_mode".into(), json!(!embedded));
        if embedded {
            let scale = number(root, "LyricsLayoutScalePercent")
                .unwrap_or(100.0)
                .clamp(25.0, 300.0)
                / 100.0;
            if let Some(width) = number(root, "EmbeddedTaskbarWidth") {
                let base = (width / scale).round().clamp(100.0, 1400.0);
                out.insert("overlay_width".into(), json!(base as i32));
            }
        }
    }
}

/// `SpectrumDisplayMode` 枚举映射到 Rust 的 0..3；旧版 `EnableSpectrum=false`
/// 保底关闭频谱。
fn migrate_spectrum(root: &Value, out: &mut Map<String, Value>) {
    let mapped = match get(root, "SpectrumDisplayMode", "spectrum_mode").and_then(Value::as_i64) {
        Some(-1) => Some(0), // Disabled
        Some(0) => Some(2),  // PureMusicOrNoLyrics
        Some(1) => Some(1),  // PureMusicOnly
        Some(2 | 3) => Some(3), // Always / Custom → 始终
        _ => None,
    };
    if let Some(mode) = mapped {
        out.insert("spectrum_mode".into(), json!(mode));
    } else if get(root, "EnableSpectrum", "enable_spectrum").and_then(Value::as_bool) == Some(false)
        && !out.contains_key("spectrum_mode")
    {
        out.insert("spectrum_mode".into(), json!(0));
    }
}

fn get<'a>(root: &'a Value, legacy: &str, snake: &str) -> Option<&'a Value> {
    root.get(legacy).or_else(|| root.get(snake))
}

fn number(root: &Value, key: &str) -> Option<f64> {
    get(root, key, key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
}

fn copy_bool(out: &mut Map<String, Value>, root: &Value, legacy: &str, snake: &str) {
    if let Some(value) = get(root, legacy, snake).and_then(Value::as_bool) {
        out.insert(snake.into(), json!(value));
    }
}

fn copy_int(out: &mut Map<String, Value>, root: &Value, legacy: &str, snake: &str) {
    if let Some(value) = number(root, legacy) {
        out.insert(snake.into(), json!(value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32));
    }
}

fn copy_uint(out: &mut Map<String, Value>, root: &Value, legacy: &str, snake: &str) {
    if let Some(value) = number(root, legacy) {
        out.insert(
            snake.into(),
            json!(value.clamp(0.0, f64::from(u32::MAX)) as u32),
        );
    }
}

fn copy_float(out: &mut Map<String, Value>, root: &Value, legacy: &str, snake: &str) {
    if let Some(value) = number(root, legacy) {
        out.insert(snake.into(), json!(value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_original_language_player_offsets_source_trust_and_custom_identity() {
        let original = json!({
            "UiLanguage": "Zh-Hant", "EnableLocalLyrics": false, "EnableBrowser": false,
            "EnableNetease": false,
            "CustomPlayerSources": [{"SourceAppUserModelId": "example!App", "DisplayName": "Example", "Enabled": false}],
            "PlayerSources": {"QQMusic": {"LyricOffsetMilliseconds": 250, "LyricProviders": [
                {"ProviderId":"LRCLIB", "Enabled":false}, {"ProviderId":"Netease", "Enabled":true},
                {"ProviderId":"QQMusic", "Enabled":true}, {"ProviderId":"Kugou", "Enabled":true}
            ]}}
        });
        let cfg: crate::config::Config = serde_json::from_value(map_legacy(&original)).unwrap();
        assert_eq!(cfg.ui_language, "Zh-Hant"); assert!(!cfg.enable_local_lyrics);
        assert!(!cfg.source_is_enabled("Netease")); assert!(!cfg.source_is_enabled("example!App"));
        assert_eq!(cfg.custom_sources["example!App"], "Example");
        let preferences = cfg.player_preferences("QQMusic.exe");
        assert_eq!(preferences.offset_ms, 250);
        assert_eq!(preferences.providers[0].source, crate::online_sources::LyricSource::Lrclib);
        assert!(!preferences.providers[0].enabled);
        assert!(cfg.search_fallback); // Disabling a player does not disable title matching globally.
    }

    #[test]
    fn maps_legacy_keys_to_config_fields() {
        let legacy = json!({
            "UseFloatingWindow": true,
            "ShowLyricsOnStartup": false,
            "ShowLyricTranslation": false,
            "EnableWordScanning": false,
            "WindowWidth": 520,
            "FloatingWindowWidth": 640,
            "LyricsLayoutScalePercent": 125,
            "LyricOffsetMilliseconds": -300,
            "FontSize": 18,
            "CoverSize": 40,
            "CoverGap": 12,
            "CoverCornerRadius": 8,
            "ShowCover": false,
            "SingleLineLyrics": true,
            "ShowBackground": true,
            "BackgroundOpacity": 0.4,
            "ShowBorder": true,
            "SpectrumDisplayMode": 0,
            "SourceRecognitionOrder": ["Netease", "QQMusic"],
            "LocalMusicFolders": ["D:\\music"],
            "XOffset": 12,
            "YOffset": -8
        });
        let mapped = map_legacy(&legacy);
        assert_eq!(mapped["floating_mode"], json!(true));
        assert_eq!(mapped["lyrics_visible"], json!(false));
        assert_eq!(mapped["show_translation"], json!(false));
        assert_eq!(mapped["word_scan"], json!(false));
        assert_eq!(mapped["overlay_width"], json!(520));
        assert_eq!(mapped["floating_width"], json!(640));
        assert_eq!(mapped["scale_percent"], json!(125));
        assert_eq!(mapped["offset_ms"], json!(-300));
        assert_eq!(mapped["font_size"], json!(18.0));
        assert_eq!(mapped["cover_radius"], json!(8.0));
        assert_eq!(mapped["show_cover"], json!(false));
        assert_eq!(mapped["single_line"], json!(true));
        assert_eq!(mapped["spectrum_mode"], json!(2));
        assert_eq!(mapped["source_order"], json!(["Netease", "QQMusic"]));
        assert_eq!(mapped["local_lyrics_dir"], json!("D:\\music"));
        assert_eq!(mapped["floating_pos"], json!([12, -8]));
    }

    #[test]
    fn maps_legacy_taskbar_embedding_and_spectrum_flag() {
        let legacy = json!({
            "TaskbarEmbeddingEnabled": true,
            "EmbeddedTaskbarWidth": 420,
            "LyricsLayoutScalePercent": 150,
            "EnableSpectrum": false
        });
        let mapped = map_legacy(&legacy);
        assert_eq!(mapped["floating_mode"], json!(false));
        assert_eq!(mapped["overlay_width"], json!(280));
        assert_eq!(mapped["spectrum_mode"], json!(0));
    }

    #[test]
    fn empty_legacy_yields_no_fields() {
        assert_eq!(map_legacy(&json!({})), json!({}));
    }
}
