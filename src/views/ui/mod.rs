//! 歌词覆盖层：方形封面（点击开关控制面板）+ 双行逐词卡拉OK歌词。
//! 控制面板 1:1 对齐原版：封面/歌名/歌手/来源行 + 进度条（可点击跳转）+ 圆形播放按钮。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::motion::{Easing, Motion, TargetTiming};
use crate::floating_displays::{self, Display};
use gpui::StatefulInteractiveElement;
use gpui::prelude::FluentBuilder;

use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, point, size, AppContext, Bounds, Context, IntoElement, InteractiveElement,
    MouseButton, ParentElement, Render, Styled, Window, WindowHandle, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, TitlebarOptions,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use crate::lyrics::{Lyrics, Word};
use crate::lyric_view::{Colors, FontWeight, Frame, Presentation};
use crate::{config, netease, overlay, smtc, tray};

use crate::playback_state::*;

// 面板按钮 → 轮询循环下发命令（0=无，1=播放/暂停，2=下一首，3=上一首）
static MEDIA_CMD: AtomicU8 = AtomicU8::new(0);

mod floating;
mod lyrics_render;
mod panel;

use floating::{FloatingControlsWindow, FloatingResizeWindow};
use panel::fmt_time;
pub use panel::ControlPanel;

struct Palette {
    unsung: u32,
    sung: u32,
}

const ALPHA_DIM: u32 = 0xCC;

const POLL_MS: u64 = 300;
const COVER_RETRY_DELAY: Duration = Duration::from_secs(30);
const REPOSITION_EVERY_TICKS: u32 = 8;
/// 嵌入重试退避：首次 5s，之后逐次翻倍至 60s 封顶（SetParent 瞬时失败不永久降级）。
const EMBED_RETRY_FIRST_DELAY: Duration = Duration::from_secs(5);
const EMBED_RETRY_MAX_DELAY: Duration = Duration::from_secs(60);

/// 嵌入重试退避步长：`continued` 携带上一步长则翻倍封顶，否则重置为首档。
fn next_embed_retry_delay(continued: Option<Duration>) -> Duration {
    continued
        .map(|delay| delay.saturating_mul(2).min(EMBED_RETRY_MAX_DELAY))
        .unwrap_or(EMBED_RETRY_FIRST_DELAY)
}

fn retain_during_media_gap(gap: &mut Option<Instant>, now: Instant) -> bool {
    now.saturating_duration_since(*gap.get_or_insert(now)) < Duration::from_secs(5)
}

/// 解析设置页的 ARGB/RGB 十六进制颜色；返回 0xRRGGBB 供 Colors 使用。
fn parse_hex_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    let rgb = if s.len() == 8 { &s[2..] } else if s.len() == 6 { s } else { return None };
    u32::from_str_radix(rgb, 16).ok()
}

fn palette(theme: crate::config::SystemTheme) -> Palette {
    let light = matches!(theme, crate::config::SystemTheme::Light);
    // 深色任务栏用白色已唱 + 浅灰未唱；浅色任务栏用深色已唱 + 中灰未唱。
    // WCAG 复核（@0.98 实绘）：浅 #595959 在 #FFFFFF/#F5F5F5/#F1F1F1 上为 6.65/6.12/5.92；
    // 深 #ABABAB 在 #1C1C1C/#202124/#3B3B3B 上为 7.18/6.79/4.75，均 ≥4.5。
    Palette {
        unsung: if light { 0x595959 } else { 0xABABAB },
        sung: if light { 0x1A1A1A } else { 0xFFFFFF },
    }
}

pub(crate) fn system_uses_light_theme() -> bool {
    use windows::core::{PCWSTR, HSTRING};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = HSTRING::from("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = 4u32;
    // SAFETY: RegGetValueW is given two NUL-terminated HSTRING buffers plus a `&mut u32` whose byte count matches the declared size, so the write stays in bounds.
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as _),
            Some(&mut size),
        )
    };
    ok.is_ok() && value == 1
}

fn source_display_name(source: &str) -> String {
    crate::smtc::friendly_player_name(source)
}

struct FetchRequest {
    key: String,
    title: String,
    artist: String,
    song_id: Option<u64>,
    source: String,
}

#[expect(clippy::enum_variant_names, reason = "the variants read as the action they carry; the shared suffix is what makes match arms self-describing")]
enum TickAction {
    FetchLyrics(FetchRequest),
    FetchCover(IRandomAccessStreamReference, String),
    /// SMTC 无封面时回退到本地旁置封面文件。
    FetchLocalCover(std::path::PathBuf, String),
}

/// 歌词覆盖层 → 控制面板的共享快照（避免面板渲染时同步读实体触发借用冲突）。
#[derive(Clone, Default)]
pub struct PanelShared {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub cover: Option<Arc<gpui::RenderImage>>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub source_name: String,
    pub light_ui: bool,
    pub hovered: bool,
    pub dismiss_requested: bool,
}

