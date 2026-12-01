//! 本地歌词：递归扫描媒体目录，读取 `.lrc/.qrc/.krc` 与音频内嵌歌词，GBK 回退解码。

use crate::lyrics::{self, Lyrics};
use std::path::{Path, PathBuf};

/// 本地媒体/歌词文件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalLyricKind {
    Lrc,
    Qrc,
    Krc,
    /// 可能含内嵌歌词的音频文件。
    Audio,
}

/// 扫描到的一个候选文件。
#[derive(Debug, Clone)]
pub struct LocalLyricFile {
    pub path: PathBuf,
    pub kind: LocalLyricKind,
}

const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "wav", "ogg", "opus", "wma",
];
const MAX_SCAN_DEPTH: usize = 32;
const MAX_SCAN_FILES: usize = 50_000;

/// 按扩展名归类，大小写不敏感。
pub fn kind_for_path(path: &Path) -> Option<LocalLyricKind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "lrc" => Some(LocalLyricKind::Lrc),
        "qrc" => Some(LocalLyricKind::Qrc),
        "krc" => Some(LocalLyricKind::Krc),
        ext if AUDIO_EXTENSIONS.contains(&ext) => Some(LocalLyricKind::Audio),
        _ => None,
    }
}

/// 默认目录 `文档\TaskbarLyrics`（无 USERPROFILE/HOME 时退到临时目录）。
pub fn default_local_lyrics_dir() -> PathBuf {
    for variable in ["USERPROFILE", "HOME"] {
        if let Ok(root) = std::env::var(variable) {
            if !root.trim().is_empty() {
                return PathBuf::from(root).join("Documents").join("TaskbarLyrics");
            }
        }
    }
    std::env::temp_dir().join("TaskbarLyrics")
}

/// 递归扫描配置里的本地歌词目录（只读配置；None 用默认目录）。
pub fn scan_local_lyrics() -> Vec<LocalLyricFile> {
    let configured = crate::config::peek(|c| c.local_lyrics_dir.clone())
        .filter(|dir| !dir.trim().is_empty());
    let root = configured.map(PathBuf::from).unwrap_or_else(default_local_lyrics_dir);
    scan_local_lyrics_in(&root)
}

/// 递归扫描指定根目录；无法访问的目录静默跳过，避免符号链接环与超大索引。
pub fn scan_local_lyrics_in(root: &Path) -> Vec<LocalLyricFile> {
    let mut files = Vec::new();
    if !root.is_dir() {
        return files;
    }
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    let mut visited = std::collections::HashSet::new();
    while let Some((dir, depth)) = pending.pop() {
        if depth > MAX_SCAN_DEPTH || files.len() >= MAX_SCAN_FILES {
            break;
        }
        let Ok(canonical) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if !visited.insert(canonical) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push((path, depth + 1));
                continue;
            }
            if let Some(kind) = kind_for_path(&path) {
                files.push(LocalLyricFile { path, kind });
                if files.len() >= MAX_SCAN_FILES {
                    break;
                }
            }
        }
    }
    files
}

/// 按曲名/艺人对扫描结果打分（仅做文件名包含匹配，0 表示不匹配）。
pub fn match_score(file: &LocalLyricFile, title: &str, artist: &str) -> u32 {
    let stem = file
        .path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = normalize_match(stem);
    let title = normalize_match(title);
    if stem.is_empty() || title.is_empty() {
        return 0;
    }
    let artist = normalize_match(artist);
    let title_hit = stem.contains(&title) || title.contains(&stem);
    if !title_hit {
        return 0;
    }
    let mut score = 80u32;
    if !artist.is_empty() && stem.contains(&artist) {
        score += 15;
    }
    score
}

fn normalize_match(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 取最高分候选（曲名/艺人都在文件名中出现者优先）。
pub fn find_best_match<'a>(
    files: &'a [LocalLyricFile],
    title: &str,
    artist: &str,
) -> Option<&'a LocalLyricFile> {
    files
        .iter()
        .max_by_key(|file| match_score(file, title, artist))
        .filter(|file| match_score(file, title, artist) > 0)
}

