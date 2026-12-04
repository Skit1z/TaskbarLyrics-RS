//! 歌词覆盖层：方形封面（点击开关控制面板）+ 双行逐词卡拉OK歌词。
//! 控制面板 1:1 对齐原版：封面/歌名/歌手/来源行 + 进度条（可点击跳转）+ 圆形播放按钮。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::motion::{Easing, Motion};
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
use crate::{config, netease, overlay, settings, smtc, tray};

// ===== 用户设置（原子量，设置窗口/托盘共同读写；唯一事实来源，随 config 落盘） =====
pub static SHOW_TRANSLATION: AtomicBool = AtomicBool::new(true);
pub static WORD_SCAN_ON: AtomicBool = AtomicBool::new(true);
pub static LYRICS_VISIBLE: AtomicBool = AtomicBool::new(true);
pub static FLOATING_MODE: AtomicBool = AtomicBool::new(false);
pub static TRACK_OFFSET_MS: AtomicI64 = AtomicI64::new(0);
pub static SEEK_MS: AtomicI64 = AtomicI64::new(-1);
pub static OVERLAY_WIDTH: AtomicI32 = AtomicI32::new(420);
pub static SCALE_PERCENT: AtomicU32 = AtomicU32::new(100);
/// 频谱显示模式：0=无 1=仅纯音乐 2=纯音乐或没找到歌词 3=始终（托盘"显示频谱"）
pub static SPECTRUM_MODE: AtomicU8 = AtomicU8::new(0);
/// 歌词匹配页"使用并记住"后置位：下一轮强制按记忆重取歌词
pub static REFETCH: AtomicBool = AtomicBool::new(false);
/// 高级页"查找歌词"后置位：下一轮复跑匹配诊断写入 netease::MATCH_DIAG
pub static REQUEST_DIAG: AtomicBool = AtomicBool::new(false);
/// Actual taskbar visibility, maintained independently of media/network requests.
pub static TASKBAR_HIDDEN: AtomicBool = AtomicBool::new(true);

// 面板按钮 → 轮询循环下发命令（0=无，1=播放/暂停，2=下一首，3=上一首）
static MEDIA_CMD: AtomicU8 = AtomicU8::new(0);

struct Palette {
    unsung: u32,
    sung: u32,
    dim: u32,
}

const ALPHA_DIM: u32 = 0xCC;
const FONT: &str = crate::fonts::FAMILY;

const POLL_MS: u64 = 300;
const COVER_RETRY_DELAY: Duration = Duration::from_secs(30);
const REPOSITION_EVERY_TICKS: u32 = 8;

fn retain_during_media_gap(gap: &mut Option<Instant>, now: Instant) -> bool {
    now.saturating_duration_since(*gap.get_or_insert(now)) < Duration::from_secs(5)
}

/// 解析设置页的 ARGB/RGB 十六进制颜色；返回 0xRRGGBB 供 Colors 使用。
fn parse_hex_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    let rgb = if s.len() == 8 { &s[2..] } else if s.len() == 6 { s } else { return None };
    u32::from_str_radix(rgb, 16).ok()
}

fn palette(light: bool) -> Palette {
    // 深色任务栏用白色已唱 + 浅灰未唱；浅色任务栏用深色已唱 + 中灰未唱。
    Palette {
        unsung: if light { 0x6E6E6E } else { 0x9A9A9A },
        sung: if light { 0x1A1A1A } else { 0xFFFFFF },
        dim: if light { 0x6E6E6E } else { 0x9A9A9A },
    }
}

