//! 频谱调参 页面（agent/spectrum-page）。
//! 深色卡片式布局：预设 / 暂停预览 / 默认对比 / 全部重置 + 23 项参数 + 实时柱状预览。
//! 所有改动直接写回 config（自动落盘 + 推进 revision），频谱引擎下一帧自动读取。

use gpui_kit::StatefulInteractiveElement;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use gpui_kit as gpui;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    px, rgb, rgba, Context, InteractiveElement, IntoElement, ParentElement, Styled, TextAlign,
};

use crate::config::{SpectrumParam, SPECTRUM_PARAMS};
use crate::settings::SettingsWindow;

/// 菜单开合与预览状态只属于设置窗口，用原子量保存，避免改动 SettingsWindow 结构。
static PRESET_MENU_OPEN: AtomicBool = AtomicBool::new(false);
static PREVIEW_PAUSED: AtomicBool = AtomicBool::new(false);
static COMPARE_DEFAULT: AtomicBool = AtomicBool::new(false);
static PREVIEW_TICK_STARTED: AtomicBool = AtomicBool::new(false);
static FROZEN_BARS: Mutex<Vec<f32>> = Mutex::new(Vec::new());

/// 预设名 → 覆盖项；未列出的参数恢复原版默认值。数值均为参数步进的整数倍。
static PRESETS: &[(&str, &[(SpectrumParam, f64)])] = &[
    ("默认", &[]),
    (
        "轻快",
        &[
            (SpectrumParam::PeakCeiling, 0.30),
            (SpectrumParam::OutputCurve, 0.70),
            (SpectrumParam::BackendRelease, 0.30),
            (SpectrumParam::FrontendFall, 0.20),
            (SpectrumParam::BarOpacity, 0.90),
            (SpectrumParam::BarHeightRange, 18.0),
        ],
    ),
    (
        "平滑",
        &[
            (SpectrumParam::PeakCeiling, 0.25),
            (SpectrumParam::OutputCurve, 0.60),
            (SpectrumParam::BackendRelease, 0.20),
            (SpectrumParam::FrontendRise, 0.35),
            (SpectrumParam::FrontendFall, 0.15),
            (SpectrumParam::MinBarHeight, 8.0),
            (SpectrumParam::BarHeightRange, 12.0),
            (SpectrumParam::BarOpacity, 0.60),
        ],
    ),
    (
        "强劲",
        &[
            (SpectrumParam::LowBandGain, 2.40),
            (SpectrumParam::OutputCurve, 1.30),
            (SpectrumParam::PeakCeiling, 0.95),
            (SpectrumParam::FrontendRise, 0.95),
            (SpectrumParam::FrontendFall, 0.50),
            (SpectrumParam::MinBarHeight, 2.0),
            (SpectrumParam::BarHeightRange, 30.0),
        ],
    ),
];

fn preset_override(index: usize, param: SpectrumParam) -> Option<f64> {
    PRESETS
        .get(index)?
        .1
        .iter()
        .find(|(p, _)| *p == param)
        .map(|(_, v)| *v)
}

/// 当前参数是否完整匹配某个预设；否则显示“自定义”。
fn current_preset(cfg: &crate::config::Config) -> Option<usize> {
    let defaults = crate::config::Config::default();
    PRESETS.iter().position(|(_, overrides)| {
        SPECTRUM_PARAMS.iter().all(|param| {
            let expected = overrides
                .iter()
                .find(|(p, _)| p == param)
                .map(|(_, v)| *v)
                .unwrap_or_else(|| param.value(&defaults));
            (param.value(cfg) - expected).abs() < 1e-9
        })
    })
}

