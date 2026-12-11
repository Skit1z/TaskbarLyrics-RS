//! 设置窗口（1:1 对齐原版布局：侧栏 + 页头 + 内容卡片）。
//! 现有 10 页保持不变，追加播放器兼容 / 文字与颜色 / 主题与色板 / 频谱调参 / 显示器页；
//! 所有控件直接写回 config 并推进 revision，`placeholder_body()` 仅作越界兜底。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, size, AppContext, Context, Entity, IntoElement, InteractiveElement,
    ParentElement, Render, SharedString, Styled, Window, WindowControlArea,
};
use gpui::prelude::FluentBuilder;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::base::{Disableable, ElementExt};
use gpui_kit::component::{button::{Button, ButtonVariants}, Icon, IconName, Sizable, TitleBar, WindowExt};
use crate::config::{SpectrumParam, TrackOffsetSort};
use crate::motion::{ease_out_cubic, Easing, Motion};
use crate::playback_state::{OVERLAY_WIDTH, SCALE_PERCENT};

const SIDEBAR_W: f32 = 220.0;
const COMPACT_SIDEBAR_W: f32 = 68.0;
const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.0;
const SIDEBAR_EXPAND_WIDTH: f32 = 816.0;
/// 内容区（扣除侧栏与横向内边距后）宽度低于此值时使用窄布局；全设置页统一口径。
pub(crate) const LAYOUT_NARROW_CONTENT: f32 = 720.0;

/// 侧栏上次自动收窄状态（滞回判定用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarPrior {
    Compact,
    Expanded,
}

fn auto_compact_sidebar(width: f32, was_compact: SidebarPrior) -> bool {
    width < if was_compact == SidebarPrior::Compact { SIDEBAR_EXPAND_WIDTH } else { SIDEBAR_COLLAPSE_WIDTH }
}
const PAGE_ENTER: Duration = Duration::from_millis(220);
const PAGE_EXIT: Duration = Duration::from_millis(180);
const TITLE_OUT: Duration = Duration::from_millis(100);
const TITLE_IN: Duration = Duration::from_millis(160);

pub(crate) fn system_reduces_motion() -> bool {
    use windows_core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut enabled = BOOL(1);
    // SAFETY: `enabled` is a live stack-local BOOL handed to the call as its out-parameter, which is exactly the DWORD buffer SPI_GETCLIENTAREAANIMATION writes.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    !enabled.as_bool()
}

struct PageMotion {
    started: Instant,
    from_title: usize,
    from_title_opacity: f32,
    from_body_opacity: f32,
    offset: f32,
    outgoing_offset: f32,
}

impl PageMotion {
    fn title(&self, now: Instant, page: usize) -> (usize, f32) {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < TITLE_OUT {
            (self.from_title, self.from_title_opacity * (1.0 - elapsed.as_secs_f32() / TITLE_OUT.as_secs_f32()))
        } else {
            (page, ease_out_cubic((elapsed - TITLE_OUT).as_secs_f32() / TITLE_IN.as_secs_f32()))
        }
    }

    fn outgoing(&self, now: Instant) -> Option<(f32, f32)> {
        let progress = now.saturating_duration_since(self.started).as_secs_f32() / PAGE_EXIT.as_secs_f32();
        (progress < 1.0).then_some((self.outgoing_offset * progress * progress, 1.0 - progress))
    }

    fn body(&self, now: Instant) -> (f32, f32) {
        let progress = ease_out_cubic(now.saturating_duration_since(self.started).as_secs_f32() / PAGE_ENTER.as_secs_f32());
        (self.offset * (1.0 - progress), self.from_body_opacity + (1.0 - self.from_body_opacity) * progress)
    }
}
static FEEDBACK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub fn feedback(message: impl Into<String>) { *FEEDBACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(message.into()); }
pub(crate) fn focus_color() -> gpui::Rgba { rgb(colors().toggle_on) }

/// 设置窗口当前色板：`tool_window_theme` 驱动（System 跟随 AppsUseLightTheme）。
#[derive(Clone, Copy)]
pub(crate) struct ToolColors {
    pub(crate) bg: u32,
    pub(crate) sidebar_bg: u32,
    // 注意：gpui 的 rgba() 读取 0xRRGGBBAA，而不是 0xAARRGGBB。
    pub(crate) sidebar_item_hover: u32, // RRGGBBAA
    pub(crate) sidebar_item_active: u32, // RRGGBBAA
    pub(crate) selected_bg: u32, // RRGGBBAA
    pub(crate) text_main: u32,
    pub(crate) text_sub: u32,
    pub(crate) card_bg: u32,
    pub(crate) card_border: u32,
    pub(crate) toggle_on: u32,
    pub(crate) success: u32,
}



/// 当前工具窗口主题解析结果（设置、自绘托盘菜单共用）。
pub(crate) fn tool_window_is_light() -> bool {
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    crate::config::resolve_tool_window_theme(&theme, crate::config::SystemTheme::from(crate::ui::system_uses_light_theme()))
        == crate::config::ToolTheme::Light
}

pub(crate) fn colors() -> ToolColors {
    thread_local! { static CACHE: std::cell::Cell<Option<(u64, std::time::Instant, ToolColors)>> = const { std::cell::Cell::new(None) }; }
    let revision = crate::config::revision();
    if let Some((old, checked, colors)) = CACHE.with(|cache| cache.get()) {
        if old == revision && checked.elapsed() < std::time::Duration::from_secs(2) { return colors; }
    }
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    let dark = crate::config::resolve_tool_window_theme(&theme, crate::config::SystemTheme::from(crate::ui::system_uses_light_theme()))
        == crate::config::ToolTheme::Dark;
    // 对齐原版 settings.css 的 oklch 灰阶：浅色背景 #FAFAFA / 侧栏 #F5F5F5 /
    // 卡片纯白；深色背景 #0A0A0A / 侧栏与卡片 #171717。强调色保持中性灰。
    let result = if dark {
        ToolColors {
            bg: 0x0A0A0A,
            sidebar_bg: 0x171717,
            sidebar_item_hover: 0x202020FF,
            sidebar_item_active: 0x262626FF,
            selected_bg: 0x262626FF,
            text_main: 0xFAFAFA,
            text_sub: 0xA1A1A1,
            card_bg: 0x171717,
            card_border: 0x2E2E2E,
            // 这两个值只经 rgb() 使用（rgb 取低 24 位），不能带 alpha 字节。
            toggle_on: 0xE5E5E5,
            success: 0x1DD384,
        }
    } else {
        ToolColors {
            bg: 0xFAFAFA,
            sidebar_bg: 0xF5F5F5,
            sidebar_item_hover: 0xE9E9E9FF,
            sidebar_item_active: 0xEBEBEBFF,
            selected_bg: 0xEBEBEBFF,
            text_main: 0x171717,
            text_sub: 0x585858,
            card_bg: 0xFFFFFF,
            card_border: 0xE6E6E6,
            toggle_on: 0x171717,
            success: 0x00773D,
        }
    };
    CACHE.with(|cache| cache.set(Some((revision, std::time::Instant::now(), result))));
    result
}

