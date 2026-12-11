//! Fixed lyric viewport, feathered scan masks, retained line transitions.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{self as gpui, px, point, size, Bounds, IntoElement, Styled};

pub use crate::fonts::FontWeight;
use crate::fonts;
use crate::lyrics::{Line, Word};
use crate::motion::{
    staged_fade_out, staged_incoming_opacity, CURRENT_REST_OPACITY, NEXT_REST_OPACITY,
};

// 基础字号由 config 驱动（设置页"高级尺寸调整"），这里只保留比例
// 原版运行时由 viewport 计算行高：14px 主行对应约 12.88px 副行（0.92×），
// 双行在 48px 任务栏中为两个 18px 行盒。这里保留相同比例，避免副行明显偏小。
const SUB_RATIO: f32 = 0.92;
const MAIN_H_RATIO: f32 = 18.0 / 14.0;
const SUB_H_RATIO: f32 = 18.0 / 14.0;

/// `--word-scan-feather-width: 0.12em`, clamped to a few physical pixels.
const FEATHER_EM: f32 = 0.12;
const FEATHER_MIN_PX: f32 = 1.0;
const FEATHER_MAX_PX: f32 = 8.0;
const FEATHER_STEPS: usize = 6;
/// Horizontal viewport fade for lines wider than the taskbar viewport.
const EDGE_FADE_PX: f32 = 10.0;
const EDGE_STEPS: usize = 5;

/// 当前配置下的主/副行字号与行高。
fn layout_metrics() -> (f32, f32, f32, f32) {
    crate::config::peek(|c| {
        // 原版单行模式把字号放大到 1.4×，双行保持基础字号。
        let base = c.font_size.clamp(6.0, 96.0);
        let main = base * if c.single_line { 1.4 } else { 1.0 };
        let sub = main * SUB_RATIO;
        (main, sub, main * MAIN_H_RATIO, sub * SUB_H_RATIO)
    })
}

#[derive(Clone)]
pub struct Frame {
    pub song: String,
    pub line: Line,
    pub next_start: Option<u64>,
    pub secondary: String,
    pub translated: bool,
    pub scan: bool,
    pub position_ms: u64,
}