pub struct LyricOverlay {
    track: Option<smtc::TrackSnapshot>,
    lyrics: Option<Arc<Lyrics>>,
    cover: Option<Arc<gpui::RenderImage>>,
    previous_cover: Option<Arc<gpui::RenderImage>>,
    retired_covers: Vec<Arc<gpui::RenderImage>>,
    cover_changed: Option<Instant>,
    searching_since: Option<Instant>,
    scene_kind: u8,
    scene_fade: Motion,
    lyrics_key: String,
    lyric_source: String,
    cover_key: String,
    remote_cover_retry_at: Option<Instant>,
    cover_spec: Option<CoverSpec>,
    fetching: bool,
    fetching_since: Option<Instant>,
    pure_music: bool,
    pending_cover: Option<(IRandomAccessStreamReference, String)>,
    /// SMTC 无封面时的本地旁置封面回退队列。
    pending_local_cover: Option<(std::path::PathBuf, String)>,
    panel: Option<WindowHandle<ControlPanel>>,
    panel_last_used: Instant,
    /// 最近一次打开控制面板的时间，用于防止打开瞬间的同一次点击触发外部关闭。
    panel_opened_at: Option<Instant>,
    /// SMTC 瞬断宽限起点（切歌间隙不清内容）
    gap_since: Option<std::time::Instant>,
    panel_state: Arc<Mutex<PanelShared>>,
    tick: u32,
    overlay_pinned: bool,
    placement: Option<Placement>,
    placement_revision: u64,
    placement_target_gen: u64,
    taskbar_fallback_target: Option<u64>,
    /// 贴边兜底期间的下一次真实嵌入重试时刻与当前退避步长。
    taskbar_fallback_retry_at: Option<Instant>,
    taskbar_fallback_retry_delay: Duration,
    placement_scale: f32,
    frame_generation: u64,
    config_revision: u64,
    /// 任务栏/显示器变化代数；变化时强制重新定位。
    taskbar_gen: u64,
    cover_hovered: bool,
    lyrics_hovered: bool,
    hover_leave_since: Option<Instant>,
    floating_expanded: bool,
    floating_can_seek: bool,
    floating_seek: Option<FloatingSeek>,
    floating_seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    cover_pressed: bool,
    cover_mask: Motion,
    cover_icon: Motion,
    panel_open: bool,
    device_scale: f32,
    floating_material: Option<crate::material::Material>,
    floating_secondary_title: Option<String>,
    floating_home: Option<Display>,
    floating_displays: Arc<Vec<Display>>,
    floating_children: std::collections::BTreeMap<String, WindowHandle<LyricOverlay>>,
    floating_topology_revision: Option<u64>,
    floating_window: Option<WindowHandle<FloatingControlsWindow<Self>>>,
    floating_window_bounds: Option<(i32, i32, i32, i32)>,
    floating_grip: Option<WindowHandle<FloatingResizeWindow<Self>>>,
    floating_grip_bounds: Option<(i32, i32, i32, i32)>,
    floating_material_ready: bool,
    floating_material_unavailable: bool,
    overlay_shown: bool,
    light_ui: bool,
    background_foreground: crate::adaptive_foreground::AdaptiveForeground,
    background_mode: bool,
    background_sample: Option<Instant>,
    background_sampling: bool,
    background_generation: u64,
    presentation: Presentation,
    /// 浮窗拖动中的抓取状态（物理像素）；None = 未拖动
    drag: Option<DragState>,
    resize: Option<FloatingResize>,
    lyrics_window: Option<WindowHandle<Self>>,
    floating_gesture_running: bool,
    floating_gesture_cursor: Option<(f32, f32)>,
    floating_hover: bool,
    floating_lock_override: Option<bool>,
    last_global_floating_lock: bool,
    floating_hover_changed: Instant,
    floating_panel_above: bool,
    floating_panel_height: i32,
    floating_panel_fade: Motion,
    /// 当前生效的时间偏移：优先按曲偏移存储，否则全局 TRACK_OFFSET_MS。
    track_offset_ms: i64,
    /// 已交接给重建后的新窗口，旧窗口后台任务应立即退出。
    replaced: bool,
    /// 心跳当前处于 200ms 退避：窗口隐藏且面板关闭时，每拍都做一次可见性探测。
    heartbeat_backoff: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct CoverSpec { edge: u32, radius: f32 }

/// 浮窗拖动：按下时记 grab 点与窗口原点，移动时按差值搬窗口，松开落盘。
#[derive(Clone, Copy)]
struct DragState {
    grab_x: f32,
    grab_y: f32,
    win_x: i32,
    win_y: i32,
}

struct FloatingSeek {
    track: String,
    left: f32,
    width: f32,
    duration: u64,
    position: u64,
}

#[derive(Clone, Copy)]
struct FloatingResize {
    start_x: f32,
    start_y: f32,
    width: i32,
    visible_width: i32,
    scale: u32,
    dpi: f32,
    anchor_x: i32,
    anchor_bottom: i32,
    display_bounds: windows::Win32::Foundation::RECT,
    panel_above: bool,
}

impl FloatingResize {
    fn dimensions_at(self, x: f32, y: f32) -> (i32, u32) {
        let dx = ((x - self.start_x) / self.dpi).round() as i32;
        let dy = ((y - self.start_y) / self.dpi).round() as i32;
        let capacity = (self.display_bounds.right - self.anchor_x).max(1);
        let max_width = ((capacity as f32 / self.dpi).floor() as i32).clamp(1, 2000);
        let width = if dx == 0 { self.width }
            else { (self.visible_width + dx).clamp(100.min(max_width), max_width) };
        let scale = (self.scale as i32 - dy).clamp(25, 300);
        (width, scale as u32)
    }

}

fn bottom_anchored_resize(
    resize: FloatingResize,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let area = resize.display_bounds;
    let width = width.min((area.right - resize.anchor_x).max(1));
    let height = height.min((area.bottom - area.top).max(1));
    let (x, y) = overlay::clamp_rect_origin(resize.anchor_x, resize.anchor_bottom - height, width, height, area);
    (x, y, width, height)
}

fn floating_panel_layout(lyrics_y: i32, lyrics_height: i32, ideal: i32, work: windows::Win32::Foundation::RECT) -> (bool, i32) {
    let below = (work.bottom - lyrics_y - lyrics_height).max(0);
    let above = (lyrics_y - work.top).max(0);
    let opens_above = below < ideal && above > below;
    (opens_above, ideal.min(if opens_above { above } else { below }))
}

fn floating_panel_height(width_dip: i32) -> i32 {
    if width_dip < 220 { 128 } else { 96 }
}

/// 浮窗贴边时留出的空隙，与歌词内容到面板底边的视觉间距一致。
const FLOATING_SCREEN_MARGIN: f32 = 8.0;

/// 把浮窗可放置区域向内收一圈，避免窗口左侧/底部直接贴死显示器或任务栏。
fn floating_area(area: windows::Win32::Foundation::RECT, width: i32, height: i32, scale: f32) -> windows::Win32::Foundation::RECT {
    let margin = (FLOATING_SCREEN_MARGIN * scale).round() as i32;
    let inset = windows::Win32::Foundation::RECT {
        left: area.left + margin,
        top: area.top + margin,
        right: area.right - margin,
        bottom: area.bottom - margin,
    };
    if inset.right - inset.left >= width && inset.bottom - inset.top >= height {
        inset
    } else {
        area
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    floating: bool,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Placement {
    fn from_config(config: &config::Config, rect: windows::Win32::Foundation::RECT) -> Self {
        let floating = config.floating_mode;
        let (x, y) = if floating {
            config.floating_pos.unwrap_or((rect.left + 60, rect.top.saturating_sub(64)))
        } else { (rect.left, rect.top) };
        let bar_w = (rect.right - rect.left).max(1);
        // 浮窗高度按内容（行数/字号/封面）计算，对齐 LyricsLayoutMetrics.DesiredWindowHeight。
        let line_count = if config.single_line { 1 } else { 2 };
        let cover = if config.show_cover { config.cover_size } else { 0.0 };
        let content_h = overlay::desired_overlay_height(
            line_count, config.font_size, config.layout_scale_percent(), cover,
        );
        let (width, height) = if floating {
            (config.floating_width.clamp(100, 2000), content_h)
        } else {
            (config.overlay_width.min(bar_w).max(1), rect.bottom - rect.top)
        };
        Self { floating, x, y, width, height }
    }
}

impl LyricOverlay {
    /// Exercise the real prewarmed GPUI/native panel without changing settings.
    /// Isolated animation preview: no media commands, tray or window positioning.
    pub fn preview() -> Self {
        let mut view = Self::new();
        TASKBAR_HIDDEN.store(false, Ordering::SeqCst);
        view.overlay_shown = true;
        let mut raw = String::new();
        for i in 0..60 {
            let start = i * 2400;
            raw.push_str(&format!("[{start},2400]({start},800,0)连续({},800,0)扫描({},800,0)与平滑换行\n", start + 800, start + 1600));
        }
        let mut lyrics = crate::lyrics::build("", "", &raw);
        for line in lyrics.lines.iter_mut().skip(3).take(3) {
            line.translation = Some("Translation pair rolls together".into());
        }
        view.lyrics = Some(Arc::new(lyrics));
        view.track = Some(smtc::TrackSnapshot {
            title: "动画预览".into(), artist: String::new(), song_id: None,
            playing: true, position_ms: 0, duration_ms: None, source: String::new(),
            thumb: None, observed_at: std::time::Instant::now(),
        });
        view
    }

    pub fn floating_preview(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::preview();
        view.lyrics_window = window.window_handle().downcast();
        let fixture = std::env::var_os("TL_PREVIEW_FLOATING_EXPANDED").is_some();
        if fixture {
            view.track = None;
            view.lyrics = None;
            view.light_ui = false;
            view.floating_expanded = true;
            view.floating_panel_fade = Motion::new(1.0);
        }
        cx.spawn_in(window, async move |entity, cx| loop {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            if entity.update_in(cx, |view, window, cx| {
                view.device_scale = window.scale_factor();
                view.tick = view.tick.wrapping_add(1);
                view.refresh_floating_displays(cx);
                view.sync_floating_lock();
                if !fixture {
                    view.sync_floating_hover(cx);
                    view.sync_floating_seek();
                }
                let previous = view.placement;
                let _ = view.position_overlay_native();
                if previous != view.placement { window.bounds_changed(cx); }
                view.sync_background_foreground(cx);
                view.sync_floating_composition(cx);
                view.tick_floating_children(cx);
                #[cfg(debug_assertions)]
                if fixture && view.tick == 20 && std::env::var_os("TL_PREVIEW_FLOATING_GESTURE").is_some() {
                    view.verify_floating_gesture_preview(window, cx);
                }
                cx.notify();
            }).is_err() { break; }
        }).detach();
        view
    }

    #[cfg(debug_assertions)]
    fn verify_floating_gesture_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let titles = [self.lyrics_title().to_owned(), self.floating_title(), self.floating_grip_title()];
        // 预览窗口可能尚未就绪：探针只在三个浮窗都存在时校验，缺失时记录并跳过而不是 panic。
        let rect = |title: &str| match overlay::window_rect(title) {
            Some(rect) => Some(rect),
            None => { crate::log_warn!("floating preview: window {title} missing, skipping verification"); None }
        };
        let Some(before) = titles.each_ref().map(|title| rect(title)).into_iter().collect::<Option<Vec<_>>>() else { return; };
        self.drag = Some(DragState {
            grab_x: 0.0,
            grab_y: 0.0,
            win_x: before[0].0,
            win_y: before[0].1,
        });
        assert!(self.tick_floating_gesture_at(window, cx, 48.0, -24.0, floating::PointerHeld::Held));
        let Some(moved) = titles.each_ref().map(|title| rect(title)).into_iter().collect::<Option<Vec<_>>>() else { return; };
        for ((x, y, w, h), actual) in before.into_iter().zip(moved.iter().copied()) {
            assert_eq!(actual, (x + 48, y - 24, w, h));
        }
        assert!(!self.tick_floating_gesture_at(window, cx, 48.0, -24.0, floating::PointerHeld::Released));

        self.resize = self.floating_resize_at(100.0, 100.0);
        self.floating_gesture_cursor = None;
        let Some(initial) = self.resize else {
            crate::log_warn!("floating preview: resize gesture missing, skipping verification");
            return;
        };
        let (width, scale) = initial.dimensions_at(70.0, 80.0);
        let bottom = moved[0].1 + moved[0].3;
        assert!(self.tick_floating_gesture_at(window, cx, 70.0, 80.0, floating::PointerHeld::Held));
        let Some(resized) = rect(&titles[0]) else { return; };
        let Some(panel) = rect(&titles[1]) else { return; };
        let Some(grip) = rect(&titles[2]) else { return; };
        assert_eq!(resized.0, moved[0].0);
        assert_eq!(resized.1 + resized.3, bottom);
        assert_eq!(resized.2, (width as f32 * initial.dpi).round() as i32);
        assert_eq!(panel.0, resized.0);
        assert_eq!(panel.2, resized.2);
        assert_eq!(grip.0 + grip.2, resized.0 + resized.2);
        assert_eq!(grip.1, panel.1.min(resized.1));
        assert!(!self.tick_floating_gesture_at(window, cx, 70.0, 80.0, floating::PointerHeld::Released));
        assert_eq!(config::peek(|cfg| cfg.layout_scale_percent()), scale);
        assert_eq!(config::peek(|cfg| cfg.floating_width), width);
        eprintln!("floating gesture probe passed");
        cx.quit();
    }

    pub fn new() -> Self {
        Self {
            track: None,
            lyrics: None,
            lyric_source: String::new(),
            cover: None,
            previous_cover: None,
            retired_covers: Vec::new(),
            cover_changed: None,
            searching_since: None,
            scene_kind: 0,
            scene_fade: Motion::new(1.0),
            lyrics_key: String::new(),
            cover_key: String::new(),
            remote_cover_retry_at: None,
            cover_spec: None,
            fetching: false,
            fetching_since: None,
            pure_music: false,
            pending_cover: None,
            pending_local_cover: None,
            panel: None,
            panel_last_used: Instant::now(),
            panel_opened_at: None,
            gap_since: None,
            panel_state: Arc::new(Mutex::new(PanelShared::default())),
            tick: 0,
            overlay_pinned: false,
            placement: None,
            placement_revision: 0,
            placement_target_gen: 0,
            taskbar_fallback_target: None,
            taskbar_fallback_retry_at: None,
            taskbar_fallback_retry_delay: EMBED_RETRY_FIRST_DELAY,
            placement_scale: 0.0,
            frame_generation: 0,
            config_revision: config::revision(),
            taskbar_gen: overlay::taskbar_generation(),
            cover_hovered: false,
            lyrics_hovered: false,
            hover_leave_since: None,
            floating_expanded: false,
            floating_can_seek: false,
            floating_seek: None,
            floating_seek_bounds: Default::default(),
            cover_pressed: false,
            cover_mask: Motion::new(0.0),
            cover_icon: Motion::new(0.92),
            panel_open: false,
            device_scale: 1.0,
            floating_material: None,
            floating_secondary_title: None,
            floating_home: None,
            floating_displays: Arc::new(Vec::new()),
            floating_children: Default::default(),
            floating_topology_revision: None,
            floating_window: None,
            floating_window_bounds: None,
            floating_grip: None,
            floating_grip_bounds: None,
            floating_material_ready: false,
            floating_material_unavailable: false,
            overlay_shown: false,
            light_ui: system_uses_light_theme(),
            background_foreground: Default::default(),
            background_mode: false,
            background_sample: None,
            background_sampling: false,
            background_generation: 0,
            presentation: Presentation::default(),
            drag: None,
            resize: None,
            lyrics_window: None,
            floating_gesture_running: false,
            floating_gesture_cursor: None,
            floating_hover: false,
            floating_lock_override: None,
            last_global_floating_lock: config::peek(|cfg| cfg.floating_locked),
            floating_hover_changed: Instant::now(),
            floating_panel_above: false,
            floating_panel_height: 0,
            floating_panel_fade: Motion::new(0.0),
            track_offset_ms: 0,
            replaced: false,
            heartbeat_backoff: false,
        }
    }

    /// 打开歌词覆盖层窗口（启动时与离开任务栏嵌入重建窗口时共用）。
    pub fn open_window(
        cx: &mut gpui::App,
        state: Self,
        initial_bounds: Bounds<gpui::Pixels>,
    ) -> Option<WindowHandle<Self>> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(initial_bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(state.lyrics_title().into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let handle = cx.open_window(options, |_window, cx| cx.new(|_| state)).ok()?;
        let _ = handle.update(cx, |overlay, window, cx| {
            overlay.lyrics_window = Some(handle);
            overlay.start(window, cx);
            // Native placement sends synchronous resize callbacks while this
            // window is borrowed, so explicitly refresh GPUI's cached viewport.
            window.bounds_changed(cx);
            overlay.notify_visible(cx);
        });
        Some(handle)
    }

    /// 退出跨进程任务栏嵌入（切浮窗或换目标任务栏）时重建一个全新的顶层 GPUI 窗口，
    /// 避免 Windows 永久失效原 HWND 的 DWM DirectComposition 合成表面。
    fn recreate_overlay(&mut self, desired: Placement, window: &mut Window, cx: &mut Context<Self>) {
        if self.replaced {
            return;
        }
        self.replaced = true;
        crate::log_info!(
            "重建歌词窗口（跨宿主换父或脱离嵌入，floating={}，desired=({},{},{},{})）",
            desired.floating, desired.x, desired.y, desired.width, desired.height
        );
        self.close_panel(cx);
        self.close_floating_children(cx);
        self.close_floating_window(cx);
        if let Some(material) = self.floating_material.take() {
            material.hide();
        }
        crate::floating_lock::sync(overlay::Visibility::Hidden, self.device_scale);

        let mut next = Self::new();
        next.track = self.track.clone();
        next.floating_can_seek = self.floating_can_seek;
        next.lyrics = self.lyrics.clone();
        next.lyric_source = self.lyric_source.clone();
        next.pure_music = self.pure_music;
        next.presentation = std::mem::take(&mut self.presentation);
        next.lyrics_key = self.lyrics_key.clone();
        next.track_offset_ms = self.track_offset_ms;
        next.light_ui = self.light_ui;
        next.device_scale = self.device_scale;
        if let (Ok(old_s), Ok(mut new_s)) = (self.panel_state.lock(), next.panel_state.lock()) {
            new_s.title = old_s.title.clone();
            new_s.artist = old_s.artist.clone();
            new_s.playing = old_s.playing;
            new_s.position_ms = old_s.position_ms;
            new_s.duration_ms = old_s.duration_ms;
            new_s.source_name = old_s.source_name.clone();
            new_s.light_ui = old_s.light_ui;
        }
        next.sync_cover_demand();

        overlay::retire_window(crate::OVERLAY_TITLE);
        let scale = self.device_scale.max(1.0);
        let bounds = Bounds {
            origin: point(px(desired.x as f32 / scale), px(desired.y as f32 / scale)),
            size: size(
                px((desired.width as f32 / scale).max(100.0)),
                px((desired.height as f32 / scale).max(36.0)),
            ),
        };
        let _ = Self::open_window(cx, next, bounds);
        window.remove_window();
    }

    pub fn start(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Commands and geometry must never wait for SMTC or lyric network I/O.
        overlay::start_taskbar_observer();
        self.refresh_floating_displays(cx);
        self.sync_visibility(window, cx);
        let _ = self.position_overlay_native();
        cx.spawn_in(window, async move |this, cx| {
            let mut idle_backoff = false;
            loop {
                let interval = if idle_backoff { 200 } else { 50 };
                cx.background_executor().timer(Duration::from_millis(interval)).await;
                let Ok(can_backoff) = this.update_in(cx, |state, window, cx| {
                    if state.replaced { return true; }
                    // 第二实例通过命名管道发来的激活请求：打开设置窗口。
                    if crate::single_instance::ACTIVATE_REQ
                        .swap(0, std::sync::atomic::Ordering::SeqCst) != 0
                    {
                        crate::settings_pages::toggle_window(cx);
                    }
                    state.ui_tick(window, cx);
                    // Native-hidden windows do not paint. Reclaim their retired
                    // covers here as well, without requesting a visible frame.
                    state.release_retired_covers(window);
                    // 窗口隐藏且面板关闭即可退避：播放中也不需要每 50ms 跑一整拍原生探测。
                    let backoff = !state.overlay_shown && !state.panel_open;
                    state.heartbeat_backoff = backoff;
                    backoff
                }) else {
                    break;
                };
                idle_backoff = can_backoff;
            }
        }).detach();

        cx.spawn(async move |this, cx| {
            let mut smtc: Option<smtc::Smtc> = None;
            // 已发布的快照：弱元数据抖动期间保持上一帧，避免歌词闪回/切歌。
            let mut published: Option<smtc::TrackSnapshot> = None;
            loop {
                let poll_ms = if published.is_none() { POLL_MS * 3 } else { POLL_MS };
                cx.background_executor()
                    .timer(Duration::from_millis(poll_ms))
                    .await;
                if !matches!(this.update(cx, |state, _| !state.replaced), Ok(true)) {
                    break;
                }

                // 面板按钮的播放命令
                let cmd = MEDIA_CMD.swap(0, Ordering::SeqCst);
                if cmd != 0 {
                    if let Some(s) = &smtc {
                        let cmd = match cmd {
                            1 => smtc::MediaCmd::Toggle,
                            2 => smtc::MediaCmd::Next,
                            _ => smtc::MediaCmd::Prev,
                        };
                        s.send_command(cmd).await;
                    }
                }

                // 进度条跳转
                let seek = SEEK_MS.swap(-1, Ordering::SeqCst);
                if seek >= 0 {
                    if let Some(s) = &smtc {
                        s.change_position(seek as u64).await;
                    }
                }

                if smtc.is_none() {
                    smtc = smtc::Smtc::connect().await.ok();
                }

                let raw = match &smtc {
                    Some(s) => s.poll().await,
                    None => None,
                };
                let snapshot = match raw {
                    Some(next) => {
                        if smtc::should_publish(published.as_ref(), &next, Instant::now()) {
                            published = Some(next.clone());
                            Some(next)
                        } else {
                            published.clone()
                        }
                    }
                    None => None,
                };

                // 高级页"查找歌词"：后台复跑匹配链写入诊断静态（设置窗 2s 轮询刷新显示）
                if REQUEST_DIAG.swap(false, Ordering::SeqCst) {
                    let target = this.update(cx, |state, _| {
                        state.track.as_ref().map(|t| {
                            (t.title.clone(), t.artist.clone(), t.song_id)
                        })
                    });
                    if let Ok(Some((title, artist, song_id))) = target {
                        cx.background_executor()
                            .spawn(async move {
                                netease::diagnose_into_static(title, artist, song_id)
                            })
                            .detach();
                    }
                }

                // 匹配页"使用并记住"：强制按新记忆重取当前歌曲歌词
                if REFETCH.swap(false, Ordering::SeqCst) {
                    let target = this.update(cx, |state, cx| {
                        if let Some(track) = state.track.clone() {
                            state.lyrics = None;
                            state.fetching = true;
                            state.lyrics_key = format!("{}|{}|{}", track.key(), track.source, config::revision());
                            cx.notify();
                            Some((state.lyrics_key.clone(), track.title, track.artist, track.song_id, track.source))
                        } else {
                            None
                        }
                    });
                    if let Ok(Some((key, title, artist, song_id, source))) = target {
                        let lyrics = cx
                            .background_executor()
                            .spawn(async move {
                                crate::lyric_resolution::fetch_lyrics_for_source(&title, &artist, song_id, &source)
                            })
                            .await;
                        let _ = this.update(cx, |state, cx| state.set_lyrics(&key, lyrics, cx));
                    }
                }

                let can_seek = snapshot.is_some() && smtc.as_ref().is_some_and(smtc::Smtc::seek_supported);
                let action = this
                    .update(cx, |state, cx| {
                        if state.floating_can_seek != can_seek {
                            state.floating_can_seek = can_seek;
                            state.notify_visible(cx);
                        }
                        state.poll_tick(snapshot, cx)
                    })
                    .ok()
                    .flatten();

                match action {
                    Some(TickAction::FetchLyrics(req)) => {
                        let key = req.key.clone();
                        let lyrics = cx
                            .background_executor()
                            .spawn(async move {
                                crate::lyric_resolution::fetch_lyrics_for_source(&req.title, &req.artist, req.song_id, &req.source)
                            })
                            .await;
                        let _ = this.update(cx, |state, cx| {
                            state.set_lyrics(&key, lyrics, cx);
                        });
                    }
                    Some(TickAction::FetchCover(thumb, key)) => {
                        // Only WinRT stream I/O stays on the foreground executor.
                        // Decode, resize and mask work must never stall an opening panel.
                        let Ok(Some(spec)) = this.update(cx, |state, _| state.cover_spec) else { continue; };
                        let bytes = read_cover_bytes(thumb).await;
                        let img = cx.background_executor().spawn(async move {
                            bytes.and_then(|bytes| decode_cover(&bytes, spec))
                        }).await;
                        let _ = this.update(cx, |state, cx| {
                            if state.track.as_ref().map(|t| t.key()).as_deref() != Some(key.as_str()) || state.cover_spec != Some(spec) { return; }
                            state.cover_changed = state.previous_cover.as_ref().map(|_| Instant::now());
                            if let Some(old) = state.cover.take() { state.retired_covers.push(old); }
                            state.cover = img.clone();
                            state.cover_key = key;
                            if let Ok(mut shared) = state.panel_state.lock() {
                                shared.cover = img;
                            }
                            state.notify_visible(cx);
                        });
                    }
                    Some(TickAction::FetchLocalCover(path, key)) => {
                        let Ok(Some(spec)) = this.update(cx, |state, _| state.cover_spec) else { continue; };
                        let img = cx.background_executor().spawn(async move {
                            let bytes = if crate::local_lyrics::is_audio_file(&path) {
                                crate::local_lyrics::read_audio_embedded_cover(&path)
                            } else {
                                // ohmyrust:allow BLOCKING_IN_ASYNC_FILE reason="本地封面文件读取在 background_executor 后台任务中执行，不阻塞 GPUI 前台"
                                std::fs::read(&path).ok()
                            };
                            bytes.and_then(|bytes| decode_cover(&bytes, spec))
                        }).await;
                        let _ = this.update(cx, |state, cx| {
                            if state.track.as_ref().map(|t| t.key()).as_deref() != Some(key.as_str()) || state.cover_spec != Some(spec) { return; }
                            state.cover_changed = state.previous_cover.as_ref().map(|_| Instant::now());
                            if let Some(old) = state.cover.take() { state.retired_covers.push(old); }
                            state.cover = img.clone();
                            state.cover_key = key;
                            if let Ok(mut shared) = state.panel_state.lock() {
                                shared.cover = img;
                            }
                            state.notify_visible(cx);
                        });
                    }
                    None => {}
                }
            }
        })
        .detach();
    }

    fn schedule_frame(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let generation = self.frame_generation;
        cx.spawn(async move |entity, cx| {
            cx.background_executor().timer(delay).await;
            loop {
                let retry = entity.update(cx, |view, cx| {
                    if view.frame_generation != generation || !view.overlay_shown { return false; }
                    view.notify_visible(cx);
                    true
                });
                if !matches!(retry, Ok(true)) { break; }
                // Retry an unserved frame; a successful render cancels this
                // generation and schedules its next actual lyric deadline.
                cx.background_executor().timer(delay.min(Duration::from_millis(100))).await;
            }
        }).detach();
    }

    fn notify_visible(&self, cx: &mut Context<Self>) {
        if self.overlay_shown {
            cx.notify();
            // Games can stall the shared VSync wakeup even while this taskbar
            // child remains visible. Deliver demand-driven frames independently.
            overlay::request_overlay_frame(self.lyrics_title());
        }
    }

    fn sync_visibility(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 显隐总判定：任务栏模式含全屏/外壳弹层豁免；浮窗模式不受自动隐藏任务栏影响。
        let floating = FLOATING_MODE.load(Ordering::SeqCst);
        let hidden = !floating && !overlay::lyrics_region_visible();
        TASKBAR_HIDDEN.store(hidden, Ordering::SeqCst);
        let show = LYRICS_VISIBLE.load(Ordering::SeqCst)
            && !TASKBAR_HIDDEN.load(Ordering::SeqCst)
            && !(config::peek(|c| c.hide_when_idle) && self.track.is_none());
        if show != self.overlay_shown {
            crate::log_info!(
                "歌词覆盖层{}（显示开关={} 外壳遮挡={} 空闲自动隐藏={} 浮窗模式={}）",
                if show { "进入显示" } else { "进入隐藏" },
                LYRICS_VISIBLE.load(Ordering::SeqCst),
                hidden,
                config::peek(|c| c.hide_when_idle) && self.track.is_none(),
                floating,
            );
            self.overlay_shown = show;
            self.overlay_pinned = false;
            if show {
                self.device_scale = window.scale_factor();
                // 先完成原生定位再显示：GPUI 新建窗口位于 CW_USEDEFAULT，先显示会在嵌入失败时
                // 露出默认层叠位置的整窗（逐次重建即“阶梯状闪烁”）。定位成功时 place_lyrics 自带显示。
                let _ = self.position_overlay_native();
                if self.overlay_pinned {
                    overlay::set_visible(crate::OVERLAY_TITLE, overlay::Visibility::Visible);
                }
                self.notify_visible(cx); // Restart frame demand after restoring the taskbar.
            } else {
                crate::spectrum::set_display_demand(false);
                overlay::set_visible(crate::OVERLAY_TITLE, overlay::Visibility::Hidden);
                if let Some(material) = &self.floating_material { material.hide(); }
                self.close_panel(cx);
                self.presentation = Presentation::default();
                crate::performance::trim_working_set();
            }
        }
    }

    fn ui_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replaced { return; }
        self.tick = self.tick.wrapping_add(1);
        self.device_scale = window.scale_factor();

        // 减动效偏好同步到全局标志（media 层平滑/回落消费），约每秒一次即可。
        if self.tick.is_multiple_of(20) {
            crate::playback_state::set_reduced_motion(crate::motion::reduces_motion(cx));
        }

        // 托盘右键：由 gpui 主线程弹出原版样式的自绘菜单（不挂载系统原生菜单）。
        if let Some((x, y)) = tray::take_context_menu_request() {
            crate::context_menu::open(cx, x, y, self.device_scale, if crate::settings::tool_window_is_light() { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark });
        }

        // 同步控制面板自身触发的关闭（如 Esc 键）
        if let Ok(mut shared) = self.panel_state.lock() {
            if shared.dismiss_requested {
                shared.dismiss_requested = false;
                self.panel_open = false;
                self.panel_opened_at = None;
            }
        }

        // 面板打开时点击外部关闭；无论面板是否打开都要轮询按键沿，避免状态滞后。
        // 打开后的 250ms 宽限期内忽略外部点击，防止打开面板的同一次点击在下一 tick 误关。
        let outside_click = overlay::outside_click(crate::PANEL_TITLE, crate::OVERLAY_TITLE);
        let past_open_grace = self.panel_opened_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
        if self.panel_open && outside_click && past_open_grace {
            self.close_panel(cx);
        }
        // 悬停触发模式下，光标离开封面、歌词与控制面板超过 450ms 后自动收起
        if self.panel_open && config::peek(|c| c.control_panel_trigger_method == "Hover") {
            let panel_hovered = self.panel_state.lock().map(|s| s.hovered).unwrap_or(false);
            if !self.cover_hovered && !self.lyrics_hovered && !panel_hovered && past_open_grace {
                let since = *self.hover_leave_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(450) {
                    self.hover_leave_since = None;
                    self.close_panel(cx);
                }
            } else {
                self.hover_leave_since = None;
            }
        } else {
            self.hover_leave_since = None;
        }

        // 任务栏/显示器变化：失效位置缓存，下一行强制重新定位。
        let gen = overlay::taskbar_generation();
        if gen != self.taskbar_gen {
            self.taskbar_gen = gen;
            self.placement = None;
            self.overlay_pinned = false;
            self.drag = None;
        }

        // 全屏隐藏时收起控制面板（全屏下无意义且会遮挡）
        if TASKBAR_HIDDEN.load(Ordering::SeqCst) && self.panel_open {
            self.close_panel(cx);
        }

        // ===== 托盘命令 / 全局热键 =====
        let cmd = tray::TRAY_CMD.swap(tray::CMD_NONE, Ordering::SeqCst);
        match cmd {
            tray::CMD_NONE => {}
            tray::CMD_TOGGLE_VISIBLE => {
                let now = LYRICS_VISIBLE.load(Ordering::SeqCst);
                config::with(true, |c| c.lyrics_visible = now);
                self.sync_visibility(window, cx);
            }
            // 开关已在事件源头（托盘/热键处理器）翻转，这里只落盘 + 重绘
            tray::CMD_TOGGLE_TRANSLATION => {
                config::with(true, |c| {
                    c.show_translation = SHOW_TRANSLATION.load(Ordering::SeqCst)
                });
                self.notify_visible(cx);
            }
            tray::CMD_TOGGLE_WORD_SCAN => {
                config::with(true, |c| c.word_scan = WORD_SCAN_ON.load(Ordering::SeqCst));
                self.notify_visible(cx);
            }
            tray::CMD_OPEN_SETTINGS => {
                crate::settings_pages::toggle_window(cx);
            }
            tray::CMD_OPEN_OFFSET_SETTINGS => {
                crate::settings_pages::open_offset_settings(cx);
            }
            tray::CMD_EXIT => {
                if let Err(error) = config::flush() {
                    tray::notify_info("设置尚未保存，未退出", &format!("请检查配置目录权限后重试：{error}"));
                    return;
                }
                tray::shutdown();
                std::process::exit(0);
            }
            tray::CMD_TOGGLE_PANEL => self.toggle_panel(cx),
            tray::CMD_FLOATING_MODE => {
                config::with(true, |c| c.floating_mode = true);
                self.overlay_pinned = false;
            }
            tray::CMD_TASKBAR_MODE => {
                config::with(true, |c| {
                    c.floating_mode = false;
                });
                self.overlay_pinned = false;
            }
            code if (10..=14).contains(&code) => {
                let delta: i64 = match code {
                    10 => 500,
                    11 => 100,
                    12 => -100,
                    13 => -500,
                    _ => 0,
                };
                if let Some(track) = &self.track {
                        let source = self.lyric_source.clone();
                        let offset = config::track_offset_for_lyrics(&track.title, &track.artist, &track.source, &source);
                        let now = if delta == 0 { 0 } else { (offset + delta).clamp(-5000, 5000) };
                        self.track_offset_ms = config::player_offset_for(&track.source) + now;
                        config::set_track_offset(
                            &track.title,
                            &track.artist,
                            &track.source,
                            &source,
                            track.duration_ms.unwrap_or(0) as f64 / 1000.0,
                            now,
                        );
                }
            }
            code if (20..=23).contains(&code) => {
                let mode = code - 20;
                config::with(true, |c| c.spectrum_mode = mode);
                self.notify_visible(cx);
            }
            tray::CMD_OPEN_MONITOR => {
                crate::monitor::toggle_window(cx);
            }
            tray::CMD_OPEN_SPECTRUM_DEBUG => {
                crate::spectrum::toggle_debug_window(cx);
            }
            tray::CMD_MEDIA_TOGGLE => MEDIA_CMD.store(1, Ordering::SeqCst),
            tray::CMD_MEDIA_PREV => MEDIA_CMD.store(3, Ordering::SeqCst),
            tray::CMD_MEDIA_NEXT => MEDIA_CMD.store(2, Ordering::SeqCst),
            tray::CMD_MEDIA_SEEK_BACK | tray::CMD_MEDIA_SEEK_FORWARD => {
                let delta = if cmd == tray::CMD_MEDIA_SEEK_BACK { -5_000 } else { 5_000 };
                let pos = self.track.as_ref().map(|t| t.effective_position_ms()).unwrap_or(0);
                SEEK_MS.store(pos.saturating_add_signed(delta) as i64, Ordering::SeqCst);
            }
            tray::CMD_TOGGLE_DISPLAY_MODE => {
                let floating = !FLOATING_MODE.load(Ordering::SeqCst);
                config::with(true, |c| c.floating_mode = floating);
                self.drag = None;
                self.overlay_pinned = false;
            }
            tray::CMD_TOGGLE_SPECTRUM => {
                let next = (SPECTRUM_MODE.load(Ordering::SeqCst) + 1) % 4;
                SPECTRUM_MODE.store(next, Ordering::SeqCst);
                config::with(true, |c| c.spectrum_mode = next);
            }
            _ => {}
        }

        // 托盘通知队列：优先投递原生托盘气泡，同时同步一份到设置页应用内提醒。
        while let Some(notification) = tray::take_notification() {
            crate::settings::feedback(format!("{}: {}", notification.title, notification.message));
            if !tray::show_balloon(&notification.title, &notification.message) {
                crate::log_warn!("balloon unavailable: {} - {}", notification.title, notification.message);
            }
        }

        // 菜单勾选态回写 + Win11 任务栏子窗口 Z 序自愈
        if self.tick.is_multiple_of(REPOSITION_EVERY_TICKS) {
            tray::sync_checks();
            if self.overlay_shown && !FLOATING_MODE.load(Ordering::SeqCst) {
                overlay::restore_taskbar_child_order_for_overlay();
            }
        }

        if self.heartbeat_backoff || self.tick.is_multiple_of(2) { self.sync_visibility(window, cx); }
        self.sync_floating_lock();
        if crate::floating_lock::take_embedded_cover_click()
            && !FLOATING_MODE.load(Ordering::SeqCst)
                && config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover && c.control_panel_trigger_method != "Hover")
            {
                self.toggle_panel(cx);
            }
        if !FLOATING_MODE.load(Ordering::SeqCst) && crate::floating_lock::cover_target_active() {
            let hovered = crate::floating_lock::hovered();
            if hovered != self.cover_hovered {
                self.cover_hovered = hovered;
                if hovered && config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover) {
                    self.prepare_panel(cx);
                    if config::peek(|c| c.control_panel_trigger_method == "Hover") && !self.panel_open {
                        self.toggle_panel(cx);
                    }
                }
                self.notify_visible(cx);
            }
        }
        self.refresh_floating_displays(cx);
        self.sync_floating_hover(cx);
        self.sync_floating_seek();
        if self.placement.is_some_and(|old| old.floating != FLOATING_MODE.load(Ordering::SeqCst)) {
            self.drag = None;
            self.resize = None;
            self.floating_hover = false;
            self.floating_expanded = false;
            self.close_panel(cx);
        }
        let previous_placement = self.placement;
        if let Some(recreate_target) = (!self.floating_gesture_running)
            .then(|| self.position_overlay_native()).flatten()
        {
            self.recreate_overlay(recreate_target, window, cx);
            return;
        }
        if self.placement != previous_placement {
            window.bounds_changed(cx);
            self.notify_visible(cx);
        } else if self.resize.is_some() || self.floating_seek.is_some() || self.floating_panel_fade.active(Instant::now()) {
            self.notify_visible(cx);
        }
        if self.overlay_shown && !self.floating_gesture_running && FLOATING_MODE.load(Ordering::SeqCst) {
            self.apply_floating_layer();
        }
        self.sync_background_foreground(cx);
        self.sync_floating_composition(cx);
        self.tick_floating_children(cx);
        self.sync_cover_demand();
        self.release_idle_panel(cx);
        let revision = config::revision();
        if revision != self.config_revision {
            self.config_revision = revision;
            if let Some(track) = &self.track {
                let source = self.lyric_source.clone();
                self.track_offset_ms = config::effective_offset_for_lyrics(&track.title, &track.artist, &track.source, &source);
            }
            if self.lyrics.is_none() && !self.fetching && config::peek(|c| c.lyric_policy.is_some_and(|p| p.primary == 0)) {
                REFETCH.store(true, Ordering::SeqCst);
            }
            self.notify_visible(cx);
        }
        if self.tick.is_multiple_of(20) {
            let light = system_uses_light_theme();
            let changed = light != self.light_ui;
            self.light_ui = light;
            if let Ok(mut shared) = self.panel_state.lock() {
                if shared.light_ui != light {
                    shared.light_ui = light;
                }
            }
            if changed {
                // 开机时主题注册表可能晚于窗口创建才就绪；立即重绘占位文本，
                // 避免浅色任务栏上停留一整块白字。
                crate::log_info!("系统界面主题切换为{}，重绘歌词覆盖层", if light { "浅色" } else { "深色" });
                cx.notify();
            }
            crate::performance::trace_frames(crate::performance::TraceInputs { playing: self.track.as_ref().is_some_and(|t| t.playing), panel: self.panel_open, fetching: self.fetching });
        }
    }

