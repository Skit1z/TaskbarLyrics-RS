//! 歌词数据模型与解析：LRC（行级 + 增强 LRC 逐词）、YRC（网易云逐词）、翻译合并、当前句定位。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Word {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub start_ms: u64,
    pub end_ms: u64,
    /// 逐词歌词的词元；行级歌词（LRC）时只有一个覆盖整行的词元。
    pub words: Vec<Word>,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub word_level: bool,
}

impl Lyrics {
    /// 定位 pos 所在行：start <= pos < end；若处于行间隙取前一行。
    pub fn index_at(&self, pos_ms: u64) -> Option<usize> {
        let mut found: Option<usize> = None;
        for (i, line) in self.lines.iter().enumerate() {
            if line.start_ms <= pos_ms {
                found = Some(i);
            } else {
                break;
            }
        }
        found
    }

    pub fn line_at(&self, pos_ms: u64) -> Option<&Line> {
        self.index_at(pos_ms).map(|i| &self.lines[i])
    }

    pub fn next_line(&self, pos_ms: u64) -> Option<&Line> {
        self.index_at(pos_ms).and_then(|i| self.lines.get(i + 1))
    }

    /// 纯音乐判定（对齐主版本 LyricDocument.LooksLikePureMusic）：
    /// 去掉信息行（作词/作曲/lyrics…）后只剩一行含"纯音乐"的歌词。
    pub fn is_pure_music(&self) -> bool {
        let content: Vec<String> = self
            .lines
            .iter()
            .map(|line| plain(line))
            .filter(|text| !text.is_empty() && !is_informational_line(text))
            .collect();
        content.len() == 1 && content[0].contains("纯音乐")
    }
}

fn plain(line: &Line) -> String {
    line.words.iter().map(|w| w.text.as_str()).collect()
}

fn is_informational_line(text: &str) -> bool {
    if text.contains("纯音乐") {
        return false;
    }
    const KEYWORDS: [&str; 17] = [
        "获取", "来源", "提供", "贡献", "上传", "制作", "校对", "翻译",
        "作词", "作曲", "编曲", "歌词", "歌詞", "lyric", "provided", "generated", "composer",
    ];
    let lower = text.to_ascii_lowercase();
    KEYWORDS
        .iter()
        .any(|k| lower.contains(&k.to_ascii_lowercase()))
}

/// 从一行歌词提取所有行首时间标签，返回 (时间标签列表, 剩余文本)。
/// 同时顺带识别 `[offset:±ms]`（通过 carry 偏移量返回）。
fn strip_tags(line: &str) -> (Vec<u64>, Option<i64>, String) {
    let mut times: Vec<u64> = Vec::new();
    let mut offset: Option<i64> = None;
    let mut rest = line.trim();

    while let Some(open) = rest.find('[') {
        if open != 0 {
            break;
        }
        let Some(close) = rest.find(']') else { break };
        let tag = &rest[1..close];
        rest = &rest[close + 1..];

        if let Some(v) = tag.strip_prefix("offset") {
            if let Some(v) = v.trim().strip_prefix(':') {
                if let Ok(v) = v.trim().parse::<i64>() {
                    offset = Some(v);
                }
            }
            continue;
        }
        if let Some(ms) = parse_time_tag(tag) {
            times.push(ms);
        }
    }

    (times, offset, rest.trim().to_string())
}

/// `[mm:ss.xx]` / `[mm:ss.xxx]` → 毫秒
fn parse_time_tag(tag: &str) -> Option<u64> {
    let (min_s, sec_s) = tag.split_once(':')?;
    let minutes: u64 = min_s.trim().parse().ok()?;
    let (sec_part, frac_part) = match sec_s.split_once('.') {
        Some((s, f)) => (s, f),
        None => (sec_s, ""),
    };
    let seconds: u64 = sec_part.trim().parse().ok()?;
    // 小数部分：1 位 = 100ms，2 位 = 10ms，3 位 = 1ms
    let frac_ms = match frac_part.len() {
        0 => 0,
        1 => frac_part.parse::<u64>().ok()? * 100,
        2 => frac_part.parse::<u64>().ok()? * 10,
        _ => frac_part[..3].parse::<u64>().ok()?,
    };
    Some(minutes * 60_000 + seconds * 1_000 + frac_ms)
}

