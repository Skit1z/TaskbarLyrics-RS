//! CPUI 备用设置窗口：与 GPUI 版共用 config.json，独立进程运行。
//! 通过主程序菜单/托盘的「设置」入口按 settings_backend 选择启动。

use cpui::{App, Options, Ui};
use serde_json::Value;

const PAGES: [&str; 15] = [
    "开始使用", "播放源", "歌词", "显示与外观", "常规", "快捷键", "单曲偏移",
    "高级", "歌词匹配", "关于", "播放器兼容", "文字与颜色", "主题与色板",
    "频谱调参", "显示器",
];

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

#[derive(Default)]
struct Settings {
    config: Value,
    page: usize,
    status: String,
}

impl Settings {
    fn new() -> Self {
        let config = std::fs::read(config_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        Self { config, page: 4, status: String::new() }
    }

    fn save(&mut self) {
        let path = config_path();
        if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
        let text = match serde_json::to_vec_pretty(&self.config) { Ok(t) => t, Err(e) => { self.status = e.to_string(); return; } };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            self.status = "已保存".into();
        } else {
            self.status = "保存失败".into();
        }
    }

    fn b(&self, key: &str) -> bool { get(&self.config, key).and_then(Value::as_bool).unwrap_or(false) }
    fn i(&self, key: &str) -> i64 { get(&self.config, key).and_then(Value::as_i64).unwrap_or(0) }
    fn f(&self, key: &str) -> f64 { get(&self.config, key).and_then(Value::as_f64).unwrap_or(0.0) }
    fn s(&self, key: &str) -> String { get(&self.config, key).and_then(Value::as_str).unwrap_or_default().to_string() }

    fn set(&mut self, key: &str, value: Value) {
        set(&mut self.config, key, value);
        self.save();
    }

    fn toggle(&mut self, ui: &mut Ui<'_>, key: &str, label: &str) {
        let mut value = self.b(key);
        if ui.checkbox(&mut value, label).changed() { self.set(key, Value::Bool(value)); }
    }

    fn slider_i(&mut self, ui: &mut Ui<'_>, key: &str, label: &str, min: i64, max: i64) {
        let mut value = self.i(key).clamp(min, max);
        if ui.slider(&mut value, min..=max).changed() { self.set(key, Value::from(value)); }
        ui.text(format_args!("{label}  {value}")).muted();
    }

    fn slider_f(&mut self, ui: &mut Ui<'_>, key: &str, label: &str, min: f64, max: f64) {
        let mut value = self.f(key).clamp(min, max);
        if ui.slider(&mut value, min..=max).changed() { self.set(key, Value::from(value)); }
        ui.text(format_args!("{label}  {value:.2}")).muted();
    }

    fn choice(&mut self, ui: &mut Ui<'_>, key: &str, label: &str, values: &[(&str, &str)]) {
        let current = self.s(key);
        let mut selected = values.iter().find(|(v, _)| *v == current).map(|(v, _)| *v).unwrap_or(values[0].0);
        if ui.select(&mut selected, values).changed() { self.set(key, Value::from(selected)); }
        ui.text(format_args!("{label}")).muted();
    }
}

fn config_path() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA").map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics-rs").join("config.json")
}

fn get<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    let mut cur = root;
    for part in key.split('.') { cur = cur.get(part)?; }
    Some(cur)
}

fn set(root: &mut Value, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    let mut cur = root;
    for part in &parts[..parts.len() - 1] {
        if !cur.get(part).is_some_and(Value::is_object) { cur[*part] = Value::Object(Default::default()); }
        cur = cur.get_mut(*part).unwrap();
    }
    cur[parts[parts.len() - 1]] = value;
}

impl App for Settings {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.row().gap(12).p(12).fill().children(|ui| {
            ui.column().w(150).gap(2).children(|ui| {
                for (index, name) in PAGES.iter().enumerate() {
                    let mut page = self.page;
                    if ui.sidebar_item(&mut page, index, *name).clicked() {
                        self.page = page;
                    }
                }
                ui.separator();
                ui.text(&self.status).muted();
            });
            ui.column().gap(8).children(|ui| {
                ui.heading(PAGES[self.page]);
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
                    12 => self.theme(ui),
                    13 => self.spectrum(ui),
                    14 => self.displays(ui),
                    _ => {}
                }
            });
        });
    }
}

impl Settings {
    fn onboarding(&mut self, ui: &mut Ui<'_>) {
        ui.text("选择正在使用的播放器，查看对应的配置说明。").muted();
        for (_, name) in PLAYERS { ui.text(name); }
        ui.alert("网易云音乐建议安装 inflink-rs 插件以获得完整进度与歌曲 ID。");
    }

