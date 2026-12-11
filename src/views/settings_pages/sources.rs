//! Playback source identity, enabling and priority share the persisted model.
use crate::settings::SettingsInput;
use gpui_kit as gpui;
use gpui::component::{ActiveTheme, Disableable, Sizable};
use gpui::base::StyledExt;
use gpui::component::button::{Button, ButtonVariants};
use gpui::component::switch::Switch;
use gpui::{px, rgb, rgba, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Styled};
use crate::settings::SettingsWindow;
use super::{card_base, card_with};

fn source_name(key: &str) -> String {
    crate::config::peek(|c| c.custom_sources.get(key).cloned())
        .unwrap_or_else(|| crate::smtc::friendly_player_name(key))
}

/// 播放来源的启用状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceEnabled {
    Enabled,
    Disabled,
}

pub(crate) fn set_enabled(key: &str, enabled: SourceEnabled) {
    crate::config::with(false, |c| {
        c.materialize_sources();
        c.source_enabled.insert(key.to_string(), enabled == SourceEnabled::Enabled);
    });
}

fn move_source(key: &str, delta: i32) {
    crate::config::with(false, |c| {
        c.materialize_sources();
        crate::settings::reorder(&mut c.source_order, key, delta);
    });
}

pub(crate) fn add_source(app_id: &str, name: &str) -> bool {
    if app_id.trim().is_empty() || app_id.len() > 256 || app_id.chars().any(char::is_control)
        || name.chars().count() > 80 || name.chars().any(char::is_control)
        || crate::smtc::is_blocked_system_source(app_id)
        || crate::config::peek(|c| c.custom_sources.keys().any(|key| key.eq_ignore_ascii_case(app_id))) { return false; }
    let key = app_id.trim().to_string();
    let label = if name.trim().is_empty() { crate::smtc::friendly_player_name(&key) } else { name.trim().to_string() };
    crate::config::with(false, |c| {
        c.materialize_sources();
        if !c.source_order.iter().any(|v| v.eq_ignore_ascii_case(&key)) { c.source_order.push(key.clone()); }
        c.custom_sources.insert(key, label);
    });
    true
}

fn provider_controls(state: &SettingsWindow, key: Option<String>, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let prefs = key.as_ref().map(|key| crate::config::peek(|c| c.player_preferences(key))).unwrap_or_else(|| state.source_draft().clone());
    let mut list = gpui::div().v_flex().gap_2().child(crate::i18n::text("在线歌词源信任顺序"));
    for (index, preference) in prefs.providers.iter().enumerate() {
        let source = preference.source;
        let id = format!("provider-{:?}-{}", source, key.as_deref().unwrap_or("draft"));
        list = list.child(gpui::div().h_flex().gap_2()
            .child(Switch::new(SharedString::new(id.clone())).label(source.label()).checked(preference.enabled)
                .on_change({let key = key.clone(); cx.listener(move |state, on, _, cx| {
                    state.edit_source_preferences(key.as_deref(), |p| if let Some(entry) = p.providers.iter_mut().find(|p| p.source == source) {entry.enabled = *on;}); cx.notify();
                })}))
            .child(Button::new(SharedString::new(format!("{id}-up"))).label(crate::i18n::text("上移")).small().secondary().disabled(index == 0)
                .on_click({let key = key.clone(); cx.listener(move |state, _, _, cx| {
                    state.edit_source_preferences(key.as_deref(), |p| {if let Some(i) = p.providers.iter().position(|p| p.source == source) {if i > 0 {p.providers.swap(i, i-1);}}}); cx.notify();
                })}))
            .child(Button::new(SharedString::new(format!("{id}-down"))).label(crate::i18n::text("下移")).small().secondary().disabled(index + 1 >= prefs.providers.len())
                .on_click({let key = key.clone(); cx.listener(move |state, _, _, cx| {
                    state.edit_source_preferences(key.as_deref(), |p| {if let Some(i) = p.providers.iter().position(|p| p.source == source) {if i+1 < p.providers.len() {p.providers.swap(i, i+1);}}}); cx.notify();
                })})));
    }
    list.into_any_element()
}

pub(crate) fn import_icon(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    crate::icons::import_player_icon(&bytes)
}

