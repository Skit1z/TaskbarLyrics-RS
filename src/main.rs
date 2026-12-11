#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// 数值转换类警告集中豁免：已逐处审查（故意有界转换：像素/尺寸/WinAPI 长度/钳制后转整型），无损转换已单独修复。
#![expect(clippy::cast_possible_truncation, reason = "全仓故意有界的数值收窄（钳制或量程有界），已逐处核验")]
#![expect(clippy::cast_precision_loss, reason = "界面坐标与计数值转浮点显示，精度损失在像素级以下")]
#![expect(clippy::cast_sign_loss, reason = "已 clamp 或判非负后转无符号类型，逐处核验")]

//! taskbar-lyrics-rs：任务栏歌词（GPUI 原生版）
//!
//! gpui-kit 0.11（gpui-pre 快照）为唯一 gpui 来源；窗口 PopUp 无边框置顶，
//! 启动后由 overlay.rs 用 Win32 物理像素贴到任务栏左侧并设为点击穿透。

#[path = "views/adaptive_foreground.rs"]
mod adaptive_foreground;
mod config;
mod i18n;
mod performance;
#[path = "views/demo.rs"]
mod demo;
#[path = "desktop/desktop_pixels.rs"]
mod desktop_pixels;
mod sticky;
mod config_migration;
#[path = "views/fonts.rs"]
mod fonts;
#[path = "views/context_menu.rs"]
mod context_menu;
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
    logging::init();
    crate::log_info!(
        "启动 taskbar-lyrics-rs v{}（{} 构建，PID {}，exe={}，日志目录={}）",
        env!("CARGO_PKG_VERSION"),
        if cfg!(debug_assertions) { "debug" } else { "release" },
        std::process::id(),
        std::env::current_exe().map(|path| path.display().to_string()).unwrap_or_default(),
        logging::log_dir().display(),
    );
    // 恢复上次中断的事务：只做本地文件检查，不联网、不阻塞正常启动。
    updater::recover_pending_on_startup();
    // 单实例只作用于常规启动；诊断/预览 CLI 仍可并行打开独立窗口，行为不变。
    if !diagnostic_invocation() && !single_instance::acquire() {
        return;
    }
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
        if let Err(error) = fonts::register(cx, if use_bold_face { fonts::RegisteredFace::Bold } else { fonts::RegisteredFace::Regular }) { crate::log_error!("font registration: {error}"); }
        if std::env::var_os("TL_PREVIEW_LIGHT").is_some() {
            config::with(true, |c| c.tool_window_theme = "Light".into());
        }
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
        // 打开应用时检查更新：启动 2 秒后首次检查（等窗口就绪），之后每 12 小时复查。
        // 「常规 → 启动与后台」可关闭启动检查；手动「检查更新」不受影响。
        if config::peek(|c| c.check_updates_on_start) {
            updater::start_auto_check_scheduler(2, 12 * 3600);
        }
        if std::env::args().any(|arg| arg == "--preview-tray-menu") {
            use windows::Win32::Foundation::POINT;
            use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
            // 诊断用：同时注册托盘图标，验证菜单是否贴在图标上方。
            if std::env::var_os("TL_PREVIEW_TRAY_ICON").is_some() {
                if let Ok(icon) = crate::tray::init() {
                    crate::tray::retain(icon);
                }
            }
            let mut cursor = POINT::default();
            // SAFETY: cursor is a default-initialized stack POINT that stays alive and writable across the call, and GetCursorPos writes exactly one POINT into it.
            let _ = unsafe { GetCursorPos(&mut cursor) };
            let light = std::env::var_os("TLR_MENU_LIGHT").is_some() || ui::system_uses_light_theme();
            crate::context_menu::open(cx, cursor.x, cursor.y, 1.0, if light { crate::config::SystemTheme::Light } else { crate::config::SystemTheme::Dark });
            return;
        }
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
        if std::env::args().any(|arg| arg == "--preview-lyrics") {
            let bounds = Bounds::centered(None, size(px(420.0), px(48.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(if std::env::args().any(|arg| arg == "--fullscreen") {
                    WindowBounds::Fullscreen(bounds)
                } else { WindowBounds::Windowed(bounds) }),
                titlebar: Some(TitlebarOptions {
                    title: Some("TaskbarLyrics 歌词动画预览".into()), ..Default::default()
                }),
                kind: WindowKind::Normal,
                ..Default::default()
            };
            let _ = cx.open_window(options, |_, cx| cx.new(|_| ui::LyricOverlay::preview()));
            return;
        }
        if let Err(e) = hotkeys::install() {
            crate::log_error!("hotkeys: {e}");
        }
        match tray::init() {
            Ok(tray) => {
                crate::log_info!("托盘图标注册成功");
                tray::retain(tray);
            }
            Err(e) => {
                crate::log_error!("tray init failed: {e}");
                crate::log_warn!("若 Explorer 以管理员身份运行而本程序为普通权限，系统会拒绝托盘图标与任务栏嵌入；请以管理员身份运行本程序。");
            }
        }

        // 隐藏创建后先完成原生任务栏定位，再显式同步 GPUI 布局尺寸。
        // 避免安装后启动时先露出默认位置/尺寸的顶层窗口。
        let initial_bounds = overlay::taskbar_rect().map(|rect| {
            crate::log_info!(
                "启动时任务栏存在：rect=({},{},{},{})",
                rect.left, rect.top, rect.right, rect.bottom
            );
            Bounds {
                origin: point(px(rect.left as f32), px(rect.top as f32)),
                size: size(px(420.0), px((rect.bottom - rect.top) as f32)),
            }
        }).unwrap_or_else(|| {
            crate::log_warn!("启动时未找到任务栏窗口（Shell_TrayWnd 不存在），歌词窗口暂用屏幕居中兜底");
            Bounds::centered(None, size(px(420.0), px(48.0)), cx)
        });

        let Some(_handle) = ui::LyricOverlay::open_window(cx, ui::LyricOverlay::new(), initial_bounds) else {
            crate::log_error!("failed to open overlay window");
            return;
        };
        crate::log_info!("歌词覆盖层窗口已创建");

        // 冷启动初始化完成后回收一次冷页工作集。
        cx.spawn(async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
            let _ = cx;
            performance::trim_working_set();
        }).detach();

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
            | "--preview-tray-menu"
            | "--preview-panel"
            | "--preview-lyrics"
            | "--fullscreen"
            | "--settings"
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