/// 参数说明（紧凑单行摘要，对应原版 tooltip 的第一句）。
fn description(param: SpectrumParam) -> &'static str {
    match param {
        SpectrumParam::SampleWindow => "FFT 采样窗口，越大频率分辨率越高，延迟也越高（512/1024/2048）",
        SpectrumParam::UpdateIntervalMs => "采集与刷新间隔，越短越顺滑，CPU 占用越高",
        SpectrumParam::BarCount => "最大条数，相邻频带在显示宽度不足时合并",
        SpectrumParam::MinFrequency => "显示的最低频率，须低于最高频率",
        SpectrumParam::MaxFrequency => "显示的最高频率，须高于最低频率",
        SpectrumParam::FrequencyDistributionBias => "频段分配偏置：负值偏高频，零值保持对数分布",
        SpectrumParam::PeakInitial => "峰值跟踪的起始参考值",
        SpectrumParam::PeakDecay => "峰值衰减系数，越大衰减越慢",
        SpectrumParam::PeakFloor => "峰值下限，避免静音时柱条完全消失",
        SpectrumParam::PeakCeiling => "峰值上限，限制幅度避免削波",
        SpectrumParam::NoiseFloor => "低于该阈值的信号视为噪声并忽略",
        SpectrumParam::OutputCurve => "输出 Gamma 曲线：<1 提亮弱信号，>1 增强强弱对比",
        SpectrumParam::LowBandGain => "最低频带的增益，增强低频存在感",
        SpectrumParam::BandGainStep => "频带逐段递增/递减的增益斜率",
        SpectrumParam::FrequencyWeightBase => "频率权重曲线的基线",
        SpectrumParam::FrequencyWeightSlope => "频率权重随频率上升的变化量",
        SpectrumParam::BackendAttack => "后端峰值上升速度，越大响应越快",
        SpectrumParam::BackendRelease => "后端峰值回落速度，越大回落越快",
        SpectrumParam::FrontendRise => "显示柱条上升速度，越大上升越快",
        SpectrumParam::FrontendFall => "显示柱条回落速度，越大消失越快",
        SpectrumParam::MinBarHeight => "最小条高，避免柱条完全消失",
        SpectrumParam::BarHeightRange => "从最短到最高柱条的高度跨度",
        SpectrumParam::BarOpacity => "柱条不透明度",
    }
}

fn format_value(param: SpectrumParam, value: f64) -> String {
    match param {
        SpectrumParam::SampleWindow => format!("{value:.0}"),
        SpectrumParam::UpdateIntervalMs => format!("{value:.0} ms"),
        SpectrumParam::BarCount => format!("{value:.0} 条"),
        SpectrumParam::MinFrequency | SpectrumParam::MaxFrequency => format!("{value:.0} Hz"),
        SpectrumParam::MinBarHeight | SpectrumParam::BarHeightRange => format!("{value:.1} px"),
        SpectrumParam::BarOpacity => format!("{value:.2}"),
        _ => format!("{value:.3}"),
    }
}

fn group_description(group: &str) -> &'static str {
    match group {
        "采集与频带" => "采样、刷新与频率范围",
        "峰值与曲线" => "峰值跟踪、噪声门与增益整形",
        "攻击与释放" => "前后端升降速度",
        "视觉呈现" => "柱条高度与透明度",
        _ => "",
    }
}

use super::card_base as card;

fn apply_preset(
    index: usize,
    this: &mut SettingsWindow,
    window: &mut gpui::Window,
    cx: &mut Context<SettingsWindow>,
) {
    let defaults = crate::config::Config::default();
    for param in SPECTRUM_PARAMS {
        let value = preset_override(index, param).unwrap_or_else(|| param.value(&defaults));
        crate::config::set_spectrum_param(param, value);
    }
    this.sync_spectrum_controls(window, cx);
    PRESET_MENU_OPEN.store(false, Ordering::Relaxed);
    cx.notify();
}

