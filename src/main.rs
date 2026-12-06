#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

//! taskbar-lyrics-rs：任务栏歌词（GPUI 原生版）
//!
//! gpui-kit 0.11（gpui-pre 快照）为唯一 gpui 来源；窗口 PopUp 无边框置顶，
//! 启动后由 overlay.rs 用 Win32 物理像素贴到任务栏左侧并设为点击穿透。

#[path = "views/adaptive_foreground.rs"]
mod adaptive_foreground;
mod config;
mod i18n;
mod performance;
mod settings_cpui;
#[path = "views/demo.rs"]
mod demo;
#[path = "desktop/desktop_pixels.rs"]
mod desktop_pixels;
mod sticky;
mod config_migration;
#[path = "views/fonts.rs"]
mod fonts;
#[path = "desktop/floating_displays.rs"]
mod floating_displays;
#[path = "desktop/floating_lock.rs"]
mod floating_lock;
#[path = "desktop/hotkeys.rs"]
mod hotkeys;
mod icons;
#[path = "media/lyrics.rs"]
mod lyrics;
#[path = "media/lyric_cache.rs"]
mod lyric_cache;
#[path = "media/lyric_resolution.rs"]
mod lyric_resolution;
#[path = "views/lyric_view.rs"]
mod lyric_view;
#[path = "media/local_lyrics.rs"]
mod local_lyrics;
mod logging;
#[path = "desktop/material.rs"]
mod material;
#[path = "desktop/monitor.rs"]
mod monitor;
#[path = "views/motion.rs"]
mod motion;
#[path = "media/netease.rs"]
mod netease;
#[path = "media/online_sources.rs"]
mod online_sources;
#[path = "desktop/overlay/mod.rs"]
mod overlay;
#[path = "desktop/panel_probe.rs"]
mod panel_probe;
#[path = "views/panel_trace.rs"]
mod panel_trace;
#[path = "views/settings.rs"]
mod settings;
#[path = "views/settings_pages/mod.rs"]
mod settings_pages;
#[path = "desktop/single_instance.rs"]
mod single_instance;
#[path = "media/smtc.rs"]
mod smtc;
#[path = "media/spectrum.rs"]
mod spectrum;
#[path = "desktop/startup.rs"]
mod startup;
#[path = "desktop/tray.rs"]
mod tray;
#[path = "views/ui/mod.rs"]
mod ui;
mod updater;
#[path = "media/playback_state.rs"]
mod playback_state;
#[path = "desktop/hotkey_bindings.rs"]
mod hotkey_bindings;
#[path = "media/player_identity.rs"]
mod player_identity;
#[path = "media/lyric_source.rs"]
mod lyric_source;
#[path = "media/text_encoding.rs"]
mod text_encoding;

use gpui_kit::{
    px, point, size, App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};

pub const OVERLAY_TITLE: &str = "taskbar-lyrics-rs-overlay-v1";
pub const PANEL_TITLE: &str = "taskbar-lyrics-rs-panel-v1";
pub const OVERLAY_WIDTH_PX: i32 = 420;
pub const PANEL_W_PX: i32 = 360;
pub const PANEL_H_PX: i32 = 124;

