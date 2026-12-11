# 本地开发任务入口（Windows-only 项目，统一用 pwsh 执行；需先安装 just：cargo install just 或 winget install Casey.Just）
# 前提：终端须已导入 VS 环境（INCLUDE/LIB 已设置），否则 ring 等 C 依赖会报 C1034 找不到 stdint.h；
# 普通 pwsh 可先在 vcvarsall.bat x64 后于同一 cmd 会话中运行，或直接打开「Developer PowerShell for VS 2022」。
set shell := ["pwsh", "-NoProfile", "-Command"]

default:
    @just --list

# 格式化
fmt:
    cargo fmt --all

# 快速检查：编译 + clippy（deny 级 lint 仍会报错；warn 级存量问题清零前不加 -D warnings）
check:
    cargo check --locked
    cargo clippy --all-targets --locked

# 单元测试（与 CI ci.yml 一致）
test:
    cargo test --locked

# 开发构建（debug = line-tables-only，PDB 已大幅瘦身）
dev:
    cargo build --locked

# 本地运行
run:
    cargo run --locked

# 快速 Release 构建（无 LTO、多 codegen units）；勿用于发布与性能基准，正式发布走 release
fast:
    cargo build --profile release-fast --locked

# 正式发布构建（thin LTO + opt-level s + codegen-units 1）
release:
    cargo build --release --locked

# 生成构建耗时报告并列出最慢 crate（产物在 target/cargo-timings/）
timings:
    ohmyrust timings --run

# ohmyrust 静态审计（24 条反模式规则）+ 环境诊断
audit:
    ohmyrust doctor --json
    ohmyrust audit

# 完整门禁：audit -> fmt -> clippy -> test -> doctest -> deny -> machete（缺失工具会标记 degraded）
gate:
    ohmyrust gate

# target/ 体积报告（dry-run，不删文件）
target-size:
    ohmyrust clean

# 回收过期构建指纹目录（默认每个包保留最近 3 个；加 -Force 才真删）
gc:
    .\scripts\gc-target.ps1

# 依赖重复版本与供应链概览
deps:
    ohmyrust deps