    fn material_light(&self) -> bool {
        if self.background_mode {
            self.background_foreground.dark_text(if self.light_ui { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark })
        } else {
            self.light_ui
        }
    }

    fn can_sample_background(&self) -> bool {
        self.overlay_shown && !self.replaced && !self.floating_expanded
            && self.drag.is_none() && self.resize.is_none()
    }

    fn sync_background_foreground(&mut self, cx: &mut Context<Self>) {
        let mode = config::peek(|cfg| cfg.foreground_color_mode.eq_ignore_ascii_case("Background"));
        if mode != self.background_mode {
            self.background_mode = mode;
            self.background_generation = self.background_generation.wrapping_add(1);
            self.background_foreground = Default::default();
            self.background_sample = None;
            self.notify_visible(cx);
        }
        if !mode { return; }
        if !self.can_sample_background() {
            self.background_foreground.hold();
            self.background_generation = self.background_generation.wrapping_add(1);
            return;
        }
        let now = Instant::now();
        if self.background_sampling || self.background_sample.is_some_and(|last| {
            now.duration_since(last) < crate::adaptive_foreground::SAMPLE_INTERVAL
        }) {
            return;
        }
        let title = self.lyrics_title();
        let Some(bounds) = overlay::window_rect(title) else { return; };
        let (x, y, width, height) = bounds;
        let (cover, right) = config::peek(|cfg| {
            let cover = if cfg.show_cover {
                ((cfg.cover_size + cfg.cover_gap + 6.0) * cfg.layout_scale_percent() as f32
                    / 100.0 * self.device_scale).round() as i32
            } else { 0 };
            (cover.clamp(0, width.max(0)), cfg.appearance.cover_position == "Right")
        });
        let region = (if right { x } else { x + cover }, y, width - cover, height);
        self.background_sample = Some(now);
        self.background_sampling = true;
        let spectrum_active = SPECTRUM_MODE.load(Ordering::SeqCst) != 0 && crate::spectrum::has_signal();
        let generation = self.background_generation;
        cx.spawn(async move |owner, cx| {
            let value = cx.background_executor().spawn(async move {
                crate::adaptive_foreground::sample_region(region, if spectrum_active { crate::adaptive_foreground::SpectrumActivity::Active } else { crate::adaptive_foreground::SpectrumActivity::Inactive })
            }).await;
            let _ = owner.update(cx, |view, cx| {
                view.background_sampling = false;
                if generation != view.background_generation || !view.can_sample_background()
                    || overlay::window_rect(view.lyrics_title()) != Some(bounds) { return; }
                let was_light = view.material_light();
                view.background_foreground.observe(value, Instant::now(), if view.light_ui { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark });
                if was_light != view.material_light() {
                    view.notify_visible(cx);
                }
            });
        }).detach();
    }

