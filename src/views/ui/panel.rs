//! Taskbar playback control panel.
use super::*;

/// 控制面板打开状态：打开时淡入呈现，关闭时淡出收起。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PanelOpen {
    Open,
    Closed,
}

pub struct ControlPanel {
    pub(super) state: Arc<Mutex<PanelShared>>,
    pub(super) displayed_cover: Option<Arc<gpui::RenderImage>>,
    fade: Motion,
    pub(super) open_requested: bool,
    pub(super) native_visible: bool,
    pub(super) last_paint: Option<Instant>,
    material: Option<crate::material::Material>,
    pub(super) material_phase: MaterialPhase,
    material_scale: f32,
    material_mix: Motion,
    full_paint: Option<Instant>,
    last_opacity: f32,
    paint_count: u32,
    presentation_generation: u64,
    frame_pump_generation: u64,
    pub(super) presented_opacity: f32,
    pub(super) full_presented: Option<Instant>,
    pub(super) presented_frames: u32,
    /// 进度条点击跳转的 bounds（canvas prepaint 捕获，手册 3.4）
    seek_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    focus_handle: gpui::FocusHandle,
}

struct TextTooltip(String);

impl gpui::Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // 原版 .metadata-tooltip：5px 9px 内边距、12px/18px 行高、6px 圆角。
        gpui::div()
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(rgba(if crate::settings::tool_window_is_light() { 0xFFFFFFFF } else { 0x2B2B2BFF }))
            .border_1()
            .border_color(rgba(if crate::settings::tool_window_is_light() { 0x00000026 } else { 0xFFFFFF1F }))
            .text_size(px(12.0))
            .line_height(px(18.0))
            .text_color(rgb(if crate::settings::tool_window_is_light() { 0x1C1D20 } else { 0xF6F7F8 }))
            .child(self.0.clone())
    }
}

impl ControlPanel {
    pub fn preview(cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(Arc::new(Mutex::new(PanelShared {
            title: "Dance The Night (From Barbie The Album)".into(),
            artist: "Dua Lipa".into(), playing: true, cover: None,
            position_ms: 168_000, duration_ms: Some(175_000), source_name: "网易云音乐".into(),
            light_ui: crate::settings::tool_window_is_light(),
            hovered: false,
            dismiss_requested: false,
        })), cx);
        panel.set_open(PanelOpen::Open, cx);
        panel
    }

    pub(super) fn new(state: Arc<Mutex<PanelShared>>, cx: &mut Context<Self>) -> Self {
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
            material: crate::material::Material::new(crate::material::MaterialInputs { light: crate::settings::tool_window_is_light(), floating: false }, 1.0)
                .map_err(|error| eprintln!("panel material: {error}")).ok(),
            seek_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            focus_handle: cx.focus_handle(),
        }
    }

    pub(super) fn set_open(&mut self, open: PanelOpen, cx: &mut Context<Self>) {
        let open = matches!(open, PanelOpen::Open);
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
            Instant::now(), if crate::motion::reduces_motion(cx) { TargetTiming::Immediate } else { TargetTiming::Animated });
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
    pub(super) fn prepare_material(&mut self, scale: f32, cx: &mut Context<Self>) {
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
                    Instant::now(), if !panel.native_visible || crate::motion::reduces_motion(cx) { TargetTiming::Immediate } else { TargetTiming::Animated });
                if std::env::var_os("TLR_PANEL_TRACE").is_some() {
                    eprintln!("[panel] material_ready={ready} commit_ms={}", started.elapsed().as_millis());
                }
                if panel.native_visible { cx.notify(); panel.start_frame_pump(cx); }
            });
        }).detach();
    }

    pub(super) fn hide_immediately(&mut self) {
        self.open_requested = false;
        self.native_visible = false;
        self.presentation_generation = self.presentation_generation.wrapping_add(1);
        self.frame_pump_generation = self.frame_pump_generation.wrapping_add(1);
        self.fade.target(0.0, 0, Easing::EaseOut, Instant::now(), TargetTiming::Immediate);
        if let Some(material) = &self.material { material.hide(); }
        overlay::set_visible(crate::PANEL_TITLE, overlay::Visibility::Hidden);
    }

}