fn system_uses_light_theme() -> bool {
    use windows::core::{PCWSTR, HSTRING};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = HSTRING::from("SystemUsesLightTheme");
    let mut value: u32 = 0;
    let mut size = 4u32;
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

#[allow(clippy::enum_variant_names)]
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
    floating_window: Option<WindowHandle<FloatingControlsWindow>>,
    floating_window_bounds: Option<(i32, i32, i32, i32)>,
    floating_grip: Option<WindowHandle<FloatingResizeWindow>>,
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
    pub fn smoke_panel(&mut self, cx: &mut Context<Self>) {
        // Production creates the panel lazily on hover/click. Prepare it before
        // recording the HWND whose reuse this diagnostic verifies.
        self.prepare_panel(cx);
        if let Some(handle) = self.panel {
            let _ = handle.update(cx, |panel, window, _| {
                let hidden = overlay::own_window(crate::PANEL_TITLE).is_some_and(|hwnd|
                    !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) }.as_bool());
                let viewport = window.viewport_size();
                let laid_out = (f32::from(viewport.width) - crate::PANEL_W_PX as f32).abs() <= 1.0
                    && (f32::from(viewport.height) - crate::PANEL_H_PX as f32).abs() <= 1.0;
                eprintln!("[smoke] prewarm_hidden={hidden} viewport={viewport:?}");
                if !hidden || !laid_out || panel.native_visible { std::process::exit(1); }
            });
        }
        cx.spawn(async move |this, cx| {
            // Give the real media path a chance to supply album art; the earlier
            // smoke test ended before its first upload and never checked fade completion.
            for _ in 0..30 {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if this.update(cx, |s, _| s.panel_state.lock().unwrap().cover.is_some()).unwrap_or(false) { break; }
            }
            let original = overlay::own_window(crate::PANEL_TITLE).map(|h| h.0 as isize);
            let mut ok = original.is_some();
            let probe_enabled = std::env::args().any(|a| a == "--probe-panel");
            let rounds = if std::env::args().any(|a| a == "--stress-panel") { 8 } else { 1 };
            let mut probes = Vec::new();
            for (step, wait_ms) in (0..rounds).flat_map(|_| [400, 300, 65, 65, 400, 300, 400, 1300]).enumerate() {
                // Capture first open, reversal after rapid clicks, and reopening a
                // fully hidden window. A frame callback alone cannot prove DWM
                // has put the rendered pixels on screen.
                let probe = if probe_enabled && [0, 4, 6].contains(&(step % 8)) {
                    overlay::window_rect(crate::PANEL_TITLE).map(|(x, y, w, h)| crate::panel_probe::start((x, y, w, h + 52)))
                } else { None };
                let wait_ms = if probe.is_some() { 1500 } else { wait_ms };
                let requested = Instant::now();
                if let Some((signal, worker)) = probe {
                    let _ = signal.send(requested);
                    probes.push(worker);
                }
                let result = this.update(cx, |state, _| {
                    let point = config::peek(|c| (6.0 + c.cover_size / 2.0) * c.scale_percent as f32 / 100.0 * state.device_scale);
                    let sent = overlay::post_cover_click_for_smoke(point.round() as i32, point.round() as i32, step % 8 == 3);
                    (state.panel, !state.panel_open, sent)
                });
                cx.background_executor().timer(Duration::from_millis(wait_ms)).await;
                if let Ok((Some(handle), wanted, sent)) = result {
                    let state = handle.update(cx, |panel, _, _| {
                        (panel.open_requested, panel.native_visible, panel.last_paint, panel.full_presented,
                            panel.presented_opacity, panel.presented_frames, panel.material_phase,
                            panel.state.lock().unwrap().cover.is_some())
                    });
                    let reused = overlay::own_window(crate::PANEL_TITLE).map(|h| h.0 as isize) == original;
                    if let Ok((actual, visible, paint, full, opacity, frames, material, cover)) = state {
                        let first_ms = paint.filter(|p| *p >= requested).map(|p| p.duration_since(requested).as_millis());
                        let complete_ms = full.filter(|p| *p >= requested).map(|p| p.duration_since(requested).as_millis());
                        let complete = !wanted || wait_ms < 300 || complete_ms.is_some_and(|ms| ms < 350);
                        let pass = sent && actual == wanted && reused && complete
                            && (!wanted || (visible && first_ms.is_some_and(|ms| ms < 200)))
                            && (wanted || wait_ms < 300 || !visible);
                        ok &= pass;
                        eprintln!("[smoke] step={step} wanted={wanted} visible={visible} reused={reused} material={material:?} cover={cover} first_ms={first_ms:?} complete_ms={complete_ms:?} opacity={opacity:.3} frames={frames} pass={pass}");
                    } else { ok = false; }
                } else { ok = false; }
            }
            for worker in probes { let _ = worker.join(); }
            eprintln!("[smoke] panel_toggle_result={ok}");
            if !ok { std::process::exit(1); }
            let _ = this.update(cx, |_, cx| cx.quit());
        }).detach();
    }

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
                    view.sync_floating_hover();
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
        let before = titles.each_ref().map(|title| overlay::window_rect(title).expect("floating preview HWND"));
        self.drag = Some(DragState {
            grab_x: 0.0,
            grab_y: 0.0,
            win_x: before[0].0,
            win_y: before[0].1,
        });
        assert!(self.tick_floating_gesture_at(window, cx, 48.0, -24.0, true));
        let moved = titles.each_ref().map(|title| overlay::window_rect(title).expect("moved HWND"));
        for ((x, y, w, h), actual) in before.into_iter().zip(moved) {
            assert_eq!(actual, (x + 48, y - 24, w, h));
        }
        assert!(!self.tick_floating_gesture_at(window, cx, 48.0, -24.0, false));

        self.resize = self.floating_resize_at(100.0, 100.0);
        self.floating_gesture_cursor = None;
        let initial = self.resize.expect("resize gesture");
        let (width, scale) = initial.dimensions_at(70.0, 80.0);
        let bottom = moved[0].1 + moved[0].3;
        assert!(self.tick_floating_gesture_at(window, cx, 70.0, 80.0, true));
        let resized = overlay::window_rect(&titles[0]).expect("resized lyrics HWND");
        let panel = overlay::window_rect(&titles[1]).expect("resized panel HWND");
        let grip = overlay::window_rect(&titles[2]).expect("resized grip HWND");
        assert_eq!(resized.0, moved[0].0);
        assert_eq!(resized.1 + resized.3, bottom);
        assert_eq!(resized.2, (width as f32 * initial.dpi).round() as i32);
        assert_eq!(panel.0, resized.0);
        assert_eq!(panel.2, resized.2);
        assert_eq!(grip.0 + grip.2, resized.0 + resized.2);
        assert_eq!(grip.1, panel.1.min(resized.1));
        assert!(!self.tick_floating_gesture_at(window, cx, 70.0, 80.0, false));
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
        self.close_panel(cx);
        self.close_floating_children(cx);
        self.close_floating_window(cx);
        if let Some(material) = self.floating_material.take() {
            material.hide();
        }
        crate::floating_lock::sync(false, self.device_scale);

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
            let mut previous = Instant::now();
            let mut idle_backoff = false;
            loop {
                let interval = if idle_backoff { 200 } else { 50 };
                cx.background_executor().timer(Duration::from_millis(interval)).await;
                let now = Instant::now();
                if !idle_backoff && now.duration_since(previous) > Duration::from_millis(150) {
                    crate::panel_trace::mark(format_args!("UI heartbeat gap_ms={}", now.duration_since(previous).as_millis()));
                }
                previous = now;
                let Ok(can_backoff) = this.update_in(cx, |state, window, cx| {
                    if state.replaced { return true; }
                    // 第二实例通过命名管道发来的激活请求：打开设置窗口。
                    if crate::single_instance::ACTIVATE_REQ
                        .swap(0, std::sync::atomic::Ordering::SeqCst) != 0
                    {
                        settings::toggle_window(cx);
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
                                netease::fetch_lyrics_for_source(&title, &artist, song_id, &source)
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
                                netease::fetch_lyrics_for_source(&req.title, &req.artist, req.song_id, &req.source)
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
            self.overlay_shown = show;
            self.overlay_pinned = false;
            if show {
                self.device_scale = window.scale_factor();
                // 先完成原生定位再显示：GPUI 新建窗口位于 CW_USEDEFAULT，先显示会在嵌入失败时
                // 露出默认层叠位置的整窗（逐次重建即“阶梯状闪烁”）。定位成功时 place_lyrics 自带显示。
                let _ = self.position_overlay_native();
                if self.overlay_pinned {
                    overlay::set_visible(crate::OVERLAY_TITLE, true);
                }
                self.notify_visible(cx); // Restart frame demand after restoring the taskbar.
            } else {
                crate::spectrum::set_display_demand(false);
                overlay::set_visible(crate::OVERLAY_TITLE, false);
                if let Some(material) = &self.floating_material { material.hide(); }
                self.close_panel(cx);
                self.presentation = Presentation::default();
            }
        }
    }

    fn ui_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replaced { return; }
        self.tick = self.tick.wrapping_add(1);
        self.device_scale = window.scale_factor();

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
                settings::toggle_window(cx);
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

        // 托盘通知队列：本版本无原生气泡 API，写入日志供诊断。
        while let Some(notification) = tray::take_notification() {
            if !tray::show_balloon(&notification.title, &notification.message) {
                crate::log_warn!("notification unavailable: {} - {}", notification.title, notification.message);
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
        if crate::floating_lock::take_embedded_cover_click() {
            if !FLOATING_MODE.load(Ordering::SeqCst)
                && config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover && c.control_panel_trigger_method != "Hover")
            {
                self.toggle_panel(cx);
            }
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
        self.sync_floating_hover();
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
        if self.tick.is_multiple_of(40) {
            self.light_ui = system_uses_light_theme();
            if let Ok(mut shared) = self.panel_state.lock() {
                shared.light_ui = self.light_ui;
            }
            crate::performance::trace_frames(self.track.as_ref().is_some_and(|t| t.playing), self.panel_open, self.fetching);
        }
    }

    fn material_light(&self) -> bool {
        if self.background_mode {
            self.background_foreground.dark_text(self.light_ui)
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
        let generation = self.background_generation;
        cx.spawn(async move |owner, cx| {
            let value = cx.background_executor().spawn(async move {
                crate::adaptive_foreground::sample(region)
            }).await;
            let _ = owner.update(cx, |view, cx| {
                view.background_sampling = false;
                if generation != view.background_generation || !view.can_sample_background()
                    || overlay::window_rect(view.lyrics_title()) != Some(bounds) { return; }
                let was_light = view.material_light();
                view.background_foreground.observe(value, Instant::now(), view.light_ui);
                if was_light != view.material_light() {
                    view.notify_visible(cx);
                }
            });
        }).detach();
    }

    fn is_floating_locked(&self) -> bool {
        self.floating_lock_override.unwrap_or_else(|| config::peek(|cfg| cfg.floating_locked))
    }

    fn sync_floating_lock(&mut self) {
        let global_lock = config::peek(|cfg| cfg.floating_locked);
        if self.last_global_floating_lock != global_lock {
            self.last_global_floating_lock = global_lock;
            self.floating_lock_override = None;
        }
        if crate::floating_lock::take_floating_unlock(self.lyrics_title()) {
            self.floating_lock_override = Some(false);
        }
        crate::floating_lock::sync_for(self.lyrics_title(), self.overlay_shown, self.device_scale,
            Some(self.is_floating_locked()));
    }

    fn sync_floating_hover(&mut self) {
        let enabled = self.overlay_shown && !self.is_floating_locked()
            && config::peek(|c| c.floating_mode && c.enable_floating_control_panel);
        let hovered = enabled && overlay::pointer_over_floating_group(
            &[self.lyrics_title(), &self.floating_title(), &self.floating_grip_title()],
        );
        let now = Instant::now();
        if self.floating_hover != hovered {
            self.floating_hover = hovered;
            self.floating_hover_changed = now;
        }
        if !enabled || (self.drag.is_none() && self.resize.is_none() && self.floating_seek.is_none()
            && now.duration_since(self.floating_hover_changed) >= Duration::from_millis(200))
        {
            let immediate = !enabled || settings::system_reduces_motion();
            let target = if hovered { 1.0 } else { 0.0 };
            self.floating_panel_fade.target(target, 180, Easing::EaseOut, now, immediate);
            let expanded = hovered || self.floating_panel_fade.active(now);
            if self.floating_expanded != expanded {
                self.floating_expanded = expanded;
                self.overlay_pinned = false;
            }
        }
    }

    fn begin_floating_drag(&mut self, cx: &mut Context<Self>) {
        if !self.placement.is_some_and(|placement| placement.floating)
            || self.is_floating_locked() || self.resize.is_some()
        {
            return;
        }
        if let Some((x, y, _, _)) = overlay::window_rect(self.lyrics_title()) {
            let (grab_x, grab_y) = cursor_screen();
            self.drag = Some(DragState { grab_x, grab_y, win_x: x, win_y: y });
            self.start_floating_gesture(cx);
        }
    }

    fn start_floating_gesture(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.lyrics_window else { return; };
        if self.floating_gesture_running { return; }
        self.floating_gesture_running = true;
        self.floating_gesture_cursor = None;
        cx.spawn(async move |_, cx| {
            loop {
                let active = handle.update(cx, |view, window, cx| {
                    let active = view.tick_floating_gesture(window, cx);
                    view.floating_gesture_running = active;
                    active
                }).unwrap_or(false);
                if !active { break; }
                cx.background_executor().timer(Duration::from_millis(8)).await;
            }
        }).detach();
    }

    fn tick_floating_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        if !self.overlay_shown || !FLOATING_MODE.load(Ordering::SeqCst) || self.is_floating_locked() {
            self.drag = None;
            self.resize = None;
            return false;
        }
        let (x, y) = cursor_screen();
        let held = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
        self.tick_floating_gesture_at(window, cx, x, y, held)
    }

    fn tick_floating_gesture_at(&mut self, window: &mut Window, cx: &mut Context<Self>, x: f32, y: f32, held: bool) -> bool {
        if held && self.floating_gesture_cursor == Some((x, y)) {
            return self.drag.is_some() || self.resize.is_some();
        }
        self.floating_gesture_cursor = Some((x, y));
        if let Some(drag) = self.drag {
            self.drag_floating_group(drag.win_x + (x - drag.grab_x).round() as i32,
                drag.win_y + (y - drag.grab_y).round() as i32);
        } else if self.resize.is_some() {
            let old = self.placement;
            let _ = self.position_overlay_native();
            if old != self.placement {
                window.bounds_changed(cx);
                self.sync_floating_composition(cx);
            }
            self.notify_visible(cx);
        } else {
            return false;
        }
        if held { return true; }

        let resize = self.resize.take().map(|gesture| gesture.dimensions_at(x, y));
        self.drag = None;
        let current = overlay::window_rect(self.lyrics_title());
        let home = self.floating_home.as_ref().map(|display| display.id.clone());
        let displays = floating_displays::connected();
        let position = current.and_then(|(x, y, width, height)| {
            floating_displays::display_at(&displays, x + width / 2, y + height / 2)
                .map(|display| floating_displays::Position::capture(display, x, y, width, height))
        });
        config::with(true, |cfg| {
            if let Some((width, scale)) = resize {
                cfg.floating_width = width;
                cfg.set_layout_scale_percent(scale);
            }
            if let (Some(home), Some(position)) = (home, position) {
                cfg.floating_display_positions.insert(home, position);
            } else if self.floating_secondary_title.is_none() {
                cfg.floating_pos = current.map(|(x, y, _, _)| (x, y));
            }
        });
        self.overlay_pinned = false;
        false
    }

    fn drag_floating_group(&mut self, x: i32, y: i32) {
        let Some((old_x, old_y, _, _)) = overlay::window_rect(self.lyrics_title()) else { return; };
        let (dx, dy) = (x - old_x, y - old_y);
        if dx == 0 && dy == 0 { return; }
        let Some(lyrics) = overlay::own_window(self.lyrics_title()) else { return; };
        let handles = [
            Some(lyrics),
            self.floating_window_bounds.and_then(|_| overlay::own_window(&self.floating_title())),
            self.floating_grip_bounds.and_then(|_| overlay::own_window(&self.floating_grip_title())),
            self.floating_material.as_ref().and_then(|material| material.visible_hwnd()),
        ];
        if overlay::translate_floating_group(handles, dx, dy) {
            for bounds in [&mut self.floating_window_bounds, &mut self.floating_grip_bounds].into_iter().flatten() {
                bounds.0 += dx;
                bounds.1 += dy;
            }
            if let Some(material) = &self.floating_material { material.note_translation(dx, dy); }
            if let Some(placement) = &mut self.placement {
                placement.x = x;
                placement.y = y;
            }
        }
    }

    fn sync_floating_seek(&mut self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        let Some(mut seek) = self.floating_seek.take() else { return; };
        if !self.overlay_shown || !self.floating_can_seek || self.is_floating_locked()
            || self.track.as_ref().is_none_or(|track| track.key() != seek.track) { return; }
        let (x, _) = cursor_screen();
        seek.position = seek_position(x - seek.left, seek.width, seek.duration).unwrap_or(seek.position);
        if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0 {
            self.floating_seek = Some(seek);
        } else {
            SEEK_MS.store(seek.position as i64, Ordering::SeqCst);
        }
    }

    /// 定位歌词窗口；若需要退出跨进程嵌入或跨任务栏换宿主，返回目标 `Placement` 请求重建窗口。
    fn position_overlay_native(&mut self) -> Option<Placement> {
        if !self.overlay_shown || self.drag.is_some() { return None; }
        let revision = config::revision();
        let target_gen = overlay::taskbar_target_generation();
        let scale = self.device_scale.max(1.0);
        if self.resize.is_none() && self.overlay_pinned && self.placement.is_some()
            && self.placement_revision == revision && self.placement_target_gen == target_gen
            && self.placement_scale == scale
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
                    desired.floating, self.taskbar_fallback_target == Some(target_gen))
            };
            match placed {
                overlay::PlaceResult::Placed | overlay::PlaceResult::TaskbarFallback => {
                    self.taskbar_fallback_target = (placed == overlay::PlaceResult::TaskbarFallback).then_some(target_gen);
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
                *smtc::ACTIVE_TRACK.lock().unwrap() = Some(smtc::ActiveTrack {
                    title: track.title.clone(), artist: track.artist.clone(), source: track.source.clone(),
                    duration_ms: track.duration_ms.unwrap_or(0),
                    lyric_source: self.lyric_source.clone(),
                });
                let song_changed = self.track.as_ref().is_none_or(|old| old.key() != track.key() || old.source != track.source);
                let key = format!("{}|{}|{}", track.key(), track.source, config::revision());
                {
                    let mut shared = self.panel_state.lock().unwrap();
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
                    let track = self.track.as_ref().expect("just set").clone();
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
                *smtc::ACTIVE_TRACK.lock().unwrap() = None;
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
                    let mut shared = self.panel_state.lock().unwrap();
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
            if let Some(active) = smtc::ACTIVE_TRACK.lock().unwrap().as_mut() {active.lyric_source = source;}
        }
        self.fetching = false;
        self.fetching_since = None;
        self.notify_visible(cx);
    }

    fn release_retired_covers(&mut self, window: &mut Window) {
        for image in self.retired_covers.drain(..) { let _ = window.drop_image(image); }
    }

    fn desired_cover_spec(&self) -> Option<CoverSpec> {
        if self.track.is_none() { return None; }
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
            self.panel_state.lock().unwrap().cover = None;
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
        if !matches!(released, Ok(false)) { self.panel = None; }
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
        let _span = crate::panel_trace::Span::new("toggle panel");
        if !self.overlay_shown || !config::peek(|c| c.enable_control_panel) { return; }
        if crate::panel_trace::enabled() && !self.panel_open && std::env::args().any(|a| a == "--capture-panel-clicks") {
            if let Some((x, y, w, h)) = overlay::window_rect(crate::PANEL_TITLE) {
                let (signal, _) = crate::panel_probe::start((x, y, w, h));
                let _ = signal.send(Instant::now());
            }
        }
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
                panel.set_open(wanted, cx);
            }) {
                Ok(()) => self.panel_open = wanted,
                Err(_) => { self.panel = None; self.panel_open = false; self.panel_opened_at = None; }
            }
        }
        self.notify_visible(cx);
    }

    /// Floating controls live in the same card, below the lyric viewport.
    fn refresh_floating_displays(&mut self, cx: &mut Context<Self>) {
        if !FLOATING_MODE.load(Ordering::SeqCst) {
            self.close_floating_children(cx);
            self.floating_home = None;
            self.floating_topology_revision = None;
            return;
        }
        let revision = config::revision();
        if self.floating_topology_revision == Some(revision) && !self.tick.is_multiple_of(20) {
            return;
        }
        self.floating_topology_revision = Some(revision);
        let displays = Arc::new(floating_displays::connected());
        let selected = config::peek(|cfg| cfg.selected_displays_only().then(|| cfg.selected_display_ids.clone()));
        let targets = floating_displays::targets(&displays, selected.as_deref());
        let primary = targets.first().map(|display| (*display).clone());
        if self.floating_home != primary || *self.floating_displays != *displays {
            self.overlay_pinned = false;
        }
        self.floating_home = primary;
        let secondary = &targets[targets.len().min(1)..];
        self.floating_children.retain(|id, handle| {
            if secondary.iter().any(|display| display.id == *id) { return true; }
            let _ = handle.update(cx, |child, window, cx| {
                child.close_floating_window(cx);
                crate::floating_lock::release(child.lyrics_title());
                overlay::retire_window(child.lyrics_title());
                window.remove_window();
            });
            false
        });
        for display in secondary.iter().copied() {
            if self.floating_children.contains_key(&display.id) { continue; }
            let mut child = Self::new();
            child.floating_secondary_title = Some(format!("{}-{}", crate::OVERLAY_TITLE, display.id));
            child.floating_home = Some(display.clone());
            child.floating_displays = displays.clone();
            self.copy_floating_snapshot(&mut child);
            let title = child.lyrics_title().to_owned();
            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(display.work.left as f32 + 60.0), px(display.work.top as f32 + 60.0)),
                    size(px(420.0), px(44.0)),
                ))),
                titlebar: Some(TitlebarOptions { title: Some(title.into()), appears_transparent: true, ..Default::default() }),
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_movable: false,
                is_resizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            if let Ok(handle) = cx.open_window(opts, |_, cx| cx.new(|_| child)) {
                self.floating_children.insert(display.id.clone(), handle);
            }
        }
        self.floating_displays = displays;
    }

    fn resolve_floating_position(&self, bounds: &mut Placement) -> (windows::Win32::Foundation::RECT, windows::Win32::Foundation::RECT) {
        let legacy_position = config::peek(|cfg| cfg.floating_pos);
        if let Some(home) = &self.floating_home {
            let stored = config::peek(|cfg| cfg.floating_display_positions.get(&home.id).cloned());
            if let Some(position) = stored {
                let display = self.floating_displays.iter()
                    .find(|display| display.id.eq_ignore_ascii_case(&position.display_id)).unwrap_or(home);
                (bounds.x, bounds.y) = position.restore(display, bounds.width, bounds.height);
                return (display.screen, display.work);
            }
            if legacy_position.is_none() || self.floating_secondary_title.is_some() || !home.primary {
                bounds.x = home.work.left + (home.work.right - home.work.left - bounds.width).max(0) / 2;
                bounds.y = home.work.bottom - bounds.height - (48.0 * self.device_scale).round() as i32;
                return (home.work, home.work);
            }
        }
        let work = overlay::work_area_at(bounds.x, bounds.y);
        (work, work)
    }

    fn copy_floating_snapshot(&self, child: &mut Self) {
        child.track = self.track.clone();
        child.lyrics = self.lyrics.clone();
        child.lyric_source.clone_from(&self.lyric_source);
        child.pure_music = self.pure_music;
        child.fetching = self.fetching;
        child.fetching_since = self.fetching_since;
        child.light_ui = self.light_ui;
        child.floating_can_seek = self.floating_can_seek;
        child.track_offset_ms = self.track_offset_ms;
        let cover_changed = match (&child.cover, &self.cover) {
            (Some(child), Some(main)) => !Arc::ptr_eq(child, main),
            (None, None) => false,
            _ => true,
        };
        if cover_changed {
            if let Some(retired) = child.cover.take() {
                child.retired_covers.push(retired);
            }
            child.cover = self.cover.clone();
        }
    }

    fn tick_floating_children(&self, cx: &mut Context<Self>) {
        let revision = config::revision();
        for (id, handle) in &self.floating_children {
            let Some(display) = self.floating_displays.iter().find(|display| display.id == *id) else { continue; };
            let _ = handle.update(cx, |child, window, cx| {
                child.lyrics_window = Some(*handle);
                child.device_scale = window.scale_factor();
                if child.floating_home.as_ref() != Some(display) || *child.floating_displays != *self.floating_displays {
                    child.overlay_pinned = false;
                    child.floating_home = Some(display.clone());
                    child.floating_displays = self.floating_displays.clone();
                }
                self.copy_floating_snapshot(child);
                let show = self.overlay_shown;
                let changed = child.overlay_shown != show;
                child.overlay_shown = show;
                if changed { child.overlay_pinned = false; }
                #[cfg(debug_assertions)]
                let forced = std::env::args().any(|arg| arg == "--preview-floating")
                    && std::env::var_os("TL_PREVIEW_FLOATING_EXPANDED").is_some();
                #[cfg(not(debug_assertions))]
                let forced = false;
                if forced {
                    child.floating_expanded = true;
                    child.floating_panel_fade = Motion::new(1.0);
                } else {
                    child.sync_floating_hover();
                }
                child.sync_floating_seek();
                if show {
                    let old = child.placement;
                    if !child.floating_gesture_running {
                        let _ = child.position_overlay_native();
                    }
                    if child.placement != old { window.bounds_changed(cx); }
                    if !child.floating_gesture_running { child.apply_floating_layer(); }
                    child.notify_visible(cx);
                }
                if changed && !show { overlay::set_visible(child.lyrics_title(), false); }
                child.sync_floating_lock();
                child.config_revision = revision;
                child.sync_background_foreground(cx);
                child.sync_floating_composition(cx);
                child.release_retired_covers(window);
            });
        }
    }

    fn close_floating_children(&mut self, cx: &mut Context<Self>) {
        for (_, handle) in std::mem::take(&mut self.floating_children) {
            let _ = handle.update(cx, |child, window, cx| {
                child.close_floating_window(cx);
                crate::floating_lock::release(child.lyrics_title());
                overlay::retire_window(child.lyrics_title());
                window.remove_window();
            });
        }
    }

    fn apply_floating_layer(&self) {
        use config::FloatingWindowLayer;
        let layer = config::peek(config::Config::floating_layer);
        overlay::apply_topmost_policy(self.lyrics_title(),
            layer != FloatingWindowLayer::Fullscreen && overlay::fullscreen_app_on_monitor_of(self.lyrics_title()),
            layer == FloatingWindowLayer::Desktop);
    }

    fn lyrics_title(&self) -> &str {
        self.floating_secondary_title.as_deref().unwrap_or(crate::OVERLAY_TITLE)
    }

    fn floating_title(&self) -> String {
        format!("{}-floating-controls", self.lyrics_title())
    }

    fn floating_grip_title(&self) -> String {
        format!("{}-resize-grip", self.lyrics_title())
    }

    fn close_floating_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.floating_grip.take() {
            overlay::retire_window(&self.floating_grip_title());
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        self.floating_grip_bounds = None;
        if let Some(handle) = self.floating_window.take() {
            overlay::retire_window(&self.floating_title());
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        self.floating_window_bounds = None;
    }

    fn sync_floating_composition(&mut self, cx: &mut Context<Self>) {
        use windows::Win32::Foundation::RECT;
        let floating = self.overlay_shown && FLOATING_MODE.load(Ordering::SeqCst);
        let persistent_background = config::peek(|cfg| cfg.show_floating_background);
        let panel_height = self.floating_panel_height;
        let show_panel = self.floating_expanded && panel_height > 0;
        let active = floating && (show_panel || persistent_background);
        let Some((x, y, width, height)) = active.then(|| overlay::window_rect(self.lyrics_title())).flatten() else {
            self.close_floating_window(cx);
            if !floating {
                self.floating_material.take();
            } else if let Some(material) = &self.floating_material {
                material.hide();
            }
            if std::mem::replace(&mut self.floating_material_ready, false) {
                self.notify_visible(cx);
            }
            return;
        };
        let panel_y = if self.floating_panel_above { y - panel_height } else { y + height };
        let target = (x, panel_y, width, panel_height);
        let opacity = self.floating_panel_fade.value(Instant::now());
        let material_opacity = if persistent_background { 1.0 } else { opacity };
        let scale = self.device_scale.max(1.0);
        let material_light = self.material_light();
        let Some(owner) = overlay::own_window(self.lyrics_title()) else { return; };
        if !show_panel {
            self.close_floating_window(cx);
        } else {
            let title = self.floating_title();
            if self.floating_window.is_none() {
                let source = cx.weak_entity();
                let opts = floating_companion_options(&title, target, scale);
                let data = FloatingControlsData::from_overlay(self);
                self.floating_window = cx.open_window(opts, |_, cx| cx.new(|_| FloatingControlsWindow { source, data })).ok();
            }
            if let Some(handle) = self.floating_window {
                if self.floating_window_bounds != Some(target) {
                    if overlay::position_floating_companion(&title, target).is_some() {
                        let first = self.floating_window_bounds.is_none();
                        self.floating_window_bounds = Some(target);
                        let _ = handle.update(cx, |_, window, cx| window.bounds_changed(cx));
                        if first { overlay::set_visible(&title, true); }
                    }
                }
                if let Some(controls) = overlay::own_window(&title) {
                    overlay::order_floating_controls(controls, owner);
                }
                let data = FloatingControlsData::from_overlay(self);
                if handle.update(cx, |controls, _, cx| {
                    controls.data = data;
                    cx.notify();
                }).is_err() {
                    self.floating_window = None;
                    self.floating_window_bounds = None;
                }
            }
        }

        if self.floating_material.is_none() && !self.floating_material_unavailable {
            match crate::material::Material::new(material_light, true, scale) {
                Ok(material) => self.floating_material = Some(material),
                Err(error) => {
                    self.floating_material_unavailable = true;
                    crate::log_warn!("Floating composition unavailable: {error}");
                }
            }
        }
        let panel_present = self.floating_window_bounds.is_some();
        let rect = RECT {
            left: x,
            top: if panel_present { y.min(panel_y) } else { y },
            right: x + width,
            bottom: if panel_present { (y + height).max(panel_y + panel_height) } else { y + height },
        };
        if panel_present {
            let extent = (24.0 * scale).round() as i32;
            let grip = (rect.right - extent, rect.top, extent, extent);
            let anchor = overlay::own_window(&self.floating_title()).unwrap_or(owner);
            self.sync_floating_grip(grip, anchor, cx);
        }
        let ready = self.floating_material.as_ref().is_some_and(|material| {
            material.configure(material_light, true).is_ok()
                && material.update_bounds(owner, rect, material_opacity, scale).is_ok()
        });
        if self.floating_material_ready != ready {
            self.floating_material_ready = ready;
            self.notify_visible(cx);
        }
    }

    fn sync_floating_grip(&mut self, bounds: (i32, i32, i32, i32), anchor: windows::Win32::Foundation::HWND, cx: &mut Context<Self>) {
        let title = self.floating_grip_title();
        let light = self.material_light();
        if self.floating_grip.is_none() {
            let source = cx.weak_entity();
            let opts = floating_companion_options(&title, bounds, self.device_scale.max(1.0));
            self.floating_grip = cx.open_window(opts, |_, cx| cx.new(|_| FloatingResizeWindow { source, light, hovered: false, dragging: false })).ok();
        }
        if let Some(handle) = self.floating_grip {
            if self.floating_grip_bounds != Some(bounds) && overlay::position_floating_companion(&title, bounds).is_some() {
                let first = self.floating_grip_bounds.is_none();
                self.floating_grip_bounds = Some(bounds);
                let _ = handle.update(cx, |_, window, cx| window.bounds_changed(cx));
                if first { overlay::set_visible(&title, true); }
            }
            if let Some(grip) = overlay::own_window(&title) {
                overlay::order_floating_controls(grip, anchor);
            }
            if handle.update(cx, |view, _, cx| {
                let dragging = self.resize.is_some();
                if view.light != light || view.dragging != dragging {
                    view.light = light;
                    view.dragging = dragging;
                    cx.notify();
                }
            }).is_err() {
                self.floating_grip = None;
                self.floating_grip_bounds = None;
            }
        }
    }

    fn begin_floating_resize(&mut self, cx: &mut Context<Self>) {
        if self.drag.is_some() { return; }
        let (start_x, start_y) = cursor_screen();
        self.resize = self.floating_resize_at(start_x, start_y);
        if self.resize.is_some() { self.start_floating_gesture(cx); }
    }

    fn floating_resize_at(&self, start_x: f32, start_y: f32) -> Option<FloatingResize> {
        let (x, y, width, height) = overlay::window_rect(self.lyrics_title())?;
        let dpi = self.device_scale.max(1.0);
        let display = floating_displays::display_at(&self.floating_displays, x + width / 2, y + height / 2);
        let display_bounds = display.map_or_else(|| overlay::work_area_at(x, y), |display| display.screen);
        Some(config::peek(|c| FloatingResize {
            start_x, start_y, dpi, display_bounds,
            visible_width: (width as f32 / dpi).round() as i32,
            width: c.floating_width, scale: c.layout_scale_percent(),
            anchor_x: x, anchor_bottom: y + height,
            panel_above: self.floating_panel_above,
        }))
    }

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

impl Render for LyricOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::performance::record_frame();
        self.frame_generation = self.frame_generation.wrapping_add(1);
        self.release_retired_covers(window);
        self.device_scale = window.scale_factor();
        let floating = FLOATING_MODE.load(Ordering::SeqCst);
        let locked = floating && self.is_floating_locked();
        let floating_controls = floating && !locked && self.floating_expanded
            && config::peek(|c| c.enable_floating_control_panel);
        if !LYRICS_VISIBLE.load(Ordering::SeqCst) || TASKBAR_HIDDEN.load(Ordering::SeqCst) {
            return gpui::div().into_any_element();
        }
        let material_opacity = if config::peek(|c| c.show_floating_background) { 1.0 }
            else { self.floating_panel_fade.value(Instant::now()) };
        let needs_floating_material = floating && (floating_controls || material_opacity > 0.0);
        let material_visible = self.floating_material_ready;
        // 设置页字体字重/自定义前景色落到呈现层。
        let (weight_name, color_mode, custom_color) = config::peek(|c| {
            (c.font_weight.clone(), c.foreground_color_mode.clone(), c.foreground_color.clone())
        });
        let weight = match weight_name.as_str() {
            "Light" => FontWeight::Light,
            "Normal" | "Regular" => FontWeight::Regular,
            "Medium" => FontWeight::Medium,
            "SemiBold" => FontWeight::SemiBold,
            _ => FontWeight::Bold,
        };
        let _ = crate::fonts::ensure_weight(cx, weight);
        Colors::set_font_weight(weight);
        let light_background = match color_mode.as_str() {
            "Light" => false,
            "Dark" => true,
            "Background" => self.material_light(),
            _ => self.light_ui,
        };
        let mut pal = palette(light_background);
        if color_mode.eq_ignore_ascii_case("Custom") {
            if let Some(rgb) = parse_hex_color(&custom_color) {
                pal.sung = rgb;
                let background: u32 = if light_background { 0xFFFFFF } else { 0 };
                let channel = |shift: u32| (((rgb >> shift) & 255) * 3_u32 + ((background >> shift) & 255)) / 4_u32;
                let dim = (channel(16) << 16) | (channel(8) << 8) | channel(0);
                pal.unsung = dim;
                pal.dim = dim;
            }
        }
        let track = self.track.clone();
        let lyrics = self.lyrics.clone();
        let scale = self.resize.map_or_else(
            || SCALE_PERCENT.load(Ordering::SeqCst),
            |resize| {
                let (x, y) = self.floating_gesture_cursor.unwrap_or((resize.start_x, resize.start_y));
                resize.dimensions_at(x, y).1
            },
        ) as f32 / 100.0;
        // 尺寸全部来自"高级尺寸调整"基础值 × 整体缩放（对齐原版）
        let (cover_base, gap_base, radius_base, show_cover, single_line) = config::peek(|c| {
            (
                c.cover_size.clamp(12.0, 200.0),
                c.cover_gap.clamp(0.0, 240.0),
                c.cover_radius.clamp(0.0, 100.0),
                c.show_cover,
                c.single_line,
            )
        });
        let cover_px = px(cover_base * scale);
        let content_height = f32::from(window.viewport_size().height);
        let lyric_height = content_height.max(1.0);
        let gap_px = gap_base * scale;
        let radius_px = radius_base.min(cover_base / 2.0) * scale;
        let now = Instant::now();
        let cover_progress = self.cover_changed.map(|start| {
            (now.duration_since(start).as_secs_f32() / 0.44).min(1.0)
        }).unwrap_or(if self.previous_cover.is_some() { 0.0 } else { 1.0 });
        let cover_progress = if cx.reduce_motion() { 1.0 } else { cover_progress };
        if cover_progress >= 1.0 {
            if let Some(old) = self.previous_cover.take() { self.retired_covers.push(old); }
            self.cover_changed = None;
        }
        self.release_retired_covers(window);
        let highlighted = self.cover_hovered || self.panel_open || (locked && crate::floating_lock::hovered_for(self.lyrics_title()));
        self.cover_mask.target(if highlighted { 1.0 } else { 0.0 },
            if highlighted { 200 } else { 180 }, Easing::Linear, now, cx.reduce_motion());
        self.cover_icon.target(if self.cover_pressed { 0.9 } else if highlighted { 1.0 } else { 0.92 },
            150, Easing::EaseOut, now, cx.reduce_motion());
        let mask_opacity = self.cover_mask.value(now);
        let icon_scale = self.cover_icon.value(now);

        // 封面：方形，点击开关控制面板；show_cover=false 时整列隐藏
        let mut cover_cell = gpui::div()
            .id("overlay-cover")
            .relative()
            .flex_none()
            .w(cover_px)
            .h(cover_px)
            .mt(px(overlay::cover_vertical_offset(lyric_height, cover_base * scale)))
            .ml(px(6.0 * scale))
            .mr(px(gap_px))
            .rounded(px(radius_px))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.cover_hovered = *hovered;
                if *hovered && !FLOATING_MODE.load(Ordering::SeqCst)
                    && config::peek(|c| c.enable_control_panel && c.control_panel_trigger_cover) { this.prepare_panel(cx); }
                if *hovered && !FLOATING_MODE.load(Ordering::SeqCst)
                    && config::peek(|c| c.control_panel_trigger_cover && c.control_panel_trigger_method == "Hover")
                    && !this.panel_open { this.toggle_panel(cx); }
                if !hovered { this.cover_pressed = false; }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    this.cover_pressed = true;
                    if FLOATING_MODE.load(Ordering::SeqCst) {
                        this.floating_lock_override = Some(!this.is_floating_locked());
                        this.floating_expanded = false;
                        this.drag = None;
                        this.placement = None;
                        this.notify_visible(cx);
                    } else if config::peek(|c| c.control_panel_trigger_cover && c.control_panel_trigger_method != "Hover") {
                        this.toggle_panel(cx);
                    }
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.cover_pressed = false;
                cx.notify();
            }));
        if let Some(img) = &self.cover {
            cover_cell = cover_cell.child(gpui::img(img.clone()).w(cover_px).h(cover_px).opacity(cover_progress));
        } else {
            // 仅在曲目确实无封面时回退为播放器图标；封面加载中保持音符占位，避免闪现播放器图标。
            let cover_loading = self.pending_cover.is_some()
                || self.pending_local_cover.is_some()
                || track.as_ref().is_some_and(|t| t.thumb.is_some());
            let fallback_asset = if cover_loading {
                None
            } else {
                track
                    .as_ref()
                    .map(|t| crate::icons::player_icon_asset(&t.source))
                    .filter(|asset| asset.ends_with(".png"))
            };
            if let Some(asset) = fallback_asset {
                cover_cell = cover_cell.child(
                    gpui::img(asset)
                        .w(cover_px)
                        .h(cover_px)
                        .rounded(px(radius_px))
                        .opacity(cover_progress),
                );
            } else {
                cover_cell = cover_cell.child(
                    gpui::svg()
                        .path("note.svg")
                        .size(px(20.0 * scale))
                        .opacity(cover_progress)
                        .text_color(rgba(pal.dim << 8 | ALPHA_DIM)),
                );
            }
        }
        if let Some(img) = &self.previous_cover {
            cover_cell = cover_cell.child(gpui::img(img.clone()).absolute().inset_0()
                .w(cover_px).h(cover_px).opacity(1.0 - cover_progress));
        }

        cover_cell = cover_cell.child(
            gpui::div().absolute().inset_0().rounded(px(radius_px))
                .bg(rgba(0x000000A8)).opacity(mask_opacity)
                .flex().items_center().justify_center()
                .child(gpui::svg().path(if floating { if locked { "lock.svg" } else { "unlock.svg" } } else { "cover-panel.svg" })
                    .size(px(19.0_f32.min(cover_base * 0.58) * scale * icon_scale))
                    .text_color(rgb(0xFFFFFF))),
        );

        let position = track.as_ref().map(|t| t.effective_position_ms()
            .saturating_add_signed(self.track_offset_ms)).unwrap_or(0);
        let mut frame = if let (Some(track), Some(lyrics)) = (track.as_ref(), lyrics.as_ref()) {
            if self.pure_music {
                Frame::placeholder("纯音乐".into())
            } else if let Some(index) = lyrics.index_at(position) {
                let line = &lyrics.lines[index];
                let next = lyrics.lines.get(index + 1);
                // 单行模式副行留空（行高占位不变，对齐原版 singleLineLyrics）
                let secondary = if SHOW_TRANSLATION.load(Ordering::SeqCst) && !single_line {
                    line.translation.clone()
                        .or_else(|| next.map(|next| plain_text(&next.words)))
                        .unwrap_or_default()
                } else { String::new() };
                Frame {
                    song: track.key(),
                    line: line.clone(),
                    next_start: next.map(|line| line.start_ms),
                    translated: line.translation.is_some() && SHOW_TRANSLATION.load(Ordering::SeqCst),
                    secondary,
                    scan: lyrics.word_level && WORD_SCAN_ON.load(Ordering::SeqCst),
                    position_ms: position,
                }
            } else {
                Frame::placeholder(lyrics.lines.first().map(|line| plain_text(&line.words)).unwrap_or_else(|| "…".into()))
            }
        } else {
            Frame::placeholder(match track.as_ref() {
                Some(t) if self.fetching => format!("{} - {}　·　找歌词中", t.title, t.artist),
                Some(t) => format!("{} - {}　·　暂无歌词", t.title, t.artist),
                None => "等待播放…".into(),
            })
        };
        let policy = config::peek(|c| c.lyric_policy);
        let fallback = policy.and_then(|p| p.resolve(self.fetching, self.pure_music, lyrics.is_some())).unwrap_or(255);
        if fallback != 255 {
            frame = Frame::placeholder(match fallback {
                0 => if self.fetching { "正在检索歌词…" } else if self.pure_music { "纯音乐" } else { "暂未找到歌词" }.into(),
                2 => track.as_ref().map(|t| format!("{} - {}", t.title, t.artist)).unwrap_or_else(|| "等待播放…".into()),
                _ => String::new(),
            });
        }
        let scanning = frame.scan;
        let next_line_ms = frame.next_start.map(|next| next.saturating_sub(frame.position_ms));
        let now = std::time::Instant::now();
        self.presentation.update(frame, now);
        let moving = self.presentation.animating(now) || self.cover_mask.active(now)
            || self.cover_icon.active(now) || self.cover_changed.is_some();
        // 频谱背景层（画在文字下层——gpui 后画的子元素在上，故先放频谱）
        let mut lyrics_col = gpui::div()
            .id("overlay-lyrics")
            .flex_1()
            .min_w_0()
            .h_full()
            .pl_1()
            .overflow_hidden()
            .relative();
        // 托盘"显示频谱"四档门控
        let mode = SPECTRUM_MODE.load(Ordering::SeqCst);
        let spectrum_on = if policy.is_some() { fallback == 1 } else { match mode {
            3 => true,
            1 | 2 => {
                let has_lyrics = lyrics.is_some() && !self.pure_music;
                if mode == 1 {
                    self.pure_music
                } else {
                    self.pure_music || !has_lyrics
                }
            }
            _ => false,
        }};
        if self.floating_secondary_title.is_none() {
            crate::spectrum::set_display_demand(spectrum_on && self.overlay_shown);
        }
        let playing = track.as_ref().is_some_and(|t| t.playing);
        let scrolling = self.presentation.is_scrolling();
        // 频谱只在有可见信号时才需要 30 帧；静音时回到歌词自身的调度。
        let spectrum_active = spectrum_on && crate::spectrum::has_signal();
        let cadence = if (spectrum_active || scrolling) && playing && !moving && !scanning { Some(Duration::from_millis(33)) }
            else if !moving && !scanning && playing && !floating_controls {
                // Timed LRC needs a frame at the next line, metadata needs none.
                next_line_ms.map(|ms| Duration::from_millis(ms.clamp(1, 1000)))
            } else { crate::performance::lyric_frame_interval(moving, scanning, playing) };
        // A static lyric may have no next frame to notice newly arriving audio.
        // While silent, check at 4 Hz instead of indefinitely running at 30 Hz.
        let cadence = if spectrum_on && playing && !spectrum_active {
            let signal_check = Duration::from_millis(250);
            Some(cadence.map_or(signal_check, |interval| interval.min(signal_check)))
        } else {
            cadence
        };
        if LYRICS_VISIBLE.load(Ordering::SeqCst) && !TASKBAR_HIDDEN.load(Ordering::SeqCst) {
            if let Some(interval) = cadence { self.schedule_frame(interval, cx); }
        }
        if spectrum_on {
            let bars = crate::spectrum::bars();
            if !bars.is_empty() {
                let (min_h, range, opacity) = crate::spectrum::bar_style();
                let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
                let dim_alpha = ((if light_background { 0x2B2B2Bu32 } else { 0xFFFFFFu32 }) << 8) | alpha;
                let mut strip = gpui::div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w_full()
                    .h(px(48.0 * scale))
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(1.0));
                for v in bars {
                    let bar_h = px((min_h + v * range) * scale);
                    strip = strip.child(
                        gpui::div()
                            .flex_1()
                            .min_w_0()
                            .h(bar_h)
                            .rounded_t(px(1.0))
                            .bg(rgba(dim_alpha)),
                    );
                }
                lyrics_col = lyrics_col.child(strip);
            }
        }

        lyrics_col = lyrics_col.child(self.presentation.element(Colors {
            base: pal.unsung, sung: pal.sung, secondary: pal.dim,
        }.with_font_weight(weight), scale, now));

        if !floating && config::peek(|c| c.control_panel_trigger_lyrics) {
            lyrics_col = lyrics_col
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.lyrics_hovered = *hovered;
                    if *hovered && config::peek(|c| c.control_panel_trigger_method == "Hover") && !this.panel_open { this.toggle_panel(cx); }
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    if config::peek(|c| c.control_panel_trigger_method != "Hover") { this.toggle_panel(cx); }
                }));
        }
        let mut root = gpui::div()
            .when(!floating, |root| root.on_mouse_up(MouseButton::Right, |_, _, _| overlay::show_taskbar_context_menu()))
            .flex()
            .flex_row()
            .overflow_hidden()
            .h(px(lyric_height))
            .w_full();

        // 歌词窗口背景与边框（设置页"歌词背景与边框"，对齐原版 showBackground/showBorder）
        let (bg_on, bg_opacity, border_on) = config::peek(|c| {
            (c.show_background, c.background_opacity.clamp(0.0, 1.0), c.show_border)
        });
        if bg_on {
            // 明暗主题自适应底色（浅色任务栏配浅底、深色配深底），透明度按配置
            let base = if self.light_ui { 0xF5F5F5u32 } else { 0x1C1C1C };
            root = root.bg(rgba(
                (base << 8) | (bg_opacity * 255.0).round() as u32,
            ));
        }
        if border_on {
            let border = if self.light_ui { 0x00000026 } else { 0xFFFFFF33 };
            root = root
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(border));
        }
        let cover_right = config::peek(|c| c.appearance.cover_position == "Right");
        let row = if show_cover {
            if cover_right { root.child(lyrics_col).child(cover_cell) } else { root.child(cover_cell).child(lyrics_col) }
        } else { root.child(lyrics_col) };
        let card = gpui::div().id("floating-card").relative().flex().flex_col().size_full().overflow_hidden()
            .when(floating && !locked, |card| card.bg(rgba(0x00000001)))
            .when(needs_floating_material && !material_visible, |card| {
                let base = if self.material_light() { 0xF1F1F1 } else { 0x202124 };
                let alpha = config::peek(|c| c.floating_panel_opacity.clamp(0.0, 1.0));
                card.rounded(px(12.0)).bg(rgba((base << 8) | (255.0 * alpha * material_opacity).round() as u32))
            });
        card.child(row).into_any_element()
    }
}