    fn is_floating_locked(&self) -> bool {
        self.floating_lock_override.unwrap_or_else(|| config::peek(|cfg| cfg.floating_locked))
    }

    fn position_overlay_native(&mut self) -> Option<Placement> {
        if !self.overlay_shown || self.drag.is_some() { return None; }
        let revision = config::revision();
        let target_gen = overlay::taskbar_target_generation();
        let scale = self.device_scale.max(1.0);
        // 贴边兜底未到重试时刻才允许零变化早退；到期则继续走完整定位以重试真实嵌入。
        let embed_retry_due = self.taskbar_fallback_target.is_some()
            && self.taskbar_fallback_retry_at.is_some_and(|at| Instant::now() >= at);
        if self.resize.is_none() && self.overlay_pinned && self.placement.is_some()
            && self.placement_revision == revision && self.placement_target_gen == target_gen
            && self.placement_scale == scale
            && !embed_retry_due
        {
            return None;
        }
        // 多显示器：选目标任务栏（主/副）；geometry 失败时退回旧接口。
        let info = overlay::taskbar_target_info().or_else(overlay::taskbar_rect_ex);
        let fallback = if info.is_none() { overlay::taskbar_rect() } else { None };
        let rect = match info.map(|info| info.rect).or(fallback) {
            Some(rect) => rect,
            None if FLOATING_MODE.load(Ordering::SeqCst) => {
                let (x, y) = config::peek(|c| c.floating_pos).unwrap_or((0, 0));
                let work = overlay::work_area_at(x, y);
                windows::Win32::Foundation::RECT { top: work.bottom, ..work }
            }
            None => return None,
        };
        let mut desired = config::peek(|c| Placement::from_config(c, rect));
        if let Some(resize) = self.resize {
            let (x, y) = self.floating_gesture_cursor.unwrap_or((resize.start_x, resize.start_y));
            let (width, scale_percent) = resize.dimensions_at(x, y);
            desired.width = width;
            desired.height = config::peek(|cfg| overlay::desired_overlay_height(
                if cfg.single_line { 1 } else { 2 },
                cfg.font_size,
                scale_percent,
                if cfg.show_cover { cfg.cover_size } else { 0.0 },
            ));
        }
        let expanded = self.floating_expanded && !self.is_floating_locked() && config::peek(|c| c.enable_floating_control_panel);
        let mut panel_above = false;
        let mut panel_height = 0;
        if desired.floating {
            let width_dip = desired.width;
            desired.width = (width_dip as f32 * scale).round() as i32;
            desired.height = (desired.height as f32 * scale).round() as i32;
            let work = if let Some(resize) = self.resize {
                (desired.x, desired.y, desired.width, desired.height) =
                    bottom_anchored_resize(resize, desired.width, desired.height);
                overlay::work_area_at(desired.x, desired.y)
            } else {
                let (area, work) = self.resolve_floating_position(&mut desired);
                desired.width = desired.width.min((area.right - area.left).max(1));
                desired.height = desired.height.min((area.bottom - area.top).max(1));
                let area = floating_area(area, desired.width, desired.height, scale);
                (desired.x, desired.y) = overlay::clamp_rect_origin(desired.x, desired.y, desired.width, desired.height, area);
                work
            };
            if expanded {
                let ideal = (floating_panel_height(width_dip) as f32 * scale).round() as i32;
                (panel_above, panel_height) = if let Some(resize) = self.resize {
                    let space = if resize.panel_above {
                        desired.y - resize.display_bounds.top
                    } else {
                        resize.display_bounds.bottom - desired.y - desired.height
                    };
                    (resize.panel_above, ideal.min(space.max(0)))
                } else {
                    floating_panel_layout(desired.y, desired.height, ideal, work)
                };
            }
        } else {
            let scaled_w = (desired.width as f32 * scale).round() as i32;
            if let Some(i) = info {
                let (x, y, w, h) = overlay::anchored_position(
                    i.rect, scaled_w, desired.height, config::peek(|c| c.appearance.x_anchor as f32), i.edge,
                );
                desired.x = x;
                desired.y = y;
                desired.width = w;
                desired.height = h;
            } else {
                let bar_w = (rect.right - rect.left).max(1);
                desired.width = scaled_w.min(bar_w).max(1);
            }
        }
        self.floating_panel_above = panel_above;
        self.floating_panel_height = panel_height;
        if self.placement != Some(desired) || !self.overlay_pinned
            || (!desired.floating && self.placement_target_gen != target_gen)
            || embed_retry_due
        {
            if self.placement.is_some_and(|old| old.floating != desired.floating) {
                self.drag = None;
                self.overlay_pinned = false;
            }
            if !desired.floating {
                if let Some(material) = &self.floating_material { material.hide(); }
            }
            let placed = if desired.floating && self.resize.is_some() {
                if overlay::position_floating_companion(self.lyrics_title(), (desired.x, desired.y, desired.width, desired.height)).is_some() {
                    overlay::PlaceResult::Placed
                } else {
                    overlay::PlaceResult::Failed
                }
            } else {
                overlay::place_lyrics(self.lyrics_title(), desired.x, desired.y, desired.width, desired.height,
                    overlay::PlacementInputs { floating: desired.floating, taskbar_fallback: self.taskbar_fallback_target == Some(target_gen) && !embed_retry_due })
            };
            // 诊断事件：定位结果变化立即记录、持续状态周期重复，便于事后还原绘制链路。
            crate::log_event!(
                "overlay-place",
                std::time::Duration::from_secs(120),
                "歌词定位结果: {placed:?}（floating={}）",
                desired.floating
            );
            match placed {
                overlay::PlaceResult::Placed | overlay::PlaceResult::TaskbarFallback => {
                    // 瞬时嵌入失败（如 shell 启动期任务栏未就绪）不永久降级：
                    // 同一目标栏上持续失败按 5s→60s 退避重试真实嵌入，新目标/首次失败从 5s 起。
                    if placed == overlay::PlaceResult::TaskbarFallback {
                        let continued = self.taskbar_fallback_target == Some(target_gen);
                        self.taskbar_fallback_target = Some(target_gen);
                        self.taskbar_fallback_retry_delay =
                            next_embed_retry_delay(continued.then_some(self.taskbar_fallback_retry_delay));
                        self.taskbar_fallback_retry_at =
                            Some(Instant::now() + self.taskbar_fallback_retry_delay);
                    } else {
                        if self.taskbar_fallback_target.is_some() {
                            crate::log_info!("任务栏歌词嵌入已恢复（此前为贴边兜底窗口）");
                        }
                        self.taskbar_fallback_target = None;
                        self.taskbar_fallback_retry_at = None;
                        self.taskbar_fallback_retry_delay = EMBED_RETRY_FIRST_DELAY;
                    }
                    self.overlay_pinned = true;
                    self.placement = Some(desired);
                    self.placement_revision = revision;
                    self.placement_target_gen = target_gen;
                    self.placement_scale = scale;
                }
                overlay::PlaceResult::NeedsRecreation => {
                    self.overlay_pinned = false;
                    return Some(desired);
                }
                overlay::PlaceResult::Failed => {
                    self.overlay_pinned = false;
                }
            }
        } else {
            self.placement_revision = revision;
            self.placement_target_gen = target_gen;
            self.placement_scale = scale;
        }
        None
    }

