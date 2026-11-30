# taskbar-lyrics-rs

任务栏歌词工具的 GPUI 原生重写版（立项于 2026-11-29）。

替代 .NET WPF + WebView2 版 [ANYNC/TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics)（实测内存约 970 MB：
主进程 555 MB + Chromium 6 进程 416 MB）。目标：**总量 < 120 MB、单进程、逐词卡拉OK歌词**。

## 技术路线

- **UI**：`gpui-kit = "=0.11.0"`（Longbridge 维护，重导出 gpui-pre 快照为唯一 gpui 来源）。
  选型记录（2026-11-29）：zed 官方 crates.io 版停更于 0.2.2（2025-10），gpui-pre 是 zed 主干
  每周快照，是事实上的活跃发行线；kit 自带 75+ 组件（Editor 解决 InputHandler/IME、TitleBar
  拖动、图标、主题），歌词 overlay 本体两者无差别。锁版本缓解 pre-1.0 变动
- **播放器识别**：Windows SMTC（windows-rs `Media_Control`）。网易云客户端装有
  InfLink-rs 插件后 SMTC 完整（每秒进度、歌曲 ID `NCM-{id}` 走流派字段、高清封面）
- **歌词源**：网易云（ID 精确取词 + 标题搜索兜底）→ 后续 LRCLIB / QQ 音乐
- **开发环境**：Rust 1.100 MSVC；坑与模式见 `C:\Users\Skit1z\Desktop\Workspace\gpui-开发踩坑手册.md`
  （注意：手册 API 细节基于裸 gpui 0.2.2，与 gpui-pre 有差异，以 gpui-pre 源码为准）

## 里程碑

| 里程碑 | 内容 | 状态 |
|---|---|---|
| M1 | gpui 覆盖窗口：任务栏左侧定位、置顶、无边框透明、去 DWM 描边、不抢焦点 | ✅ |
| M2 | SMTC 监听：标题/歌手/实时进度（300ms 轮询 + 本地插值）+ 封面缩略图 + 播放控制 | ✅ |
| M3 | 网易云歌词：`NCM-{id}` 精确取词，搜索兜底；LRC + YRC 解析 + 翻译合并 | ✅ |
| M4 | 双行渲染：逐词卡拉OK高亮 + 翻译/下一行，跟随滚动；深浅色主题自适应 | ✅ |
| M4.5 | 方形封面（SMTC 缩略图）+ 封面点击弹出控制面板（上一首/播放暂停/下一首，原版同款 SVG） | ✅ |
| M5 | 托盘、设置、偏移校准、多显示器、开机启动 | 部分完成：托盘/设置/配置保存/拖动浮窗/开机启动已有；当前偏移为全局值，多显示器未完成 |
| M6 | 多歌词源（LRCLIB/QQ）、本地歌词、缓存 | 部分完成：本地 LRC、内存缓存、匹配记忆已有；多源、其他本地格式和磁盘缓存未完成 |
| M7 | WASAPI 频谱、SMTC 监视器、频谱调参 | 基础实现已有，参数、视觉和场景过渡仍需对齐 |

**尚未达到一比一复刻。** 功能、视觉、窗口行为和性能的当前差距见[复刻核对清单](docs/replica-audit.md)。上表“已有”不等于逐项实机验收通过。

本轮 Windows 窗口、偶发动画缺帧、材质、字体及验证误判的经验见 [GPUI Windows 踩坑记录](docs/gpui-windows-pitfalls.md)。

## 结构

```
src/
├── main.rs        # 入口：gpui Application + 覆盖窗口
├── overlay.rs     # M1 窗口定位/置顶/不抢焦点（Win32）
├── smtc.rs        # M2 系统媒体会话监听
├── netease.rs     # M3 网易云歌词 API
├── lyrics.rs      # M3 LRC/YRC 解析 + 翻译合并 + 当前句定位
└── ui.rs          # M4 歌词渲染
```

## 运行

```bash
cargo run --release
```

需要正在运行的、向 SMTC 完整上报的播放器（网易云需 InfLink-rs 插件）。

## 已知取舍

- 当前主屏任务栏模式已使用任务栏子窗口嵌入，任务栏隐藏时歌词随之隐藏；多屏、边缘任务栏与全部 DPI 组合仍需对齐。
- 歌词获取仅网易云单源起步；多源匹配分数策略（主版本 80/90 分规则）后续里程碑对齐