const PAGES: [&str; 16] = [
    "开始使用",
    "播放源",
    "歌词",
    "显示与外观",
    "常规",
    "快捷键",
    "单曲偏移",
    "高级",
    "歌词匹配",
    "关于",
    "播放器兼容",
    "文字与颜色",
    "主题与色板",
    "频谱调参",
    "显示器",
    "性能",
];

#[derive(Clone)]
pub(crate) struct PageSliders {
    pub(crate) x_anchor: Entity<SliderState>,
    pub(crate) y_anchor: Entity<SliderState>,
    pub(crate) blur: Entity<SliderState>,
    pub(crate) brightness: Entity<SliderState>,
    pub(crate) opacity: Entity<SliderState>,
    pub(crate) background_opacity: Entity<SliderState>,
    pub(crate) cover_gap: Entity<SliderState>,
}

#[derive(Clone, Copy)]
pub(crate) enum SettingsInput {
    Color, OffsetSearch, OnboardingSearch, SourceDirectory, SourceName, SourceOffset, Hotkey(usize),
}

/// 设置页布局宽度（窄屏堆叠 / 宽屏多列）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayoutWidth {
    Narrow,
    Wide,
}

impl LayoutWidth {
    pub(crate) fn is_narrow(self) -> bool {
        matches!(self, Self::Narrow)
    }
}

/// 播放器识别开关的目标状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceRecognition {
    Enabled,
    Disabled,
}

/// 设置页共享开关状态（外观/常规/歌词三页统一，避免各页重复定义）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwitchState {
    On,
    Off,
}

impl SwitchState {
    pub(crate) fn is_on(self) -> bool {
        matches!(self, Self::On)
    }
}

pub(crate) type PageRenderer = fn(
    &mut SettingsWindow, usize, LayoutWidth, &mut Window, &mut Context<SettingsWindow>,
) -> gpui::AnyElement;

pub struct SettingsWindow {
    render_page: PageRenderer,
    page: usize,
    demo: Entity<crate::demo::DemoView>,
    scroll: gpui::ScrollHandle,
    sidebar_collapsed: bool,
    sidebar_width: Motion,
    sidebar_labels: Motion,
    sidebar_auto_compact: Option<bool>,
    page_motion: Option<PageMotion>,
    page_viewport: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    outgoing_page: Option<std::sync::Arc<gpui::RenderImage>>,
    page_heading: gpui::FocusHandle,
    content_width: f32,
    viewport_width: f32,
    appearance_sliders: Option<PageSliders>,
    width_slider: Entity<SliderState>,
    scale_slider: Entity<SliderState>,
    /// 23 个频谱参数滑杆：与调试窗口共用 config 元数据。
    spectrum_sliders: Vec<(SpectrumParam, Entity<SliderState>)>,
    /// 单曲偏移页：搜索框 + 过滤 + 分页。
    offset_search: Entity<InputState>,
    onboarding_search: Entity<InputState>,
    offset_page: usize,
    offset_source: String,
    offset_sort: TrackOffsetSort,
    /// 文字与颜色页：任意 hex 颜色输入框（即时校验 + 预览 + 写回）。
    color_input: Entity<InputState>,
    /// 快捷键页：9 个可编辑绑定输入框，顺序与 `MediaHotkeyAction::ALL` 一致。
    hotkey_inputs: Vec<Entity<InputState>>,
    /// 性能页：进程 CPU / 内存占用采样与历史折线数据。
    pub(crate) perf_monitor: crate::performance::ProcessMonitor,
    source_dir: Entity<InputState>,
    source_name: Entity<InputState>,
    source_selected: Option<String>,
    source_add_open: bool,
    source_message: String,
    source_undo: Option<crate::config::Config>,
    source_draft_preferences: crate::config::PlayerSettings,
    source_detail: Option<String>,
    source_offset: Entity<InputState>,
    source_icon: Option<String>,
    source_recognition: bool,
}

thread_local! {
    static SETTINGS_HANDLE: std::cell::RefCell<Option<gpui::AnyWindowHandle>> = const { std::cell::RefCell::new(None) };
}

/// 让 gpui-component 的 Input/Slider 等控件跟随本项目的深浅主题，
/// 否则深色设置窗口里的输入框仍是组件库默认的白底黑字。
pub(crate) fn sync_component_theme(cx: &mut gpui::App) {
    use gpui_kit::component::theme::{Theme, ThemeMode};
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    let dark = crate::config::resolve_tool_window_theme(&theme, crate::config::SystemTheme::from(crate::ui::system_uses_light_theme()))
        == crate::config::ToolTheme::Dark;
    if !cx.has_global::<Theme>() || Theme::global(cx).is_dark() != dark {
        Theme::change(
            if dark { ThemeMode::Dark } else { ThemeMode::Light },
            None,
            cx,
        );
    }
}

pub fn toggle_window(cx: &mut gpui::App, render_page: PageRenderer) {
    open_window_at(cx, render_page, 3);
}

/// 打开设置窗口并定位到指定页（托盘菜单「调整当前歌曲偏移」直达第 6 页）。
pub fn open_window_at(cx: &mut gpui::App, render_page: PageRenderer, page: usize) {
    // 仅用于视觉回归预览：TL_PREVIEW_SETTINGS_PAGE=7 可直接打开指定页。
    let page = std::env::var("TL_PREVIEW_SETTINGS_PAGE")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value < PAGES.len())
        .unwrap_or(page);
    let _ = crate::fonts::ensure_weight(cx, crate::fonts::FontWeight::Regular);
    if let Some(handle) = SETTINGS_HANDLE.with(|cell| cell.borrow_mut().take()) {
        if handle.update(cx, |_, window, _| window.remove_window()).is_ok() { return; }
    }
    // 与原版一致的顶栏：无系统标题条，由 TitleBar 自己负责拖拽 / 双击最大化，
    // Windows 的 ─ □ ✕ 按钮走系统 caption 命中测试（含 Win11 贴靠布局）。
    let opts = gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
            None,
            size(px(std::env::var("TL_PREVIEW_SETTINGS_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(1180.0)), px(760.0)),
            cx,
        ))),
        kind: gpui::WindowKind::Normal,
        is_resizable: true,
        window_min_size: Some(size(px(600.0), px(480.0))),
        ..TitleBar::window_options()
    };
    sync_component_theme(cx);
    let opened = gpui_kit::open_window(opts, cx, |window, cx| {
        cx.new(|cx| {
            let mut settings = SettingsWindow::new(window, cx, render_page);
            settings.page = page;
            settings
        })
    });
    if let Ok((handle, _entity)) = opened {
        SETTINGS_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
    }
}

impl SettingsWindow {
    pub(crate) fn appearance_controls(
        &mut self, cx: &mut Context<Self>, build: fn(&mut Context<Self>) -> PageSliders,
    ) -> PageSliders {
        if let Some(sliders) = self.appearance_sliders.as_ref() {
            return sliders.clone();
        }
        let sliders = build(cx);
        self.appearance_sliders = Some(sliders.clone());
        sliders
    }

