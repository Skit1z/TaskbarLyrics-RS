//! 设置窗口（1:1 对齐原版布局：侧栏 + 页头 + 内容卡片）。
//! 现有 10 页保持不变，追加播放器兼容 / 文字与颜色 / 主题与色板 / 频谱调参 / 显示器页；
//! 所有控件直接写回 config 并推进 revision，`placeholder_body()` 仅作越界兜底。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit as gpui;
use gpui_kit::{
    px, rgba, rgb, size, AppContext, Context, Entity, IntoElement, InteractiveElement,
    ParentElement, Render, SharedString, Styled, Window,
};
use gpui::prelude::FluentBuilder;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::base::{Disableable, ElementExt};
use gpui_kit::component::{button::{Button, ButtonVariants}, WindowExt};
use crate::config::{SpectrumParam, TrackOffsetSort};
use crate::motion::{ease_out_cubic, Easing, Motion};
use crate::ui::{FLOATING_MODE, OVERLAY_WIDTH, SCALE_PERCENT};

const SIDEBAR_W: f32 = 220.0;
const COMPACT_SIDEBAR_W: f32 = 68.0;
const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.0;
const SIDEBAR_EXPAND_WIDTH: f32 = 816.0;

fn auto_compact_sidebar(width: f32, was_compact: bool) -> bool {
    width < if was_compact { SIDEBAR_EXPAND_WIDTH } else { SIDEBAR_COLLAPSE_WIDTH }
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
        (progress < 1.0).then(|| (self.outgoing_offset * progress * progress, 1.0 - progress))
    }

    fn body(&self, now: Instant) -> (f32, f32) {
        let progress = ease_out_cubic(now.saturating_duration_since(self.started).as_secs_f32() / PAGE_ENTER.as_secs_f32());
        (self.offset * (1.0 - progress), self.from_body_opacity + (1.0 - self.from_body_opacity) * progress)
    }
}
static FEEDBACK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
pub fn feedback(message: impl Into<String>) { *FEEDBACK.lock().unwrap() = Some(message.into()); }
pub(crate) fn focus_color() -> gpui::Rgba { rgb(colors().toggle_on) }

/// 设置窗口当前色板：`tool_window_theme` 驱动（System 跟随 AppsUseLightTheme）。
#[derive(Clone, Copy)]
pub(crate) struct ToolColors {
    pub(crate) bg: u32,
    // 注意：gpui 的 rgba() 读取 0xRRGGBBAA，而不是 0xAARRGGBB。
    pub(crate) sidebar_item_hover: u32, // RRGGBBAA
    pub(crate) sidebar_item_active: u32, // RRGGBBAA
    pub(crate) selected_bg: u32, // RRGGBBAA
    pub(crate) text_main: u32,
    pub(crate) text_sub: u32,
    pub(crate) card_bg: u32,
    pub(crate) card_border: u32,
    /// 开关轨道颜色：开启为蓝色、关闭为深灰（对齐原版设置页的 switch）。
    pub(crate) toggle_on: u32,
    pub(crate) toggle_off: u32,
}

pub(crate) fn system_uses_light_theme() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::core::{HSTRING, PCWSTR};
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
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

pub(crate) fn colors() -> ToolColors {
    thread_local! { static CACHE: std::cell::Cell<Option<(u64, std::time::Instant, ToolColors)>> = const { std::cell::Cell::new(None) }; }
    let revision = crate::config::revision();
    if let Some((old, checked, colors)) = CACHE.with(|cache| cache.get()) {
        if old == revision && checked.elapsed() < std::time::Duration::from_secs(2) { return colors; }
    }
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    let dark = crate::config::resolve_tool_window_theme(&theme, system_uses_light_theme())
        == crate::config::ToolTheme::Dark;
    let result = if dark {
        ToolColors {
            bg: 0x18181B,
            sidebar_item_hover: 0xFFFFFF14,
            sidebar_item_active: 0x2A2A2DFF,
            selected_bg: 0x2A2A2DFF,
            text_main: 0xF4F4F5,
            text_sub: 0xA1A1AA,
            card_bg: 0x232323,
            card_border: 0x333333,
            // 这两个值只经 rgb() 使用（rgb 取低 24 位），不能带 alpha 字节。
            toggle_on: 0x002563EB,
            toggle_off: 0x0052525B,
        }
    } else {
        ToolColors {
            bg: 0xFFFFFF,
            sidebar_item_hover: 0x0A0A0A0E,
            sidebar_item_active: 0x14141418,
            selected_bg: 0x00000008,
            text_main: 0x1A1A1A,
            text_sub: 0x8A8A8A,
            card_bg: 0xF7F7F7,
            card_border: 0xE4E4E4,
            toggle_on: 0x002B7BD3,
            toggle_off: 0x00B9B9B9,
        }
    };
    CACHE.with(|cache| cache.set(Some((revision, std::time::Instant::now(), result))));
    result
}

const PAGES: [&str; 15] = [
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
];

pub struct SettingsWindow {
    pub(crate) page: usize,
    pub(crate) demo: Entity<crate::demo::DemoView>,
    pub(crate) scroll: gpui::ScrollHandle,
    sidebar_collapsed: bool,
    sidebar_width: Motion,
    sidebar_labels: Motion,
    sidebar_auto_compact: Option<bool>,
    page_motion: Option<PageMotion>,
    page_viewport: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    outgoing_page: Option<std::sync::Arc<gpui::RenderImage>>,
    page_heading: gpui::FocusHandle,
    pub(crate) content_narrow: bool,
    pub(crate) content_width: f32,
    pub(crate) appearance_sliders: Option<crate::settings_pages::appearance::PageSliders>,
    pub(crate) width_slider: Entity<SliderState>,
    pub(crate) scale_slider: Entity<SliderState>,
    /// 23 个频谱参数滑杆：与调试窗口共用 config 元数据。
    pub(crate) spectrum_sliders: Vec<(SpectrumParam, Entity<SliderState>)>,
    /// 单曲偏移页：搜索框 + 过滤 + 分页。
    pub(crate) offset_search: Entity<InputState>,
    pub(crate) offset_page: usize,
    pub(crate) offset_source: String,
    pub(crate) offset_sort: TrackOffsetSort,
    /// 文字与颜色页：任意 hex 颜色输入框（即时校验 + 预览 + 写回）。
    pub(crate) color_input: Entity<InputState>,
    /// 快捷键页：9 个可编辑绑定输入框，顺序与 `MediaHotkeyAction::ALL` 一致。
    pub(crate) hotkey_inputs: Vec<Entity<InputState>>,
    pub(crate) source_dir: Entity<InputState>,
    pub(crate) source_name: Entity<InputState>,
    pub(crate) source_selected: Option<String>,
    pub(crate) source_add_open: bool,
    pub(crate) source_message: String,
    pub(crate) source_undo: Option<crate::config::Config>,
    pub(crate) source_draft_preferences: crate::config::PlayerSettings,
    pub(crate) source_detail: Option<String>,
    pub(crate) source_offset: Entity<InputState>,
    pub(crate) source_icon: Option<String>,
    pub(crate) source_recognition: bool,
}

thread_local! {
    static SETTINGS_HANDLE: std::cell::RefCell<Option<gpui::AnyWindowHandle>> = const { std::cell::RefCell::new(None) };
}

/// 让 gpui-component 的 Input/Slider 等控件跟随本项目的深浅主题，
/// 否则深色设置窗口里的输入框仍是组件库默认的白底黑字。
pub(crate) fn sync_component_theme(cx: &mut gpui::App) {
    use gpui_kit::component::theme::{Theme, ThemeMode};
    let theme = crate::config::peek(|c| c.tool_window_theme.clone());
    let dark = crate::config::resolve_tool_window_theme(&theme, system_uses_light_theme())
        == crate::config::ToolTheme::Dark;
    if !cx.has_global::<Theme>() || Theme::global(cx).is_dark() != dark {
        Theme::change(
            if dark { ThemeMode::Dark } else { ThemeMode::Light },
            None,
            cx,
        );
    }
}

pub fn toggle_window(cx: &mut gpui::App) {
    let _ = crate::fonts::ensure_weight(cx, crate::fonts::FontWeight::Regular);
    if let Some(handle) = SETTINGS_HANDLE.with(|cell| cell.borrow_mut().take()) {
        if handle.update(cx, |_, window, _| window.remove_window()).is_ok() { return; }
    }
    let opts = gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
            None,
            size(px(std::env::var("TL_PREVIEW_SETTINGS_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(1180.0)), px(760.0)),
            cx,
        ))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("TaskbarLyrics 设置".into()),
            ..Default::default()
        }),
        kind: gpui::WindowKind::Normal,
        is_resizable: true,
        window_min_size: Some(size(px(600.0), px(480.0))),
        ..Default::default()
    };
    sync_component_theme(cx);
    eprintln!("[settings] opts.show={:?} focus={:?} kind={:?}", opts.show, opts.focus, opts.kind);
    let opened = gpui_kit::open_window(opts, cx, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    match &opened {
        Ok((handle, _entity)) => {
            eprintln!("[settings] opened ok");
            SETTINGS_HANDLE.with(|cell| *cell.borrow_mut() = Some(*handle));
        }
        Err(e) => eprintln!("[settings] open failed: {e}"),
    }
    let _ = opened;
}

