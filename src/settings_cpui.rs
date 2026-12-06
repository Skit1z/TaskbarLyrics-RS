//! CPUI 设置窗口：布局、配色、16 页结构与交互动画与 GPUI 版保持一致，独立进程运行。
//! 通过主程序菜单/托盘的「设置」入口按 settings_backend 选择启动。

use std::time::{Duration, Instant};

use cpui::{App, Color, Edges, Motion, Options, Rect, Sizing, Theme, Ui};
use serde_json::Value;

use crate::config::{resolve_tool_window_theme, ToolTheme};
use crate::motion::ease_out_cubic;
use crate::performance::{ProcessMonitor, ProcessSample};
use crate::settings::{subtitle_for, system_reduces_motion, system_uses_light_theme};

const SIDEBAR_W: f32 = 220.0;
const COMPACT_SIDEBAR_W: f32 = 68.0;
const SIDEBAR_COLLAPSE_WIDTH: f32 = 800.0;
const SIDEBAR_EXPAND_WIDTH: f32 = 816.0;
const PAGE_ENTER: Duration = Duration::from_millis(220);
const TITLE_OUT: Duration = Duration::from_millis(100);
const TITLE_IN: Duration = Duration::from_millis(160);

const PAGES: [&str; 16] = [
    "开始使用", "播放源", "歌词", "显示与外观", "常规", "快捷键", "单曲偏移",
    "高级", "歌词匹配", "关于", "播放器兼容", "文字与颜色", "主题与色板",
    "频谱调参", "显示器", "性能",
];

const SIDEBAR_PAGES: [usize; 11] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 15, 9];

const PLAYERS: [(&str, &str); 8] = [
    ("QQMusic", "QQ 音乐"),
    ("Netease", "网易云音乐"),
    ("Kugou", "酷狗音乐"),
    ("Spotify", "Spotify"),
    ("AppleMusic", "Apple Music"),
    ("SodaMusic", "汽水音乐"),
    ("Foobar2000", "foobar2000"),
    ("Browser", "浏览器标签页"),
];

fn auto_compact_sidebar(width: f32, was_compact: bool) -> bool {
    width < if was_compact {
        SIDEBAR_EXPAND_WIDTH
    } else {
        SIDEBAR_COLLAPSE_WIDTH
    }
}

#[derive(Clone, Copy)]
struct PageMotion {
    started: Instant,
    from_title: usize,
    from_title_opacity: f32,
    from_body_opacity: f32,
    offset: f32,
}

impl PageMotion {
    fn title(&self, now: Instant, page: usize) -> (usize, f32) {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < TITLE_OUT {
            (
                self.from_title,
                self.from_title_opacity * (1.0 - elapsed.as_secs_f32() / TITLE_OUT.as_secs_f32()),
            )
        } else {
            (
                page,
                ease_out_cubic((elapsed - TITLE_OUT).as_secs_f32() / TITLE_IN.as_secs_f32()),
            )
        }
    }

    fn body(&self, now: Instant) -> (f32, f32) {
        let progress = ease_out_cubic(
            now.saturating_duration_since(self.started).as_secs_f32() / PAGE_ENTER.as_secs_f32(),
        );
        (
            self.offset * (1.0 - progress),
            self.from_body_opacity + (1.0 - self.from_body_opacity) * progress,
        )
    }
}

struct Settings {
    config: Value,
    page: usize,
    sidebar_collapsed: bool,
    sidebar_auto_compact: Option<bool>,
    page_motion: Option<PageMotion>,
    confirm_reset: bool,
    offset_filter: String,
    status: String,
    perf_monitor: ProcessMonitor,
    last_sample: Option<Instant>,
}

impl Settings {
    fn new() -> Self {
        let config = std::fs::read(config_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        let parent_pid = parse_parent_pid();
        Self {
            config,
            page: 3, // 与 GPUI 版一致，默认落在「显示与外观」
            sidebar_collapsed: false,
            sidebar_auto_compact: None,
            page_motion: None,
            confirm_reset: false,
            offset_filter: String::new(),
            status: String::new(),
            perf_monitor: ProcessMonitor::new(parent_pid),
            last_sample: None,
        }
    }

    fn navigate(&mut self, page: usize) {
        if self.page == page {
            return;
        }
        let reduce_motion = system_reduces_motion();
        let now = Instant::now();
        self.page_motion = if reduce_motion {
            None
        } else {
            let (from_title, from_title_opacity) = self
                .page_motion
                .as_ref()
                .map_or((self.page, 1.0), |motion| motion.title(now, self.page));
            let direction = if page > self.page { 1.0 } else { -1.0 };
            let (offset, from_body_opacity) = self
                .page_motion
                .as_ref()
                .filter(|motion| now.saturating_duration_since(motion.started) < PAGE_ENTER)
                .map_or((28.0 * direction, 0.85), |motion| motion.body(now));
            Some(PageMotion {
                started: now,
                from_title,
                from_title_opacity,
                from_body_opacity,
                offset,
            })
        };
        self.page = page;
        if page == 15 {
            self.perf_monitor.sample();
            self.last_sample = Some(now);
        }
    }

    fn save(&mut self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = match serde_json::to_vec_pretty(&self.config) {
            Ok(t) => t,
            Err(e) => {
                self.status = e.to_string();
                return;
            }
        };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            self.status = "已保存".into();
        } else {
            self.status = "保存失败".into();
        }
    }

