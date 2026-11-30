//! 歌词覆盖层：方形封面（点击开关控制面板）+ 双行逐词卡拉OK歌词。
//! 控制面板 1:1 对齐原版：封面/歌名/歌手/来源行 + 进度条（可点击跳转）+ 圆形播放按钮。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, point, size, AppContext, Bounds, Context, Entity, IntoElement, InteractiveElement,
    MouseButton, ParentElement, Render, Styled, Window, WindowHandle, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, TitlebarOptions,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use crate::lyrics::{Line, Lyrics, Word};
use crate::{netease, overlay, settings, smtc, tray};

// ===== 用户设置（原子量，设置窗口/托盘共同读写） =====
pub static SHOW_TRANSLATION: AtomicBool = AtomicBool::new(true);
pub static WORD_SCAN_ON: AtomicBool = AtomicBool::new(true);
pub static LYRICS_VISIBLE: AtomicBool = AtomicBool::new(true);
pub static FLOATING_MODE: AtomicBool = AtomicBool::new(false);
pub static TRACK_OFFSET_MS: AtomicI64 = AtomicI64::new(0);
pub static SEEK_MS: AtomicI64 = AtomicI64::new(-1);
pub static OVERLAY_WIDTH: AtomicI32 = AtomicI32::new(420);
pub static SCALE_PERCENT: AtomicU32 = AtomicU32::new(100);
/// 全屏应用激活时自动隐藏（退出后恢复）；由 300ms 轮询写入，渲染/定位循环读取
pub static FULLSCREEN_HIDDEN: AtomicBool = AtomicBool::new(false);

// 面板按钮 → 轮询循环下发命令（0=无，1=播放/暂停，2=下一首，3=上一首）
static MEDIA_CMD: AtomicU8 = AtomicU8::new(0);

struct Palette {
    unsung: u32,
    sung: u32,
    dim: u32,
}

const ALPHA_DIM: u32 = 0xCC;
const FONT: &str = "Microsoft YaHei UI";
const TEXT_SIZE_PX: f32 = 15.0;
const SUB_SIZE_PX: f32 = 12.0;
const COVER_SIZE_PX: f32 = 40.0;

const POLL_MS: u64 = 300;
const SMOOTH_FRAME_MS: u64 = 40;
const REPOSITION_EVERY_TICKS: u32 = 8;

fn palette(light: bool) -> Palette {
    if light {
        Palette {
            unsung: 0x2B2B2B,
            sung: 0xC4302B,
            dim: 0x6E6E6E,
        }
    } else {
        Palette {
            unsung: 0xEDEDED,
            sung: 0xEC4141,
            dim: 0x9A9A9A,
        }
    }
}

fn system_uses_light_theme() -> bool {
    use windows::core::{PCWSTR, HSTRING};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = HSTRING::from("AppsUseLightTheme");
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

fn source_display_name(source: &str) -> &'static str {
    let s = source.to_ascii_lowercase();
    if s.contains("cloudmusic") {
        "网易云音乐"
    } else if s.contains("qqmusic") {
        "QQ 音乐"
    } else if s.contains("kugou") {
        "酷狗音乐"
    } else {
        "系统媒体"
    }
}

struct FetchRequest {
    key: String,
    title: String,
    artist: String,
    song_id: Option<u64>,
}

enum TickAction {
    FetchLyrics(FetchRequest),
    FetchCover(IRandomAccessStreamReference, String),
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
    pub source_name: &'static str,
}

pub struct LyricOverlay {
    track: Option<smtc::TrackSnapshot>,
    lyrics: Option<Arc<Lyrics>>,
    cover: Option<Arc<gpui::RenderImage>>,
    lyrics_key: String,
    cover_key: String,
    fetching: bool,
    pure_music: bool,
    pending_cover: Option<(IRandomAccessStreamReference, String)>,
    panel: Option<WindowHandle<ControlPanel>>,
    /// SMTC 瞬断宽限起点（切歌间隙不清内容）
    gap_since: Option<std::time::Instant>,
    panel_state: Arc<Mutex<PanelShared>>,
    tick: u32,
    overlay_pinned: bool,
    light_ui: bool,
    /// 换行动画起点（原版：新行自下方滑入并淡入，~200ms ease-out）
    line_changed_at: Option<std::time::Instant>,
    last_line_start: u64,
}