struct FloatingControlsData {
    title: String,
    track: Option<smtc::TrackSnapshot>,
    narrow: bool,
    light: bool,
    can_seek: bool,
    seek_position: Option<u64>,
    seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    opacity: f32,
    material: bool,
}

impl FloatingControlsData {
    fn from_overlay(owner: &LyricOverlay) -> Self {
        Self {
            title: owner.floating_title(),
            track: owner.track.clone(),
            narrow: owner.placement.is_some_and(|rect| rect.width as f32 / owner.device_scale.max(1.0) < 220.0),
            light: owner.material_light(),
            can_seek: owner.floating_can_seek,
            seek_position: owner.floating_seek.as_ref().map(|seek| seek.position),
            seek_bounds: owner.floating_seek_bounds.clone(),
            opacity: owner.floating_panel_fade.value(Instant::now()),
            material: owner.floating_material_ready,
        }
    }
}

struct FloatingControlsWindow {
    source: gpui::WeakEntity<LyricOverlay>,
    data: FloatingControlsData,
}

impl FloatingControlsWindow {
    fn controls(&self, height: f32) -> gpui::AnyElement {
        let track = self.data.track.as_ref();
        let narrow = self.data.narrow;
        let (text, subtle, button, button_text, track_color) = if self.data.light {
            (0x1C1D20, 0x626771, 0x292D34, 0xFFFFFF, 0xBABC_C0)
        } else {
            (0xF6F7F8, 0xA9ADB5, 0xEEF1F5, 0x202124, 0x6265_6A)
        };
        let playing = track.is_some_and(|t| t.playing);
        let mut buttons = gpui::div().flex().items_center().justify_center().gap(px(if narrow { 4.0 } else { 6.0 }));
        for (cmd, glyph, label) in [
            (3, "prev.svg", "上一曲"),
            (1, if playing { "pause.svg" } else { "play.svg" }, if playing { "暂停" } else { "播放" }),
            (2, "next.svg", "下一曲"),
        ] {
            let width = if narrow { if cmd == 1 { 28.0 } else { 20.0 } }
                else if cmd == 1 { 36.0 } else { 32.0 };
            buttons = buttons.child(gpui::div().id(format!("floating-media-{cmd}"))
                .w(px(width)).h(px(if narrow { 28.0 } else { 36.0 }))
                .role(gpui::Role::Button).aria_label(crate::i18n::text(label))
                .rounded_full().flex().items_center().justify_center()
                .bg(rgba(if cmd == 1 { (button << 8) | 0xFF } else { 0 }))
                .when(track.is_some(), |button| button.cursor_pointer()
                    .on_click(move |_, _, _| { MEDIA_CMD.store(cmd, Ordering::SeqCst); }))
                .child(gpui::svg().path(glyph).size(px(22.0))
                    .text_color(rgb(if cmd == 1 { button_text } else { text }))));
        }

        let duration = track.and_then(|t| t.duration_ms).unwrap_or(0);
        let can_seek = duration > 0 && self.data.can_seek;
        let position = self.data.seek_position
            .or_else(|| track.map(|t| t.effective_position_ms())).unwrap_or(0);
        let fraction = if duration > 0 { (position as f32 / duration as f32).clamp(0.0, 1.0) } else { 0.0 };
        let source = self.source.clone();
        let panel_title = self.data.title.clone();
        let read = self.data.seek_bounds.clone();
        let sink = read.clone();
        let seek = gpui::div().id("floating-seek").w_full().h(px(16.0)).flex_none()
            .when(can_seek, |seek| seek.cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                    let Some(bounds) = read.get() else { return; };
                    let Some(position) = seek_position(f32::from(ev.position.x - bounds.origin.x), f32::from(bounds.size.width), duration) else { return; };
                    let Some((x, _, _, _)) = overlay::window_rect(&panel_title) else { return; };
                    let _ = source.update(cx, |owner, cx| {
                        let Some(track) = owner.track.as_ref() else { return; };
                        let dpi = owner.device_scale.max(1.0);
                        owner.floating_seek = Some(FloatingSeek {
                            track: track.key(),
                            left: x as f32 + f32::from(bounds.origin.x) * dpi,
                            width: f32::from(bounds.size.width) * dpi,
                            duration,
                            position,
                        });
                        owner.notify_visible(cx);
                    });
                }))
            .child(gpui::canvas(move |bounds, _, _| sink.set(Some(bounds)), move |bounds, _, window, _| {
                let width = f32::from(bounds.size.width);
                let y = bounds.origin.y + (bounds.size.height - px(3.0)) / 2.0;
                let bar = Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(3.0)));
                window.paint_quad(gpui::fill(bar, rgb(track_color)).corner_radii(px(1.5)));
                if can_seek {
                    window.paint_quad(gpui::fill(Bounds::new(bar.origin, size(px(width * fraction), px(3.0))), rgb(text)).corner_radii(px(1.5)));
                    window.paint_quad(gpui::fill(Bounds::new(
                        point(bounds.origin.x + px((width - 12.0).max(0.0) * fraction), y - px(4.5)),
                        size(px(12.0), px(12.0)),
                    ), rgb(text)).corner_radii(px(6.0)));
                }
            }).size_full());

        let grip = gpui::div().id("floating-move-grip").flex_none().w(px(18.0)).h(px(33.0))
            .cursor(gpui::CursorStyle::OpenHand)
            .on_mouse_down(MouseButton::Left, {
                let source = self.source.clone();
                move |_, _, cx| {
                    let _ = source.update(cx, |owner, cx| {
                        owner.begin_floating_drag(cx);
                        owner.notify_visible(cx);
                    });
                }
            })
            .child(gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                for row in 0..5 {
                    for col in 0..2 {
                        let origin = bounds.origin + point(px(col as f32 * 8.0), px(1.0 + row as f32 * 7.25));
                        window.paint_quad(gpui::fill(Bounds::new(origin, size(px(2.0), px(2.0))), rgba((subtle << 8) | 0xAD)).corner_radii(px(1.0)));
                    }
                }
            }).size_full());
        let metadata = gpui::div().flex_1().min_w_0().flex().items_center().child(grip)
            .child(gpui::div().flex_1().min_w_0().flex().flex_col().gap(px(2.0))
                .child(gpui::div().relative().top(px(-1.0)).text_size(px(14.0)).line_height(px(17.0)).font_weight(gpui::FontWeight::SEMIBOLD).truncate()
                    .child(track.map(|t| t.title.clone()).unwrap_or_else(|| crate::i18n::text("暂无播放"))))
                .child(gpui::div().relative().top(px(2.0)).text_size(px(12.0)).line_height(px(14.0)).text_color(rgb(subtle)).truncate()
                    .child(track.map(|t| format!("{} · {}", t.artist, source_display_name(&t.source))).unwrap_or_else(|| crate::i18n::text("当前没有播放内容")))));

        let header = gpui::div().flex().items_center().min_h_0().flex_1().gap_2().pb(px(6.0)).child(metadata);
        let mut panel = gpui::div().flex().flex_col().flex_none().w_full().h(px(height)).overflow_hidden()
            .px_3().pt(px(2.0)).pb(px(8.0)).font_family(crate::fonts::family()).text_color(rgb(text));
        panel = if narrow {
            panel.child(header).child(gpui::div().h(px(34.0)).flex_none().flex().justify_center().child(buttons))
        } else {
            panel.child(header.child(buttons))
        };
        panel.child(seek)
            .child(gpui::div().relative().top(px(1.0)).h(px(14.0)).flex_none().flex().justify_between()
                .text_size(px(11.0)).line_height(px(14.0)).text_color(rgb(subtle))
                .child(fmt_time(position)).child(fmt_time(duration)))
            .into_any_element()
    }

}