    fn b(&self, key: &str) -> bool {
        get(&self.config, key).and_then(Value::as_bool).unwrap_or(false)
    }
    fn b_or(&self, key: &str, default: bool) -> bool {
        get(&self.config, key).and_then(Value::as_bool).unwrap_or(default)
    }
    fn i(&self, key: &str) -> i64 {
        get(&self.config, key).and_then(Value::as_i64).unwrap_or(0)
    }
    fn i_or(&self, key: &str, default: i64) -> i64 {
        get(&self.config, key).and_then(Value::as_i64).unwrap_or(default)
    }
    fn f(&self, key: &str) -> f64 {
        get(&self.config, key).and_then(Value::as_f64).unwrap_or(0.0)
    }
    fn f_or(&self, key: &str, default: f64) -> f64 {
        get(&self.config, key).and_then(Value::as_f64).unwrap_or(default)
    }
    fn s(&self, key: &str) -> String {
        get(&self.config, key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn set(&mut self, key: &str, value: Value) {
        set(&mut self.config, key, value);
        self.save();
    }

    fn theme(&self) -> Theme {
        let pref = self.s("tool_window_theme");
        let dark = resolve_tool_window_theme(&pref, system_uses_light_theme()) == ToolTheme::Dark;
        let mut t = if dark { Theme::dark() } else { Theme::light() };
        if dark {
            t.background = Color::hex(0x18181B);
            t.surface = Color::hex(0x232323);
            t.border = Color::hex(0x333333);
            t.border_strong = Color::hex(0x3F3F46);
            t.foreground = Color::hex(0xF4F4F5);
            t.muted_foreground = Color::hex(0xA1A1AA);
            t.accent = Color::hex(0x2563EB);
            t.muted = Color::hex(0x2A2A2D);
        } else {
            t.background = Color::hex(0xFFFFFF);
            t.surface = Color::hex(0xF7F7F7);
            t.border = Color::hex(0xE4E4E4);
            t.border_strong = Color::hex(0xD4D4D8);
            t.foreground = Color::hex(0x1A1A1A);
            t.muted_foreground = Color::hex(0x8A8A8A);
            t.accent = Color::hex(0x2B7BD3);
            t.muted = Color::hex(0xEFEFEF);
        }
        t.radius_sm = 6.0;
        t.radius = 6.0;
        t.radius_lg = 8.0;
        if system_reduces_motion() {
            t.motion = 0.0;
        }
        t
    }

    fn row_switch(&mut self, ui: &mut Ui<'_>, key: &str, title: &str, desc: &str, default: bool) {
        let mut value = self.b_or(key, default);
        let mut changed = false;
        setting_row(ui, title, desc, |ui| {
            changed = ui.switch(&mut value, "").changed();
        });
        if changed {
            self.set(key, Value::Bool(value));
        }
    }

    fn row_slider_i(&mut self, ui: &mut Ui<'_>, key: &str, title: &str, desc: &str, min: i64, max: i64, default: i64, unit: &str) {
        let mut value = self.i_or(key, default).clamp(min, max);
        let mut changed = false;
        setting_row(ui, title, desc, |ui| {
            ui.row().gap(8).children(|ui| {
                ui.column().w(160.0).children(|ui| {
                    changed = ui.slider(&mut value, min..=max).changed();
                });
                ui.text(format_args!("{value}{unit}")).muted();
            });
        });
        if changed {
            self.set(key, Value::from(value));
        }
    }

    fn row_slider_f(&mut self, ui: &mut Ui<'_>, key: &str, title: &str, desc: &str, min: f64, max: f64, default: f64) {
        let mut value = self.f_or(key, default).clamp(min, max);
        let mut changed = false;
        setting_row(ui, title, desc, |ui| {
            ui.row().gap(8).children(|ui| {
                ui.column().w(160.0).children(|ui| {
                    changed = ui.slider(&mut value, min..=max).changed();
                });
                ui.text(format_args!("{value:.2}")).muted();
            });
        });
        if changed {
            self.set(key, Value::from(value));
        }
    }

    fn row_segments(&mut self, ui: &mut Ui<'_>, key: &str, title: &str, desc: &str, values: &[(&str, &str)], default: &str) {
        let current = self.s(key);
        let active = if current.is_empty() { default.to_string() } else { current };
        let mut next: Option<&str> = None;
        setting_row(ui, title, desc, |ui| {
            ui.row().gap(4).children(|ui| {
                for &(val, label) in values {
                    let selected = active.eq_ignore_ascii_case(val);
                    let btn = if selected {
                        ui.button(label).primary()
                    } else {
                        ui.button(label).outline()
                    };
                    if btn.clicked() {
                        next = Some(val);
                    }
                }
            });
        });
        if let Some(val) = next {
            self.set(key, Value::from(val));
        }
    }

    fn row_select(&mut self, ui: &mut Ui<'_>, key: &str, title: &str, desc: &str, values: &[(&str, &str)]) {
        let current = self.s(key);
        let mut selected = values
            .iter()
            .find(|(v, _)| *v == current)
            .map(|(v, _)| *v)
            .unwrap_or(values[0].0);
        let mut changed = false;
        setting_row(ui, title, desc, |ui| {
            ui.column().w(180.0).children(|ui| {
                changed = ui.select(&mut selected, values).changed();
            });
        });
        if changed {
            self.set(key, Value::from(selected));
        }
    }
}

fn parse_parent_pid() -> Option<u32> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--parent-pid" {
            return args.next().and_then(|v| v.parse::<u32>().ok());
        }
    }
    None
}