impl LyricOverlay {
    pub fn new() -> Self {
        Self {
            track: None,
            lyrics: None,
            cover: None,
            lyrics_key: String::new(),
            cover_key: String::new(),
            fetching: false,
            pure_music: false,
            pending_cover: None,
            panel: None,
            gap_since: None,
            panel_state: Arc::new(Mutex::new(PanelShared::default())),
            tick: 0,
            overlay_pinned: false,
            light_ui: false,
            line_changed_at: None,
            last_line_start: 0,
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        // 平滑重绘：SMTC 快照的位置是插值的，40ms 一帧让逐词变色精确落在词边界
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(SMOOTH_FRAME_MS))
                    .await;
                // 每 40ms 重申置顶：点击任务栏等把我们压下去时立即自愈
                if LYRICS_VISIBLE.load(Ordering::SeqCst)
                    && !FULLSCREEN_HIDDEN.load(Ordering::SeqCst)
                {
                    overlay::ensure_topmost(crate::OVERLAY_TITLE);
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let mut smtc: Option<smtc::Smtc> = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MS))
                    .await;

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

                // 全屏应用（游戏/全屏视频）时自动隐藏，退出后恢复。
                // 原版歌词嵌在任务栏里、全屏时被系统连任务栏一起盖掉；
                // 我们是独立置顶窗口，需要主动隐藏来复刻这一行为。
                let fs = overlay::is_fullscreen_app_active();
                let was = FULLSCREEN_HIDDEN.swap(fs, Ordering::SeqCst);
                if fs != was {
                    if fs {
                        overlay::set_visible(crate::OVERLAY_TITLE, false);
                    } else if LYRICS_VISIBLE.load(Ordering::SeqCst) {
                        overlay::set_visible(crate::OVERLAY_TITLE, true);
                    }
                }

                if smtc.is_none() {
                    smtc = smtc::Smtc::connect().await.ok();
                }

                let snapshot = match &smtc {
                    Some(s) => s.poll().await,
                    None => None,
                };

                let action = this
                    .update(cx, |state, cx| state.poll_tick(snapshot, cx))
                    .ok()
                    .flatten();

