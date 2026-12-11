//! In-app changelog dialog for the About page, laid out after Argus's release
//! notes reader: releases with their version and date, changes grouped under
//! colored section tags, newest first.

use std::rc::Rc;

use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px, rgb, rgba,
};

use crate::settings::ToolColors;

#[derive(Clone, Debug, Default)]
struct Release {
    version: String,
    date: String,
    groups: Vec<Group>,
}

#[derive(Clone, Debug, Default)]
struct Group {
    title: String,
    items: Vec<String>,
}

/// Parse the project CHANGELOG into releases, newest first. Only released
/// sections (`## [vX.Y.Z] - date`) are read; the live `[Unreleased]` block is
/// deliberately left out of the About dialog.
fn parse(markdown: &str) -> Vec<Release> {
    let mut releases = Vec::new();
    let mut release: Option<Release> = None;
    let mut group: Option<Group> = None;

    fn flush_group(release: &mut Option<Release>, group: &mut Option<Group>) {
        if let (Some(release), Some(group)) = (release.as_mut(), group.take()) {
            if !group.items.is_empty() {
                release.groups.push(group);
            }
        }
    }
    fn flush_release(releases: &mut Vec<Release>, release: &mut Option<Release>) {
        if let Some(release) = release.take() {
            if !release.groups.is_empty() {
                releases.push(release);
            }
        }
    }

    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## [") {
            flush_group(&mut release, &mut group);
            flush_release(&mut releases, &mut release);
            if let Some((version, date)) = heading.split_once("] - ") {
                release = Some(Release {
                    version: version.trim().to_string(),
                    date: date.trim().to_string(),
                    groups: Vec::new(),
                });
            }
        } else if let Some(title) = trimmed.strip_prefix("### ") {
            if release.is_some() {
                flush_group(&mut release, &mut group);
                group = Some(Group {
                    title: title.trim().to_string(),
                    items: Vec::new(),
                });
            }
        } else if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some(group) = group.as_mut() {
                group.items.push(plain(item));
            }
        } else if !trimmed.is_empty() {
            // A wrapped changelog bullet continues on the following line.
            if let Some(group) = group.as_mut() {
                if let Some(item) = group.items.last_mut() {
                    item.push(' ');
                    item.push_str(&plain(trimmed));
                }
            }
        }
    }
    flush_group(&mut release, &mut group);
    flush_release(&mut releases, &mut release);
    releases
}

/// Keep changelog text readable without a Markdown renderer.
fn plain(text: &str) -> String {
    text.replace('`', "").replace("**", "")
}

fn group_color(title: &str, c: ToolColors) -> u32 {
    if title.contains("新增") {
        0x15803D
    } else if title.contains("修复") {
        0xB45309
    } else if title.contains("优化") {
        0x1D4ED8
    } else {
        c.text_sub
    }
}

fn group_tag(group: &Group, c: ToolColors) -> AnyElement {
    let color = group_color(&group.title, c);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(rgba((color << 8) | 0x18))
                .text_color(rgb(color))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::i18n::text(group.title.clone())),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(c.text_sub))
                .child(crate::i18n::text(format!("{} 项", group.items.len()))),
        )
        .into_any_element()
}

fn change_row(item: &str, c: ToolColors) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .child(
            div()
                .flex_none()
                .mt(px(7.0))
                .w(px(4.0))
                .h(px(4.0))
                .rounded_full()
                .bg(rgb(c.text_sub)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(rgb(c.text_main))
                .child(item.to_owned()),
        )
        .into_any_element()
}

/// 发布卡片是否为最新版。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReleaseRecency {
    Latest,
    Previous,
}

