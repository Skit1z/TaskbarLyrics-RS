> [!WARNING]
> **浮窗模式暂时不可用。请使用「任务栏嵌入」模式；当前不要依赖浮窗播放控制、锁定或拖动。**

<p align="center">
  <img src="docs/images/readme-hero-rs.png" alt="TaskbarLyrics RS — Rust + GPUI 原生重写版" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS/releases/latest"><img src="https://img.shields.io/github/v/release/Skit1z/TaskbarLyrics-RS?style=flat&amp;label=release&amp;labelColor=202124&amp;color=58a6ff" alt="最新版本"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/language-Rust-orange?style=flat&amp;labelColor=202124" alt="language: Rust"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/UI-GPUI-blue?style=flat&amp;labelColor=202124" alt="UI: GPUI"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/platform-Windows%2010%2B-0078d4?style=flat&amp;labelColor=202124" alt="platform: Windows 10+"></a>
</p>

<p align="center">
  任务栏歌词的 GPUI 原生重写版：把同步歌词融入 Windows 任务栏，让音乐与工作自然相伴。
</p>

## 为什么重写：与原版的对比

原版 [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics) 是 .NET WPF + WebView2 应用；本项目用 Rust + GPUI 重写，目标是**单进程、低内存、逐词卡拉 OK**。

| 维度 | 原版 TaskbarLyrics | TaskbarLyrics RS | 本项目收益 |
| --- | --- | --- | --- |
| 技术栈 | .NET 10、WPF + WebView2，歌词与设置界面由 Web 技术承载 | Rust + GPUI（`gpui-kit 0.11`，原生渲染） | 不依赖 .NET 运行时与 WebView2 Runtime，界面层不再由浏览器引擎承担 |
| 进程结构 | 实测为 1 个主进程 + **2 个 WebView2 浏览器进程 + 10 个子进程（共 13 个）** | **单进程** | 无浏览器子进程，任务栏歌词只是一个轻量原生窗口 |
| 内存（本机实测） | 主进程 **433 MB**；整棵进程树 **约 1293 MB 工作集 / 831 MB 私有提交** | 本机 release 空闲态 **182 MB 工作集 / 197 MB 私有提交** | 约为原版进程树工作集的 1/7；**目标 < 120 MB 尚未达成**，且两者场景不同，不是同条件压测 |
| 分发体积 | `publish/win-x64` 目录约 **129 MB**，且依赖系统已安装 WebView2 Runtime | release 单文件 EXE 约 **67 MB**，字体与播放器图标全部内嵌 | 拷贝单个 EXE 即可运行，无需附带 `Assets` / `Web` 目录，也不要求系统预装浏览器控件运行时 |
| 默认联网 | 界面与歌词依赖多组件运行 | 常规启动**完全离线**；只有显式 `--update-check` / `--install-update` 才联网改文件 | 启动行为可预测，避免后台自动联网 |
| 歌词来源 | 在线匹配 + 本地歌词 | 网易云 ID 精确取词 + QQ/酷狗/LRCLIB **多源并发早停**、超时重试；本地 `.lrc/.qrc/.krc` 与音频内嵌歌词，GBK 回退，磁盘缓存 TTL/淘汰 | 更多来源与更宽松的本地格式兼容，取词失败可快速切换 |
| 更新安全 | 应用内更新 | SHA256 校验 + **事务安装/回滚** + 启动恢复中断事务 | 更新中断或校验失败时不会留下半安装状态 |
| 完成度 | 功能与视觉的完整成熟版本 | 播放主链路与大部分设置已落地，**尚未一比一复刻** | 逐项差距见 [复刻核对清单](docs/replica-audit.md) |

> 关于 WebView2 的核实：原版 `TaskbarLyrics.App.csproj` 引用 `Microsoft.Web.WebView2`；`MainWindow.xaml.cs` 与 `SettingsWindow.xaml.cs` 中实际创建并初始化 `WebView2` / `CoreWebView2`，加载 `Web` 目录下的页面；本机实时进程树中，`TaskbarLyrics.exe` 直接派生了两个 `msedgewebview2.exe` 浏览器进程（命令行含 `--webview-exe-name=TaskbarLyrics.exe`），各自又派生 GPU、网络、存储、渲染等子进程。因此“原版不使用 WebView2”并不成立；只是它使用系统级 WebView2 Runtime，不随发布包附带 Chromium。
>
> 对比数据说明：原版数据来自本机正在运行的 `TaskbarLyrics.exe`（PID 17428）及其子进程的实时计数器；本项目数据来自本机 `target/release/taskbar-lyrics-rs.exe` 空闲运行时，并非相同播放场景下的严格 A/B 测试。