fn reset_one(
    param: SpectrumParam,
    this: &mut SettingsWindow,
    window: &mut gpui::Window,
    cx: &mut Context<SettingsWindow>,
) {
    let default = param.default_value();
    crate::config::set_spectrum_param(param, default);
    // 与预设页一致：重置最低/最高频率时若区间非法，同时重置另一端。
    let cfg = crate::config::peek(|c| c.clone());
    match param {
        SpectrumParam::MinFrequency if cfg.max_frequency < default + 1.0 => {
            crate::config::set_spectrum_param(
                SpectrumParam::MaxFrequency,
                SpectrumParam::MaxFrequency.default_value(),
            );
        }
        SpectrumParam::MaxFrequency if cfg.min_frequency > default - 1.0 => {
            crate::config::set_spectrum_param(
                SpectrumParam::MinFrequency,
                SpectrumParam::MinFrequency.default_value(),
            );
        }
        _ => {}
    }
    this.sync_spectrum_controls(window, cx);
    cx.notify();
}

/// 工具栏小按钮的激活状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolButtonState {
    Active,
    Inactive,
}

impl ToolButtonState {
    fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// 工具栏小按钮；state 用于标记“暂停 / 对比”等开关状态。
fn tool_button(
    label: String,
    state: ToolButtonState,
    cx: &mut Context<SettingsWindow>,
    on_click: impl Fn(&mut SettingsWindow, &mut gpui::Window, &mut Context<SettingsWindow>) + 'static,
) -> gpui::AnyElement {
    let c = crate::settings::colors();
    let active = state.is_active();
    let action = std::rc::Rc::new(on_click);
    let click_action = action.clone();
    let key_action = action;
    gpui::div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_h(px(28.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgba((c.card_border << 8) | 0xFF))
        .bg(if active { rgba(c.selected_bg) } else { rgb(c.card_bg) })
        .text_size(px(11.0))
        .text_color(if active { rgb(c.toggle_on) } else { rgb(c.text_main) })
        .when(!active, |s| s.hover(|s| s.bg(rgba(c.sidebar_item_hover))))
        .cursor_pointer()
        .id(gpui_kit::SharedString::new(format!("spectrum-command-231-{}", label))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(cx.listener(move |this, _, window, cx| click_action(this, window, cx)))
        .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_action(this, window, cx);
            }
        }))
        .child(crate::i18n::text(label))
        .into_any_element()
}