    /// 一次轮询：托盘命令、窗口维护、吸收快照、安排取词/取封面。
    fn poll_tick(
        &mut self,
        snapshot: Option<smtc::TrackSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<TickAction> {
        if snapshot.is_none() && self.track.is_none() { return None; }
        let visual_changed = match (&self.track, &snapshot) {
            (Some(old), Some(new)) => old.key() != new.key() || old.playing != new.playing
                || old.duration_ms != new.duration_ms || old.source != new.source
                || (!new.playing && old.position_ms != new.position_ms),
            _ => true,
        };
        // ===== 快照吸收 =====
        match snapshot {
            Some(track) => {
                self.gap_since = None;
                *smtc::ACTIVE_TRACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(smtc::ActiveTrack {
                    title: track.title.clone(), artist: track.artist.clone(), source: track.source.clone(),
                    duration_ms: track.duration_ms.unwrap_or(0),
                    lyric_source: self.lyric_source.clone(),
                });
                let song_changed = self.track.as_ref().is_none_or(|old| old.key() != track.key() || old.source != track.source);
                let key = format!("{}|{}|{}", track.key(), track.source, config::revision());
                {
                    let mut shared = self.panel_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    shared.title = track.title.clone();
                    shared.artist = track.artist.clone();
                    shared.playing = track.playing;
                    shared.cover = self.cover.clone();
                    shared.position_ms = track.effective_position_ms();
                    shared.duration_ms = track.duration_ms;
                    shared.source_name = source_display_name(&track.source);
                    shared.light_ui = self.light_ui;
                }
                // 时长用于歌词身份评分；播放状态驱动频谱暂停回落。
                netease::set_track_duration_ms(track.duration_ms.unwrap_or(0));
                crate::spectrum::set_playing(track.playing);
                self.track = Some(track);

                if song_changed {
                    self.lyrics = None;
                    self.lyric_source.clear();
                    self.pure_music = false;
                    if let Some(old) = self.previous_cover.take() { self.retired_covers.push(old); }
                    self.previous_cover = if self.track.as_ref().is_some_and(|t| t.thumb.is_some()) {
                        self.cover.take()
                    } else { if let Some(old) = self.cover.take() { self.retired_covers.push(old); } None };
                    self.cover_changed = None;
                    self.cover_key.clear();
                    self.cover_spec = None;
                    self.lyrics_key = key.clone();
                    self.fetching = true;
                    self.fetching_since = Some(Instant::now());
                    self.sync_cover_demand();
                    let track = self.track.clone()?;
                    // 按曲偏移优先于全局值（原版 TrackLyricOffsetStore 语义）。
                    self.track_offset_ms = config::effective_offset_for_lyrics(&track.title, &track.artist, &track.source, "");
                    if config::peek(|c| c.lyric_policy.is_some_and(|p| p.primary != 0)) {
                        self.fetching = false;
                        self.notify_visible(cx);
                        return None;
                    }
                    return Some(TickAction::FetchLyrics(FetchRequest {
                        key,
                        title: track.title,
                        artist: track.artist,
                        song_id: track.song_id,
                        source: track.source,
                    }));
                }
                if let Some((thumb, key)) = self.pending_cover.take() {
                    self.remote_cover_retry_at = Some(Instant::now() + COVER_RETRY_DELAY);
                    return Some(TickAction::FetchCover(thumb, key));
                }
                if let Some((path, key)) = self.pending_local_cover.take() {
                    return Some(TickAction::FetchLocalCover(path, key));
                }
            }
            None => {
                // 切歌间隙宽限：SMTC 瞬间无会话/无标题时保留最后内容 5 秒，
                // 避免"点击任务栏时歌词闪没"的观感
                if retain_during_media_gap(&mut self.gap_since, Instant::now()) {return None;}
                self.track = None;
                *smtc::ACTIVE_TRACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                self.lyrics = None;
                if let Some(old) = self.cover.take() { self.retired_covers.push(old); }
                if let Some(old) = self.previous_cover.take() { self.retired_covers.push(old); }
                self.cover_changed = None;
                self.pure_music = false;
                self.lyrics_key.clear();
                self.cover_key.clear();
                self.cover_spec = None;
                self.pending_cover = None;
                self.pending_local_cover = None;
                self.fetching = false;
                crate::spectrum::set_playing(false);
                {
                    let mut shared = self.panel_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    shared.title = "未在播放".to_string();
                    shared.artist.clear();
                    shared.playing = false;
                    shared.cover = None;
                    shared.position_ms = 0;
                    shared.duration_ms = None;
                }
                self.close_panel(cx);
            }
        }

        if visual_changed { self.notify_visible(cx); }
        None
    }

    fn set_lyrics(&mut self, key: &str, lyrics: Option<Arc<Lyrics>>, cx: &mut Context<Self>) {
        if self.lyrics_key != key || !self.fetching || REFETCH.load(Ordering::SeqCst) {
            return;
        }
        // 搜索中状态最短展示 320ms，避免网络极快时“正在检索歌词…”一闪而过
        const MIN_SEARCHING_MS: u64 = 320;
        if let Some(started) = self.fetching_since {
            let elapsed = started.elapsed();
            let min = Duration::from_millis(MIN_SEARCHING_MS);
            if elapsed < min {
                let wait = min - elapsed;
                let key = key.to_string();
                self.fetching_since = None;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |state, cx| {
                        state.set_lyrics(&key, lyrics, cx);
                    });
                })
                .detach();
                return;
            }
        }
        self.pure_music = lyrics
            .as_ref()
            .map(|l| l.is_pure_music())
            .unwrap_or(false);
        self.lyrics = lyrics;
        self.lyric_source = self.lyrics.as_ref().map(netease::source_for).unwrap_or_default();
        if let Some(track) = &self.track {
            let source = self.lyric_source.clone();
            self.track_offset_ms = config::effective_offset_for_lyrics(&track.title, &track.artist, &track.source, &source);
            let mut active_track = smtc::ACTIVE_TRACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(active) = active_track.as_mut() {active.lyric_source = source;}
        }
        self.fetching = false;
        self.fetching_since = None;
        self.notify_visible(cx);
    }

    fn release_retired_covers(&mut self, window: &mut Window) {
        for image in self.retired_covers.drain(..) { let _ = window.drop_image(image); }
    }

    fn desired_cover_spec(&self) -> Option<CoverSpec> {
        if !self.overlay_shown && !self.panel_open {
            return None;
        }
        self.track.as_ref()?;
        config::peek(|c| {
            let panel = if c.floating_mode { c.enable_floating_control_panel } else { c.enable_control_panel };
            if !c.show_cover && !panel { return None; }
            let lyric_size = if c.show_cover { c.cover_size.clamp(12.0, 200.0) * c.scale_percent as f32 / 100.0 } else { 0.0 };
            let edge = (lyric_size.max(if panel { 64.0 } else { 0.0 }) * self.device_scale).ceil() as u32;
            Some(CoverSpec {
                // Small buckets avoid redecoding for every slider pixel; keep the
                // previous 512px ceiling for extreme scale/DPI combinations.
                edge: edge.clamp(16, 512).div_ceil(16) * 16,
                radius: (c.cover_radius / c.cover_size.clamp(12.0, 200.0)).clamp(0.0, 0.5),
            })
        })
    }

    fn sync_cover_demand(&mut self) {
        let desired = self.desired_cover_spec();
        if self.cover_spec == desired {
            if desired.is_some()
                && self.cover.is_none()
                && self.pending_cover.is_none()
                && self.remote_cover_retry_at.is_none_or(|at| Instant::now() >= at)
            {
                if let Some(track) = self.track.as_ref() {
                    self.pending_cover = track.thumb.clone().map(|thumb| (thumb, track.key()));
                }
            }
            if desired.is_some()
                || (self.cover.is_none() && self.previous_cover.is_none()
                    && self.pending_cover.is_none() && self.pending_local_cover.is_none())
            {
                return;
            }
        }
        self.cover_spec = desired;
        self.remote_cover_retry_at = None;
        self.pending_cover = None;
        self.pending_local_cover = None;
        self.cover_key.clear();
        if desired.is_none() {
            if let Some(old) = self.cover.take() { self.retired_covers.push(old); }
            if let Some(old) = self.previous_cover.take() { self.retired_covers.push(old); }
            self.cover_changed = None;
            self.panel_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).cover = None;
            return;
        }
        let Some(track) = &self.track else { return; };
        let key = track.key();
        self.pending_cover = track.thumb.clone().map(|thumb| (thumb, key.clone()));
        if self.pending_cover.is_none() {
            self.pending_local_cover = smtc::local_cover_candidates(&track.title, &track.artist, None)
                .into_iter().next()
                .or_else(|| crate::local_lyrics::find_local_audio_for_cover(&track.title, &track.artist))
                .map(|path| (path, key));
        }
    }

    fn release_idle_panel(&mut self, cx: &mut Context<Self>) {
        if self.panel_open && !config::peek(|c| c.enable_control_panel) { self.close_panel(cx); }
        let cover_trigger = self.overlay_shown && self.cover_hovered
            && config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover);
        if self.panel_open || cover_trigger {
            self.panel_last_used = Instant::now();
            return;
        }
        if self.panel_last_used.elapsed() < Duration::from_secs(15) { return; }
        let Some(handle) = self.panel else { return; };
        let released = handle.update(cx, |panel, window, _| {
            if panel.native_visible || panel.open_requested { return false; }
            // Drop the popup's swapchain and its Composition backdrop together.
            window.remove_window();
            true
        });
        if !matches!(released, Ok(false)) {
            self.panel = None;
            crate::performance::trim_working_set();
        }
    }

    /// 计算控制面板在当前显示器与任务栏贴边下的物理坐标 `(x, y, w, h)`，并夹到工作区内。
    fn compute_panel_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let scale = self.device_scale.max(1.0);
        let w = (crate::PANEL_W_PX as f32 * scale).round() as i32;
        let h = (crate::PANEL_H_PX as f32 * scale).round() as i32;
        let gap = (4.0 * scale).round() as i32;
        let info = overlay::taskbar_target_info().or_else(overlay::taskbar_rect_ex);
        let edge = info.map(|i| i.edge).unwrap_or(overlay::Edge::Bottom);
        let (raw_x, raw_y) = match overlay::window_rect(self.lyrics_title()) {
            Some((ox, oy, ow, oh)) => match edge {
                overlay::Edge::Top => (ox, oy + oh + gap),
                overlay::Edge::Left => (ox + ow + gap, oy),
                overlay::Edge::Right => (ox - w - gap, oy),
                overlay::Edge::Bottom => (ox, oy - h - gap),
            },
            None => {
                let i = info?;
                match i.edge {
                    overlay::Edge::Top => (i.rect.left, i.rect.bottom + gap),
                    overlay::Edge::Left => (i.rect.right + gap, i.rect.top),
                    overlay::Edge::Right => (i.rect.left - w - gap, i.rect.top),
                    overlay::Edge::Bottom => (i.rect.left, i.rect.top - h - gap),
                }
            }
        };
        let (x, y) = overlay::clamp_to_work_area(raw_x, raw_y, w, h);
        Some((x, y, w, h))
    }

    /// Warm the HWND, compositor and GPU surface before the first cover click.
    fn prepare_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_last_used = Instant::now();
        if self.panel.is_some() { return; }
        let Some((x, y, w, h)) = self.compute_panel_rect() else { return };
        let scale = self.device_scale.max(1.0);
        let bounds = Bounds {
            origin: point(px(x as f32 / scale), px(y as f32 / scale)),
            size: size(px(crate::PANEL_W_PX as f32), px(crate::PANEL_H_PX as f32)),
        };
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(crate::PANEL_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let panel_state = Arc::clone(&self.panel_state);
        if let Ok(handle) = cx.open_window(opts, |_window, cx| {
            cx.new(|cx| ControlPanel::new(panel_state, cx))
        }) {
            self.panel = Some(handle);

            overlay::apply_window_rect(crate::PANEL_TITLE, x, y, w, h);
            let _ = handle.update(cx, |panel, window, cx| {
                window.bounds_changed(cx);
                panel.prepare_material(window.scale_factor(), cx);
            });
        }
    }

    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        if !self.overlay_shown || !config::peek(|c| c.enable_control_panel) { return; }
        self.prepare_panel(cx);
        let wanted = !self.panel_open;
        if wanted {
            overlay::consume_left_click();
            self.panel_opened_at = Some(Instant::now());
            if let Ok(mut shared) = self.panel_state.lock() {
                shared.dismiss_requested = false;
            }
            if let Some((x, y, w, h)) = self.compute_panel_rect() {
                overlay::apply_window_rect(crate::PANEL_TITLE, x, y, w, h);
            }
        } else {
            self.panel_opened_at = None;
        }
        if let Some(handle) = self.panel {
            match handle.update(cx, |panel, window, cx| {
                window.bounds_changed(cx);
                panel.set_open(if wanted { panel::PanelOpen::Open } else { panel::PanelOpen::Closed }, cx);
            }) {
                Ok(()) => self.panel_open = wanted,
                Err(_) => { self.panel = None; self.panel_open = false; self.panel_opened_at = None; }
            }
        }
        self.notify_visible(cx);
    }

    /// Floating controls live in the same card, below the lyric viewport.
    fn close_panel(&mut self, cx: &mut Context<Self>) {
        if self.panel_open { self.panel_last_used = Instant::now(); }
        self.panel_open = false;
        self.panel_opened_at = None;
        if let Ok(mut shared) = self.panel_state.lock() {
            shared.dismiss_requested = false;
        }
        if let Some(handle) = self.panel {
            let _ = handle.update(cx, |panel, window, _| {
                panel.hide_immediately();
                if let Some(old) = panel.displayed_cover.take() { let _ = window.drop_image(old); }
            });
        }
        self.notify_visible(cx);
    }

}