impl Render for FloatingControlsWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let height = f32::from(window.viewport_size().height);
        let mut surface = gpui::div().relative().size_full().overflow_hidden().bg(rgba(0x00000001))
            .opacity(self.data.opacity).child(self.controls(height));
        if !self.data.material {
            let base = if self.data.light { 0xF1F1F1 } else { 0x202124 };
            let alpha = config::peek(|c| c.floating_panel_opacity.clamp(0.0, 1.0));
            surface = surface.rounded(px(12.0)).bg(rgba((base << 8) | (255.0 * alpha).round() as u32));
        }
        surface
    }
}

fn floating_companion_options(title: &str, bounds: (i32, i32, i32, i32), scale: f32) -> WindowOptions {
    let (x, y, width, height) = bounds;
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x as f32 / scale), px(y as f32 / scale)),
            size(px(width as f32 / scale), px(height as f32 / scale)),
        ))),
        titlebar: Some(TitlebarOptions { title: Some(title.to_owned().into()), appears_transparent: true, ..Default::default() }),
        is_movable: false,
        is_resizable: false,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

struct FloatingResizeWindow {
    source: gpui::WeakEntity<LyricOverlay>,
    light: bool,
    hovered: bool,
    dragging: bool,
}

impl Render for FloatingResizeWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source.clone();
        let color = if self.light { 0x1C1D20 } else { 0xF6F7F8 };
        let alpha = if self.dragging { 0xFF } else if self.hovered { 0xBF } else { 0x4D };
        gpui::div().id("floating-resize").size_full().bg(rgba(0x00000001))
            .cursor(gpui::CursorStyle::ResizeUpRightDownLeft)
            .on_hover(cx.listener(|view, hovered, _, cx| {
                view.hovered = *hovered;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = source.update(cx, |owner, cx| owner.begin_floating_resize(cx));
            })
            .child(gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                let origin = point(bounds.right() - px(16.0), bounds.top() + px(6.0));
                let at = |x, y| origin + point(px(x), px(y));
                let mut grip = gpui::PathBuilder::fill();
                grip.move_to(at(1.45, 0.0));
                grip.line_to(at(6.5, 0.0));
                grip.arc_to(point(px(3.5), px(3.5)), px(0.0), false, true, at(10.0, 3.5));
                grip.line_to(at(10.0, 8.55));
                grip.arc_to(point(px(0.6), px(0.6)), px(0.0), false, true, at(8.976, 8.976));
                grip.line_to(at(1.024, 1.024));
                grip.arc_to(point(px(0.6), px(0.6)), px(0.0), false, true, at(1.45, 0.0));
                grip.close();
                if let Ok(grip) = grip.build() { window.paint_path(grip, rgba((color << 8) | alpha)); }
            }).size_full())
    }
}

