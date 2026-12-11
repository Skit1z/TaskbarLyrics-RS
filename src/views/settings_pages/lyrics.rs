//! 歌词 / 歌词匹配 页面（agent/lyrics-pages）。
//! 深色卡片 + 分段单选 + 开关 + 预览缩略；所有开关即时写回 config 并推进原子量。
//! 主显示模式与无歌词替代规则共用 `ui::SPECTRUM_MODE` / `config.spectrum_mode`：

use gpui_kit::StatefulInteractiveElement;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use gpui_kit as gpui;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    px, rgb, rgba, Context, IntoElement, InteractiveElement, ParentElement, Styled,
};

use crate::settings::{card_title, colors, LayoutWidth, SettingsWindow, SwitchState};

use super::RadioMark;

// ===== 显示规则写入 config.lyric_policy；仅编辑器展开状态留在页面内 =====

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrimaryMode {
    Lyrics,
    Spectrum,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FallbackKind {
    /// 仅文字：固定示例文字
    TextOnly,
    /// 频谱：显示音频频谱
    Spectrum,
    /// 文字：歌名 / 歌手元数据
    Metadata,
    /// 不显示
    Hidden,
}

/// 无播放时是否自动隐藏（由配置的 hide_when_idle 映射）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HideWhenIdle {
    Hide,
    KeepVisible,
}

#[derive(Clone, Copy)]
struct FallbackRule {
    kind: FallbackKind,
    expanded: bool,
}

#[derive(Clone, Copy)]
#[derive(Debug)]
enum Slot {
    Searching,
    Instrumental,
    NotFound,
}

#[derive(Clone, Copy)]
struct UiState {
    primary: PrimaryMode,
    searching: FallbackRule,
    instrumental: FallbackRule,
    not_found: FallbackRule,
    hide_when_idle: bool,
    /// 上一次写入的频谱模式；与运行值不同说明托盘改过模式，需要重新推导页内状态。
    last_mode: Option<u8>,
}

static UI_STATE: Mutex<UiState> = Mutex::new(UiState {
    primary: PrimaryMode::Lyrics,
    searching: FallbackRule {
        kind: FallbackKind::TextOnly,
        expanded: false,
    },
    instrumental: FallbackRule {
        kind: FallbackKind::Metadata,
        expanded: false,
    },
    not_found: FallbackRule {
        kind: FallbackKind::Metadata,
        expanded: false,
    },
    hide_when_idle: false,
    last_mode: None,
});

impl Slot {
    fn get(self, s: &UiState) -> &FallbackRule {
        match self {
            Slot::Searching => &s.searching,
            Slot::Instrumental => &s.instrumental,
            Slot::NotFound => &s.not_found,
        }
    }

    fn get_mut(self, s: &mut UiState) -> &mut FallbackRule {
        match self {
            Slot::Searching => &mut s.searching,
            Slot::Instrumental => &mut s.instrumental,
            Slot::NotFound => &mut s.not_found,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Slot::Searching => "检索中",
            Slot::Instrumental => "纯音乐",
            Slot::NotFound => "无歌词",
        }
    }
}

/// 频谱模式 → 页内规则（对齐原版 getFallbackRules 的降级推导）。
fn state_from_mode(mode: u8, hide_when_idle: HideWhenIdle) -> UiState {
    UiState {
        primary: if mode >= 3 {
            PrimaryMode::Spectrum
        } else {
            PrimaryMode::Lyrics
        },
        // 检索中永远只用文字，与运行模式无关。
        searching: FallbackRule {
            kind: FallbackKind::TextOnly,
            expanded: false,
        },
        instrumental: FallbackRule {
            kind: if mode >= 1 {
                FallbackKind::Spectrum
            } else {
                FallbackKind::Metadata
            },
            expanded: false,
        },
        not_found: FallbackRule {
            kind: if mode >= 2 {
                FallbackKind::Spectrum
            } else {
                FallbackKind::Metadata
            },
            expanded: false,
        },
        hide_when_idle: hide_when_idle == HideWhenIdle::Hide,
        last_mode: Some(mode),
    }
}

