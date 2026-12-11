# 代码健康审计（ohmyrust）

本仓库使用 [ohmyrust](https://github.com/agnogad/ohmyrust) 做静态代码健康审计：它对 `unsafe`、
`unwrap`、静默丢弃错误、裸 `bool` 参数等给出可执行的告警，并把「逐条豁免」当作需要解释的行为。

## 命令

```bash
# 全仓库审计（默认规则集）
ohmyrust audit --cwd .

# 只看某几条规则
ohmyrust audit --cwd . --rule PROD_UNWRAP,SILENT_ERROR_DROP,UNDOCUMENTED_UNSAFE

# 跳过不是 Rust 源码的临时文件
ohmyrust audit --cwd . --exclude _argus_cards.rs,_argus_mod.rs

# CI 门禁：任一 error 或 warning 都失败
ohmyrust gate --strict --receipt
```

审计不读写构建产物，可随时执行；本项目**没有**把它接进 CI（`ci.yml` 仍只跑 `cargo test`）。
`[lints]` 已于 2026-12-10 分级启用（见下文「分级启用 [lints]」）。

构建产物回收与任务入口：

```bash
just gc          # 或 pwsh -File scripts/gc-target.ps1（默认预演，-Force 才删）
ohmyrust clean --apply   # 回收 incremental 缓存
just check       # cargo check + clippy（deny 级 lint 报错，warn 级为存量待清）
```

## 当前基线

| 阶段 | error | warning | 说明 |
| --- | --- | --- | --- |
| 优化前 | 450 | 139 | 主要是 302 条未注明原因的 `unsafe`、125 处生产代码 `unwrap` |
| 优化后 | **0** | **123** | 剩余全部为结构性问题（裸 `bool` 参数、超长文件等），见下表 |
| 豁免后（2026-12-10） | **0** | **44** | `RAW_BOOL_PARAM` 已登记豁免（`.ohmyrust/project.json`）；其中 7 处多 bool 纯逻辑函数已改为命名输入结构体，剩余 72 条 |
| 全量处理后（2026-12-10） | **0** | **35** | 72 条存量裸 `bool` 参数已全部改为枚举/命名输入结构体（仅剩内联豁免的 6 处源码保留点与 1 条草稿文件告警）；`BLOCKING_IN_ASYNC_FILE` / `UNBOUNDED_CHANNEL` 已逐处核实并加内联豁免 |

当前 35 条 warning（另有 18 条被豁免）的构成：

| 规则 | 数量 | 处理策略 |
| --- | --- | --- |
| `RAW_BOOL_PARAM` | 1 | 仅剩 `_argus_cards.rs` 草稿文件 1 条（删/移该文件即清零）；源码内 7 处保留点（`From<bool>` 适配 ×2、`config::with`、AtomicBool 镜像 setter ×4）已改内联豁免。clippy 侧这 5 个源码签名仍会 warn（不认 ohmyrust 内联豁免），warn 级保留可见 |
| `CLONE_DENSITY` | 15 | 部分 `.clone()` 是跨线程/`'static` 必需的，需要按文件评估（已消除 13 处多余克隆，1 个文件退出超限） |
| `LARGE_FILE_LOC` | 16 | 超过 800 行的文件需要拆分模块（新增类型定义使 2 个文件越过阈值） |
| `BLOCKING_IN_ASYNC_FILE` | 0 | 8 处已核实为同步/专用线程路径，逐处加内联豁免并注明理由 |
| `UNBOUNDED_CHANNEL` | 0 | 3 处已核实有意为之，逐处加内联豁免并注明理由 |
| `ALLOW_WITHOUT_REASON` | 3 | 位于仓库根目录未纳入版本管理的草稿文件 |

## 约定

### unsafe

每个 `unsafe` 块/函数/`impl` 的正上方（或同一行行尾）必须有 `// SAFETY:` 说明，讲清「为什么这里
满足安全前置条件」。**写在块内部的注释不算**，块与注释之间不能隔代码行。

```rust
// SAFETY: `buffer` 是 85 个 `u16` 的栈数组，长度与 `count` 一致，返回长度已做边界检查。
let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), 85) };
```

### 逐条豁免

确属不可避免时，用工具识别的豁免语法，并且必须写原因：

```rust
// ohmyrust:allow TRANSMUTE_USAGE reason="GetProcAddress 返回的 FARPROC 没有类型化签名，这是唯一可用的转换"
let function: unsafe extern "system" fn(*mut c_void) -> i32 =
    unsafe { std::mem::transmute(address) };
```

注意：豁免必须写在被标记代码的**上一行或同一行行尾**，写在下一行不生效。

### 错误处理

- 生产代码（非 `#[cfg(test)]`）不使用 `unwrap()` / `expect()`；改为记录日志 + 降级，或向上返回
  `Result`。
- 有意忽略错误（例如日志/缓存清理）必须写成 `let _best_effort = ...;` 并加一行注释说明原因，
  不要用裸 `let _ = ...`。
- 不要用 `unwrap_or_default()` 掩盖「失败即意味着状态不可用」的场景——那只是把 panic 换成了
  更难排查的空数据。
- 锁一律用毒化恢复：`lock().unwrap_or_else(|poisoned| poisoned.into_inner())`。

### `#[allow]`

所有 `#[allow(...)]` 都要带 `reason = "..."`；能用 `#[expect]` 的地方优先用 `#[expect]`，
这样 lint 消失时编译器会提示删除过期的豁免。

## 分级启用 `[lints]`（2026-12-10）

`ohmyrust init --apply` 写入的 `[lints]` 模板做了一处分级调整后启用，并以实际 clippy 运行验证（`cargo clippy --all-targets` 退出码 0）：

- **deny 保持**：`undocumented_unsafe_blocks`、`unwrap_used`、`expect_used`、`panic`、
  `allow_attributes_without_reason`、`await_holding_lock`、`dbg_macro`。启用时仅命中 2 处
  单行 `impl Drop`（SAFETY 注释被同行代码隔开），已展开修复；测试代码里的 `panic!` 断言
  通过 `clippy.toml` 的 `allow-panic-in-tests` 豁免。
- **`fn_params_excessive_bools` 降为 warn**：存量裸 `bool` 参数已全部迁移（多 bool 改命名输入结构体、单 bool 改两态枚举），
  仅剩 5 个签名仍会 warn（内联豁免的 `config::with` 与 4 个 AtomicBool setter；clippy 不认 ohmyrust 内联豁免）。
  这几处若将来连同内部存储一起改枚举，可再考虑恢复 deny；在此之前保持 warn。
- **`unsafe_code`（rustc 级）降为 allow**：本项目 FFI 密集，该 warn 对每个 unsafe 块刷一条
  （310 条）纯属噪声；SAFETY 文档要求由 clippy 的 `undocumented_unsafe_blocks = "deny"` 强制。
- **warn 级存量**：`cast_*`（约 190 条，多为 UI 坐标换算）、`redundant_clone`、`allow_attributes` 等
  共约 540 条，按文件渐进清理，不要一次性批量改（容易顺手改错语义）。

日常 `cargo build` 只受 rustc 级 lint 影响；clippy 在 `just check` / `ohmyrust gate` 时运行，
deny 级命中会让检查失败，warn 级不阻断。

## 后续专项（已记录的真实隐患）

1. `RAW_BOOL_PARAM` 已清零（仅剩内联豁免的 6 处源码保留点与 `_argus_cards.rs` 草稿 1 条）；`Motion::target` 的 `From<bool>` 适配层可在设置页 bool 调用点迁完后收紧签名并删除。
2. `LARGE_FILE_LOC` 14 个文件：`src/views/ui/mod.rs`（2000+ 行）、`src/config.rs`、
   `src/desktop/overlay/mod.rs` 优先拆分。
3. `BLOCKING_IN_ASYNC_FILE` 8 处：`src/media/netease.rs` 的缓存读写移入 `spawn_blocking`。
4. `src/desktop/single_instance.rs` `restore_lock`：恢复已存在的锁文件时不会关闭已拿到的句柄，
   存在句柄泄漏。
5. `src/media/lyric_cache.rs`：Windows 上「先删后改名」不是原子操作，目标被占用（杀软/索引器）
   时缓存写入会失败。
6. `src/config_migration.rs`：迁移写入临时文件后若 `rename` 失败，迁移会静默不生效并留下
   `.migrate.tmp`；`migrate()` 目前没有错误通道。
7. `src/updater.rs` `replace_running_portable`：回滚改名失败后原路径没有可执行文件，目前只记录
   日志，没有恢复动作。
8. `src/media/spectrum.rs`：`static mut DEBUG_HANDLE / MONITOR_HANDLE` 用 `as_ref()` 取引用，
   在 Stacked Borrows 下属于边缘用法（Rust 2024 会直接报错），后续改为 `AtomicPtr`。
9. `src/desktop/overlay/avoidance.rs`：`SAFEARRAY` 元素类型未校验就按 `VT_DISPATCH` 读取。