/// 解析 LRC 文本为行级歌词（兼容入口；增强 LRC 的逐词时间轴也会填进 words）。
pub fn parse_lrc(text: &str) -> Vec<Line> {
    parse_lrc_detail(text).0
}

/// 解析 LRC，并返回是否存在可用的增强逐词时间轴。
///
/// 增强 LRC 形如 `[00:00.00]<00:00.00>你<00:00.30>好<00:01.00>`：
/// 行内 `<mm:ss.xx>` 是逐词边界，边界之间的文本为一个词元，最后一个边界只作结束标记。
/// 与原版 LocalLyricProvider 一致，只有所有尖括号都是合法时间标签且末尾无残留文本时才启用。
pub fn parse_lrc_detail(text: &str) -> (Vec<Line>, bool) {
    let mut offset_ms: i64 = 0;
    // (行首时间, 文本, 增强逐词时间轴)
    let mut out: Vec<(u64, String, Option<Vec<Word>>)> = Vec::new();
    let mut word_level = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || !line.starts_with('[') {
            continue;
        }
        let (times, offset, content) = strip_tags(line);
        if let Some(v) = offset {
            offset_ms = v;
        }
        if times.is_empty() || content.is_empty() {
            continue;
        }

        let enhanced = parse_enhanced_words(&content, offset_ms);
        // 非增强歌词里的时间标签只是行首重复标注，不能留在显示文本中。
        let content = if enhanced.is_some() {
            content
        } else {
            strip_inline_time_tags(&content)
        };
        if word_level {
            // 已存在至少一行逐词歌词；本次解析结果正常累加。
        } else if enhanced.is_some() {
            word_level = true;
        }
        for ms in times {
            out.push((shift_ms(ms, offset_ms), content.clone(), enhanced.clone()));
        }
    }

    out.sort_by_key(|(ms, _, _)| *ms);

    let mut lines: Vec<Line> = Vec::new();
    for (start_ms, text, words) in out {
        // 原版 AlignDuplicateTimestamps：同一时间戳重复出现时，后一行作为译文。
        if let Some(last) = lines.last_mut() {
            if last.start_ms == start_ms {
                if last.translation.is_none() {
                    last.translation = Some(text);
                }
                continue;
            }
        }
        let end_ms = words
            .as_ref()
            .and_then(|ws| ws.last().map(|w| w.end_ms))
            .filter(|end| *end > start_ms)
            .unwrap_or(0);
        lines.push(Line {
            start_ms,
            end_ms,
            words: words.unwrap_or_else(|| vec![Word {
                start_ms,
                end_ms: 0,
                text,
            }]),
            translation: None,
        });
    }

    fill_end_times(&mut lines);
    (lines, word_level)
}

fn shift_ms(ms: u64, offset_ms: i64) -> u64 {
    (ms as i64 - offset_ms).max(0) as u64
}

/// 删掉行内合法时间标签（保留其它尖括号内容），用于整行 LRC 的显示文本。
fn strip_inline_time_tags(content: &str) -> String {
    let bytes = content.as_bytes();
    let mut out = String::with_capacity(content.len());
    let mut copy_from = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel) = content[i + 1..].find('>') {
                let close = i + 1 + rel;
                if parse_time_tag(&content[i + 1..close]).is_some() {
                    out.push_str(&content[copy_from..i]);
                    i = close + 1;
                    copy_from = i;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&content[copy_from..]);
    out.trim().to_string()
}