fn cursor_screen() -> (f32, f32) {
    let mut point = windows::Win32::Foundation::POINT::default();
    // SAFETY: GetCursorPos writes a single POINT into the live local `point` that outlives the call, and the returned error is simply ignored.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) };
    (point.x as f32, point.y as f32)
}

fn plain_text(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect()
}

/// SMTC 封面字节流 → 解码 → BGRA RenderImage（手册 3.3：需交换 R/B 通道）。
async fn read_cover_bytes(thumb: IRandomAccessStreamReference) -> Option<Vec<u8>> {
    use std::future::IntoFuture;

    let stream = thumb.OpenReadAsync().ok()?.into_future().await.ok()?;
    let size = stream.Size().ok()? as usize;
    if size == 0 || size > 8 * 1024 * 1024 {
        return None;
    }
    let _ = stream.Seek(0);
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    let _ = reader.LoadAsync(size as u32).ok()?.into_future().await;
    let mut bytes = vec![0u8; size];
    reader.ReadBytes(&mut bytes).ok()?;

    Some(bytes)
}

fn decode_cover(bytes: &[u8], spec: CoverSpec) -> Option<Arc<gpui::RenderImage>> {
    // A thumbnail can contain a multi-megapixel original. Bound both decoding
    // and per-window GPU uploads. Most panels only need 64 physical pixels at 100% DPI.
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let dyn_img = reader.decode().ok()?;
    let dyn_img = if dyn_img.width() > spec.edge || dyn_img.height() > spec.edge {
        dyn_img.resize(spec.edge, spec.edge, image::imageops::FilterType::Triangle)
    } else { dyn_img };
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    // 圆角烤进位图：gpui 的 rounded+overflow_hidden 不裁剪 img 子元素（实测方角）。
    // 圆角率 = 基础圆角 / 基础封面大小（缩放前比值，面板与覆盖层同率显示）
    round_alpha_corners(&mut bgra, w, h, spec.radius);
    let frame = image::Frame::new(image::RgbaImage::from_raw(w, h, bgra)?);
    Some(Arc::new(gpui::RenderImage::new(vec![frame])))
}