/// 页内规则 → 0=无 1=仅纯音乐 2=纯音乐或无歌词 3=始终（对齐 fallbackSpectrumMode）。
fn spectrum_mode_for(s: &UiState) -> u8 {
    match s.primary {
        PrimaryMode::Spectrum => 3,
        PrimaryMode::Text => 0,
        PrimaryMode::Lyrics => {
            let pure = s.instrumental.kind == FallbackKind::Spectrum;
            let missing = s.not_found.kind == FallbackKind::Spectrum;
            if pure && missing {
                2
            } else if pure || missing {
                if pure { 1 } else { 2 }
            } else {
                0
            }
        }
    }
}

/// 读取并与托盘改动同步的页内状态。
fn sync_ui_state() -> UiState {
    let (runtime, policy, hide) = crate::config::peek(|c| (c.spectrum_mode, c.lyric_policy, c.hide_when_idle));
    let mut guard = UI_STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(p) = policy {
        guard.primary = match p.primary { 1 => PrimaryMode::Spectrum, 2 => PrimaryMode::Text, _ => PrimaryMode::Lyrics };
        for (slot, value) in [(Slot::Searching, p.searching), (Slot::Instrumental, p.instrumental), (Slot::NotFound, p.not_found)] {
            slot.get_mut(&mut guard).kind = match value { 1 => FallbackKind::Spectrum, 2 => FallbackKind::Metadata, 3 => FallbackKind::Hidden, _ => FallbackKind::TextOnly };
        }
    } else if guard.last_mode != Some(runtime) {
        *guard = state_from_mode(runtime, if hide { HideWhenIdle::Hide } else { HideWhenIdle::KeepVisible });
    }
    guard.hide_when_idle = hide;

    *guard
}

/// 修改页内状态：原子量 + config 一起推进，保证托盘与落盘同步。
fn apply_ui_state(mutate: impl FnOnce(&mut UiState)) {
    let mode = {
        let mut guard = UI_STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        mutate(&mut guard);
        let mode = spectrum_mode_for(&guard);
        guard.last_mode = Some(mode);
        mode
    };
    crate::playback_state::SPECTRUM_MODE.store(mode, Ordering::SeqCst);
    let state = *UI_STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let code = |k| match k { FallbackKind::TextOnly => 0, FallbackKind::Spectrum => 1, FallbackKind::Metadata => 2, FallbackKind::Hidden => 3 };
    crate::config::with(true, |c| {
        c.spectrum_mode = mode;
        c.hide_when_idle = state.hide_when_idle;
        c.lyric_policy = Some(crate::config::LyricPolicy {
            primary: match state.primary { PrimaryMode::Lyrics => 0, PrimaryMode::Spectrum => 1, PrimaryMode::Text => 2 },
            searching: code(state.searching.kind), instrumental: code(state.instrumental.kind), not_found: code(state.not_found.kind),
        });
    });
}

// ===== 公共视觉控件 =====

fn border_color() -> gpui::Rgba {
    rgba(colors().card_border << 8 | 0xFF)
}

fn selected_border() -> gpui::Rgba {
    rgba(colors().text_main << 8 | 0xFF)
}

fn green_status(text: &str) -> gpui::AnyElement {
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            gpui::div()
                .flex_none()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .bg(rgb(0x22C55E)),
        )
        .child(
            gpui::div()
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(text.to_string()),
        )
        .into_any_element()
}

fn mode_card(
    cx: &mut Context<SettingsWindow>,
    badge: &'static str,
    title: &'static str,
    desc: &'static str,
    mark: RadioMark,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    let selected = mark.is_selected();
    let action = std::rc::Rc::new(on_click);
    let click_action = action.clone();
    let key_action = action;
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_1()
        .min_w_0()
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(if selected {
            selected_border()
        } else {
            border_color()
        })
        .when(selected, |card| card.bg(rgba(colors().selected_bg)))
        .when(!selected, |card| card.hover(|card| card.bg(rgba(colors().sidebar_item_hover))))
        .cursor_pointer()
        .id(gpui_kit::SharedString::new(format!("lyrics-mode-{title}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
        .on_click(
            cx.listener(move |_, _, _, cx| {
                click_action();
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                key_action();
                cx.notify();
            }
        }))
        .child(
            gpui::div()
                .flex_none()
                .w(px(30.0))
                .h(px(26.0))
                .rounded(px(4.0))
                .bg(rgba(colors().selected_bg))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.0))
                .text_color(rgb(colors().text_sub))
                .child(badge),
        )
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w_0()
                .child(gpui::div().text_size(px(13.0)).child(title))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        )
        .child(super::radio_dot(if selected { super::RadioMark::Selected } else { super::RadioMark::Unselected }))
        .into_any_element()
}