    fn input_state(&self, field: SettingsInput) -> &Entity<InputState> {
        match field {
            SettingsInput::Color => &self.color_input,
            SettingsInput::OffsetSearch => &self.offset_search,
            SettingsInput::OnboardingSearch => &self.onboarding_search,
            SettingsInput::SourceDirectory => &self.source_dir,
            SettingsInput::SourceName => &self.source_name,
            SettingsInput::SourceOffset => &self.source_offset,
            SettingsInput::Hotkey(index) => &self.hotkey_inputs[index],
        }
    }

    pub(crate) fn input(&self, field: SettingsInput) -> Input {
        Input::new(self.input_state(field))
    }

    pub(crate) fn input_value(&self, field: SettingsInput, cx: &gpui::App) -> SharedString {
        self.input_state(field).read(cx).value()
    }

    pub(crate) fn set_input(
        &self, field: SettingsInput, value: impl Into<gpui_kit::base::input::InputContent>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.input_state(field).update(cx, |input, cx| input.set_value(value, window, cx));
    }

    pub(crate) fn hotkey_values(&self, cx: &gpui::App) -> Vec<String> {
        self.hotkey_inputs.iter().map(|input| input.read(cx).value().to_string()).collect()
    }

    pub(crate) fn demo_preview(&self) -> gpui::AnyElement { self.demo.clone().into_any_element() }
    pub(crate) fn replay_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.demo.update(cx, |demo, cx| demo.replay(window, cx));
    }

    pub(crate) fn overlay_width_control(&self) -> Slider { Slider::new(&self.width_slider) }
    pub(crate) fn overlay_scale_control(&self) -> Slider { Slider::new(&self.scale_slider) }
    pub(crate) fn sync_overlay_scale(&self, scale: f32, window: &mut Window, cx: &mut Context<Self>) {
        let value = SliderValue::Single(scale);
        if self.scale_slider.read(cx).value() != value {
            self.scale_slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
        }
    }

    pub(crate) fn spectrum_control(&self, index: usize) -> Slider {
        Slider::new(&self.spectrum_sliders[index].1)
    }
    pub(crate) fn sync_spectrum_controls(&self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = crate::config::peek(Clone::clone);
        for (param, slider) in &self.spectrum_sliders {
            let value = SliderValue::Single(param.value(&cfg) as f32);
            slider.update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    pub(crate) fn page(&self) -> usize { self.page }
    pub(crate) fn content_width(&self) -> f32 { self.content_width }
    pub(crate) fn scroll(&self) -> &gpui::ScrollHandle { &self.scroll }

    pub(crate) fn track_offset_page(&mut self, entries: &[crate::config::TrackOffsetEntry], search: &str, page_size: usize) -> crate::config::TrackOffsetPage {
        let page = crate::config::paginate_track_offsets(entries, crate::config::TrackOffsetQuery {
            search, source: &self.offset_source, sort: self.offset_sort, page: self.offset_page, page_size,
        });
        self.offset_page = page.page;
        page
    }
    pub(crate) fn offset_source(&self) -> &String { &self.offset_source }
    pub(crate) fn offset_sort(&self) -> TrackOffsetSort { self.offset_sort }
    pub(crate) fn set_offset_source(&mut self, value: String) { self.offset_source = value; self.offset_page = 1; }
    pub(crate) fn set_offset_sort(&mut self, value: TrackOffsetSort) { self.offset_sort = value; self.offset_page = 1; }
    pub(crate) fn previous_offset_page(&mut self) { self.offset_page = self.offset_page.saturating_sub(1).max(1); }
    pub(crate) fn next_offset_page(&mut self, count: usize) { self.offset_page = (self.offset_page + 1).min(count); }

    pub(crate) fn edit_source_preferences(&mut self, key: Option<&str>, edit: impl FnOnce(&mut crate::config::PlayerSettings)) {
        if let Some(key) = key {
            crate::config::with(false, |c| {
                let mut preferences = c.player_preferences(key);
                edit(&mut preferences);
                c.player_settings.insert(key.to_string(), preferences);
            });
            crate::playback_state::REFETCH.store(true, Ordering::SeqCst);
        } else {
            edit(&mut self.source_draft_preferences);
        }
    }
    pub(crate) fn source_draft(&self) -> &crate::config::PlayerSettings { &self.source_draft_preferences }
    pub(crate) fn source_message(&self) -> &str { &self.source_message }
    pub(crate) fn set_source_message(&mut self, message: String) { self.source_message = message; }
    pub(crate) fn source_selected(&self) -> Option<&str> { self.source_selected.as_deref() }
    pub(crate) fn select_source(&mut self, id: String) { self.source_selected = Some(id); }
    pub(crate) fn has_source_undo(&self) -> bool { self.source_undo.is_some() }
    pub(crate) fn take_source_undo(&mut self) -> Option<crate::config::Config> { self.source_undo.take() }
    pub(crate) fn remember_source_undo(&mut self, config: crate::config::Config) { self.source_undo = Some(config); }
    pub(crate) fn source_add_open(&self) -> bool { self.source_add_open }
    pub(crate) fn toggle_source_add(&mut self) { self.source_add_open = !self.source_add_open; }
    pub(crate) fn finish_source_add(&mut self) { self.source_add_open = false; self.source_selected = None; }
    pub(crate) fn source_detail(&self) -> Option<&str> { self.source_detail.as_deref() }
    pub(crate) fn show_source_detail(&mut self, key: Option<String>) { self.source_detail = key; }
    pub(crate) fn source_icon(&self) -> Option<&str> { self.source_icon.as_deref() }
    pub(crate) fn set_source_icon(&mut self, icon: String) { self.source_icon = Some(icon); }
    pub(crate) fn take_source_icon(&mut self) -> Option<String> { self.source_icon.take() }
    pub(crate) fn source_recognition(&self) -> bool { self.source_recognition }
    pub(crate) fn set_source_recognition(&mut self, enabled: SourceRecognition) { self.source_recognition = enabled == SourceRecognition::Enabled; }

    fn restore_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
                    crate::config::with(true, |cfg| {
                        *cfg = crate::config::Config {
                            track_offsets: cfg.track_offsets.clone(),
                            lyric_overrides: cfg.lyric_overrides.clone(),
                            local_lyrics_dir: cfg.local_lyrics_dir.clone(),
                            custom_sources: cfg.custom_sources.clone(),
                            player_icons: cfg.player_icons.clone(),
                            ..crate::config::Config::default()
                        };
                    });
                    crate::fonts::set_family(crate::fonts::FAMILY);
                    sync_component_theme(cx);
                    self.appearance_sliders = None;
                    let cfg = crate::config::peek(Clone::clone);
                    use gpui_kit::component::slider::SliderValue;
                    self.width_slider.update(cx, |s, cx| s.set_value(SliderValue::Single(cfg.overlay_width as f32), window, cx));
                    self.scale_slider.update(cx, |s, cx| s.set_value(SliderValue::Single(cfg.scale_percent as f32), window, cx));
                    for (param, slider) in &self.spectrum_sliders {
                        slider.update(cx, |s, cx| s.set_value(SliderValue::Single(param.value(&cfg) as f32), window, cx));
                    }
                    for (input, action) in self.hotkey_inputs.iter().zip(crate::hotkeys::MediaHotkeyAction::ALL) {
                        let label = crate::config::hotkey_binding_label(&cfg.hotkey_bindings, action.id());
                        input.update(cx, |s, cx| s.set_value(label, window, cx));
                    }
                    self.color_input.update(cx, |s, cx| s.set_value(cfg.foreground_color.clone(), window, cx));
                    let _ = crate::hotkeys::install();
                    cx.notify();
        self.source_detail = None; self.source_add_open = false; self.source_undo = None;
        self.source_draft_preferences = crate::config::PlayerSettings::for_player("");
        self.source_icon = None; self.source_recognition = true;
        self.source_message.clear();
        crate::i18n::apply_preference(&cfg.ui_language);
        crate::tray::reload_language();
        feedback("已恢复默认设置。"); cx.refresh_windows();
    }
    fn new(window: &mut Window, cx: &mut Context<Self>, render_page: PageRenderer) -> Self {
        let width_slider = cx.new(|_| {
            SliderState::new()
                .min(100.0)
                .max(800.0)
                .step(1.0)
        });
        width_slider.update(cx, |s, cx| {
            s.set_value(
                gpui_kit::component::slider::SliderValue::Single(
                    OVERLAY_WIDTH.load(Ordering::SeqCst) as f32,
                ),
                window,
                cx,
            );
        });
        let scale_slider = cx.new(|_| {
            SliderState::new()
                .min(25.0)
                .max(300.0)
                .step(5.0)
        });
        scale_slider.update(cx, |s, cx| {
            s.set_value(
                gpui_kit::component::slider::SliderValue::Single(
                    SCALE_PERCENT.load(Ordering::SeqCst) as f32,
                ),
                window,
                cx,
            );
        });
        cx.subscribe(&width_slider, |_, _, event: &SliderEvent, cx| {
            if let Some(v) = slider_value(event) {
                OVERLAY_WIDTH.store(v as i32, Ordering::SeqCst);
                crate::config::with(true, |c| c.overlay_width = v as i32);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&scale_slider, |_, _, event: &SliderEvent, cx| {
            if let Some(v) = slider_value(event) {
                SCALE_PERCENT.store(v as u32, Ordering::SeqCst);
                crate::config::with(true, |c| c.set_layout_scale_percent(v as u32));
                cx.notify();
            }
        })
        .detach();

        // 频谱调参页：23 个滑杆，参数范围/步进来自 config::SpectrumParam。
        let cfg = crate::config::peek(|c| c.clone());
        let mut spectrum_sliders = Vec::new();
        for param in crate::config::SPECTRUM_PARAMS {
            let (min, max, step) = param.range();
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(min as f32)
                    .max(max as f32)
                    .step(step as f32)
            });
            slider.update(cx, |s, cx| {
                s.set_value(
                    gpui_kit::component::slider::SliderValue::Single(param.value(&cfg) as f32),
                    window,
                    cx,
                );
            });
            cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                if let Some(v) = slider_value(event) {
                    crate::config::set_spectrum_param(param, f64::from(v));
                    cx.notify();
                }
            })
            .detach();
            spectrum_sliders.push((param, slider));
        }

        let offset_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::text("搜索歌名 / 歌手"))
        });
        cx.subscribe(&offset_search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.offset_page = 1;
                cx.notify();
            }
        })
        .detach();

        let onboarding_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::text("搜索播放器…"))
        });
        cx.subscribe(&onboarding_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();

        // 文字与颜色页：任意 #RGB/#RRGGBB/#AARRGGBB 输入，合法即写回自定义前景色。
        let color_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("#RGB / #RRGGBB / #AARRGGBB")
                .validate(|text, _| crate::config::normalize_hex_color(text).is_some())
        });
        let initial_color = crate::config::peek(|c| c.foreground_color.clone());
        color_input.update(cx, |state, cx| state.set_value(initial_color, window, cx));
        cx.subscribe(&color_input, |_, input: Entity<InputState>, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let app: &gpui::App = cx;
                let text = input.read(app).value().to_string();
                if let Some(normalized) = crate::config::normalize_hex_color(&text) {
                    if crate::config::peek(|c| c.foreground_color != normalized) {
                        crate::config::with(false, |c| {
                            c.foreground_color_mode = "Custom".into();
                            c.foreground_color = normalized;
                        });
                    }
                }
                cx.notify();
            }
        })
        .detach();

        // 快捷键页：9 个绑定输入框；合法写回后立即热重注册。
        let mut hotkey_inputs = Vec::new();
        for (action, _, label) in crate::hotkeys::active_bindings() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(crate::i18n::text("例如 Alt+Shift+K"))
                    .validate(|text, _| crate::hotkeys::parse_binding(text).is_some())
            });
            input.update(cx, |state, cx| state.set_value(label, window, cx));
            cx.subscribe(&input, move |_, input: Entity<InputState>, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let app: &gpui::App = cx;
                    let text = input.read(app).value().to_string();
                    if crate::hotkeys::parse_binding(&text).is_some() {
                        let written = crate::config::with(false, |c| {
                            crate::config::set_hotkey_binding(&mut c.hotkey_bindings, action.id(), &text)
                        });
                        if written {
                            if let Err(error) = crate::hotkeys::install() {
                                eprintln!("[settings] hotkey install failed: {error}");
                            }
                        }
                    }
                    cx.notify();
                }
            })
            .detach();
            hotkey_inputs.push(input);
        }

        // 关于页更新进度实时刷新：仅在位于关于页且更新状态代次变化时触发重绘，空闲零开销。
        cx.spawn(async move |this, cx| {
            let mut last_ver = crate::updater::ui_state_version();
            let mut last_feedback = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let curr_ver = crate::updater::ui_state_version();
                let res = this.update(cx, |state, cx| {
                    let current = crate::config::save_error().or_else(|| FEEDBACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone());
                    if current != last_feedback {last_feedback = current; cx.notify();}
                    if state.page == 9 && curr_ver != last_ver {
                        last_ver = curr_ver;
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        // 会话快照刷新（来源优先级页展示用）：独立 Smtc 连接，2s 一轮
        cx.spawn(async move |this, cx| {
            let mut conn: Option<crate::smtc::Smtc> = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let needed = this.update(cx, |state, _| matches!(state.page, 1 | 6 | 7 | 8 | 10));
                if !matches!(needed, Ok(true)) { if needed.is_err() { break; } continue; }
                if conn.is_none() {
                    conn = crate::smtc::Smtc::connect().await.ok();
                }
                let ids = match &conn {
                    Some(s) => s
                        .list_sessions()
                        .await
                        .into_iter()
                        .map(|i| i.app_id)
                        .collect(),
                    None => Vec::new(),
                };
                *crate::smtc::APP_IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = ids;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        // 性能页：仅在切换到「性能」页时每秒采样一次 CPU 与内存占用并刷新折线图。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let res = this.update(cx, |state, cx| {
                    if state.page == 15 {
                        state.perf_monitor.sample();
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();
        let source_dir = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::text("本地歌词文件夹")));
        source_dir.update(cx, |state, cx| state.set_value(crate::netease::local_lyrics_dir().display().to_string(), window, cx));
        let source_name = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::text("显示名称（可选）")));
        let source_offset = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        Self {
            render_page,
            demo: cx.new(|cx| crate::demo::DemoView::new(window, cx)),
            scroll: gpui::ScrollHandle::new(),
            sidebar_collapsed: false,
            sidebar_width: Motion::new(SIDEBAR_W),
            sidebar_labels: Motion::new(1.0),
            sidebar_auto_compact: None,
            page_motion: None,
            page_viewport: Default::default(),
            outgoing_page: None,
            page_heading: cx.focus_handle(),
            content_width: 0.0,
            viewport_width: 1180.0,
            appearance_sliders: None,
            page: 3, // 默认落在 显示与外观
            width_slider,
            scale_slider,
            spectrum_sliders,
            offset_search,
            onboarding_search,
            offset_page: 1,
            offset_source: "All".into(),
            offset_sort: TrackOffsetSort::Updated,
            color_input,
            hotkey_inputs,
            perf_monitor: crate::performance::ProcessMonitor::new(),
            source_dir,
            source_name,
            source_selected: None,
            source_add_open: false,
            source_message: String::new(),
            source_undo: None,
            source_draft_preferences: crate::config::PlayerSettings::for_player(""),
            source_detail: None,
            source_offset,
            source_icon: None,
            source_recognition: true,
        }
    }
}

pub(crate) fn slider_value(event: &SliderEvent) -> Option<f32> {
    match event {
        SliderEvent::Change(v) | SliderEvent::Release(v) => Some(v.end()),
    }
}

/// 侧栏主导航的线性图标（复用原版 Web 设置页的 Lucide 风格路径，末项为性能页）。
/// GPUI 的 Svg 元素会把 text_color 作为单色遮罩，因此图标随选中/未选中状态变色。
const NAV_ICONS: [&str; 11] = [
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="m9 5 10 7-10 7Z"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4v16M10 7h8M10 12h8M10 17h5"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h10M4 12h16M4 17h12"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19 12a7 7 0 0 0-.1-1l2-1.5-2-3.4-2.4 1A8 8 0 0 0 15 6l-.3-2.6h-4L10.4 6A8 8 0 0 0 9 7.1l-2.4-1-2 3.4L6.7 11a7 7 0 0 0 0 2l-2.1 1.5 2 3.4 2.4-1a8 8 0 0 0 1.4.8l.3 2.9h4l.3-2.9a8 8 0 0 0 1.4-.8l2.4 1 2-3.4-2-1.5c.1-.3.2-.7.2-1Z"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M10 10h.01M13 10h4M7 14h6M16 14h1"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h10M4 12h16M4 17h9"/><path d="M18 15v6M15 18h6"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="m14 4-4 16M5 8l-3 4 3 4M19 8l3 4-3 4"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="5" width="16" height="14" rx="2"/><path d="M8 9h8M8 13h5"/><circle cx="17" cy="16" r="3"/><path d="m19.2 18.2 1.8 1.8"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.5"/></svg>"##,
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12h4l3-7 4 14 3-7h4"/></svg>"##,
];

/// 侧栏底部「恢复默认」的 Lucide 风格重置图标（收窄/展开共用，避免文本字符大小不一）。
const RESET_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/></svg>"##;

fn nav_icon(index: usize, color: u32) -> gpui::AnyElement {
    let icon_idx = if index == 15 { 10 } else { index };
    gpui::svg()
        .data(NAV_ICONS[icon_idx].as_bytes())
        .w(px(16.0))
        .h(px(16.0))
        .flex_none()
        .text_color(rgb(color))
        .into_any_element()
}

/// 侧栏动画输入（收窄目标与是否立即生效）。
#[derive(Clone, Copy, Debug)]
struct AnimateSidebarInput {
    compact: bool,
    immediate: bool,
}

impl SettingsWindow {
    fn animate_sidebar(&mut self, input: AnimateSidebarInput, now: Instant) {
        let AnimateSidebarInput { compact, immediate } = input;
        self.sidebar_width.target(
            if compact { COMPACT_SIDEBAR_W } else { SIDEBAR_W },
            220, Easing::EaseOut, now, immediate,
        );
        self.sidebar_labels.target(
            if compact { 0.0 } else { 1.0 },
            130, Easing::Linear, now, immediate,
        );
    }

    fn capture_page(&self, window: &Window) -> Option<std::sync::Arc<gpui::RenderImage>> {
        let bounds = self.page_viewport.get()?;
        let hwnd = crate::overlay::own_window(&crate::i18n::text("TaskbarLyrics 设置"))?;
        let scale = window.scale_factor();
        let px = |value: gpui::Pixels| (f32::from(value) * scale).round() as i32;
        #[cfg(debug_assertions)]
        let started = Instant::now();
        let image = crate::desktop_pixels::capture_foreground_client(
            hwnd, px(bounds.origin.x), px(bounds.origin.y), px(bounds.size.width), px(bounds.size.height),
        )?;
        #[cfg(debug_assertions)]
        if std::env::var_os("TLR_PERF_TRACE").is_some() {
            eprintln!("[settings] captured outgoing page {}x{} in {:.1} ms",
                image.width(), image.height(), started.elapsed().as_secs_f64() * 1000.0);
        }
        Some(std::sync::Arc::new(gpui::RenderImage::new(vec![image::Frame::new(image)])))
    }

    pub(crate) fn navigate(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        let reduce_motion = cx.reduce_motion() || system_reduces_motion();
        let outgoing = (!reduce_motion).then(|| self.capture_page(window)).flatten();
        if let Some(retired) = std::mem::replace(&mut self.outgoing_page, outgoing) {
            let _ = window.drop_image(retired);
        }
        let now = Instant::now();
        self.page_motion = if reduce_motion {
            None
        } else {
            let (from_title, from_title_opacity) = self.page_motion.as_ref()
                .map_or((self.page, 1.0), |motion| motion.title(now, self.page));
            let direction = if page > self.page { 1.0 } else { -1.0 };
            let (offset, from_body_opacity) = self.page_motion.as_ref()
                .filter(|motion| now.saturating_duration_since(motion.started) < PAGE_ENTER)
                .map_or((28.0 * direction, 0.85), |motion| motion.body(now));
            Some(PageMotion {
                started: now, from_title, from_title_opacity, from_body_opacity, offset,
                outgoing_offset: -28.0 * direction,
            })
        };
        self.page = page;
        if page == 15 {
            self.perf_monitor.sample();
        }
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        self.page_heading.focus(window, cx);
        cx.notify();
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&crate::i18n::text("TaskbarLyrics 设置"));
        crate::overlay::apply_native_icon(&crate::i18n::text("TaskbarLyrics 设置"));
        let page = self.page;
        crate::spectrum::set_settings_demand(page == 13 && window.is_visible());
        let demo_mode = (page == 3).then(|| crate::config::peek(|c| c.floating_mode));
        self.demo.update(cx, |demo, cx| demo.set_mode(demo_mode, window, cx));
        let now = Instant::now();
        let viewport_width = f32::from(window.viewport_size().width);
        let auto_compact = auto_compact_sidebar(viewport_width, if self.sidebar_auto_compact.unwrap_or(false) { SidebarPrior::Compact } else { SidebarPrior::Expanded });
        let compact = self.sidebar_collapsed || auto_compact;
        if self.sidebar_auto_compact != Some(auto_compact) {
            let initial = self.sidebar_auto_compact.replace(auto_compact).is_none();
            let immediate = initial || cx.reduce_motion() || system_reduces_motion();
            self.animate_sidebar(AnimateSidebarInput { compact, immediate }, now);
        }
        let sidebar_width = self.sidebar_width.value(now);
        let label_opacity = self.sidebar_labels.value(now);
        let show_labels = label_opacity > 0.0 || !compact;
        let compact_progress =
            ((SIDEBAR_W - sidebar_width) / (SIDEBAR_W - COMPACT_SIDEBAR_W)).clamp(0.0, 1.0);
        // 收窄/展开后的几何布局要等宽度动画结束再切换：如果一按下按钮就套用收窄布局，
        // 图标会先跳到居中位置、再随宽度动画滑回去，看起来就是一次闪烁。
        let compact_layout = compact && compact_progress >= 0.999;
        self.content_width = viewport_width - sidebar_width - 56.0;
        self.viewport_width = viewport_width;
        // 窄/宽统一以内容宽判定（原 viewport<900 已由侧栏扣除后的内容宽取代）。
        let layout_width = if self.content_width < LAYOUT_NARROW_CONTENT { LayoutWidth::Narrow } else { LayoutWidth::Wide };

        if self.page_motion.as_ref().is_some_and(|motion| {
            cx.reduce_motion() || now.saturating_duration_since(motion.started) >= TITLE_OUT + TITLE_IN
        }) {
            self.page_motion = None;
        }
        let outgoing = self.page_motion.as_ref().and_then(|motion| motion.outgoing(now));
        if outgoing.is_none() {
            if let Some(retired) = self.outgoing_page.take() {
                let _ = window.drop_image(retired);
            }
        }
        let (title_page, title_opacity) = self.page_motion.as_ref()
            .map_or((page, 1.0), |motion| motion.title(now, page));
        let (body_offset, body_opacity) = self.page_motion.as_ref()
            .map_or((0.0, 1.0), |motion| motion.body(now));
        if self.page_motion.is_some() || self.sidebar_width.active(now) || self.sidebar_labels.active(now) {
            window.request_animation_frame();
        }

        let mut root = gpui::div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(colors().bg))
            .text_color(rgb(colors().text_main))
            .font_family(crate::fonts::FAMILY);

        // ===== 侧栏 =====
        let mut sidebar = gpui::div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(sidebar_width))
            .overflow_hidden()
            .h_full()
            .bg(rgb(colors().sidebar_bg))
            .border_r_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .pt(px(12.0))
            .px(px(12.0))
            .pb(px(12.0))
            // 收窄时图标按钮改成固定方块，统一水平居中；展开时保持整行铺满。
            .when(compact_layout, |this| this.items_center());

        // 原版品牌区：42px 高，30×30 中性色 TL 标记 + 13px 粗体名称 + 11px 副标题。
        sidebar = sidebar.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(11.0))
                .whitespace_nowrap()
                .px(px(8.0))
                .h(px(42.0))
                .mb(px(18.0))
                .when(compact_layout, |this| this.w_full().justify_center().px(px(0.0)))
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(rgba(colors().card_border << 8 | 0x99))
                        .bg(rgb(colors().selected_bg >> 8))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("TL"),
                )
                .when(show_labels, |d| d.child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .opacity(label_opacity)
                        .child(
                            gpui::div()
                                .text_size(px(13.0))
                                .line_height(px(17.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("TaskbarLyrics"),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(rgb(colors().text_sub))
                                .child(crate::i18n::text("桌面歌词工具")),
                        ),
                )),
        );

        // 展示主导航项（含「性能」页）；其余子页面由对应页面内的入口按 index 直接跳转。
        for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 15, 9] {
            let label = PAGES[i];
            let active = i == page;
            sidebar = sidebar.child(
                Button::new(SharedString::new(format!("nav-{i}")))
                    .accessibility_label(crate::i18n::text(label))
                    .ghost()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .mb(px(3.0))
                    // 高度随宽度动画连续过渡（40→36px），避免收窄结束时整列瞬间上跳。
                    .h(px(40.0 - 4.0 * compact_progress))
                    .when(compact_layout, |this| this.w(px(36.0)).px(px(0.0)).justify_center())
                    .when(!compact_layout, |this| this.w_full().px(px(11.0)).justify_start())
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgba(0x00000000))
                    .text_size(px(13.0))
                    .when(active, |item| {
                        item.bg(rgba(colors().sidebar_item_active))
                            .border_color(rgba(colors().card_border << 8 | 0x99))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.navigate(i, window, cx)))
                    .child(gpui::div().flex().flex_row().items_center().w_full().gap(px(10.0))
                        .when(!compact_layout, |this| this.pl(px(4.0 * compact_progress)))
                        .when(compact_layout, |this| this.justify_center())
                        .whitespace_nowrap()
                        .child(nav_icon(i, if active {
                        colors().text_main
                    } else {
                        colors().text_sub
                    }))
                    .when(show_labels, |d| d.child(
                        gpui::div()
                            .opacity(label_opacity)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if active {
                                rgb(colors().text_main)
                            } else {
                                rgba(colors().text_sub << 8 | 0xE6)
                            })
                            .child(crate::i18n::text(label)),
                    ))),
            );
        }

        sidebar = sidebar.child(gpui::div().flex_1());
        let restore_defaults_action: std::rc::Rc<dyn Fn(&mut Window, &mut Context<Self>)> = std::rc::Rc::new(|window, cx| {
            let weak = cx.entity().downgrade();
            window.open_alert_dialog(cx, move |dialog, _, _| dialog.confirm()
                .title(crate::i18n::text("恢复默认设置？"))
                .description(crate::i18n::text("重置外观、快捷键与播放行为，保留单曲偏移、匹配记忆、本地目录和自定义播放器。"))
                .button_props(gpui::component::dialog::DialogButtonProps::default().ok_text(crate::i18n::text("恢复默认")).cancel_text(crate::i18n::text("取消")))
                .on_ok({let weak = weak.clone(); move |_, window, cx| {let _ = weak.update(cx, |state, cx| state.restore_defaults(window, cx)); true}}));
        });
        sidebar = sidebar.child(
            gpui::div()
                .mb_2()
                .rounded(px(7.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .bg(rgba(colors().sidebar_item_hover))
                .flex()
                .items_center()
                .gap(px(7.0))
                // 高度固定 34px，收窄/展开都不缩放，避免底部按钮视觉上变大变小。
                .h(px(34.0))
                .when(compact_layout, |this| this.w(px(34.0)).justify_center().pl(px(0.0)))
                .when(!compact_layout, |this| this.pl(px(11.0 + 2.0 * compact_progress)))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(colors().text_main))
                .hover(|s| s.bg(rgba(colors().sidebar_item_active)))
                .cursor_pointer()
                .id(gpui_kit::SharedString::new("settings-command-633")).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
                .on_click({ let action = restore_defaults_action.clone(); cx.listener(move |_, _, window, cx| action(window, cx)) })
                .on_key_down({ let action = restore_defaults_action.clone(); cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        action(window, cx);
                    }
                }) })
                .child(
                    gpui::svg()
                        .data(RESET_ICON.as_bytes())
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_none()
                        .text_color(rgb(colors().text_main)),
                )
                .when(show_labels, |row| row.child(
                    gpui::div().opacity(label_opacity).child(crate::i18n::text("恢复默认"))
                )),
        );

        sidebar = sidebar.child(Button::new("sidebar-collapse")
            .outline()
            .label(if compact_layout { "›" } else { "‹" })
            // 尺寸固定 32×32，收窄/展开都不缩放，与「恢复默认」一样保持高度不变。
            .w(px(32.0))
            .h(px(32.0))
            .rounded(px(7.0))
            .bg(rgba(colors().sidebar_item_hover))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .text_color(rgb(colors().text_main))
            .tooltip(crate::i18n::text(if compact_layout { "展开侧栏" } else { "收起侧栏" }))
            .accessibility_label(crate::i18n::text(if compact_layout { "展开侧栏" } else { "收起侧栏" }))
            .disabled(auto_compact)
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_collapsed = !this.sidebar_collapsed;
                let immediate = cx.reduce_motion() || system_reduces_motion();
                let now = Instant::now();
                this.animate_sidebar(AnimateSidebarInput { compact: this.sidebar_collapsed, immediate }, now);
                cx.notify();
            })));

        // ===== 顶部标题区（固定，不随内容滚动） =====
        let page_title = PAGES.get(title_page).copied().unwrap_or("设置");
        let mut topbar = gpui::div()
            .id("settings-page-heading")
            .track_focus(&self.page_heading)
            .flex()
            .flex_row()
            .flex_none()
            .items_start()
            .justify_between()
            .gap_4()
            .min_h(px(72.0))
            .px(px(28.0))
            .pt(px(18.0))
            .pb(px(14.0))
            .pr(px(148.0))
            .border_b_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .opacity(title_opacity)
                    // 页头即标题栏：拖动标题文字区可移动窗口，双击可最大化（原生非客户区行为）。
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        gpui::div()
                            .text_size(px(24.0))
                            .line_height(px(30.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(crate::i18n::text(page_title)),
                    )
                    .child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(rgb(colors().text_sub))
                            .child(
                                gpui::div()
                                    .min_w_0()
                                    .truncate()
                                    .child(crate::i18n::text(subtitle_for(title_page))),
                            )
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .flex_none()
                                    .gap(px(6.0))
                                    .text_size(px(11.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child(
                                        gpui::div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(3.0))
                                            .bg(rgb(colors().success)),
                                    )
                                    .child(crate::i18n::t("UI_ChangesAppliedImmediately")),
                            ),
                    ),
            );
        if page != 9 {
            if let Some(info) = crate::updater::pending_update_banner() {
                topbar = topbar.child(
                    Button::new("topbar-update-banner")
                        .outline()
                        .label(format!("发现新版本 {}", info.tag))
                        .on_click(cx.listener(|this, _, window, cx| this.navigate(9, window, cx))),
                );
            }
        }

        // ===== 内容区（p-6，可滚动） =====
        let mut content = gpui::div()
            .relative()
            .left(px(body_offset))
            .opacity(body_opacity)
            .flex()
            .flex_col()
            .w_full()
            .min_w_0();
        let main = gpui::div()
            .id(format!("settings-main-{page}"))
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(28.0))
            .pt(px(22.0))
            .pb(px(30.0));

        if let Some(message) = crate::config::save_error().or_else(|| FEEDBACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()) {
            content = content.child(gpui::div().mb_3().child(crate::i18n::text(&message)));
        }
        content = content.child((self.render_page)(self, page, layout_width, window, cx));

        let page_viewport = self.page_viewport.clone();
        let body = gpui::div()
            .id("settings-page-viewport")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_prepaint(move |bounds, _, _| page_viewport.set(Some(bounds)))
            .child(main.child(content))
            .when_some(outgoing.zip(self.outgoing_page.clone()), |body, ((offset, opacity), image)| {
                body.child(gpui::img(image)
                    .absolute().left(px(offset)).top_0().size_full().opacity(opacity))
            });

        // 窗口按钮嵌在页头右上角，不再单独占一条标题栏：
        // 命中测试交给系统（Min/Max/Close），拖动与双击最大化由页头的 Drag 区负责。
        let icon_color = rgb(colors().text_main);
        let t = colors();
        let (hover_neutral_bg, hover_neutral_fg) = (rgba(t.sidebar_item_hover), icon_color);
        let (hover_close_bg, hover_close_fg) = (rgba(0xC42B1CFF), rgba(0xFFFFFFFF));
        let (active_neutral_bg, active_close_bg) =
            (rgba(t.sidebar_item_active), rgba(0xB01D16FF));
        let control = |id: &'static str, area: WindowControlArea, close: bool, glyph: gpui::AnyElement| {
            let (hover_bg, hover_fg, active_bg) = if close {
                (hover_close_bg, hover_close_fg, active_close_bg)
            } else {
                (hover_neutral_bg, hover_neutral_fg, active_neutral_bg)
            };
            gpui::div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h(px(34.0))
                .flex_none()
                .text_color(icon_color)
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .active(move |style| style.bg(active_bg).text_color(hover_fg))
                .window_control_area(area)
                .child(glyph)
        };
        let window_controls = gpui::div()
            .flex()
            .flex_row()
            .items_start()
            .flex_none()
            .child(control(
                "settings-win-min",
                WindowControlArea::Min,
                false,
                Icon::new(IconName::WindowMinimize).with_size(px(11.0)).into_any_element(),
            ))
            .child(control(
                "settings-win-max",
                WindowControlArea::Max,
                false,
                Icon::new(if window.is_maximized() {
                    IconName::WindowRestore
                } else {
                    IconName::WindowMaximize
                })
                .with_size(px(11.0))
                .into_any_element(),
            ))
            .child(control(
                "settings-win-close",
                WindowControlArea::Close,
                true,
                Icon::new(IconName::WindowClose).with_size(px(11.0)).into_any_element(),
            ));

        let workspace = gpui::div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(topbar)
            .child(body)
            .child(window_controls.absolute().top(px(0.0)).right(px(0.0)));

        let row = gpui::div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .child(sidebar)
            .child(workspace);

        root = root.child(row);
        root
    }
}