                match action {
                    Some(TickAction::FetchLyrics(req)) => {
                        let lyrics = cx
                            .background_executor()
                            .spawn(async move {
                                netease::fetch_lyrics_blocking(&req.title, &req.artist, req.song_id)
                            })
                            .await;
                        let _ =
                            this.update(cx, |state, cx| state.set_lyrics(&req.key, lyrics, cx));
                    }
                    Some(TickAction::FetchCover(thumb, key)) => {
                        // WinRT 流对象非 Send，不能进 background_executor；解码量级小，UI 执行器直接 await
                        let img = load_cover(thumb).await;
                        let _ = this.update(cx, |state, cx| {
                            state.cover = img.clone();
                            state.cover_key = key;
                            if let Ok(mut shared) = state.panel_state.lock() {
                                shared.cover = img;
                            }
                            cx.notify();
                        });
                    }
                    None => {}
                }
            }
        })
        .detach();
    }

    /// 一次轮询：托盘命令、窗口维护、吸收快照、安排取词/取封面。
    fn poll_tick(
        &mut self,
        snapshot: Option<smtc::TrackSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<TickAction> {
        self.tick = self.tick.wrapping_add(1);

        // 全屏隐藏时收起控制面板（全屏下无意义且会遮挡）
        if FULLSCREEN_HIDDEN.load(Ordering::SeqCst) && self.panel.is_some() {
            self.close_panel(cx);
        }

        // ===== 托盘命令 =====
        match tray::TRAY_CMD.swap(tray::CMD_NONE, Ordering::SeqCst) {
            tray::CMD_NONE => {}
            tray::CMD_TOGGLE_VISIBLE => {
                let now = !LYRICS_VISIBLE.load(Ordering::SeqCst);
                LYRICS_VISIBLE.store(now, Ordering::SeqCst);
                overlay::set_visible(crate::OVERLAY_TITLE, now);
            }
            tray::CMD_TOGGLE_TRANSLATION => {
                cx.notify();
            }
            tray::CMD_TOGGLE_WORD_SCAN => {
                cx.notify();
            }
            tray::CMD_OPEN_SETTINGS => {
                settings::toggle_window(cx);
            }
            tray::CMD_EXIT => std::process::exit(0),
            tray::CMD_TOGGLE_PANEL => self.toggle_panel(cx),
            tray::CMD_FLOATING_MODE => {
                FLOATING_MODE.store(true, Ordering::SeqCst);
                self.overlay_pinned = false;
            }
            tray::CMD_TASKBAR_MODE => {
                FLOATING_MODE.store(false, Ordering::SeqCst);
                self.overlay_pinned = false;
            }
            code if (10..=14).contains(&code) => {
                let delta: i64 = match code {
                    10 => -500,
                    11 => -100,
                    12 => 100,
                    13 => 500,
                    _ => 0,
                };
                let now = if delta == 0 {
                    0
                } else {
                    (TRACK_OFFSET_MS.load(Ordering::SeqCst) + delta).clamp(-5000, 5000)
                };
                TRACK_OFFSET_MS.store(now, Ordering::SeqCst);
            }
            _ => {}
        }

        // ===== 窗口定位 =====
        // 全屏隐藏期间跳过定位（place_window 带 SWP_SHOWWINDOW，执行会把窗口顶回来）
        if !FULLSCREEN_HIDDEN.load(Ordering::SeqCst)
            && LYRICS_VISIBLE.load(Ordering::SeqCst)
            && (!self.overlay_pinned || self.tick % REPOSITION_EVERY_TICKS == 0)
        {
            if FLOATING_MODE.load(Ordering::SeqCst) {
                if let Some(rect) = overlay::taskbar_rect() {
                    let w = OVERLAY_WIDTH.load(Ordering::SeqCst).min(rect.right - rect.left);
                    let y = (rect.top - 64).max(0);
                    if overlay::apply_window_rect(
                        crate::OVERLAY_TITLE,
                        rect.left + 60,
                        y,
                        w,
                        48,
                    ) {
                        self.overlay_pinned = true;
                    }
                }
            } else if overlay::apply_overlay(
                crate::OVERLAY_TITLE,
                OVERLAY_WIDTH.load(Ordering::SeqCst),
            ) {
                self.overlay_pinned = true;
            }
            if self.tick % REPOSITION_EVERY_TICKS == 0 {
                self.light_ui = system_uses_light_theme();
            }
        }

        // ===== 快照吸收 =====
        match snapshot {
            Some(track) => {
                self.gap_since = None;
                let key = track.key();
                let song_changed = self.track.as_ref().map(|t| t.key()).as_ref() != Some(&key);
                {
                    let mut shared = self.panel_state.lock().unwrap();
                    shared.title = track.title.clone();
                    shared.artist = track.artist.clone();
                    shared.playing = track.playing;
                    shared.cover = self.cover.clone();
                    shared.position_ms = track.effective_position_ms();
                    shared.duration_ms = track.duration_ms;
                    shared.source_name = source_display_name(&track.source);
                }
                self.track = Some(track);

                if song_changed {
                    self.lyrics = None;
                    self.pure_music = false;
                    self.cover = None;
                    self.cover_key.clear();
                    self.lyrics_key = key.clone();
                    self.fetching = true;
                    self.pending_cover = self
                        .track
                        .as_ref()
                        .and_then(|t| t.thumb.clone())
                        .map(|t| (t, key.clone()));
                    let track = self.track.as_ref().expect("just set").clone();
                    return Some(TickAction::FetchLyrics(FetchRequest {
                        key,
                        title: track.title,
                        artist: track.artist,
                        song_id: track.song_id,
                    }));
                }
                if !self.fetching {
                    if let Some((thumb, key)) = self.pending_cover.take() {
                        return Some(TickAction::FetchCover(thumb, key));
                    }
                }
            }
            None => {
                // 切歌间隙宽限：SMTC 瞬间无会话/无标题时保留最后内容 5 秒，
                // 避免"点击任务栏时歌词闪没"的观感
                match self.gap_since {
                    None => {
                        self.gap_since = Some(std::time::Instant::now());
                    }
                    Some(t0) => {
                        if t0.elapsed() < Duration::from_secs(5) {
                            cx.notify();
                            return None;
                        }
                    }
                }
                self.track = None;
                self.lyrics = None;
                self.cover = None;
                self.pure_music = false;
                self.lyrics_key.clear();
                self.cover_key.clear();
                self.pending_cover = None;
                self.fetching = false;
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

        cx.notify();
        None
    }

    fn set_lyrics(&mut self, key: &str, lyrics: Option<Lyrics>, cx: &mut Context<Self>) {
        if self.lyrics_key == key && self.fetching {
            self.pure_music = lyrics
                .as_ref()
                .map(|l| l.is_pure_music())
                .unwrap_or(false);
            self.lyrics = lyrics.map(Arc::new);
            self.fetching = false;
            cx.notify();
        }
    }

    /// 封面点击：开/关任务栏上方的控制面板。
    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.panel.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
            return;
        }

        let Some(rect) = overlay::taskbar_rect() else { return };
        let (w, h) = (crate::PANEL_W_PX, crate::PANEL_H_PX);
        let x = rect.left;
        let y = rect.top - h - 4;

        let bounds = Bounds {
            origin: point(px(x as f32), px(y as f32)),
            size: size(px(w as f32), px(h as f32)),
        };
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(crate::PANEL_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: false,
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
        }
        cx.notify();
    }

    fn close_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.panel.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
        }
    }
}

