//! Original TaskbarLyrics catalog and language detection policy (see assets/locales/LICENSE).
use std::{collections::BTreeMap, sync::{LazyLock, atomic::{AtomicU8, Ordering}}};
type Catalog = BTreeMap<String, BTreeMap<String, String>>;
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    match serde_json::from_str(include_str!("../assets/locales/original.json")) {
        Ok(catalog) => catalog,
        Err(error) => {
            crate::log_error!("bundled language catalog is invalid: {error}");
            Catalog::new()
        }
    }
});
static REVERSE: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    CATALOG
        .get("Zh-CN")
        .map(|section| section.iter().map(|(key, value)| (value.clone(), key.clone())).collect())
        .unwrap_or_default()
});
static EXTRA_EN: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    match serde_json::from_str(include_str!("../assets/locales/extra-en.json")) {
        Ok(strings) => strings,
        Err(error) => {
            crate::log_error!("bundled extra English strings are invalid: {error}");
            BTreeMap::new()
        }
    }
});
static LANGUAGE: AtomicU8 = AtomicU8::new(0);
pub const LANGUAGES: [(&str, &str); 4] = [("", "自动检测"), ("Zh-CN", "简体中文"), ("EN", "English"), ("Zh-Hant", "繁體中文")];
pub fn normalize(value: &str) -> &str { if LANGUAGES.iter().any(|(key, _)| *key == value) {value} else {""} }
pub fn detect(locale: &str) -> &'static str {
    let locale = locale.to_ascii_lowercase();
    if locale.starts_with("zh-hant") || ["zh-tw", "zh-hk", "zh-mo", "zh-cht"].contains(&locale.as_str()) {"Zh-Hant"}
    else if locale == "zh-cn" {"Zh-CN"} else {"EN"}
}
pub fn apply_preference(value: &str) {
    let value = normalize(value);
    let detected;
    let selected = if value.is_empty() {
        #[cfg(windows)] {
            // SAFETY: This declaration copies the documented kernel32 signature exactly; the callee only writes up to `count` UTF-16 units into `buffer` and never retains the pointer.
            #[link(name="kernel32")] unsafe extern "system" {fn GetUserDefaultLocaleName(buffer: *mut u16, count: i32) -> i32;}
            let mut buffer = [0u16; 85];
            // SAFETY: `buffer` is a live stack array of 85 `u16` values, so the pointer, alignment and writable length all match the `85` passed as `count`, and the returned length is bounds-checked before slicing.
            let length = unsafe {GetUserDefaultLocaleName(buffer.as_mut_ptr(), 85)};
            detected = if length > 1 {String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(1) - 1])} else {"en-US".into()};
        }
        #[cfg(not(windows))] { detected = "en-US".to_string(); }
        detect(&detected)
    } else {value};
    LANGUAGE.store(match selected {"EN" => 1, "Zh-Hant" => 2, _ => 0}, Ordering::SeqCst);
}
pub fn language() -> &'static str {match LANGUAGE.load(Ordering::SeqCst) {1 => "EN", 2 => "Zh-Hant", _ => "Zh-CN"}}
pub fn t(key: &str) -> String { CATALOG.get(language()).and_then(|section| section.get(key)).cloned().unwrap_or_else(|| key.to_string()) }
pub fn text(value: impl AsRef<str>) -> String {
    let value = value.as_ref();
    if language() == "Zh-CN" {return value.to_string();}
    if let Some(key) = REVERSE.get(value) {return t(key);}
    if language() == "EN" {
        if let Some(translated) = EXTRA_EN.get(value) {return translated.clone();}
        for (template, translated) in EXTRA_EN.iter() {
            if template.contains('{') {if let Some(result) = format_translation(template, translated, value) {return result;}}
        }
        if let (Some(source), Some(english)) = (CATALOG.get("Zh-CN"), CATALOG.get("EN")) {
            for (key, template) in source {
                if !template.contains('{') {continue;}
                if let Some(result) = english.get(key).and_then(|translated| format_translation(template, translated, value)) {return result;}
            }
        }
        return value.to_string();
    }
    #[cfg(windows)] {
        // SAFETY: This declaration mirrors LCMapStringW as documented: `source` must hold `length` UTF-16 units, `output` must be writable for `capacity` units, and neither pointer is stored beyond the call.
        #[link(name="kernel32")] unsafe extern "system" {fn LCMapStringW(locale: u32, flags: u32, source: *const u16, length: i32, output: *mut u16, capacity: i32) -> i32;}
        let input: Vec<u16> = value.encode_utf16().collect();
        let mut output = vec![0u16; input.len()*2+1];
        // SAFETY: `input` is a live `Vec<u16>` whose pointer/length pair describes an initialized, properly aligned region, and `output` holds `input.len()*2+1` units; LCMapStringW writes at most `capacity` units and returns 0 if that is too small, so the success count always fits for the slice below.
        let count = unsafe {LCMapStringW(0x800, 0x04000000, input.as_ptr(), i32::try_from(input.len()).unwrap_or(0), output.as_mut_ptr(), i32::try_from(output.len()).unwrap_or(0))};
        if count > 0 {return String::from_utf16_lossy(&output[..usize::try_from(count).unwrap_or(0)]);}
    }
    value.to_string()
}

