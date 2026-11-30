# TaskbarLyrics RS

任务栏歌词工具的 **GPUI 原生重写版**（2026-11-29 立项）。

替代 [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics) 的 .NET WPF + WebView2 实现（原版实测约 970 MB：主进程 555 MB + Chromium 6 进程 416 MB）。目标：**单进程、总量 < 120 MB、逐词卡拉 OK 歌词**。

> **当前状态**：播放主链路、歌词获取与解析、设置/托盘/热键、更新分发均已落地；**尚未达到功能与视觉的一比一复刻**。下表的“已实现”指源码已落地，不等于所有播放器、显示器、DPI 与动画场景已通过实机验收。逐项差距见 [复刻核对清单](docs/replica-audit.md)。

## 功能现状

| 范围 | 已实现 | 主要源码 |
| --- | --- | --- |
| 任务栏窗口 | Win32 物理像素定位、无边框透明置顶、不抢焦点、任务栏 `WS_CHILD` 嵌入、任务栏可见性门控、副显示器任务栏目标跟踪、任务栏占用空间避让、可拖动浮窗及位置保存 | `src/overlay.rs`、`src/main.rs` |
| 播放器识别与控制 | Windows SMTC、来源排序/会话优先级/稳定性闸门、时间轴策略与进度外推、封面缩略图、上一首/播放暂停/下一首、点击进度定位 | `src/smtc.rs` |
| 在线歌词 | 网易云 ID 精确取词 + 搜索兜底；QQ 音乐 / 酷狗 / LRCLIB 多源并发、早停、超时与取消；候选打分与多变体搜索；手工匹配记忆 | `src/netease.rs`、`src/online_sources.rs`、`src/lyric_resolution.rs` |
| 本地歌词 | 递归媒体索引、`.lrc` / `.qrc` / `.krc` 与音频内嵌歌词、UTF-8/UTF-16 BOM 与 GBK 回退解码 | `src/local_lyrics.rs`、`src/lyrics.rs` |
| 缓存 | 内存缓存 + 磁盘缓存（TTL 淘汰）、歌曲/来源维度匹配记忆 | `src/lyric_cache.rs` |
| 歌词呈现 | 逐词卡拉 OK、连续扫描羽化、长句跟随、翻译/下一行、单行模式垂直居中、分阶段滚动淡入淡出、字号与字重动画、物理像素基线对齐、深浅主题与自定义 HEX 颜色/字体 | `src/lyric_view.rs`、`src/ui.rs`、`src/fonts.rs` |
| 封面与控制面板 | 360×124 面板、主题色与背景模糊染色、封面 hover 遮罩与点击弹出、原版操作 SVG、进度条、180ms 淡入淡出及快速反向收放 | `src/ui.rs`、`src/icons.rs`、`src/material.rs`、`src/motion.rs` |
| 频谱 | WASAPI loopback 采集、FFT、四档显示策略、可调参数、调试窗口 | `src/spectrum.rs` |
| 系统功能 | 全局热键、开机启动、原生托盘菜单与气泡通知、固定快捷键、单实例与第二实例激活、日志轮转、原版 `settings.json` 迁移 | `src/hotkeys.rs`、`src/tray.rs`、`src/startup.rs`、`src/single_instance.rs`、`src/logging.rs`、`src/config_migration.rs` |
| 配置与设置页 | JSON 配置持久化、按页拆分的设置窗口（常规/外观/歌词/来源/频谱/高级/引导），配置变更实时驱动外观刷新 | `src/config.rs`、`src/settings.rs`、`src/settings_pages/` |
| 更新与分发 | 版本检查、SHA256 校验、事务安装与回滚、启动恢复中断事务、Inno Setup 安装包与发布脚本 | `src/updater.rs`、`installer/`、`scripts/publish-release.ps1` |

## 技术路线

- **UI**：`gpui-kit = "=0.11.0"`（Longbridge 维护，重导出 gpui-pre 快照，是项目唯一的 gpui 来源）。zed 官方 crates.io 版停更于 0.2.2（2025-10），gpui-pre 是 zed 主干每周快照，是事实上的活跃发行线；锁版本缓解 pre-1.0 变动。
- **播放器识别**：Windows SMTC（windows-rs `Media_Control`）。网易云客户端装有 InfLink-rs 插件后 SMTC 上报更完整（每秒进度、歌曲 ID `NCM-{id}`、高清封面）。
- **网络与解码**：`reqwest` + rustls、`tokio`；封面解码 `image 0.25`（与 gpui-pre 依赖版本一致，保证 `Frame`/`RgbaImage` 类型互通）；本地歌词 `encoding_rs` 做 GBK 回退。
- **开发环境**：Windows 10+、Rust 1.100 MSVC。GPUI Windows 的窗口、动画、材质与字体踩坑见 [GPUI Windows 踩坑记录](docs/gpui-windows-pitfalls.md)。