impl Render for LyricOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(self.light_ui);
        let track = self.track.clone();
        let lyrics = self.lyrics.clone();
        let scale = SCALE_PERCENT.load(Ordering::SeqCst) as f32 / 100.0;
        let main_size = px(TEXT_SIZE_PX * scale);
        let sub_size = px(SUB_SIZE_PX * scale);
        let cover_px = px(COVER_SIZE_PX * scale);

        // 封面：方形，点击开关控制面板
        let mut cover_cell = gpui::div()
            .flex_none()
            .w(cover_px)
            .h(cover_px)
            .mt(px(6.0 * scale))
            .ml(px(6.0 * scale))
            .mr(px(8.0 * scale))
            .rounded(px(5.0))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(rgba(pal.dim << 8 | 0x40)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| this.toggle_panel(cx)),
            );
        if let Some(img) = &self.cover {
            cover_cell = cover_cell.child(gpui::img(img.clone()).w(cover_px).h(cover_px));
        } else {
            cover_cell = cover_cell.child(
                gpui::svg()
                    .path("note.svg")
                    .size(px(20.0 * scale))
                    .text_color(rgba(pal.dim << 8 | ALPHA_DIM)),
            );
        }

        // 歌词列（固定两行结构：副行无内容时也占位，防止垂直重排上跳）
        let mut lyrics_col = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .overflow_hidden()
            .flex_1()
            .min_w_0()
            .h_full()
            .pl_1()
            .font_family(FONT);

        // 换行动画进度：新行自下方滑入，200ms ease-out cubic（对齐原版平滑切换）
        let mut anim: f32 = 1.0;
        if let (Some(track), Some(lyrics)) = (track.as_ref(), lyrics.as_ref()) {
            let pos_now = track
                .effective_position_ms()
                .saturating_add_signed(TRACK_OFFSET_MS.load(Ordering::SeqCst));
            let cur_start = lyrics.line_at(pos_now).map(|l| l.start_ms).unwrap_or(u64::MAX);
            if cur_start != self.last_line_start {
                self.last_line_start = cur_start;
                self.line_changed_at = Some(std::time::Instant::now());
            }
            if let Some(t0) = self.line_changed_at {
                let t = (t0.elapsed().as_millis() as f32 / 200.0).min(1.0);
                anim = 1.0 - (1.0 - t).powi(3);
            }
        }
        let slide = px((1.0 - anim) * 6.0 * scale);

        if let (Some(track), Some(lyrics)) = (track.as_ref(), lyrics.as_ref()) {
            let pos = track
                .effective_position_ms()
                .saturating_add_signed(TRACK_OFFSET_MS.load(Ordering::SeqCst));
            if lyrics.is_pure_music() {
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(main_size)
                            .line_height(px(20.0 * scale))
                            .relative()
                            .top(slide)
                            .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                            .child("纯音乐"),
                    )
                    .child(empty_sub_row(sub_size, scale));
            } else if let Some(line) = lyrics.line_at(pos) {
                lyrics_col = lyrics_col
                    .child(render_karaoke_line(lyrics.word_level, line, pos, &pal, scale, slide));

                let mut sub = String::new();
                if SHOW_TRANSLATION.load(Ordering::SeqCst) {
                    sub = line
                        .translation
                        .clone()
                        .or_else(|| lyrics.next_line(pos).map(|l| plain_text(&l.words)))
                        .unwrap_or_default();
                }
                // 注意：sub 必须是样式 div 的 child。曾误作兄弟节点挂到 lyrics_col 上，
                // 裸字符串自带的默认行盒把整体撑爆、两行歌词一起被裁——文本截断的元凶之一。
                lyrics_col = lyrics_col.child(
                    gpui::div()
                        .text_size(sub_size)
                        .line_height(px(17.0 * scale))
                        .h(px(17.0 * scale))
                        .relative()
                        .top(slide * 0.6)
                        .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                        .overflow_hidden()
                        .child(sub),
                );
            } else if let Some(first) = lyrics.lines.first() {
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(main_size)
                            .line_height(px(20.0 * scale))
                            .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .child(plain_text(&first.words)),
                    )
                    .child(empty_sub_row(sub_size, scale));
            } else {
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(main_size)
                            .line_height(px(20.0 * scale))
                            .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .child("…"),
                    )
                    .child(empty_sub_row(sub_size, scale));
            }
        } else {
            let placeholder = match track.as_ref() {
                Some(t) => {
                    if self.fetching {
                        format!("{} - {}　·　找歌词中", t.title, t.artist)
                    } else {
                        format!("{} - {}　·　暂无歌词", t.title, t.artist)
                    }
                }
                None => "等待播放…".to_string(),
            };
            lyrics_col = lyrics_col
                .child(
                    gpui::div()
                        .text_size(main_size)
                        .line_height(px(20.0 * scale))
                        .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                        .overflow_hidden()
                        .child(placeholder),
                )
                .child(empty_sub_row(sub_size, scale));
        }

        gpui::div()
            .flex()
            .flex_row()
            .overflow_hidden()
            .h_full()
            .w_full()
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .child(cover_cell)
            .child(lyrics_col)
    }
}