pub(crate) fn subtitle_for(page: usize) -> String {
    match page {
        0 => "选择播放器并查看配置说明。".to_string(),
        1 => "选择要监控的音乐播放器，并配置各自的歌词来源。".to_string(),
        2 => "调整歌词来源、翻译与逐字扫描。".to_string(),
        3 => "调整歌词显示的尺寸、文字、窗口外观与位置，并在歌词窗口中即时检查效果。".to_string(),
        4 => "启动行为与工具窗口外观。".to_string(),
        5 => "全局媒体快捷键。".to_string(),
        6 => "调整当前歌曲同步，并管理按来源保存的偏移。".to_string(),
        7 => "管理歌词提示、诊断工具和缓存数据。".to_string(),
        8 => "查看候选歌词并人工修正匹配结果。".to_string(),
        9 => "查看版本、更新、许可证与项目技术信息。".to_string(),
        10 => "各播放器的 SMTC 识别能力与歌词来源参考。".to_string(),
        11 => "选择歌词字体家族、字重与前景色。".to_string(),
        12 => "切换工具窗口主题与预设色板。".to_string(),
        13 => "23 项频调参数实时调整，改动自动保存。".to_string(),
        14 => "选择歌词显示所在的显示器。".to_string(),
        15 => "查看软件实时 CPU 与内存占用趋势。".to_string(),
        _ => "更多设置。".to_string(),
    }
}