fn main() {
    if std::env::args().any(|arg| arg == "--cpui-settings") {
        if let Err(error) = settings_cpui::run() { eprintln!("CPUI settings failed: {error}"); }
        return;
    }
    logging::init();
    // 恢复上次中断的事务：只做本地文件检查，不联网、不阻塞正常启动。
    updater::recover_pending_on_startup();
    // 单实例只作用于常规启动；诊断/预览 CLI 仍可并行打开独立窗口，行为不变。
    if !diagnostic_invocation() && !single_instance::acquire() {
        return;
    }
    panel_trace::init();
    if std::env::args().any(|arg| arg == "--check-taskbar") {
        println!("taskbar_visible={}", overlay::taskbar_is_visible());
        println!("overlay_visible={}", overlay::overlay_is_visible());
        println!("overlay_embedded={}", overlay::overlay_is_embedded());
        return;
    }
    // 更新入口：只有显式传参才会联网/改文件，默认启动保持完全离线。
    if std::env::args().any(|arg| arg == "--update-check") {
        match updater::check_latest() {
            Ok(Some(info)) => {
                println!("version={}", info.version);
                println!("current={}", info.current_version);
                println!("tag={}", info.tag);
                println!("asset={}", info.asset_name);
                println!("url={}", info.download_url);
                println!("release={}", info.release_url);
                println!("sha256={}", info.digest.as_deref().unwrap_or("unknown"));
                println!("has_update={}", info.has_update);
                if std::env::args().any(|arg| arg == "--download") {
                    match updater::download_update(&info) {
                        Ok(path) => println!("downloaded={}", path.display()),
                        Err(error) => {
                            eprintln!("download failed: {error}");
                            std::process::exit(1);
                        }
                    }
                }
            }
            Ok(None) => println!("no update available"),
            Err(error) => {
                eprintln!("update check failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if std::env::args().any(|arg| arg == "--install-update") {
        let Some(path) = arg_value("--install-update") else {
            eprintln!("--install-update requires a zip path");
            std::process::exit(1);
        };
        match updater::install_update(std::path::Path::new(&path)) {
            Ok(()) => println!("update installed"),
            Err(error) => {
                eprintln!("install failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if !diagnostic_invocation() {
        performance::prefer_efficiency_cores();
    }
    gpui_kit::application()
        .with_assets(icons::PanelAssets::new())
        .run(|cx: &mut App| {
        // init 注册 gpui-component（设置窗口的 Slider 等组件要用）；
        // 歌词覆盖层走裸 open_window（不挂 Root），不受主题插件白底影响
        gpui_kit::init(cx);
        // 配置先行：先把原版 settings.json 迁到 config.json（只在后者不存在时），
        // 原子量的初值来自 %APPDATA%\taskbar-lyrics-rs\config.json
        config_migration::migrate();
        config::load();
        updater::restore_prepared_update();
        cx.on_app_quit(|_| async {if let Err(error) = config::flush() {crate::log_error!("save on quit: {error}");}}).detach();
        let use_bold_face = config::peek(|c| matches!(c.font_weight.as_str(), "Bold" | "SemiBold"));
        if let Err(error) = fonts::register(cx, use_bold_face) { crate::log_error!("font registration: {error}"); }
        // Standalone, isolated UI preview for visual regression checks.
        if std::env::args().any(|a| a == "--preview-settings") {
            crate::settings_pages::toggle_window(cx);
            return;
        }
        if std::env::args().any(|a| a == "--preview-floating") {
            config::with(true, |c| {
                c.floating_mode = true;
                c.floating_pos.get_or_insert((300, 300));
                c.single_line = true;
                c.hide_when_idle = false;
            });
            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(300.0), px(300.0)), size: size(px(420.0), px(44.0)) })),
                titlebar: Some(TitlebarOptions { title: Some(OVERLAY_TITLE.into()), appears_transparent: true, ..Default::default() }),
                kind: WindowKind::PopUp, focus: false, is_movable: false, is_resizable: false,
                window_background: WindowBackgroundAppearance::Transparent, ..Default::default()
            };
            let _ = cx.open_window(opts, |window, cx| cx.new(|cx| ui::LyricOverlay::floating_preview(window, cx)));
            return;
        }
        // gpui-component 控件（Input/Slider）默认浅色，跟随本项目的工具窗口主题
        settings::sync_component_theme(cx);
        // 频谱采集线程（渲染按 SPECTRUM_MODE 门控；空条值自然隐藏）
        spectrum::start();
        // 后台定时自动检查更新（启动 30 秒后首次检查，之后每 12 小时检查一次）
        updater::start_auto_check_scheduler(30, 12 * 3600);
        if std::env::args().any(|arg| arg == "--preview-panel") {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None, size(px(PANEL_W_PX as f32), px(PANEL_H_PX as f32)), cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("TaskbarLyrics 控制面板预览".into()), ..Default::default()
                }),
                kind: WindowKind::Normal,
                focus: false,
                is_resizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let _ = cx.open_window(options, |_, cx| cx.new(ui::ControlPanel::preview));
            return;
        }
        if std::env::args().any(|arg| arg == "--preview-lyrics" || arg == "--smoke-lyrics") {
            let smoke = std::env::args().any(|arg| arg == "--smoke-lyrics");
            let bounds = Bounds::centered(None, size(px(420.0), px(48.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(if std::env::args().any(|arg| arg == "--fullscreen") {
                    WindowBounds::Fullscreen(bounds)
                } else { WindowBounds::Windowed(bounds) }),
                titlebar: Some(TitlebarOptions {
                    title: Some(if smoke { OVERLAY_TITLE } else { "TaskbarLyrics 歌词动画预览" }.into()), ..Default::default()
                }),
                kind: WindowKind::Normal,
                ..Default::default()
            };
            if let Ok(handle) = cx.open_window(options, |_, cx| cx.new(|_| ui::LyricOverlay::preview())) {
                if smoke {
                    let _ = handle.update(cx, |_, window, cx| {
                        if let Some((x, y, w, h)) = overlay::window_rect(OVERLAY_TITLE) {
                            overlay::apply_window_rect(OVERLAY_TITLE, x, y, w, h);
                        }
                        window.bounds_changed(cx);
                    });
                    cx.spawn(async move |cx| {
                        for sample in 0..3 {
                            let before = performance::frame_count();
                            cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                            let frames = performance::frame_count().saturating_sub(before);
                            eprintln!("[lyrics-smoke] sample={sample} frames={frames}");
                            if frames < 5 { std::process::exit(1); }
                        }
                        cx.update(|cx| cx.quit());
                    }).detach();
                }
            }
            return;
        }
        if let Err(e) = hotkeys::install() {
            crate::log_error!("hotkeys: {e}");
        }
        match tray::init() {
            Ok(tray) => tray::retain(tray),
            Err(e) => crate::log_error!("tray init failed: {e}"),
        }

        // 隐藏创建后先完成原生任务栏定位，再显式同步 GPUI 布局尺寸。
        // 避免安装后启动时先露出默认位置/尺寸的顶层窗口。
        let initial_bounds = overlay::taskbar_rect().map(|rect| {
            Bounds {
                origin: point(px(rect.left as f32), px(rect.top as f32)),
                size: size(px(420.0), px((rect.bottom - rect.top) as f32)),
            }
        }).unwrap_or_else(|| Bounds::centered(None, size(px(420.0), px(48.0)), cx));

        let Some(handle) = ui::LyricOverlay::open_window(cx, ui::LyricOverlay::new(), initial_bounds) else {
            crate::log_error!("failed to open overlay window");
            return;
        };
        if std::env::args().any(|a| a == "--smoke-panel" || a == "--probe-panel" || a == "--stress-panel") {
            let _ = handle.update(cx, |overlay, _, cx| overlay.smoke_panel(cx));
        }

        // 自动化测试入口（手册 14.3）
        if std::env::args().any(|a| a == "--settings") {
            crate::settings_pages::toggle_window(cx);
        }

    });
}

/// 诊断/预览参数保持原有行为：这些入口不参与单实例检查。
fn diagnostic_invocation() -> bool {
    std::env::args().skip(1).any(|arg| {
        matches!(arg.as_str(),
            "--preview-floating"
            | "--preview-settings"
            | "--check-taskbar"
            | "--preview-panel"
            | "--preview-lyrics"
            | "--smoke-lyrics"
            | "--starve-overlay-vsync"
            | "--fullscreen"
            | "--smoke-panel"
            | "--probe-panel"
            | "--stress-panel"
            | "--settings"
            | "--cpui-settings"
            | "--trace-panel"
            | "--capture-panel-clicks"
            | "--starve-panel-vsync"
            | "--update-check"
            | "--install-update")
    })
}

/// 读取 `--flag value` 或 `--flag=value` 形式的参数值。
fn arg_value(flag: &str) -> Option<String> {
    let mut args = std::env::args();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_string());
        }
    }
    None
}