impl Frame {
    pub fn placeholder(text: String) -> Self {
        Self {
            song: String::new(),
            line: Line {
                start_ms: 0,
                end_ms: 0,
                words: vec![Word { start_ms: 0, end_ms: 0, text }],
                translation: None,
            },
            next_start: None,
            secondary: String::new(),
            translated: false,
            scan: false,
            position_ms: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Colors {
    pub base: u32,
    pub sung: u32,
    pub secondary: u32,
}

impl Colors {
    /// App-wide weight selection for the two bundled faces. Does not change
    /// the struct layout, so ui.rs's three-field literal keeps compiling.
    pub fn set_font_weight(weight: FontWeight) { fonts::set_font_weight(weight) }

    #[expect(dead_code, reason = "公开集成入口（供设置页参照），当前无调用点")]
    pub fn font_weight() -> FontWeight { fonts::font_weight() }

    /// Chainable form for `Colors { .. }.with_font_weight(FontWeight::Regular)`.
    pub fn with_font_weight(self, weight: FontWeight) -> Self {
        Self::set_font_weight(weight);
        self
    }
}

#[derive(Default)]
pub struct Presentation {
    current: Option<Frame>,
    outgoing: Option<Frame>,
    started: Option<Instant>,
    line_shown_at: Option<Instant>,
    overflowing: Arc<AtomicBool>,
}

impl Presentation {
    pub fn update(&mut self, frame: Frame, now: Instant) {
        if let Some(old) = &self.current {
            let changed = old.song != frame.song || old.line.start_ms != frame.line.start_ms;
            if changed {
                // Only roll an adjacent playback line. Seeking, song changes and
                // initial loading must not animate unrelated text into the same slot.
                let adjacent = old.song == frame.song
                    && !frame.song.is_empty()
                    && old.next_start == Some(frame.line.start_ms)
                    && frame.position_ms.abs_diff(old.position_ms) < 1_000;
                self.outgoing = adjacent.then(|| old.clone());
                self.started = adjacent.then_some(now);
                self.line_shown_at = Some(now);
            }
        } else {
            self.line_shown_at = Some(now);
        }
        self.current = Some(frame);
        if !self.animating(now) {
            self.outgoing = None;
            self.started = None;
        }
    }

    pub fn is_scrolling(&self) -> bool {
        self.overflowing.load(Ordering::Relaxed)
    }

    fn duration(&self) -> Duration {
        Duration::from_millis(if self.outgoing.as_ref().is_some_and(|f| f.translated) {
            680
        } else {
            560
        })
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.started.is_some_and(|start| now.duration_since(start) < self.duration())
    }

    pub fn element(&self, colors: Colors, scale: f32, now: Instant) -> gpui::AnyElement {
        let current = self.current.clone();
        let outgoing = self.outgoing.clone();
        let started = self.started;
        let line_shown_at = self.line_shown_at.unwrap_or(now);
        let overflowing = Arc::clone(&self.overflowing);
        let duration = self.duration();
        // 布局尺寸随配置（基础字号）变化；副行空文本时 Row::paint 自行跳过
        let (main_size, sub_size, main_h, sub_h) = layout_metrics();
        // 双行模式统一两行栈锚点：无副行时副行槽位留空但主行基线不动，避免占位/无翻译行跳动。
        let double_line = !crate::config::peek(|c| c.single_line);

        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let Some(current) = current else {
                    overflowing.store(false, Ordering::Relaxed);
                    return;
                };
                // Same gpui API ui.rs uses. Reduced motion keeps the static
                // lyrics but drops the roll, promotion and scroll transitions.
                let reduce_motion = crate::motion::reduces_motion(cx);
                let stack_rows = |two: bool| {
                    if double_line || two { LineRows::TwoRows } else { LineRows::SingleRow }
                };
                let outgoing = if reduce_motion { None } else { outgoing };
                let elapsed_ms = now.saturating_duration_since(line_shown_at).as_millis() as u64;
                let t = if reduce_motion || started.is_none() {
                    1.0
                } else {
                    started.map(|start| {
                        now.saturating_duration_since(start).as_secs_f32()
                            / duration.as_secs_f32()
                    }).unwrap_or(1.0).clamp(0.0, 1.0)
                };
                let pair = outgoing.as_ref().is_some_and(|f| f.translated);
                // Positional roll keeps the original cubic bezier; opacity uses
                // the staged 74%/72% easeOutCubic ramps from app.js.
                let progress = if pair {
                    bezier_ease(t, 0.24, 0.80, 0.20, 1.0)
                } else {
                    bezier_ease(t, 0.22, 0.72, 0.24, 1.0)
                };
                // Normalize by the 0.98 rest opacity so a finished roll lands
                // on the same alpha as the settled (non-animated) row.
                let out_alpha = 1.0 - staged_fade_out(t);
                let in_alpha = staged_incoming_opacity(t) / CURRENT_REST_OPACITY;
                let secondary_alpha = (NEXT_REST_OPACITY / CURRENT_REST_OPACITY).min(1.0);
                let height = f32::from(bounds.size.height);
                let mut rows = Vec::with_capacity(4);
                if let Some(old) = outgoing {
                    if pair {
                        let old_two = secondary_visible(&old, out_alpha);
                        let new_two = secondary_visible(&current, in_alpha);
                        // 原版整行滚动一步为一行行高（双行也是 18px），不是两行之和。
                        let old_pitch = main_h;
                        let new_pitch = main_h;
                        let old_top = center_top(height, scale, main_h, sub_h, stack_rows(old_two));
                        let new_top = center_top(height, scale, main_h, sub_h, stack_rows(new_two));
                        rows.push(Row::primary(&old, old_top / scale - old_pitch * progress, main_size, main_h, out_alpha));
                        if old_two {
                            rows.push(Row::secondary(&old, old_top / scale + main_h - old_pitch * progress, sub_size, sub_h, out_alpha));
                        }
                        rows.push(Row::primary(&current, new_top / scale + new_pitch * (1.0 - progress), main_size, main_h, in_alpha));
                        if new_two {
                            rows.push(Row::secondary(&current, new_top / scale + main_h + new_pitch * (1.0 - progress), sub_size, sub_h, in_alpha * secondary_rest_opacity(&current, secondary_alpha)));
                        }
                    } else {
                        let old_two = secondary_visible(&old, out_alpha);
                        let old_top = center_top(height, scale, main_h, sub_h, stack_rows(old_two));
                        let new_two = secondary_visible(&current, secondary_alpha);
                        let new_top = center_top(height, scale, main_h, sub_h, stack_rows(new_two));
                        let pitch = main_h;
                        rows.push(Row::primary(&old, old_top / scale - pitch * progress, main_size, main_h, out_alpha));
                        // Start at the exact preview line box, including its shorter
                        // height. The final line may have no preview and a different center.
                        let preview_top = old_top / scale + main_h;
                        let incoming_top = preview_top + (new_top / scale - preview_top) * progress;
                        let incoming_height = sub_h + (main_h - sub_h) * progress;
                        rows.push(Row::primary(&current, incoming_top, sub_size + (main_size - sub_size) * progress, incoming_height, in_alpha)
                            .with_promotion(progress));
                        if new_two {
                            rows.push(Row::secondary(&current, new_top / scale + main_h, sub_size, sub_h, secondary_rest_opacity(&current, secondary_alpha) * progress));
                        }
                    }
                } else {
                    let two = secondary_visible(&current, 1.0);
                    let top = center_top(height, scale, main_h, sub_h, stack_rows(two));
                    rows.push(Row::primary(&current, top / scale, main_size, main_h, 1.0));
                    if two {
                        rows.push(Row::secondary(&current, top / scale + main_h, sub_size, sub_h, secondary_rest_opacity(&current, secondary_alpha)));
                    }
                }
                let mut any_overflow = false;
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    for row in rows {
                        if row.paint(bounds, colors, scale, if reduce_motion { RowMotion::Static } else { RowMotion::Animated }, elapsed_ms, window, cx) {
                            any_overflow = true;
                        }
                    }
                });
                overflowing.store(any_overflow, Ordering::Relaxed);
            },
        ).w_full().h_full().into_any_element()
    }
}

