//! 自绘托盘右键菜单：按原版 `TrayMenuWindow.xaml` 的尺寸、间距与配色复刻。
//! 原版用 WPF  Popup + 低级别鼠标钩子实现；这里用两个无激活顶层 GPUI 窗口
//! （主菜单 + 频谱子菜单），命令直接走托盘命令码，行为与原生托盘菜单一致。
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit as gpui;
use gpui::prelude::FluentBuilder;
use gpui::{
    px, rgb, rgba, point, size, App, AppContext, Bounds, Context, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
};

use crate::playback_state as ui;
use crate::{config, overlay, tray};

pub const MENU_TITLE: &str = "taskbar-lyrics-rs-tray-menu-v1";
const SPECTRUM_TITLE: &str = "taskbar-lyrics-rs-spectrum-popup-v1";

const MENU_W: f32 = 210.0;
const MENU_H: f32 = 339.0;
const POPUP_W: f32 = 210.0;
const POPUP_H: f32 = 128.0;
/// 原版菜单与子菜单都用 Microsoft YaHei UI。
const MENU_FONT: &str = "Microsoft YaHei UI";

/// 原版 ApplyTheme()：浅色取 Slate 调色板，深色取 #1E1E1E 系列。
struct Palette {
    surface: u32,
    hover: u32,
    pressed: u32,
    text: u32,
    muted: u32,
    separator: u32,
    track: u32,
    selected: u32,
}

/// gpui `rgba` 接受 0xRRGGBBAA；本项目其它窗口也用这种写法。
const fn solid(color: u32) -> u32 {
    color << 8 | 0xFF
}

fn palette(light: bool) -> Palette {
    if light {
        Palette {
            surface: 0xF8FAFC,
            hover: 0xE5EAF2,
            pressed: 0xDAE2ED,
            text: 0x0F172A,
            muted: 0x64748B,
            separator: 0xDAE2ED,
            track: 0xE5E7EB,
            selected: 0xFFFFFF,
        }
    } else {
        Palette {
            surface: 0x1E1E1E,
            hover: 0x303030,
            pressed: 0x3A3A3A,
            text: 0xFFFFFF,
            muted: 0xB4B4B4,
            separator: 0x4A4A4A,
            track: 0x141414,
            selected: 0x424242,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Taskbar,
    Floating,
    Smtc,
    SpectrumDebug,
    ToggleLyrics,
    ToggleTranslation,
    ToggleWordScan,
    Spectrum,
    Offset,
    Settings,
    Exit,
}

struct TrayContextMenu {
    light: bool,
    scale: f32,
    alive: bool,
    rect: (i32, i32, i32, i32),
}

struct SpectrumPopup {
    light: bool,
}

thread_local! {
    static MENU_HANDLE: RefCell<Option<WindowHandle<TrayContextMenu>>> = const { RefCell::new(None) };
    static POPUP_HANDLE: RefCell<Option<WindowHandle<SpectrumPopup>>> = const { RefCell::new(None) };
}

/// 子菜单的物理矩形，供主菜单判断“点击是否落在子菜单内”。
static POPUP_RECT: std::sync::Mutex<Option<(i32, i32, i32, i32)>> = std::sync::Mutex::new(None);

/// 关闭菜单与频谱子菜单（可从菜单、子菜单的点击事件调用）。
pub(crate) fn close_windows<A: AppContext>(cx: &mut A) {
    POPUP_HANDLE.with(|cell| {
        if let Some(handle) = cell.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
    MENU_HANDLE.with(|cell| {
        if let Some(handle) = cell.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    });
}

fn popup_options(title: &str, x: i32, y: i32, w: f32, h: f32, scale: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x as f32 / scale), px(y as f32 / scale)),
            size: size(px(w), px(h)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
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
    }
}

/// 在鼠标当前位置打开菜单（浮窗歌词右键 / 诊断预览共用）。
pub(crate) fn open_at_cursor(cx: &mut App, scale: f32, light: bool) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
        open(cx, cursor.x, cursor.y, scale, light);
    }
}

/// 从托盘右键事件打开菜单。`x/y` 是物理像素，`scale` 来自当前歌词窗口 DPI。
pub(crate) fn open(cx: &mut App, x: i32, y: i32, scale: f32, light: bool) {
    close_windows(cx);
    let scale = scale.max(0.5);
    let (x, y) = overlay::clamp_to_work_area(
        x,
        y,
        (MENU_W * scale).round() as i32,
        (MENU_H * scale).round() as i32,
    );
    let rect = (x, y, (MENU_W * scale).round() as i32, (MENU_H * scale).round() as i32);
    let opts = popup_options(MENU_TITLE, x, y, MENU_W, MENU_H, scale);
    let handle = match cx.open_window(opts, move |_, cx| cx.new(|cx| TrayContextMenu::new(light, scale, rect, cx))) {
        Ok(handle) => handle,
        Err(error) => {
            crate::log_error!("context menu window: {error}");
            return;
        }
    };
    MENU_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
    overlay::apply_window_rect(MENU_TITLE, x, y, (MENU_W * scale).round() as i32, (MENU_H * scale).round() as i32);
    overlay::show_topmost(MENU_TITLE);
}