/// 读取一个本地文件并解析为歌词；无有效时间行时返回 None。
pub fn load_local_lyrics(path: &Path) -> Option<Lyrics> {
    let bytes = std::fs::read(path).ok()?;
    let text = match kind_for_path(path) {
        Some(LocalLyricKind::Audio) => extract_embedded_lyric(&bytes)?,
        _ => decode_text(&bytes),
    };
    if text.trim().is_empty() {
        return None;
    }
    let parsed = match kind_for_path(path) {
        Some(LocalLyricKind::Qrc) => lyrics::build_qrc(&text, ""),
        Some(LocalLyricKind::Krc) => lyrics::build_krc(&text, ""),
        Some(LocalLyricKind::Audio) => lyrics::parse_local_text(&text, ""),
        _ => lyrics::build(&text, "", ""),
    };
    (!parsed.lines.is_empty()).then_some(parsed)
}

/// 严格 UTF-8 优先，失败后用 GBK（code page 936）回退；兼容 UTF-8/UTF-16 BOM。
pub fn decode_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.strip_prefix('\u{feff}').unwrap_or(text).to_string();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return encoding_rs::UTF_16LE.decode(&bytes[2..]).0.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return encoding_rs::UTF_16BE.decode(&bytes[2..]).0.into_owned();
    }
    encoding_rs::GBK.decode(bytes).0.into_owned()
}

// ===== 内嵌歌词提取 =====

