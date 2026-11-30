//! 歌词覆盖层：方形封面（点击开关控制面板）+ 双行逐词卡拉OK歌词。
//! 控制面板是第二个 PopUp 窗口，浮在任务栏上方，通过 MEDIA_CMD 原子量下发播放命令。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, point, size, AppContext, Context, Entity, IntoElement, InteractiveElement,
    MouseButton, ParentElement, Render, Styled, Window, WindowHandle,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

use crate::lyrics::{Line, Lyrics, Word};
use crate::{netease, overlay, smtc};

// 配色：随系统深浅色主题切换（任务栏跟随系统主题）
struct Palette {
    unsung: u32,
    sung: u32,
    dim: u32,
}

const ALPHA_DIM: u32 = 0xCC;
const FONT: &str = "Microsoft YaHei UI";
const TEXT_SIZE_PX: f32 = 14.0;
const SUB_SIZE_PX: f32 = 11.5;
const COVER_SIZE_PX: f32 = 36.0;
const PANEL_W_PX: i32 = 300;
const PANEL_H_PX: i32 = 104;

const POLL_MS: u64 = 300;
const SMOOTH_FRAME_MS: u64 = 40; // 卡拉OK平滑帧
const REPOSITION_EVERY_TICKS: u32 = 8; // 主题色刷新周期；窗口对齐每 tick 都做

/// 面板按钮 → 轮询循环下发命令（0=无，1=播放/暂停，2=下一首，3=上一首）
static MEDIA_CMD: AtomicU8 = AtomicU8::new(0);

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

/// 读系统"应用使用浅色模式"设置（任务栏配色跟随它）。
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

struct FetchRequest {
    key: String,
    title: String,
    artist: String,
    song_id: Option<u64>,
}

/// 歌词覆盖层 → 控制面板的共享快照（避免面板渲染时同步读实体触发借用冲突）。
#[derive(Default, Clone)]
pub struct PanelShared {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

enum TickAction {
    FetchLyrics(FetchRequest),
    FetchCover(IRandomAccessStreamReference, String),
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
    panel_state: Arc<Mutex<PanelShared>>,
    tick: u32,
    overlay_pinned: bool,
    light_ui: bool,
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
            panel_state: Arc::new(Mutex::new(PanelShared::default())),
            tick: 0,
            overlay_pinned: false,
            light_ui: false,
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        // 平滑重绘：SMTC 快照的位置是插值的，40ms 一帧让逐词变色精确落在词边界
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(SMOOTH_FRAME_MS))
                    .await;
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

                if smtc.is_none() {
                    smtc = smtc::Smtc::connect().await.ok();
                }