pub(super) fn fmt_time(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60_000, (ms % 60_000) / 1000)
}

impl Render for ControlPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_material(window.scale_factor(), cx);
        let now = Instant::now();
        if crate::motion::reduces_motion(cx) {
            self.fade.target(if self.open_requested { 1.0 } else { 0.0 }, 0,
                Easing::EaseOut, now, TargetTiming::Immediate);
        }
        if self.fade.active(now) || self.material_mix.active(now) { window.request_animation_frame(); }
        if !self.open_requested && !self.fade.active(now) {
            self.hide_immediately();
            if let Some(old) = self.displayed_cover.take() { let _ = window.drop_image(old); }
            return gpui::div().into_any_element();
        }
        if self.open_requested { self.last_paint.get_or_insert(now); }
        let (title, artist, playing, cover, pos_ms, dur_ms, source_name) = {
            let s = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                s.title.clone(),
                s.artist.clone(),
                s.playing,
                s.cover.clone(),
                s.position_ms,
                s.duration_ms,
                s.source_name.clone(),
            )
        };
        // 面板浅/深色板经 tool_window_is_light()（Apps 口径）取得明暗，仍走下方现有分支取值。
        let light = crate::settings::tool_window_is_light();
        if let (true, MaterialPhase::Ready, Some(material), Some(owner)) = (self.native_visible, self.material_phase, &self.material,
            overlay::own_window(crate::PANEL_TITLE).or_else(|| overlay::own_window("TaskbarLyrics 控制面板预览"))) {
            let _ = material.configure(crate::material::MaterialInputs { light, floating: false });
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
                        this.set_open(PanelOpen::Closed, cx);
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
            .border_color(rgba(if light { 0x00000026 } else { 0x3A3A3A88 }))
            .rounded(px(12.0))
            .px_3()
            .py_3()
            .gap_2()
            .font_family(crate::fonts::family());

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
                .line_height(px(20.0))
                .h(px(20.0))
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
                .mt(px(2.0))
                .text_size(px(12.0))
                .line_height(px(16.0))
                .h(px(16.0))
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
        let source_icon = crate::icons::player_icon_source(&source_name);
        let source_badge = if source_icon.as_ref() != "player-other.svg" {
            gpui::img(source_icon.clone())
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(4.0))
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
                .mt(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .child(source_badge)
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(rgb(subtle))
                        .child(source_name),
                ),
        );

        // 原版 .actions { gap: 12px }，两侧按钮 32px、图标 20px，中央 36px 圆按钮。
        let mut buttons = gpui::div().flex_none().flex().flex_row().items_center().gap(px(12.0));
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
                            .size(px(if central { 22.0 } else { 20.0 }))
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
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .bg(rgb(if light { 0xE6E8EB } else { 0x35383D }))
                    .child(match &cover {
                        Some(img) => {
                            gpui::img(img.clone()).w(px(64.0)).h(px(64.0)).into_any_element()
                        }
                        None => {
                            if source_icon.as_ref() != "player-other.svg" {
                                gpui::img(source_icon)
                                    .w(px(64.0))
                                    .h(px(64.0))
                                    .rounded(px(6.0))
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
                                            .size(px(25.0))
                                            .text_color(rgb(subtle)),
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
                    // 原版 range track 4px / radius 2px，thumb 12px。
                    let y = bounds.origin.y + (bounds.size.height - px(4.0)) / 2.0;
                    let bar = Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(4.0)));
                    let fill = Bounds::new(bar.origin, size(px(width * fraction), px(4.0)));
                    window.paint_quad(gpui::fill(bar, rgba(line_color)).corner_radii(px(2.0)));
                    window.paint_quad(gpui::fill(fill, rgb(fill_color)).corner_radii(px(2.0)));
                    let diameter = width.clamp(0.0, 12.0);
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