impl SettingsWindow {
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
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
                    crate::config::set_spectrum_param(param, v as f64);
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
                    let current = crate::config::save_error().or_else(|| FEEDBACK.lock().unwrap().clone());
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
                *crate::smtc::APP_IDS.lock().unwrap() = ids;
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        let source_dir = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::text("本地歌词文件夹")));
        source_dir.update(cx, |state, cx| state.set_value(crate::netease::local_lyrics_dir().display().to_string(), window, cx));
        let source_name = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::text("显示名称（可选）")));
        let source_offset = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        Self {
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
            content_narrow: false,
            content_width: 900.0,
            appearance_sliders: None,
            page: 3, // 默认落在 显示与外观
            width_slider,
            scale_slider,
            spectrum_sliders,
            offset_search,
            offset_page: 1,
            offset_source: "All".into(),
            offset_sort: TrackOffsetSort::Updated,
            color_input,
            hotkey_inputs,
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

/// 侧栏 10 项导航的线性图标（复用原版 Web 设置页的 Lucide 风格路径）。
/// GPUI 的 Svg 元素会把 text_color 作为单色遮罩，因此图标随选中/未选中状态变色。
const NAV_ICONS: [&str; 10] = [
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
];

fn nav_icon(index: usize, color: u32) -> gpui::AnyElement {
    gpui::svg()
        .data(NAV_ICONS[index].as_bytes())
        .w(px(16.0))
        .h(px(16.0))
        .flex_none()
        .text_color(rgb(color))
        .into_any_element()
}

impl SettingsWindow {
    fn animate_sidebar(&mut self, compact: bool, now: Instant, immediate: bool) {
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
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        self.page_heading.focus(window, cx);
        cx.notify();
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&crate::i18n::text("TaskbarLyrics 设置"));
        crate::icons::apply_native_icon(&crate::i18n::text("TaskbarLyrics 设置"));
        let page = self.page;
        crate::spectrum::set_settings_demand(page == 13 && window.is_visible());
        let demo_mode = (page == 3).then(|| crate::config::peek(|c| c.floating_mode));
        self.demo.update(cx, |demo, cx| demo.set_mode(demo_mode, window, cx));
        let now = Instant::now();
        let viewport_width = f32::from(window.viewport_size().width);
        let auto_compact = auto_compact_sidebar(viewport_width, self.sidebar_auto_compact.unwrap_or(false));
        let compact = self.sidebar_collapsed || auto_compact;
        if self.sidebar_auto_compact != Some(auto_compact) {
            let initial = self.sidebar_auto_compact.replace(auto_compact).is_none();
            let immediate = initial || cx.reduce_motion() || system_reduces_motion();
            self.animate_sidebar(compact, now, immediate);
        }
        let sidebar_width = self.sidebar_width.value(now);
        let label_opacity = self.sidebar_labels.value(now);
        let show_labels = label_opacity > 0.0 || !compact;
        let compact_progress = (SIDEBAR_W - sidebar_width) / (SIDEBAR_W - COMPACT_SIDEBAR_W);
        let narrow = viewport_width < 900.0;
        self.content_narrow = narrow;
        self.content_width = viewport_width - sidebar_width - 48.0;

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
            .flex_row()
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
            .bg(rgb(colors().bg))
            .border_r_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .pt_4()
            .px_3();

        sidebar = sidebar.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2p5()
                .whitespace_nowrap()
                .px_2()
                .mb_4()
                .child(
                    gpui::img("app-icon.ico")
                        .flex_none()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(8.0)),
                )
                .when(show_labels, |d| d.child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .opacity(label_opacity)
                        .child(
                            gpui::div()
                                .text_size(px(13.0))
                                .line_height(px(17.0))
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

        // 仅展示截图中的 10 项主导航；其余页面由对应页面内的入口按 index 直接跳转。
        for (i, label) in PAGES.iter().take(10).enumerate() {
            let active = i == page;
            sidebar = sidebar.child(
                Button::new(SharedString::new(format!("nav-{i}")))
                    .accessibility_label(crate::i18n::text(label))
                    .ghost()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .gap_2p5()
                    .h(px(34.0))
                    .px_2p5()
                    .mb(px(2.0))
                    .rounded(px(6.0))
                    .text_size(px(12.5))
                    .when(active, |item| item.bg(rgba(colors().sidebar_item_active)))
                    .on_click(cx.listener(move |this, _, window, cx| this.navigate(i, window, cx)))
                    .child(gpui::div().flex().flex_row().items_center().w_full().gap_2p5()
                        .pl(px(4.0 * compact_progress))
                        .whitespace_nowrap()
                        .child(nav_icon(i, if active {
                        colors().text_main
                    } else {
                        colors().text_sub
                    }))
                    .when(show_labels, |d| d.child(
                        gpui::div()
                            .opacity(label_opacity)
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
        sidebar = sidebar.child(
            gpui::div()
                .mx_2()
                .mb_1()
                .h(px(34.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .flex()
                .items_center()
                .gap_1()
                .pl(px(8.0 + 2.0 * compact_progress))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_size(px(12.0))
                .text_color(rgb(colors().text_sub))
                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                .cursor_pointer()
                .id(gpui_kit::SharedString::new("settings-command-633")).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(|_, _, window, cx| {
                    let weak = cx.entity().downgrade();
                    window.open_alert_dialog(cx, move |dialog, _, _| dialog.confirm()
                        .title(crate::i18n::text("恢复默认设置？"))
                        .description(crate::i18n::text("重置外观、快捷键与播放行为，保留单曲偏移、匹配记忆、本地目录和自定义播放器。"))
                        .button_props(gpui::component::dialog::DialogButtonProps::default().ok_text(crate::i18n::text("恢复默认")).cancel_text(crate::i18n::text("取消")))
                        .on_ok({let weak = weak.clone(); move |_, window, cx| {let _ = weak.update(cx, |state, cx| state.restore_defaults(window, cx)); true}}));
                }))
                .child("⟳")
                .when(show_labels, |row| row.child(
                    gpui::div().opacity(label_opacity).child(crate::i18n::text("恢复默认"))
                )),
        );

        sidebar = sidebar.child(Button::new("sidebar-collapse")
            .ghost()
            .label(if compact { "›" } else { "‹" })
            .h(px(30.0))
            .disabled(auto_compact)
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_collapsed = !this.sidebar_collapsed;
                let immediate = cx.reduce_motion() || system_reduces_motion();
                let now = Instant::now();
                this.animate_sidebar(this.sidebar_collapsed, now, immediate);
                cx.notify();
            })));

        // ===== 顶部标题区（固定，不随内容滚动） =====
        let page_title = PAGES.get(title_page).copied().unwrap_or("设置");
        let topbar = gpui::div()
            .id("settings-page-heading")
            .track_focus(&self.page_heading)
            .flex()
            .flex_row()
            .flex_none()
            .items_start()
            .justify_between()
            .gap_4()
            .px_6()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .opacity(title_opacity)
                    .child(
                        gpui::div()
                            .text_size(px(24.0))
                            .line_height(px(30.0))
                            .child(crate::i18n::text(page_title)),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text(subtitle_for(title_page))),
                    ),
            );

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
            .px_6()
            .pt_4()
            .pb_6();

        if let Some(message) = crate::config::save_error().or_else(|| FEEDBACK.lock().unwrap().clone()) {
            content = content.child(gpui::div().mb_3().child(crate::i18n::text(&message)));
        }
        use crate::settings_pages as pages;
        match page {
            0 => content = content.child(pages::onboarding::getting_started_page(narrow, cx)),
            1 => content = content.child(pages::sources::sources_page(self, cx)),
            2 => content = content.child(pages::lyrics::lyrics_page(narrow, cx)),
            3 => content = content.child(pages::appearance::appearance_page(self, window, cx)),
            4 => content = content.child(pages::general::general_page(window, cx)),
            5 => content = content.child(pages::general::hotkeys_page(self, cx)),
            6 => content = content.child(pages::general::offset_page(self, window, cx)),
            7 => content = content.child(pages::general::advanced_page(cx)),
            8 => content = content.child(pages::lyrics::matching_page(cx)),
            9 => content = content.child(pages::onboarding::about_page(narrow, window, cx)),
            10 => content = content.child(pages::sources::player_compat_page()),
            11 => content = content.child(pages::appearance::typography_page(self, window, cx)),
            12 => content = content.child(pages::appearance::theme_page(cx)),
            13 => content = content.child(pages::spectrum::spectrum_tuning_page(self, window, cx)),
            14 => content = content.child(pages::appearance::display_page(cx)),
            _ => content = content.child(placeholder_body()),
        }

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

        let workspace = gpui::div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(topbar)
            .child(body);

        root = root
            .child(sidebar)
            .child(workspace);
        root
    }
}

pub(crate) fn subtitle_for(page: usize) -> String {
    match page {
        0 => "快速了解如何开始使用桌面歌词。".to_string(),
        1 => "管理正在使用的音乐播放器与歌词来源。".to_string(),
        2 => "调整歌词来源、翻译与逐字扫描。".to_string(),
        3 => "调整歌词显示的尺寸、文字、窗口外观与位置，并在歌词窗口中即时检查效果。".to_string(),
        4 => "常规行为与启动设置。".to_string(),
        5 => "全局媒体快捷键。".to_string(),
        6 => "微调歌词时间轴，修正提前或延后。".to_string(),
        7 => "高级参数与调试工具。".to_string(),
        8 => "查看候选歌词并人工修正匹配结果。".to_string(),
        9 => "版本与项目信息。".to_string(),
        10 => "各播放器的 SMTC 识别能力与歌词来源参考。".to_string(),
        11 => "选择歌词字体家族、字重与前景色。".to_string(),
        12 => "切换工具窗口主题与预设色板。".to_string(),
        13 => "23 项频调参数实时调整，改动自动保存。".to_string(),
        14 => "选择歌词显示所在的显示器。".to_string(),
        _ => "更多设置。".to_string(),
    }
}

pub(crate) fn placeholder_body() -> gpui::AnyElement {
    gpui::div()
        .mt_4()
        .p_4()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .text_color(rgb(colors().text_sub))
        .text_size(px(12.5))
        .child(crate::i18n::text("该页面正在按原版 1:1 复刻中，敬请期待后续版本。"))
        .into_any_element()
}

/// 开关行：点击切换，右侧显示状态。
pub(crate) fn toggle_row(
    title: &'static str,
    desc: &'static str,
    on: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text(title)))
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
                .w(px(56.0))
                .h(px(24.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .text_color(if on {
                    rgb(colors().bg)
                } else {
                    rgb(colors().text_main)
                })
                .bg(if on {
                    rgb(colors().toggle_on)
                } else {
                    rgb(colors().toggle_off)
                })
                .id(gpui_kit::SharedString::new(format!("setting-switch-{title}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( on_click)
                .child(crate::i18n::text(if on { "已开启" } else { "已关闭" })),
        )
        .into_any_element()
}

/// 开始使用：三步引导
pub(crate) fn getting_started_page() -> gpui::AnyElement {
    let steps = [
        ("1", "播放音乐", "打开网易云音乐等播放器播放任意歌曲，任务栏左侧会自动出现歌词与封面。"),
        ("2", "确认系统识别", "歌词依赖系统媒体接口（SMTC）。网易云需安装 InfLink-rs 插件以提供播放进度与歌曲 ID。"),
        ("3", "个性化调整", "托盘右键可切换模式、翻译、逐字扫描与偏移；本页\"显示与外观\"可调整尺寸与缩放。"),
    ];
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    for (num, title, desc) in steps {
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .bg(rgb(0x2B7BD3))
                        .text_color(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .child(num.to_string()),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text(title)))
                        .child(
                            gpui::div()
                                .text_size(px(11.0))
                                .text_color(rgb(colors().text_sub))
                                .child(crate::i18n::text(desc)),
                        ),
                ),
        );
    }
    col.into_any_element()
}

/// 播放源：SMTC 播放器说明 + 歌词来源开关
pub(crate) fn sources_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let fallback = crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title("播放器识别", "歌词经 Windows 系统媒体接口自动识别正在播放的曲目，无需逐个配置插件。"));
    let players = [
        ("网易云音乐", "支持 · 需 InfLink-rs 插件补全进度"),
        ("QQ 音乐", "支持 · 完整歌曲信息"),
        ("酷狗音乐", "有限支持 · 部分版本进度不可靠"),
        ("Spotify", "支持 · 歌词由在线来源匹配"),
        ("其他播放器", "视播放器而定，能提供 SMTC 信息即可"),
    ];
    for (name, status) in players {
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(gpui::div().text_size(px(12.0)).child(name.to_string()))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(status.to_string()),
                ),
        );
    }

    col = col.child(card_title(
        "歌词来源",
        "按歌曲 ID 精确取词（推荐，来自 InfLink），来源关闭时仅按标题搜索。",
    ));
    col = col.child(toggle_row(
        "网易云标题搜索兜底",
        "无歌曲 ID 时按标题与歌手搜索歌词",
        fallback,
        move |_, _, _| {
            let now = !crate::netease::SEARCH_FALLBACK.load(Ordering::SeqCst);
            crate::netease::SEARCH_FALLBACK.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.search_fallback = now);
        },
    ));

    // 来源优先级：多播放器同时播放时按此顺序选择会话（上移/下移即时生效）
    col = col.child(card_title(
        "来源优先级",
        "多个播放器同时播放时，按此顺序选择歌词来源；列表为当前活动的 SMTC 会话。",
    ));
    let order = crate::config::peek(|c| c.source_order.clone());
    let sessions = crate::smtc::APP_IDS.lock().unwrap().clone();
    // 合并展示：配置顺序在前，活动会话中未覆盖的按出现顺序补后（去重）
    let mut merged: Vec<String> = Vec::new();
    for kw in &order {
        if !kw.is_empty() && !merged.contains(kw) {
            merged.push(kw.clone());
        }
    }
    for app in &sessions {
        let kw = app.to_ascii_lowercase();
        if !merged
            .iter()
            .any(|m| kw.contains(m.as_str()) || m.contains(kw.as_str()))
        {
            merged.push(kw);
        }
    }
    if merged.is_empty() {
        col = col.child(
            gpui::div()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .text_size(px(11.5))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text("没有活动的 SMTC 会话——打开任意音乐播放器后刷新可见。")),
        );
    }
    for (idx, kw) in merged.iter().enumerate() {
        let display = source_label(kw);
        let kw_up = kw.clone();
        let kw_down = kw.clone();
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            gpui::div()
                                .text_size(px(12.0))
                                .child(format!("{}. {}", idx + 1, display)),
                        )
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .text_color(rgb(colors().text_sub))
                                .child(kw.clone()),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(action_button("上移", move |_, _, _| {
                            crate::config::with(false, |c| {
                                reorder(&mut c.source_order, &kw_up, -1)
                            });
                        }))
                        .child(action_button("下移", move |_, _, _| {
                            crate::config::with(false, |c| {
                                reorder(&mut c.source_order, &kw_down, 1)
                            });
                        })),
                ),
        );
    }

    let _ = cx;
    col.into_any_element()
}