/// Rest alpha for a secondary row once its roll settles: a translation
/// belongs to the current line and rests at full alpha, while a next-line
/// preview rests at `secondary_alpha`. The animated branches must land on
/// this same value — resting the settled row at 1.0 instead made the
/// preview visibly thicken/darken the moment the roll above it settled.
fn secondary_rest_opacity(frame: &Frame, secondary_alpha: f32) -> f32 {
    if frame.translated { 1.0 } else { secondary_alpha }
}

/// Fading must not change the line stack's geometry at either endpoint.
fn secondary_visible(frame: &Frame, _opacity: f32) -> bool {
    !frame.secondary.trim().is_empty()
}

/// 歌词栈行数：单行只占主行高度，双行占主行与副行高度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineRows {
    SingleRow,
    TwoRows,
}

/// Vertical offset of the two-row (or single-row) stack inside the viewport.
/// The original `rows = single-line ? 1 : 2` metric: an empty/invisible
/// secondary line must not steal half the viewport height.
fn center_top(height: f32, scale: f32, main_h: f32, sub_h: f32, rows: LineRows) -> f32 {
    let two_rows = matches!(rows, LineRows::TwoRows);
    let stack = if two_rows { main_h + sub_h } else { main_h };
    let base = (height - stack * scale)
        * crate::config::peek(|c| c.appearance.y_anchor.clamp(0, 100) as f32 / 100.0);
    // 原版双行文字相对行盒中心上移约 1px（行内 padding-bottom），
    // 再叠加 0.5px 的行盒取整差，整体下移 1.5px 才能与行盒中心对齐。
    if two_rows { base + 1.5 * scale } else { base - 1.0 * scale }
}

/// Normalized distance across the feather band: 1 at the sung edge, 0 at the
/// unsung edge. The base layer uses the complement, so no pixel is mixed twice.
fn scan_alpha(t: f32) -> f32 { (1.0 - t.clamp(0.0, 1.0)).max(0.0) }

/// Viewport edge ramp: 0 at the outer edge, 1 once inside the fade width.
fn edge_alpha(distance_from_edge: f32, width: f32) -> f32 {
    if width <= 0.0 { 1.0 } else { (distance_from_edge / width).clamp(0.0, 1.0) }
}

fn feather_half_width(font_size: f32, device_scale: f32) -> f32 {
    let physical = (FEATHER_EM * font_size * device_scale)
        .clamp(FEATHER_MIN_PX, FEATHER_MAX_PX);
    physical / device_scale.max(0.001)
}

fn edge_width(device_scale: f32) -> f32 { EDGE_FADE_PX / device_scale.max(0.001) }

struct Band { x0: f32, x1: f32, edge: f32, scan: f32 }

/// 条带生成的开关组合：横向滚动时加边缘淡化，逐字扫描时加羽化扫描带。
#[derive(Clone, Copy, Debug)]
struct BandsInputs {
    scrolling: bool,
    scan: bool,
}

/// Disjoint horizontal stripes. Every pixel belongs to exactly one stripe, so
/// each text layer is painted at most once per pixel.
fn bands(left: f32, right: f32, split: f32, half: f32, edge_w: f32, inputs: BandsInputs) -> Vec<Band> {
    let BandsInputs { scrolling, scan } = inputs;
    let mut xs = vec![left];
    if scrolling && edge_w > 0.0 {
        for i in 1..EDGE_STEPS { xs.push(left + edge_w * i as f32 / EDGE_STEPS as f32); }
        xs.push(left + edge_w);
    }
    if scan && half > 0.0 {
        let begin = split.max(left);
        let end = split.min(right);
        let begin = (begin - half).max(left);
        let end = (end + half).min(right);
        xs.push(begin);
        for i in 1..(2 * FEATHER_STEPS) {
            xs.push(begin + (end - begin) * i as f32 / (2 * FEATHER_STEPS) as f32);
        }
        xs.push(end);
    }
    if scrolling && edge_w > 0.0 {
        xs.push(right - edge_w);
        for i in 1..EDGE_STEPS {
            xs.push(right - edge_w + edge_w * i as f32 / EDGE_STEPS as f32);
        }
    }
    xs.push(right);
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup_by(|a, b| (*a - *b).abs() < 0.001);
    xs.retain(|x| *x >= left - 0.001 && *x <= right + 0.001);
    xs.windows(2).filter_map(|pair| {
        let (x0, x1) = (pair[0].clamp(left, right), pair[1].clamp(left, right));
        if x1 - x0 < 0.001 { return None; }
        let mid = (x0 + x1) / 2.0;
        let edge = if !scrolling { 1.0 } else if mid < left + edge_w {
            edge_alpha(mid - left, edge_w)
        } else if mid > right - edge_w {
            edge_alpha(right - mid, edge_w)
        } else { 1.0 };
        let scan = if !scan { 0.0 } else if half <= 0.0 {
            if mid < split { 1.0 } else { 0.0 }
        } else {
            scan_alpha((mid - split + half) / (2.0 * half))
        };
        Some(Band { x0, x1, edge, scan })
    }).collect()
}