/// 从行内文本提取逐词边界。任何非时间标签的尖括号都视为普通 LRC，回退到整行模式。
fn parse_enhanced_words(content: &str, offset_ms: i64) -> Option<Vec<Word>> {
    let bytes = content.as_bytes();
    let mut boundaries: Vec<(usize, usize, u64)> = Vec::new(); // (开始, 结束, 时间)
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                let rel = content[i + 1..].find('>')?;
                let close = i + 1 + rel;
                let ms = parse_time_tag(&content[i + 1..close])?;
                boundaries.push((i, close + 1, ms));
                i = close + 1;
            }
            b'>' => return None,
            _ => i += 1,
        }
    }
    if boundaries.is_empty() {
        return None;
    }
    // 末尾必须紧跟结束边界（无残留文本），否则按整行歌词处理。
    if !content[boundaries.last()?.1..].trim().is_empty() {
        return None;
    }

    let mut words: Vec<Word> = Vec::new();
    for (index, (_, text_start, ms)) in boundaries.iter().enumerate() {
        let text_end = boundaries
            .get(index + 1)
            .map(|b| b.0)
            .unwrap_or(content.len());
        let text = content[*text_start..text_end].trim();
        if text.is_empty() {
            continue;
        }
        let start_ms = shift_ms(*ms, offset_ms);
        let end_ms = match boundaries.get(index + 1) {
            Some(boundary) => shift_ms(boundary.2, offset_ms),
            None => return None,
        };
        if end_ms <= start_ms {
            return None;
        }
        words.push(Word {
            start_ms,
            end_ms,
            text: text.to_string(),
        });
    }

    (!words.is_empty()).then_some(words)
}

/// 解析网易云 YRC 逐词格式：
/// `[3700,3750](3700,240,0)夏(3940,180,0)末 ...`
pub fn parse_yrc(text: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();

    for raw in text.lines() {
        let line = raw.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else { continue };
        let head = &line[1..close];
        let Some((start_s, dur_s)) = head.split_once(',') else { continue };
        let Ok(start_ms) = start_s.trim().parse::<u64>() else { continue };
        let Ok(dur) = dur_s.trim().parse::<u64>() else { continue };
        let body = &line[close + 1..];
        if !body.contains('(') {
            continue; // 无词元，跳过
        }

        let mut words: Vec<Word> = Vec::new();
        let mut rest = body;
        while let Some(open) = rest.find('(') {
            let after_open = &rest[open + 1..];
            let Some(close_w) = after_open.find(')') else { break };
            let tuple = &after_open[..close_w];
            let text_start = open + 1 + close_w + 1;
            let text_end = rest[text_start..]
                .find('(')
                .map(|i| text_start + i)
                .unwrap_or(rest.len());
            let word_text = rest[text_start..text_end].trim_end_matches('\r').to_string();

            let mut parts = tuple.split(',');
            let ws = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
            let wd = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
            if let (Some(ws), Some(wd)) = (ws, wd) {
                if !word_text.is_empty() {
                    words.push(Word {
                        start_ms: ws,
                        end_ms: ws.saturating_add(wd),
                        text: word_text,
                    });
                }
            }
            rest = &rest[text_end..];
            if rest.is_empty() {
                break;
            }
        }

        if words.is_empty() {
            continue;
        }
        lines.push(Line {
            start_ms,
            end_ms: start_ms + dur,
            words,
            translation: None,
        });
    }

    lines.sort_by_key(|l| l.start_ms);
    lines
}

/// 按时间戳合并翻译（逐行匹配，10ms 容差）。
pub fn merge_translation(lines: &mut [Line], translation: &str) {
    let mut pairs: Vec<(u64, String)> = Vec::new();
    for raw in translation.lines() {
        let line = raw.trim();
        if line.is_empty() || !line.starts_with('[') {
            continue;
        }
        let (times, _, content) = strip_tags(line);
        if times.is_empty() || content.is_empty() {
            continue;
        }
        for ms in times {
            pairs.push((ms, content.clone()));
        }
    }

    for line in lines.iter_mut() {
        if let Some((_, text)) = pairs
            .iter()
            .find(|(ms, _)| ms.abs_diff(line.start_ms) <= 10)
        {
            line.translation = Some(text.clone());
        }
    }
}