/// 歌词页：翻译/逐字扫描开关（与托盘菜单同源）
pub(crate) fn lyrics_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let translation = crate::ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
    let word_scan = crate::ui::WORD_SCAN_ON.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title("显示", "翻译行与逐词卡拉OK效果的开关（与托盘菜单同步）。"));
    col = col.child(toggle_row(
        "显示翻译",
        "当前行下方显示翻译或下一行预览",
        translation,
        move |_, _, _| {
            let now = !crate::ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
            crate::ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.show_translation = now);
        },
    ));
    col = col.child(toggle_row(
        "逐字扫描",
        "关闭后按整行变色（网易云 YRC 逐词源仍可用）",
        word_scan,
        move |_, _, _| {
            let now = !crate::ui::WORD_SCAN_ON.load(Ordering::SeqCst);
            crate::ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.word_scan = now);
        },
    ));

    let _ = cx;
    col.into_any_element()
}

/// 常规页：开机自启 + 控制面板触发 + 显示器避让
pub(crate) fn general_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let startup = crate::startup::is_enabled();
    let (enable, method, cover, lyrics, floating, bg, avoidance) = crate::config::peek(|c| {
        (
            c.enable_control_panel,
            c.control_panel_trigger_method.clone(),
            c.control_panel_trigger_cover,
            c.control_panel_trigger_lyrics,
            c.enable_floating_control_panel,
            c.show_floating_background,
            c.taskbar_avoidance_enabled,
        )
    });
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(toggle_row(
        "开机自启",
        "登录 Windows 后自动运行 TaskbarLyrics",
        startup,
        move |_, _, _| {
            let now = !crate::startup::is_enabled();
            let _ = crate::startup::set_enabled(now);
        },
    ));

    col = col.child(card_title(
        "控制面板触发",
        "任务栏嵌入模式下，点击或悬停歌词/封面可打开控制面板；至少保留一个触发区域。",
    ));
    col = col.child(toggle_row(
        "启用控制面板",
        "关闭后任务栏嵌入模式不再响应触发",
        enable,
        |_, _, _| {
            crate::config::with(false, |c| {
                c.enable_control_panel = !c.enable_control_panel;
                c.normalize_control_panel_triggers();
            });
        },
    ));
    col = col.child(option_row(
        "触发方式",
        "与原版 ControlPanelTriggerMethod 对齐",
        &[("单击", "Click"), ("悬停", "Hover")],
        &method,
        std::sync::Arc::new(|v| {
            crate::config::with(false, |c| {
                c.control_panel_trigger_method = v;
                c.normalize_control_panel_triggers();
            });
        }),
        cx,
    ));
    col = col.child(toggle_row(
        "封面触发",
        "点击/悬停封面时打开控制面板",
        cover,
        |_, _, _| {
            crate::config::with(false, |c| {
                c.control_panel_trigger_cover = !c.control_panel_trigger_cover;
                c.normalize_control_panel_triggers();
            });
        },
    ));
    col = col.child(toggle_row(
        "歌词触发",
        "点击/悬停歌词文字时打开控制面板",
        lyrics,
        |_, _, _| {
            crate::config::with(false, |c| {
                c.control_panel_trigger_lyrics = !c.control_panel_trigger_lyrics;
                c.normalize_control_panel_triggers();
            });
        },
    ));
    col = col.child(toggle_row(
        "浮窗控制面板",
        "悬浮窗口模式下点击封面打开控制面板",
        floating,
        |_, _, _| {
            crate::config::with(false, |c| c.enable_floating_control_panel = !c.enable_floating_control_panel);
        },
    ));
    col = col.child(toggle_row(
        "浮窗背景",
        "悬浮窗口显示半透明背景面板",
        bg,
        |_, _, _| {
            crate::config::with(false, |c| c.show_floating_background = !c.show_floating_background);
        },
    ));
    col = col.child(toggle_row(
        "任务栏避让",
        "自动避开任务栏图标区域",
        avoidance,
        |_, _, _| {
            crate::config::with(false, |c| c.taskbar_avoidance_enabled = !c.taskbar_avoidance_enabled);
        },
    ));
    let _ = cx;
    col.into_any_element()
}