/// 抗锯齿圆角 alpha 蒙版（四角 fraction 比例半径圆）。
fn round_alpha_corners(bgra: &mut [u8], w: u32, h: u32, fraction: f32) {
    let r = (w.min(h) as f32 * fraction).max(0.0);
    if r < 1.0 {
        return;
    }
    let rx = r as u32;
    for y in 0..h {
        let top = y < rx;
        let bottom = y >= h - rx;
        if !top && !bottom {
            continue;
        }
        for x in 0..w {
            let left = x < rx;
            let right = x >= w - rx;
            if !((top || bottom) && (left || right)) {
                continue;
            }
            let cx = if x < w / 2 { r } else { w as f32 - r };
            let cy = if y < h / 2 { r } else { h as f32 - r };
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let cover = ((r - d) + 0.5).clamp(0.0, 1.0);
            if cover < 1.0 {
                let i = ((y * w + x) * 4 + 3) as usize;
                bgra[i] = (f32::from(bgra[i]) * cover) as u8;
            }
        }
    }
}

// ===== 控制面板（1:1 对齐原版） =====

/// 控制面板窗口：封面 + 歌名/歌手/来源 + 进度条 + 圆形播放按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialPhase { Unprepared, Preparing, Ready, Fallback }

fn seek_position(x: f32, width: f32, duration_ms: u64) -> Option<u64> {
    if width <= 0.0 || duration_ms == 0 { return None; }
    Some(((x / width).clamp(0.0, 1.0) * duration_ms as f32).round() as u64)
}