/// 依次尝试 ID3v2、FLAC Vorbis comment、MP4 `©lyr`。
pub fn extract_embedded_lyric(bytes: &[u8]) -> Option<String> {
    const EXTRACTORS: [fn(&[u8]) -> Option<String>; 3] = [
        extract_id3_lyrics,
        extract_flac_lyrics,
        extract_mp4_lyrics,
    ];
    for extract in EXTRACTORS {
        if let Some(text) = extract(bytes) {
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn id3_synchsafe(bytes: &[u8]) -> usize {
    let mut size = 0usize;
    for &byte in bytes.iter().take(4) {
        size = (size << 7) | (byte & 0x7f) as usize;
    }
    size
}

fn id3_terminator(bytes: &[u8], encoding: u8) -> Option<usize> {
    if encoding == 1 || encoding == 2 {
        (0..bytes.len().saturating_sub(1))
            .step_by(2)
            .find(|&i| bytes[i] == 0 && bytes[i + 1] == 0)
    } else {
        bytes.iter().position(|&byte| byte == 0)
    }
}

fn id3_text(encoding: u8, bytes: &[u8]) -> String {
    match encoding {
        0 => bytes.iter().map(|&byte| byte as char).collect(),
        3 => decode_text(bytes),
        1 => {
            let (encoding, bytes) = if bytes.starts_with(&[0xFF, 0xFE]) {
                (encoding_rs::UTF_16LE, &bytes[2..])
            } else if bytes.starts_with(&[0xFE, 0xFF]) {
                (encoding_rs::UTF_16BE, &bytes[2..])
            } else {
                (encoding_rs::UTF_16LE, bytes)
            };
            encoding.decode(bytes).0.into_owned()
        }
        2 => encoding_rs::UTF_16BE.decode(bytes).0.into_owned(),
        _ => decode_text(bytes),
    }
}

/// TXXX:LYRICS（或 LYRICS 出现在描述中）的文本值。
fn parse_id3_txxx(payload: &[u8]) -> Option<String> {
    let encoding = *payload.first()?;
    let rest = &payload[1..];
    let (description, value) = match id3_terminator(rest, encoding) {
        Some(end) => {
            let skip = if encoding == 1 || encoding == 2 { 2 } else { 1 };
            (&rest[..end], &rest[end + skip..])
        }
        None => (rest, &[][..]),
    };
    let description = id3_text(encoding, description).to_ascii_uppercase();
    if !description.contains("LYRICS") {
        return None;
    }
    let value = id3_text(encoding, value);
    (!value.trim().is_empty()).then_some(value)
}

/// SYLT：文本 + u32 大端时间戳序列；毫秒时间戳转换为 LRC 形式交给现有解析器。
fn parse_id3_sylt(payload: &[u8]) -> Option<String> {
    if payload.len() < 6 {
        return None;
    }
    let encoding = payload[0];
    let timestamp_format = payload[4];
    let rest = &payload[6..];
    let skip = if encoding == 1 || encoding == 2 { 2 } else { 1 };
    let mut pieces: Vec<(u32, String)> = Vec::new();
    let mut cursor = 0usize;
    while cursor < rest.len() {
        let Some(rel) = id3_terminator(&rest[cursor..], encoding) else {
            break;
        };
        let text_end = cursor + rel;
        let Some(timestamp_bytes) = rest.get(text_end + skip..text_end + skip + 4) else {
            break;
        };
        let timestamp = u32::from_be_bytes([
            timestamp_bytes[0],
            timestamp_bytes[1],
            timestamp_bytes[2],
            timestamp_bytes[3],
        ]);
        let text = id3_text(encoding, &rest[cursor..text_end]);
        if !text.trim().is_empty() {
            pieces.push((timestamp, text));
        }
        cursor = text_end + skip + 4;
    }
    if pieces.is_empty() {
        return None;
    }
    if timestamp_format == 1 {
        Some(
            pieces
                .iter()
                .map(|(ms, text)| {
                    format!(
                        "[{:02}:{:02}.{:03}]{}",
                        ms / 60_000,
                        (ms / 1_000) % 60,
                        ms % 1_000,
                        text
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else {
        // MPEG 帧时间戳无法可靠换算成毫秒，退化为行级文本。
        Some(pieces.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n"))
    }
}

/// 提取 MP3 ID3v2 的 TXXX:LYRICS 与 SYLT 帧（兼容 v2.2/v2.3/v2.4）。
pub fn extract_id3_lyrics(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return None;
    }
    let version = bytes[3];
    let tag_size = id3_synchsafe(&bytes[6..10]);
    let start = 10usize;
    let end = start.saturating_add(tag_size).min(bytes.len());
    let header_len = if version == 2 { 6usize } else { 10usize };
    let mut cursor = start;
    while cursor + header_len <= end {
        let short_id = &bytes[cursor..cursor + 3];
        if short_id[0] == 0 {
            break;
        }
        let id = if version >= 3 { &bytes[cursor..cursor + 4] } else { short_id };
        let frame_size = match version {
            2 => {
                let mut size = 0usize;
                for &byte in &bytes[cursor + 3..cursor + 6] {
                    size = (size << 8) | byte as usize;
                }
                size
            }
            3 => u32::from_be_bytes(
                bytes[cursor + 4..cursor + 8]
                    .try_into()
                    .ok()?,
            ) as usize,
            _ => id3_synchsafe(&bytes[cursor + 4..cursor + 8]),
        };
        let mut content_start = cursor + header_len;
        let content_end = content_start.saturating_add(frame_size);
        if content_end > end || frame_size == 0 {
            break;
        }
        if version >= 3 {
            let flags = bytes[cursor + 9];
            if flags & 0x80 != 0 || flags & 0x40 != 0 {
                // 压缩/加密帧无法直接解读。
                cursor = content_end;
                continue;
            }
            if flags & 0x02 != 0 {
                content_start += 1; // grouping identity
            }
        }
        let payload = &bytes[content_start..content_end];
        let found = if id == b"TXX" || id == b"TXXX" {
            parse_id3_txxx(payload)
        } else if id == b"SLT" || id == b"SYLT" {
            parse_id3_sylt(payload)
        } else {
            None
        };
        if let Some(text) = found {
            return Some(text);
        }
        cursor = content_end;
    }
    None
}

fn find_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| {
            window
                .iter()
                .zip(needle)
                .all(|(&left, &right)| left.eq_ignore_ascii_case(&right))
        })
}

/// 从 FLAC/Ogg 的 Vorbis comment 里提取 `KEY=value`；按 4 字节小端长度校验边界。
pub fn extract_vorbis_comment(bytes: &[u8], key: &str) -> Option<String> {
    let marker = format!("{}=", key).into_bytes();
    let mut from = 0usize;
    while let Some(rel) = find_ascii_ignore_case(&bytes[from..], &marker) {
        let index = from + rel;
        if index >= 4 {
            let length = u32::from_le_bytes(
                bytes[index - 4..index]
                    .try_into()
                    .ok()?,
            ) as usize;
            if length >= marker.len()
                && length <= 5 * 1024 * 1024
                && index + length <= bytes.len()
            {
                let comment = decode_text(&bytes[index..index + length]);
                if let Some((name, value)) = comment.split_once('=') {
                    if name.eq_ignore_ascii_case(key) && !value.trim().is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
        from = index + marker.len();
    }
    None
}

/// FLAC 文件常见的歌词 comment 名。
pub fn extract_flac_lyrics(bytes: &[u8]) -> Option<String> {
    for key in ["LYRICS", "SYNCEDLYRICS", "UNSYNCEDLYRICS"] {
        if let Some(text) = extract_vorbis_comment(bytes, key) {
            return Some(text);
        }
    }
    None
}

/// MP4 `©lyr` atom 的粗略字节扫描；按 atom 头推断载荷起点，遇 NUL 结束。
pub fn extract_mp4_lyrics(bytes: &[u8]) -> Option<String> {
    const PATTERNS: [&[u8]; 2] = [
        &[0xA9, b'l', b'y', b'r'],
        &[0xC2, 0xA9, b'l', b'y', b'r'],
    ];
    for pattern in PATTERNS {
        let mut from = 0usize;
        while let Some(rel) = find_ascii_ignore_case(&bytes[from..], pattern) {
            let position = from + rel;
            from = position + pattern.len();
            // 标准 ILST: [size][type][data box 头 8][版本/标志 4][locale 4][载荷]
            for offset in [20usize, 12, 4] {
                let Some(tail) = bytes.get(position + offset..) else {
                    continue;
                };
                let end = tail
                    .iter()
                    .position(|&byte| byte == 0)
                    .unwrap_or(tail.len())
                    .min(1024 * 1024);
                let text = decode_text(&tail[..end]).trim().to_string();
                if text.is_empty() {
                    continue;
                }
                if text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
                {
                    continue;
                }
                return Some(text);
            }
        }
    }
    None
}

// ===== 本地音频内嵌封面提取（ID3v2 APIC / FLAC PICTURE / MP4 covr） =====

/// 限制单次音频元数据头读取上限为 2 MiB，避免把整首无损音频读进内存。
const MAX_COVER_HEADER_BYTES: usize = 2 * 1024 * 1024;

/// 从音频文件头部字节中提取内嵌封面（支持 ID3v2 APIC、FLAC PICTURE、MP4 covr）。
pub fn extract_embedded_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    extract_id3_cover(bytes)
        .or_else(|| extract_flac_cover(bytes))
        .or_else(|| extract_mp4_cover(bytes))
}

/// 从磁盘音频文件读取内嵌封面（最多读取前 2 MiB）。
pub fn read_audio_embedded_cover(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.by_ref()
        .take(MAX_COVER_HEADER_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    extract_embedded_cover(&buf)
}

/// 判断路径是否为支持的音频文件扩展名。
pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(ext)))
}

/// 在本地歌词/音乐目录中查找与当前曲目匹配的音频文件，用于提取内嵌封面。
pub fn find_local_audio_for_cover(title: &str, artist: &str) -> Option<PathBuf> {
    let files = scan_local_lyrics();
    let audio_only: Vec<LocalLyricFile> = files
        .into_iter()
        .filter(|f| is_audio_file(&f.path))
        .collect();
    find_best_match(&audio_only, title, artist).map(|f| f.path.clone())
}

/// ID3v2 `APIC` 帧解析：跳过编码、MIME、图片类型、描述终止符，返回原始图片字节。
pub fn extract_id3_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return None;
    }
    let major = bytes[3];
    if major != 3 && major != 4 {
        return None;
    }
    let tag_size = id3_synchsafe(&bytes[6..10]);
    let tag_end = (10 + tag_size).min(bytes.len());
    let mut offset = 10usize;
    while offset + 10 <= tag_end {
        let id = &bytes[offset..offset + 4];
        if id == [0, 0, 0, 0] {
            break;
        }
        let size = if major == 4 {
            id3_synchsafe(&bytes[offset + 4..offset + 8])
        } else {
            u32::from_be_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]) as usize
        };
        if size == 0 || offset + 10 + size > tag_end {
            break;
        }
        let body = &bytes[offset + 10..offset + 10 + size];
        if id == b"APIC" && body.len() > 4 {
            let encoding = body[0];
            let mime_end = body[1..].iter().position(|&b| b == 0)?;
            let after_mime = 1 + mime_end + 1;
            if after_mime >= body.len() {
                return None;
            }
            // body[after_mime] is picture type (1 byte)
            let desc_start = after_mime + 1;
            if desc_start >= body.len() {
                return None;
            }
            let desc_end = id3_terminator(&body[desc_start..], encoding)?;
            let img_start = desc_start + desc_end + if encoding == 1 || encoding == 2 { 2 } else { 1 };
            if img_start < body.len() {
                return Some(body[img_start..].to_vec());
            }
        }
        offset += 10 + size;
    }
    None
}

/// FLAC `PICTURE` 元数据块（block type 6）解析。
pub fn extract_flac_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 4 || &bytes[0..4] != b"fLaC" {
        return None;
    }
    let mut offset = 4usize;
    while offset + 4 <= bytes.len() {
        let header = bytes[offset];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        let len = ((bytes[offset + 1] as usize) << 16)
            | ((bytes[offset + 2] as usize) << 8)
            | (bytes[offset + 3] as usize);
        offset += 4;
        if offset + len > bytes.len() {
            break;
        }
        if block_type == 6 && len >= 32 {
            let b = &bytes[offset..offset + len];
            let mut p = 4usize; // skip picture type
            let mime_len = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
            p += 4 + mime_len;
            if p + 4 > b.len() {
                return None;
            }
            let desc_len = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
            p += 4 + desc_len + 16; // skip width, height, depth, colors (4 * u32)
            if p + 4 > b.len() {
                return None;
            }
            let data_len = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
            p += 4;
            if data_len > 0 && p + data_len <= b.len() {
                return Some(b[p..p + data_len].to_vec());
            }
        }
        offset += len;
        if is_last {
            break;
        }
    }
    None
}

/// MP4 `covr` atom 粗略解析：定位 `covr` 后紧跟的 `data` box 并提取图片载荷。
pub fn extract_mp4_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    let pos = find_ascii_ignore_case(bytes, b"covr")?;
    let tail = bytes.get(pos + 4..)?;
    let data_pos = find_ascii_ignore_case(tail, b"data")?;
    if data_pos < 4 {
        return None;
    }
    let box_size = u32::from_be_bytes([
        tail[data_pos - 4],
        tail[data_pos - 3],
        tail[data_pos - 2],
        tail[data_pos - 1],
    ]) as usize;
    // data box: [size 4][type 'data' 4][version/flags 4][locale 4][payload...]
    if box_size <= 16 || data_pos - 4 + box_size > tail.len() {
        return None;
    }
    Some(tail[data_pos + 12..data_pos - 4 + box_size].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tlr-local-formats-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            id
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn decode_text_uses_utf8_then_gbk() {
        assert_eq!(decode_text("你好".as_bytes()), "你好");
        // GBK: 歌词 = B8 E8 B4 CA
        assert_eq!(decode_text(&[0xB8, 0xE8, 0xB4, 0xCA]), "歌词");
        assert_eq!(decode_text(&[0xEF, 0xBB, 0xBF, b'h', b'i']), "hi");
    }

    #[test]
    fn extract_vorbis_comment_reads_length_prefixed_value() {
        let comment = b"LYRICS=[00:01.00]hello";
        let mut bytes = b"fLaC".to_vec();
        bytes.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        bytes.extend_from_slice(comment);
        assert_eq!(
            extract_flac_lyrics(&bytes).as_deref(),
            Some("[00:01.00]hello")
        );
    }

    #[test]
    fn extract_id3_txxx_and_sylt_frames() {
        let mut bytes = b"ID3\x03\x00\x00".to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 0]); // 由下面的帧填充后回填
        let mut frame = vec![0u8, b'L', b'Y', b'R', b'I', b'C', b'S', 0];
        frame.extend_from_slice(b"[00:02.00]line");
        bytes.extend_from_slice(b"TXXX");
        bytes.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&[0, 0]);
        bytes.extend_from_slice(&frame);
        let tag_size = 10 + frame.len();
        bytes[6..10].copy_from_slice(&[
            ((tag_size >> 21) & 0x7f) as u8,
            ((tag_size >> 14) & 0x7f) as u8,
            ((tag_size >> 7) & 0x7f) as u8,
            (tag_size & 0x7f) as u8,
        ]);
        assert_eq!(
            extract_id3_lyrics(&bytes).as_deref(),
            Some("[00:02.00]line")
        );

        // SYLT：UTF-8，毫秒时间戳，两个词
        let mut sylt = vec![3u8, b'e', b'n', b'g', 1, 1];
        sylt.extend_from_slice(b"a\0");
        sylt.extend_from_slice(&1000u32.to_be_bytes());
        sylt.extend_from_slice(b"b\0");
        sylt.extend_from_slice(&1500u32.to_be_bytes());
        let mut sylt_bytes = b"ID3\x04\x00\x00".to_vec();
        let frame_len = sylt.len() + 10;
        let size = [
            ((frame_len >> 21) & 0x7f) as u8,
            ((frame_len >> 14) & 0x7f) as u8,
            ((frame_len >> 7) & 0x7f) as u8,
            (frame_len & 0x7f) as u8,
        ];
        sylt_bytes.extend_from_slice(&size);
        sylt_bytes.extend_from_slice(b"SYLT");
        let frame_size = [
            ((sylt.len() >> 21) & 0x7f) as u8,
            ((sylt.len() >> 14) & 0x7f) as u8,
            ((sylt.len() >> 7) & 0x7f) as u8,
            (sylt.len() & 0x7f) as u8,
        ];
        sylt_bytes.extend_from_slice(&frame_size);
        sylt_bytes.extend_from_slice(&[0, 0]);
        sylt_bytes.extend_from_slice(&sylt);
        let extracted = extract_id3_lyrics(&sylt_bytes).expect("SYLT frame");
        assert_eq!(extracted, "[00:01.000]a\n[00:01.500]b");
    }

    #[test]
    fn extract_mp4_clyr_atom() {
        let mut bytes = b"\0\0\0\x30ftypM4A ".to_vec();
        bytes.extend_from_slice(&24u32.to_be_bytes());
        bytes.extend_from_slice(&[0xA9, b'l', b'y', b'r']);
        bytes.extend_from_slice(&16u32.to_be_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(b"[00:03.00]mp4 lyric");
        bytes.push(0);
        assert_eq!(
            extract_mp4_lyrics(&bytes).as_deref(),
            Some("[00:03.00]mp4 lyric")
        );
    }

    #[test]
    fn scan_and_load_nested_local_files() {
        let root = temp_dir();
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let qrc = nested.join("Artist - Song.qrc");
        std::fs::write(
            &qrc,
            "<Lyric><Line t=\"1000\"><Syl t=\"1000\" d=\"400\">词</Syl></Line></Lyric>",
        )
        .unwrap();
        let ignored = root.join("notes.txt");
        std::fs::write(&ignored, "ignore").unwrap();

        let files = scan_local_lyrics_in(&root);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, LocalLyricKind::Qrc);
        assert_eq!(match_score(&files[0], "Song", "Artist"), 95);
        assert_eq!(find_best_match(&files, "Song", "Artist").unwrap().path, qrc);

        let lyrics = load_local_lyrics(&qrc).unwrap();
        assert!(lyrics.word_level);
        assert_eq!(lyrics.lines[0].words[0].text, "词");

        let _ = std::fs::remove_dir_all(&root);
    }
}