/// 频谱调参页：23 个参数按原版分组，拖动/预设/单项重置全部即时写回 config。
pub(crate) fn spectrum_tuning_page(
    this: &mut SettingsWindow,
    window: &mut gpui::Window,
    cx: &mut Context<SettingsWindow>,
) -> gpui::AnyElement {
    // 预览自刷新（100ms，与调试窗口同频）；窗口关闭后自动停止，重开再拉起。
    if !PREVIEW_TICK_STARTED.load(Ordering::Relaxed) {
        PREVIEW_TICK_STARTED.store(true, Ordering::Relaxed);
        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            if view.update(cx, |this, cx| {
                // 只有停留在频谱调参页时才刷新预览，避免其它页面跟着重绘。
                if this.page() == 13 {
                    cx.notify();
                }
            })
            .is_err()
            {
                PREVIEW_TICK_STARTED.store(false, Ordering::Relaxed);
                break;
            }
        })
        .detach();
    }

    let cfg = crate::config::peek(|c| c.clone());
    let c = crate::settings::colors();
    let tuned = crate::config::spectrum_params();
    let paused = PREVIEW_PAUSED.load(Ordering::Relaxed);
    let comparing = COMPARE_DEFAULT.load(Ordering::Relaxed);

    let preset = current_preset(&cfg);

    let mut col = gpui::div()
        .flex()
        .flex_col()
        .gap_3()
        .mt_4()
        .pb_6();

    // ===== 顶部标题 + 预设 / 暂停 / 对比 / 重置 =====
    let mut header = card().p_3().flex().flex_col().gap_2();
    header = header.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                gpui::div()
                    .text_size(px(13.0))
                    .text_color(rgb(c.text_main))
                    .child(crate::i18n::text("频谱调参（23 项）")),
            )
            .child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(c.text_sub))
                    .child(crate::i18n::text(format!(
                        "当前 {} 条 / {} - {} Hz / 刷新 {:.0}ms；改动自动保存，采集线程下一帧生效。",
                        tuned.bar_count,
                        tuned.min_frequency as u32,
                        tuned.max_frequency as u32,
                        tuned.update_interval_ms
                    ))),
            ),
    );

    let mut toolbar = gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_2();
    let weak = cx.entity().downgrade();
    toolbar = toolbar.child(super::choice(
        "频谱预设",
        PRESETS.iter().enumerate().map(|(index, (name, _))| (*name, index)),
        preset.as_ref(),
        150.0,
        window,
        cx,
        move |index, cx| {
            let _ = weak.update_in(cx, |state, window, cx| apply_preset(index, state, window, cx));
        },
    ));
    toolbar = toolbar.child(tool_button(
        if paused { "▶ 继续预览" } else { "⏸ 暂停预览" }.to_string(),
        if paused { ToolButtonState::Active } else { ToolButtonState::Inactive },
        cx,
        |_, _, cx| {
            let next = !PREVIEW_PAUSED.load(Ordering::Relaxed);
            if next {
                *FROZEN_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = crate::spectrum::bars();
            }
            PREVIEW_PAUSED.store(next, Ordering::Relaxed);
            cx.notify();
        },
    ));
    toolbar = toolbar.child(tool_button(
        if comparing { "对比中：默认" } else { "对比默认外观" }.to_string(),
        if comparing { ToolButtonState::Active } else { ToolButtonState::Inactive },
        cx,
        |_, _, cx| {
            let next = !COMPARE_DEFAULT.load(Ordering::Relaxed);
            COMPARE_DEFAULT.store(next, Ordering::Relaxed);
            cx.notify();
        },
    ));
    toolbar = toolbar.child(tool_button(
        "重置全部".to_string(),
        ToolButtonState::Inactive,
        cx,
        |this, window, cx| {
            crate::config::reset_spectrum_tuning();
            this.sync_spectrum_controls(window, cx);
            cx.notify();
        },
    ));
    toolbar = toolbar.child(
        gpui::div()
            .flex_1()
            .min_w_0()
            .text_align(TextAlign::Right)
            .text_size(px(11.0))
            .text_color(rgb(c.text_sub))
            .child(crate::i18n::text("提示：悬停标签可查看参数说明，点击“重置”只恢复该项。")),
    );
    header = header.child(toolbar);

    col = col.child(header);

    // ===== 实时柱状预览（暂停时冻结，对比时使用默认外观参数） =====
    let bars = if paused {
        FROZEN_BARS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    } else {
        crate::spectrum::bars()
    };
    let badge = if paused {
        "预览已暂停"
    } else if comparing {
        "对比：默认外观"
    } else if bars.iter().all(|v| *v <= 0.001) {
        "等待实际音频输出…"
    } else {
        "实时预览"
    };
    let alpha = if comparing {
        0xCCu32
    } else {
        ((tuned.bar_opacity.clamp(0.0, 1.0) * 255.0) as u32).max(0x33)
    };
    let bar_color = (c.text_main << 8) | alpha;
    let preview_values = bars.clone();
    let preview = gpui::canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let h = f32::from(bounds.size.height);
            let w = f32::from(bounds.size.width);
            let n = preview_values.len().max(1);
            let bw = w / n as f32;
            for (i, v) in preview_values.iter().enumerate() {
                let bh = ((*v).clamp(0.0, 1.0) * h * 0.92).max(2.0);
                window.paint_quad(gpui::fill(
                    gpui::Bounds {
                        origin: gpui::point(
                            bounds.origin.x + gpui::px(i as f32 * bw + 1.0),
                            bounds.origin.y + gpui::px(h - bh),
                        ),
                        size: gpui::size(
                            gpui::px((bw - 2.0).max(1.0)),
                            gpui::px(bh),
                        ),
                    },
                    gpui::rgba(bar_color),
                ));
            }
        },
    )
    .h(px(132.0))
    .w_full()
    .rounded(px(6.0))
    .bg(rgb(c.bg));
    col = col.child(
        card()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        gpui::div()
                            .px_2()
                            .py_0p5()
                            .rounded(px(99.0))
                            .border_1()
                            .border_color(rgba((c.card_border << 8) | 0xFF))
                            .bg(rgba(c.selected_bg))
                            .text_size(px(11.0))
                            .text_color(rgb(if paused || comparing {
                                c.toggle_on
                            } else {
                                c.text_sub
                            }))
                            .child(badge),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(crate::i18n::text(format!(
                                "{} 条 · 峰值 {:.2}",
                                bars.len(),
                                bars.iter().copied().fold(0.0f32, f32::max)
                            ))),
                    ),
            )
            .child(preview),
    );

    // ===== 23 项参数，按原版分组的卡片行 =====
    let mut group = "";
    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    let count = SPECTRUM_PARAMS.len();
    for (idx, param) in SPECTRUM_PARAMS.iter().enumerate() {
        if param.group() != group {
            if !rows.is_empty() {
                col = col.child(group_card(group, std::mem::take(&mut rows)));
            }
            group = param.group();
        }
        let value = param.value(&cfg);
        let modified = (value - param.default_value()).abs() > 1e-9;
        let p = *param;
        let mut row = gpui::div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_wrap()
            .min_h(px(36.0))
            .py_1()
            .child(
                gpui::div()
                    .w(px(6.0))
                    .flex_none()
                    .h(px(6.0))
                    .rounded_full()
                    .bg(if modified { rgb(c.toggle_on) } else { rgb(c.card_border) }),
            )
            .child(
                gpui::div()
                    .w(px(210.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        gpui::div()
                            .text_size(px(12.0))
                            .text_color(rgb(c.text_main))
                            .child(param.label().to_string()),
                    )
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(c.text_sub))
                            .child(description(*param)),
                    ),
            )
            .child(
                gpui::div()
                    .flex_1()
                    .min_w(px(100.0))
                    .child(
                        this.spectrum_control(idx)
                            .bg(rgb(0x52525B))
                            .text_color(rgb(0xFFFFFF))
                            .w_full(),
                    ),
            )
            .child(
                gpui::div()
                    .w(px(58.0))
                    .flex_none()
                    .text_align(TextAlign::Right)
                    .text_size(px(11.0))
                    .text_color(if modified { rgb(c.toggle_on) } else { rgb(c.text_sub) })
                    .child(format_value(*param, value)),
            );
        row = if modified {
            row.child(
                gpui::div()
                    .w(px(36.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_h(px(28.0))
                    .py_0p5()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(rgba((c.card_border << 8) | 0xFF))
                    .text_align(TextAlign::Center)
                    .text_size(px(11.0))
                    .text_color(rgb(c.text_sub))
                    .hover(|s| s.bg(rgba(c.sidebar_item_hover)).text_color(rgb(c.text_main)))
                    .cursor_pointer()
                    .id(gpui_kit::SharedString::new(format!("spectrum-reset-{p:?}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click(
                        cx.listener(move |this, _, window, cx| {
                            reset_one(p, this, window, cx)
                        }),
                    )
                    .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            window.prevent_default();
                            reset_one(p, this, window, cx);
                        }
                    }))
                    .child(crate::i18n::text("重置")),
            )
        } else {
            row.child(gpui::div().w(px(36.0)).flex_none())
        };
        rows.push(row.into_any_element());
        if idx + 1 == count && !rows.is_empty() {
            col = col.child(group_card(group, std::mem::take(&mut rows)));
        }
    }

    col.into_any_element()
}

/// 单个参数分组卡片：标题 + 说明 + 参数行。
fn group_card(group: &str, rows: Vec<gpui::AnyElement>) -> gpui::AnyElement {
    let c = crate::settings::colors();
    let mut card = card()
        .p_3()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap_2()
                .child(
                    gpui::div()
                        .text_size(px(12.0))
                        .text_color(rgb(c.text_main))
                        .child(group.to_string()),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(group_description(group)),
                ),
        );
    for row in rows {
        card = card.child(row);
    }
    card.into_any_element()
}
