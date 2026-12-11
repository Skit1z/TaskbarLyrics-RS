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
  把同步歌词直接融进 Windows 任务栏，用 Rust + GPUI 原生重写，常驻内存降低10倍。
</p>

## 为什么重写

重写 [TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)，主要是降低内存占用，一个歌词显示还要占用大几百MB，让本就寸土寸金的内存更加捉襟见肘。

原版通过 .NET、WPF 和 WebView2 显示歌词。RS 改用 Rust 和 GPUI，让歌词、设置和控制面板在同一个应用进程内原生渲染，省去 WebView2 进程组。重写也针对画面更新、音频采集和图像资源的生命周期做了优化。

### 性能比对

| 维度 | 原版 TaskbarLyrics | TaskbarLyrics RS |
| --- | --- | --- |
| 常驻开销 | WPF 主进程和 WebView2 子进程共同承担界面运行开销 | 常驻界面由一个原生应用进程承担。歌词、设置和控制面板共用这套运行环境 |
| CPU 与渲染 | 歌词页面由 WebView2 渲染，原版已有可见性判断和频谱动画门控 | 按歌词状态调度帧。逐字扫描和过渡保留高刷新，静止歌词减少主动刷新。窗口隐藏且空闲时降低窗口维护频率 |
| 音频频谱 | 原版有独立的系统音频采集服务，可停止采集会话 | 日常只在歌曲播放、窗口可见且需要显示频谱时采集；调参预览可单独请求采集 |
| 内存与显存 | WPF 和 WebView2 分别持有界面与渲染资源 | 歌词数据共享；封面在后台处理后按展示尺寸上传；替换封面、演示预览离开视口时释放对应图像资源 |
| 多屏悬浮 | 主歌词窗口和镜像歌词窗口使用 WebView2，播放控件与材质分别合成 | 各屏共享曲目、歌词和封面，每屏仍有自己的原生窗口与合成资源。多开屏幕、模糊和动态歌词都会增加绘制负担 |

### 内存实测

在同一台 Windows 11 机器上，按真实使用场景同一段时间内对照采样：任务栏嵌入歌词、宽度 420、缩放 100%、双行显示、显示封面、思源黑体 Bold，频谱和常驻模糊背景关闭，采样期间同一首歌曲正在播放。原版用 1.7.6 正式安装版 + 真实配置的独立副本隔离启动，RS 为实际常驻运行的 v1.0 已安装实例。原版两轮各自重新启动，RS 全程连续采样；每轮启动后等 22 秒，每 2 秒采样一次，共 20 个进程树样本，按 PID 用 Windows 性能计数器累加整棵进程树。

| 指标 | 原版 1.7.6 | RS v1.0 | 本次差异 |
| --- | ---: | ---: | ---: |
| 私有工作集（实际驻留的私有物理内存） | **308.3 MiB** | **31.1 MiB** | 少 277.2 MiB，约 **89.9%** |
| 私有字节（进程私有提交量） | **482.8 MiB** | **202.9 MiB** | 少 279.9 MiB，约 **58.0%** |
| 本次采样的进程数 | 7（含 6 个 WebView2 子进程） | 1 | 少 6 个 |

表中使用各版的中位数。这次测的是播放中的日常常驻场景，多屏悬浮、展开面板、频谱开启等开销仍需单独测量。 [内存采样方法与完整范围](docs/replica-audit.md#内存实测)

## 主要功能

- **任务栏嵌入与悬浮窗口**：支持贴合任务栏空白区域（多显示器跟踪、Windows 11 UIA 图标自动避让、置顶不抢焦点），也可一键切换为可自由拖动与调整宽度的独立悬浮窗口。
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

## 代码审计

仓库使用 [ohmyrust](https://github.com/agnogad/ohmyrust) 做静态健康检查，覆盖 `unsafe` 未注明原因、生产代码 `unwrap`、静默丢弃错误、裸 `bool` 参数等：

```powershell
cargo install ohmyrust
ohmyrust audit --cwd .
```

当前基线是 0 error。规则、豁免写法、剩余告警的处理计划见 [docs/code-quality-audit.md](docs/code-quality-audit.md)。

## 致谢

- [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)：原版项目与交互设计参考。
- [BetterLyrics](https://github.com/jayfunc/BetterLyrics)、[Lyricify Lyrics Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper)：歌词检索与解析思路参考。
- [Longbridge gpui-kit](https://github.com/longbridge/gpui-kit)：GPUI 组件支持。

## 许可证

本项目基于 [MIT License](LICENSE) 开源。