/// 菜单窗体外的按键或 Esc 关闭（原版用低级别鼠标钩子，这里用 70ms 轮询）。
fn dismiss_pressed(menu: (i32, i32, i32, i32)) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        if GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0 {
            return true;
        }
        if GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0
            && GetAsyncKeyState(VK_RBUTTON.0 as i32) >= 0
        {
            return false;
        }
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return false;
        }
        let inside = |(x, y, w, h): (i32, i32, i32, i32), pad: i32| {
            cursor.x >= x - pad && cursor.x < x + w + pad
                && cursor.y >= y - pad && cursor.y < y + h + pad
        };
        let popup = *POPUP_RECT.lock().unwrap();
        !inside(menu, 3) && !popup.is_some_and(|rect| inside(rect, 3))
    }
}

impl TrayContextMenu {
    fn new(light: bool, scale: f32, rect: (i32, i32, i32, i32), cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            // 托盘右键抬起时尚未松开，先让开这一拍再开始轮询。
            cx.background_executor().timer(Duration::from_millis(180)).await;
            loop {
                cx.background_executor().timer(Duration::from_millis(70)).await;
                let should_close = this.update(cx, |menu, cx| {
                    if !menu.alive {
                        return false;
                    }
                    if dismiss_pressed(menu.rect) {
                        menu.close(cx);
                        return true;
                    }
                    false
                });
                if matches!(should_close, Ok(true)) {
                    // 实体 update 锁已释放，现在可以安全关闭窗口。
                    close_windows(cx);
                    break;
                }
                if !matches!(should_close, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        Self { light, scale, alive: true, rect }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        // 不在这里关自己：调用方可能正持有本实体的 update 锁。
        self.alive = false;
        Self::close_popup(cx);
    }

    fn close_popup<A: AppContext>(cx: &mut A) {
        *POPUP_RECT.lock().unwrap() = None;
        POPUP_HANDLE.with(|cell| {
            if let Some(handle) = cell.borrow_mut().take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        });
    }

    /// 子菜单相对主菜单右侧/左侧弹出，和原版 `SpectrumModePopup.Placement` 一致。
    fn open_spectrum(&mut self, cx: &mut Context<Self>) {
        Self::close_popup(cx);
        let (mx, my, mw, _) = overlay::window_rect(MENU_TITLE).unwrap_or((0, 0, 0, 0));
        let pw = (POPUP_W * self.scale).round() as i32;
        let ph = (POPUP_H * self.scale).round() as i32;
        let work = overlay::work_area_at(mx, my);
        let right_space = work.right - (mx + mw);
        let left_space = mx - work.left;
        let open_right = right_space >= pw || right_space >= left_space;
        let x = if open_right { mx + mw + 1 } else { mx - pw - 1 };
        // 主菜单：48px 模式条 + 1px 分隔 + 6 行 × 32px = 241px。
        let y = my + ((48.0 + 1.0 + 32.0 * 6.0) * self.scale).round() as i32;
        let (x, y) = overlay::clamp_to_work_area(x, y, pw, ph);
        *POPUP_RECT.lock().unwrap() = Some((x, y, pw, ph));
        let opts = popup_options(SPECTRUM_TITLE, x, y, POPUP_W, POPUP_H, self.scale);
        let light = self.light;
        let Ok(handle) = cx.open_window(opts, |_, cx| {
            cx.new(|cx| SpectrumPopup::new(light, cx))
        }) else {
            return;
        };
        POPUP_HANDLE.with(|cell| *cell.borrow_mut() = Some(handle));
        overlay::apply_window_rect(SPECTRUM_TITLE, x, y, pw, ph);
        overlay::show_topmost(SPECTRUM_TITLE);
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Taskbar => {
                ui::FLOATING_MODE.store(false, Ordering::SeqCst);
                tray::post_command(tray::CMD_TASKBAR_MODE);
            }
            Action::Floating => {
                ui::FLOATING_MODE.store(true, Ordering::SeqCst);
                tray::post_command(tray::CMD_FLOATING_MODE);
            }
            Action::Smtc => tray::post_command(tray::CMD_OPEN_MONITOR),
            Action::SpectrumDebug => tray::post_command(tray::CMD_OPEN_SPECTRUM_DEBUG),
            Action::ToggleLyrics => {
                let now = !ui::LYRICS_VISIBLE.load(Ordering::SeqCst);
                ui::LYRICS_VISIBLE.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_VISIBLE);
            }
            Action::ToggleTranslation => {
                let now = !ui::SHOW_TRANSLATION.load(Ordering::SeqCst);
                ui::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_TRANSLATION);
            }
            Action::ToggleWordScan => {
                let now = !ui::WORD_SCAN_ON.load(Ordering::SeqCst);
                ui::WORD_SCAN_ON.store(now, Ordering::SeqCst);
                tray::post_command(tray::CMD_TOGGLE_WORD_SCAN);
            }
            Action::Spectrum => {
                self.open_spectrum(cx);
                return;
            }
            Action::Offset => tray::post_command(tray::CMD_OPEN_OFFSET_SETTINGS),
            Action::Settings => tray::post_command(tray::CMD_OPEN_SETTINGS),
            Action::Exit => tray::post_command(tray::CMD_EXIT),
        }
        Self::close_popup(cx);
        MENU_HANDLE.with(|cell| { *cell.borrow_mut() = None; });
        window.remove_window();
    }

    fn row(
        &self,
        label: String,
        hotkey: Option<String>,
        tail: Option<String>,
        action: Action,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = palette(self.light);
        let spectrum_row = action == Action::Spectrum;
        // 右侧的快捷键/箭头：原版用 Grid 的第二列，这里用右对齐绝对定位避免
        // 文字节点在 flex 行里被主标签挤到视口外。
        let (tail_text, tail_size, tail_color) = if let Some(text) = hotkey {
            (text, 9.5, p.muted)
        } else if let Some(text) = tail {
            (text, 12.5, p.text)
        } else {
            (String::new(), 9.5, p.muted)
        };
        let mut row = gpui::div()
            .id(gpui::SharedString::from(format!("tray-menu-{label}")))
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .px(px(16.0))
            .text_size(px(12.5))
            .text_color(rgb(p.text))
            .hover(move |s| s.bg(rgba(solid(p.hover))))
            .active(move |s| s.bg(rgba(solid(p.pressed))))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.act(action, window, cx)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && spectrum_row {
                    this.open_spectrum(cx);
                }
            }))
            .child(gpui::div().w(px(108.0)).min_w_0().child(label));
        if !tail_text.is_empty() {
            row = row.child(
                gpui::div()
                    .w(px(70.0))
                    .text_right()
                    .text_size(px(tail_size))
                    .text_color(rgb(tail_color))
                    .child(tail_text),
            );
        }
        row.into_any_element()
    }

    fn separator(&self) -> gpui::AnyElement {
        let p = palette(self.light);
        gpui::div().h(px(1.0)).w_full().bg(rgba(solid(p.separator))).into_any_element()
    }
}