fn format_translation(template: &str, translated: &str, value: &str) -> Option<String> {
    if !template.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {return None;}
    let mut captures = BTreeMap::new();
    let mut rest = value;
    let mut remaining = template;
    let mut position = 0usize;
    while let Some(open) = remaining.find('{') {
        let prefix = &remaining[..open]; rest = rest.strip_prefix(prefix)?;
        let close = remaining[open+1..].find('}')? + open + 1;
        let spec = &remaining[open+1..close];
        let name = spec.split(':').next().unwrap_or("");
        let name = if name.is_empty() {position.to_string()} else {name.to_string()}; position += 1;
        remaining = &remaining[close+1..];
        let next_literal = remaining.split('{').next().unwrap_or("");
        let length = if next_literal.is_empty() {if remaining.is_empty() {rest.len()} else {return None;}} else {rest.find(next_literal)?};
        captures.insert(name, rest[..length].to_string()); rest = &rest[length..];
    }
    if rest != remaining {return None;}
    let mut result = String::new(); let mut remaining = translated;
    while let Some(open) = remaining.find('{') {
        result.push_str(&remaining[..open]);
        let close = remaining[open+1..].find('}')?+open+1;
        let name = remaining[open+1..close].split(':').next()?;
        result.push_str(captures.get(name)?); remaining = &remaining[close+1..];
    }
    result.push_str(remaining); Some(result)
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn original_language_detection_policy() {
        assert_eq!(detect("zh-CN"), "Zh-CN"); assert_eq!(detect("zh-TW"), "Zh-Hant");
        assert_eq!(detect("zh-Hant-HK"), "Zh-Hant"); assert_eq!(detect("ja-JP"), "EN");
        assert_eq!(normalize("ja-JP"), ""); assert_eq!(normalize("Zh-Hant"), "Zh-Hant");
    }
    #[test] fn catalog_has_all_original_languages_and_navigation() {
        for language in ["Zh-CN", "EN", "Zh-Hant"] {assert_eq!(CATALOG[language].len(), 854);}
        assert_eq!(CATALOG["EN"]["UI_General"], "General");
        assert_eq!(CATALOG["Zh-Hant"]["UI_General"], "常規");
    }
    #[test] fn translated_progress_preserves_values_without_reformatting_user_data() {
        assert_eq!(format_translation("已下载 {count} MB", "Downloaded {count} MB", "已下载 12.5 MB"), Some("Downloaded 12.5 MB".into()));
        assert_eq!(format_translation("{0} 分钟前", "{0} minutes ago", "5 分钟前"), Some("5 minutes ago".into()));
        assert_eq!(format_translation("{0}", "{0}", "a song title"), None);
    }
}