/// 「关于」页展示的版本号：开发构建带 beta 标记与构建时间，发布构建只显示语义化版本。
pub(crate) fn display_version() -> String {
    if cfg!(debug_assertions) {
        format!(
            "{}-beta · {}",
            env!("CARGO_PKG_VERSION"),
            option_env!("BUILD_TIMESTAMP").unwrap_or("dev")
        )
    } else {
        env!("CARGO_PKG_VERSION").to_string()
    }
}

pub(crate) fn placeholder_body() -> gpui::AnyElement {
    gpui::div()
        .mt_4()
        .p_4()
        .rounded(px(10.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .text_color(rgb(colors().text_sub))
        .text_size(px(12.0))
        .child(crate::i18n::text("该页面正在按原版 1:1 复刻中，敬请期待后续版本。"))
        .into_any_element()
}

pub(crate) fn card_title(title: &'static str, desc: &str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            gpui::div()
                .text_size(px(14.0))
                .line_height(px(18.0))
                .font_weight(gpui::FontWeight::BOLD)
                .child(crate::i18n::text(title)),
        )
        .child(
            gpui::div()
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text(desc)),
        )
        .into_any_element()
}

/// 基础值步进行：标签 + −/值/+（高级尺寸调整）。
pub(crate) fn stepper_row(
    label: &'static str,
    desc: &str,
    value_text: String,
    on_minus: impl Fn(&mut crate::config::Config) + Send + 'static,
    on_plus: impl Fn(&mut crate::config::Config) + Send + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            gpui::div()
                .flex_none()
                .w(px(150.0))
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        )
        .child(
            gpui::div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(action_button("−", move |_, _| {
                    crate::config::with(true, |c| on_minus(c));
                }))
                .child(
                    gpui::div()
                        .w(px(64.0))
                        .text_align(gpui::TextAlign::Center)
                        .text_size(px(12.0))
                        .text_color(rgb(colors().text_main))
                        .child(value_text),
                )
                .child(action_button("+", move |_, _| {
                    crate::config::with(true, |c| on_plus(c));
                })),
        )
        .into_any_element()
}