fn config_path() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics-rs").join("config.json")
}

fn get<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    let mut cur = root;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn set(root: &mut Value, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    let mut cur = root;
    for part in &parts[..parts.len() - 1] {
        if !cur.get(part).is_some_and(Value::is_object) {
            cur[*part] = Value::Object(Default::default());
        }
        cur = cur.get_mut(*part).unwrap();
    }
    cur[parts[parts.len() - 1]] = value;
}

fn setting_card(ui: &mut Ui<'_>, title: &str, desc: &str, body: impl FnOnce(&mut Ui<'_>)) {
    ui.column().p(16).bordered().rounded_md().bg_surface().gap(10).w_fill().children(|ui| {
        ui.column().gap(2).children(|ui| {
            ui.text(title);
            if !desc.is_empty() {
                ui.text(desc).muted();
            }
        });
        ui.separator();
        body(ui);
    });
}

fn setting_row(ui: &mut Ui<'_>, title: &str, desc: &str, control: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().gap(12).children(|ui| {
        ui.column().fill().gap(2).children(|ui| {
            ui.text(title);
            if !desc.is_empty() {
                ui.text(desc).muted();
            }
        });
        control(ui);
    });
}

fn nav_glyph(ui: &mut Ui<'_>, index: usize, active: bool) {
    ui.canvas(16, 16).paint(move |p| {
        let color = if active {
            p.theme().foreground
        } else {
            p.theme().muted_foreground
        };
        match index {
            0 => {
                p.line((5.0, 3.5), (12.5, 8.0), 1.6, color);
                p.line((12.5, 8.0), (5.0, 12.5), 1.6, color);
                p.line((5.0, 12.5), (5.0, 3.5), 1.6, color);
            }
            1 => {
                p.line((4.0, 3.0), (4.0, 13.0), 1.6, color);
                p.line((7.0, 5.0), (13.0, 5.0), 1.6, color);
                p.line((7.0, 8.0), (13.0, 8.0), 1.6, color);
                p.line((7.0, 11.0), (11.0, 11.0), 1.6, color);
            }
            2 => {
                p.line((3.0, 4.5), (10.0, 4.5), 1.6, color);
                p.line((3.0, 8.0), (13.0, 8.0), 1.6, color);
                p.line((3.0, 11.5), (11.0, 11.5), 1.6, color);
            }
            3 => {
                p.rounded(Rect::new(2.5, 3.0, 11.0, 7.5), 1.5, color);
                p.line((6.0, 13.0), (10.0, 13.0), 1.6, color);
            }
            4 => p.circle((8.0, 8.0), 4.5, 1.6, color),
            5 => {
                p.line((3.0, 5.0), (13.0, 5.0), 1.5, color);
                p.line((3.0, 8.0), (13.0, 8.0), 1.5, color);
                p.line((3.0, 11.0), (9.0, 11.0), 1.5, color);
            }
            6 => {
                p.line((3.0, 5.0), (10.0, 5.0), 1.6, color);
                p.line((3.0, 9.0), (13.0, 9.0), 1.6, color);
                p.line((11.0, 11.0), (11.0, 14.0), 1.6, color);
                p.line((9.5, 12.5), (12.5, 12.5), 1.6, color);
            }
            7 => {
                p.line((9.5, 3.0), (6.5, 13.0), 1.6, color);
                p.line((5.0, 5.5), (2.5, 8.0), 1.6, color);
                p.line((2.5, 8.0), (5.0, 10.5), 1.6, color);
                p.line((11.0, 5.5), (13.5, 8.0), 1.6, color);
                p.line((13.5, 8.0), (11.0, 10.5), 1.6, color);
            }
            8 => {
                p.circle((10.5, 10.5), 2.5, 1.5, color);
                p.line((3.0, 5.0), (12.0, 5.0), 1.6, color);
                p.line((3.0, 8.5), (7.5, 8.5), 1.6, color);
            }
            15 => {
                p.line((2.0, 8.5), (5.0, 8.5), 1.6, color);
                p.line((5.0, 8.5), (7.0, 3.5), 1.6, color);
                p.line((7.0, 3.5), (9.5, 12.5), 1.6, color);
                p.line((9.5, 12.5), (11.5, 8.5), 1.6, color);
                p.line((11.5, 8.5), (14.0, 8.5), 1.6, color);
            }
            _ => {
                p.circle((8.0, 8.0), 5.5, 1.6, color);
                p.line((8.0, 7.0), (8.0, 11.5), 1.6, color);
            }
        }
    });
}

impl App for Settings {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let now = Instant::now();
        // 仅在切换到「性能」页时每秒采样并请求重绘，其他页面保持零轮询开销。
        if self.page == 15 {
            let due = self
                .last_sample
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if due {
                self.perf_monitor.sample();
                self.last_sample = Some(now);
            }
            ui.request_repaint_after(Duration::from_secs(1));
        }