/// 行绘制的动效模式：完整动效允许横向滚动与边缘淡化，静态模式直接落位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowMotion {
    Animated,
    Static,
}

struct Row {
    text: String,
    words: Option<Vec<Word>>,
    position_ms: u64,
    line_start_ms: u64,
    line_duration_ms: Option<u64>,
    y: f32,
    font_size: f32,
    height: f32,
    opacity: f32,
    secondary: bool,
    promotion: f32,
}

impl Row {
    fn frame_duration_ms(frame: &Frame) -> Option<u64> {
        let end = frame
            .next_start
            .filter(|&n| n > frame.line.start_ms)
            .or_else(|| (frame.line.end_ms > frame.line.start_ms).then_some(frame.line.end_ms))?;
        Some(end.saturating_sub(frame.line.start_ms))
    }

    fn primary(frame: &Frame, y: f32, font_size: f32, height: f32, opacity: f32) -> Self {
        Self {
            text: frame.line.words.iter().map(|w| w.text.as_str()).collect(),
            words: frame.scan.then(|| frame.line.words.clone()),
            position_ms: frame.position_ms,
            line_start_ms: frame.line.start_ms,
            line_duration_ms: Self::frame_duration_ms(frame),
            y,
            font_size,
            height,
            opacity,
            secondary: false,
            promotion: 1.0,
        }
    }

    fn with_promotion(mut self, progress: f32) -> Self {
        self.promotion = progress;
        self
    }

    fn secondary(frame: &Frame, y: f32, font_size: f32, height: f32, opacity: f32) -> Self {
        Self {
            text: frame.secondary.clone(),
            words: None,
            position_ms: frame.position_ms,
            line_start_ms: frame.line.start_ms,
            line_duration_ms: Self::frame_duration_ms(frame),
            y,
            font_size,
            height,
            opacity,
            secondary: true,
            promotion: 1.0,
        }
    }