fn fill_end_times(lines: &mut [Line]) {
    for i in 0..lines.len() {
        if lines[i].end_ms == 0 {
            lines[i].end_ms = lines
                .get(i + 1)
                .map(|next| next.start_ms)
                .unwrap_or(lines[i].start_ms + 10_000);
        }
    }
}

/// 组装 Lyrics：优先 YRC 逐词，其次 LRC；合并翻译。
pub fn build(raw_lrc: &str, raw_tlyric: &str, raw_yrc: &str) -> Lyrics {
    let yrc_lines = parse_yrc(raw_yrc);
    if !yrc_lines.is_empty() {
        let mut lines = yrc_lines;
        merge_translation(&mut lines, raw_tlyric);
        return Lyrics {
            lines,
            word_level: true,
        };
    }

    let (mut lines, enhanced) = parse_lrc_detail(raw_lrc);
    merge_translation(&mut lines, raw_tlyric);
    Lyrics {
        lines,
        word_level: enhanced,
    }
}

// ===== QRC / KRC（本地文件格式） =====

/// 查找形如 `<name ...>` 的标签（大小写不敏感），返回 (起始, 结束后一位, 属性区)。
fn find_open_tag<'a>(text: &'a str, lower: &str, name: &str, from: usize) -> Option<(usize, usize, &'a str)> {
    let needle = format!("<{}", name.to_ascii_lowercase());
    let mut search = from;
    while let Some(rel) = lower[search..].find(&needle) {
        let start = search + rel;
        let after = start + needle.len();
        let boundary = lower.as_bytes().get(after).copied().unwrap_or(b'>');
        if boundary.is_ascii_whitespace() || boundary == b'>' || boundary == b'/' {
            let close = text[after..].find('>').map(|i| after + i)?;
            return Some((start, close + 1, &text[after..close]));
        }
        search = after;
    }
    None
}

/// 从标签属性区读取无符号整数属性（大小写不敏感，支持单/双引号和无引号）。
fn attr_u64(head: &str, name: &str) -> Option<u64> {
    let lower = head.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search = 0;
    while let Some(rel) = lower[search..].find(&needle) {
        let pos = search + rel;
        let before_ok = pos == 0 || bytes[pos - 1].is_ascii_whitespace();
        let mut cursor = pos + needle.len();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if before_ok && bytes.get(cursor) == Some(&b'=') {
            cursor += 1;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            let value = match bytes.get(cursor) {
                Some(b'"') | Some(b'\'') => {
                    let quote = bytes[cursor];
                    let rest = &head[cursor + 1..];
                    let end = rest.find(quote as char)?;
                    &rest[..end]
                }
                _ => {
                    let rest = &head[cursor..];
                    let len = rest
                        .bytes()
                        .take_while(u8::is_ascii_digit)
                        .count();
                    &rest[..len]
                }
            };
            if let Ok(number) = value.trim().parse::<u64>() {
                return Some(number);
            }
        }
        search = pos + needle.len();
    }
    None
}

/// 解析 XML 实体（`&amp;` / `&#123;` / `&#x1F600;` 等）。
fn xml_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 1..];
        let Some(end) = tail.find(';') else {
            out.push('&');
            rest = &rest[pos + 1..];
            continue;
        };
        let entity = &tail[..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => match entity.strip_prefix('#') {
                Some(digits) => {
                    if let Some(hex) = digits.strip_prefix('x').or_else(|| digits.strip_prefix('X')) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else {
                        digits.parse::<u32>().ok().and_then(char::from_u32)
                    }
                }
                None => None,
            },
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = &rest[pos + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// 去掉文本里残留的标签（用于没有逐词信息时的整行显示文本）。
fn strip_xml_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let Some(end) = rest[pos..].find('>') else {
            break;
        };
        rest = &rest[pos + end + 1..];
    }
    out.push_str(rest);
    xml_unescape(out.trim())
}

/// QRC  syllable 时间既可能是绝对毫秒，也可能是相对行首的偏移。
fn syllable_start(raw: u64, line_start: u64) -> u64 {
    if raw >= line_start {
        raw
    } else {
        line_start.saturating_add(raw)
    }
}

