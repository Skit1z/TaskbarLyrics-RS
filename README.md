> [!WARNING]
> **浮窗模式暂时不可用**，目前请使用「任务栏嵌入」模式。

<p align="center">
  <img src="docs/images/readme-hero-rs.png" alt="TaskbarLyrics RS — Rust + GPUI 原生重写版" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS/releases/latest"><img src="https://img.shields.io/github/v/release/Skit1z/TaskbarLyrics-RS?style=flat&amp;label=release&amp;labelColor=202124&amp;color=58a6ff" alt="最新版本"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=flat&amp;labelColor=202124" alt="license: MIT"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/language-Rust-orange?style=flat&amp;labelColor=202124" alt="language: Rust"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/UI-GPUI-blue?style=flat&amp;labelColor=202124" alt="UI: GPUI"></a>
  <a href="https://github.com/Skit1z/TaskbarLyrics-RS"><img src="https://img.shields.io/badge/platform-Windows%2010%2B-0078d4?style=flat&amp;labelColor=202124" alt="platform: Windows 10+"></a>
</p>

<p align="center">
  把同步歌词直接融进 Windows 任务栏，用 Rust + GPUI 原生重写，轻快、省内存、不折腾。
</p>

## 为什么做这个项目

原版 [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics) 很好用，但它是 .NET WPF + WebView2 架构，跑起来会带出一整串浏览器子进程。这个项目用 **Rust + GPUI** 从头原生重写了一遍，去掉了 .NET 和 WebView2 依赖，只留一个干净的单进程原生程序。

| 维度 | 原版 TaskbarLyrics | TaskbarLyrics RS |
| --- | --- | --- |
| 技术栈 | .NET + WPF + WebView2 | Rust + GPUI（原生渲染） |
| 进程数 | 主进程 + 多个 WebView2 子进程 | **单进程** |
| 分发方式 | 多文件目录，依赖 WebView2 Runtime | **单文件 EXE**（字体与图标内嵌，拷走即用） |
| 歌词来源 | 在线匹配 + 本地歌词 | 网易云 / QQ 音乐 / 酷狗 / LRCLIB 四源并发 + 本地 `.lrc/.qrc/.krc` 与音频内嵌歌词 |
| 离线行为 | 依赖多组件运行 | 常规启动完全离线，按需取词与手动检查更新 |

## 主要功能

- **任务栏嵌入歌词**：贴合任务栏空白区域，置顶且不抢焦点，支持多显示器跟踪与任务栏图标避让。
- **逐词卡拉 OK**：羽化扫描、长句平滑跟随、双行翻译/下一行、单行模式、自定义字体/颜色与深浅主题，内置思源黑体 Regular / Bold。
- **快捷控制面板**：点击封面弹出 360×124 模糊质感面板，支持切歌、暂停播放、进度条点击与拖拽定位；无封面时自动回退为对应播放器图标。
- **实时音频频谱**：基于 WASAPI loopback + FFT，支持四种显示策略与参数微调。
- **完整系统集成**：全局快捷键、开机自启、系统托盘、单实例激活、磁盘歌词缓存（TTL + LRU）、原版 `settings.json` 一键迁移，以及 15 页图形化设置界面。

## 支持的播放器

| 播放器 | 支持情况 | 说明 |
| --- | --- | --- |
| QQ 音乐 | 支持 | SMTC 信息完整，在线歌词稳定 |
| 网易云音乐 | 支持（建议装插件） | 安装 [inflink-rs](https://github.com/apoint123/inflink-rs) 可获得完整进度与精确歌曲 ID |
| 酷狗音乐 | 有限支持 | 部分版本时间轴不完整 |
| Spotify | 支持 | 歌名/歌手可用，走在线匹配 |
| Apple Music | 支持 | 曲目信息完整，时间轴视版本而定 |
| 汽水音乐 | 支持 | 视客户端版本提供 SMTC 会话 |
| foobar2000 | 支持（需插件） | 需安装 [foo_mediacontrol](https://github.com/ungive/foo_mediacontrol) |
| 浏览器标签页 | 支持 | 作为媒体会话时自动识别，默认优先级靠后 |

## 下载与使用

**[下载最新版本 →](https://github.com/Skit1z/TaskbarLyrics-RS/releases/latest)**

1. 在 Release 页面下载 `Setup.exe` 安装，或直接下载 `Portable.exe` 单文件版运行。
2. 启动后程序常驻系统托盘，打开音乐播放器即可在任务栏看到歌词。
3. 右键托盘图标打开设置，可自由调整外观、播放源优先级、快捷键、单曲偏移与本地歌词目录。

> 系统要求：Windows 10 / 11 (x64)，无需额外安装 .NET 或 WebView2。

## 常见问题

- **歌词没出来？** 检查托盘菜单是否开启了“显示歌词”，并在「播放源」里确认已启用当前播放器；网易云用户建议配合 `inflink-rs` 使用。
- **歌词配错了？** 打开设置里的「歌词匹配」手动选一条正确的候选，点“使用并记住”即可。
- **歌词快了或慢了？** 整体偏移用全局校准，单首歌不同步可以在「单曲偏移」里单独微调。

<details>
<summary><strong>本地数据与日志路径</strong></summary>

- 配置文件：`%APPDATA%\taskbar-lyrics-rs\config.json`
- 单曲偏移：`%APPDATA%\taskbar-lyrics-rs\track-offsets.json`
- 歌词缓存：`%APPDATA%\taskbar-lyrics-rs\lyric-cache`
- 运行日志：`%APPDATA%\taskbar-lyrics-rs\logs`（单文件 5 MiB 轮转，保留 7 天）

</details>

## 从源码构建

需要 Windows x64 与 Rust MSVC 工具链：

```powershell
git clone https://github.com/Skit1z/TaskbarLyrics-RS.git
cd TaskbarLyrics-RS
cargo build --release
.\target\release\taskbar-lyrics-rs.exe
```

## 致谢

- [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)：原版项目与交互设计参考。
- [BetterLyrics](https://github.com/jayfunc/BetterLyrics)、[Lyricify Lyrics Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper)：歌词检索与解析思路参考。
- [Longbridge gpui-kit](https://github.com/longbridge/gpui-kit)：GPUI 组件支持。

## 许可证

本项目基于 [MIT License](LICENSE) 开源。内置思源黑体（Source Han Sans SC）遵循 SIL Open Font License，详见 `assets/fonts/OFL.txt`。