    #[expect(clippy::too_many_arguments, reason = "paint mirrors the gpui element painting signature")]
    fn paint(self, bounds: Bounds<gpui::Pixels>, colors: Colors, scale: f32, motion: RowMotion,
             elapsed_ms: u64, window: &mut gpui::Window, cx: &mut gpui::App) -> bool {
        let motion = matches!(motion, RowMotion::Animated);
        let row_alpha = (self.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        if self.text.is_empty() || row_alpha == 0 { return false; }
        // Keep settled small text on the physical pixel grid. During line
        // promotion retain finer size steps so the preview grows smoothly.
        let device_scale = window.scale_factor();
        let (main, sub, _, _) = layout_metrics();
        let settled = !motion
            || (self.font_size - main).abs() < 0.001
            || (self.font_size - sub).abs() < 0.001;
        let font_size = px(if settled {
            snap_pixel(self.font_size * scale, device_scale)
        } else {
            (self.font_size * scale * device_scale * 8.0).round() / (device_scale * 8.0)
        });
        let base_color = if self.secondary {
            colors.secondary
        } else if self.words.is_none() {
            colors.sung
        } else {
            colors.base
        };
        let base_color = mix_color(colors.secondary, base_color, self.promotion);
        let probe = shape(window, &self.text, font_size, base_color, row_alpha);
        let content_w = f32::from(probe.width());
        let viewport_w = f32::from(bounds.size.width);
        let overflow = (content_w - viewport_w).max(0.0);
        let scan_head = self.words.as_ref().map(|words| {
            // reduced（RowMotion::Static）时扫描头按 1/8 量化，不再连续扫掠。
            scan_head(words, self.position_ms, |index| f32::from(probe.x_for_index(index)), if motion { ScanStepping::Smooth } else { ScanStepping::Stepped })
        });
        let scroll = if motion && overflow > 1.0 {
            if let Some(head) = scan_head {
                scroll_offset(head, content_w, viewport_w)
            } else {
                let line_elapsed = if self.line_duration_ms.is_some() && self.position_ms >= self.line_start_ms {
                    self.position_ms.saturating_sub(self.line_start_ms)
                } else {
                    elapsed_ms
                };
                marquee_scroll_offset(line_elapsed, self.line_duration_ms, content_w, viewport_w)
            }
        } else {
            0.0
        };
        let (align_mode, text_shadow) = cached_paint_prefs();
        let free = (viewport_w - content_w).max(0.0);
        let align_offset = match align_mode { 1 => free / 2.0, 2 => free, _ => 0.0 };
        let origin = point(
            px(snap_pixel(f32::from(bounds.origin.x) + align_offset - scroll, device_scale)),
            px(snap_pixel(f32::from(bounds.origin.y) + self.y * scale, device_scale)),
        );
        let line_height = px(self.height * scale);
        // ShapedLine centers its baseline inside the line box. Snap that baseline,
        // rather than only its top edge, so small CJK text keeps stable strokes.
        let baseline = f32::from(origin.y + (line_height - probe.ascent - probe.descent) / 2.0 + probe.ascent);
        let origin = point(origin.x, origin.y + px(snap_pixel(baseline, device_scale) - baseline));
        if text_shadow {
            let shadow = shape(window, &self.text, font_size, 0, (f32::from(row_alpha) * 0.20) as u8);
            let _ = shadow.paint(point(origin.x, origin.y + px(1.0 / device_scale)), line_height, gpui::TextAlign::Left, None, window, cx);
        }
        let row_bounds = Bounds::new(point(bounds.origin.x, origin.y), size(bounds.size.width, line_height));
        let left = f32::from(row_bounds.left());
        let right = f32::from(row_bounds.right());
        let half = feather_half_width(f32::from(font_size), device_scale);
        let split = scan_head.map(|head| {
            f32::from(px(snap_pixel(f32::from(origin.x) + head, device_scale))).clamp(left, right)
        }).unwrap_or(left);
        let show_edge_fade = motion && overflow > 1.0;
        // Most frames have no scan or edge fade. Reuse the already-shaped probe.
        if scan_head.is_none() && !show_edge_fade {
            let _ = probe.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
            return false;
        }
        let stripes = bands(left, right, split, half, edge_width(device_scale),
            BandsInputs { scrolling: show_edge_fade, scan: scan_head.is_some() });
        // Paint each glyph once in a stripe. Two translucent copies (base + sung)
        // compound antialias coverage and darken/thicken the scan boundary.
        // Reuse thread-local map and seed the already-shaped `probe` to avoid
        // per-frame HashMap allocations and redundant base-color shaping.
        thread_local! {
            static SHAPE_SCRATCH: std::cell::RefCell<HashMap<(u32, u8), gpui::ShapedLine>> =
                std::cell::RefCell::new(HashMap::with_capacity(16));
        }
        let sung_color = mix_color(colors.secondary, colors.sung, self.promotion);
        SHAPE_SCRATCH.with(|cell| {
            let mut shapes = cell.borrow_mut();
            shapes.clear();
            shapes.insert((base_color, row_alpha), probe);
            for stripe in stripes {
                let alpha = (stripe.edge * f32::from(row_alpha)).round() as u8;
                if alpha == 0 { continue; }
                let color = mix_color(base_color, sung_color, stripe.scan);
                let bounds = Bounds::from_corners(
                    point(px(stripe.x0), row_bounds.top()), point(px(stripe.x1), row_bounds.bottom()));
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    let line = shapes.entry((color, alpha)).or_insert_with(|| shape(window, &self.text, font_size, color, alpha));
                    let _ = line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
                });
            }
            shapes.clear();
        });
        overflow > 1.0
    }
}

fn cached_paint_prefs() -> (u8, bool) {
    thread_local! {
        static PREFS: std::cell::Cell<Option<(u64, u8, bool)>> = const { std::cell::Cell::new(None) };
    }
    let rev = crate::config::revision();
    if let Some((old, align, shadow)) = PREFS.with(|c| c.get()) {
        if old == rev {
            return (align, shadow);
        }
    }
    let (align, shadow) = crate::config::peek(|c| {
        let align = match c.appearance.alignment.as_str() {
            "Center" => 1,
            "Right" => 2,
            _ => 0,
        };
        (align, c.appearance.text_shadow)
    });
    PREFS.with(|c| c.set(Some((rev, align, shadow))));
    (align, shadow)
}

fn mix_color(base: u32, sung: u32, amount: f32) -> u32 {
    let t = amount.clamp(0.0, 1.0);
    [16, 8, 0].into_iter().fold(0, |color, shift| {
        let a = ((base >> shift) & 255) as f32;
        let b = ((sung >> shift) & 255) as f32;
        color | (((a + (b - a) * t).round() as u32) << shift)
    })
}