/// 快捷键页：9 个可编辑绑定 + 冲突/占用状态，写回后立即热重注册。
pub(crate) fn hotkeys_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    use crate::hotkeys::{self, MediaHotkeyAction};

    let bindings = hotkeys::active_bindings();
    let pairs: Vec<(MediaHotkeyAction, crate::hotkeys::HotkeyBinding)> =
        bindings.iter().map(|(a, b, _)| (*a, *b)).collect();
    let conflicts = hotkeys::conflicting_actions(&pairs);
    let statuses = hotkeys::status_snapshot();
    let app: &gpui::App = cx;
    let defaults: Vec<String> = MediaHotkeyAction::ALL
        .into_iter()
        .map(|a| hotkeys::binding_label(hotkeys::default_binding(a)))
        .collect();

    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "全局快捷键",
        "9 个系统级热键；直接编辑绑定，输入合法组合即写回并重新注册；冲突与被占用状态实时显示。",
    ));

    for (index, (action, _, label)) in bindings.iter().enumerate() {
        let typed = this.hotkey_inputs[index].read(app).value().to_string();
        let parsed = hotkeys::parse_binding(&typed);
        let pending_conflict = parsed.is_some()
            && pairs
                .iter()
                .enumerate()
                .any(|(i, (_, binding))| i != index && parsed == Some(*binding));
        let status_text = if parsed.is_none() {
            "格式无效".to_string()
        } else if conflicts.contains(action) || pending_conflict {
            "与其它动作冲突".to_string()
        } else {
            statuses[index].1.label().to_string()
        };
        let status_color = if parsed.is_none() || conflicts.contains(action) || pending_conflict {
            rgb(0xDC2626)
        } else {
            rgb(colors().text_sub)
        };
        let default_label = defaults[index].clone();
        let input = this.hotkey_inputs[index].clone();

        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(gpui::div().text_size(px(12.0)).child(action.display_name().to_string()))
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .text_color(rgb(colors().text_sub))
                                .child(crate::i18n::text(format!("已保存：{label}"))),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .w(px(190.0))
                        .child(Input::new(&input))
                        .child(
                            gpui::div()
                                .text_size(px(11.0))
                                .text_color(status_color)
                                .child(status_text),
                        )
                        .child(
                            gpui::div()
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(rgba(colors().card_border << 8 | 0xFF))
                                .text_size(px(11.0))
                                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                                .id(gpui_kit::SharedString::new(format!("hotkey-reset-{}", action.id()))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener({
                                    let input = input.clone();
                                    let action_id = action.id();
                                    let default_label = default_label.clone();
                                    move |_, _, window, cx| {
                                        input.update(cx, |state, cx| {
                                            state.set_value(default_label.clone(), window, cx)
                                        });
                                        crate::config::with(false, |c| {
                                            crate::config::set_hotkey_binding(
                                                &mut c.hotkey_bindings,
                                                action_id,
                                                &default_label,
                                            );
                                        });
                                        let _ = crate::hotkeys::install();
                                        cx.notify();
                                    }
                                }))
                                .child(crate::i18n::text("重置")),
                        ),
                ),
        );
    }
    col.into_any_element()
}

/// 单曲偏移页：全局偏移 + track-offsets.json 的按曲记忆（搜索/过滤/排序/分页）。
pub(crate) fn offset_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let offset = crate::ui::TRACK_OFFSET_MS.load(Ordering::SeqCst);
    let app: &gpui::App = cx;
    let search = this.offset_search.read(app).value().to_string();
    let entries = crate::config::load_track_offsets();
    let page = crate::config::paginate_track_offsets(
        &entries,
        crate::config::TrackOffsetQuery {
            search: &search,
            source: &this.offset_source,
            sort: this.offset_sort,
            page: this.offset_page,
            page_size: 8,
        },
    );
    this.offset_page = page.page;
    let page_no = page.page;
    let page_count = page.page_count;

    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "全局歌词偏移",
        "正数延后、负数提前（毫秒）；无按曲记忆时生效。",
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex_none()
                    .w(px(80.0))
                    .text_size(px(14.0))
                    .child(format!("{offset} ms")),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(offset_button("-500", -500, cx))
                    .child(offset_button("-100", -100, cx))
                    .child(offset_button("重置", 0, cx))
                    .child(offset_button("+100", 100, cx))
                    .child(offset_button("+500", 500, cx)),
            ),
    );

    col = col.child(card_title(
        "按曲偏移",
        "每条独立保存，播放同一首歌时优先于全局偏移；10ms 步进、范围 ±5000ms。",
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                gpui::div()
                    .w(px(220.0))
                    .child(Input::new(&this.offset_search)),
            )
            .child(pick_button("全部来源", "All", &this.offset_source, cx))
            .child(pick_button("网易云", "Netease", &this.offset_source, cx))
            .child(pick_button("本地", "Local", &this.offset_source, cx)),
    );
    let sort = this.offset_sort;
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(gpui::div().text_size(px(11.0)).text_color(rgb(colors().text_sub)).child(crate::i18n::text("排序")))
            .child(sort_button("最近修改", TrackOffsetSort::Updated, sort, cx))
            .child(sort_button("标题", TrackOffsetSort::Title, sort, cx))
            .child(sort_button("偏移", TrackOffsetSort::Offset, sort, cx))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text(format!(
                        "共 {} 条（全部 {} 条）",
                        page.total_count, page.unfiltered_count
                    ))),
            ),
    );

    if page.entries.is_empty() {
        col = col.child(
            gpui::div()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .text_size(px(11.5))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text(if page.unfiltered_count == 0 {
                    "还没有按曲偏移。播放歌曲后在托盘调整，或先从全局偏移开始。"
                } else {
                    "没有匹配的记录，换个关键词或来源试试。"
                })),
        );
    }
    for entry in &page.entries {
        let title = entry.title.clone();
        let artist = entry.artist.clone();
        let (source_app, lyric_source) = (entry.source_app.clone(), entry.lyric_source.clone());
        let duration = entry.duration_seconds;
        let key = entry.key.clone();
        let value = entry.offset_ms;
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(gpui::div().text_size(px(12.0)).child(format!(
                            "{} - {}",
                            entry.title, entry.artist
                        )))
                        .child(
                            gpui::div()
                                .text_size(px(10.5))
                                .text_color(rgb(colors().text_sub))
                                .child(format!(
                                    "{} · {} · {:.0}s",
                                    source_label(&lyric_source),
                                    source_label(&source_app),
                                    duration
                                )),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(gpui::div().w(px(72.0)).text_size(px(12.0)).child(format!("{value} ms")))
                        .child({
                            let (t, a, s, l) = (title.clone(), artist.clone(), source_app.clone(), lyric_source.clone());
                            action_button_notify("−100", cx, move || {
                                crate::config::set_track_offset(
                                    &t, &a, &s, &l, duration, value - 100,
                                );
                            })
                        })
                        .child({
                            let (t, a, s, l) = (title.clone(), artist.clone(), source_app.clone(), lyric_source.clone());
                            action_button_notify("+100", cx, move || {
                                crate::config::set_track_offset(
                                    &t, &a, &s, &l, duration, value + 100,
                                );
                            })
                        })
                        .child({
                            let k = key.clone();
                            action_button_notify("删除", cx, move || {
                                crate::config::delete_track_offset(&k);
                            })
                        }),
                ),
        );
    }
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text(format!("第 {page_no} / {page_count} 页"))),
            )
            .child(
                gpui::div()
                    .px_2()
                    .py_1()
                    .rounded(px(6.0))
                    .bg(rgb(0x2B7BD3))
                    .text_size(px(11.0))
                    .text_color(rgb(0xFFFFFF))
                    .hover(|s| s.bg(rgb(0x3D8BE3)))
                    .id(gpui_kit::SharedString::new("settings-command-1470")).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |this, _, _, cx| {
                        this.offset_page = this.offset_page.saturating_sub(1).max(1);
                        cx.notify();
                    }))
                    .child(crate::i18n::text("上一页")),
            )
            .child(
                gpui::div()
                    .px_2()
                    .py_1()
                    .rounded(px(6.0))
                    .bg(rgb(0x2B7BD3))
                    .text_size(px(11.0))
                    .text_color(rgb(0xFFFFFF))
                    .hover(|s| s.bg(rgb(0x3D8BE3)))
                    .id(gpui_kit::SharedString::new("settings-command-1485")).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |this, _, _, cx| {
                        this.offset_page = (this.offset_page + 1).min(page_count);
                        cx.notify();
                    }))
                    .child(crate::i18n::text("下一页")),
            ),
    );
    col.into_any_element()
}