fn release_card(release: &Release, recency: ReleaseRecency, c: ToolColors) -> AnyElement {
    let mut body = div().flex().flex_col().gap(px(10.0));
    for group in &release.groups {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(group_tag(group, c))
                .children(group.items.iter().map(|item| change_row(item, c))),
        );
    }
    let mut version_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::BOLD)
                .child(release.version.clone()),
        );
    if recency == ReleaseRecency::Latest {
        version_row = version_row.child(
            div()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(rgba(c.toggle_on << 8 | 0x18))
                .text_color(rgb(c.toggle_on))
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::i18n::text("最新")),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .p(px(14.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(c.card_border << 8 | 0xFF))
        .bg(rgba(c.sidebar_item_hover))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(version_row)
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(release.date.clone()),
                ),
        )
        .child(body)
        .into_any_element()
}

/// Open the changelog inside the settings window, styled like the rest of the
/// About page. `github_url` is used for the "open the full record" link.
pub(super) fn open(
    window: &mut Window,
    cx: &mut App,
    github_url: String,
    c: ToolColors,
) {
    let releases = Rc::new(parse(include_str!("../../../CHANGELOG.md")));
    if releases.is_empty() {
        return;
    }
    // gpui-component renders the dialog layer with its own theme global; keep
    // it on the same light/dark choice as the settings window.
    crate::settings::sync_component_theme(cx);
    let latest = releases.first().map(|release| release.version.clone());
    window.open_dialog(cx, move |dialog, _, _| {
        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .pb(px(2.0))
            .font_family(crate::fonts::FAMILY);
        content = content.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(c.text_sub))
                        .child(crate::i18n::text("按版本查看最近的变化。")),
                )
                .child(
                    div()
                        .id("changelog-github-link")
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(rgb(c.toggle_on))
                        .child(crate::i18n::text("在 GitHub 查看完整记录 ↗"))
                        .on_click({
                            let url = github_url.clone();
                            move |_, _, cx| cx.open_url(&url)
                        }),
                ),
        );
        for (index, release) in releases.iter().enumerate() {
            content = content.child(release_card(
                release,
                if latest.as_deref() == Some(release.version.as_str()) && index == 0 { ReleaseRecency::Latest } else { ReleaseRecency::Previous },
                c,
            ));
        }
        // 组件自带的关闭按钮在浅色主题悬停时用 accent_foreground（白色），
        // 落在浅底上会「消失」；改成自绘的 X，颜色跟随页面配色。
        let close = div()
            .id("changelog-close")
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .w(px(32.0))
            .h(px(32.0))
            .rounded(px(6.0))
            .text_color(rgb(c.text_sub))
            .hover(|style| style.bg(rgba(c.sidebar_item_hover)).text_color(rgb(c.text_main)))
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(13.0))
                    .child("✕"),
            )
            .on_click(|_, window, cx| window.close_dialog(cx));
        dialog
            .close_button(false)
            .title(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .w_full()
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(c.text_main))
                            .child(crate::i18n::text("更新日志")),
                    )
                    .child(close),
            )
            .w(px(620.0))
            .max_w(px(720.0))
            .bg(rgb(c.bg))
            .border_color(rgba(c.card_border << 8 | 0xFF))
            .text_color(rgb(c.text_main))
            .font_family(crate::fonts::FAMILY)
            .button_props(DialogButtonProps::default().ok_text(crate::i18n::text("关闭")))
            .child(content)
    });
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_released_sections_newest_first() {
        let releases = parse(
            "# 更新日志\n\n## [Unreleased]\n\n### 修复\n\n- 未发布内容\n\n## [v1.2.3] - 2026-01-02\n\n### 新增\n\n- **新功能**：可以用了。\n\n### 修复\n\n- 修了一个问题。\n\n## [v1.2.2] - 2026-01-01\n\n### 优化\n\n- 更快。\n",
        );
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].version, "v1.2.3");
        assert_eq!(releases[0].date, "2026-01-02");
        assert_eq!(releases[0].groups[0].title, "新增");
        assert_eq!(releases[0].groups[0].items[0], "新功能：可以用了。");
        assert_eq!(releases[1].version, "v1.2.2");
    }
}
