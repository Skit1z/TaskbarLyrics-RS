//! Floating window placement, gestures, and companion controls.
use super::*;

/// 左键在浮窗手势中的按住状态：按住继续手势，松开时落盘结束。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PointerHeld {
    Held,
    Released,
}

impl LyricOverlay {
    pub(super) fn sync_floating_lock(&mut self) {
        let global_lock = config::peek(|cfg| cfg.floating_locked);
        if self.last_global_floating_lock != global_lock {
            self.last_global_floating_lock = global_lock;
            self.floating_lock_override = None;
        }
        if crate::floating_lock::take_floating_unlock(self.lyrics_title()) {
            self.floating_lock_override = Some(false);
        }
        crate::floating_lock::sync_for(self.lyrics_title(), if self.overlay_shown { overlay::Visibility::Visible } else { overlay::Visibility::Hidden }, self.device_scale,
            if self.is_floating_locked() { crate::floating_lock::FloatingLockOverride::Locked } else { crate::floating_lock::FloatingLockOverride::Unlocked });
    }

    pub(super) fn sync_floating_hover(&mut self, cx: &gpui::App) {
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
            let immediate = !enabled || crate::motion::reduces_motion(cx);
            let target = if hovered { 1.0 } else { 0.0 };
            self.floating_panel_fade.target(target, 180, Easing::EaseOut, now, if immediate { TargetTiming::Immediate } else { TargetTiming::Animated });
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
        // SAFETY: GetAsyncKeyState takes only a virtual-key code by value and reports global key state without touching any memory owned by this process.
        let held = unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } < 0;
        self.tick_floating_gesture_at(window, cx, x, y, if held { PointerHeld::Held } else { PointerHeld::Released })
    }

    pub(super) fn tick_floating_gesture_at(&mut self, window: &mut Window, cx: &mut Context<Self>, x: f32, y: f32, held: PointerHeld) -> bool {
        let held = matches!(held, PointerHeld::Held);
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

    pub(super) fn sync_floating_seek(&mut self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        let Some(mut seek) = self.floating_seek.take() else { return; };
        if !self.overlay_shown || !self.floating_can_seek || self.is_floating_locked()
            || self.track.as_ref().is_none_or(|track| track.key() != seek.track) { return; }
        let (x, _) = cursor_screen();
        seek.position = seek_position(x - seek.left, seek.width, seek.duration).unwrap_or(seek.position);
        // SAFETY: GetAsyncKeyState only reads the global state of the left mouse button from the virtual-key code and dereferences nothing.
        if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } < 0 {
            self.floating_seek = Some(seek);
        } else {
            SEEK_MS.store(seek.position as i64, Ordering::SeqCst);
        }
    }

    /// 定位歌词窗口；若需要退出跨进程嵌入或跨任务栏换宿主，返回目标 `Placement` 请求重建窗口。
    pub(super) fn refresh_floating_displays(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn resolve_floating_position(&self, bounds: &mut Placement) -> (windows::Win32::Foundation::RECT, windows::Win32::Foundation::RECT) {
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

    pub(super) fn tick_floating_children(&self, cx: &mut Context<Self>) {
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
                    child.sync_floating_hover(cx);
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
                if changed && !show { overlay::set_visible(child.lyrics_title(), overlay::Visibility::Hidden); }
                child.sync_floating_lock();
                child.config_revision = revision;
                child.sync_background_foreground(cx);
                child.sync_floating_composition(cx);
                child.release_retired_covers(window);
            });
        }
    }

    pub(super) fn close_floating_children(&mut self, cx: &mut Context<Self>) {
        for (_, handle) in std::mem::take(&mut self.floating_children) {
            let _ = handle.update(cx, |child, window, cx| {
                child.close_floating_window(cx);
                crate::floating_lock::release(child.lyrics_title());
                overlay::retire_window(child.lyrics_title());
                window.remove_window();
            });
        }
    }

    pub(super) fn apply_floating_layer(&self) {
        use config::FloatingWindowLayer;
        let layer = config::peek(config::Config::floating_layer);
        overlay::apply_topmost_policy(self.lyrics_title(), overlay::TopmostInputs {
            fullscreen: layer != FloatingWindowLayer::Fullscreen && overlay::fullscreen_app_on_monitor_of(self.lyrics_title()),
            desktop_layer: layer == FloatingWindowLayer::Desktop,
        });
    }

    pub(super) fn lyrics_title(&self) -> &str {
        self.floating_secondary_title.as_deref().unwrap_or(crate::OVERLAY_TITLE)
    }

    pub(super) fn floating_title(&self) -> String {
        format!("{}-floating-controls", self.lyrics_title())
    }

    pub(super) fn floating_grip_title(&self) -> String {
        format!("{}-resize-grip", self.lyrics_title())
    }

    pub(super) fn close_floating_window(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn sync_floating_composition(&mut self, cx: &mut Context<Self>) {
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
                let data = self.floating_controls_data();
                self.floating_window = cx.open_window(opts, |_, cx| cx.new(|_| FloatingControlsWindow { source, data, on_action: Self::handle_floating_action })).ok();
            }
            if let Some(handle) = self.floating_window {
                if self.floating_window_bounds != Some(target)
                    && overlay::position_floating_companion(&title, target).is_some() {
                        let first = self.floating_window_bounds.is_none();
                        self.floating_window_bounds = Some(target);
                        let _ = handle.update(cx, |_, window, cx| window.bounds_changed(cx));
                        if first { overlay::set_visible(&title, overlay::Visibility::Visible); }
                    }
                if let Some(controls) = overlay::own_window(&title) {
                    overlay::order_floating_controls(controls, owner);
                }
                let data = self.floating_controls_data();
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
            match crate::material::Material::new(crate::material::MaterialInputs { light: material_light, floating: true }, scale) {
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
            material.configure(crate::material::MaterialInputs { light: material_light, floating: true }).is_ok()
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
            self.floating_grip = cx.open_window(opts, |_, cx| cx.new(|_| FloatingResizeWindow { source, on_action: Self::handle_floating_action, light, hovered: false, dragging: false })).ok();
        }
        if let Some(handle) = self.floating_grip {
            if self.floating_grip_bounds != Some(bounds) && overlay::position_floating_companion(&title, bounds).is_some() {
                let first = self.floating_grip_bounds.is_none();
                self.floating_grip_bounds = Some(bounds);
                let _ = handle.update(cx, |_, window, cx| window.bounds_changed(cx));
                if first { overlay::set_visible(&title, overlay::Visibility::Visible); }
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

    pub(super) fn floating_resize_at(&self, start_x: f32, start_y: f32) -> Option<FloatingResize> {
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
    /// move 把手拖拽中：光标 ClosedHand 且圆点 alpha 区别于静止态。
    dragging: bool,
}

enum FloatingAction {
    Move,
    Resize,
    Seek { panel_x: i32, local_x: f32, width: f32, duration: u64, position: u64 },
}

impl LyricOverlay {
    fn floating_controls_data(&self) -> FloatingControlsData {
        FloatingControlsData {
            title: self.floating_title(),
            track: self.track.clone(),
            narrow: self.placement.is_some_and(|rect| rect.width as f32 / self.device_scale.max(1.0) < 220.0),
            light: self.material_light(),
            can_seek: self.floating_can_seek,
            seek_position: self.floating_seek.as_ref().map(|seek| seek.position),
            seek_bounds: self.floating_seek_bounds.clone(),
            opacity: self.floating_panel_fade.value(Instant::now()),
            material: self.floating_material_ready,
            dragging: self.drag.is_some(),
        }
    }

    fn handle_floating_action(&mut self, action: FloatingAction, cx: &mut Context<Self>) {
        match action {
            FloatingAction::Move => {
                self.begin_floating_drag(cx);
                self.notify_visible(cx);
            }
            FloatingAction::Resize => self.begin_floating_resize(cx),
            FloatingAction::Seek { panel_x, local_x, width, duration, position } => {
                let Some(track) = self.track.as_ref() else { return; };
                let dpi = self.device_scale.max(1.0);
                self.floating_seek = Some(FloatingSeek {
                    track: track.key(), left: panel_x as f32 + local_x * dpi,
                    width: width * dpi, duration, position,
                });
                self.notify_visible(cx);
            }
        }
    }
}

pub(super) struct FloatingControlsWindow<Owner: 'static> {
    source: gpui::WeakEntity<Owner>,
    data: FloatingControlsData,
    on_action: fn(&mut Owner, FloatingAction, &mut Context<Owner>),
}

impl<Owner: 'static> FloatingControlsWindow<Owner> {
    fn controls(&self, height: f32) -> gpui::AnyElement {
        let track = self.data.track.as_ref();
        let narrow = self.data.narrow;
        let (text, subtle, button, button_text, track_color) = if self.data.light {
            (0x1C1D20, 0x626771, 0x292D34, 0xFFFFFF, 0x00BA_BCC0)
        } else {
            (0xF6F7F8, 0xA9ADB5, 0xEEF1F5, 0x202124, 0x0062_656A)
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
            // 窄宽时图标钳到按钮内宽 min(22, 按钮宽-4)。
            let icon_size = 22.0_f32.min(width - 4.0);
            buttons = buttons.child(gpui::div().id(format!("floating-media-{cmd}"))
                .w(px(width)).h(px(if narrow { 28.0 } else { 36.0 }))
                .role(gpui::Role::Button).aria_label(crate::i18n::text(label))
                .rounded_full().flex().items_center().justify_center()
                .bg(rgba(if cmd == 1 { (button << 8) | 0xFF } else { 0 }))
                .hover(|s| s.opacity(0.7))
                .when(track.is_some(), |button| button.cursor_pointer()
                    .on_click(move |_, _, _| { MEDIA_CMD.store(cmd, Ordering::SeqCst); }))
                .child(gpui::svg().path(glyph).size(px(icon_size))
                    .text_color(rgb(if cmd == 1 { button_text } else { text }))));
        }

        let duration = track.and_then(|t| t.duration_ms).unwrap_or(0);
        let can_seek = duration > 0 && self.data.can_seek;
        let position = self.data.seek_position
            .or_else(|| track.map(|t| t.effective_position_ms())).unwrap_or(0);
        let fraction = if duration > 0 { (position as f32 / duration as f32).clamp(0.0, 1.0) } else { 0.0 };
        let source = self.source.clone();
        let on_action = self.on_action;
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
                        on_action(owner, FloatingAction::Seek {
                            panel_x: x, local_x: f32::from(bounds.origin.x),
                            width: f32::from(bounds.size.width), duration, position,
                        }, cx);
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

        // 拖拽态：ClosedHand（grabbing）光标 + 圆点全不透明；静止态 OpenHand + 0xAD（与 resize 把手三态同家族）。
        let grip_alpha = if self.data.dragging { 0xFFu32 } else { 0xAD };
        let grip = gpui::div().id("floating-move-grip").flex_none().w(px(18.0)).h(px(33.0))
            .cursor(gpui::CursorStyle::OpenHand)
            .when(self.data.dragging, |d| d.cursor(gpui::CursorStyle::ClosedHand))
            .on_hover(|hovered, _, _| crate::overlay::set_move_cursor_hover(if *hovered { crate::overlay::Hover::Hovered } else { crate::overlay::Hover::Unhovered }))
            .on_mouse_down(MouseButton::Left, {
                let source = self.source.clone();
                move |_, _, cx| {
                    let _ = source.update(cx, |owner, cx| {
                        on_action(owner, FloatingAction::Move, cx);
                    });
                }
            })
            .child(gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                for row in 0..5 {
                    for col in 0..2 {
                        let origin = bounds.origin + point(px(col as f32 * 8.0), px(1.0 + row as f32 * 7.25));
                        window.paint_quad(gpui::fill(Bounds::new(origin, size(px(2.0), px(2.0))), rgba((subtle << 8) | grip_alpha)).corner_radii(px(1.0)));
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

impl<Owner: 'static> Render for FloatingControlsWindow<Owner> {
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

pub(super) fn floating_companion_options(title: &str, bounds: (i32, i32, i32, i32), scale: f32) -> WindowOptions {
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

pub(super) struct FloatingResizeWindow<Owner: 'static> {
    source: gpui::WeakEntity<Owner>,
    on_action: fn(&mut Owner, FloatingAction, &mut Context<Owner>),
    light: bool,
    hovered: bool,
    dragging: bool,
}

impl<Owner: 'static> Render for FloatingResizeWindow<Owner> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source.clone();
        let on_action = self.on_action;
        let color = if self.light { 0x1C1D20 } else { 0xF6F7F8 };
        let alpha = if self.dragging { 0xFF } else if self.hovered { 0xBF } else { 0x4D };
        gpui::div().id("floating-resize").size_full().bg(rgba(0x00000001))
            .cursor(gpui::CursorStyle::ResizeUpRightDownLeft)
            .on_hover(cx.listener(|view, hovered, _, cx| {
                view.hovered = *hovered;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = source.update(cx, |owner, cx| on_action(owner, FloatingAction::Resize, cx));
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