        let theme = self.theme();
        let reduce_motion = system_reduces_motion();
        let viewport_w = ui.window_size().0;
        let auto_compact = auto_compact_sidebar(viewport_w, self.sidebar_auto_compact.unwrap_or(false));
        let compact = self.sidebar_collapsed || auto_compact;
        self.sidebar_auto_compact = Some(auto_compact);

        let sidebar_motion = if reduce_motion { Motion::new(0.0) } else { Motion::new(0.22).ease_out() };
        let label_motion = if reduce_motion { Motion::new(0.0) } else { Motion::new(0.13).linear() };
        let sidebar_w = ui.animate_with("sidebar_w", if compact { COMPACT_SIDEBAR_W } else { SIDEBAR_W }, sidebar_motion);
        let label_opacity = ui.animate_with("sidebar_labels", if compact { 0.0 } else { 1.0 }, label_motion);
        let show_labels = label_opacity > 0.01 || !compact;

        if self.page_motion.as_ref().is_some_and(|motion| {
            reduce_motion || now.saturating_duration_since(motion.started) >= TITLE_OUT + TITLE_IN
        }) {
            self.page_motion = None;
        }
        let (title_page, title_opacity) = self
            .page_motion
            .as_ref()
            .map_or((self.page, 1.0), |motion| motion.title(now, self.page));
        let (body_offset, body_opacity) = self
            .page_motion
            .as_ref()
            .map_or((0.0, 1.0), |motion| motion.body(now));
        if self.page_motion.is_some() {
            ui.request_repaint();
        }

        ui.with_theme(theme, |ui| {
            ui.row().fill().children(|ui| {
                // ===== 侧边栏（与 GPUI 一致：220 -> 68 折叠动画） =====
                ui.column().w(sidebar_w).p(12).gap(4).children(|ui| {
                    ui.row().gap(10).px(6).py(6).children(|ui| {
                        ui.canvas(30, 30).paint(|p| {
                            let accent = p.theme().accent;
                            p.rounded(Rect::new(0.0, 0.0, 30.0, 30.0), 8.0, accent);
                        });
                        if show_labels {
                            ui.column().opacity(label_opacity).children(|ui| {
                                ui.text("TaskbarLyrics");
                                ui.text("桌面歌词工具").muted();
                            });
                        }
                    });
                    ui.separator();

                    for index in SIDEBAR_PAGES {
                        let name = PAGES[index];
                        let active = index == self.page;
                        let mut page = self.page;
                        ui.row().gap(8).w_fill().children(|ui| {
                            nav_glyph(ui, index, active);
                            if show_labels {
                                ui.column().fill().opacity(label_opacity).children(|ui| {
                                    if ui.sidebar_item(&mut page, index, name).clicked() {
                                        self.navigate(page);
                                    }
                                });
                            } else if ui.sidebar_item(&mut page, index, "").clicked() {
                                self.navigate(page);
                            }
                        });
                    }

                    ui.column().fill().children(|_| {});

                    if !self.confirm_reset {
                        if ui.button(if show_labels { "⟳ 恢复默认" } else { "⟳" }).outline().clicked() {
                            self.confirm_reset = true;
                        }
                    } else {
                        ui.row().gap(4).children(|ui| {
                            if ui.button("确认重置").danger().clicked() {
                                self.config = serde_json::json!({});
                                self.save();
                                self.confirm_reset = false;
                                self.status = "已恢复默认设置".into();
                            }
                            if ui.button("取消").ghost().clicked() {
                                self.confirm_reset = false;
                            }
                        });
                    }
                    if ui.button(if compact { "›" } else { "‹ 收起侧栏" }).ghost().clicked() {
                        if !auto_compact {
                            self.sidebar_collapsed = !self.sidebar_collapsed;
                        }
                    }
                    if show_labels && !self.status.is_empty() {
                        ui.text(&self.status).muted();
                    }
                });

                // ===== 主内容区（固定页头 + 可滚动内容 + 切页滑入/淡入动画） =====
                ui.column().fill().children(|ui| {
                    let page_title = PAGES.get(title_page).copied().unwrap_or("设置");
                    ui.row().w_fill().px(24).py(16).gap(12).children(|ui| {
                        ui.column().fill().gap(2).opacity(title_opacity).children(|ui| {
                            ui.heading(page_title);
                            ui.text(subtitle_for(title_page)).muted();
                        });
                        if (10..=14).contains(&self.page) {
                            let back_to = match self.page {
                                10 => 1,
                                _ => 3,
                            };
                            if ui.button("← 返回").outline().clicked() {
                                self.navigate(back_to);
                            }
                        }
                    });
                    ui.separator();

                    ui.scroll().fill().children(|ui| {
                        let pad = Edges {
                            top: 20.0,
                            right: 24.0 + (-body_offset).max(0.0),
                            bottom: 24.0,
                            left: 24.0 + body_offset.max(0.0),
                        };
                        ui.column().padding(pad).gap(12).opacity(body_opacity).w_fill().children(|ui| {
                            match self.page {
                                0 => self.onboarding(ui),
                                1 => self.sources(ui),
                                2 => self.lyrics(ui),
                                3 => self.appearance(ui),
                                4 => self.general(ui),
                                5 => self.hotkeys(ui),
                                6 => self.offsets(ui),
                                7 => self.advanced(ui),
                                8 => self.matching(ui),
                                9 => self.about(ui),
                                10 => self.player_compat(ui),
                                11 => self.typography(ui),
                                12 => self.theme_page(ui),
                                13 => self.spectrum(ui),
                                14 => self.displays(ui),
                                15 => self.performance(ui),
                                _ => {}
                            }
                        });
                    });
                });
            });
        });
    }
}