pub(crate) fn pick_button(
    label: &'static str,
    value: &'static str,
    current: &str,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    let active = current == value;
    gpui::div()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(if active {
            rgba(colors().text_main << 8 | 0xFF)
        } else {
            rgba(colors().card_border << 8 | 0xFF)
        })
        .text_size(px(11.0))
        .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
        .id(gpui_kit::SharedString::new(format!("settings-command-1514-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |this, _, _, cx| {
            this.offset_source = value.to_string();
            this.offset_page = 1;
            cx.notify();
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

pub(crate) fn sort_button(
    label: &'static str,
    value: TrackOffsetSort,
    current: TrackOffsetSort,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    let active = value == current;
    gpui::div()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(if active {
            rgba(colors().text_main << 8 | 0xFF)
        } else {
            rgba(colors().card_border << 8 | 0xFF)
        })
        .text_size(px(11.0))
        .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
        .id(gpui_kit::SharedString::new(format!("settings-command-1542-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |this, _, _, cx| {
            this.offset_sort = value;
            this.offset_page = 1;
            cx.notify();
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

pub(crate) fn offset_button(label: &'static str, delta: i64, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .w(px(56.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
        .id(gpui_kit::SharedString::new(format!("settings-command-1564-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |_, _, _, cx| {
            let now = if delta == 0 {
                0
            } else {
                (crate::ui::TRACK_OFFSET_MS.load(Ordering::SeqCst) + delta).clamp(-5000, 5000)
            };
            crate::ui::TRACK_OFFSET_MS.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.offset_ms = now);
            cx.notify();
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

/// 关于页
pub(crate) fn about_page() -> gpui::AnyElement {
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x2B2B2B))
                    .text_color(rgb(0xFFFFFF))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .child("TL"),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        gpui::div()
                            .text_size(px(14.0))
                            .child(crate::i18n::text("TaskbarLyrics v0.1.0（GPUI 原生重写版）")),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text("任务栏歌词 · 单进程 GPU 渲染 · 内存占用约为原版 1/10")),
                    ),
            ),
    );
    col = col.child(card_title("致谢", "思路与歌词来源参考 ANYNC/TaskbarLyrics；网易云进度依赖 apoint123/InfLink-rs；界面基于 longbridge/gpui-kit。"));
    col.into_any_element()
}

pub(crate) fn card_title(title: &'static str, desc: &str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text(title)))
        .child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text(desc)),
        )
        .into_any_element()
}

/// “显示与外观”页（功能版）
pub(crate) fn appearance_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let width_val = OVERLAY_WIDTH.load(Ordering::SeqCst);
    let scale_val = SCALE_PERCENT.load(Ordering::SeqCst);
    let floating = FLOATING_MODE.load(Ordering::SeqCst);

    let mut col = gpui::div().flex().flex_col().gap_3().mt_4();

    // 卡片：设置即时生效
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        gpui::div()
                            .text_size(px(12.5))
                            .child(crate::i18n::text("设置即时生效")),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text("请直接查看歌词窗口，真实效果会随参数同步更新。")),
                    ),
            )
            .child(
                gpui::div()
                    .text_size(px(11.5))
                    .text_color(rgb(colors().text_main))
                    .child(crate::i18n::text("显示歌词窗口")),
            ),
    );

    // 卡片：显示方式（两张模式卡）
    let mode_card = |title: &'static str, desc: &'static str, selected: bool| {
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .flex_1()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                rgba(colors().text_main << 8 | 0xFF)
            } else {
                rgba(colors().card_border << 8 | 0xFF)
            })
            .when(selected, |card| card.bg(rgba(colors().selected_bg)))
            .child(
                gpui::div()
                    .w(px(44.0))
                    .h(px(30.0))
                    .rounded(px(4.0))
                    .bg(rgba(colors().selected_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text(if title == "任务栏嵌入" { "任务栏" } else { "浮窗" })),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .child(
                        gpui::div()
                            .text_size(px(12.5))
                            .child(crate::i18n::text(title)),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text(desc)),
                    ),
            )
            .child(
                gpui::div()
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(colors().text_main << 8 | 0xFF))
                    .when(selected, |dot| {
                        dot.flex().items_center().justify_center().child(
                            gpui::div().w(px(8.0)).h(px(8.0)).rounded_full().bg(rgb(colors().text_main)),
                        )
                    }),
            )
    };

    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text("显示方式")))
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("选择歌词显示的位置，调整当前模式的尺寸、交互与外观。")),
                            ),
                    )
                    .child(
                        gpui::div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text("模式设置分别保留")),
                    ),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .child(
                        mode_card("任务栏嵌入", "融入任务栏，随时看见歌词。", !floating)
                            .id("mode-taskbar")
                            .cursor_pointer()
                            .tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(|_, _, _, cx| {
                                FLOATING_MODE.store(false, Ordering::SeqCst);
                                crate::config::with(true, |c| {
                                    c.floating_mode = false;
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        mode_card("悬浮窗口", "独立显示，自由摆放与调整。", floating)
                            .id("mode-floating")
                            .cursor_pointer()
                            .tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(|_, _, _, cx| {
                                FLOATING_MODE.store(true, Ordering::SeqCst);
                                crate::config::with(true, |c| c.floating_mode = true);
                                cx.notify();
                            })),
                    ),
            ),
    );

    // 卡片：尺寸（窗口长度 + 整体缩放 + 有效值预览 + 重置）
    let (font_base, cover_base, gap_base, radius_base, floating_width) = crate::config::peek(|c| {
        (
            c.font_size, c.cover_size, c.cover_gap, c.cover_radius, c.floating_width,
        )
    });
    let scale_f = scale_val as f32 / 100.0;
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text("尺寸")))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("窗口长度")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("横向任务栏调宽度。")),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0().child(gpui_kit::component::slider::Slider::new(&this.width_slider)))
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(52.0))
                            .text_size(px(12.0))
                            .text_color(rgb(colors().text_main))
                            .child(format!("{width_val} px")),
                    ),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("整体缩放")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text(format!(
                                        "字号 {:.1} px · 封面 {:.0} px · 间距 {:.0} px",
                                        font_base * scale_f,
                                        cover_base * scale_f,
                                        gap_base * scale_f
                                    ))),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0().child(gpui_kit::component::slider::Slider::new(&this.scale_slider)))
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(52.0))
                            .text_size(px(12.0))
                            .child(format!("{scale_val} %")),
                    )
                    .child(action_button("重置100", |_, _, _| {
                        crate::ui::SCALE_PERCENT.store(100, Ordering::SeqCst);
                        crate::config::with(true, |c| c.scale_percent = 100);
                    })),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_none()
                            .w(px(120.0))
                            .flex()
                            .flex_col()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("浮窗宽度")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("悬浮窗口模式的宽度。")),
                            ),
                    )
                    .child(gpui::div().flex_1().min_w_0())
                    .child(
                        gpui::div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(action_button("−", move |_, _, _| {
                                let v = (crate::config::peek(|c| c.floating_width) - 20).max(200);
                                crate::config::with(true, |c| c.floating_width = v);
                            }))
                            .child(
                                gpui::div()
                                    .w(px(52.0))
                                    .text_size(px(12.0))
                                    .text_color(rgb(colors().text_main))
                                    .child(format!("{floating_width} px")),
                            )
                            .child(action_button("+", move |_, _, _| {
                                let v = (crate::config::peek(|c| c.floating_width) + 20).min(2000);
                                crate::config::with(true, |c| c.floating_width = v);
                            })),
                    ),
            ),
    );

    // 卡片：高级尺寸调整（基础值，缩放前生效；对齐原版 AdvancedSizeAdjustment）
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text("高级尺寸调整")))
                            .child(
                                gpui::div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("在整体缩放之前编辑基础值。")),
                            ),
                    )
                    .child(action_button("重置基础尺寸", |_, _, _| {
                        crate::config::with(true, |c| {
                            c.font_size = 14.0;
                            c.cover_size = 34.0;
                            c.cover_gap = 8.0;
                            c.cover_radius = 6.0;
                        });
                    })),
            )
            .child(stepper_row(
                "基础字号",
                "小数渲染值保留，范围 6 - 96 px",
                format!("{font_base:.1} px"),
                |c| c.font_size = (c.font_size - 0.5).max(6.0),
                |c| c.font_size = (c.font_size + 0.5).min(96.0),
            ))
            .child(stepper_row(
                "基础封面大小",
                "布局对齐到整像素，范围 12 - 200 px",
                format!("{cover_base:.0} px"),
                |c| c.cover_size = (c.cover_size - 1.0).max(12.0),
                |c| c.cover_size = (c.cover_size + 1.0).min(200.0),
            ))
            .child(stepper_row(
                "基础封面间距",
                "缩放前封面与歌词的距离",
                format!("{gap_base:.0} px"),
                |c| c.cover_gap = (c.cover_gap - 1.0).max(0.0),
                |c| c.cover_gap = (c.cover_gap + 1.0).min(240.0),
            ))
            .child(stepper_row(
                "基础封面圆角",
                "不超过基础封面大小的一半",
                format!("{radius_base:.0} px"),
                |c| c.cover_radius = (c.cover_radius - 1.0).max(0.0),
                |c| c.cover_radius = (c.cover_radius + 1.0).min(100.0),
            )),
    );

    // 卡片：歌词布局（单行/双行 + 显示封面）
    let (single_line, show_cover) = crate::config::peek(|c| (c.single_line, c.show_cover));
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(card_title(
                "歌词布局",
                "两种显示模式共用行数、对齐与封面布局。",
            ))
            .child(toggle_row(
                "单行歌词",
                "只显示当前歌词行（关闭 = 双行：当前行 + 翻译或下一行）",
                single_line,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.single_line);
                    crate::config::with(true, |c| c.single_line = now);
                },
            ))
            .child(toggle_row(
                "显示封面",
                "关闭后歌词占满整行",
                show_cover,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_cover);
                    crate::config::with(true, |c| c.show_cover = now);
                },
            )),
    );

    // 卡片：歌词背景与边框（任务栏嵌入模式外观）
    let (show_background, bg_opacity, show_border) = crate::config::peek(|c| {
        (c.show_background, c.background_opacity, c.show_border)
    });
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(card_title(
                "歌词背景与边框",
                "为歌词窗口添加底色面板与描边（默认关）。",
            ))
            .child(toggle_row(
                "显示背景",
                "歌词区域加半透明底色面板",
                show_background,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_background);
                    crate::config::with(true, |c| c.show_background = now);
                },
            ))
            .child(stepper_row(
                "背景不透明度",
                &format!("当前 {:.0}%", bg_opacity * 100.0),
                format!("{:.0} %", bg_opacity * 100.0),
                |c| c.background_opacity = (c.background_opacity - 0.05).max(0.1),
                |c| c.background_opacity = (c.background_opacity + 0.05).min(1.0),
            ))
            .child(toggle_row(
                "显示边框",
                "歌词区域加 1px 描边",
                show_border,
                |_, _, _| {
                    let now = !crate::config::peek(|c| c.show_border);
                    crate::config::with(true, |c| c.show_border = now);
                },
            )),
    );

    // 卡片：位置
    col = col.child(
        gpui::div()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(gpui::div().text_size(px(12.5)).child(crate::i18n::text("位置")))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text("任务栏模式固定在任务栏左侧；浮窗模式按住歌词区拖动摆放，位置自动记住。")),
            ),
    );

    col.into_any_element()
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
        .gap_2()
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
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
                .child(action_button("−", move |_, _, _| {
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
                .child(action_button("+", move |_, _, _| {
                    crate::config::with(true, |c| on_plus(c));
                })),
        )
        .into_any_element()
}

/// 预设选择行：一组互斥按钮，点击即写回 config 并推进 revision。
pub(crate) fn option_row(
    label: &'static str,
    desc: &'static str,
    options: &'static [(&'static str, &'static str)],
    current: &str,
    on_select: std::sync::Arc<dyn Fn(String) + Send + Sync>,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    let mut row = gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        );
    let mut buttons = gpui::div().flex().flex_row().gap_1();
    for (display, value) in options {
        let selected = current == *value;
        let value = value.to_string();
        let on_select = on_select.clone();
        buttons = buttons.child(
            gpui::div()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .border_1()
                .border_color(if selected {
                    rgba(colors().text_main << 8 | 0xFF)
                } else {
                    rgba(colors().card_border << 8 | 0xFF)
                })
                .bg(if selected { rgb(colors().card_bg) } else { rgb(colors().bg) })
                .text_size(px(11.0))
                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                .id(gpui_kit::SharedString::new(format!("settings-command-2220-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |_, _, _, cx| {
                    on_select(value.clone());
                    cx.notify();
                }))
                .child((*display).to_string()),
        );
    }
    row = row.child(buttons);
    row.into_any_element()
}