    fn sources(&mut self, ui: &mut Ui<'_>) {
        for (key, name) in PLAYERS {
            let mut enabled = self.b(&format!("source_enabled.{key}"));
            if ui.switch(&mut enabled, name).changed() { self.set(&format!("source_enabled.{key}"), Value::Bool(enabled)); }
        }
        ui.separator();
        self.toggle(ui, "enable_local_lyrics", "优先使用本地歌词");
        self.toggle(ui, "search_fallback", "网易云标题搜索兜底");
        let mut dir = self.s("local_lyrics_dir");
        if ui.text_input(&mut dir).placeholder("本地歌词目录").changed() {
            self.set("local_lyrics_dir", if dir.is_empty() { Value::Null } else { Value::from(dir) });
        }
        ui.text(format_args!("source_order: {}", self.s("source_order"))).muted();
    }

    fn lyrics(&mut self, ui: &mut Ui<'_>) {
        self.toggle(ui, "lyrics_visible", "显示歌词");
        self.toggle(ui, "show_translation", "显示翻译");
        self.toggle(ui, "word_scan", "逐字扫描");
        self.toggle(ui, "single_line", "单行模式");
        self.slider_i(ui, "offset_ms", "全局偏移(ms)", -5000, 5000);
        for (key, label, values) in [
            ("lyric_policy.primary", "主要内容", [("0", "歌词"), ("1", "频谱"), ("2", "文字")].as_slice()),
            ("lyric_policy.searching", "检索中", [("0", "固定文字"), ("1", "频谱"), ("2", "元数据"), ("3", "隐藏")].as_slice()),
            ("lyric_policy.instrumental", "纯音乐", [("0", "歌词"), ("1", "频谱"), ("2", "文字"), ("3", "隐藏")].as_slice()),
            ("lyric_policy.not_found", "未找到", [("0", "歌词"), ("1", "频谱"), ("2", "文字"), ("3", "隐藏")].as_slice()),
        ] {
            let current = get(&self.config, key).and_then(Value::as_i64).unwrap_or(0).to_string();
            let mut selected = values.iter().find(|(v, _)| *v == current).map(|(v, _)| *v).unwrap_or(values[0].0);
            if ui.select(&mut selected, values).changed() {
                let n: i64 = selected.parse().unwrap_or(0);
                self.set(key, Value::from(n));
            }
            ui.text(label).muted();
        }
    }

    fn appearance(&mut self, ui: &mut Ui<'_>) {
        self.toggle(ui, "floating_mode", "悬浮窗口模式");
        self.toggle(ui, "floating_locked", "锁定悬浮窗口");
        self.toggle(ui, "show_cover", "显示封面");
        self.toggle(ui, "show_background", "显示歌词背景");
        self.slider_i(ui, "overlay_width", "任务栏歌词宽度", 100, 800);
        self.slider_i(ui, "scale_percent", "整体缩放(%)", 25, 300);
        self.slider_f(ui, "appearance.blur", "背景模糊", 0.0, 100.0);
        self.slider_f(ui, "appearance.brightness", "背景亮度", 0.0, 100.0);
        self.slider_f(ui, "appearance.opacity", "背景不透明度", 0.0, 100.0);
        self.choice(ui, "control_panel_trigger_method", "面板触发", &[("Click", "点击"), ("Hover", "悬停")]);
        self.toggle(ui, "control_panel_trigger_cover", "点击封面触发面板");
        self.toggle(ui, "control_panel_trigger_lyrics", "点击歌词触发面板");
    }

    fn general(&mut self, ui: &mut Ui<'_>) {
        self.choice(ui, "tool_window_theme", "界面主题", &[("System", "跟随系统"), ("Light", "浅色"), ("Dark", "深色")]);
        self.choice(ui, "ui_language", "语言", &[("", "自动检测"), ("zh-CN", "简体中文"), ("zh-TW", "繁體中文"), ("en", "English")]);
        self.choice(ui, "settings_backend", "设置窗口后端", &[("Auto", "自动（默认 GPUI）"), ("Gpui", "GPUI"), ("Cpui", "CPUI")]);
        ui.text("切换设置窗口后端后，下次打开设置生效。").muted();
    }

    fn hotkeys(&mut self, ui: &mut Ui<'_>) {
        let names = [
            ("1", "播放/暂停"), ("2", "上一首"), ("3", "下一首"), ("4", "显示/隐藏歌词"),
            ("5", "翻译"), ("6", "逐字扫描"), ("7", "歌词提前"), ("8", "歌词延后"), ("9", "显示频谱"),
        ];
        for (key, label) in names {
            let mut value = self.s(&format!("hotkey_bindings.{key}"));
            if ui.text_input(&mut value).placeholder("例如 Alt+Shift+P").changed() {
                self.set(&format!("hotkey_bindings.{key}"), Value::from(value));
            }
            ui.text(label).muted();
        }
    }

    fn offsets(&mut self, ui: &mut Ui<'_>) {
        let count = self.config.get("track_offsets").and_then(Value::as_array).map_or(0, Vec::len);
        ui.text(format_args!("已保存 {count} 条单曲偏移")).muted();
        ui.text("单曲偏移可在 GPUI 版设置中按歌曲搜索、排序和编辑；此处为 CPUI 只读概览。").muted();
    }