/// 小按钮 + 点击后通知窗口刷新（新设置控件统一走这里，保证 revision 后画面同步）。
pub(crate) fn action_button_notify(
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    let c = colors();
    let primary_text = if c.toggle_on < 0x808080 { 0xFFFFFF } else { 0x171717 };
    let action = std::rc::Rc::new(on_click);
    let click_action = action.clone();
    let key_action = action;
    gpui::div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(28.0))
        .px(px(9.0))
        .rounded(px(7.0))
        .bg(rgb(c.toggle_on))
        .hover(move |s| s.bg(rgba(c.toggle_on << 8 | 0xD9)))
        .cursor_pointer()
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(primary_text))
        .id(gpui_kit::SharedString::new(format!("settings-command-2246-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(cx.listener(move |_, _, _, cx| {
            click_action();
            cx.notify();
        }))
        .on_key_down(cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_action();
                cx.notify();
            }
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

/// 小按钮（匹配页/来源页动作）
pub(crate) fn action_button(
    label: &'static str,
    on_click: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let c = colors();
    let primary_text = if c.toggle_on < 0x808080 { 0xFFFFFF } else { 0x171717 };
    let action = std::rc::Rc::new(on_click);
    let click_action = action.clone();
    let key_action = action;
    gpui::div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(28.0))
        .px(px(9.0))
        .rounded(px(7.0))
        .bg(rgb(c.toggle_on))
        .hover(move |s| s.bg(rgba(c.toggle_on << 8 | 0xD9)))
        .cursor_pointer()
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(primary_text))
        .id(gpui_kit::SharedString::new(format!("settings-command-2268-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(move |_, window, cx| click_action(window, cx))
        .on_key_down(move |ev: &gpui::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_action(window, cx);
            }
        })
        .child(crate::i18n::text(label))
        .into_any_element()
}