fn chip(
    cx: &mut Context<SettingsWindow>,
    label: &'static str,
    mark: RadioMark,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    super::selectable_item(
        format!("lyrics-command-342-{}", label),
        crate::i18n::text(label),
        mark,
        super::ItemBorder::Bordered,
        cx,
        move |_, _, cx| {
            on_click();
            cx.notify();
        },
    )
}

/// 开关行是否可操作：不可用时仅作说明展示（降调且不可点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAvailability {
    Available,
    Disabled,
}

fn switch_row(
    cx: &mut Context<SettingsWindow>,
    title: &'static str,
    desc: &'static str,
    state: SwitchState,
    availability: RowAvailability,
    on_click: impl Fn() + 'static,
) -> gpui::AnyElement {
    let on = state.is_on();
    let action = std::rc::Rc::new(on_click);
    let click_action = action.clone();
    let key_action = action;
    gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .when(matches!(availability, RowAvailability::Disabled), |d| d.opacity(0.55))
        .shadow_sm()
        .child(
            gpui::div()
                .flex()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w_0()
                .child(gpui::div().text_size(px(13.0)).child(crate::i18n::text(title)))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(desc)),
                ),
        )
        .child(
            // 原版开关：42×26 中性色轨道 + 20px 滑块，不写“开启/关闭”文字。
            gpui::div()
                .flex_none()
                .w(px(42.0))
                .h(px(26.0))
                .rounded_full()
                .border_1()
                .border_color(rgba(colors().card_border << 8 | 0xFF))
                .bg(if on { rgb(colors().toggle_on) } else { rgba(colors().card_border << 8 | 0xCC) })
                .p(px(2.0))
                .flex()
                .items_center()
                .when(on, |d| d.justify_end())
                .when(!on, |d| d.justify_start())
                .id(gpui_kit::SharedString::new(format!("lyrics-switch-{title}")))
                .when(matches!(availability, RowAvailability::Available), |track| {
                    track
                        .cursor_pointer()
                        .tab_index(0)
                        .focus_visible(|s| s.border_1().border_color(crate::settings::focus_color()))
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
                })
                .child(
                    gpui::div()
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded_full()
                        .bg(rgb(colors().card_bg)),
                ),
        )
        .into_any_element()
}

/// 预览缩略：TL 封面占位 + 示例文字，或 24 根静态频谱柱的简化版。
fn preview_thumb(kind: FallbackKind, width: LayoutWidth) -> gpui::AnyElement {
    let mut thumb = gpui::div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(28.0))
        .when(width.is_narrow(), |d| d.w_full())
        .when(!width.is_narrow(), |d| d.flex_1())
        .min_w_0()
        .px_2()
        .rounded(px(4.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .child(
            gpui::div()
                .flex_none()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(3.0))
                .bg(rgb(0x3F3F46))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.0))
                .text_color(rgb(0xF4F4F5))
                .child("TL"),
        );
    thumb = match kind {
        FallbackKind::Spectrum => {
            let mut bars = gpui::div().flex().flex_row().items_center().gap_0p5();
            for height in [8.0f32, 14.0, 20.0, 11.0, 18.0, 9.0, 16.0, 7.0] {
                bars = bars.child(
                    gpui::div()
                        .flex_none()
                        .w(px(2.0))
                        .h(px(height))
                        .rounded(px(1.0))
                        .bg(rgb(0x22C55E)),
                );
            }
            thumb.child(bars)
        }
        FallbackKind::TextOnly => thumb.child(
            gpui::div()
                .text_size(px(10.0))
                .text_color(rgb(colors().text_main))
                .child(crate::i18n::text("示例文字")),
        ),
        FallbackKind::Metadata => thumb.child(
            gpui::div()
                .text_size(px(9.5))
                .text_color(rgb(colors().text_main))
                .child(crate::i18n::text("示例歌曲 - 示例歌手")),
        ),
        FallbackKind::Hidden => thumb.child(
            gpui::div()
                .text_size(px(10.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text("未显示文字")),
        ),
    };
    thumb.into_any_element()
}

