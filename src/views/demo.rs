//! Original TaskbarLyrics GIFs, decoded sequentially so a demo never retains thousands of frames.
use std::{io::Cursor, sync::{mpsc::{self, Sender, RecvTimeoutError}, Arc, Mutex}, time::Duration};
use image::AnimationDecoder;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use gpui_kit::{Context, IntoElement, ParentElement, Render, Styled, StyledImage};
use gpui_kit::RenderImage;

enum DemoCommand { Play(bool, u64), Stop, Wake }

/// 演示视图是否落在可视区内：区内才允许解码呈现当前帧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewportPresence { InViewport, OutOfViewport }

/// 演示播放器可见性：可见时唤醒工作线程继续解码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Visibility { Visible, Hidden }

pub struct DemoPlayer {
    commands: Sender<DemoCommand>,
    latest: Arc<Mutex<Option<(u64, image::Frame)>>>,
    pub image: Option<Arc<RenderImage>>,
    expired: Vec<Arc<RenderImage>>,
    active: Option<bool>,
    generation: u64,
    generation_shared: Arc<AtomicU64>,
    finished: Arc<AtomicBool>,
    visible: Arc<AtomicBool>,
}
impl DemoPlayer {
    pub fn new() -> Self {
        // ohmyrust:allow UNBOUNDED_CHANNEL reason="演示命令仅由设置页低频切换/重播下发且工作线程顺序消费，无界可避免 UI 线程发送阻塞"
        let (commands, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(None));
        let output = latest.clone();
        let generation_shared = Arc::new(AtomicU64::new(0));
        let finished = Arc::new(AtomicBool::new(true));
        let worker_generation = generation_shared.clone();
        let worker_finished = finished.clone();
        let visible = Arc::new(AtomicBool::new(false));
        let worker_visible = visible.clone();
        std::thread::spawn(move || {
            let mut pending = None;
            'player: loop {
                let command = match pending.take() { Some(cmd) => cmd, None => match rx.recv() { Ok(cmd) => cmd, Err(_) => break } };
                let DemoCommand::Play(floating, generation) = command else { continue; };
                let rel = if floating { "demos/floating.gif" } else { "demos/embedded.gif" };
                let Some(bytes) = crate::fonts::find_asset(rel).and_then(|p| std::fs::read(p).ok()) else {
                    if worker_generation.load(Ordering::Relaxed) == generation { worker_finished.store(true, Ordering::Relaxed); }
                    continue;
                };
                let Ok(decoder) = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)) else {
                    if worker_generation.load(Ordering::Relaxed) == generation { worker_finished.store(true, Ordering::Relaxed); }
                    continue;
                };
                let mut frames = decoder.into_frames();
                loop {
                    // Keep decoder position while offscreen, without a polling
                    // timer or decoding/uploading frames nobody can see.
                    while !worker_visible.load(Ordering::Relaxed) {
                        match rx.recv() {
                            Ok(DemoCommand::Wake) => {}
                            Ok(cmd) => { pending = Some(cmd); continue 'player; }
                            Err(_) => return,
                        }
                    }
                    let Some(Ok(frame)) = frames.next() else { break; };
                    let (num, den) = frame.delay().numer_denom_ms();
                    let delay = Duration::from_millis((u64::from(num) / u64::from(den.max(1))).max(10));
                    // RenderImage expects BGRA, while the image decoder emits RGBA.
                    let mut buffer = frame.into_buffer();
                    for pixel in buffer.pixels_mut() { pixel.0.swap(0, 2); }
                    *output.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((generation, image::Frame::new(buffer)));
                    match rx.recv_timeout(delay) {
                        Ok(DemoCommand::Wake) => {}
                        Ok(cmd) => { pending = Some(cmd); continue 'player; }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                if worker_generation.load(Ordering::Relaxed) == generation { worker_finished.store(true, Ordering::Relaxed); }
            }
        });
        Self { commands, latest, image: None, expired: Vec::new(), active: None, generation: 0, generation_shared, finished, visible }
    }
    fn set_mode(&mut self, mode: Option<bool>) -> bool {
        if self.active == mode { return false; }
        self.active = mode;
        self.replay();
        true
    }

    fn should_present(&self, window: &gpui_kit::Window, in_viewport: ViewportPresence) -> bool {
        self.active.is_some() && window.is_visible() && matches!(in_viewport, ViewportPresence::InViewport)
    }

    fn preview_image(&self) -> Option<Arc<RenderImage>> { self.image.clone() }
    pub fn replay(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.generation_shared.store(self.generation, Ordering::Relaxed);
        self.finished.store(self.active.is_none(), Ordering::Relaxed);
        self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(old) = self.image.take() { self.expired.push(old); }
        let command = self.active.map(|mode| DemoCommand::Play(mode, self.generation)).unwrap_or(DemoCommand::Stop);
        if let Err(error) = self.commands.send(command) {
            crate::log_warn!("demo playback worker is gone; command dropped: {error}");
        }
    }
    fn set_visible(&self, visible: Visibility) {
        let visible = matches!(visible, Visibility::Visible);
        if self.visible.swap(visible, Ordering::Relaxed) != visible {
            if let Err(error) = self.commands.send(DemoCommand::Wake) {
                crate::log_warn!("demo playback worker is gone; visibility change dropped: {error}");
            }
        }
    }
    fn release_gpu(&self, window: &mut gpui_kit::Window) {
        // Retain one CPU frame so visibility restoration can reupload it without
        // restarting the original animation or losing its final poster frame.
        if let Some(image) = &self.image { let _ = window.drop_image(image.clone()); }
    }
    pub fn release_expired(&mut self, window: &mut gpui_kit::Window) {
        for old in self.expired.drain(..) { let _ = window.drop_image(old); }
    }
    pub fn poll(&self) -> bool {
        self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref().is_some_and(|(generation, _)| *generation == self.generation)
    }
    pub fn present(&mut self, window: &mut gpui_kit::Window) {
        if let Some((generation, frame)) = self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
            if generation == self.generation {
                if let Some(old) = self.image.replace(Arc::new(RenderImage::new(vec![frame]))) { let _ = window.drop_image(old); }
            }
        }
    }
}

