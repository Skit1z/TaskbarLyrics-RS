//! Settings pages share their retained state through SettingsWindow.
pub mod onboarding;
pub mod sources;
pub mod lyrics;
pub mod appearance;
pub mod general;
pub mod performance;
pub mod spectrum;

mod choice;
use choice::choice;

/// 设置窗口入口：按配置在 GPUI 与 CPUI 后端之间选择。
/// 默认 Auto 使用 GPUI；CPUI 在独立进程运行，避免两套事件循环互相抢占主线程。
pub(crate) fn toggle_window(cx: &mut gpui_kit::App) {
    let backend = crate::config::peek(|c| c.settings_backend.clone());
    let use_cpui = backend.eq_ignore_ascii_case("Cpui")
        || (backend.eq_ignore_ascii_case("Auto")
            && std::env::var_os("TLR_SETTINGS_BACKEND")
                .is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("cpui")));
    if use_cpui && launch_cpui_settings() {
        return;
    }
    crate::settings::toggle_window(cx, render_page);
}

fn launch_cpui_settings() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return true;
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(_) => {
            RUNNING.store(false, Ordering::SeqCst);
            return false;
        }
    };
    let child = std::process::Command::new(exe)
        .arg("--cpui-settings")
        .arg("--parent-pid")
        .arg(std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
                RUNNING.store(false, Ordering::SeqCst);
            });
            true
        }
        Err(error) => {
            crate::log_error!("launch CPUI settings failed: {error}");
            RUNNING.store(false, Ordering::SeqCst);
            false
        }
    }
}

fn render_page(
    settings: &mut crate::settings::SettingsWindow,
    page: usize,
    narrow: bool,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<crate::settings::SettingsWindow>,
) -> gpui_kit::AnyElement {
    match page {
        0 => onboarding::getting_started_page(narrow, cx),
        1 => sources::sources_page(settings, cx),
        2 => lyrics::lyrics_page(narrow, cx),
        3 => appearance::appearance_page(settings, window, cx),
        4 => general::general_page(window, cx),
        5 => general::hotkeys_page(settings, cx),
        6 => general::offset_page(settings, window, cx),
        7 => general::advanced_page(cx),
        8 => lyrics::matching_page(cx),
        9 => onboarding::about_page(narrow, window, cx),
        10 => sources::player_compat_page(),
        11 => appearance::typography_page(settings, window, cx),
        12 => appearance::theme_page(cx),
        13 => spectrum::spectrum_tuning_page(settings, window, cx),
        14 => appearance::display_page(cx),
        15 => performance::performance_page(settings, cx),
        _ => crate::settings::placeholder_body(),
    }
}