fn cursor_screen() -> (f32, f32) {
    let mut point = windows::Win32::Foundation::POINT::default();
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
                bgra[i] = (bgra[i] as f32 * cover) as u8;
            }
        }
    }
}

// ===== 控制面板（1:1 对齐原版） =====

/// 控制面板窗口：封面 + 歌名/歌手/来源 + 进度条 + 圆形播放按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialPhase { Unprepared, Preparing, Ready, Fallback }

pub struct ControlPanel {
    state: Arc<Mutex<PanelShared>>,
    displayed_cover: Option<Arc<gpui::RenderImage>>,
    fade: Motion,
    open_requested: bool,
    native_visible: bool,
    last_paint: Option<Instant>,
    material: Option<crate::material::Material>,
    material_phase: MaterialPhase,
    material_scale: f32,
    material_mix: Motion,
    full_paint: Option<Instant>,
    last_opacity: f32,
    paint_count: u32,
    presentation_generation: u64,
    frame_pump_generation: u64,
    presented_opacity: f32,
    full_presented: Option<Instant>,
    presented_frames: u32,
    /// 进度条点击跳转的 bounds（canvas prepaint 捕获，手册 3.4）
    seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    focus_handle: gpui::FocusHandle,
}

struct TextTooltip(String);

impl gpui::Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::div()
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .bg(rgba(0x1E1F22EE))
            .border_1()
            .border_color(rgba(0xFFFFFF22))
            .text_size(px(11.5))
            .text_color(rgb(0xF6F7F8))
            .child(self.0.clone())
    }
}