## 目录结构

```
src/
├── main.rs              # 入口、CLI 参数、窗口创建、更新入口
├── overlay.rs           # 任务栏定位/置顶/嵌入/可见性/浮窗（Win32）
├── smtc.rs              # 系统媒体会话与播放控制
├── netease.rs           # 网易云歌词 API 与取词逻辑
├── online_sources.rs    # QQ / 酷狗 / LRCLIB 多源统一接口
├── lyric_resolution.rs  # 歌词候选打分与解析决策
├── lyric_cache.rs       # 内存 + 磁盘缓存
├── local_lyrics.rs      # 本地 LRC/QRC/KRC 与内嵌歌词
├── lyrics.rs            # LRC/YRC 解析、翻译合并、逐词时间轴
├── lyric_view.rs        # 歌词渲染与动画
├── ui.rs                # 歌词覆盖层与控制面板
├── settings.rs          # 设置窗口外壳
├── settings_pages/      # 按页拆分的设置内容
├── config.rs            # 配置结构与持久化
├── config_migration.rs  # 原版 settings.json 迁移
├── spectrum.rs          # WASAPI + FFT 频谱
├── updater.rs           # 版本检查、校验、事务安装与回滚
├── tray.rs / hotkeys.rs / startup.rs / single_instance.rs
├── monitor.rs           # SMTC 监视器窗口
├── material.rs / motion.rs / fonts.rs / icons.rs
└── panel_probe.rs / panel_trace.rs / logging.rs   # 诊断
docs/                    # 复刻核对与 GPUI 踩坑记录
installer/               # Inno Setup 脚本
scripts/                 # 发布打包脚本
assets/fonts/            # 内置思源黑体 Regular / Bold（SIL OFL，见 OFL.txt）
```

## 构建与运行

```bash
cargo build --release
cargo run --release
```

运行需要正在向 SMTC 上报进度的播放器；网易云建议安装 InfLink-rs 插件以获得完整元数据。常规启动完全离线，只有显式传更新参数才会联网。

### 命令行参数

| 参数 | 用途 |
| --- | --- |
| `--settings` | 直接打开设置窗口 |
| `--preview-lyrics` / `--preview-panel` | 独立预览歌词动画 / 控制面板 |
| `--fullscreen` | 配合歌词预览使用全屏窗口 |
| `--check-taskbar` | 打印任务栏与覆盖层可见/嵌入状态 |
| `--smoke-panel` / `--stress-panel` / `--probe-panel` | 控制面板动画冒烟、压力与桌面像素采样 |
| `--trace-panel` / `--capture-panel-clicks` / `--starve-panel-vsync` | 面板诊断与故障注入（非正式发布使用） |
| `--update-check [--download]` | 检查更新并可选下载 |
| `--install-update <zip>` | 校验并安装更新包（事务 + 回滚） |

## 测试与诊断

```bash
cargo test
```

当前约 24 项自动化测试，覆盖扫描、重复时间轴、换行、任务栏几何、进度定位、模式/宽度目标、可反向动画与 FFT。面板相关回归可用 `--smoke-panel`、`--stress-panel` 和 `--probe-panel`；结果解读与已知局限见 [复刻核对清单](docs/replica-audit.md)。

## 已知差距与后续

按当前核对，优先顺序是：

1. 呈现与窗口的其余交互：浮窗锁定/穿透、多屏/DPI/任务栏避让、完整搜索与频谱转场。
2. 字体选择、色板、主题、数值输入和设置控件反馈的逐项截图与交互验收。
3. 多源、磁盘缓存、本地格式与真正的播放器/单曲偏移库的实机验收。
4. 单实例与更新分发，以及相同播放场景下的 release 内存和长期运行数据。

**内存目标 `< 120 MB` 尚无同场景 release 版稳定数据，不能视为已验收。**

## 字体与致谢

内置字体为思源黑体（Source Han Sans SC）Regular/Bold，遵循 SIL Open Font License，见 `assets/fonts/OFL.txt`。项目目标行为参考原版 [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)。