fn fallback_row(
    cx: &mut Context<SettingsWindow>,
    slot: Slot,
    state: UiState,
    width: LayoutWidth,
) -> gpui::AnyElement {
    let rule = *slot.get(&state);
    let mut row = gpui::div().id(gpui::SharedString::new(format!("fallback-row-{slot:?}")))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .shadow_sm();

    let mut summary = gpui::div()
        .flex()
        .when(width.is_narrow(), |d| d.flex_col().items_start())
        .when(!width.is_narrow(), |d| d.flex_row().items_center())
        .justify_between()
        .gap_2()
        .child(gpui::div().text_size(px(13.0)).child(crate::i18n::text(slot.title())))
        .child(preview_thumb(rule.kind, width));

    if matches!(slot, Slot::Searching) {
        summary = summary.child(
            gpui::div()
                .flex_none()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .border_1()
                .border_color(border_color())
                .text_size(px(11.0))
                .text_color(rgb(colors().text_sub))
                .child(crate::i18n::text("仅文字")),
        );
    } else {
        let mut modes = gpui::div().flex().flex_row().gap_1();
        for (label, kind) in [
            ("仅文字", FallbackKind::TextOnly),
            ("频谱", FallbackKind::Spectrum),
            ("文字", FallbackKind::Metadata),
        ] {
            let s = slot;
            modes = modes.child(chip(cx, label, if rule.kind == kind { RadioMark::Selected } else { RadioMark::Unselected }, move || {
                apply_ui_state(|st| {
                    s.get_mut(st).kind = kind;
                    s.get_mut(st).expanded = false;
                });
            }));
        }
        summary = summary.child(modes);
    }

    let s = slot;
    summary = summary.child(chip(
        cx,
        if rule.expanded { "收起" } else { "更改" },
        if rule.expanded { RadioMark::Selected } else { RadioMark::Unselected },
        move || apply_ui_state(|st| {
            let rule = s.get_mut(st);
            rule.expanded = !rule.expanded;
        }),
    ));
    row = row.child(summary);

    if rule.expanded {
        let mut editor = gpui::div().flex().flex_col().gap_1();
        for (label, kind, hint) in [
            ("歌名 / 歌手", FallbackKind::Metadata, "示例歌曲 - 示例歌手"),
            ("固定文字", FallbackKind::TextOnly, "示例文字"),
            ("不显示", FallbackKind::Hidden, "留空占位"),
        ] {
            let s = slot;
            editor = editor.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .min_h(px(28.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(border_color())
                    .cursor_pointer()
                    .id(gpui_kit::SharedString::new(format!("lyrics-fallback-{s:?}-{kind:?}"))).tab_index(0).focus_visible(|s| s.border_1().border_color(crate::settings::focus_color())).on_click(
                        cx.listener(move |_, _, _, cx| {
                            apply_ui_state(|st| s.get_mut(st).kind = kind);
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            window.prevent_default();
                            apply_ui_state(|st| s.get_mut(st).kind = kind);
                            cx.notify();
                        }
                    }))
                    .child(super::radio_dot(if rule.kind == kind { super::RadioMark::Selected } else { super::RadioMark::Unselected }))
                    .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(hint),
                    ),
            );
        }
        row = row.child(editor);
    }
    row.into_any_element()
}

// ===== 歌词页 =====

