//! taskbar-lyrics-rs：任务栏歌词（GPUI 原生版）
//!
//! gpui-kit 0.11（gpui-pre 快照）为唯一 gpui 来源；窗口 PopUp 无边框置顶，
//! 启动后由 overlay.rs 用 Win32 物理像素贴到任务栏左侧并设为点击穿透。

mod hotkeys;
mod icons;
mod lyrics;
mod netease;
mod overlay;
mod settings;
mod smtc;
mod startup;
mod tray;
mod ui;

use gpui_kit::{
    px, size, App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions,
};

pub const OVERLAY_TITLE: &str = "taskbar-lyrics-rs-overlay-v1";
pub const PANEL_TITLE: &str = "taskbar-lyrics-rs-panel-v1";
pub const OVERLAY_WIDTH_PX: i32 = 420;
pub const PANEL_W_PX: i32 = 340;
pub const PANEL_H_PX: i32 = 116;

fn main() {
    gpui_kit::application()
        .with_assets(icons::PanelAssets::new())
        .run(|cx: &mut App| {
        // init 注册 gpui-component（设置窗口的 Slider 等组件要用）；
        // 歌词覆盖层走裸 open_window（不挂 Root），不受主题插件白底影响
        gpui_kit::init(cx);
        if let Err(e) = hotkeys::install() {
            eprintln!("hotkeys: {e}");
        }
        // TrayIcon 被 Drop 时会从托盘移除图标——刻意泄漏保活（进程退出时系统自动回收）
        match tray::init() {
            Ok(tray) => std::mem::forget(tray),
            Err(e) => eprintln!("tray init failed: {e}"),
        }

        let bounds = Bounds::centered(None, size(px(420.0), px(48.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(OVERLAY_TITLE.into()),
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

        let opened = cx.open_window(options, |_window, cx| cx.new(|_| ui::LyricOverlay::new()));
        let Ok(handle) = opened else {
            eprintln!("failed to open overlay window");
            return;
        };

        let _ = handle.update(cx, |overlay, _window, cx| overlay.start(cx));

        // 自动化测试入口（手册 14.3）
        if std::env::args().any(|a| a == "--settings") {
            settings::toggle_window(cx);
        }

        // 立即尝试贴到任务栏（失败时轮询循环会持续重试）
        let _ = overlay::apply_overlay(OVERLAY_TITLE, OVERLAY_WIDTH_PX);
    });
}
