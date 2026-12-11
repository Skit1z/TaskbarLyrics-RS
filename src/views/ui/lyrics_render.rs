//! GPUI rendering for the lyric overlay.
use super::*;

/// 原版频谱场景的门控：`Always` 模式忽略检索状态；纯音乐/无歌词模式只在非检索时显示。
#[derive(Clone, Copy, Debug, Default)]
struct SceneSpectrumInputs {
    custom_policy: bool,
    spectrum_on: bool,
    searching: bool,
}

fn next_scene_spectrum(inputs: SceneSpectrumInputs, mode: u8) -> bool {
    let SceneSpectrumInputs { custom_policy, spectrum_on, searching } = inputs;
    if custom_policy {
        return spectrum_on && !searching;
    }
    mode == 3 || (spectrum_on && !searching)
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
        let mut pal = palette(if light_background { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark });
        if color_mode.eq_ignore_ascii_case("Custom") {
            if let Some(rgb) = parse_hex_color(&custom_color) {
                pal.sung = rgb;
                // dim 派生参照由纯黑/纯白改为实际背景常量（深 #1C1C1C、浅 #F5F5F5），3:1 公式不变。
                let background: u32 = if light_background { 0xF5F5F5 } else { 0x1C1C1C };
                let channel = |shift: u32| (((rgb >> shift) & 255) * 3_u32 + ((background >> shift) & 255)) / 4_u32;
                let dim = (channel(16) << 16) | (channel(8) << 8) | channel(0);
                pal.unsung = dim;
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
        let (cover_base, gap_base, radius_base, show_cover, single_line, cover_right) = config::peek(|c| {
            (
                c.cover_size.clamp(12.0, 200.0),
                c.cover_gap.clamp(0.0, 240.0),
                c.cover_radius.clamp(0.0, 100.0),
                c.show_cover,
                c.single_line,
                c.appearance.cover_position == "Right",
            )
        });
        let content_height = f32::from(window.viewport_size().height);
        // 任务栏模式封面尺寸钳制为不超过窗口可用高度；浮窗维持配置尺寸。
        let cover_display = if floating {
            cover_base * scale
        } else {
            (cover_base * scale).min(content_height.max(1.0))
        };
        let cover_px = px(cover_display);
        let lyric_height = content_height.max(1.0);
        let gap_px = gap_base * scale;
        let radius_px = (radius_base.min(cover_base / 2.0) * scale).min(cover_display / 2.0);
        let now = Instant::now();
        let cover_progress = self.cover_changed.map(|start| {
            (now.duration_since(start).as_secs_f32() / 0.44).min(1.0)
        }).unwrap_or(if self.previous_cover.is_some() { 0.0 } else { 1.0 });
        let cover_progress = if crate::motion::reduces_motion(cx) { 1.0 } else { cover_progress };
        if cover_progress >= 1.0 {
            if let Some(old) = self.previous_cover.take() { self.retired_covers.push(old); }
            self.cover_changed = None;
        }
        self.release_retired_covers(window);
        let highlighted = self.cover_hovered || self.panel_open || (locked && crate::floating_lock::hovered_for(self.lyrics_title()));
        self.cover_mask.target(if highlighted { 1.0 } else { 0.0 },
            if highlighted { 200 } else { 180 }, Easing::Linear, now, if crate::motion::reduces_motion(cx) { TargetTiming::Immediate } else { TargetTiming::Animated });
        self.cover_icon.target(if self.cover_pressed { 0.9 } else if highlighted { 1.0 } else { 0.92 },
            150, Easing::EaseOut, now, if crate::motion::reduces_motion(cx) { TargetTiming::Immediate } else { TargetTiming::Animated });
        let mask_opacity = self.cover_mask.value(now);
        let icon_scale = self.cover_icon.value(now);

        // 封面：方形，点击开关控制面板；show_cover=false 时整列隐藏
        let mut cover_cell = gpui::div()
            .id("overlay-cover")
            .relative()
            .flex_none()
            .w(cover_px)
            .h(cover_px)
            .mt(px(overlay::cover_vertical_offset(lyric_height, cover_display, if single_line { -1.0 } else { 1.5 } * scale)))
            .ml(px(if cover_right { gap_px } else { 0.0 }))
            .mr(px(if cover_right { 0.0 } else { gap_px }))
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
                    .map(|t| crate::icons::player_icon_source(&t.source))
                    .filter(|asset| asset.as_ref() != "player-other.svg")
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
                        .text_color(rgba(pal.unsung << 8 | ALPHA_DIM)),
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
                    .size(px((19.0 * scale).min(cover_display * 0.58) * icon_scale))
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
        let now = std::time::Instant::now();
        if self.fetching {
            self.searching_since.get_or_insert(now);
        } else if self
            .searching_since
            .is_some_and(|since| now.saturating_duration_since(since) >= Duration::from_millis(450))
        {
            self.searching_since = None;
        }
        let hold_searching = self.searching_since.is_some()
            && self
                .searching_since
                .is_some_and(|since| now.saturating_duration_since(since) < Duration::from_millis(450));
        if hold_searching && lyrics.is_some() && !self.fetching {
            if let Some(t) = track.as_ref() {
                frame = Frame::placeholder(format!("{} - {}　·　找歌词中", t.title, t.artist));
            }
        }
        let policy = config::peek(|c| c.lyric_policy);
        let fallback = policy.and_then(|p| p.resolve(config::LyricResolveInputs { searching: self.fetching || hold_searching, instrumental: self.pure_music, has_lyrics: lyrics.is_some() })).unwrap_or(255);
        if fallback != 255 {
            frame = Frame::placeholder(match fallback {
                0 => if self.fetching || hold_searching { "正在检索歌词…" } else if self.pure_music { "纯音乐" } else { "暂未找到歌词" }.into(),
                2 => track.as_ref().map(|t| format!("{} - {}", t.title, t.artist)).unwrap_or_else(|| "等待播放…".into()),
                _ => String::new(),
            });
        }
        let scanning = frame.scan;
        let next_line_ms = frame.next_start.map(|next| next.saturating_sub(frame.position_ms));
        self.presentation.update(frame, now);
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
        let next_scene = if next_scene_spectrum(SceneSpectrumInputs { custom_policy: policy.is_some(), spectrum_on, searching: self.fetching || hold_searching }, mode) {
            2
        } else if self.fetching || hold_searching {
            1
        } else if lyrics.is_some() {
            0
        } else {
            3
        };
        if next_scene != self.scene_kind {
            self.scene_kind = next_scene;
            if crate::motion::reduces_motion(cx) {
                self.scene_fade = Motion::new(1.0);
            } else {
                self.scene_fade = Motion::new(0.0);
                self.scene_fade.target(1.0, 180, Easing::EaseOut, now, TargetTiming::Animated);
            }
        }
        let scene_opacity = self.scene_fade.value(now);
        let moving = self.presentation.animating(now) || self.cover_mask.active(now)
            || self.cover_icon.active(now) || self.cover_changed.is_some()
            || self.scene_fade.active(now) || hold_searching;
        // 频谱背景层（画在文字下层——gpui 后画的子元素在上，故先放频谱）
        let mut lyrics_col = gpui::div()
            .id("overlay-lyrics")
            .flex_1()
            .min_w_0()
            .h_full()
            .pl(px(3.0 * scale))
            .overflow_hidden()
            .opacity(scene_opacity)
            .relative();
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
            } else { crate::performance::lyric_frame_interval(crate::performance::LyricFrameInputs { transition: moving, scanning, playing }) };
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
            let mut bars = crate::spectrum::bars();
            // 原版在纯音乐/无歌词场景先推送等长的静音条，避免频谱区域短暂空白。
            if bars.is_empty() && next_scene == 2 {
                bars = vec![0.0; crate::config::spectrum_params().bar_count.clamp(8, 32) as usize];
            }
            if !bars.is_empty() {
                let (min_h, range, opacity) = crate::spectrum::bar_style();
                let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
                let dim_alpha = ((if light_background { 0x2B2B2Bu32 } else { 0xFFFFFFu32 }) << 8) | alpha;
                // 平滑在 media 层（前端 rise/fall）已做；reduced 时渲染层把条高量化到 4px 步长。
                let reduced = crate::motion::reduces_motion(cx);
                let strip = gpui::div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w_full()
                    .h(px(48.0 * scale))
                    .child(gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let n = bars.len();
                            if n == 0 { return; }
                            let total = f32::from(bounds.size.width);
                            let gap = 1.0_f32;
                            let bw = ((total - gap * (n as f32 - 1.0).max(0.0)) / n as f32).max(0.0);
                            let bottom = f32::from(bounds.origin.y + bounds.size.height);
                            for (i, v) in bars.iter().enumerate() {
                                let raw_h = (min_h + v * range) * scale;
                                let bh = if reduced { (raw_h / 4.0).floor() * 4.0 } else { raw_h };
                                let x = f32::from(bounds.origin.x) + i as f32 * (bw + gap);
                                let bar = Bounds::new(point(px(x), px(bottom - bh)), size(px(bw), px(bh)));
                                window.paint_quad(gpui::fill(bar, rgba(dim_alpha)));
                            }
                        },
                    ).w_full().h_full());
                lyrics_col = lyrics_col.child(strip);
            }
        }

        // 原版 spectrum-mode 会整体隐藏歌词层，只保留频谱条；纯音乐模式不再叠加“纯音乐”文字。
        if next_scene != 2 {
            lyrics_col = lyrics_col.child(self.presentation.element(Colors {
                base: pal.unsung, sung: pal.sung, secondary: pal.unsung,
            }.with_font_weight(weight), scale, now));
        }

        if !floating && config::peek(|c| c.control_panel_trigger_lyrics) {
            lyrics_col = lyrics_col
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.lyrics_hovered = *hovered;
                    if *hovered && config::peek(|c| c.control_panel_trigger_method == "Hover") && !this.panel_open { this.toggle_panel(cx); }
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    if config::peek(|c| c.control_panel_trigger_method != "Hover") { this.toggle_panel(cx); }
                }))
                .cursor_pointer();
        }
        let mut root = gpui::div()
            .when(!floating, |root| root.on_mouse_up(MouseButton::Right, |_, _, _| overlay::show_taskbar_context_menu()))
            .when(floating, |root| root.on_mouse_up(MouseButton::Right, cx.listener(|_, _, window, cx| {
                crate::context_menu::open_at_cursor(
                    cx,
                    window.scale_factor(),
                    if crate::settings::tool_window_is_light() { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark },
                );
            })))
            .flex()
            .flex_row()
            .overflow_hidden()
            .pl(px(8.0 * scale))
            .pr(px(8.0 * scale))
            .h(px(lyric_height))
            .w_full();

        // 歌词窗口背景与边框（设置页"歌词背景与边框"，对齐原版 showBackground/showBorder）
        let (bg_on, bg_opacity, border_on) = config::peek(|c| {
            (c.show_background, c.background_opacity.clamp(0.0, 1.0), c.show_border)
        });
        // 背景/边框极性与文字同源：Background 模式跟随采样 material_light()，消除同帧不一致。
        let sampled_light = self.material_light();
        if bg_on {
            // 明暗主题自适应底色（浅色任务栏配浅底、深色配深底），透明度按配置
            let base = if sampled_light { 0xF5F5F5u32 } else { 0x1C1C1C };
            root = root.bg(rgba(
                (base << 8) | (bg_opacity * 255.0).round() as u32,
            ));
        }
        if border_on {
            let border = if sampled_light { 0x00000026 } else { 0xFFFFFF33 };
            root = root
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(border));
        }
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

#[cfg(test)]
mod tests {
    use super::{SceneSpectrumInputs, next_scene_spectrum};

    #[test]
    fn spectrum_scene_matches_original_gating() {
        let inputs = |custom_policy, spectrum_on, searching| SceneSpectrumInputs { custom_policy, spectrum_on, searching };
        // 关闭：永远不进入频谱场景。
        assert!(!next_scene_spectrum(inputs(false, false, false), 0));
        // 仅纯音乐：纯音乐且不在检索时。
        assert!(next_scene_spectrum(inputs(false, true, false), 1));
        assert!(!next_scene_spectrum(inputs(false, true, true), 1));
        // 纯音乐或没有找到歌词：非检索时。
        assert!(next_scene_spectrum(inputs(false, true, false), 2));
        assert!(!next_scene_spectrum(inputs(false, true, true), 2));
        // 始终：即使有歌词或正在检索也显示频谱。
        assert!(next_scene_spectrum(inputs(false, true, false), 3));
        assert!(next_scene_spectrum(inputs(false, true, true), 3));
        // 新版歌词回退规则仍让检索态优先。
        assert!(!next_scene_spectrum(inputs(true, true, true), 3));
    }
}