fn icon_picker(key: Option<String>, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    Button::new(SharedString::new(format!("source-icon-{}", key.as_deref().unwrap_or("draft")))).label(crate::i18n::text("上传图标…"))
        .on_click(cx.listener(move |_, _, _, cx| {
            let key = key.clone();
            let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {files: true, directories: false, multiple: false, prompt: Some("选择 PNG、JPEG 或 WebP 图标（最多 128 KB）".into())});
            cx.spawn(async move |this, cx| {
                match receiver.await {
                    Ok(Ok(Some(paths))) => if let Some(path) = paths.first() {
                        let result = import_icon(path);
                        let _ = this.update(cx, |state, cx| {
                            let message = match result {
                                Ok(path) => {if let Some(key) = key {crate::config::with(false, |c| {c.player_icons.insert(key, path);});} else {state.set_source_icon(path);} "已更新图标。".into()},
                                Err(error) => error,
                            };
                            state.set_source_message(message); cx.notify();
                        });
                    },
                    Ok(Ok(None)) => {},
                    _ => {let _ = this.update(cx, |state, cx| {state.set_source_message("无法打开文件选择器。".into()); cx.notify();});}
                }
            }).detach();
        })).into_any_element()
}

fn save_directory(value: &str) -> Result<(), String> {
    let value = value.trim();
    if !value.is_empty() && !std::path::Path::new(value).is_dir() {
        return Err("文件夹不存在，请选择已有文件夹。".into());
    }
    crate::config::with(false, |c| c.local_lyrics_dir = (!value.is_empty()).then(|| value.to_string()));
    crate::settings::feedback(crate::netease::clear_cache());
    crate::playback_state::REFETCH.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

pub(crate) fn sources_page(this: &mut SettingsWindow, cx: &mut Context<SettingsWindow>) -> gpui::AnyElement {
    let cfg = crate::config::peek(Clone::clone);
    let order = cfg.effective_source_order();
    let keys = cfg.source_keys();
    let c = crate::settings::colors();
    let mut root = gpui::div().v_flex().gap(px(16.0)).w_full().min_w_0().text_size(px(12.0))
        .text_color(rgb(c.text_main))
        .on_key_down(cx.listener(|state, ev: &gpui::KeyDownEvent, _, cx| {
            if ev.keystroke.key.as_str() == "escape" {
                let mut changed = false;
                if state.source_add_open() { state.toggle_source_add(); changed = true; }
                if state.source_detail().is_some() { state.show_source_detail(None); changed = true; }
                if changed { cx.notify(); }
            }
        }));
    let mut players_card = card_with(
        "播放器",
        "播放中的播放器优先，再按顺序选择。仅识别已启用的来源；其他播放器可从媒体会话添加。",
        None,
    );
    let mut grid = gpui::div().flex().flex_wrap().gap_3().w_full().min_w_0().p(px(18.0));
    for key in keys {
        let on = order.iter().any(|v| v.eq_ignore_ascii_case(&key));
        let priority = cfg.source_keys();
        let index = priority.iter().position(|v| v.eq_ignore_ascii_case(&key));
        let is_custom = cfg.custom_sources.contains_key(&key);
        let name = source_name(&key);
        let icon = if let Some(path) = cfg.player_icons.get(&key) {
            gpui::img(std::path::PathBuf::from(path)).size_8().into_any_element()
        } else {gpui::img(crate::icons::player_icon_source(&key)).size_8().into_any_element()};
        let header = gpui::div().h_flex().gap_3().w_full().min_w_0().child(icon)
            .child(gpui::div().v_flex().flex_1().min_w_0().gap(px(2.0))
                .child(gpui::div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                .child(gpui::div().text_size(px(11.0)).text_color(rgb(c.text_sub))
                    .child(crate::i18n::text(if on {"已启用"} else {"已关闭"}))))
            .child(Switch::new(SharedString::new(format!("source-enable-{key}")))
                .accessibility_label(name).checked(on).on_change({let key = key.clone(); cx.listener(move |_, on, _, cx| {
                    set_enabled(&key, if *on { SourceEnabled::Enabled } else { SourceEnabled::Disabled }); cx.notify();
                })}));
        let mut row = gpui::div().h_flex().gap_2().flex_wrap()
            .child(Button::new(SharedString::new(format!("source-up-{key}"))).label(crate::i18n::text("上移")).small().secondary()
                .disabled(index.is_none_or(|i| i == 0)).on_click({let key = key.clone(); cx.listener(move |_, _, _, cx| {move_source(&key, -1); cx.notify();})}))
            .child(Button::new(SharedString::new(format!("source-down-{key}"))).label(crate::i18n::text("下移")).small().secondary()
                .disabled(index.is_none_or(|i| i + 1 >= priority.len())).on_click({let key = key.clone(); cx.listener(move |_, _, _, cx| {move_source(&key, 1); cx.notify();})}))
            .child(Button::new(SharedString::new(format!("source-detail-{key}"))).label(crate::i18n::text("设置…")).small().secondary().on_click({let key = key.clone(); cx.listener(move |state, _, window, cx| {
                let prefs = crate::config::peek(|c| c.player_preferences(&key));
                state.set_input(SettingsInput::SourceOffset, prefs.offset_ms.to_string(), window, cx);
                state.set_input(SettingsInput::SourceName, source_name(&key), window, cx);
                state.show_source_detail(Some(key.clone())); cx.notify();
            })}));
        if is_custom {
            row = row.child(Button::new(SharedString::new(format!("source-remove-{key}"))).label(crate::i18n::text("移除")).small().secondary()
                .on_click(cx.listener(move |state, _, _, cx| {
                    let old = crate::config::peek(Clone::clone);
                    crate::config::with(false, |c| {
                        c.materialize_sources();
                        c.source_order.retain(|v| !v.eq_ignore_ascii_case(&key)); c.custom_sources.remove(&key);
                        c.source_enabled.remove(&key); c.player_settings.remove(&key); c.player_icons.remove(&key);
                    });
                    state.remember_source_undo(old);
                    state.set_source_message("已移除播放器，可撤销。".into()); cx.notify();
                })));
        }
        grid = grid.child(gpui::div().v_flex().flex_1().min_w(px(230.0)).gap(px(10.0)).p(px(12.0)).min_h(px(82.0))
            .rounded(px(9.0)).border_1().border_color(rgba(c.card_border << 8 | 0xFF))
            .bg(rgb(c.bg)).child(header).child(row));
    }
    players_card = players_card.child(grid);
    if this.has_source_undo() {
        players_card = players_card.child(Button::new("undo-source-remove").label(crate::i18n::text("撤销移除")).on_click(cx.listener(|state, _, _, cx| {
            if let Some(old) = state.take_source_undo() {
                crate::config::with(false, |c| { c.source_order = old.source_order; c.source_order_custom = old.source_order_custom; c.custom_sources = old.custom_sources; c.source_enabled = old.source_enabled; c.player_settings = old.player_settings; c.player_icons = old.player_icons; });
                state.set_source_message("已恢复播放器。".into()); cx.notify();
            }
        })));
    }
    players_card = players_card.child(
        gpui::div().flex().flex_row().items_center().gap(px(8.0)).px(px(18.0)).pb(px(14.0))
            .child(Button::new("source-add-open").label(crate::i18n::text(if this.source_add_open() {"收起添加播放器"} else {"添加播放器…"}))
                .secondary()
                .on_click(cx.listener(|state, _, _, cx| {state.toggle_source_add(); cx.notify();}))),
    );
    root = root.child(players_card);
    if this.source_add_open() {
        let mut add_card = card_base().flex().flex_col().gap(px(12.0))
            .child(gpui::div().text_size(px(14.0)).font_weight(FontWeight::BOLD).text_color(rgb(c.text_main)).child(crate::i18n::text("添加播放器")));
        add_card = add_card.child(Switch::new("source-add-recognition").label(crate::i18n::text("播放器识别")).checked(this.source_recognition())
            .on_change(cx.listener(|state, on, _, cx| {state.set_source_recognition(if *on { crate::settings::SourceRecognition::Enabled } else { crate::settings::SourceRecognition::Disabled }); cx.notify();})))
            .child(icon_picker(None, cx)).child(provider_controls(this, None, cx));
        if let Some(path) = this.source_icon() {add_card = add_card.child(gpui::img(std::path::PathBuf::from(path)).size_8());}
        let sessions = crate::smtc::APP_IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        add_card = add_card.child(crate::i18n::text("选择正在运行的媒体会话，再设置显示名称。没有会话时，请先打开播放器并播放。"));
        for id in sessions.into_iter().filter(|id| !crate::smtc::is_blocked_system_source(id)) {
            let selected = this.source_selected() == Some(id.as_str());
            add_card = add_card.child(Button::new(SharedString::new(format!("source-session-{id}")))
                .label(format!("{}{} · {id}", if selected {"✓ "} else {""}, crate::smtc::friendly_player_name(&id)))
                .on_click(cx.listener(move |state, _, _, cx| {state.select_source(id.clone()); cx.notify();})));
        }
        add_card = add_card.child(this.input(SettingsInput::SourceName))
            .child(Button::new("source-add-confirm").label(crate::i18n::text("添加所选播放器")).disabled(this.source_selected().is_none())
                .on_click(cx.listener(|state, _, window, cx| {
                    if let Some(id) = state.source_selected().map(str::to_owned) {
                        if !crate::smtc::APP_IDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().any(|v| v == &id) {
                            state.set_source_message("该会话已结束，请重新选择。".into()); cx.notify(); return;
                        } else {state.set_source_message("无法添加：请选择有效且尚未添加的会话，名称最多 80 字。".into()); cx.notify();}
                        if add_source(&id, &state.input_value(SettingsInput::SourceName, cx)) {
                            crate::config::with(false, |c| {
                                c.source_enabled.insert(id.clone(), state.source_recognition());
                                c.player_settings.insert(id.clone(), state.source_draft().clone());
                                if let Some(icon) = state.take_source_icon() {c.player_icons.insert(id.clone(), icon);}
                            });
                            state.finish_source_add();
                            state.set_input(SettingsInput::SourceName, "", window, cx);
                            state.set_source_message("已添加，原有播放器与优先级已保留。".into()); cx.notify();
                        }
                    }
                })));
        root = root.child(add_card);
    }
    if let Some(key) = this.source_detail().map(str::to_owned) {
        let mut detail_card = card_base().flex().flex_col().gap(px(12.0))
            .child(gpui::div().text_size(px(14.0)).font_weight(FontWeight::BOLD).text_color(rgb(c.text_main)).child(crate::i18n::text(format!("{} · {}", crate::i18n::text("播放器设置"), source_name(&key)))));
        detail_card = detail_card
            .child(Switch::new("source-detail-recognition").label(crate::i18n::text("播放器识别")).checked(cfg.source_is_enabled(&key))
                .on_change({let key = key.clone(); cx.listener(move |_, on, _, cx| {set_enabled(&key, if *on { SourceEnabled::Enabled } else { SourceEnabled::Disabled }); cx.notify();})}))
            .child(crate::i18n::text("歌词同步偏移"))
            .child(this.input(SettingsInput::SourceOffset))
            .child(crate::i18n::text("正数提前、负数延后；范围 ±5000 ms，与单曲偏移相加。"))
            .child(Button::new("source-offset-save").label(crate::i18n::text("保存偏移")).on_click({let key = key.clone(); cx.listener(move |state, _, _, cx| {
                match state.input_value(SettingsInput::SourceOffset, cx).trim().parse::<i64>() {
                    Ok(value) if (-5000..=5000).contains(&value) => {
                        state.edit_source_preferences(Some(&key), |p| p.offset_ms = value);
                        state.set_source_message("播放器偏移已立即应用。".into());
                    },
                    _ => state.set_source_message("请输入 -5000 至 5000 之间的整数毫秒值。".into()),
                } cx.notify();
            })}))
            .child(Button::new("source-offset-reset").label(crate::i18n::text("恢复推荐偏移")).on_click({let key = key.clone(); cx.listener(move |state, _, window, cx| {
                state.edit_source_preferences(Some(&key), |p| p.offset_ms = 0);
                state.set_input(SettingsInput::SourceOffset, "0", window, cx); cx.notify();
            })}))
            .child(provider_controls(this, Some(key.clone()), cx));
        if cfg.custom_sources.contains_key(&key) {
            detail_card = detail_card.child(this.input(SettingsInput::SourceName)).child(Button::new("source-name-save").label(crate::i18n::text("保存名称")).on_click({let key = key.clone(); cx.listener(move |state, _, _, cx| {
                let name = state.input_value(SettingsInput::SourceName, cx).trim().to_string();
                if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
                    state.set_source_message("名称不能为空，最多 80 字，不能包含控制字符。".into());
                } else {crate::config::with(false, |c| {c.custom_sources.insert(key.clone(), name);}); state.set_source_message("已保存名称。".into());}
                cx.notify();
            })})).child(icon_picker(Some(key), cx));
        }
        detail_card = detail_card.child(Button::new("source-detail-close").label(crate::i18n::text("收起设置")).on_click(cx.listener(|state, _, _, cx| {state.show_source_detail(None); cx.notify();})));
        root = root.child(detail_card);
    }
    let mut bottom_card = card_base().flex().flex_col().gap(px(12.0))
        .child(gpui::div().text_size(px(14.0)).font_weight(FontWeight::BOLD).text_color(rgb(c.text_main)).child(crate::i18n::text("歌词匹配")))
        .child(crate::i18n::text("匹配记忆优先，本地歌词可单独启用；在线歌词按当前播放器的信任顺序选择。"))
        .child(Switch::new("source-enable-local").label(crate::i18n::text("启用本地歌词")).checked(cfg.enable_local_lyrics)
            .on_change(cx.listener(|_, on, _, cx| {crate::config::with(false, |c| c.enable_local_lyrics = *on); crate::playback_state::REFETCH.store(true, std::sync::atomic::Ordering::SeqCst); cx.notify();})))
        .child(Switch::new("source-search-fallback").label(crate::i18n::text("启用在线标题搜索兜底")).checked(cfg.search_fallback)
            .on_change(cx.listener(|_, on, _, cx| {crate::config::with(true, |c| c.search_fallback = *on); cx.notify();})))
        .child(Button::new("source-track-offset").label(crate::i18n::text("调整当前歌曲偏移…")).on_click(cx.listener(|state, _, window, cx| state.navigate(6, window, cx))))
        .child(gpui::div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(c.text_main)).child(crate::i18n::text("本地歌词文件夹")))
        .child(this.input(SettingsInput::SourceDirectory));
    bottom_card = bottom_card.child(gpui::div().h_flex().gap_2()
        .child(Button::new("source-dir-save").label(crate::i18n::text("保存文件夹")).on_click(cx.listener(|state, _, _, cx| {
            let message = match save_directory(&state.input_value(SettingsInput::SourceDirectory, cx)) {Ok(()) => "已保存本地歌词文件夹。".into(), Err(e) => e};
            state.set_source_message(message); cx.notify();
        })))
        .child(Button::new("source-dir-browse").label(crate::i18n::text("选择文件夹…")).on_click(cx.listener(|_, _, _, cx| {
            let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {files: false, directories: true, multiple: false, prompt: Some("选择本地歌词文件夹".into())});
            cx.spawn(async move |this, cx| {
                match receiver.await {
                    Ok(Ok(Some(paths))) => if let Some(path) = paths.first() {
                        let value = path.display().to_string();
                        let message = match save_directory(&value) {Ok(()) => "已保存本地歌词文件夹。".to_string(), Err(e) => e};
                        let _ = this.update_in(cx, |state, window, cx| {
                            state.set_input(SettingsInput::SourceDirectory, value, window, cx); state.set_source_message(message); cx.notify();
                        });
                    },
                    Ok(Ok(None)) => {},
                    _ => {let _ = this.update(cx, |state, cx| {state.set_source_message("无法打开文件夹选择器，请手动输入路径。".into()); cx.notify();});}
                }
            }).detach();
        }))));
    root = root.child(bottom_card);
    if !this.source_message().is_empty() {root = root.child(crate::i18n::text(this.source_message()));}
    root.text_color(cx.theme().foreground).into_any_element()
}

pub(crate) fn player_compat_page() -> gpui::AnyElement {
    gpui::div().v_flex().gap_3().py_4()
        .child(crate::i18n::text("播放器兼容"))
        .child(crate::i18n::text("播放器需提供 Windows SMTC 媒体信息。网易云音乐可安装 InfLink-rs，foobar2000 可安装 foo_mediacontrol。"))
        .child(crate::i18n::text("在播放源页启用播放器并调整顺序；自定义播放器请从检测到的真实会话添加。"))
        .child(crate::i18n::text("歌词不同步时，在单曲偏移页调整当前歌曲。正数提前，负数延后。"))
        .into_any_element()
}
