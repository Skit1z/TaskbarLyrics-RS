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
}