fn empty_sub_row(sub_size: gpui::Pixels, scale: f32) -> gpui::AnyElement {
    gpui::div()
        .text_size(sub_size)
        .line_height(px(17.0 * scale))
        .h(px(17.0 * scale))
        .into_any_element()
}

fn plain_text(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect()
}

/// 当前行：逐词卡拉OK（YRC 多词，可被"逐字扫描"开关降级）或整行变色。
fn render_karaoke_line(
    word_level: bool,
    line: &Line,
    pos_ms: u64,
    pal: &Palette,
    scale: f32,
    slide: gpui::Pixels,
) -> gpui::AnyElement {
    let mut row = gpui::div()
        .flex()
        .flex_row()
        .overflow_hidden()
        .relative()
        .top(slide)
        .text_size(px(TEXT_SIZE_PX * scale))
        .line_height(px(20.0 * scale));

    if word_level && WORD_SCAN_ON.load(Ordering::SeqCst) && line.words.len() > 1 {
        for word in &line.words {
            let sung = pos_ms >= word.end_ms;
            let active = pos_ms >= word.start_ms && !sung;
            let color = if sung || active { pal.sung } else { pal.unsung };
            row = row.child(
                gpui::div()
                    .flex_none()
                    .text_color(rgb(color))
                    .child(word.text.clone()),
            );
        }
    } else {
        let text = plain_text(&line.words);
        let color = if pos_ms >= line.start_ms {
            pal.sung
        } else {
            pal.unsung
        };
        row = row.child(
            gpui::div()
                .flex_none()
                .text_color(rgb(color))
                .child(text),
        );
    }

    row.into_any_element()
}