/// 小按钮 + 点击后通知窗口刷新（新设置控件统一走这里，保证 revision 后画面同步）。
pub(crate) fn action_button_notify(
    label: &'static str,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(rgb(0x2B7BD3))
        .hover(|s| s.bg(rgb(0x3D8BE3)))
        .text_size(px(11.0))
        .text_color(rgb(0xFFFFFF))
        .id(gpui_kit::SharedString::new(format!("settings-command-2246-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |_, _, _, cx| {
            on_click();
            cx.notify();
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

/// 小按钮（匹配页/来源页动作）
pub(crate) fn action_button(
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    gpui::div()
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(rgb(0x2B7BD3))
        .hover(|s| s.bg(rgb(0x3D8BE3)))
        .text_size(px(11.0))
        .text_color(rgb(0xFFFFFF))
        .id(gpui_kit::SharedString::new(format!("settings-command-2268-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( on_click)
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

/// 歌词匹配页：当前歌曲搜索候选 + "使用并记住" + 已记住清单 + 本地歌词目录
pub(crate) fn matching_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let st = crate::netease::MATCH_STATE.lock().unwrap().clone();
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    col = col.child(card_title(
        "当前歌曲",
        "自动匹配不对时，从候选中手动指定一首并记住；下次同一曲目直接生效。",
    ));
    let track_label = if st.title.is_empty() {
        "未在播放".to_string()
    } else {
        format!("{} - {}", st.title, st.artist)
    };
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().text_size(px(12.0)).child(track_label))
            .child(action_button("重新搜索", |_, _, _| {
                crate::ui::REFETCH.store(true, Ordering::SeqCst);
            })),
    );

    if !st.candidates.is_empty() {
        col = col.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(st.status.clone()),
        );
        let (t, a) = (st.title.clone(), st.artist.clone());
        for cand in &st.candidates {
            let label = format!("{} - {}　[{} 分 · {}]", cand.name, cand.artist, cand.score, cand.variant);
            let (t, a) = (t.clone(), a.clone());
            let id = cand.id;
            let cand_label = label.clone();
            col = col.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgba(colors().card_border << 8 | 0xFF))
                    .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                    .child(action_button("使用", move |_, _, _| {
                        crate::config::with(false, |c| {
                            let key = crate::config::Config::override_key(&t, &a);
                            c.lyric_overrides.retain(|o| o.key != key);
                            c.lyric_overrides.push(crate::config::LyricOverride {
                                key,
                                song_id: id,
                                label: cand_label.clone(),
                            });
                        });
                        crate::ui::REFETCH.store(true, Ordering::SeqCst);
                    })),
            );
        }
    } else {
        col = col.child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text("切换歌曲或点\"重新搜索\"获取候选列表。")),
        );
    }

    // 已记住清单
    let remembered = crate::config::peek(|c| c.lyric_overrides.clone());
    if !remembered.is_empty() {
        col = col.child(card_title("已记住的匹配", "按「标题 + 歌手」生效，优先于歌曲 ID 与搜索。"));
        for o in remembered {
            let key = o.key.clone();
            col = col.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgba(colors().card_border << 8 | 0xFF))
                    .child(gpui::div().text_size(px(12.0)).child(o.label.clone()))
                    .child(action_button("移除", move |_, _, _| {
                        crate::config::with(false, |c| {
                            c.lyric_overrides.retain(|x| x.key != key);
                        });
                        crate::ui::REFETCH.store(true, Ordering::SeqCst);
                    })),
            );
        }
    }

    // 本地歌词目录
    let dir = crate::netease::local_lyrics_dir();
    col = col.child(card_title(
        "本地歌词",
        "目录里的 .lrc 优先于在线来源（文件名含歌名即可识别，「标题 - 歌手.lrc」最精确）。",
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .text_size(px(11.5))
                    .text_color(rgb(colors().text_sub))
                    .child(dir.display().to_string()),
            )
            .child(action_button("打开文件夹", move |_, _, _| {
                let dir = crate::netease::ensure_local_dir();
                let _ = std::process::Command::new("explorer").arg(dir).spawn();
            })),
    );

    let _ = cx;
    col.into_any_element()
}