/// 解析 QQ 音乐 QRC：`<Lyric><Line t="1000"><Syl t="1000" d="500">你</Syl>...</Line></Lyric>`。
pub fn parse_qrc(text: &str) -> Vec<Line> {
    parse_qrc_detail(text).0
}

/// 同 [`parse_qrc`]，额外返回是否存在逐词时间轴。
pub fn parse_qrc_detail(text: &str) -> (Vec<Line>, bool) {
    let lower = text.to_ascii_lowercase();
    // (行首时间, 整行文本, 逐词时间轴)
    let mut out: Vec<(u64, String, Option<Vec<Word>>)> = Vec::new();
    let mut search = 0;
    while let Some((_, body_start, head)) = find_open_tag(text, &lower, "line", search) {
        let line_start = attr_u64(head, "t").unwrap_or(0);
        let self_closing = head.trim_end().ends_with('/');
        let body_end = if self_closing {
            body_start
        } else {
            find_open_tag(text, &lower, "/line", body_start)
                .map(|(start, _, _)| start)
                .unwrap_or(text.len())
        };
        let body = &text[body_start..body_end];
        let mut words: Vec<Word> = Vec::new();
        let body_lower = body.to_ascii_lowercase();
        let mut inner = 0;
        while let Some((_, content_start, syl_head)) = find_open_tag(body, &body_lower, "syl", inner) {
            let raw_start = attr_u64(syl_head, "t").unwrap_or(0);
            let duration = attr_u64(syl_head, "d").unwrap_or(0);
            let syl_self_closing = syl_head.trim_end().ends_with('/');
            let content_end = if syl_self_closing {
                content_start
            } else {
                find_open_tag(body, &body_lower, "/syl", content_start)
                    .map(|(start, _, _)| start)
                    .unwrap_or(body.len())
            };
            let word_text = xml_unescape(&body[content_start..content_end]).trim().to_string();
            let start = syllable_start(raw_start, line_start);
            let end = start.saturating_add(duration);
            if !word_text.is_empty() {
                words.push(Word {
                    start_ms: start,
                    end_ms: end,
                    text: word_text,
                });
            }
            inner = content_end.saturating_add(6); // 跳过 </syl>
        }
        words.sort_by_key(|w| (w.start_ms, w.end_ms));

        let plain = strip_xml_tags(body);
        if !plain.is_empty() {
            out.push((
                line_start,
                plain,
                if words.is_empty() { None } else { Some(words) },
            ));
        }
        // 关闭标签可能是 </LINE>；大小写不敏感地定位真实结束位置。
        search = if body_end < text.len() {
            lower[body_end..]
                .find("</line")
                .and_then(|rel| {
                    let after_name = body_end + rel + "</line".len();
                    text[after_name..]
                        .find('>')
                        .map(|gt| after_name + gt + 1)
                })
                .unwrap_or(text.len())
        } else {
            text.len()
        };
    }

    out.sort_by_key(|(ms, _, _)| *ms);
    let mut lines: Vec<Line> = Vec::new();
    let word_level = out.iter().any(|(_, _, words)| words.is_some());
    for (start_ms, text, words) in out {
        if let Some(last) = lines.last_mut() {
            if last.start_ms == start_ms {
                if last.translation.is_none() {
                    last.translation = Some(text);
                }
                continue;
            }
        }
        let end_ms = words
            .as_ref()
            .and_then(|ws| ws.last().map(|w| w.end_ms))
            .unwrap_or(0);
        lines.push(Line {
            start_ms,
            end_ms,
            words: words.unwrap_or_else(|| vec![Word {
                start_ms,
                end_ms: 0,
                text,
            }]),
            translation: None,
        });
    }
    fill_end_times(&mut lines);
    (lines, word_level)
}

/// 解析 QRC 并返回 `Lyrics`（含译文）。
pub fn build_qrc(raw: &str, translation: &str) -> Lyrics {
    let (mut lines, word_level) = parse_qrc_detail(raw);
    merge_translation(&mut lines, translation);
    Lyrics { lines, word_level }
}