impl Settings {
    fn onboarding(&mut self, ui: &mut Ui<'_>) {
        ui.alert("网易云音乐建议安装 inflink-rs 插件以获得完整进度与歌曲 ID。");
        setting_card(ui, "选择常用播放器", "配置对应播放器的媒体识别与歌词获取方式。", |ui| {
            for (_, name) in PLAYERS {
                ui.text(name);
            }
            ui.row().gap(8).children(|ui| {
                if ui.button("前往播放源设置 →").primary().clicked() {
                    self.navigate(1);
                }
                if ui.button("前往显示与外观 →").outline().clicked() {
                    self.navigate(3);
                }
            });
        });
    }

    fn sources(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "媒体播放器来源", "启用或禁用指定播放器的 SMTC 会话识别。", |ui| {
            for (key, name) in PLAYERS {
                let path = format!("source_enabled.{key}");
                self.row_switch(ui, &path, name, "", key != "Browser");
            }
            if ui.button("查看播放器兼容详情 →").outline().clicked() {
                self.navigate(10);
            }
        });
        setting_card(ui, "本地与在线兜底", "调整本地歌词目录与在线搜索兜底策略。", |ui| {
            self.row_switch(ui, "enable_local_lyrics", "优先使用本地歌词", "自动扫描旁置或指定目录中的 LRC/QRC/KRC。", true);
            self.row_switch(ui, "search_fallback", "网易云标题搜索兜底", "无精确歌曲 ID 时按歌名和歌手检索。", true);
            let mut dir = self.s("local_lyrics_dir");
            let mut changed = false;
            setting_row(ui, "本地歌词目录", "留空使用默认歌词目录。", |ui| {
                ui.column().w(240.0).children(|ui| {
                    changed = ui.text_input(&mut dir).placeholder("本地歌词目录").changed();
                });
            });
            if changed {
                self.set("local_lyrics_dir", if dir.is_empty() { Value::Null } else { Value::from(dir) });
            }
        });
    }

    fn lyrics(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "歌词显示与同步", "控制歌词可见性、翻译、逐字扫描与全局时间偏移。", |ui| {
            self.row_switch(ui, "lyrics_visible", "显示歌词", "总开关，隐藏或显示桌面歌词。", true);
            self.row_switch(ui, "show_translation", "显示翻译", "双行模式下显示译文或下一句歌词。", true);
            self.row_switch(ui, "word_scan", "逐字扫描", "启用逐字卡拉 OK 羽化高亮。", true);
            self.row_switch(ui, "single_line", "单行模式", "仅显示当前正在演唱的一行歌词。", false);
            self.row_slider_i(ui, "offset_ms", "全局时间偏移", "正数提前，负数延后。", -5000, 5000, 0, " ms");
            if ui.button("打开歌词匹配管理 →").outline().clicked() {
                self.navigate(8);
            }
        });
        setting_card(ui, "呈现策略", "针对不同播放与歌词状态选择展示内容。", |ui| {
            for (key, title, values) in [
                ("lyric_policy.primary", "主要内容", [("0", "歌词"), ("1", "频谱"), ("2", "文字")].as_slice()),
                ("lyric_policy.searching", "检索中", [("0", "固定文字"), ("1", "频谱"), ("2", "元数据"), ("3", "隐藏")].as_slice()),
                ("lyric_policy.instrumental", "纯音乐", [("0", "歌词"), ("1", "频谱"), ("2", "文字"), ("3", "隐藏")].as_slice()),
                ("lyric_policy.not_found", "未找到", [("0", "歌词"), ("1", "频谱"), ("2", "文字"), ("3", "隐藏")].as_slice()),
            ] {
                let current = get(&self.config, key).and_then(Value::as_i64).unwrap_or(0).to_string();
                let mut selected = values.iter().find(|(v, _)| *v == current).map(|(v, _)| *v).unwrap_or(values[0].0);
                let mut changed = false;
                setting_row(ui, title, "", |ui| {
                    ui.column().w(160.0).children(|ui| {
                        changed = ui.select(&mut selected, values).changed();
                    });
                });
                if changed {
                    self.set(key, Value::from(selected.parse::<i64>().unwrap_or(0)));
                }
            }
        });
    }

    fn appearance(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "呈现模式与窗口", "在任务栏嵌入与悬浮窗口之间切换，并跳转到子页面精调。", |ui| {
            self.row_switch(ui, "floating_mode", "悬浮窗口模式", "关闭时嵌入任务栏，开启时作为独立悬浮歌词窗。", false);
            self.row_switch(ui, "floating_locked", "锁定悬浮窗口", "锁定后不可拖动与缩放，防止误触。", false);
            self.row_slider_i(ui, "overlay_width", "任务栏歌词宽度", "任务栏模式下的歌词区域宽度。", 100, 800, 420, " px");
            self.row_slider_i(ui, "scale_percent", "整体缩放", "同时缩放歌词文字与封面尺寸。", 25, 300, 100, "%");
            ui.row().gap(8).children(|ui| {
                if ui.button("文字与颜色 →").outline().clicked() { self.navigate(11); }
                if ui.button("主题与色板 →").outline().clicked() { self.navigate(12); }
                if ui.button("频谱调参 →").outline().clicked() { self.navigate(13); }
                if ui.button("显示器选择 →").outline().clicked() { self.navigate(14); }
            });
        });
        setting_card(ui, "封面、材质与控制面板", "调整封面展示、背景模糊与播放控制面板交互。", |ui| {
            self.row_switch(ui, "show_cover", "显示封面", "在歌词旁显示当前曲目封面。", true);
            self.row_switch(ui, "show_background", "显示歌词背景", "为歌词窗保留半透明模糊背景。", false);
            self.row_slider_f(ui, "appearance.blur", "背景模糊", "", 0.0, 100.0, 24.0);
            self.row_slider_f(ui, "appearance.brightness", "背景亮度", "", 0.0, 100.0, 50.0);
            self.row_slider_f(ui, "appearance.opacity", "背景不透明度", "", 0.0, 100.0, 85.0);
            self.row_segments(ui, "control_panel_trigger_method", "面板触发方式", "", &[("Click", "点击"), ("Hover", "悬停")], "Click");
            self.row_switch(ui, "control_panel_trigger_cover", "点击封面触发面板", "", true);
            self.row_switch(ui, "control_panel_trigger_lyrics", "点击歌词触发面板", "", false);
        });
    }

    fn general(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "界面与启动", "管理全局主题、语言与常规行为。", |ui| {
            self.row_segments(
                ui,
                "tool_window_theme",
                "界面主题",
                "统一应用到设置、监视器与频谱调试窗口。",
                &[("System", "跟随系统"), ("Light", "浅色"), ("Dark", "深色")],
                "System",
            );
            self.row_select(
                ui,
                "ui_language",
                "语言 Language",
                "界面语言，默认跟随系统语言自动检测。",
                &[("", "自动检测"), ("zh-CN", "简体中文"), ("zh-TW", "繁體中文"), ("en", "English")],
            );
        });
    }

    fn hotkeys(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "全局媒体快捷键", "配置全局热键绑定（例如 Alt+Shift+P）。", |ui| {
            let names = [
                ("1", "播放/暂停"), ("2", "上一首"), ("3", "下一首"), ("4", "显示/隐藏歌词"),
                ("5", "翻译"), ("6", "逐字扫描"), ("7", "歌词提前"), ("8", "歌词延后"), ("9", "显示频谱"),
            ];
            for (key, label) in names {
                let mut value = self.s(&format!("hotkey_bindings.{key}"));
                let mut changed = false;
                setting_row(ui, label, "", |ui| {
                    ui.column().w(180.0).children(|ui| {
                        changed = ui.text_input(&mut value).placeholder("例如 Alt+Shift+P").changed();
                    });
                });
                if changed {
                    self.set(&format!("hotkey_bindings.{key}"), Value::from(value));
                }
            }
        });
    }

    fn offsets(&mut self, ui: &mut Ui<'_>) {
        let count = self.config.get("track_offsets").and_then(Value::as_array).map_or(0, Vec::len);
        setting_card(ui, "单曲偏移列表", "按歌名搜索已记录的单曲时间轴偏移。", |ui| {
            ui.row().gap(8).children(|ui| {
                ui.column().w(220.0).children(|ui| {
                    let _ = ui.text_input(&mut self.offset_filter).placeholder("搜索歌曲或歌手");
                });
                ui.text(format_args!("共 {count} 条单曲偏移")).muted();
            });
            let items: Vec<(String, i64)> = self
                .config
                .get("track_offsets")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                            let artist = item.get("artist").and_then(Value::as_str).unwrap_or("");
                            let ms = item.get("offset_ms").and_then(Value::as_i64).unwrap_or(0);
                            let label = if artist.is_empty() { title.to_string() } else { format!("{title} - {artist}") };
                            Some((label, ms))
                        })
                        .filter(|(label, _)| {
                            self.offset_filter.is_empty()
                                || label.to_lowercase().contains(&self.offset_filter.to_lowercase())
                        })
                        .take(30)
                        .collect()
                })
                .unwrap_or_default();
            if items.is_empty() {
                ui.text("暂无匹配的单曲偏移记录。").muted();
            } else {
                for (label, ms) in items {
                    setting_row(ui, &label, "", |ui| {
                        ui.text(format_args!("{ms:+} ms")).muted();
                    });
                }
            }
        });
    }

    fn advanced(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "数据与缓存", "管理本地配置目录与歌词磁盘缓存。", |ui| {
            let path = config_path().parent().map(|p| p.display().to_string()).unwrap_or_default();
            setting_row(ui, "数据目录", &path, |_| {});
            let mut clear_clicked = false;
            setting_row(ui, "歌词磁盘缓存", "清除已缓存的在线歌词文件。", |ui| {
                clear_clicked = ui.button("清除歌词磁盘缓存").danger().clicked();
            });
            if clear_clicked {
                let dir = config_path().parent().map(|p| p.join("lyric-cache")).unwrap_or_default();
                let removed = std::fs::remove_dir_all(dir).is_ok();
                self.status = if removed { "缓存已清除".into() } else { "缓存目录不存在或清除失败".into() };
            }
        });
    }

    fn matching(&mut self, ui: &mut Ui<'_>) {
        let count = self.config.get("lyric_overrides").and_then(Value::as_array).map_or(0, Vec::len);
        setting_card(ui, "已记住的歌词匹配", "查看手工绑定的歌曲与歌词来源映射。", |ui| {
            ui.text(format_args!("已记住 {count} 条歌词匹配")).muted();
        });
    }

    fn about(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "关于 TaskbarLyrics RS", "GPUI 原生任务栏歌词重写版（CPUI 渲染设置窗口）。", |ui| {
            setting_row(ui, "当前版本", env!("CARGO_PKG_VERSION"), |_| {});
            let backend = self.s("settings_backend");
            setting_row(ui, "设置窗口后端", if backend.is_empty() { "Auto" } else { &backend }, |_| {});
        });
    }

    fn player_compat(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "播放器 SMTC 兼容性", "各播放器媒体信息与进度条支持概览。", |ui| {
            for (_, name) in PLAYERS {
                ui.text(name);
            }
        });
    }

    fn typography(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "文字、字重与前景色", "调整歌词字体家族、字号与自定义颜色。", |ui| {
            let mut family = self.s("font_family");
            let mut fam_changed = false;
            setting_row(ui, "字体家族", "", |ui| {
                ui.column().w(200.0).children(|ui| {
                    fam_changed = ui.text_input(&mut family).placeholder("字体名称").changed();
                });
            });
            if fam_changed {
                self.set("font_family", Value::from(family));
            }
            self.row_segments(ui, "font_weight", "字重", "", &[("Regular", "常规"), ("SemiBold", "半粗"), ("Bold", "粗体")], "Bold");
            self.row_segments(ui, "foreground_color_mode", "歌词颜色模式", "", &[("System", "跟随系统"), ("Custom", "自定义")], "System");
            let mut color = self.s("foreground_color");
            let mut color_changed = false;
            setting_row(ui, "自定义前景色", "支持 #RRGGBBAA 格式。", |ui| {
                ui.column().w(160.0).children(|ui| {
                    color_changed = ui.text_input(&mut color).placeholder("#RRGGBBAA").changed();
                });
            });
            if color_changed {
                self.set("foreground_color", Value::from(color));
            }
            self.row_switch(ui, "appearance.text_shadow", "文字阴影", "", false);
            self.row_slider_f(ui, "font_size", "字号", "", 8.0, 48.0, 14.0);
        });
    }

    fn theme_page(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "主题与色板", "切换工具窗口深浅主题并查看当前色板。", |ui| {
            self.row_segments(ui, "tool_window_theme", "界面主题", "", &[("System", "跟随系统"), ("Light", "浅色"), ("Dark", "深色")], "System");
            setting_row(ui, "当前色板", &self.s("color_palette_name"), |_| {});
        });
    }

    fn spectrum(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "频谱显示与常用参数", "配置频谱触发条件及柱数/频率/响应速度。", |ui| {
            let current = self.i("spectrum_mode").clamp(0, 3);
            let values = [("0", "关闭"), ("1", "仅纯音乐时"), ("2", "纯音乐或无歌词时"), ("3", "始终显示")];
            let mut selected = values.get(current as usize).map(|(v, _)| *v).unwrap_or("0");
            let mut changed = false;
            setting_row(ui, "频谱模式", "", |ui| {
                ui.column().w(180.0).children(|ui| {
                    changed = ui.select(&mut selected, &values).changed();
                });
            });
            if changed {
                self.set("spectrum_mode", Value::from(selected.parse::<i64>().unwrap_or(0)));
            }
            self.row_slider_i(ui, "spectrum_bars", "频谱柱数", "", 8, 128, 32, "");
            self.row_slider_f(ui, "spectrum_min_freq", "最低频率 (Hz)", "", 10.0, 2000.0, 60.0);
            self.row_slider_f(ui, "spectrum_max_freq", "最高频率 (Hz)", "", 1000.0, 12000.0, 8000.0);
            self.row_slider_f(ui, "peak_decay", "峰值衰减", "", 0.0, 1.0, 0.92);
            self.row_slider_f(ui, "frontend_rise", "前端上升速度", "", 0.0, 1.0, 0.45);
        });
    }

    fn displays(&mut self, ui: &mut Ui<'_>) {
        setting_card(ui, "显示器选择", "控制悬浮歌词窗口在多显示器下的展示范围。", |ui| {
            self.row_switch(ui, "selected_displays_only", "仅在指定显示器显示", "关闭则在所有已连接显示器显示悬浮窗。", false);
        });
    }

    fn performance(&mut self, ui: &mut Ui<'_>) {
        setting_card(
            ui,
            "设置窗口后端",
            "默认自动（GPUI）；可切换为 CPUI 备用设置窗口，下次打开设置时生效。",
            |ui| {
                self.row_segments(
                    ui,
                    "settings_backend",
                    "渲染后端",
                    "Auto 默认使用 GPUI，CPUI 使用纯 CPU 渲染。",
                    &[("Auto", "自动"), ("Gpui", "GPUI"), ("Cpui", "CPUI")],
                    "Auto",
                );
            },
        );

        let samples: Vec<ProcessSample> = self.perf_monitor.history().iter().copied().collect();
        let latest = samples.last().copied().unwrap_or_default();
        let pid = self.perf_monitor.pid();
        let cpu_peak = samples.iter().map(|s| s.cpu_percent).fold(0.0_f32, f32::max);
        let cpu_avg = if samples.is_empty() {
            0.0
        } else {
            samples.iter().map(|s| s.cpu_percent).sum::<f32>() / samples.len() as f32
        };
        let ws_peak = samples.iter().map(|s| s.working_set_mb).fold(0.0_f32, f32::max);

        setting_card(
            ui,
            &format!("进程性能监控 (PID {pid})"),
            &format!(
                "仅在切换到本页时每秒采样一次，保留最近 {} 条记录（当前 {} 条）",
                ProcessMonitor::MAX_SAMPLES,
                samples.len()
            ),
            |ui| {
                if ui.button("清空记录").outline().clicked() {
                    self.perf_monitor.clear();
                }
            },
        );

        ui.row().gap(10).w_fill().children(|ui| {
            ui.column().fill().p(12).bordered().rounded_md().bg_surface().gap(4).children(|ui| {
                ui.text("CPU 占用").muted();
                ui.heading(format!("{:.1}%", latest.cpu_percent));
                ui.text(format_args!("均值 {cpu_avg:.1}%  ·  峰值 {cpu_peak:.1}%")).muted();
            });
            ui.column().fill().p(12).bordered().rounded_md().bg_surface().gap(4).children(|ui| {
                ui.text("工作集内存").muted();
                ui.heading(format!("{:.1} MiB", latest.working_set_mb));
                ui.text(format_args!("峰值 {ws_peak:.1} MiB")).muted();
            });
            ui.column().fill().p(12).bordered().rounded_md().bg_surface().gap(4).children(|ui| {
                ui.text("专用内存").muted();
                ui.heading(format!("{:.1} MiB", latest.private_mb));
                ui.text("Private Bytes").muted();
            });
        });

        let cpu_values: Vec<f32> = samples.iter().map(|s| s.cpu_percent).collect();
        let cpu_top = (cpu_peak.max(5.0) * 1.2).min(100.0).max(10.0);
        cpui_line_chart(
            ui,
            "CPU 占用趋势 (%)",
            &format!("0% ~ {cpu_top:.0}%"),
            vec![(Color::hex(0x3B82F6), cpu_values)],
            cpu_top,
        );

        let ws_values: Vec<f32> = samples.iter().map(|s| s.working_set_mb).collect();
        let priv_values: Vec<f32> = samples.iter().map(|s| s.private_mb).collect();
        let mem_peak = samples
            .iter()
            .map(|s| s.working_set_mb.max(s.private_mb))
            .fold(0.0_f32, f32::max);
        let mem_top = (mem_peak * 1.25).max(32.0);
        cpui_line_chart(
            ui,
            "内存占用趋势 (MiB) — 绿: 工作集  橙: 专用内存",
            &format!("0 ~ {mem_top:.0} MiB"),
            vec![
                (Color::hex(0x10B981), ws_values),
                (Color::hex(0xF59E0B), priv_values),
            ],
            mem_top,
        );
    }
}

