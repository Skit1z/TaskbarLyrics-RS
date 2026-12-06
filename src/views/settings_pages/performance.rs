use gpui_kit::gpui::{self, prelude::*, px, rgb, rgba, AnyElement, Context};

use crate::performance::ProcessSample;
use crate::settings::{colors, SettingsWindow};

fn card() -> gpui::Div {
    let c = colors();
    gpui::div()
        .bg(rgb(c.card_bg))
        .border_1()
        .border_color(rgb(c.card_border))
        .rounded(px(8.0))
}

pub(crate) fn performance_page(
    settings: &SettingsWindow,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let samples: Vec<ProcessSample> = settings.perf_monitor.history().iter().copied().collect();
    let latest = samples.last().copied().unwrap_or_default();
    let pid = settings.perf_monitor.pid();

    let (cpu_avg, cpu_peak) = if samples.is_empty() {
        (0.0_f32, 0.0_f32)
    } else {
        let sum: f32 = samples.iter().map(|s| s.cpu_percent).sum();
        let peak = samples.iter().map(|s| s.cpu_percent).fold(0.0_f32, f32::max);
        (sum / samples.len() as f32, peak)
    };
    let ws_peak = samples.iter().map(|s| s.working_set_mb).fold(0.0_f32, f32::max);

    let mut col = gpui::div().flex().flex_col().gap(px(12.0));

    // 设置窗口渲染后端切换（默认自动，支持 GPUI / CPUI）
    let backend = crate::config::peek(|c| c.settings_backend.clone());
    let mut backend_segments = gpui::div().flex().items_center().gap(px(4.0));
    for (value, label) in [("Auto", "自动"), ("Gpui", "GPUI"), ("Cpui", "CPUI")] {
        let selected = backend.eq_ignore_ascii_case(value) || (backend.is_empty() && value == "Auto");
        backend_segments = backend_segments.child(
            gpui::div()
                .id(gpui::SharedString::from(format!("perf-settings-backend-{value}")))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if selected {
                    rgb(colors().toggle_on)
                } else {
                    rgb(colors().card_border)
                })
                .bg(if selected {
                    rgba(colors().sidebar_item_active)
                } else {
                    rgba(0x00000000)
                })
                .text_size(px(11.0))
                .text_color(if selected {
                    rgb(colors().text_main)
                } else {
                    rgb(colors().text_sub)
                })
                .cursor_pointer()
                .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    crate::config::with(false, |c| c.settings_backend = value.to_string());
                    cx.notify();
                }))
                .child(crate::i18n::text(label)),
        );
    }
    col = col.child(
        card()
            .p_3()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        gpui::div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(colors().text_main))
                            .child("设置窗口后端"),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child("默认自动（GPUI）；切换为 CPUI 可使用 CPU 渲染设置窗口，下次打开设置时生效"),
                    ),
            )
            .child(backend_segments),
    );

    // 顶部概览与操作栏
    col = col.child(
        card()
            .p_3()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        gpui::div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(colors().text_main))
                            .child(format!("进程性能监控 (PID {pid})")),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(format!(
                                "仅在切换到本页时每秒采样一次，保留最近 {} 条记录（当前 {} 条）",
                                crate::performance::ProcessMonitor::MAX_SAMPLES,
                                samples.len()
                            )),
                    ),
            )
            .child(
                gpui::div()
                    .id("perf-clear-btn")
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(colors().card_border))
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_main))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(colors().sidebar_item_hover)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.perf_monitor.clear();
                        cx.notify();
                    }))
                    .child("清空记录"),
            ),
    );

    // 指标摘要卡片行
    col = col.child(
        gpui::div()
            .flex()
            .flex_row()
            .gap(px(10.0))
            .child(metric_card(
                "CPU 占用",
                &format!("{:.1}%", latest.cpu_percent),
                &format!("均值 {cpu_avg:.1}%  ·  峰值 {cpu_peak:.1}%"),
                0x3B82F6FF,
            ))
            .child(metric_card(
                "工作集内存",
                &format!("{:.1} MiB", latest.working_set_mb),
                &format!("峰值 {ws_peak:.1} MiB"),
                0x10B981FF,
            ))
            .child(metric_card(
                "专用内存",
                &format!("{:.1} MiB", latest.private_mb),
                "Private Bytes",
                0xF59E0BFF,
            )),
    );

    // CPU 折线图
    let cpu_values: Vec<f32> = samples.iter().map(|s| s.cpu_percent).collect();
    let cpu_max = cpu_peak.max(5.0) * 1.2;
    let cpu_top = cpu_max.min(100.0).max(10.0);
    col = col.child(chart_card(
        "CPU 占用趋势 (%)",
        &format!("0% ~ {cpu_top:.0}%"),
        vec![("CPU %", 0x3B82F6FF, cpu_values)],
        cpu_top,
    ));

    // 内存折线图
    let ws_values: Vec<f32> = samples.iter().map(|s| s.working_set_mb).collect();
    let priv_values: Vec<f32> = samples.iter().map(|s| s.private_mb).collect();
    let mem_peak = samples
        .iter()
        .map(|s| s.working_set_mb.max(s.private_mb))
        .fold(0.0_f32, f32::max);
    let mem_top = (mem_peak * 1.25).max(32.0);
    col = col.child(chart_card(
        "内存占用趋势 (MiB)",
        &format!("0 ~ {mem_top:.0} MiB"),
        vec![
            ("工作集", 0x10B981FF, ws_values),
            ("专用内存", 0xF59E0BFF, priv_values),
        ],
        mem_top,
    ));

    col.into_any_element()
}