fn shape(window: &mut gpui::Window, text: &str, font_size: gpui::Pixels,
         color: u32, alpha: u8) -> gpui::ShapedLine {
    // 字体家族取自全局选择（不可用的系统字体已在 fonts::set_family 回退内置）。
    let mut font = gpui::font(fonts::family());
    font.weight = fonts::font_weight().gpui_weight();
    window.text_system().shape_line(
        text.to_owned().into(), font_size,
        &[gpui::TextRun {
            len: text.len(),
            font,
            color: gpui::rgba((color << 8) | u32::from(alpha)).into(),
            ..Default::default()
        }],
        None,
    )
}

fn snap_pixel(value: f32, scale: f32) -> f32 { (value * scale).round() / scale }

/// 扫描头步进方式：平滑跟随，或 reduced 时的量化步进。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanStepping {
    Smooth,
    Stepped,
}

/// Map time to a fractional glyph position, including multi-character YRC words.
fn scan_head(words: &[Word], position_ms: u64, x_for_index: impl Fn(usize) -> f32, stepping: ScanStepping) -> f32 {
    let mut byte_index = 0;
    for word in words {
        let start = x_for_index(byte_index);
        byte_index += word.text.len();
        if position_ms < word.start_ms { return start; }
        if position_ms < word.end_ms {
            let end = x_for_index(byte_index);
            let progress = position_ms.saturating_sub(word.start_ms) as f32 / (word.end_ms - word.start_ms) as f32;
            // reduced：progress 向下取整到 1/8 步长后映射。
            let progress = if matches!(stepping, ScanStepping::Stepped) { (progress * 8.0).floor() / 8.0 } else { progress };
            return start + (end - start) * progress;
        }
    }
    x_for_index(byte_index)
}

fn scroll_offset(head: f32, content: f32, viewport: f32) -> f32 {
    (head - viewport * 0.65).clamp(0.0, (content - viewport).max(0.0))
}

/// smoothstep 重映射：起止速度趋零，消除回绕/起停的速度阶跃（lead 停顿保留）。
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 非逐字模式（普通 LRC、关闭逐字扫描、翻译/副行或超长歌名）的平滑横向滚动偏移。
/// 有明确行时长时按行进度起停（头尾各留约 15% 停顿，中段滚完）；
/// 无行时长时按 45px/s 往返停顿滚动；位置进度经 smoothstep 重映射。
fn marquee_scroll_offset(
    elapsed_ms: u64,
    line_duration_ms: Option<u64>,
    content: f32,
    viewport: f32,
) -> f32 {
    let overflow = (content - viewport).max(0.0);
    if overflow <= 1.0 {
        return 0.0;
    }
    if let Some(dur) = line_duration_ms.filter(|&d| d >= 800) {
        let dur_f = dur as f32;
        let lead_in = (dur_f * 0.15).clamp(250.0, 900.0);
        let lead_out = (dur_f * 0.15).clamp(250.0, 900.0);
        let travel_ms = (dur_f - lead_in - lead_out).max(300.0);
        let t = ((elapsed_ms as f32 - lead_in) / travel_ms).clamp(0.0, 1.0);
        return overflow * smoothstep(t);
    }
    // 无时长：起点停 1000ms → 45px/s 滚到末尾 → 末尾停 1200ms → 回到起点循环
    const PAUSE_START_MS: f32 = 1000.0;
    const PAUSE_END_MS: f32 = 1200.0;
    const SPEED_PX_PER_SEC: f32 = 45.0;
    let travel_ms = (overflow / SPEED_PX_PER_SEC * 1000.0).max(1200.0);
    let cycle = PAUSE_START_MS + travel_ms + PAUSE_END_MS;
    let phase = (elapsed_ms as f32) % cycle;
    if phase <= PAUSE_START_MS {
        0.0
    } else if phase >= PAUSE_START_MS + travel_ms {
        overflow
    } else {
        overflow * smoothstep((phase - PAUSE_START_MS) / travel_ms)
    }
}

