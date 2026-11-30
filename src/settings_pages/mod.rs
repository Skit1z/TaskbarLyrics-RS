//! 设置页实现模块。每个文件由独立 agent 负责，避免多 worktree 争抢 settings.rs。
pub mod onboarding;
pub mod sources;
pub mod lyrics;
pub mod appearance;
pub mod general;
pub mod spectrum;