    fn advanced(&mut self, ui: &mut Ui<'_>) {
        let path = config_path().parent().map(|p| p.display().to_string()).unwrap_or_default();
        ui.text(format_args!("数据目录：{path}")).muted();
        if ui.button("清除歌词磁盘缓存").clicked() {
            let dir = config_path().parent().map(|p| p.join("lyric-cache")).unwrap_or_default();
            let removed = std::fs::remove_dir_all(dir).is_ok();
            self.status = if removed { "缓存已清除".into() } else { "缓存目录不存在或清除失败".into() };
        }
    }

    fn matching(&mut self, ui: &mut Ui<'_>) {
        let count = self.config.get("lyric_overrides").and_then(Value::as_array).map_or(0, Vec::len);
        ui.text(format_args!("已记住 {count} 条歌词匹配")).muted();
        ui.text("按歌曲搜索并记住匹配请在 GPUI 版「歌词匹配」页操作。").muted();
    }

    fn about(&mut self, ui: &mut Ui<'_>) {
        ui.heading("TaskbarLyrics RS");
        ui.text(format_args!("版本 {}", env!("CARGO_PKG_VERSION"))).muted();
        ui.text("GPUI 原生任务栏歌词重写版；此窗口由 CPUI 以 CPU 渲染。").muted();
        ui.text(format_args!("当前设置后端：{}", self.s("settings_backend"))).muted();
    }

    fn player_compat(&mut self, ui: &mut Ui<'_>) {
        ui.text("播放器").muted();
        ui.text("SMTC 信息完整度与插件要求见 README。").muted();
        for (_, name) in PLAYERS { ui.text(name); }
    }

    fn typography(&mut self, ui: &mut Ui<'_>) {
        let mut family = self.s("font_family");
        if ui.text_input(&mut family).placeholder("字体名称").changed() { self.set("font_family", Value::from(family)); }
        self.choice(ui, "font_weight", "字重", &[("Regular", "常规"), ("SemiBold", "半粗"), ("Bold", "粗体")]);
        self.choice(ui, "foreground_color_mode", "歌词颜色", &[("System", "跟随系统"), ("Custom", "自定义")]);
        let mut color = self.s("foreground_color");
        if ui.text_input(&mut color).placeholder("#RRGGBBAA").changed() { self.set("foreground_color", Value::from(color)); }
        self.toggle(ui, "appearance.text_shadow", "文字阴影");
        self.slider_f(ui, "font_size", "字号", 8.0, 48.0);
    }

    fn theme(&mut self, ui: &mut Ui<'_>) {
        self.choice(ui, "tool_window_theme", "主题", &[("System", "跟随系统"), ("Light", "浅色"), ("Dark", "深色")]);
        ui.text(format_args!("色板：{}", self.s("color_palette_name"))).muted();
        if let Some(palette) = self.config.get("color_palette").and_then(Value::as_array) {
            for color in palette { ui.text(format_args!("{}", color.as_str().unwrap_or_default())).muted(); }
        }
    }

    fn spectrum(&mut self, ui: &mut Ui<'_>) {
        // GPUI 版以 u8 保存；此处选择写入数字。
        let current = self.i("spectrum_mode").clamp(0, 3);
        let values = [("0", "关闭"), ("1", "仅纯音乐时"), ("2", "纯音乐或无歌词时"), ("3", "始终显示")];
        let mut selected = values.get(current as usize).map(|(v, _)| *v).unwrap_or("0");
        if ui.select(&mut selected, &values).changed() {
            self.set("spectrum_mode", Value::from(selected.parse::<i64>().unwrap_or(0)));
        }
        ui.text("频谱模式").muted();
        self.slider_i(ui, "spectrum_bars", "柱数", 8, 128);
        self.slider_f(ui, "spectrum_min_freq", "最低频率", 10.0, 2000.0);
        self.slider_f(ui, "spectrum_max_freq", "最高频率", 1000.0, 12000.0);
        self.slider_f(ui, "peak_decay", "峰值衰减", 0.0, 1.0);
        self.slider_f(ui, "frontend_rise", "前端上升", 0.0, 1.0);
        ui.text("其余 23 项参数在 GPUI 版「频谱调参」页可调。").muted();
    }

    fn displays(&mut self, ui: &mut Ui<'_>) {
        let mut only = self.b("selected_displays_only");
        if ui.checkbox(&mut only, "仅在指定显示器显示").changed() { self.set("selected_displays_only", Value::Bool(only)); }
        ui.text("显示器选择由 GPUI 版「显示器」页管理，CPUI 读取同一配置。").muted();
    }
}

pub fn run() -> Result<(), cpui::Error> {
    cpui::run(Options::new("TaskbarLyrics RS · 设置 (CPUI)").size(920, 680), Settings::new())
}