fn cpui_line_chart(
    ui: &mut Ui<'_>,
    title: &str,
    range_label: &str,
    series: Vec<(Color, Vec<f32>)>,
    max_value: f32,
) {
    ui.column().p(14).bordered().rounded_md().bg_surface().gap(8).w_fill().children(|ui| {
        ui.row().w_fill().children(|ui| {
            ui.column().fill().children(|ui| {
                ui.text(title);
            });
            ui.text(range_label).muted();
        });
        ui.canvas(Sizing::FILL, 136).paint(move |p| {
            let (w, h) = p.size();
            if w <= 4.0 || h <= 4.0 {
                return;
            }
            let bg = p.theme().muted;
            let grid = p.theme().border_strong;
            p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);

            let pad_x = 8.0_f32;
            let pad_y = 8.0_f32;
            let inner_w = (w - pad_x * 2.0).max(1.0);
            let inner_h = (h - pad_y * 2.0).max(1.0);

            for step in 0..=4 {
                let y = pad_y + inner_h * (step as f32 / 4.0);
                p.line((pad_x, y), (pad_x + inner_w, y), 1.0, grid);
            }

            let denom = max_value.max(1e-3);
            let cap = ProcessMonitor::MAX_SAMPLES.max(2);
            for (color, values) in &series {
                if values.is_empty() {
                    continue;
                }
                let n = values.len();
                let mut prev: Option<(f32, f32)> = None;
                for (i, &val) in values.iter().enumerate() {
                    let slot = if n == 1 { cap - 1 } else { cap - n + i };
                    let x = pad_x + inner_w * (slot as f32 / (cap - 1) as f32);
                    let y = pad_y + inner_h * (1.0 - (val / denom).clamp(0.0, 1.0));
                    if let Some(p0) = prev {
                        p.line(p0, (x, y), 2.0, *color);
                    }
                    prev = Some((x, y));
                }
                if n == 1 {
                    if let Some((_, y)) = prev {
                        p.line((pad_x, y), (pad_x + inner_w, y), 2.0, *color);
                    }
                }
            }
        });
    });
}

pub fn run() -> Result<(), cpui::Error> {
    cpui::run(Options::new("TaskbarLyrics 设置").size(1180, 760), Settings::new())
}