pub(crate) fn lyrics_page(width: LayoutWidth, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let state = sync_ui_state();
    let translation = crate::playback_state::SHOW_TRANSLATION.load(Ordering::SeqCst);
    let word_scan = crate::playback_state::WORD_SCAN_ON.load(Ordering::SeqCst);
    let visible = crate::playback_state::LYRICS_VISIBLE.load(Ordering::SeqCst);
    let mut col = gpui::div().flex().flex_col().gap(px(16.0));

    // 卡片：播放时显示
    col = col.child(
        gpui::div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(px(10.0))
            .border_1()
            .border_color(border_color())
            .bg(rgb(colors().card_bg))
            .shadow_sm()
            .child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(card_title(
                        "播放时显示",
                        "设置播放音乐时，歌词区域默认展示的内容。",
                    ))
                    .child(green_status(if state.primary == PrimaryMode::Lyrics {
                        "歌词检索：开启"
                    } else {
                        "歌词检索：已跳过"
                    })),
            )
            .child(
                gpui::div()
                    .flex()
                    .when(width.is_narrow(), |d| d.flex_col())
                    .when(!width.is_narrow(), |d| d.flex_row())
                    .gap_2()
                    .child(mode_card(
                        cx,
                        "TL",
                        "歌词",
                        "优先同步歌词，无歌词时自动切换",
                        if state.primary == PrimaryMode::Lyrics { RadioMark::Selected } else { RadioMark::Unselected },
                        || apply_ui_state(|s| s.primary = PrimaryMode::Lyrics),
                    ))
                    .child(mode_card(
                        cx,
                        "≈",
                        "频谱",
                        "始终显示音频频谱，不搜索歌词",
                        if state.primary == PrimaryMode::Spectrum { RadioMark::Selected } else { RadioMark::Unselected },
                        || apply_ui_state(|s| s.primary = PrimaryMode::Spectrum),
                    ))
                    .child(mode_card(
                        cx,
                        "Aa",
                        "文字",
                        "始终显示歌名、歌手或固定文字",
                        if state.primary == PrimaryMode::Text { RadioMark::Selected } else { RadioMark::Unselected },
                        || apply_ui_state(|s| s.primary = PrimaryMode::Text),
                    )),
            ),
    );

    // 卡片：没有歌词时显示（仅歌词模式参与匹配，其余模式降强调）
    let fallback_card = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .shadow_sm()
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(gpui::div().text_size(px(13.0)).child(crate::i18n::text("没有歌词时显示")))
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text("检索中、纯音乐或未找到歌词时的替代内容")),
                ),
        )
        .child(fallback_row(cx, Slot::Searching, state, width))
        .child(fallback_row(cx, Slot::Instrumental, state, width))
        .child(fallback_row(cx, Slot::NotFound, state, width));
    col = col.child(fallback_card);

    // 卡片：歌词行为
    let mut behavior = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .shadow_sm()
        .child(card_title(
            "歌词行为",
            if state.primary == PrimaryMode::Lyrics {
                "翻译行与逐字扫描（模式切换会保留原设置）。"
            } else {
                "仅歌词模式生效，模式切换会保留原设置。"
            },
        ));
    behavior = behavior.child(switch_row(
        cx,
        "显示歌词翻译",
        "当前行下方显示翻译或下一行预览",
        if translation { SwitchState::On } else { SwitchState::Off },
        if state.primary != PrimaryMode::Lyrics { RowAvailability::Disabled } else { RowAvailability::Available },
        || {
            let now = !crate::playback_state::SHOW_TRANSLATION.load(Ordering::SeqCst);
            crate::playback_state::SHOW_TRANSLATION.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.show_translation = now);
        },
    ));
    behavior = behavior.child(switch_row(
        cx,
        "逐字扫描",
        "关闭后按整行变色（网易云 YRC 逐词源仍可用）",
        if word_scan { SwitchState::On } else { SwitchState::Off },
        if state.primary != PrimaryMode::Lyrics { RowAvailability::Disabled } else { RowAvailability::Available },
        || {
            let now = !crate::playback_state::WORD_SCAN_ON.load(Ordering::SeqCst);
            crate::playback_state::WORD_SCAN_ON.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.word_scan = now);
        },
    ));


    // 卡片：系统音频访问（本移植版无系统权限 API，按频谱模式显示状态）
    let spectrum_on = state.primary != PrimaryMode::Text
        && crate::config::peek(|c| c.spectrum_mode) > 0;
    let audio = gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(10.0))
            .border_1()
            .border_color(border_color())
            .bg(rgb(colors().card_bg))
            .shadow_sm()
            .child(card_title("系统音频访问", "系统音频捕获权限与频谱运行状态。"))
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(
                        gpui::div()
                            .text_size(px(11.0))
                            .text_color(rgb(colors().text_sub))
                            .child(crate::i18n::text(if spectrum_on {
                                "频谱默认关闭；启用后仅在需要显示时读取扬声器或耳机当前播放的声音。"
                            } else {
                                "频谱已关闭，不会读取系统播放声音。"
                            })),
                    )
                    .child(
                        gpui::div()
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .border_1()
                            .border_color(border_color())
                            .text_size(px(11.0))
                            .text_color(if spectrum_on {
                                rgb(0x22C55E)
                            } else {
                                rgb(colors().text_sub)
                            })
                            .child(crate::i18n::text(if spectrum_on {
                                "已启用频谱"
                            } else {
                                "未使用频谱"
                            })),
                    ),
            );
    col = col.child(gpui::div().flex().gap_3()
        .when(width.is_narrow(), |d| d.flex_col()).when(!width.is_narrow(), |d| d.flex_row())
        .child(gpui::div().flex_1().min_w_0().child(behavior))
        .child(gpui::div().flex_1().min_w_0().child(audio)));

    // 卡片：窗口显示
    let mut window_card = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .shadow_sm()
        .child(card_title("窗口显示", "歌词窗口的启动与空闲行为。"));
    window_card = window_card.child(switch_row(
        cx,
        "启动时显示歌词",
        "启动应用后自动显示歌词区域",
        if visible { SwitchState::On } else { SwitchState::Off },
        RowAvailability::Available,
        || {
            let now = !crate::playback_state::LYRICS_VISIBLE.load(Ordering::SeqCst);
            crate::playback_state::LYRICS_VISIBLE.store(now, Ordering::SeqCst);
            crate::config::with(true, |c| c.lyrics_visible = now);
        },
    ));
    window_card = window_card.child(switch_row(
        cx,
        "无播放时自动隐藏",
        "未检测到播放媒体时隐藏歌词区域；暂停播放不会隐藏",
        if state.hide_when_idle { SwitchState::On } else { SwitchState::Off },
        RowAvailability::Available,
        || {
            apply_ui_state(|s| s.hide_when_idle = !s.hide_when_idle);
        },
    ));
    col = col.child(window_card);

    col.into_any_element()
}