/// SMTC 封面字节流 → 解码 → BGRA RenderImage（手册 3.3：需交换 R/B 通道）。
async fn load_cover(thumb: IRandomAccessStreamReference) -> Option<Arc<gpui::RenderImage>> {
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

    let dyn_img = image::load_from_memory(&bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    // 圆角烤进位图：gpui 的 rounded+overflow_hidden 不裁剪 img 子元素（实测方角），
    // 圆角率 12.5%（覆盖层 40px 显示→5px、面板 64px 显示→8px，与原版一致）
    round_alpha_corners(&mut bgra, w, h);
    let frame = image::Frame::new(image::RgbaImage::from_raw(w, h, bgra)?);
    Some(Arc::new(gpui::RenderImage::new(vec![frame])))
}

/// 抗锯齿圆角 alpha 蒙版（四角 12.5% 半径圆）。
fn round_alpha_corners(bgra: &mut [u8], w: u32, h: u32) {
    let r = (w.min(h) as f32 * 0.125).max(1.0);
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
pub struct ControlPanel {
    state: Arc<Mutex<PanelShared>>,
    /// 进度条点击跳转的 bounds（canvas prepaint 捕获，手册 3.4）
    seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
}

impl ControlPanel {
    fn new(state: Arc<Mutex<PanelShared>>, cx: &mut Context<Self>) -> Self {
        // 面板重绘：进度条 100ms 一帧足够平滑
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        Self {
            state,
            seek_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
        }
    }
}

fn fmt_time(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, (ms % 60_000) / 1000)
}

impl Render for ControlPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, artist, playing, cover, pos_ms, dur_ms, source_name) = {
            let s = self.state.lock().unwrap();
            (
                s.title.clone(),
                s.artist.clone(),
                s.playing,
                s.cover.clone(),
                s.position_ms,
                s.duration_ms,
                s.source_name,
            )
        };
        let duration = dur_ms.unwrap_or(0);
        let fraction = if duration > 0 {
            (pos_ms as f32 / duration as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut panel = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .h_full()
            .w_full()
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(rgba(0x232323F2))
            .border_1()
            .border_color(rgba(0x3A3A3A88))
            .rounded(px(8.0))
            .px_3()
            .py_2()
            .gap_1()
            .font_family(FONT);

        // 上排：封面 + 信息 + 圆形按钮
        let mut info_col = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .overflow_hidden()
            .flex_1()
            .min_w_0();
        info_col = info_col.child(
            gpui::div()
                .text_size(px(14.0))
                .line_height(px(18.0))
                .text_color(rgb(0xF0F0F0))
                .overflow_hidden()
                .child(title),
        );
        info_col = info_col.child(
            gpui::div()
                .text_size(px(11.5))
                .line_height(px(15.0))
                .text_color(rgba(0xB9B9B9D9))
                .overflow_hidden()
                .child(artist),
        );
        // 来源行：红色音符 + 来源名
        info_col = info_col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    gpui::svg()
                        .path("note.svg")
                        .size(px(11.0))
                        .text_color(rgb(0xEC4141)),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(rgb(0xEDEDED))
                        .child(source_name),
                ),
        );

        let mut buttons = gpui::div().flex().flex_row().items_center().gap_1();
        for (glyph_default, cmd) in [("prev.svg", 3u8), ("pause.svg", 1u8), ("next.svg", 2u8)] {
            let glyph = if glyph_default == "pause.svg" && !playing {
                "play.svg"
            } else {
                glyph_default
            };
            let id = gpui::SharedString::new(format!("panel-btn-{cmd}"));
            buttons = buttons.child(
                gpui::div()
                    .id(id)
                    .flex_none()
                    .w(px(32.0))
                    .h(px(32.0))
                    .rounded_full()
                    .bg(rgb(0x3D3D3D))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(0x4A4A4A)))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        MEDIA_CMD.store(cmd, Ordering::SeqCst)
                    })
                    .child(
                        gpui::svg()
                            .path(glyph)
                            .size(px(14.0))
                            .text_color(rgb(0xF2F2F2)),
                    ),
            );
        }

        let top_row = gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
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
                        None => gpui::div()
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
                            .into_any_element(),
                    }),
            )
            .child(info_col)
            .child(buttons);

        // 下排：当前时间 + 进度条（点击跳转）+ 总时长
        let seek_bounds = std::rc::Rc::clone(&self.seek_bounds);
        let seek_bounds_for_paint = std::rc::Rc::clone(&self.seek_bounds);
        let track_bar = gpui::div()
            .id("seek-track")
            .flex_1()
            .min_w_0()
            .h(px(14.0))
            .flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, move |ev: &gpui::MouseDownEvent, _, _| {
                if let Some(bounds) = seek_bounds.get() {
                    let x = ev.position.x - bounds.origin.x;
                    let frac = (f32::from(x) / f32::from(bounds.size.width)).clamp(0.0, 1.0);
                    if duration > 0 {
                        SEEK_MS.store((frac * duration as f32) as i64, Ordering::SeqCst);
                    }
                }
            })
            .child({
                // 已播放部分的宽度按捕获的 bounds 实时换算（gpui 无百分比宽度）
                let fill_w = match seek_bounds_for_paint.get() {
                    Some(b) => f32::from(b.size.width) * fraction,
                    None => 0.0,
                };
                gpui::div()
                    .relative()
                    .w_full()
                    .h(px(3.0))
                    .rounded_full()
                    .bg(rgb(0x4D4D4D))
                    .child(
                        gpui::div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .rounded_full()
                            .bg(rgb(0xE8E8E8))
                            .w(px(fill_w)),
                    )
                    .child(
                        gpui::div()
                            .absolute()
                            .h(px(9.0))
                            .w(px(9.0))
                            .rounded_full()
                            .bg(rgb(0xEDEDED))
                            .top(px(-3.0))
                            .left(px((fill_w - 4.0).max(0.0))),
                    )
            });

        let bottom_row = gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                gpui::div()
                    .text_size(px(10.0))
                    .text_color(rgba(0xB9B9B9D9))
                    .child(fmt_time(pos_ms)),
            )
            .child(track_bar)
            .child(
                gpui::div()
                    .text_size(px(10.0))
                    .text_color(rgba(0xB9B9B9D9))
                    .child(fmt_time(duration)),
            );

        // 进度条 bounds 捕获（canvas prepaint，手册 3.4）
        let sink = std::rc::Rc::clone(&self.seek_bounds);
        let bounds_capture = gpui::canvas(
            move |bounds, _window, _cx| {
                sink.set(Some(bounds));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        panel = panel.child(top_row).child(bottom_row).child(bounds_capture);
        panel
    }
}