impl Render for TrayContextMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.light);
        let floating = ui::FLOATING_MODE.load(Ordering::SeqCst);
        let hotkey = |id: i32| config::peek(|c| config::hotkey_binding_label(&c.hotkey_bindings, id));
        // 选中段是白色（深色主题 #424242）圆角片，未选中段透明，露出轨道底色。
        let segment_bg = |active: bool| if active { solid(p.selected) } else { 0x00000000 };
        let (taskbar_bg, floating_bg) = (segment_bg(!floating), segment_bg(floating));

        gpui::div()
            .id("tray-menu-root")
            .relative()
            .size_full()
            .font_family(MENU_FONT)
            .child(
                gpui::div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(rgba(solid(p.surface)))
                    .border_1()
                    .border_color(rgba(solid(if self.light { 0xD8E2ED } else { 0x1E1E1E })))
                    .child(
                        gpui::div()
                            .h(px(48.0))
                            .child(
                                gpui::div()
                                    .mx(px(8.0))
                                    .mt(px(8.0))
                                    .h(px(32.0))
                                    .p(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(rgba(solid(p.track)))
                                    .flex()
                                    .child(
                                        gpui::div()
                                            .id("tray-mode-taskbar")
                                            .w(px(95.0))
                                            .h(px(28.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(rgba(taskbar_bg))
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.text))
                                            .hover(move |s| s.bg(rgba(solid(p.hover))))
                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.act(Action::Taskbar, window, cx)))
                                            .child(
                                                gpui::div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb(p.text))
                                                    .child(crate::i18n::text("任务栏模式")),
                                            ),
                                    )
                                    .child(
                                        gpui::div()
                                            .id("tray-mode-floating")
                                            .w(px(95.0))
                                            .h(px(28.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(rgba(floating_bg))
                                            .text_size(px(12.0))
                                            .text_color(rgb(p.text))
                                            .hover(move |s| s.bg(rgba(solid(p.hover))))
                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.act(Action::Floating, window, cx)))
                                            .child(
                                                gpui::div()
                                                    .text_size(px(12.0))
                                                    .text_color(rgb(p.text))
                                                    .child(crate::i18n::text("浮窗模式")),
                                            ),
                                    ),
                            ),
                    )
                    .child(self.separator())
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .child(self.row(crate::i18n::text("SMTC 监视器"), None, None, Action::Smtc, cx))
                            .child(self.row(crate::i18n::text("频谱调试"), None, None, Action::SpectrumDebug, cx))
                            .child(self.separator())
                            .child(self.row(crate::i18n::text("显示/隐藏歌词"), Some(hotkey(4)), None, Action::ToggleLyrics, cx))
                            .child(self.row(crate::i18n::text("开启/关闭翻译"), Some(hotkey(5)), None, Action::ToggleTranslation, cx))
                            .child(self.row(crate::i18n::text("开启/关闭逐字扫描"), Some(hotkey(6)), None, Action::ToggleWordScan, cx))
                            .child(self.row(crate::i18n::text("显示频谱"), None, Some("›".into()), Action::Spectrum, cx))
                            .child(self.row(crate::i18n::text("调整当前歌曲偏移"), None, None, Action::Offset, cx))
                            .child(self.row(crate::i18n::text("设置"), None, None, Action::Settings, cx))
                            .child(self.separator())
                            .child(self.row(crate::i18n::text("退出"), None, None, Action::Exit, cx)),
                    ),
            )
    }
}