#[cfg(test)]
mod panel_tests {
    #[test]
    fn floating_resize_uses_visible_width_and_keeps_bottom_anchor() {
        let gesture = super::FloatingResize {
            start_x: -40.0, start_y: 430.0, width: 1200, visible_width: 300,
            scale: 100, dpi: 1.5, anchor_x: -450, anchor_bottom: 500,
            display_bounds: windows::Win32::Foundation::RECT {
                left: -1600, top: -120, right: 0, bottom: 900,
            },
            panel_above: true,
        };
        assert_eq!(gesture.dimensions_at(-40.0, 400.0), (1200, 120));
        assert_eq!(gesture.dimensions_at(-70.0, 460.0), (280, 80));
        assert_eq!(gesture.dimensions_at(200.0, 430.0), (300, 100));
        assert_eq!(super::bottom_anchored_resize(gesture, 420, 180), (-450, 320, 420, 180));
        assert_eq!(super::bottom_anchored_resize(gesture, 520, 90), (-450, 410, 450, 90));
    }

    #[test]
    fn floating_panel_chooses_the_available_side_without_moving_lyrics() {
        let work = windows::Win32::Foundation::RECT { left: -1920, top: -100, right: 0, bottom: 980 };
        assert_eq!(super::floating_panel_layout(30, 44, 96, work), (false, 96));
        assert_eq!(super::floating_panel_layout(936, 44, 96, work), (true, 96));
        let shallow = windows::Win32::Foundation::RECT { bottom: 50, ..work };
        assert_eq!(super::floating_panel_layout(-40, 44, 96, shallow), (true, 60));
        assert_eq!(super::floating_panel_height(219), 128);
        assert_eq!(super::floating_panel_height(220), 96);
    }

    #[test]
    fn embed_retry_backoff_doubles_then_caps_and_resets() {
        assert_eq!(super::next_embed_retry_delay(None), std::time::Duration::from_secs(5));
        assert_eq!(
            super::next_embed_retry_delay(Some(std::time::Duration::from_secs(5))),
            std::time::Duration::from_secs(10)
        );
        assert_eq!(
            super::next_embed_retry_delay(Some(std::time::Duration::from_secs(30))),
            std::time::Duration::from_secs(60)
        );
        assert_eq!(
            super::next_embed_retry_delay(Some(std::time::Duration::from_secs(60))),
            std::time::Duration::from_secs(60)
        );
    }

    #[test]
    fn floating_window_never_touches_the_monitor_edge() {
        let area = windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let inset = super::floating_area(area, 436, 44, 1.0);
        assert_eq!((inset.left, inset.top), (8, 8));
        assert_eq!((inset.right, inset.bottom), (1912, 1072));
        // 窗口比收窄后的区域还大时退回完整区域，避免夹成 0 宽。
        let tiny = windows::Win32::Foundation::RECT { left: 0, top: 0, right: 100, bottom: 100 };
        assert_eq!(super::floating_area(tiny, 436, 44, 1.0), tiny);
    }

    use super::*;
    #[test]
    fn first_missing_snapshot_and_short_interruptions_retain_content() {
        let now = Instant::now(); let mut gap = None;
        assert!(retain_during_media_gap(&mut gap, now));
        assert!(retain_during_media_gap(&mut gap, now + Duration::from_millis(4999)));
        assert!(!retain_during_media_gap(&mut gap, now + Duration::from_secs(5)));
        gap = None;
        assert!(retain_during_media_gap(&mut gap, now + Duration::from_secs(8)));
    }

    #[test]
    fn cover_decode_bounds_upload_size_and_keeps_bgra_channels() {
        let pixels = image::RgbaImage::from_pixel(2048, 32, image::Rgba([5, 17, 90, 255]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels).write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        let cover = decode_cover(encoded.get_ref(), CoverSpec { edge: 64, radius: 0.0 }).unwrap();
        assert_eq!((cover.size(0).width.0, cover.size(0).height.0), (64, 1));
        assert_eq!(&cover.as_bytes(0).unwrap()[..4], &[90, 17, 5, 255]);
    }

    #[test]
    fn corrupt_cover_does_not_create_a_gpu_image() {
        assert!(decode_cover(b"invalid thumbnail", CoverSpec { edge: 64, radius: 0.125 }).is_none());
    }

    #[test]
    fn mode_and_width_changes_have_distinct_placements_without_a_media_tick() {
        let bar = windows::Win32::Foundation::RECT { left: 0, top: 1032, right: 1920, bottom: 1080 };
        let mut cfg = config::Config::default();
        let taskbar = Placement::from_config(&cfg, bar);
        assert_eq!((taskbar.x, taskbar.y, taskbar.height), (0, 1032, 48));
        cfg.floating_mode = true;
        cfg.floating_width = 640;
        cfg.floating_pos = Some((200, 500));
        let floating = Placement::from_config(&cfg, bar);
        assert_ne!(taskbar, floating);
        assert_eq!((floating.x, floating.y, floating.width), (200, 500, 640));
        cfg.floating_width = 700;
        assert_ne!(Placement::from_config(&cfg, bar), floating);
        cfg.floating_mode = false;
        assert_eq!(Placement::from_config(&cfg, bar), taskbar);
    }

    #[test]
    fn seek_uses_track_local_coordinates_and_clamps_edges() {
        assert_eq!(seek_position(0.0, 240.0, 180_000), Some(0));
        assert_eq!(seek_position(120.0, 240.0, 180_000), Some(90_000));
        assert_eq!(seek_position(240.0, 240.0, 180_000), Some(180_000));
        assert_eq!(seek_position(-10.0, 240.0, 180_000), Some(0));
        assert_eq!(seek_position(300.0, 240.0, 180_000), Some(180_000));
        assert_eq!(seek_position(100.0, 0.0, 180_000), None);
        assert_eq!(seek_position(100.0, 240.0, 0), None);
    }
}