impl ControlPanel {
    pub fn preview(cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(Arc::new(Mutex::new(PanelShared {
            title: "Dance The Night (From Barbie The Album)".into(),
            artist: "Dua Lipa".into(), playing: true, cover: None,
            position_ms: 168_000, duration_ms: Some(175_000), source_name: "网易云音乐".into(),
            light_ui: system_uses_light_theme(),
            hovered: false,
            dismiss_requested: false,
        })), cx);
        panel.set_open(true, cx);
        panel
    }

    fn new(state: Arc<Mutex<PanelShared>>, cx: &mut Context<Self>) -> Self {
        let _ = crate::fonts::ensure_weight(cx, FontWeight::Regular);
        // 面板重绘：可见且播放/动画时 100ms 刷新，隐藏时降频至 500ms 减少唤醒。
        cx.spawn(async move |this, cx| {
            let mut visible = false;
            loop {
                let delay = if visible { 100 } else { 500 };
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let Ok(still_visible) = this.update(cx, |panel, cx| {
                    let now = Instant::now();
                    let playing = panel.state.lock().map(|s| s.playing).unwrap_or(false);
                    let animating = panel.fade.active(now) || panel.material_mix.active(now);
                    if panel.native_visible && (playing || animating) {
                        cx.notify();
                        overlay::request_panel_frame();
                    }
                    panel.native_visible
                }) else {
                    break;
                };
                visible = still_visible;
            }
        })
        .detach();
        Self {
            state,
            displayed_cover: None,
            fade: Motion::new(0.0),
            open_requested: false,
            native_visible: false,
            last_paint: None,
            material_phase: MaterialPhase::Unprepared,
            material_scale: 1.0,
            material_mix: Motion::new(0.0),
            full_paint: None,
            last_opacity: 0.0,
            paint_count: 0,
            presentation_generation: 0,
            frame_pump_generation: 0,
            presented_opacity: 0.0,
            full_presented: None,
            presented_frames: 0,
            material: crate::material::Material::new(system_uses_light_theme(), false, 1.0)
                .map_err(|error| eprintln!("panel material: {error}")).ok(),
            seek_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            focus_handle: cx.focus_handle(),
        }
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let _span = crate::panel_trace::Span::new("panel set_open");
        crate::panel_trace::mark(format_args!("panel requested={open}"));
        if self.open_requested == open { return; }
        self.open_requested = open;
        self.presentation_generation = self.presentation_generation.wrapping_add(1);
        self.presented_frames = 0;
        self.full_presented = None;
        if open {
            self.last_opacity = 0.0;
            self.presented_opacity = 0.0;
            self.native_visible = true;
            self.last_paint = None;
            self.full_paint = None;
            self.paint_count = 0;
            if self.material_phase == MaterialPhase::Fallback {
                self.material_phase = MaterialPhase::Unprepared;
            }
            overlay::show_topmost(crate::PANEL_TITLE);
        }
        self.fade.target(if open { 1.0 } else { 0.0 }, 180, Easing::EaseOut,
            Instant::now(), cx.reduce_motion());
        cx.notify();
        self.start_frame_pump(cx);
    }