fn bezier_ease(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let sample = |s: f32, a: f32, b: f32| 3.0 * (1.0 - s).powi(2) * s * a + 3.0 * (1.0 - s) * s * s * b + s.powi(3);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if sample(mid, x1, x2) < t { lo = mid; } else { hi = mid; }
    }
    if t <= 0.0 { 0.0 } else if t >= 1.0 { 1.0 } else { sample((lo + hi) / 2.0, y1, y2) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{staged_fade_in, staged_fade_out};

    #[test]
    fn scan_color_interpolates_without_compounding_glyph_alpha() {
        assert_eq!(mix_color(0x808080, 0xFFFFFF, 0.0), 0x808080);
        assert_eq!(mix_color(0x808080, 0xFFFFFF, 1.0), 0xFFFFFF);
        assert_eq!(mix_color(0x000000, 0xFFFFFF, 0.5), 0x808080);
    }

    #[test]
    fn multi_character_words_scan_fractionally_and_hold_during_gaps() {
        let words = vec![
            Word { start_ms: 1000, end_ms: 2000, text: "你好".into() },
            Word { start_ms: 2500, end_ms: 3000, text: "世界".into() },
        ];
        let x = |byte| byte as f32 * 5.0;
        assert_eq!(scan_head(&words, 500, x, ScanStepping::Smooth), 0.0);
        assert_eq!(scan_head(&words, 1250, x, ScanStepping::Smooth), 7.5);
        assert_eq!(scan_head(&words, 1500, x, ScanStepping::Smooth), 15.0);
        assert_eq!(scan_head(&words, 2250, x, ScanStepping::Smooth), 30.0);
        assert_eq!(scan_head(&words, 2750, x, ScanStepping::Smooth), 45.0);
        assert_eq!(scan_head(&words, 3500, x, ScanStepping::Smooth), 60.0);
    }

    #[test]
    fn stepped_scan_head_quantizes_progress_to_eighths() {
        let words = vec![Word { start_ms: 1000, end_ms: 2000, text: "你好".into() }];
        let x = |byte| byte as f32 * 5.0;
        // progress 0.25 -> 0.25（恰为 2/8），0.26 -> 0.25，0.99 -> 0.875。
        assert_eq!(scan_head(&words, 1250, x, ScanStepping::Stepped), 7.5);
        assert_eq!(scan_head(&words, 1260, x, ScanStepping::Stepped), 7.5);
        assert_eq!(scan_head(&words, 1990, x, ScanStepping::Stepped), 26.25);
    }

    #[test]
    fn long_lines_follow_scan_head_without_overscrolling() {
        assert_eq!(scroll_offset(60.0, 500.0, 100.0), 0.0);
        assert_eq!(scroll_offset(65.5, 500.0, 100.0), 0.5);
        assert_eq!(scroll_offset(500.0, 500.0, 100.0), 400.0);
        assert_eq!(scroll_offset(80.0, 80.0, 100.0), 0.0);
    }

    #[test]
    fn non_word_overflowing_lines_scroll_smoothly_across_duration_and_loop_without_duration() {
        // 不溢出时不滚动
        assert_eq!(marquee_scroll_offset(1500, Some(4000), 100.0, 200.0), 0.0);
        // 4000ms 行：前 600ms 停在起点，中段 2800ms 平滑滚完 140px，末尾停在 140px
        assert_eq!(marquee_scroll_offset(0, Some(4000), 340.0, 200.0), 0.0);
        assert_eq!(marquee_scroll_offset(500, Some(4000), 340.0, 200.0), 0.0);
        let mid = marquee_scroll_offset(2000, Some(4000), 340.0, 200.0);
        assert!((mid - 70.0).abs() < 1.0, "expected ~70px at midpoint, got {mid}");
        assert_eq!(marquee_scroll_offset(3600, Some(4000), 340.0, 200.0), 140.0);
        // 无时长时：起点停顿 -> 滚动 -> 终点停顿
        assert_eq!(marquee_scroll_offset(500, None, 340.0, 200.0), 0.0);
        let looping = marquee_scroll_offset(2500, None, 340.0, 200.0);
        assert!(looping > 0.0 && looping < 140.0, "expected mid-scroll, got {looping}");
    }

    #[test]
    fn secondary_fade_preserves_layout_until_the_row_is_removed() {
        let (height, scale, main_h, sub_h) = (40.0, 1.0, 16.0, 14.0);
        let single = center_top(height, scale, main_h, sub_h, LineRows::SingleRow);
        let two = center_top(height, scale, main_h, sub_h, LineRows::TwoRows);
        // 单行上移 1px，双行下移 1.5px 对齐原版行盒基线。
        assert_eq!(single, 11.0);
        assert_eq!(two, 6.5);
        let mut frame = Frame::placeholder("测试".into());
        assert!(!secondary_visible(&frame, 1.0));
        frame.secondary = "翻译".into();
        assert!(secondary_visible(&frame, 1.0));
        assert!(secondary_visible(&frame, 0.0));
        frame.secondary = "   ".into();
        assert!(!secondary_visible(&frame, 1.0));
        // Non-unit scale keeps the same logical centering rule.
        assert_eq!(center_top(80.0, 2.0, main_h, sub_h, LineRows::SingleRow), 22.0);
    }

    #[test]
    fn secondary_rest_opacity_matches_the_settled_preview_alpha() {
        // Next-line preview rests dim at secondary_alpha; a translation
        // belongs to the current line and rests at full alpha. The settled
        // row must use the same value the roll lands on, or it pops thicker.
        let mut preview = Frame::placeholder("下一行".into());
        assert_eq!(secondary_rest_opacity(&preview, 0.735), 0.735);
        preview.translated = true;
        assert_eq!(secondary_rest_opacity(&preview, 0.735), 1.0);
    }

    #[test]
    fn feather_alpha_is_complementary_and_monotonic() {
        assert_eq!(scan_alpha(0.0), 1.0);
        assert_eq!(scan_alpha(1.0), 0.0);
        assert_eq!(scan_alpha(-1.0), 1.0);
        assert_eq!(scan_alpha(2.0), 0.0);
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            let sung = scan_alpha(t);
            let base = 1.0 - sung;
            assert!((base + sung - 1.0).abs() < 1e-6);
            assert!(base <= 1.0 && sung <= 1.0);
        }
        assert!(scan_alpha(0.2) > scan_alpha(0.8));
        // A ~15px font gets a 1.8 physical-pixel band, not a whole glyph.
        let half = feather_half_width(15.0, 2.0);
        assert!((half - 1.8).abs() < 1e-6);
        assert!(feather_half_width(1.0, 2.0) >= 0.5);
        assert!(feather_half_width(200.0, 2.0) <= 4.0);
    }

    #[test]
    fn edge_alpha_fades_only_the_viewport_borders() {
        assert_eq!(edge_alpha(0.0, 10.0), 0.0);
        assert_eq!(edge_alpha(10.0, 10.0), 1.0);
        assert_eq!(edge_alpha(5.0, 10.0), 0.5);
        assert_eq!(edge_alpha(30.0, 10.0), 1.0);
        assert_eq!(edge_alpha(0.0, 0.0), 1.0);
    }

    #[test]
    fn stripes_are_disjoint_and_cover_the_whole_row() {
        let stripes = bands(0.0, 100.0, 50.0, 2.0, 10.0, BandsInputs { scrolling: true, scan: true });
        assert!(!stripes.is_empty());
        let mut cursor = 0.0;
        for stripe in &stripes {
            assert!((stripe.x0 - cursor).abs() < 1e-3, "gap/overlap at {cursor}");
            assert!(stripe.x1 > stripe.x0);
            assert!(stripe.edge >= 0.0 && stripe.edge <= 1.0);
            assert!(stripe.scan >= 0.0 && stripe.scan <= 1.0);
            cursor = stripe.x1;
        }
        assert!((cursor - 100.0).abs() < 1e-3);
        assert!(stripes.first().unwrap().edge < 0.2);
        assert!(stripes.last().unwrap().edge < 0.2);
        assert_eq!(stripes.first().unwrap().scan, 1.0);
        assert_eq!(stripes.last().unwrap().scan, 0.0);
        // Without a scan head every stripe paints the base layer only.
        let plain = bands(0.0, 100.0, 0.0, 0.0, 0.0, BandsInputs { scrolling: false, scan: false });
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].edge, 1.0);
        assert_eq!(plain[0].scan, 0.0);
    }

    #[test]
    fn roll_opacity_uses_the_staged_eases_instead_of_linear() {
        // The staged ramps are owned by motion.rs and consumed by the roll.
        let out = crate::motion::staged_outgoing_opacity(0.4);
        let inside = crate::motion::staged_incoming_opacity(0.4);
        assert!(out < 1.0 - 0.4);
        assert!(inside > 0.4);
        assert!(staged_fade_out(0.74) >= staged_fade_out(0.7));
        assert!(staged_fade_in(0.72) >= staged_fade_in(0.7));
        let out_factor = out / CURRENT_REST_OPACITY;
        let in_factor = inside / CURRENT_REST_OPACITY;
        assert!(out_factor > 0.0 && out_factor < 1.0);
        assert!(in_factor > 0.0 && in_factor < 1.0);
    }

    fn frame(start: u64, next: Option<u64>, pos: u64) -> Frame {
        let mut frame = Frame::placeholder("测试".into());
        frame.song = "same-song".into();
        frame.line.start_ms = start;
        frame.next_start = next;
        frame.position_ms = pos;
        frame
    }

    #[test]
    fn adjacent_line_roll_retains_outgoing_and_completes_without_restart() {
        let now = Instant::now();
        let mut view = Presentation::default();
        view.update(frame(1000, Some(2000), 1980), now);
        assert!(!view.animating(now));
        view.update(frame(2000, Some(3000), 2000), now);
        assert_eq!(view.outgoing.as_ref().unwrap().line.start_ms, 1000);
        view.update(frame(2000, Some(3000), 2300), now + Duration::from_millis(300));
        assert_eq!(view.started, Some(now));
        view.update(frame(2000, Some(3000), 2600), now + Duration::from_millis(600));
        assert!(view.outgoing.is_none());
    }

    #[test]
    fn seek_and_song_switch_do_not_roll_unrelated_lines() {
        let now = Instant::now();
        let mut view = Presentation::default();
        view.update(frame(1000, Some(2000), 1000), now);
        view.update(frame(2000, Some(3000), 2900), now);
        assert!(!view.animating(now));
        let mut next = frame(3000, None, 3000);
        next.song = "another-song".into();
        view.update(next, now);
        assert!(!view.animating(now));
    }
}