/// “高级”页：诊断工具 / 数据维护 / 歌词匹配诊断（对齐原版 advanced 页）。
pub(crate) fn advanced_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();

    // 卡片：诊断工具
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(card_title(
                "诊断工具",
                "帮助排查播放同步与频谱问题。",
            ))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("SMTC 时间线监视器")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("打开临时监视窗口；关闭即停止运行。")),
                            ),
                    )
                    .child(action_button("打开监视器", |_, _, cx| {
                        crate::monitor::toggle_window(cx);
                    })),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("频谱调参")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("滑杆实时调整频谱参数，改动自动保存。")),
                            ),
                    )
                    .child(action_button("打开调参", |_, _, cx| {
                        crate::spectrum::toggle_debug_window(cx);
                    })),
            ),
    );

    // 卡片：数据维护
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(card_title(
                "数据维护",
                "清除缓存不会删除应用设置。",
            ))
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("歌词与封面缓存")))
                            .child(
                                gpui::div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(colors().text_sub))
                                    .child(crate::i18n::text("清除后首次匹配会略慢。")),
                            ),
                    )
                    .child(action_button("清除缓存", |_, _, _| {
                        crate::netease::clear_cache();
                    })),
            ),
    );

    // 卡片：歌词匹配诊断
    let diag = crate::netease::MATCH_DIAG.lock().unwrap().clone();
    let mut diag_card = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(colors().card_border << 8 | 0xFF))
        .child(card_title(
            "歌词匹配",
            "为当前 SMTC 曲目查找歌词候选并对比匹配链路。",
        ))
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text("尚未运行——点击\"查找歌词\"查看匹配明细。")),
                )
                .child(action_button("查找歌词", |_, _, _| {
                    crate::ui::REQUEST_DIAG.store(true, std::sync::atomic::Ordering::SeqCst);
                })),
        );
    if let Some(d) = &diag {
        diag_card = diag_card
            .child(row_kv("当前曲目", &d.track))
            .child(row_kv("搜索变体", &d.queries.join(" → ")))
            .child(row_kv(
                "匹配结果",
                &if d.candidates.is_empty() {
                    "无".into()
                } else {
                    d.candidates
                        .iter()
                        .map(|c| format!("#{} {} - {}", c.id, c.name, c.artist))
                        .collect::<Vec<_>>()
                        .join("；")
                },
            ))
            .child(row_kv("匹配分", &format!("{}（{}）", d.best_score, d.variant)))
            .child(row_kv("诊断说明", &d.notes.join("；")))
            .child(row_kv("最终结果", &d.source))
            .child(row_kv("歌词类型", &d.lyric_type));
    }
    col = col.child(diag_card);

    let _ = cx;
    col.into_any_element()
}

/// 键值行（高级页诊断明细）。
pub(crate) fn row_kv(label: &str, value: &str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            gpui::div()
                .w(px(64.0))
                .flex_none()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text(label)),
        )
        .child(
            gpui::div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_main))
                .child(value.to_string()),
        )
        .into_any_element()
}

/// 播放器兼容参考：对齐原版“播放器兼容”说明页。
pub(crate) fn player_compat_page() -> gpui::AnyElement {
    let rows = [
        ("网易云音乐", "cloudmusic", "完整", "需 InfLink-rs 补全精确进度与歌曲 ID"),
        ("QQ 音乐", "qqmusic", "完整", "SMTC 提供标题/歌手/进度"),
        ("酷狗音乐", "kugou", "有限", "部分版本进度不可靠，可用标题搜索兜底"),
        ("酷我音乐", "kuwo", "有限", "取决于播放器注册的 SMTC 信息"),
        ("Spotify", "spotify", "完整", "标题/歌手可用，歌词走在线匹配"),
        ("foobar2000", "foobar", "有限", "需插件暴露 SMTC 会话"),
        ("浏览器标签页", "chrome/msedge", "有限", "标签页作为媒体会话时可用"),
        ("其他播放器", "", "视情况", "只要提供 SMTC 信息即可识别"),
    ];
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "识别能力一览",
        "歌词经 Windows 系统媒体接口（SMTC）读取；来源优先级在「播放源」页调整。",
    ));
    for (name, app_id, level, note) in rows {
        col = col.child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(gpui::div().text_size(px(12.5)).child(name.to_string()))
                        .child(
                            gpui::div()
                                .text_size(px(11.0))
                                .text_color(rgb(0x2B7BD3))
                                .child(format!("SMTC：{level}")),
                        ),
                )
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(format!("{note} · AppId 关键字：{}", if app_id.is_empty() { "—" } else { app_id }))),
                ),
        );
    }
    col.into_any_element()
}

/// 文字与颜色：字体家族/字重/前景色模式/任意 hex 预设与输入框。
pub(crate) fn typography_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let (family, weight, mode, color, palette) = crate::config::peek(|c| {
        (
            c.font_family.clone(),
            c.font_weight.clone(),
            c.foreground_color_mode.clone(),
            c.foreground_color.clone(),
            c.color_palette.clone(),
        )
    });
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "歌词文字",
        "字体与字重写入配置；覆盖层渲染需按 config.font_family / font_weight 取用。",
    ));
    col = col.child(option_row(
        "字体家族",
        "随包字体为思源黑体（Source Han Sans SC）",
        &[
            ("思源黑体", "Source Han Sans SC"),
            ("微软雅黑 UI", "Microsoft YaHei UI"),
            ("微软雅黑", "Microsoft YaHei"),
            ("Segoe UI", "Segoe UI"),
            ("Consolas", "Consolas"),
        ],
        &family,
        std::sync::Arc::new(|v| {
            crate::fonts::set_family(&v);
            crate::config::with(false, |c| c.font_family = v);
        }),
        cx,
    ));
    col = col.child(option_row(
        "字重",
        "对齐原版 FontWeight 选项",
        &[
            ("细", "Light"),
            ("常规", "Normal"),
            ("中等", "Medium"),
            ("半粗", "SemiBold"),
            ("粗体", "Bold"),
        ],
        &weight,
        std::sync::Arc::new(|v| crate::config::with(false, |c| c.font_weight = v)),
        cx,
    ));

    col = col.child(card_title(
        "前景色",
        "跟随系统 / 跟随背景 / 深色 / 浅色 / 自定义。",
    ));
    col = col.child(option_row(
        "取色模式",
        "ForegroundColorMode",
        &[
            ("跟随系统", "System"),
            ("跟随背景", "Background"),
            ("深色", "Dark"),
            ("浅色", "Light"),
            ("自定义", "Custom"),
        ],
        &mode,
        std::sync::Arc::new(|v| crate::config::with(false, |c| {
            c.foreground_color_mode = v.clone();
            if v == "Dark" {
                c.foreground_color = "#FF111827".into();
            } else if v == "Light" {
                c.foreground_color = "#FFFFFFFF".into();
            }
        })),
        cx,
    ));

    // 任意 hex 输入 + 即时预览：合法值自动写回 config.foreground_color（统一 #AARRGGBB）。
    let app: &gpui::App = cx;
    let typed_color = this.color_input.read(app).value().to_string();
    let preview = crate::config::normalize_hex_color(&typed_color);
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text("自定义颜色")))
                    .child(
                        gpui::div()
                            .text_size(px(10.5))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text("#RGB / #RRGGBB / #AARRGGBB；合法输入立即保存并预览。")),
                    ),
            )
            .child(gpui::div().w(px(190.0)).child(Input::new(&this.color_input)))
            .child(
                gpui::div()
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_none()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(rgba(colors().card_border << 8 | 0xFF))
                    .bg(preview.as_deref().map(parse_hex_rgb).unwrap_or_else(|| rgb(colors().card_border))),
            )
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(if preview.is_some() {
                        rgb(colors().text_sub)
                    } else {
                        rgb(0xDC2626)
                    })
                    .child(match &preview {
                        Some(value) => format!("预览 {value}"),
                        None => "颜色格式无效".to_string(),
                    }),
            ),
    );

    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(gpui::div().text_size(px(11.5)).child(crate::i18n::text("预设色板")))
            .child({
                let mut swatches = gpui::div().flex().flex_row().gap_1();
                for preset in &palette {
                    let value = preset.clone();
                    let selected = value.eq_ignore_ascii_case(&color);
                    swatches = swatches.child(
                        gpui::div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if selected {
                                rgba(colors().text_main << 8 | 0xFF)
                            } else {
                                rgba(colors().card_border << 8 | 0xFF)
                            })
                            .bg(parse_hex_rgb(&value))
                            .hover(|s| s.border_color(rgba(colors().text_main << 8 | 0xFF)))
                            .id(gpui_kit::SharedString::new(format!("palette-color-{value}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click( cx.listener(move |_, _, _, cx| {
                                crate::config::with(false, |c| {
                                    c.foreground_color_mode = "Custom".into();
                                    c.foreground_color = value.clone();
                                });
                                cx.notify();
                            })),
                    );
                }
                swatches
            })
            .child(
                gpui::div()
                    .text_size(px(10.5))
                    .text_color(rgb(colors().text_sub))
                    .child(color.clone()),
            ),
    );
    col.into_any_element()
}