/// 最小 base64 解码器：忽略空白，接受省略 padding 的输入，遇到非法字符返回 None。
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

/// 在一行文本中挑出最长的连续 base64 片段（KRC 的歌词载荷）。
fn longest_base64_run(text: &str) -> Option<&str> {
    let mut best = (0usize, 0usize);
    let mut start: Option<usize> = None;
    for (i, byte) in text.bytes().enumerate() {
        if byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'=' {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(from) = start.take() {
            if i - from > best.1 - best.0 {
                best = (from, i);
            }
        }
    }
    if let Some(from) = start {
        if text.len() - from > best.1 - best.0 {
            best = (from, text.len());
        }
    }
    (best.1 >= best.0 + 4).then(|| &text[best.0..best.1])
}

/// 从文本中提取 `[offset:±ms]`（兼容大小写与空格）。
fn parse_offset(text: &str) -> i64 {
    let lower = text.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("[offset") {
        let start = search + rel;
        let tail = &text[start..];
        if let Some(close) = tail.find(']') {
            let tag = &tail[..close];
            if let Some((_, value)) = tag.split_once(':') {
                if let Ok(value) = value.trim().parse::<i64>() {
                    return value;
                }
            }
        }
        search = start + 7;
    }
    0
}

/// 解析酷狗 KRC：头部元数据 + `[mm:ss.xx]<base64 编码的 <t d="时长">字</t> 序列>`。
pub fn parse_krc(text: &str) -> Vec<Line> {
    parse_krc_detail(text).0
}

/// 同 [`parse_krc`]，额外返回是否存在逐词时间轴。
pub fn parse_krc_detail(text: &str) -> (Vec<Line>, bool) {
    let offset_ms = parse_offset(text);
    let mut out: Vec<(u64, String, Option<Vec<Word>>)> = Vec::new();
    let mut word_level = false;

    for raw in text.lines() {
        let line = raw.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else { continue };
        let Some(start_ms) = parse_time_tag(&line[1..close]) else {
            continue; // 元数据行（[ar:] / [ti:] / [offset:] …）
        };
        let Some(encoded) = longest_base64_run(&line[close + 1..]) else {
            continue;
        };
        let Some(decoded_bytes) = base64_decode(encoded) else {
            continue;
        };
        let decoded = crate::local_lyrics::decode_text(&decoded_bytes);
        let decoded_lower = decoded.to_ascii_lowercase();
        let mut words: Vec<Word> = Vec::new();
        let mut cursor = start_ms;
        let mut search = 0;
        while let Some((_, content_start, head)) = find_open_tag(&decoded, &decoded_lower, "t", search) {
            let duration = attr_u64(head, "d").unwrap_or(0);
            let start = match attr_u64(head, "t") {
                Some(raw) => syllable_start(raw, start_ms),
                None => cursor,
            };
            let content_end = find_open_tag(&decoded, &decoded_lower, "/t", content_start)
                .map(|(pos, _, _)| pos)
                .unwrap_or(decoded.len());
            let word_text = xml_unescape(&decoded[content_start..content_end])
                .trim()
                .to_string();
            if !word_text.is_empty() {
                words.push(Word {
                    start_ms: start,
                    end_ms: start.saturating_add(duration.max(1)),
                    text: word_text,
                });
            }
            cursor = start.saturating_add(duration);
            search = content_end.saturating_add(3); // 跳过 </t>
        }
        if words.is_empty() {
            let plain = strip_xml_tags(&decoded);
            if plain.is_empty() {
                continue;
            }
            out.push((start_ms, plain, None));
        } else {
            words.sort_by_key(|w| (w.start_ms, w.end_ms));
            word_level = true;
            let plain = words.iter().map(|w| w.text.as_str()).collect::<String>();
            out.push((start_ms, plain, Some(words)));
        }
    }

    for (ms, _, words) in out.iter_mut() {
        *ms = shift_ms(*ms, offset_ms);
        if let Some(words) = words {
            for word in words.iter_mut() {
                word.start_ms = shift_ms(word.start_ms, offset_ms);
                word.end_ms = shift_ms(word.end_ms, offset_ms);
            }
        }
    }
    out.sort_by_key(|(ms, _, _)| *ms);
    let mut lines: Vec<Line> = Vec::new();
    for (start_ms, text, words) in out {
        let end_ms = words
            .as_ref()
            .and_then(|ws| ws.last().map(|w| w.end_ms))
            .unwrap_or(0);
        lines.push(Line {
            start_ms,
            end_ms,
            words: words.unwrap_or_else(|| vec![Word {
                start_ms,
                end_ms: 0,
                text,
            }]),
            translation: None,
        });
    }
    fill_end_times(&mut lines);
    (lines, word_level)
}

/// 解析 KRC 并返回 `Lyrics`（含译文）。
pub fn build_krc(raw: &str, translation: &str) -> Lyrics {
    let (mut lines, word_level) = parse_krc_detail(raw);
    merge_translation(&mut lines, translation);
    Lyrics { lines, word_level }
}

/// 按文本内容识别本地歌词格式并解析（用于内嵌歌词等没有扩展名的场景）。
pub fn parse_local_text(text: &str, translation: &str) -> Lyrics {
    let lower = text.to_ascii_lowercase();
    if (lower.contains("<lyric") || lower.contains("<line")) && lower.contains("<syl") {
        return build_qrc(text, translation);
    }
    if text.lines().any(|raw| {
        let line = raw.trim();
        line.starts_with('[')
            && line.find(']').is_some_and(|close| {
                parse_time_tag(&line[1..close]).is_some()
                    && longest_base64_run(&line[close + 1..])
                        .is_some_and(|run| run.len() >= 16)
            })
    }) {
        return build_krc(text, translation);
    }
    if text.lines().any(|raw| {
        let line = raw.trim();
        if !line.starts_with('[') {
            return false;
        }
        let Some(close) = line.find(']') else {
            return false;
        };
        line[1..close]
            .split_once(',')
            .is_some_and(|(start, duration)| {
                start.trim().parse::<u64>().is_ok() && duration.trim().parse::<u64>().is_ok()
            })
    }) {
        return build("", translation, text);
    }
    build(text, translation, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_basic() {
        let lrc = "[00:01.50]第一行\n[00:03.20][00:05.00]重复标签\n[offset:500][00:10.00]偏移行";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].start_ms, 1500);
        assert_eq!(lines[0].words[0].text, "第一行");
        assert_eq!(lines[2].start_ms, 5000);
        // offset 500 → 10000 - 500
        assert_eq!(lines[3].start_ms, 9500);
        assert_eq!(lines[3].end_ms, 9500 + 10_000);
    }

    #[test]
    fn yrc_words() {
        let yrc = "[3700,3750](3700,240,0)夏(3940,180,0)末\n[8000,2000](8000,1000,0)你好";
        let lines = parse_yrc(yrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[0].text, "夏");
        assert_eq!(lines[0].words[1].start_ms, 3940);
        assert_eq!(lines[0].end_ms, 7450);
    }

    #[test]
    fn translation_merges() {
        let mut lines = parse_yrc("[1000,2000](1000,2000,0)hello\n[5000,2000](5000,2000,0)world");
        merge_translation(&mut lines, "[00:01.00]你好\n[00:05.005]世界");
        assert_eq!(lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(lines[1].translation.as_deref(), Some("世界"));
    }

    #[test]
    fn index_at_works() {
        let lyrics = build("[00:01.00]a\n[00:04.00]b", "", "");
        assert_eq!(lyrics.index_at(500), None);
        assert_eq!(lyrics.index_at(1500), Some(0));
        assert_eq!(lyrics.index_at(9000), Some(1));
        assert_eq!(lyrics.next_line(1500).map(|l| l.start_ms), Some(4000));
    }

    #[test]
    fn enhanced_lrc_builds_word_level_timeline() {
        let raw = "[00:01.00]<00:01.00>你<00:01.30>好<00:02.00>\n[00:03.00]普通行";
        let lyrics = build(raw, "", "");
        assert!(lyrics.word_level);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].start_ms, 1000);
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[0].text, "你");
        assert_eq!(lyrics.lines[0].words[0].start_ms, 1000);
        assert_eq!(lyrics.lines[0].words[0].end_ms, 1300);
        assert_eq!(lyrics.lines[0].words[1].text, "好");
        assert_eq!(lyrics.lines[0].words[1].end_ms, 2000);
        assert_eq!(lyrics.lines[0].end_ms, 2000);
        // 普通行仍保持单个整行词元。
        assert_eq!(lyrics.lines[1].words.len(), 1);
    }

    #[test]
    fn malformed_inline_tags_fall_back_to_line_level() {
        let raw = "[00:01.00]<00:01.00>你好<不是标签>呀";
        let lyrics = build(raw, "", "");
        assert!(!lyrics.word_level);
        assert_eq!(lyrics.lines[0].words[0].text, "你好<不是标签>呀");
    }

    #[test]
    fn duplicate_lrc_timestamp_becomes_translation() {
        let raw = "[00:01.00]hello\n[00:01.00]你好\n[00:03.00]world";
        let lyrics = build(raw, "", "");
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].words[0].text, "hello");
        assert_eq!(lyrics.lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(lyrics.lines[1].translation, None);
    }

    #[test]
    fn qrc_parses_syllables_and_xml_entities() {
        let raw = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                   <Lyric><Line t=\"1000\"><Syl t=\"1000\" d=\"500\">你</Syl>\
                   <Syl t=\"1500\" d=\"400\">好</Syl></Line>\
                   <Line t=\"3000\"><Syl t=\"0\" d=\"600\">A&amp;B</Syl></Line></Lyric>";
        let lyrics = build_qrc(raw, "");
        assert!(lyrics.word_level);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].start_ms, 1000);
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[0].text, "你");
        assert_eq!(lyrics.lines[0].words[1].start_ms, 1500);
        assert_eq!(lyrics.lines[0].words[1].end_ms, 1900);
        assert_eq!(lyrics.lines[0].end_ms, 1900);
        // 第二行 t 相对行首：3000 + 0
        assert_eq!(lyrics.lines[1].words[0].start_ms, 3000);
        assert_eq!(lyrics.lines[1].words[0].text, "A&B");
    }

    #[test]
    fn qrc_without_syllables_falls_back_to_line_level() {
        let lyrics = build_qrc("<Lyric><Line t=\"2000\">纯文本</Line></Lyric>", "");
        assert!(!lyrics.word_level);
        assert_eq!(lyrics.lines[0].words[0].text, "纯文本");
    }

    #[test]
    fn krc_decodes_base64_syllables() {
        let raw = "[ar:歌手]\n[ti:歌曲]\n[offset:0]\n\
                   [00:01.00]PHQgZD0iNTAwIj7lrZc8L3Q+PHQgZD0iMzAwIj7or408L3Q+\n";
        let lyrics = build_krc(raw, "");
        assert!(lyrics.word_level);
        assert_eq!(lyrics.lines.len(), 1);
        assert_eq!(lyrics.lines[0].start_ms, 1000);
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[0].text, "字");
        assert_eq!(lyrics.lines[0].words[0].end_ms, 1500);
        assert_eq!(lyrics.lines[0].words[1].start_ms, 1500);
        assert_eq!(lyrics.lines[0].words[1].text, "词");
    }

    #[test]
    fn parse_local_text_sniffs_formats() {
        let qrc = parse_local_text("<Lyric><Line t=\"500\"><Syl t=\"500\" d=\"300\">x</Syl></Line></Lyric>", "");
        assert!(qrc.word_level);
        let lrc = parse_local_text("[00:01.00]plain", "");
        assert_eq!(lrc.lines[0].words[0].text, "plain");
        let yrc = parse_local_text("[1000,2000](1000,2000,0)hi", "");
        assert_eq!(yrc.lines[0].words[0].text, "hi");
    }
}