// ===== 歌词匹配页 =====

pub(crate) fn matching_page(cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let diag = crate::netease::MATCH_DIAG.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    let track = crate::netease::MATCH_STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    let mut col = gpui::div().flex().flex_col().gap(px(16.0));

    let mut card = gpui::div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.0))
        .border_1()
        .border_color(border_color())
        .bg(rgb(colors().card_bg))
        .shadow_sm()
        .child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(card_title(
                    "歌词匹配",
                    "查找当前 SMTC 歌曲的歌词候选，比较匹配分并选择结果。",
                ))
                .child(crate::settings::action_button_notify(
                    "查找歌词",
                    cx,
                    || {
                        crate::playback_state::REQUEST_DIAG.store(true, Ordering::SeqCst);
                    },
                )),
        );

    // 优先使用诊断结果（保留 score / variant），否则退回自动检索共享状态。
    let candidates = match &diag {
        Some(d) if !d.candidates.is_empty() => d.candidates.clone(),
        _ => track.candidates.clone(),
    };
    let title = if track.title.is_empty() {
        diag
            .as_ref()
            .map(|d| d.track.split(" - ").next().unwrap_or("").to_string())
            .unwrap_or_default()
    } else {
        track.title.clone()
    };
    let artist = if track.artist.is_empty() {
        diag
            .as_ref()
            .map(|d| {
                d.track
                    .split_once(" - ")
                    .map(|(_, a)| a.to_string())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    } else {
        track.artist
    };

    if candidates.is_empty() {
        card = card.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_3()
                .rounded(px(10.0))
                .border_1()
                .border_color(border_color())
                .bg(rgb(colors().card_bg))
                .shadow_sm()
                .child(
                    gpui::div()
                        .flex_none()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(rgb(0xA1A1AA)),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text("尚未查找。点击“查找歌词”查看当前歌曲的匹配结果。")),
                ),
        );
    } else {
        let current = if title.is_empty() {
            "未在播放".to_string()
        } else if artist.is_empty() {
            title.clone()
        } else {
            format!("{} - {}", title, artist)
        };
        card = card.child(
            gpui::div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(format!("当前曲目：{}", current))),
                )
                .child(
                    gpui::div()
                        .text_size(px(11.0))
                        .text_color(rgb(colors().text_sub))
                        .child(crate::i18n::text(format!("共 {} 个候选", candidates.len()))),
                ),
        );

        for cand in &candidates {
            let (t, a) = (title.clone(), artist.clone());
            let label = format!("{} - {}", cand.name, cand.artist);
            let cand_label = label.clone();
            let id = cand.id;
            let remember = crate::settings::action_button_notify("使用并记住", cx, move || {
                crate::config::with(false, |c| {
                    let key = crate::config::Config::override_key(&t, &a);
                    c.lyric_overrides.retain(|o| o.key != key);
                    c.lyric_overrides.push(crate::config::LyricOverride {
                        key,
                        song_id: id,
                        label: cand_label.clone(),
                    });
                });
                crate::playback_state::REFETCH.store(true, Ordering::SeqCst);
            });
            card = card.child(
                gpui::div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(border_color())
                    .bg(rgb(colors().card_bg))
                    .shadow_sm()
                    .child(
                        gpui::div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .child(gpui::div().text_size(px(12.0)).child(crate::i18n::text(label)))
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        gpui::div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(px(4.0))
                                            .bg(rgba(colors().selected_bg))
                                            .text_size(px(11.0))
                                            .text_color(rgb(0x22C55E))
                                            .child(crate::i18n::text(format!("{} 分", cand.score))),
                                    )
                                    .child(
                                        gpui::div()
                                            .text_size(px(11.0))
                                            .text_color(rgb(colors().text_sub))
                                            .child(cand.variant.clone()),
                                    ),
                            ),
                    )
                    .child(remember),
            );
        }

        if let Some(d) = &diag {
            card = card.child(
                gpui::div()
                    .text_size(px(11.0))
                    .text_color(rgb(colors().text_sub))
                    .child(crate::i18n::text(format!("最终结果：{}", d.source))),
            );
        }
    }
    col = col.child(card);

    col = col.child(
        gpui::div()
            .text_size(px(11.0))
            .text_color(rgb(colors().text_sub))
            .child(crate::i18n::text("本次匹配使用当前捕获的 SMTC 元数据，不会自动修改歌词缓存或设置；“使用并记住”会创建指定记录，清除歌词缓存时会一并删除。")),
    );

    // 已记住的匹配：与歌词自动匹配共用同一份 config 记录。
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
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(border_color())
                    .bg(rgb(colors().card_bg))
                    .shadow_sm()
                    .child(gpui::div().text_size(px(12.0)).child(o.label))
                    .child(crate::settings::action_button_notify("移除", cx, move || {
                        crate::config::with(false, |c| {
                            c.lyric_overrides.retain(|x| x.key != key);
                        });
                        crate::playback_state::REFETCH.store(true, Ordering::SeqCst);
                    })),
            );
        }
    }

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_to_rules_matches_spectrum_modes() {
        let s = state_from_mode(0, HideWhenIdle::KeepVisible);
        assert_eq!(s.primary, PrimaryMode::Lyrics);
        assert_eq!(spectrum_mode_for(&s), 0);

        let s = state_from_mode(1, HideWhenIdle::KeepVisible);
        assert_eq!(s.instrumental.kind, FallbackKind::Spectrum);
        assert_eq!(spectrum_mode_for(&s), 1);

        let s = state_from_mode(2, HideWhenIdle::KeepVisible);
        assert_eq!(s.not_found.kind, FallbackKind::Spectrum);
        assert_eq!(spectrum_mode_for(&s), 2);

        let s = state_from_mode(3, HideWhenIdle::KeepVisible);
        assert_eq!(s.primary, PrimaryMode::Spectrum);
        assert_eq!(spectrum_mode_for(&s), 3);
    }

    #[test]
    fn primary_text_disables_spectrum_and_rules_keep_own_settings() {
        let mut s = state_from_mode(2, HideWhenIdle::Hide);
        s.primary = PrimaryMode::Text;
        assert_eq!(spectrum_mode_for(&s), 0);
        // 切回歌词模式后原有替代规则仍保留。
        s.primary = PrimaryMode::Lyrics;
        assert_eq!(spectrum_mode_for(&s), 2);
        assert!(s.hide_when_idle);
    }
}
