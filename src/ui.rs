//! 歌词覆盖层：方形封面（点击开关控制面板）+ 双行逐词卡拉OK歌词。
//! 控制面板 1:1 对齐原版：封面/歌名/歌手/来源行 + 进度条（可点击跳转）+ 圆形播放按钮。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::motion::{Easing, Motion};
use gpui::StatefulInteractiveElement;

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
    frame_generation: u64,
    config_revision: u64,
    /// 任务栏/显示器变化代数；变化时强制重新定位。
    taskbar_gen: u64,
    cover_hovered: bool,
    lyrics_hovered: bool,
    hover_leave_since: Option<Instant>,
    floating_expanded: bool,
    floating_seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    cover_pressed: bool,
    cover_mask: Motion,
    cover_icon: Motion,
    panel_open: bool,
    device_scale: f32,
    floating_material: Option<crate::material::Material>,
    overlay_shown: bool,
    light_ui: bool,
    presentation: Presentation,
    /// 浮窗拖动中的抓取状态（物理像素）；None = 未拖动
    drag: Option<DragState>,
    resize: Option<(f32, i32)>,
    /// 当前生效的时间偏移：优先按曲偏移存储，否则全局 TRACK_OFFSET_MS。
    track_offset_ms: i64,
    /// 已交接给重建后的新窗口，旧窗口后台任务应立即退出。
    replaced: bool,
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
            config.floating_pos.unwrap_or((rect.left + 60, (rect.top - 64).max(0)))
        } else { (rect.left, rect.top) };
        let bar_w = (rect.right - rect.left).max(1);
        // 浮窗高度按内容（行数/字号/封面）计算，对齐 LyricsLayoutMetrics.DesiredWindowHeight。
        let line_count = if config.single_line { 1 } else { 2 };
        let cover = if config.show_cover { config.cover_size } else { 0.0 };
        let content_h = overlay::desired_overlay_height(
            line_count, config.font_size, config.scale_percent, cover,
        );
        let (width, height) = if floating {
            (config.floating_width.clamp(200, 2000), content_h)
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

    pub fn floating_preview(cx: &mut Context<Self>) -> Self {
        let mut view = Self::preview();
        view.device_scale = 1.0;
        let _ = view.position_overlay_native();
        cx.spawn(async move |entity, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            if entity.update(cx, |view, cx| {
                crate::floating_lock::sync(true, view.device_scale);
                if config::peek(|c| c.floating_locked) && view.floating_expanded { view.floating_expanded = false; }
                let _ = view.position_overlay_native(); cx.notify();
            }).is_err() { break; }
        }).detach();
        view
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
            frame_generation: 0,
            config_revision: config::revision(),
            taskbar_gen: overlay::taskbar_generation(),
            cover_hovered: false,
            lyrics_hovered: false,
            hover_leave_since: None,
            floating_expanded: false,
            floating_seek_bounds: Default::default(),
            cover_pressed: false,
            cover_mask: Motion::new(0.0),
            cover_icon: Motion::new(0.92),
            panel_open: false,
            device_scale: 1.0,
            floating_material: None,
            overlay_shown: false,
            light_ui: system_uses_light_theme(),
            presentation: Presentation::default(),
            drag: None,
            resize: None,
            track_offset_ms: 0,
            replaced: false,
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
                title: Some(crate::OVERLAY_TITLE.into()),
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
        if let Some(material) = self.floating_material.take() {
            material.hide();
        }
        crate::floating_lock::sync(false, self.device_scale);

        let mut next = Self::new();
        next.track = self.track.clone();
        next.lyrics = self.lyrics.clone();
        next.lyric_source = self.lyric_source.clone();
        next.pure_music = self.pure_music;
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
        self.sync_visibility(window, cx);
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
                    !state.overlay_shown && !state.panel_open && state.track.as_ref().is_none_or(|t| !t.playing)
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

                let action = this
                    .update(cx, |state, cx| state.poll_tick(snapshot, cx))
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
            overlay::request_overlay_frame();
        }
    }

    fn sync_visibility(&mut self, window: &Window, cx: &mut Context<Self>) {
        // 显隐总判定：任务栏模式含全屏/外壳弹层豁免；浮窗模式不受自动隐藏任务栏影响。
        let floating = FLOATING_MODE.load(Ordering::SeqCst);
        let hidden = if floating {
            !config::peek(|c| c.force_always_on_top) && overlay::fullscreen_app_active()
        } else {
            !overlay::lyrics_region_visible()
        };
        TASKBAR_HIDDEN.store(hidden, Ordering::SeqCst);
        let show = LYRICS_VISIBLE.load(Ordering::SeqCst)
            && !TASKBAR_HIDDEN.load(Ordering::SeqCst)
            && !(config::peek(|c| c.hide_when_idle) && self.track.is_none());
        if show != self.overlay_shown {
            self.overlay_shown = show;
            self.overlay_pinned = false;
            if show {
                self.device_scale = window.scale_factor();
                let _ = self.position_overlay_native();
                overlay::set_visible(crate::OVERLAY_TITLE, true);
                self.notify_visible(cx); // Restart frame demand after restoring the taskbar.
            } else {
                crate::spectrum::set_display_demand(false);
                overlay::set_visible(crate::OVERLAY_TITLE, false);
                if let Some(material) = &self.floating_material { material.hide(); }
                self.close_panel(cx);
                self.presentation = Presentation::default();
            }
        }
        if show {
            // SmartTopmost：浮窗通常置顶，真实全屏应用时降级为 NOTOPMOST。
            overlay::apply_topmost_policy(crate::OVERLAY_TITLE, !config::peek(|c| c.force_always_on_top) && overlay::fullscreen_app_active(), false);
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

        if self.tick.is_multiple_of(2) { self.sync_visibility(window, cx); }
        crate::floating_lock::sync(self.overlay_shown, self.device_scale);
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
        if config::peek(|c| c.floating_locked) && self.floating_expanded {
            self.floating_expanded = false; self.placement = None;
        }
        if self.placement.is_some_and(|old| old.floating != FLOATING_MODE.load(Ordering::SeqCst)) {
            self.drag = None;
            self.close_panel(cx);
        }
        if let Some(recreate_target) = self.position_overlay_native() {
            self.recreate_overlay(recreate_target, window, cx);
            return;
        }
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

    /// 定位歌词窗口；若需要退出跨进程嵌入或跨任务栏换宿主，返回目标 `Placement` 请求重建窗口。
    fn position_overlay_native(&mut self) -> Option<Placement> {
        if !self.overlay_shown || self.drag.is_some() { return None; }
        let revision = config::revision();
        let target_gen = overlay::taskbar_target_generation();
        if self.overlay_pinned && self.placement.is_some() && self.placement_revision == revision && self.placement_target_gen == target_gen { return None; }
        // 多显示器：选目标任务栏（主/副）；geometry 失败时退回旧接口。
        let info = overlay::taskbar_target_info().or_else(overlay::taskbar_rect_ex);
        let fallback = if info.is_none() { overlay::taskbar_rect() } else { None };
        let rect = match info {
            Some(i) => i.rect,
            None => match fallback { Some(r) => r, None => return None },
        };
        let mut desired = config::peek(|c| Placement::from_config(c, rect));
        let scale = self.device_scale.max(1.0);
        let expanded = config::peek(|c| self.floating_expanded && !c.floating_locked && c.enable_floating_control_panel);
        if desired.floating {
            desired.width = (desired.width as f32 * scale).round() as i32;
            desired.height = (desired.height as f32 * scale).round() as i32;
            if expanded {
                desired.height += (SCALE_PERCENT.load(Ordering::SeqCst) as f32 * scale).round() as i32;
            }
            let (cx_pos, cy_pos) = overlay::clamp_to_work_area(desired.x, desired.y, desired.width, desired.height);
            desired.x = cx_pos;
            desired.y = cy_pos;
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
        if self.placement != Some(desired) || !self.overlay_pinned {
            if self.placement.is_some_and(|old| old.floating != desired.floating) {
                self.drag = None;
                self.overlay_pinned = false;
            }
            if !desired.floating {
                if let Some(material) = &self.floating_material { material.hide(); }
            }
            match overlay::place_lyrics(desired.x, desired.y, desired.width, desired.height, desired.floating) {
                overlay::PlaceResult::Placed => {
                    self.overlay_pinned = true;
                    self.placement = Some(desired);
                    self.placement_revision = revision;
                    self.placement_target_gen = target_gen;
                }
                overlay::PlaceResult::NeedsRecreation => {
                    self.overlay_pinned = false;
                    return Some(desired);
                }
                overlay::PlaceResult::Failed => {
                    self.overlay_pinned = false;
                }
            }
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
        let late_thumb_arrived = desired.is_some()
            && self.cover.is_none()
            && self.pending_cover.is_none()
            && self.track.as_ref().is_some_and(|t| t.thumb.is_some());
        if !late_thumb_arrived
            && self.cover_spec == desired
            && (desired.is_some()
                || (self.cover.is_none() && self.previous_cover.is_none()
                    && self.pending_cover.is_none() && self.pending_local_cover.is_none())) { return; }
        self.cover_spec = desired;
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
        let (raw_x, raw_y) = match overlay::window_rect(crate::OVERLAY_TITLE) {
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
    fn floating_controls(&self, scale: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let track = self.track.as_ref();
        let text = 0xEEF1F5;
        let mut buttons = gpui::div().flex().items_center().gap_2();
        for (cmd, glyph) in [(3, "prev.svg"), (1, if track.is_some_and(|t| t.playing) { "pause.svg" } else { "play.svg" }), (2, "next.svg")] {
            buttons = buttons.child(gpui::div().id(format!("floating-media-{cmd}"))
                .size(px(if cmd == 1 { 36.0 } else { 24.0 } * scale))
                .rounded_full().flex().items_center().justify_center().cursor_pointer()
                .bg(rgba(if cmd == 1 { 0xEEF1F5FF } else { 0 }))
                .on_click(move |_, _, _| { MEDIA_CMD.store(cmd, Ordering::SeqCst); })
                .child(gpui::svg().path(glyph).size(px(20.0 * scale))
                    .text_color(rgb(if cmd == 1 { 0x202124 } else { text }))));
        }
        let duration = track.and_then(|t| t.duration_ms).unwrap_or(0);
        let position = track.map(|t| t.effective_position_ms()).unwrap_or(0);
        let fraction = if duration > 0 { (position as f32 / duration as f32).clamp(0.0, 1.0) } else { 0.0 };
        let read = self.floating_seek_bounds.clone();
        let sink = read.clone();
        let seek = gpui::div().id("floating-seek").w_full().h(px(16.0 * scale)).cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |ev, _, _| {
                if let Some(bounds) = read.get() {
                    if let Some(ms) = seek_position(f32::from(ev.position.x - bounds.origin.x), f32::from(bounds.size.width), duration) {
                        SEEK_MS.store(ms as i64, Ordering::SeqCst);
                    }
                }
            })
            .child(gpui::canvas(move |bounds, _, _| sink.set(Some(bounds)), move |bounds, _, window, _| {
                let width = f32::from(bounds.size.width);
                let y = bounds.origin.y + bounds.size.height / 2.0;
                let bar = Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(3.0)));
                window.paint_quad(gpui::fill(bar, rgba(0xFFFFFF50)).corner_radii(px(1.5)));
                window.paint_quad(gpui::fill(Bounds::new(bar.origin, size(px(width * fraction), px(3.0))), rgb(text)).corner_radii(px(1.5)));
                window.paint_quad(gpui::fill(Bounds::new(point(bounds.origin.x + px((width - 9.0).max(0.0) * fraction), y - px(3.0)), size(px(9.0), px(9.0))), rgb(text)).corner_radii(px(4.5)));
            }).size_full());
        gpui::div().flex().flex_col().flex_none().w_full().h(px(100.0 * scale))
            .px_3().py_1().font_family(crate::fonts::family()).text_color(rgb(text))
            .child(gpui::div().flex().items_center().justify_between().gap_2()
                .child(gpui::div().flex_1().min_w_0().flex().items_center().gap_2()
                    .child(gpui::div().text_size(px(18.0)).cursor(gpui::CursorStyle::OpenHand).child("⠿")
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _ev: &gpui::MouseDownEvent, _, cx| {
                            if let Some((x,y,_,_)) = overlay::window_rect(crate::OVERLAY_TITLE) {
                                this.drag = Some(DragState { grab_x: cursor_screen().0, grab_y: cursor_screen().1, win_x:x, win_y:y });
                                cx.notify();
                            }
                        })))
                    .child(gpui::div().flex_1().min_w_0().flex().flex_col()
                        .child(gpui::div().text_size(px(14.0 * scale)).font_weight(gpui::FontWeight::SEMIBOLD).truncate().child(track.map(|t| t.title.clone()).unwrap_or_default()))
                        .child(gpui::div().text_size(px(12.0 * scale)).text_color(rgba(0xFFFFFFAA)).truncate()
                            .child(track.map(|t| format!("{} · {}", t.artist, source_display_name(&t.source))).unwrap_or_default()))))
                .child(buttons))
            .child(seek)
            .child(gpui::div().flex().justify_between().text_size(px(11.0 * scale)).text_color(rgba(0xFFFFFFAA))
                .child(fmt_time(position)).child(fmt_time(duration)))
            .into_any_element()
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
        let locked = floating && config::peek(|c| c.floating_locked);
        let floating_controls = floating && !locked && self.floating_expanded
            && config::peek(|c| c.enable_floating_control_panel);
        if !LYRICS_VISIBLE.load(Ordering::SeqCst) || TASKBAR_HIDDEN.load(Ordering::SeqCst) {
            return gpui::div().into_any_element();
        }
        let needs_floating_material = floating && (floating_controls || config::peek(|c| c.show_floating_background));
        if needs_floating_material && self.floating_material.is_none() {
            self.floating_material = crate::material::Material::new(self.light_ui, true, window.scale_factor()).ok();
        } else if !needs_floating_material { self.floating_material.take(); }
        if let Some(material) = &self.floating_material {
            if needs_floating_material {
                if let Some(owner) = overlay::own_window(crate::OVERLAY_TITLE) {
                    let _ = material.configure(self.light_ui, true);
                    let _ = material.update(owner, 1.0, window.scale_factor());
                }
            } else { material.hide(); }
        }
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
        let mut pal = palette(self.light_ui);
        if color_mode.eq_ignore_ascii_case("Custom") {
            if let Some(rgb) = parse_hex_color(&custom_color) {
                pal.unsung = rgb;
                pal.dim = rgb;
            }
        }
        let track = self.track.clone();
        let lyrics = self.lyrics.clone();
        let scale = SCALE_PERCENT.load(Ordering::SeqCst) as f32 / 100.0;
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
        let lyric_height = if floating_controls { (content_height - 100.0 * scale).max(36.0) } else { content_height };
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
        let highlighted = self.cover_hovered || self.panel_open || (locked && crate::floating_lock::hovered());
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
                        config::with(true, |c| c.floating_locked = !c.floating_locked);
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
        crate::spectrum::set_display_demand(spectrum_on && self.overlay_shown);
        let playing = track.as_ref().is_some_and(|t| t.playing);
        let scrolling = self.presentation.is_scrolling();
        let cadence = if (spectrum_on || scrolling) && playing && !moving && !scanning { Some(Duration::from_millis(33)) }
            else if !moving && !scanning && playing && !floating_controls {
                // Timed LRC needs a frame at the next line, metadata needs none.
                next_line_ms.map(|ms| Duration::from_millis(ms.clamp(1, 1000)))
            } else { crate::performance::lyric_frame_interval(moving, scanning, playing) };
        if LYRICS_VISIBLE.load(Ordering::SeqCst) && !TASKBAR_HIDDEN.load(Ordering::SeqCst) {
            if let Some(interval) = cadence { self.schedule_frame(interval, cx); }
        }
        if spectrum_on {
            let bars = crate::spectrum::bars();
            if !bars.is_empty() {
                let (min_h, range, opacity) = crate::spectrum::bar_style();
                let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
                let dim_alpha = ((if self.light_ui { 0x2B2B2Bu32 } else { 0xFFFFFFu32 }) << 8) | alpha;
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
        // 浮窗模式：歌词区可拖动（封面保留给面板开关，不冲突）
        let mut lyrics_col = lyrics_col;
        if floating && !locked {
            lyrics_col = lyrics_col
                .cursor(gpui::CursorStyle::ClosedHand)
                .on_mouse_down(MouseButton::Left, cx.listener(
                    |this, _ev: &gpui::MouseDownEvent, _window, cx| {
                        let Some((x, y, _, _)) = overlay::window_rect(crate::OVERLAY_TITLE)
                        else { return };
                        this.drag = Some(DragState {
                            grab_x: cursor_screen().0,
                            grab_y: cursor_screen().1,
                            win_x: x,
                            win_y: y,
                        });
                        this.overlay_pinned = true; // 拖动期间挂起定时重定位
                        this.notify_visible(cx);
                    },
                ));
        }

        let mut root = gpui::div()
            .on_mouse_up(MouseButton::Right, |_, _, _| overlay::show_taskbar_context_menu())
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
        let mut card = gpui::div().id("floating-card").relative().flex().flex_col().size_full().overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if let Some((grab, width)) = this.resize {
                    let width = (width + (f32::from(ev.position.x) - grab).round() as i32).clamp(200, 2000);
                    config::with(true, |c| c.floating_width = width);
                    this.placement = None;
                    let _ = this.position_overlay_native();
                    cx.notify();
                } else if let Some(drag) = this.drag {
                    let (cx_screen, cy_screen) = cursor_screen();
                    let x = drag.win_x + (cx_screen - drag.grab_x).round() as i32;
                    let y = drag.win_y + (cy_screen - drag.grab_y).round() as i32;
                    if let Some(p) = this.placement {
                        overlay::apply_window_rect(crate::OVERLAY_TITLE, x, y, p.width, p.height);
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.resize = None;
                if this.drag.take().is_some() {
                    if let Some((x, y, _, _)) = overlay::window_rect(crate::OVERLAY_TITLE) {
                        config::with(true, |c| c.floating_pos = Some((x, y)));
                    }
                    this.placement = None;
                    this.overlay_pinned = false;
                }
                cx.notify();
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if FLOATING_MODE.load(Ordering::SeqCst) && !config::peek(|c| c.floating_locked) {
                    this.floating_expanded = *hovered;
                    this.placement = None;
                    let _ = this.position_overlay_native();
                    cx.notify();
                }
            }))
            .child(row);
        if floating_controls {
            card = card.child(self.floating_controls(scale, cx))
                .child(gpui::div().id("floating-resize").absolute().top_0().right_0().size(px(16.0))
                    .cursor(gpui::CursorStyle::ResizeLeftRight).text_color(rgba(0xFFFFFF66)).child("◥")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.resize=Some((ev.position.x.into(),config::peek(|c| c.floating_width))); cx.notify();
                    })));
        }
        card
        .into_any_element()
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