/// 主题与色板：工具窗口主题 + 整组配色预设。
pub(crate) fn theme_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let (theme, palette_name) = crate::config::peek(|c| {
        (c.tool_window_theme.clone(), c.color_palette_name.clone())
    });
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "工具窗口主题",
        "System 跟随系统明暗，Light/Dark 强制指定。",
    ));
    col = col.child(option_row(
        "主题",
        "原版 ToolWindowTheme",
        &[("跟随系统", "System"), ("浅色", "Light"), ("深色", "Dark")],
        &theme,
        std::sync::Arc::new(|v| crate::config::with(false, |c| c.tool_window_theme = v)),
        cx,
    ));
    col = col.child(card_title("色板预设", "一键切换整组提示色；不影响自定义前景色。"));
    let palettes: &[(&str, &[&str])] = &[
        ("默认", &["#FFFFFF", "#A1A1AA", "#18181B", "#EF4444", "#F97316", "#EAB308", "#22C55E", "#06B6D4", "#3B82F6", "#A855F7"]),
        ("夜色", &["#E2E8F0", "#64748B", "#0F172A", "#F87171", "#FB923C", "#FACC15", "#4ADE80", "#22D3EE", "#60A5FA", "#C084FC"]),
        ("晴空", &["#0F172A", "#475569", "#F8FAFC", "#DC2626", "#EA580C", "#CA8A04", "#16A34A", "#0891B2", "#2563EB", "#9333EA"]),
        ("森林", &["#ECFDF5", "#6EE7B7", "#064E3B", "#FCA5A5", "#FDBA74", "#FDE047", "#34D399", "#5EEAD4", "#93C5FD", "#D8B4FE"]),
    ];
    for (name, swatch_colors) in palettes {
        let selected = *name == palette_name;
        let list: Vec<String> = swatch_colors.iter().map(|s| s.to_string()).collect();
        let name_owned = name.to_string();
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(if selected {
                    rgba(colors().text_main << 8 | 0xFF)
                } else {
                    rgba(colors().card_border << 8 | 0xFF)
                })
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .child(crate::i18n::text(format!("{} · {}", name, if selected { "当前" } else { "" }))),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child({
                            let mut swatches = gpui::div().flex().flex_row().gap_1();
                            for color in swatch_colors.iter().take(6) {
                                swatches = swatches.child(
                                    gpui::div()
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded_full()
                                        .bg(parse_hex_rgb(color)),
                                );
                            }
                            swatches
                        })
                        .child(action_button_notify("应用", cx, move || {
                            crate::config::with(false, |c| {
                                c.color_palette_name = name_owned.clone();
                                c.color_palette = list.clone();
                                c.foreground_color = list[0].clone();
                            });
                        })),
                ),
        );
    }
    col.into_any_element()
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
    rgb((0xFFu32 << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
}

/// 频谱调参页：23 个滑杆，按原版分组显示，改动即时写回 config。
pub(crate) fn spectrum_tuning_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let cfg = crate::config::peek(|c| c.clone());
    let tuned = crate::config::clamp_spectrum(&cfg);
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "频谱调参（23 项）",
        &format!(
            "当前 {} 条 / {} - {} Hz / 刷新 {:.0}ms；改动自动保存，采集线程下一帧生效。",
            tuned.bar_count, tuned.min_frequency as u32, tuned.max_frequency as u32,
            tuned.update_interval_ms
        ),
    ));
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .justify_between()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(rgba(colors().card_border << 8 | 0xFF))
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text("完整控制见「高级 → 打开调参」调试窗口；两者共用同一份参数。")),
            )
            .child(action_button_notify("恢复默认", cx, || {
                crate::config::reset_spectrum_tuning();
            })),
    );
    let mut group = "";
    for (param, slider) in &this.spectrum_sliders {
        if param.group() != group {
            group = param.group();
            col = col.child(
                gpui::div()
                    .mt_1()
                    .text_size(px(12.0))
                    .child(group.to_string()),
            );
        }
        let value = param.value(&cfg);
        let modified = (value - param.default_value()).abs() > 1e-9;
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(gpui::div().w(px(140.0)).flex_none().text_size(px(11.5)).child(param.label().to_string()))
                .child(gpui::div().flex_1().min_w_0().child(Slider::new(slider)))
                .child(
                    gpui::div()
                        .w(px(78.0))
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(if modified { rgb(0x2B7BD3) } else { rgb(colors().text_sub) })
                        .child(format!("{value:.4}")),
                ),
        );
    }
    col.into_any_element()
}

/// 显示器选择：空列表 = 全部显示器；勾选后仅列出的显示器显示歌词。
pub(crate) fn display_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let selected = crate::config::peek(|c| c.selected_display_ids.clone());
    let displays = available_displays();
    let mut col = gpui::div().flex().flex_col().gap_2().mt_4();
    col = col.child(card_title(
        "显示范围",
        "默认在所有显示器上显示；勾选后只在选择器的显示器上显示（需 UI 层按此字段过滤）。",
    ));
    col = col.child(toggle_row(
        "所有显示器",
        "清空显示器白名单，跟随系统",
        selected.is_empty(),
        |_, _, _| {
            crate::config::with(false, |c| c.selected_display_ids.clear());
        },
    ));
    if displays.is_empty() {
        col = col.child(
            gpui::div()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .text_size(px(11.5))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text("未能枚举显示器，可稍后重试或直接编辑配置中的 selected_display_ids。")),
        );
    }
    for id in displays {
        let checked = selected.iter().any(|s| s == &id);
        let value = id.clone();
        col = col.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .p_3()
                .rounded(px(8.0))
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .child(gpui::div().text_size(px(12.0)).child(id.clone()))
                .child(action_button_notify(if checked { "取消选择" } else { "选择" }, cx, move || {
                    crate::config::with(false, |c| {
                        if let Some(pos) = c.selected_display_ids.iter().position(|s| s == &value) {
                            c.selected_display_ids.remove(pos);
                        } else {
                            c.selected_display_ids.push(value.clone());
                        }
                    });
                })),
        );
    }
    let _ = cx;
    col.into_any_element()
}

pub(crate) fn available_displays() -> Vec<String> {
    crate::floating_displays::connected().into_iter().map(|display| display.id).collect()
}

impl Drop for SettingsWindow { fn drop(&mut self) { crate::spectrum::set_settings_demand(false); } }

#[cfg(test)]
mod responsive_sidebar_tests {
    use super::auto_compact_sidebar;

    #[test]
    fn threshold_has_room_to_reverse_without_flicker() {
        assert!(!auto_compact_sidebar(800.0, false));
        assert!(auto_compact_sidebar(799.0, false));
        assert!(auto_compact_sidebar(801.0, true));
        assert!(auto_compact_sidebar(815.0, true));
        assert!(!auto_compact_sidebar(816.0, true));
    }
}