## 功能与效果

- **任务栏歌词**：歌词贴入任务栏空白区域，置顶、不抢焦点；支持副显示器任务栏跟踪与任务栏占用避让；浮窗模式暂不可用。
- **逐词卡拉 OK**：连续扫描羽化、长句跟随、翻译/下一行、单行模式、颜色与主题自适应，内置思源黑体 Regular / Bold。
- **播放控制**：封面点击弹出 360×124 控制面板（上一首/播放暂停/下一首），原版同款操作 SVG 与 180ms 淡入淡出。
- **频谱**：WASAPI loopback + FFT，四种显示策略、可调参数与调试窗口。
- **系统功能**：全局热键、开机启动、原生托盘菜单与气泡通知、单实例激活、日志轮转、原版 `settings.json` 迁移。
- **设置窗口**：15 页内容，包含开始使用、播放源、歌词、显示与外观、常规、快捷键、单曲偏移、高级、歌词匹配、关于等。

## 播放器支持

| 播放器 | 支持情况 | 使用提示 |
| --- | --- | --- |
| QQ 音乐 | 支持 | SMTC 信息完整，在线歌词稳定 |
| 网易云音乐 | 支持（需插件获得完整体验） | 安装 [inflink-rs](https://github.com/apoint123/inflink-rs) 补全播放进度与歌曲 ID；应用内提供配置说明 |
| 酷狗音乐 | 有限支持 | 部分版本时间轴信息不完整 |
| Spotify | 支持 | 标题/歌手可用，歌词走在线匹配 |
| Apple Music | 支持 | SMTC 提供完整曲目信息，时间轴以实际版本为准 |
| 汽水音乐 | 支持 | SMTC 会话视版本而定 |
| foobar2000 | 支持（需插件） | 需要 [foo_mediacontrol](https://github.com/ungive/foo_mediacontrol) 暴露 SMTC 会话 |
| 浏览器标签页 | 视情况 | 标签页作为媒体会话时可用，默认排在识别顺序最后 |
| 其他播放器 | 视播放器而定 | 需要向 Windows 提供可用的歌曲信息与播放进度 |

歌词与翻译是否可用取决于具体歌曲和歌词来源。播放器卡片已内嵌原版图标，无需手动添加。

## 下载与快速开始

### 下载运行

**[下载最新版本 →](https://github.com/Skit1z/TaskbarLyrics-RS/releases/latest)** · [查看所有版本](https://github.com/Skit1z/TaskbarLyrics-RS/releases)

1. 从发布页下载 `taskbar-lyrics-rs-<版本>-Setup.exe` 安装，或下载 ZIP 解压。
2. 运行 `taskbar-lyrics-rs.exe`，程序常驻系统托盘。
3. 打开受支持的播放器播放音乐，歌词会自动出现在任务栏。

release 版本是**单个可执行文件**（字体、图标、界面资源已内嵌），可单独复制运行，不需要附带目录。首次使用可从左侧「开始使用」查看播放器配置说明，点击“跳过引导”直接进入「播放源」。

### 从源码构建

需要 Windows x64、Rust 1.100+ MSVC 工具链：

```powershell
git clone https://github.com/Skit1z/TaskbarLyrics-RS.git
cd TaskbarLyrics-RS
cargo build --release
.\target\release\taskbar-lyrics-rs.exe
```

开发调试可直接 `cargo run --release`，或 `cargo run -- --settings` 打开设置窗口。

### 系统要求

- Windows 10 x64 或更高版本（安装器 `MinVersion=10.0`，仅 x64）。
- **不需要** .NET 运行时、WebView2 Runtime 或独立浏览器组件；原生 EXE 自带所需资源。
- 构建源码需要 Rust MSVC 工具链；运行 release 版无需安装任何开发依赖。

### 调整到你喜欢的样子

- **外观与位置**：「显示与外观」调整字体、颜色、封面和窗口位置，主要设置即时生效。
- **播放源**：启用正在使用的播放器，拖动卡片调整识别优先级；点击齿轮查看兼容指标与歌词源信任顺序。
- **歌词校准**：使用快捷键或托盘菜单调整偏移；「单曲偏移」页按歌曲保存修正值。
- **本地歌词**：在「播放源」设置本地音乐目录并开启“优先使用本地歌词”。
- **频谱**：在「歌词」页选择关闭、纯音乐显示、无歌词显示或始终显示。

## 常见问题

**歌词没有显示？** 从托盘菜单选择“显示/隐藏歌词”，确认「播放源」中已启用当前播放器；网易云请检查 infLink-rs 插件。

**匹配到了错误歌词？** 打开「歌词匹配」查看候选，选择“本次使用”立即修正，或“使用并记住”保存。

**歌词提前或延后？** 全局偏移用于整体校准；只有个别歌曲不同步时，用「单曲偏移」按歌曲保存。

**设置页输入框是白的？** 「常规 → 界面主题」选择深色后，原生控件主题会同步；跟随系统时按 Windows 应用主题解析。

<details>
<summary><strong>本地歌词、频谱与数据位置</strong></summary>

### 本地歌词

支持 `.lrc`、`.qrc`、`.krc` 以及部分音频文件中的内嵌歌词；UTF-8/UTF-16 BOM 优先，失败时回退 GBK。建议歌词文件与歌曲文件名相同或接近。

### 实时频谱

WASAPI loopback 采集 + FFT，提供四档显示策略与 23 个调参项；频谱无反应时请确认音频正在播放并检查输出设备。

### 数据与卸载

- 配置：`%APPDATA%\taskbar-lyrics-rs\config.json`
- 单曲偏移：`%APPDATA%\taskbar-lyrics-rs\track-offsets.json`
- 歌词磁盘缓存：`%APPDATA%\taskbar-lyrics-rs\lyric-cache`
- 日志：`%APPDATA%\taskbar-lyrics-rs\logs`（单文件 5 MiB 轮转，超过 7 天自动删除）

常规启动不联网；在线匹配会向歌词服务发送标题、歌手、专辑或时长，更新检查仅在你显式执行时访问 GitHub Releases。

</details>

## 相关文档

- [性能优化跟踪清单](docs/performance-optimization-checklist.md)：CPU、内存、显存优化候选及逐项完成状态。
- [复刻核对清单](docs/replica-audit.md)：与原版的功能、视觉、窗口行为差距及验收状态。
- [GPUI Windows 踩坑记录](docs/gpui-windows-pitfalls.md)：窗口、材质、字体与渲染问题的定位与修正。

## 构建与发布

```powershell
# 构建
cargo build --release
cargo test

# 生成 ZIP 更新包 + 单文件便携版（需传版本号）
powershell -ExecutionPolicy Bypass -File scripts\publish-release.ps1 -Version 0.2.0

# 同时生成安装器（需安装 Inno Setup）
powershell -ExecutionPolicy Bypass -File scripts\publish-release.ps1 -Version 0.2.0 -Installer
```

安装器脚本位于 `installer/taskbar-lyrics-rs.iss`，安装目录默认为 `%LOCALAPPDATA%\Programs\TaskbarLyrics RS`，权限为每用户安装。发布脚本会把 `Cargo.toml` 的版本号同步为传入版本。

### GitHub Actions

- `.github/workflows/ci.yml`：**每次 push 自动**执行 `cargo test --locked`（同时完成全代码类型检查与单元测试），不会发布 Release。同一分支连续 push 会取消旧的运行，并复用 Rust 编译缓存。
- `.github/workflows/release.yml`：**仅手动触发**（Actions → Publish Release → Run workflow）。版本号**自动从 `Cargo.toml` 读取**，无需输入；唯一可选参数是是否标为预发布。工作流自动构建并发布三种资产：
  1. `taskbar-lyrics-rs-<版本>-Portable.exe`：单文件便携版，字体与图标内嵌，无需安装。
  2. `taskbar-lyrics-rs-<版本>-Setup.exe`：Inno Setup 安装器版。
  3. `taskbar-lyrics-rs-<版本>.zip`：ZIP 更新包（含 EXE、字体、OFL、README），附带 `.sha256` 与 `manifest.json`，供应用内更新器使用。

发版前只需提交 `Cargo.toml` 的版本号变更；若 tag `v<版本>` 已存在，工作流会直接失败以避免覆盖。

## 致谢

- [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)：本项目重写目标，播放器图标、控制面板与交互行为均参考原版。
- [BetterLyrics](https://github.com/jayfunc/BetterLyrics)、[Lyricify Lyrics Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper)：歌词检索与解析思路参考。
- [Longbridge gpui-kit](https://github.com/longbridge/gpui-kit)：GPUI 组件生态。

## 支持项目

喜欢这个项目，欢迎 [Star](https://github.com/Skit1z/TaskbarLyrics-RS)、[提交问题或建议](https://github.com/Skit1z/TaskbarLyrics-RS/issues)。

## 许可证

项目源码尚未指定开源许可证；内置思源黑体（Source Han Sans SC）遵循 SIL Open Font License，条款见 `assets/fonts/OFL.txt`。播放器图标取自原版项目资源，仅用于对齐原版视觉。
