# 项目开发与发版规范（AGENTS.md）

## 1. 更新日志（CHANGELOG.md）维护规范

- **每次代码改动都必须同步更新**根目录的 `CHANGELOG.md`，将变更条目写入顶部的 `## [Unreleased]` 区块下。
- 按变更类型分类记录（只保留有内容的分类）：
  - `### 新增`：新功能、新设置项、新支持能力
  - `### 修复`：Bug 修复、兼容性修正
  - `### 优化`：性能、内存、CPU、显存或交互体验改进
- 条目描述简洁明了、面向用户，不写内部实现废话。

## 2. 版本号管理规范

- **日常开发提交不要手动修改 `Cargo.toml` 中的版本号**。
- 版本号采用语义化三段式 `MAJOR.MINOR.PATCH`（`X.Y.Z`），**仅在触发 Release 工作流时自动递增**：
  - `patch`（默认）：修复 Bug 或小优化（`0.2.3` → `0.2.4`）
  - `minor`：新增功能且向下兼容（`0.2.3` → `0.3.0`）
  - `major`：重大架构变更或不兼容更新（`0.2.3` → `1.0.0`）
  - `none`：保持当前 `Cargo.toml` 版本号不变

## 3. Release 发布流程

- 在 GitHub 仓库进入 **Actions → Publish Release → Run workflow**，选择 `bump`（`patch` / `minor` / `major` / `none`）即可自动完成：
  1. 按所选位自动递增 `Cargo.toml` 与 `Cargo.lock` 版本号。
  2. 自动提取 `CHANGELOG.md` 中 `## [Unreleased]` 的内容作为本次 GitHub Release 的更新日志，并将其归档至 `## [vX.Y.Z] - YYYY-MM-DD`，重置空的 `## [Unreleased]`。
  3. 自动提交版本号与 `CHANGELOG.md` 变更回 `main` 分支，并构建发布便携版、安装器版与 ZIP 更新包。