    /// Keep the short fade advancing even if Windows' generated WM_PAINT / the
    /// shared VSync provider stops waking this non-activating tool window.
    fn start_frame_pump(&mut self, cx: &mut Context<Self>) {
        self.frame_pump_generation = self.frame_pump_generation.wrapping_add(1);
        let generation = self.frame_pump_generation;
        overlay::request_panel_frame();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let keep_running = this.update(cx, |panel, cx| {
                    if panel.frame_pump_generation != generation || !panel.native_visible { return false; }
                    let now = Instant::now();
                    cx.notify();
                    // Queue one final frame too, so a completed fade cannot
                    // strand either the full-opacity or hidden endpoint.
                    overlay::request_panel_frame();
                    panel.fade.active(now) || panel.material_mix.active(now)
                });
                if !matches!(keep_running, Ok(true)) { break; }
            }
        }).detach();
    }
    fn prepare_material(&mut self, scale: f32, cx: &mut Context<Self>) {
        if self.material_phase != MaterialPhase::Unprepared { return; }
        self.material_scale = scale;
        let owner = overlay::own_window(crate::PANEL_TITLE)
            .or_else(|| overlay::own_window("TaskbarLyrics 控制面板预览"));
        let Some(owner) = owner else { return; };
        let Some(material) = &self.material else { self.material_phase = MaterialPhase::Fallback; return; };
        let Ok(commit) = material.prepare(owner, scale) else {
            self.material_phase = MaterialPhase::Fallback;
            return;
        };
        self.material_phase = MaterialPhase::Preparing;
        cx.spawn(async move |this, cx| {
            use std::future::{Future, IntoFuture};
            use std::task::Poll;
            let started = Instant::now();
            let mut commit = std::pin::pin!(commit.into_future());
            let mut deadline = std::pin::pin!(cx.background_executor().timer(Duration::from_millis(250)));
            let committed = std::future::poll_fn(|cx| {
                if let Poll::Ready(result) = commit.as_mut().poll(cx) { return Poll::Ready(result.is_ok()); }
                if deadline.as_mut().poll(cx).is_ready() { return Poll::Ready(false); }
                Poll::Pending
            }).await;
            let _ = this.update(cx, |panel, cx| {
                let ready = committed && panel.material.as_ref().is_some_and(|material| material.is_loaded());
                panel.material_phase = if ready { MaterialPhase::Ready } else { MaterialPhase::Fallback };
                panel.material_mix.target(if ready { 1.0 } else { 0.0 }, 180, Easing::EaseOut,
                    Instant::now(), !panel.native_visible || cx.reduce_motion());
                if std::env::var_os("TLR_PANEL_TRACE").is_some() {
                    eprintln!("[panel] material_ready={ready} commit_ms={}", started.elapsed().as_millis());
                }
                if panel.native_visible { cx.notify(); panel.start_frame_pump(cx); }
            });
        }).detach();
    }

    fn hide_immediately(&mut self) {
        self.open_requested = false;
        self.native_visible = false;
        self.presentation_generation = self.presentation_generation.wrapping_add(1);
        self.frame_pump_generation = self.frame_pump_generation.wrapping_add(1);
        self.fade.target(0.0, 0, Easing::EaseOut, Instant::now(), true);
        if let Some(material) = &self.material { material.hide(); }
        overlay::set_visible(crate::PANEL_TITLE, false);
    }

}

fn fmt_time(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, (ms % 60_000) / 1000)
}