/// AppId 关键字 → 展示名。
pub(crate) fn source_label(kw: &str) -> String {
    let k = kw.to_ascii_lowercase();
    if k.contains("cloudmusic") {
        return "网易云音乐".into();
    }
    if k.contains("qqmusic") {
        return "QQ 音乐".into();
    }
    if k.contains("kugou") {
        return "酷狗音乐".into();
    }
    if k.contains("kuwo") {
        return "酷我音乐".into();
    }
    if k.contains("spotify") {
        return "Spotify".into();
    }
    if k.contains("foobar") {
        return "foobar2000".into();
    }
    kw.to_string()
}

/// 把关键字在顺序表里移动一格；不存在则插入到 0/-1 位（上移=新增优先）。
pub(crate) fn reorder(list: &mut Vec<String>, kw: &str, delta: i32) {
    if let Some(pos) = list.iter().position(|x| x == kw) {
        let new = (pos as i32 + delta).clamp(0, list.len() as i32 - 1) as usize;
        list.remove(pos);
        list.insert(new, kw.to_string());
    } else if delta < 0 {
        list.insert(0, kw.to_string());
    } else {
        list.push(kw.to_string());
    }
}

/// #RRGGBB / #AARRGGBB → GPUI 颜色；解析失败用中性灰。
pub(crate) fn parse_hex_rgb(value: &str) -> gpui::Rgba {
    let hex = value.trim_start_matches('#');
    let (r, g, b) = if hex.len() >= 6 {
        (
            u8::from_str_radix(&hex[hex.len() - 6..hex.len() - 4], 16).unwrap_or(128),
            u8::from_str_radix(&hex[hex.len() - 4..hex.len() - 2], 16).unwrap_or(128),
            u8::from_str_radix(&hex[hex.len() - 2..], 16).unwrap_or(128),
        )
    } else {
        (128, 128, 128)
    };
    rgb((0xFFu32 << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
}

pub(crate) fn available_displays() -> Vec<String> {
    crate::floating_displays::connected().into_iter().map(|display| display.id).collect()
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        crate::spectrum::set_settings_demand(false);
        crate::performance::trim_working_set();
    }
}

#[cfg(test)]
mod responsive_sidebar_tests {
    use super::{auto_compact_sidebar, SidebarPrior};

    #[test]
    fn threshold_has_room_to_reverse_without_flicker() {
        assert!(!auto_compact_sidebar(800.0, SidebarPrior::Expanded));
        assert!(auto_compact_sidebar(799.0, SidebarPrior::Expanded));
        assert!(auto_compact_sidebar(801.0, SidebarPrior::Compact));
        assert!(auto_compact_sidebar(815.0, SidebarPrior::Compact));
        assert!(!auto_compact_sidebar(816.0, SidebarPrior::Compact));
    }
}