                // SMTC 读取是真异步（windows-future Completed+waker），await 不阻塞 UI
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
                        // 重活放后台执行器（手册 9.4）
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
                            state.cover = img;
                            state.cover_key = key;
                            cx.notify();
                        });
                    }
                    None => {}
                }
            }
        })
        .detach();
    }

    /// 一次轮询：维护窗口、吸收快照、安排取词/取封面。
    fn poll_tick(
        &mut self,
        snapshot: Option<smtc::TrackSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<TickAction> {
        self.tick = self.tick.wrapping_add(1);

        // 每 tick 都重新对齐 + 重申置顶（托盘弹层压 z 序时 300ms 内自愈）
        if !self.overlay_pinned || self.tick % REPOSITION_EVERY_TICKS == 0 {
            if overlay::apply_overlay(crate::OVERLAY_TITLE, crate::OVERLAY_WIDTH_PX) {
                self.overlay_pinned = true;
            }
            self.light_ui = system_uses_light_theme();
        }

        match snapshot {
            Some(track) => {
                let key = track.key();
                let song_changed = self.track.as_ref().map(|t| t.key()).as_ref() != Some(&key);
                {
                    let mut shared = self.panel_state.lock().unwrap();
                    shared.title = track.title.clone();
                    shared.artist = track.artist.clone();
                    shared.playing = track.playing;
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
                }
                // 面板还开着但没有会话了，关掉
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

        let bounds = gpui::Bounds {
            origin: point(px(x as f32), px(y as f32)),
            size: size(px(w as f32), px(h as f32)),
        };
        let opts = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(crate::PANEL_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            focus: false,
            kind: gpui::WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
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

        // 封面：方形，点击开关控制面板
        let mut cover_cell = gpui::div()
            .flex_none()
            .w(px(COVER_SIZE_PX))
            .h(px(COVER_SIZE_PX))
            .mt(px(6.0))
            .ml(px(6.0))
            .mr(px(8.0))
            .rounded(px(3.0))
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
            cover_cell = cover_cell.child(gpui::img(img.clone()).w(px(COVER_SIZE_PX)).h(px(COVER_SIZE_PX)));
        } else {
            cover_cell = cover_cell.child(
                gpui::svg()
                    .path("note.svg")
                    .size(px(20.0))
                    .text_color(rgba(pal.dim << 8 | ALPHA_DIM)),
            );
        }

        // 歌词列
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

        // 主行 + 副行固定两行结构：副行无内容时也占位，避免垂直居中重排导致整列上跳
        if let (Some(track), Some(lyrics)) = (track.as_ref(), lyrics.as_ref()) {
            let pos = track.effective_position_ms();
            if lyrics.is_pure_music() {
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(px(TEXT_SIZE_PX))
                            .line_height(px(18.0))
                            .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                            .child("纯音乐"),
                    )
                    .child(empty_sub_row());
            } else if let Some(line) = lyrics.line_at(pos) {
                lyrics_col =
                    lyrics_col.child(render_karaoke_line(lyrics.word_level, line, pos, &pal));
                let sub = line
                    .translation
                    .clone()
                    .or_else(|| lyrics.next_line(pos).map(|l| plain_text(&l.words)))
                    .unwrap_or_default();
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(px(SUB_SIZE_PX))
                            .line_height(px(15.0))
                            .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .h(px(15.0)),
                    )
                    .child(sub);
            } else if let Some(first) = lyrics.lines.first() {
                // 前奏：显示第一行（灰）+ 空副行
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(px(TEXT_SIZE_PX))
                            .line_height(px(18.0))
                            .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .child(plain_text(&first.words)),
                    )
                    .child(empty_sub_row());
            } else {
                lyrics_col = lyrics_col
                    .child(
                        gpui::div()
                            .text_size(px(TEXT_SIZE_PX))
                            .line_height(px(18.0))
                            .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                            .overflow_hidden()
                            .child("…"),
                    )
                    .child(empty_sub_row());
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
                        .text_size(px(TEXT_SIZE_PX))
                        .line_height(px(18.0))
                        .text_color(rgba(pal.unsung << 8 | ALPHA_DIM))
                        .overflow_hidden()
                        .child(placeholder),
                )
                .child(empty_sub_row());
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

/// 副行占位（固定 15px，防止主列内容高度变化引发上跳）。
fn empty_sub_row() -> gpui::AnyElement {
    gpui::div()
        .text_size(px(SUB_SIZE_PX))
        .line_height(px(15.0))
        .h(px(15.0))
        .into_any_element()
}

fn plain_text(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect()
}

/// 当前行：逐词卡拉OK（YRC 多词）或整行变色（LRC / 单词行）。
fn render_karaoke_line(
    word_level: bool,
    line: &Line,
    pos_ms: u64,
    pal: &Palette,
) -> gpui::AnyElement {
    let mut row = gpui::div()
        .flex()
        .flex_row()
        .overflow_hidden()
        .text_size(px(TEXT_SIZE_PX))
        .line_height(px(18.0));

    if word_level && line.words.len() > 1 {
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
    let frame = image::Frame::new(image::RgbaImage::from_raw(w, h, bgra)?);
    Some(Arc::new(gpui::RenderImage::new(vec![frame])))
}

/// 控制面板窗口：歌曲信息 + 上一首/播放暂停/下一首。
pub struct ControlPanel {
    state: Arc<Mutex<PanelShared>>,
}

impl ControlPanel {
    fn new(state: Arc<Mutex<PanelShared>>, cx: &mut Context<Self>) -> Self {
        // 自驱动重绘：歌词覆盖层每 300ms 刷新共享快照，这里同样周期刷新
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MS))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        Self { state }
    }
}

impl Render for ControlPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, artist, playing) = {
            let shared = self.state.lock().unwrap();
            (shared.title.clone(), shared.artist.clone(), shared.playing)
        };
        let pal = palette(false); // 面板固定深色

        let mut panel = gpui::div()
            .flex()
            .flex_col()
            .justify_center()
            .h_full()
            .w_full()
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(rgba(0x1F1F1FF2))
            .border_1()
            .border_color(rgba(0x3A3A3A88))
            .rounded(px(8.0))
            .px_3()
            .gap_1()
            .font_family(FONT);

        panel = panel.child(
            gpui::div()
                .text_size(px(13.0))
                .line_height(px(17.0))
                .text_color(rgb(0xEDEDED))
                .overflow_hidden()
                .child(title),
        );
        panel = panel.child(
            gpui::div()
                .text_size(px(11.0))
                .line_height(px(14.0))
                .text_color(rgba(pal.dim << 8 | ALPHA_DIM))
                .overflow_hidden()
                .child(artist),
        );

        let mut actions = gpui::div().flex().flex_row().mt_1().items_center();
        actions = actions.child(icon_button("prev.svg", 3, pal.sung));
        let toggle_glyph = if playing { "pause.svg" } else { "play.svg" };
        actions = actions.child(icon_button(toggle_glyph, 1, pal.sung));
        actions = actions.child(icon_button("next.svg", 2, pal.sung));
        panel.child(actions)
    }
}

fn icon_button(svg_path: &'static str, cmd: u8, color: u32) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .w(px(34.0))
        .h(px(34.0))
        .mr_2()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(rgba(0xFFFFFF26)))
        .on_mouse_down(MouseButton::Left, move |_, _, _| {
            MEDIA_CMD.store(cmd, Ordering::SeqCst)
        })
        .child(
            gpui::svg()
                .path(svg_path)
                .size(px(18.0))
                .text_color(rgb(color)),
        )
        .into_any_element()
}