impl Render for ControlPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _span = crate::panel_trace::Span::new("panel render");
        self.prepare_material(window.scale_factor(), cx);
        let now = Instant::now();
        if cx.reduce_motion() {
            self.fade.target(if self.open_requested { 1.0 } else { 0.0 }, 0,
                Easing::EaseOut, now, true);
        }
        if self.fade.active(now) || self.material_mix.active(now) { window.request_animation_frame(); }
        if !self.open_requested && !self.fade.active(now) {
            self.hide_immediately();
            if let Some(old) = self.displayed_cover.take() { let _ = window.drop_image(old); }
            return gpui::div().into_any_element();
        }
        if self.open_requested { self.last_paint.get_or_insert(now); }
        let (title, artist, playing, cover, pos_ms, dur_ms, source_name, light) = {
            let s = self.state.lock().unwrap();
            (
                s.title.clone(),
                s.artist.clone(),
                s.playing,
                s.cover.clone(),
                s.position_ms,
                s.duration_ms,
                s.source_name.clone(),
                s.light_ui,
            )
        };
        if let (true, MaterialPhase::Ready, Some(material), Some(owner)) = (self.native_visible, self.material_phase, &self.material,
            overlay::own_window(crate::PANEL_TITLE).or_else(|| overlay::own_window("TaskbarLyrics 控制面板预览"))) {
            let _ = material.configure(light, false);
            let _ = material.update(owner, self.fade.value(now), window.scale_factor());
        }
        let same_cover = match (&self.displayed_cover, &cover) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same_cover {
            if let Some(old) = self.displayed_cover.take() { let _ = window.drop_image(old); }
            self.displayed_cover = cover.clone();
        }
        let text = if light { 0x1C1D20 } else { 0xF6F7F8 };
        let subtle = if light { 0x626771 } else { 0xA9ADB5 };
        let button = if light { 0x292D34 } else { 0xEEF1F5 };
        let button_text = if light { 0xFFFFFF } else { 0x202124 };
        let line_color = if light { 0x00000035 } else { 0xFFFFFF3D };
        let fill_color = if light { 0x292D34 } else { 0xF6F7F8 };
        let material_mix = if self.material_phase == MaterialPhase::Ready { self.material_mix.value(Instant::now()) } else { 0.0 };
        let surface = ((if light { 0xF8F9FBu32 } else { 0x202124 }) << 8)
            | ((1.0 - material_mix) * 255.0).round() as u32;
        let duration = dur_ms.unwrap_or(0);
        let interactive = self.open_requested;
        let fraction = if duration > 0 {
            (pos_ms as f32 / duration as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Sample after preparation/native calls, so a slow first upload cannot
        // leave an already-expired animation displaying its initial opacity.
        let opacity = self.fade.value(Instant::now());
        if crate::panel_trace::active() { crate::panel_trace::mark(format_args!("panel opacity={opacity:.4}")); }
        if self.native_visible {
            if (self.last_opacity - opacity).abs() > 0.0001 {
                let entity = cx.entity().downgrade();
                let generation = self.presentation_generation;
                window.on_next_frame(move |_, cx| {
                    let _ = entity.update(cx, |panel, _| {
                        if panel.presentation_generation != generation { return; }
                        panel.presented_opacity = opacity;
                        panel.presented_frames += 1;
                        if opacity >= 0.99 && panel.open_requested {
                            panel.full_presented.get_or_insert(Instant::now());
                        }
                    });
                });
            }
            self.last_opacity = opacity;
            self.paint_count += 1;
            if opacity >= 0.99 && self.open_requested { self.full_paint.get_or_insert(Instant::now()); }
        }
        let panel = gpui::div()
            .id("control-panel-root")
            .track_focus(&self.focus_handle)
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                if let Ok(mut s) = this.state.lock() {
                    s.hovered = *hovered;
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
                if !this.open_requested { return; }
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        if let Ok(mut s) = this.state.lock() {
                            s.dismiss_requested = true;
                        }
                        this.set_open(false, cx);
                    }
                    "space" => MEDIA_CMD.store(1, Ordering::SeqCst),
                    "left" => {
                        let target = pos_ms.saturating_sub(5000);
                        SEEK_MS.store(target as i64, Ordering::SeqCst);
                    }
                    "right" => {
                        let target = if duration > 0 { (pos_ms + 5000).min(duration) } else { pos_ms + 5000 };
                        SEEK_MS.store(target as i64, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }))
            .opacity(opacity)
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .h_full()
            .w_full()
            .bg(rgba(surface))
            .border_1()
            .border_color(rgba(0x3A3A3A88))
            .rounded(px(12.0))
            .px_3()
            .py_3()
            .gap_2()
            .font_family(FONT);

        // 上排：封面 + 信息 + 圆形按钮
        let mut info_col = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .overflow_hidden()
            .flex_1()
            .min_w_0()
            .h(px(64.0));
        let title_tip = title.clone();
        let artist_tip = artist.clone();
        info_col = info_col.child(
            gpui::div()
                .id("panel-track-title")
                .text_size(px(14.0))
                .line_height(px(18.0))
                .h(px(18.0))
                .flex_none()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(text))
                .truncate()
                .tooltip(move |_, cx| {
                    let t = title_tip.clone();
                    cx.new(move |_| TextTooltip(t)).into()
                })
                .child(title),
        );
        info_col = info_col.child(
            gpui::div()
                .id("panel-track-artist")
                .text_size(px(11.5))
                .line_height(px(15.0))
                .h(px(15.0))
                .flex_none()
                .text_color(rgb(subtle))
                .truncate()
                .tooltip(move |_, cx| {
                    let a = artist_tip.clone();
                    cx.new(move |_| TextTooltip(a)).into()
                })
                .child(artist),
        );
        // 来源行：优先播放器图标，无匹配时回退红色音符
        let source_icon = crate::icons::player_icon_asset(&source_name);
        let source_badge = if source_icon.ends_with(".png") {
            gpui::img(source_icon)
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(3.0))
                .into_any_element()
        } else {
            gpui::svg()
                .path("note.svg")
                .size(px(11.0))
                .text_color(rgb(0xEC4141))
                .into_any_element()
        };
        info_col = info_col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(source_badge)
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(rgb(subtle))
                        .child(source_name),
                ),
        );

        let mut buttons = gpui::div().flex_none().flex().flex_row().items_center().gap(px(6.0));
        for (glyph_default, cmd) in [("prev.svg", 3u8), ("pause.svg", 1u8), ("next.svg", 2u8)] {
            let glyph = if glyph_default == "pause.svg" && !playing {
                "play.svg"
            } else {
                glyph_default
            };
            let central = cmd == 1;
            let button_size = if central { 36.0 } else { 32.0 };
            let id = gpui::SharedString::new(format!("panel-btn-{cmd}"));
            buttons = buttons.child(
                gpui::div()
                    .id(id)
                    .flex_none()
                    .w(px(button_size))
                    .h(px(button_size))
                    .rounded(px(if central { 18.0 } else { 8.0 }))
                    .bg(rgba(if central { button << 8 | 0xFF } else { 0 }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.opacity(0.7))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        if interactive { MEDIA_CMD.store(cmd, Ordering::SeqCst); }
                    })
                    .child(
                        gpui::svg()
                            .path(glyph)
                            .size(px(22.0))
                            .text_color(rgb(if central { button_text } else { text })),
                    ),
            );
        }

        let top_row = gpui::div()
            .flex_none()
            .h(px(64.0))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                gpui::div()
                    .flex_none()
                    .w(px(64.0))
                    .h(px(64.0))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(rgba(0xFFFFFF14))
                    .child(match &cover {
                        Some(img) => {
                            gpui::img(img.clone()).w(px(64.0)).h(px(64.0)).into_any_element()
                        }
                        None => {
                            if source_icon.ends_with(".png") {
                                gpui::img(source_icon)
                                    .w(px(64.0))
                                    .h(px(64.0))
                                    .rounded(px(8.0))
                                    .into_any_element()
                            } else {
                                gpui::div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        gpui::svg()
                                            .path("note.svg")
                                            .size(px(22.0))
                                            .text_color(rgba(0x9A9A9ACC)),
                                    )
                                    .into_any_element()
                            }
                        }
                    }),
            )
            .child(info_col)
            .child(buttons);

        // Capture only this track's bounds; using the panel's width makes the
        // fill overrun the duration label and also gives wrong seek positions.
        let seek_bounds = std::rc::Rc::clone(&self.seek_bounds);
        let seek_bounds_move = std::rc::Rc::clone(&self.seek_bounds);
        let sink = std::rc::Rc::clone(&self.seek_bounds);
        let track_bar = gpui::div()
            .id("seek-track")
            .flex_1().min_w_0().h(px(14.0))
            .on_mouse_down(MouseButton::Left, move |ev: &gpui::MouseDownEvent, _, _| {
                if !interactive { return; }
                if let Some(bounds) = seek_bounds.get() {
                    if let Some(target) = seek_position(
                        f32::from(ev.position.x - bounds.origin.x),
                        f32::from(bounds.size.width), duration,
                    ) {
                        SEEK_MS.store(target as i64, Ordering::SeqCst);
                    }
                }
            })
            .on_mouse_move(move |ev: &gpui::MouseMoveEvent, _, _| {
                if !interactive || ev.pressed_button != Some(MouseButton::Left) { return; }
                if let Some(bounds) = seek_bounds_move.get() {
                    if let Some(target) = seek_position(
                        f32::from(ev.position.x - bounds.origin.x),
                        f32::from(bounds.size.width), duration,
                    ) {
                        SEEK_MS.store(target as i64, Ordering::SeqCst);
                    }
                }
            })
            .child(gpui::canvas(
                move |bounds, _, _| { sink.set(Some(bounds)); },
                move |bounds, _, window, _| {
                    let width = f32::from(bounds.size.width);
                    let y = bounds.origin.y + (bounds.size.height - px(3.0)) / 2.0;
                    let bar = Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(3.0)));
                    let fill = Bounds::new(bar.origin, size(px(width * fraction), px(3.0)));
                    window.paint_quad(gpui::fill(bar, rgba(line_color)).corner_radii(px(1.5)));
                    window.paint_quad(gpui::fill(fill, rgb(fill_color)).corner_radii(px(1.5)));
                    let diameter = width.clamp(0.0, 9.0);
                    let x = (width * fraction - diameter / 2.0).clamp(0.0, (width - diameter).max(0.0));
                    let thumb = Bounds::new(
                        point(bounds.origin.x + px(x), bounds.origin.y + (bounds.size.height - px(diameter)) / 2.0),
                        size(px(diameter), px(diameter)),
                    );
                    window.paint_quad(gpui::fill(thumb, rgb(fill_color)).corner_radii(px(diameter / 2.0)));
                },
            ).size_full());

        let bottom_row = gpui::div().flex_none().h(px(28.0)).w_full().flex().flex_col()
            .child(track_bar)
            .child(gpui::div().h(px(14.0)).w_full().flex().justify_between()
                .text_size(px(11.0)).text_color(rgb(subtle))
                .child(fmt_time(pos_ms)).child(fmt_time(duration)));

        panel.child(top_row).child(bottom_row).into_any_element()
    }
}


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