/// Only this small view redraws during GIF playback; the settings page remains retained.
pub struct DemoView {
    player: DemoPlayer,
    pump: Option<gpui_kit::Task<()>>,
    viewport_visible: std::rc::Rc<std::cell::Cell<bool>>,
}
impl DemoView {
    pub fn new(window: &mut gpui_kit::Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_visibility(window, |view, _, window, cx| view.sync_visibility(window, cx)).detach();
        Self { player: DemoPlayer::new(), pump: None, viewport_visible: Default::default() }
    }
    pub fn set_mode(&mut self, mode: Option<bool>, window: &mut gpui_kit::Window, cx: &mut Context<Self>) {
        if !self.player.set_mode(mode) { return; }
        self.player.release_expired(window);
        self.pump.take();
        self.sync_visibility(window, cx);
        cx.notify();
    }
    pub fn replay(&mut self, window: &mut gpui_kit::Window, cx: &mut Context<Self>) {
        self.player.replay();
        self.player.release_expired(window);
        self.pump.take();
        self.sync_visibility(window, cx);
        cx.notify();
    }
    fn sync_visibility(&mut self, window: &mut gpui_kit::Window, cx: &mut Context<Self>) {
        let visible = self.player.should_present(window, if self.viewport_visible.get() { ViewportPresence::InViewport } else { ViewportPresence::OutOfViewport });
        self.player.set_visible(if visible { Visibility::Visible } else { Visibility::Hidden });
        if visible && !crate::motion::reduces_motion(cx) {
            if self.pump.is_none() && !self.player.finished.load(Ordering::Relaxed) { self.start_pump(cx); }
        } else if visible {
            // reduced：不泵动、停在首帧（不释放 GPU 首帧，等待后续帧由 render 的 present 落地）。
            self.pump.take();
        } else {
            self.pump.take();
            self.player.release_gpu(window);
        }
        cx.notify();
    }
    fn start_pump(&mut self, cx: &mut Context<Self>) {
        self.pump = Some(cx.spawn(async move |entity, cx| loop {
            cx.background_executor().timer(Duration::from_millis(33)).await;
            let keep_running = entity.update(cx, |view, cx| {
                if crate::motion::reduces_motion(cx) { view.pump.take(); return false; }
                if view.player.poll() { cx.notify(); }
                if view.player.finished.load(Ordering::Relaxed) { view.pump.take(); false } else { true }
            });
            if !matches!(keep_running, Ok(true)) { break; }
        }));
    }
}
impl Render for DemoView {
    fn render(&mut self, window: &mut gpui_kit::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.player.should_present(window, if self.viewport_visible.get() { ViewportPresence::InViewport } else { ViewportPresence::OutOfViewport });
        if visible { self.player.present(window); }
        self.player.release_expired(window);
        let observed = self.viewport_visible.clone();
        let entity = cx.weak_entity();
        let mut view = gpui_kit::div().relative().size_full().child(gpui_kit::canvas(move |bounds, window, cx| {
            let clip = window.content_mask().bounds;
            let visible = bounds.size.width > gpui_kit::px(0.0) && bounds.size.height > gpui_kit::px(0.0)
                && clip.size.width > gpui_kit::px(0.0) && clip.size.height > gpui_kit::px(0.0)
                && bounds.right() > clip.left() && bounds.left() < clip.right()
                && bounds.bottom() > clip.top() && bounds.top() < clip.bottom();
            if observed.replace(visible) != visible {
                let handle = window.window_handle();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = entity.update(cx, |view, cx| view.sync_visibility(window, cx));
                    });
                });
            }
        }, |_, _, _, _| {}).absolute().inset_0());
        if let Some(image) = visible.then(|| self.player.preview_image()).flatten() {
            view = view.child(gpui_kit::img(image).size_full().object_fit(gpui_kit::ObjectFit::Contain));
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_gifs_decode_sequential_frames() {
        for rel in ["demos/embedded.gif", "demos/floating.gif"] {
            let path = crate::fonts::find_asset(rel).expect("demo gif asset should exist");
            let bytes = std::fs::read(path).unwrap();
            let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).unwrap();
            let mut frames = decoder.into_frames();
            let first = frames.next().unwrap().unwrap();
            assert!(first.buffer().width() > 0 && first.buffer().height() > 0);
            assert!(frames.next().unwrap().is_ok());
        }
    }
}