impl SpectrumPopup {
    fn new(light: bool, _cx: &mut Context<Self>) -> Self {
        Self { light }
    }

    fn choose(&mut self, mode: u8, window: &mut Window, cx: &mut Context<Self>) {
        ui::SPECTRUM_MODE.store(mode, Ordering::SeqCst);
        tray::post_command(20 + mode);
        *POPUP_RECT.lock().unwrap() = None;
        POPUP_HANDLE.with(|cell| { *cell.borrow_mut() = None; });
        MENU_HANDLE.with(|cell| {
            if let Some(handle) = cell.borrow_mut().take() {
                let _ = handle.update(cx, |_, menu_window, _| menu_window.remove_window());
            }
        });
        window.remove_window();
    }

    fn row(&self, label: String, checked: bool, mode: u8, cx: &mut Context<Self>) -> gpui::AnyElement {
        let p = palette(self.light);
        gpui::div()
            .id(gpui::SharedString::from(format!("spectrum-mode-{mode}")))
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(16.0))
            .text_size(px(12.5))
            .text_color(rgb(p.text))
            .hover(move |s| s.bg(rgba(solid(p.hover))))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.choose(mode, window, cx)))
            .child(label)
            .when(checked, |el| el.child(gpui::div().text_size(px(12.5)).child("✓")))
            .into_any_element()
    }
}

impl Render for SpectrumPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(self.light);
        let mode = ui::SPECTRUM_MODE.load(Ordering::SeqCst);
        gpui::div()
            .id("spectrum-popup-root")
            .relative()
            .size_full()
            .font_family(MENU_FONT)
            .child(
                gpui::div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(rgba(solid(p.surface)))
                    .border_1()
                    .border_color(rgba(solid(if self.light { 0xD8E2ED } else { 0x1E1E1E })))
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .child(self.row(crate::i18n::text("关闭"), mode == 0, 0, cx))
                            .child(self.row(crate::i18n::text("仅纯音乐时"), mode == 1, 1, cx))
                            .child(self.row(crate::i18n::text("纯音乐或没有找到歌词时"), mode == 2, 2, cx))
                            .child(self.row(crate::i18n::text("始终"), mode == 3, 3, cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_geometry_matches_original_xaml() {
        // TrayMenuWindow.xaml: 210×339；子菜单 4 行 × 32px = 128px。
        assert_eq!((MENU_W, MENU_H), (210.0, 339.0));
        assert_eq!((POPUP_W, POPUP_H), (210.0, 128.0));
    }

    #[test]
    fn light_palette_matches_original_apply_theme() {
        let p = palette(true);
        assert_eq!(p.surface, 0xF8FAFC);
        assert_eq!(p.hover, 0xE5EAF2);
        assert_eq!(p.pressed, 0xDAE2ED);
        assert_eq!(p.text, 0x0F172A);
        assert_eq!(p.muted, 0x64748B);
        assert_eq!(p.separator, 0xDAE2ED);
        assert_eq!(p.track, 0xE5E7EB);
        assert_eq!(p.selected, 0xFFFFFF);
    }
}