fn metric_card(title: &str, value: &str, sub: &str, accent_rgba: u32) -> AnyElement {
    card()
        .flex_1()
        .p_3()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    gpui::div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(rgba(accent_rgba)),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(title.to_string()),
                ),
        )
        .child(
            gpui::div()
                .text_size(px(18.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(colors().text_main))
                .child(value.to_string()),
        )
        .child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(sub.to_string()),
        )
        .into_any_element()
}

fn chart_card(
    title: &str,
    range_label: &str,
    series: Vec<(&'static str, u32, Vec<f32>)>,
    max_value: f32,
) -> AnyElement {
    let c = colors();
    let grid_color = (c.card_border << 8) | 0x99;
    let plot_bg = if c.bg == 0x18181A { 0x121214FF } else { 0xF5F5F7FF };

    let mut header = gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            gpui::div()
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(c.text_main))
                .child(title.to_string()),
        );

    let mut legend = gpui::div().flex().flex_row().items_center().gap(px(10.0));
    for (name, color, _) in &series {
        legend = legend.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(gpui::div().w(px(8.0)).h(px(3.0)).rounded(px(1.5)).bg(rgba(*color)))
                .child(
                    gpui::div()
                        .text_size(px(10.5))
                        .text_color(rgb(c.text_sub))
                        .child((*name).to_string()),
                ),
        );
    }
    legend = legend.child(
        gpui::div()
            .text_size(px(10.5))
            .text_color(rgb(c.text_sub))
            .child(range_label.to_string()),
    );
    header = header.child(legend);

    let series_for_paint: Vec<(u32, Vec<f32>)> =
        series.into_iter().map(|(_, color, values)| (color, values)).collect();

    let chart = gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 4.0 || h <= 4.0 {
                return;
            }
            let pad_x = 6.0_f32;
            let pad_y = 8.0_f32;
            let inner_w = (w - pad_x * 2.0).max(1.0);
            let inner_h = (h - pad_y * 2.0).max(1.0);

            // 水平网格线（4 等分）
            for step in 0..=4 {
                let y = bounds.origin.y + px(pad_y + inner_h * (step as f32 / 4.0));
                let mut grid = gpui::PathBuilder::stroke(px(1.0));
                grid.move_to(gpui::point(bounds.origin.x + px(pad_x), y));
                grid.line_to(gpui::point(bounds.origin.x + px(pad_x + inner_w), y));
                if let Ok(path) = grid.build() {
                    window.paint_path(path, rgba(grid_color));
                }
            }

            let denom = max_value.max(1e-3);
            let cap = crate::performance::ProcessMonitor::MAX_SAMPLES.max(2);

            for (color, values) in &series_for_paint {
                if values.is_empty() {
                    continue;
                }
                let n = values.len();
                let mut builder = gpui::PathBuilder::stroke(px(2.0));
                for (i, &val) in values.iter().enumerate() {
                    // 右对齐滚动：最新点在最右侧
                    let slot = if n == 1 {
                        cap - 1
                    } else {
                        cap - n + i
                    };
                    let x = bounds.origin.x
                        + px(pad_x + inner_w * (slot as f32 / (cap - 1) as f32));
                    let ratio = (val / denom).clamp(0.0, 1.0);
                    let y = bounds.origin.y + px(pad_y + inner_h * (1.0 - ratio));
                    let pt = gpui::point(x, y);
                    if i == 0 {
                        builder.move_to(pt);
                    } else {
                        builder.line_to(pt);
                    }
                }
                if n == 1 {
                    let y = bounds.origin.y
                        + px(pad_y + inner_h * (1.0 - (values[0] / denom).clamp(0.0, 1.0)));
                    builder.line_to(gpui::point(bounds.origin.x + px(pad_x + inner_w), y));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgba(*color));
                }
            }
        },
    )
    .h(px(136.0))
    .w_full()
    .rounded(px(6.0))
    .bg(rgba(plot_bg));

    card()
        .p_3()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(header)
        .child(chart)
        .into_any_element()
}
