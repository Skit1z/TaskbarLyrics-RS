//! 更新器：GitHub Releases 版本检查、SHA-256 校验、Zip 暂存与事务式安装/回滚。
//!
//! 公开入口：
//! - `check_update` / `check_latest`：查询配置仓库的最新稳定版（默认 `Skit1z/TaskbarLyrics-RS`，
//!   可用 `TASKBAR_LYRICS_UPDATE_REPO=owner/repo` 覆盖）。
//! - `download_update`：把命中资产下载到临时更新目录并校验 SHA-256，写出 `.sha256` 伴随文件。
//! - `install_update`：校验包 → 解压到 staging → 写 journal → 逐文件备份/替换 → 提交；
//!   任一步失败都按 journal 回滚。
//! - `rollback`：按 journal 恢复未完成的事务；`recover_pending_on_startup` 供 main 启动时调用。
//!
//! 所有联网都只在显式 CLI 入口触发，默认启动不会访问网络。

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const DEFAULT_REPOSITORY: &str = "Skit1z/TaskbarLyrics-RS";
const REPOSITORY_ENV: &str = "TASKBAR_LYRICS_UPDATE_REPO";
const CURRENT_VERSION_ENV: &str = "TASKBAR_LYRICS_CURRENT_VERSION";
const DIGEST_ENV: &str = "TASKBAR_LYRICS_EXPECT_SHA256";
const PRODUCT: &str = "taskbar-lyrics-rs";
const SCHEMA_VERSION: u32 = 1;

const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_RELATIVE_LEN: usize = 240;
const PHASES: [&str; 5] = ["Prepared", "BackedUp", "Installed", "Committed", "Recovered"];

/// 设置页展示用的异步更新检查与下载安装状态。
#[derive(Debug, Clone)]
pub enum UpdateUiState {
    Idle,
    Checking,
    UpToDate(String),
    Available(UpdateInfo),
    Downloading {
        info: UpdateInfo,
        downloaded: u64,
        total: u64,
    },
    Ready { info: UpdateInfo, package: PathBuf },
    Installing {
        info: UpdateInfo,
    },
    Restarting {
        tag: String,
    },
    Error {
        message: String,
        available: Option<UpdateInfo>,
    },
}

static UPDATE_UI_STATE: std::sync::LazyLock<std::sync::Mutex<UpdateUiState>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(UpdateUiState::Idle));
static UPDATE_UI_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn set_ui_state(next: UpdateUiState) {
    *UPDATE_UI_STATE.lock().unwrap() = next;
    UPDATE_UI_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

fn publish_check_result(expected_version: u64, next: UpdateUiState) -> bool {
    let mut state = UPDATE_UI_STATE.lock().unwrap();
    if UPDATE_UI_VERSION.load(std::sync::atomic::Ordering::SeqCst) != expected_version
        || matches!(*state, UpdateUiState::Checking | UpdateUiState::Downloading {..} | UpdateUiState::Ready {..} | UpdateUiState::Installing {..} | UpdateUiState::Restarting {..}) { return false; }
    *state = next;
    UPDATE_UI_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    true
}

/// 界面状态变更代次：设置「关于」页用于按变化刷新进度，空闲时零重绘。
pub fn ui_state_version() -> u64 {
    UPDATE_UI_VERSION.load(std::sync::atomic::Ordering::SeqCst)
}

/// 读取最近一次界面更新检查的状态。
pub fn latest_ui_state() -> UpdateUiState {
    UPDATE_UI_STATE.lock().unwrap().clone()
}

/// 在后台线程发起一次 GitHub Releases 检查；若正在检查或下载安装中则忽略重复请求。
pub fn trigger_check_async() {
    {
        let mut state = UPDATE_UI_STATE.lock().unwrap();
        if matches!(
            *state,
            UpdateUiState::Checking
                | UpdateUiState::Downloading { .. }
                | UpdateUiState::Ready { .. }
                | UpdateUiState::Installing { .. }
                | UpdateUiState::Restarting { .. }
        ) {
            return;
        }
        *state = UpdateUiState::Checking;
        UPDATE_UI_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    std::thread::spawn(|| {
        let next = match check_latest() {
            Ok(Some(info)) if info.has_update => UpdateUiState::Available(info),
            Ok(Some(info)) => UpdateUiState::UpToDate(info.current_version),
            Ok(None) => UpdateUiState::UpToDate(current_version()),
            Err(err) => UpdateUiState::Error {
                message: err.to_string(),
                available: None,
            },
        };
        set_ui_state(next);
    });
}

/// Download first; replacing files and restarting requires the separate Ready action.
pub fn trigger_update_async() {
    let (info, prepared) = {
        let mut state = UPDATE_UI_STATE.lock().unwrap();
        let (info, prepared) = match &*state {
            UpdateUiState::Available(info) | UpdateUiState::Error { available: Some(info), .. } => (info.clone(), None),
            UpdateUiState::Ready { info, package } => (info.clone(), Some(package.clone())),
            _ => return,
        };
        *state = if prepared.is_some() { UpdateUiState::Installing { info: info.clone() } }
            else { UpdateUiState::Downloading { info: info.clone(), downloaded: 0, total: preferred_download_size(&info) } };
        UPDATE_UI_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        (info, prepared)
    };
    let failure = info.clone();
    if let Err(error) = std::thread::Builder::new().name("update-installer".into()).spawn(move || {
        let result = if let Some(package) = prepared { install_prepared_update(&info, &package) }
            else { prepare_update(&info) };
        if let Err(error) = result {
            crate::log_error!("update failed: {error:#}");
            set_ui_state(UpdateUiState::Error { message: format!("更新失败：{error}"), available: Some(info) });
        }
    }) {
        set_ui_state(UpdateUiState::Error { message: format!("无法启动更新任务：{error}"), available: Some(failure) });
    }
}

#[derive(Serialize, Deserialize)]
struct PreparedDownload { info: UpdateInfo, package: PathBuf, digest: String, executable: PathBuf }

fn prepared_manifest() -> Result<PathBuf> { Ok(updates_base_dir()?.join("prepared-update.json")) }

fn prepared_package_valid(pending: &PreparedDownload, downloads: &Path, current: &str, executable: &Path) -> Result<()> {
    if pending.executable != executable { bail!("cached update belongs to another installation"); }
    if !is_newer_version(&pending.info.version, current) { bail!("cached version is already installed"); }
    let package = fs::canonicalize(&pending.package).context("cached package missing")?;
    let downloads = fs::canonicalize(downloads).context("download directory missing")?;
    if !package.starts_with(downloads) { bail!("cached package is outside download directory"); }
    verify_file_sha256(&package, &pending.digest)
}

/// Restore only a verified newer download, on a worker so hashing cannot stall startup.
pub fn restore_prepared_update() {
    let version = ui_state_version();
    std::thread::spawn(move || {
        let read = || -> Result<PreparedDownload> {
            let path = prepared_manifest()?;
            if fs::metadata(&path)?.len() > 64 * 1024 { bail!("cached update metadata is too large"); }
            let pending: PreparedDownload = serde_json::from_slice(&fs::read(path)?)?;
            prepared_package_valid(&pending, &updates_base_dir()?.join("downloads"), &current_version(), &std::env::current_exe()?)?;
            Ok(pending)
        };
        if let Ok(pending) = read() {
            publish_check_result(version, UpdateUiState::Ready { info: pending.info, package: pending.package });
        }
    });
}

fn is_portable_executable(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().contains("portable"))
}

fn preferred_download_size(info: &UpdateInfo) -> u64 {
    let portable = std::env::current_exe()
        .ok()
        .is_some_and(|exe| is_portable_executable(&exe));
    if portable && info.portable_size > 0 {
        info.portable_size
    } else if installed_executable(&std::env::current_exe().unwrap_or_default()) && info.installer_asset_name.is_some() {
        info.installer_size
    } else { info.size }
}

/// 格式化下载进度文案（用于设置「关于」页展示）。
pub fn format_download_progress(tag: &str, downloaded: u64, total: u64) -> String {
    let dl_mb = downloaded as f64 / (1024.0 * 1024.0);
    if total > 0 {
        let total_mb = total as f64 / (1024.0 * 1024.0);
        let pct = ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
        format!("正在下载 {tag}（{pct:.0}% · {dl_mb:.1} / {total_mb:.1} MB）…")
    } else if downloaded > 0 {
        format!("正在下载 {tag}（{dl_mb:.1} MB）…")
    } else {
        format!("正在连接并下载 {tag}…")
    }
}

fn installed_executable(executable: &Path) -> bool {
    executable.parent().is_some_and(|root| root.join("Uninstall.exe").is_file())
}

fn prepare_update(info: &UpdateInfo) -> Result<()> {
    let executable = std::env::current_exe().context("locate executable")?;
    let report = |downloaded, total| set_ui_state(UpdateUiState::Downloading { info: info.clone(), downloaded, total });
    let package = if installed_executable(&executable) {
        let (Some(name), Some(url)) = (&info.installer_asset_name, &info.installer_download_url)
            else { bail!("此版本未提供安装包，请打开发布页手动更新"); };
        download_asset_with_progress(&info.version, &info.current_version, name, url,
            info.installer_digest.as_deref(), info.installer_size, true, &report)?
    } else if is_portable_executable(&executable) && info.portable_asset_name.is_some() {
        let (Some(name), Some(url)) = (&info.portable_asset_name, &info.portable_download_url)
            else { bail!("portable asset is incomplete"); };
        download_asset_with_progress(&info.version, &info.current_version, name, url,
            info.portable_digest.as_deref(), info.portable_size, true, &report)?
    } else { download_update_with_progress(info, &report)? };
    let digest = digest_from_listing(&fs::read_to_string(sidecar_path(&package))?, package.file_name().and_then(|n| n.to_str()))
        .context("download has no verified digest")?;
    let pending = PreparedDownload { info: info.clone(), package: package.clone(), digest, executable };
    let manifest = prepared_manifest()?;
    let temporary = manifest.with_extension("json.tmp");
    let mut file = File::create(&temporary)?;
    serde_json::to_writer(&mut file, &pending)?;
    file.sync_all()?; drop(file);
    if manifest.exists() { fs::remove_file(&manifest)?; }
    fs::rename(temporary, manifest)?;
    set_ui_state(UpdateUiState::Ready { info: info.clone(), package });
    Ok(())
}

fn install_prepared_update(info: &UpdateInfo, package: &Path) -> Result<()> {
    let pending: PreparedDownload = serde_json::from_slice(&fs::read(prepared_manifest()?)?)?;
    if pending.package != package || pending.info.version != info.version { bail!("prepared update changed"); }
    let executable = std::env::current_exe()?;
    prepared_package_valid(&pending, &updates_base_dir()?.join("downloads"), &current_version(), &executable)?;
    if package.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with("-setup.exe")) {
        let root = executable.parent().context("installation directory missing")?;
        let mut command = installer_command(package, root);
        launch_command_and_exit(&mut command, &info.tag)
    } else if package.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("exe")) {
        let target = replace_running_portable(&executable, package)?;
        launch_and_exit(&target, &info.tag)
    } else {
        install_update(package)?;
        launch_and_exit(&executable, &info.tag)
    }
}

fn installer_command(installer: &Path, root: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(installer);
    command.args(["/P", "/UPDATE", "/R"]);
    // NSIS owns everything after /D=, including spaces. It must be last and unquoted.
    command.raw_arg(format!("/D={}", root.display()));
    command
}

fn replace_running_portable(current_exe: &Path, downloaded: &Path) -> Result<PathBuf> {
    let stale = current_exe.with_extension("replace-old");
    let _ = fs::remove_file(&stale);
    fs::rename(current_exe, &stale).context("rename running portable exe")?;
    if let Err(err) = durable_copy(downloaded, current_exe) {
        let _ = fs::rename(&stale, current_exe);
        return Err(err);
    }
    Ok(current_exe.to_path_buf())
}

fn launch_and_exit(executable: &Path, tag: &str) -> Result<()> {
    launch_command_and_exit(&mut std::process::Command::new(executable), tag)
}

fn launch_command_and_exit(command: &mut std::process::Command, tag: &str) -> Result<()> {
    crate::config::flush().context("save settings before restart")?;
    set_ui_state(UpdateUiState::Restarting {
        tag: tag.to_string(),
    });
    // 必须先释放单实例锁文件句柄，确保新拉起的进程能立即成为主实例而不退出。
    crate::single_instance::release();
    if let Err(error) = command.spawn() {
        crate::single_instance::restore_lock().context("restore single instance after launch failure")?;
        return Err(error).with_context(|| "launch verified update");
    }
    std::thread::sleep(Duration::from_millis(150));
    std::process::exit(0);
}

/// 启动后台定时自动检查更新调度器（延迟 `initial_delay_secs` 秒后首次检查，之后每 `interval_secs` 秒检查一次）。
/// 发现新版本时更新共享状态并发送一次托盘气泡通知；设置环境变量 `TASKBAR_LYRICS_DISABLE_AUTO_UPDATE=1` 可关闭。
pub fn start_auto_check_scheduler(initial_delay_secs: u64, interval_secs: u64) {
    if std::env::var("TASKBAR_LYRICS_DISABLE_AUTO_UPDATE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return;
    }
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("update-scheduler".into())
        .spawn(move || {
            let mut last_notified_tag = String::new();
            std::thread::sleep(Duration::from_secs(initial_delay_secs));
            loop {
                let expected_version = ui_state_version();
                match check_latest() {
                    Ok(Some(info)) if info.has_update => {
                        let tag = info.tag.clone();
                        let published = publish_check_result(expected_version, UpdateUiState::Available(info));
                        if published && last_notified_tag != tag {
                            last_notified_tag = tag.clone();
                            crate::tray::notify_info(
                                "发现新版本",
                                &format!("TaskbarLyrics RS {tag} 已发布，可在设置「关于」页点击「立即更新」。"),
                            );
                        }
                    }
                    Ok(Some(info)) => {
                        publish_check_result(expected_version, UpdateUiState::UpToDate(info.current_version));
                    }
                    Ok(None) => {
                        publish_check_result(expected_version, UpdateUiState::UpToDate(current_version()));
                    }
                    Err(err) => {
                        crate::log_warn!("auto update check failed: {err}");
                    }
                }
                std::thread::sleep(Duration::from_secs(interval_secs.max(3600)));
            }
        })
        .ok();
}

/// 一次版本检查的结果。`check_update` 只在存在更新时返回 `Some`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    /// 规范化后的目标版本，例如 `1.2.3`。
    pub version: String,
    /// GitHub 原始 tag，例如 `v1.2.3`。
    pub tag: String,
    /// 当前运行版本。
    pub current_version: String,
    /// 发布页地址。
    pub release_url: String,
    /// 命中的 zip 资产名。
    pub asset_name: String,
    /// 资产下载地址。
    pub download_url: String,
    /// GitHub 资产上的 `sha256:...` 摘要（若有）。
    pub digest: Option<String>,
    /// 资产字节数。
    pub size: u64,
    /// `version > current_version`。
    pub has_update: bool,
    /// 安装版优先使用同一安装器显示更新进度，并保留原安装位置。
    #[serde(default)]
    pub installer_asset_name: Option<String>,
    #[serde(default)]
    pub installer_download_url: Option<String>,
    #[serde(default)]
    pub installer_digest: Option<String>,
    #[serde(default)]
    pub installer_size: u64,
    /// 可选单文件便携版资产（`*-Portable.exe`）。
    #[serde(default)]
    pub portable_asset_name: Option<String>,
    #[serde(default)]
    pub portable_download_url: Option<String>,
    #[serde(default)]
    pub portable_digest: Option<String>,
    #[serde(default)]
    pub portable_size: u64,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Journal {
    schema_version: u32,
    product: String,
    transaction_id: String,
    root: String,
    previous_version: String,
    target_version: String,
    operation_kind: String,
    phase: String,
    backed_up: Vec<String>,
    installed: Vec<String>,
}

/// 解析 `v?MAJOR.MINOR.PATCH`（可带 `+build` 元数据），禁止前导零。
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let core = text.split('+').next().unwrap_or(text);
    let core = core
        .strip_prefix('v')
        .or_else(|| core.strip_prefix('V'))
        .unwrap_or(core);
    if core.is_empty() || core.len() > 32 {
        return None;
    }
    let mut parts = core.split('.');
    let major = parse_component(parts.next()?)?;
    let minor = parse_component(parts.next()?)?;
    let patch = parse_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_component(part: &str) -> Option<u64> {
    if part.is_empty() || part.len() > 10 || (part.len() > 1 && part.starts_with('0')) {
        return None;
    }
    part.parse::<u64>().ok()
}

/// 版本比较；无法解析的版本视为比任何合法版本更旧。
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    match (parse_version(left), parse_version(right)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => left.cmp(right),
    }
}

/// `candidate` 是否为比 `current` 更新的合法版本。
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Ordering::Greater
}

fn normalize_version(text: &str) -> Option<String> {
    parse_version(text).map(|(a, b, c)| format!("{a}.{b}.{c}"))
}

fn current_version() -> String {
    std::env::var(CURRENT_VERSION_ENV)
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
        .split('+')
        .next()
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string()
}

fn repository() -> (String, String) {
    let raw = std::env::var(REPOSITORY_ENV).unwrap_or_else(|_| DEFAULT_REPOSITORY.to_string());
    let raw = raw.trim().trim_end_matches(".git").trim_matches('/');
    if let Some((owner, repo)) = raw.split_once('/') {
        if !owner.is_empty() && !repo.is_empty() && !repo.contains('/') {
            return (owner.to_string(), repo.to_string());
        }
    }
    let (owner, repo) = DEFAULT_REPOSITORY.split_once('/').expect("default repository");
    (owner.to_string(), repo.to_string())
}

/// 把阻塞式网络调用放进独立线程的 current-thread runtime，
/// 避免调用方已经处在 tokio runtime 内时发生嵌套 runtime 恐慌。
fn block_on<F, T>(future: F) -> T
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| {
            scope
                .spawn(|| crate::netease::runtime().block_on(future))
                .join()
                .expect("updater worker thread panicked")
        })
    } else {
        crate::netease::runtime().block_on(future)
    }
}

/// 同步版本检查入口。网络或解析失败时返回 `None` 并写日志。
#[allow(dead_code)] // 对外公开 API；CLI 使用带错误信息的 check_latest。
pub fn check_update() -> Option<UpdateInfo> {
    match check_latest() {
        Ok(info) => info.filter(|info| info.has_update),
        Err(error) => {
            crate::log_warn!("update check failed: {error}");
            None
        }
    }
}

/// 带错误信息的版本检查入口，供 CLI 输出失败原因。
pub fn check_latest() -> Result<Option<UpdateInfo>> {
    let current = current_version();
    block_on(check_latest_async(current))
}

async fn check_latest_async(current: String) -> Result<Option<UpdateInfo>> {
    let (owner, repo) = repository();
    let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    let client = reqwest::Client::builder()
        .user_agent(format!("{PRODUCT}/{current}"))
        .timeout(Duration::from_secs(30))
        .build()
        .context("build HTTP client")?;
    let response = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .context("request GitHub release")?
        .error_for_status()
        .context("GitHub release request failed")?;
    let bytes = response.bytes().await.context("read GitHub response")?;
    if bytes.len() > 2 * 1024 * 1024 {
        bail!("GitHub release response exceeds 2 MiB");
    }
    let release: GitHubRelease = serde_json::from_slice(&bytes).context("parse GitHub release")?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = release.tag_name.context("release has no tag_name")?;
    let target = normalize_version(&tag).context("invalid release tag")?;
    if parse_version(&current).is_none() {
        bail!("invalid current version: {current}");
    }
    let has_update = is_newer_version(&target, &current);
    let asset = select_asset(&release.assets, &target);
    let installer = select_exe_asset(&release.assets, &target, "-setup.exe");
    let portable = select_exe_asset(&release.assets, &target, "-portable.exe");
    let release_url = if is_release_url(&release.html_url, &owner, &repo) {
        release.html_url.clone().unwrap_or_default()
    } else {
        format!("https://github.com/{owner}/{repo}/releases/latest")
    };
    // 即使当前已是最新版也返回信息（has_update=false），方便 CLI 显示当前版本。
    let Some(asset) = asset else {
        if has_update {
            bail!("latest release {target} has no usable zip asset");
        }
        return Ok(None);
    };
    Ok(Some(UpdateInfo {
        version: target,
        tag,
        current_version: current.clone(),
        release_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        digest: asset.digest.as_ref().and_then(|d| digest_hex(d)).map(|d| format!("sha256:{d}")),
        size: asset.size,
        has_update,
        installer_asset_name: installer.map(|a| a.name.clone()),
        installer_download_url: installer.map(|a| a.browser_download_url.clone()),
        installer_digest: installer
            .and_then(|a| a.digest.as_ref())
            .and_then(|d| digest_hex(d))
            .map(|d| format!("sha256:{d}")),
        installer_size: installer.map(|a| a.size).unwrap_or(0),
        portable_asset_name: portable.map(|a| a.name.clone()),
        portable_download_url: portable.map(|a| a.browser_download_url.clone()),
        portable_digest: portable
            .and_then(|a| a.digest.as_ref())
            .and_then(|d| digest_hex(d))
            .map(|d| format!("sha256:{d}")),
        portable_size: portable.map(|a| a.size).unwrap_or(0),
    }))
}

fn select_exe_asset<'a>(
    assets: &'a [GitHubAsset],
    version: &str,
    suffix_lower: &str,
) -> Option<&'a GitHubAsset> {
    assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(suffix_lower) && a.name.contains(version) && usable_asset(a)
    })
}

fn select_asset<'a>(assets: &'a [GitHubAsset], version: &str) -> Option<&'a GitHubAsset> {
    let preferred = format!("taskbar-lyrics-rs-{version}.zip");
    let legacy = format!("TaskbarLyrics-{version}.zip");
    for wanted in [preferred.as_str(), legacy.as_str()] {
        if let Some(asset) = assets.iter().find(|a| a.name.eq_ignore_ascii_case(wanted) && usable_asset(a)) {
            return Some(asset);
        }
    }
    assets
        .iter()
        .find(|a| {
            a.name.to_ascii_lowercase().ends_with(".zip")
                && a.name.contains(version)
                && usable_asset(a)
        })
}

fn usable_asset(asset: &GitHubAsset) -> bool {
    if !asset.state.is_empty() && !asset.state.eq_ignore_ascii_case("uploaded") {
        return false;
    }
    if asset.size == 0 || asset.size > MAX_PACKAGE_BYTES {
        return false;
    }
    is_https_url(&asset.browser_download_url)
        && asset
            .digest
            .as_deref()
            .map(|d| digest_hex(d).is_some())
            .unwrap_or(true)
}

fn is_https_url(url: &str) -> bool {
    url.starts_with("https://") && !url.contains(' ') && !url.contains('\n')
}

fn is_release_url(url: &Option<String>, owner: &str, repo: &str) -> bool {
    let Some(url) = url else { return false };
    let prefix = format!("https://github.com/{owner}/{repo}/releases/");
    url.starts_with(&prefix)
}

/// 下载更新包到临时目录，写出伴随 `.sha256` 文件并校验摘要。
pub fn download_update(info: &UpdateInfo) -> Result<PathBuf> {
    download_update_with_progress(info, &|_, _| {})
}

fn download_update_with_progress(
    info: &UpdateInfo,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf> {
    download_asset_with_progress(
        &info.version,
        &info.current_version,
        &info.asset_name,
        &info.download_url,
        info.digest.as_deref(),
        info.size,
        true,
        on_progress,
    )
}

fn apply_download_proxy(url: &str, source: crate::config::UpdateDownloadSource) -> String {
    use crate::config::UpdateDownloadSource;
    let prefix = match source {
        UpdateDownloadSource::Direct => return url.to_owned(),
        UpdateDownloadSource::GhProxy => "https://gh-proxy.org/",
        UpdateDownloadSource::GhFast => "https://ghfast.top/",
    };
    if url.starts_with("https://github.com/") || url.starts_with("https://objects.githubusercontent.com/") {
        format!("{prefix}{url}")
    } else {
        url.to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn download_asset_with_progress(
    version: &str,
    current_version: &str,
    asset_name: &str,
    download_url: &str,
    expected_digest: Option<&str>,
    declared_size: u64,
    require_digest: bool,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf> {
    let directory = updates_base_dir()?
        .join("downloads")
        .join(version.replace(['\\', '/', ':', ' '], "_"));
    fs::create_dir_all(&directory).context("create download directory")?;
    let asset_name = safe_file_name(asset_name)?;
    let destination = directory.join(&asset_name);
    let part = directory.join(format!("{asset_name}.part"));
    let url = download_url.to_string();
    let source = crate::config::peek(crate::config::Config::download_source);
    let proxied_url = apply_download_proxy(&url, source);
    let user_agent = format!("{PRODUCT}/{current_version}");
    let part_for_download = part.clone();
    let progress_cb = std::sync::Arc::new(std::sync::Mutex::new((0u64, declared_size)));
    let progress_ref = std::sync::Arc::clone(&progress_cb);

    // 通过通道把下载进度传给调用方回调，保持异步块 'static。
    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64)>();
    let forwarder = std::thread::scope(|scope| {
        scope.spawn(move || {
            for (dl, tot) in rx {
                on_progress(dl, tot);
            }
        });
        let result = block_on(async move {
            let client = reqwest::Client::builder()
                .user_agent(&user_agent)
                .timeout(Duration::from_secs(600))
                .build()
                .context("build download client")?;
            let mut response = if proxied_url != url {
                match client
                    .get(&proxied_url)
                    .send()
                    .await
                    .and_then(|r| r.error_for_status())
                {
                    Ok(resp) => resp,
                    Err(_) => client
                        .get(&url)
                        .send()
                        .await
                        .context("download update asset")?
                        .error_for_status()
                        .context("download update asset failed")?,
                }
            } else {
                client
                    .get(&url)
                    .send()
                    .await
                    .context("download update asset")?
                    .error_for_status()
                    .context("download update asset failed")?
            };
            let expected_total = if declared_size > 0 {
                declared_size
            } else {
                response.content_length().unwrap_or(0)
            };
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&part_for_download)?;
            let mut total = 0u64;
            let mut last_reported = 0u64;
            let _ = tx.send((0, expected_total));
            while let Some(chunk) = response.chunk().await.context("read download chunk")? {
                total = total
                    .checked_add(chunk.len() as u64)
                    .context("download size overflow")?;
                if total > MAX_PACKAGE_BYTES || (declared_size > 0 && total > declared_size) {
                    bail!("downloaded asset exceeds declared size");
                }
                file.write_all(&chunk)?;
                if total.saturating_sub(last_reported) >= 64 * 1024 || total == expected_total {
                    last_reported = total;
                    if let Ok(mut slot) = progress_ref.lock() {
                        *slot = (total, expected_total);
                    }
                    let _ = tx.send((total, expected_total));
                }
            }
            file.flush()?;
            file.sync_all()?;
            let _ = tx.send((total, expected_total));
            Ok::<(), anyhow::Error>(())
        });
        result
    });
    forwarder?;

    let digest = match expected_digest.filter(|d| digest_hex(d).is_some()) {
        Some(digest) => Some(digest.to_string()),
        None if require_digest => Some(
            fetch_sidecar_digest(download_url, &asset_name)
                .with_context(|| format!("asset {asset_name} has no SHA-256 digest"))?,
        ),
        None => None,
    };
    if let Some(ref digest) = digest {
        verify_file_sha256(&part, digest).context("downloaded package failed SHA-256 verification")?;
    }
    let _ = fs::remove_file(&destination);
    fs::rename(&part, &destination).context("finalize download")?;
    if let Some(ref digest) = digest {
        let sidecar = sidecar_path(&destination);
        fs::write(&sidecar, format!("{digest}  {asset_name}\n")).context("write digest sidecar")?;
    }
    Ok(destination)
}

fn fetch_sidecar_digest(asset_url: &str, asset_name: &str) -> Result<String> {
    let url = format!("{asset_url}.sha256");
    if !is_https_url(&url) {
        bail!("unsafe sidecar URL");
    }
    let text = block_on(async move {
        let client = reqwest::Client::builder()
            .user_agent(PRODUCT)
            .timeout(Duration::from_secs(30))
            .build()?;
        let response = client
            .get(&url)
            .send()
            .await?
            .error_for_status()
            .context("sidecar not available")?;
        Ok::<String, anyhow::Error>(response.text().await?)
    })?;
    digest_from_listing(&text, Some(asset_name))
        .map(|d| format!("sha256:{d}"))
        .context("invalid digest sidecar")
}

/// 安装更新包。`path` 必须是由 `download_update` 生成（或配套发布脚本产出）的 zip，
/// 同目录需存在 `.sha256` 伴随文件、`SHA256SUMS`/`checksums.txt` 或 `manifest.json`。
pub fn install_update(path: &Path) -> Result<()> {
    let root = installation_root()?;
    install_update_at(path, &root)
}

fn install_update_at(package: &Path, root: &Path) -> Result<()> {
    let package = fs::canonicalize(package).context("resolve update package path")?;
    let digest = resolve_expected_digest(&package)?;
    verify_file_sha256(&package, &digest).context("update package failed SHA-256 verification")?;
    let version = target_version(&package, &digest)?;
    let root = fs::canonicalize(root).context("resolve installation root")?;
    let transaction_root = transaction_root(&root)?;
    let transaction = transaction_root.join(transaction_id());
    fs::create_dir_all(&transaction).context("create transaction directory")?;
    let staging = transaction.join("staging");
    fs::create_dir_all(&staging).context("create staging directory")?;

    let files = extract_package(&package, &version, &staging)?;
    let journal = Journal {
        schema_version: SCHEMA_VERSION,
        product: PRODUCT.to_string(),
        transaction_id: transaction
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        root: root.to_string_lossy().into_owned(),
        previous_version: current_version(),
        target_version: version,
        operation_kind: "upgrade".to_string(),
        phase: "Prepared".to_string(),
        backed_up: Vec::new(),
        installed: Vec::new(),
    };
    save_journal(&transaction, &journal)?;
    match apply_transaction(&root, &transaction, &staging, &files) {
        Ok(()) => {
            let mut journal = load_journal(&transaction)?;
            journal.phase = "Committed".to_string();
            save_journal(&transaction, &journal)?;
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_dir_all(transaction.join("backup"));
            Ok(())
        }
        Err(error) => {
            match recover_at(&root, &transaction) {
                Ok(()) => crate::log_warn!("update failed and was rolled back: {error}"),
                Err(rollback_error) => {
                    crate::log_error!("update failed and rollback failed: {rollback_error}");
                }
            }
            Err(error.context("update failed; transaction rolled back"))
        }
    }
}

/// 恢复所有未完成事务。供 main 启动时调用，或由外部显式回滚。
#[allow(dead_code)] // 对外公开 API；启动时走 recover_pending_on_startup。
pub fn rollback() -> Result<()> {
    rollback_at(&installation_root()?)
}

pub fn recover_pending_on_startup() {
    let Ok(root) = installation_root() else { return };
    if let Err(error) = rollback_at(&root) {
        crate::log_warn!("update recovery failed: {error}");
    }
    clean_stale_replacements(&root);
}

fn installation_root() -> Result<PathBuf> {
    let executable = std::env::current_exe().context("locate running executable")?;
    executable
        .parent()
        .map(Path::to_path_buf)
        .context("installation root not found")
}

fn rollback_at(root: &Path) -> Result<()> {
    let root = fs::canonicalize(root).context("resolve installation root")?;
    let directory = transaction_root(&root)?;
    if !directory.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(&directory).context("read transaction root")? {
        let path = entry?.path();
        if !path.is_dir() || !path.join("journal.json").is_file() {
            continue;
        }
        recover_at(&root, &path)?;
    }
    Ok(())
}

fn recover_at(root: &Path, transaction: &Path) -> Result<()> {
    let root = fs::canonicalize(root).context("resolve installation root")?;
    let mut journal = load_journal(transaction)?;
    validate_journal(&journal, &root, transaction)?;
    if journal.phase == "Committed" || journal.phase == "Recovered" {
        return Ok(());
    }
    // 先整本校验，再动文件，避免半截 journal 造成二次破坏。
    for relative in journal.installed.iter().rev() {
        let target = contained(&root, relative)?;
        if target.exists() {
            remove_for_replace(&target)?;
        }
    }
    for relative in &journal.backed_up {
        let backup = contained(&transaction.join("backup"), relative)?;
        if !backup.exists() {
            continue;
        }
        let target = contained(&root, relative)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        // 目标可能因为半截事务仍存在（例如文件未删除就中断），先移除再恢复备份。
        if target.exists() {
            remove_for_replace(&target)?;
        }
        durable_copy(&backup, &target)?;
    }
    journal.phase = "Recovered".to_string();
    save_journal(transaction, &journal)?;
    Ok(())
}

fn validate_journal(journal: &Journal, root: &Path, transaction: &Path) -> Result<()> {
    let expected_id = transaction
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let expected_root = root.to_string_lossy();
    if journal.schema_version != SCHEMA_VERSION
        || journal.product != PRODUCT
        || journal.transaction_id != expected_id
        || !journal.root.eq_ignore_ascii_case(&expected_root)
        || !matches!(journal.operation_kind.as_str(), "upgrade" | "reinstall")
        || !PHASES.contains(&journal.phase.as_str())
        || journal.backed_up.len() > MAX_FILES + 1
        || journal.installed.len() > MAX_FILES + 1
    {
        bail!("invalid update journal");
    }
    let backup_root = transaction.join("backup");
    for relative in journal.installed.iter().chain(journal.backed_up.iter()) {
        if is_protected(relative) {
            bail!("reserved recovery path: {relative}");
        }
        contained(root, relative)?;
        contained(&backup_root, relative)?;
    }
    Ok(())
}

fn apply_transaction(root: &Path, transaction: &Path, staging: &Path, files: &[String]) -> Result<()> {
    if files.len() > MAX_FILES {
        bail!("update contains too many files");
    }
    let mut seen = HashSet::new();
    for relative in files {
        if !seen.insert(relative.to_ascii_lowercase()) {
            bail!("duplicate update path: {relative}");
        }
    }
    let mut journal = load_journal(transaction)?;

    // 先备份所有将被替换的文件，journal 在每次改动前落盘。
    for relative in files {
        let target = contained(root, relative)?;
        if !target.exists() {
            continue;
        }
        journal.backed_up.push(relative.clone());
        save_journal(transaction, &journal)?;
        let backup = contained(&transaction.join("backup"), relative)?;
        if let Some(parent) = backup.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = transaction
            .join("backup-staging")
            .join(format!("{:016x}.tmp", nanos()));
        if let Some(parent) = temporary.parent() {
            fs::create_dir_all(parent)?;
        }
        durable_copy(&target, &temporary)?;
        fs::rename(&temporary, &backup).context("commit backup")?;
        remove_for_replace(&target)?;
    }
    journal.phase = "BackedUp".to_string();
    save_journal(transaction, &journal)?;

    for relative in files {
        journal.installed.push(relative.clone());
        save_journal(transaction, &journal)?;
        let target = contained(root, relative)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let source = contained(staging, relative)?;
        durable_copy(&source, &target)?;
        let _ = fs::remove_file(&source);
    }
    journal.phase = "Installed".to_string();
    save_journal(transaction, &journal)?;
    Ok(())
}

/// 普通文件直接删除；正在运行的 exe 在 Windows 上不能删除，但允许改名。
fn remove_for_replace(target: &Path) -> Result<()> {
    match fs::remove_file(target) {
        Ok(()) => Ok(()),
        Err(error) => {
            if cfg!(windows) && is_running_executable(target) {
                let stale = target.with_extension("replace-old");
                let _ = fs::remove_file(&stale);
                fs::rename(target, &stale).context("rename running executable for replacement")?;
                Ok(())
            } else {
                Err(error.into())
            }
        }
    }
}

fn clean_stale_replacements(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_stale = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e == "replace-old");
        if is_stale {
            let _ = fs::remove_file(path);
        }
    }
}

fn is_running_executable(target: &Path) -> bool {
    match std::env::current_exe() {
        Ok(exe) => paths_equal(&exe, target),
        Err(_) => false,
    }
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| lexical_clean(p));
    canonical(left) == canonical(right)
}

fn durable_copy(source: &Path, destination: &Path) -> Result<()> {
    let mut input = File::open(source).with_context(|| format!("open {}", source.display()))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .with_context(|| format!("create {}", destination.display()))?;
    io::copy(&mut input, &mut output)?;
    output.flush()?;
    output.sync_all()?;
    Ok(())
}

fn save_journal(transaction: &Path, journal: &Journal) -> Result<()> {
    fs::create_dir_all(transaction)?;
    let final_path = contained(transaction, "journal.json")?;
    let temporary = transaction.join("journal.json.tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)?;
    serde_json::to_writer_pretty(&mut file, journal)?;
    file.flush()?;
    file.sync_all()?;
    if fs::rename(&temporary, &final_path).is_err() && final_path.exists() {
        fs::remove_file(&final_path)?;
        fs::rename(&temporary, &final_path)?;
    }
    Ok(())
}

fn load_journal(transaction: &Path) -> Result<Journal> {
    let path = contained(transaction, "journal.json")?;
    let text = fs::read_to_string(&path).context("read update journal")?;
    if text.len() > 4 * 1024 * 1024 {
        bail!("update journal too large");
    }
    serde_json::from_str(&text).context("parse update journal")
}

fn transaction_root(root: &Path) -> Result<PathBuf> {
    let normalized = root.to_string_lossy().to_ascii_lowercase();
    let key = sha256_hex(normalized.as_bytes());
    let base = updates_base_dir()?.join("transactions").join(&key[..16]);
    fs::create_dir_all(&base)?;
    Ok(base)
}

fn updates_base_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    Ok(base.join(PRODUCT).join("updates"))
}

fn transaction_id() -> String {
    format!("{:016x}{:08x}", nanos(), std::process::id())
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn sidecar_path(package: &Path) -> PathBuf {
    let mut name = package.file_name().unwrap_or_default().to_os_string();
    name.push(".sha256");
    package.with_file_name(name)
}

/// 从包所在目录解析期望摘要：显式环境变量 → 伴随文件 → checksum 清单 → manifest。
fn resolve_expected_digest(package: &Path) -> Result<String> {
    if let Ok(value) = std::env::var(DIGEST_ENV) {
        if digest_hex(&value).is_some() {
            return Ok(value);
        }
    }
    let file_name = package
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid package file name")?;
    let directory = package.parent().unwrap_or_else(|| Path::new("."));
    for suffix in [".sha256", ".sha256sum", ".checksum", ".sha256.txt"] {
        let candidate = directory.join(format!("{file_name}{suffix}"));
        if let Ok(text) = fs::read_to_string(&candidate) {
            if let Some(digest) = digest_from_listing(&text, Some(file_name)) {
                return Ok(format!("sha256:{digest}"));
            }
        }
    }
    for name in ["SHA256SUMS", "checksums.txt", "SHA256SUMS.txt"] {
        let candidate = directory.join(name);
        if let Ok(text) = fs::read_to_string(&candidate) {
            if let Some(digest) = digest_from_listing(&text, Some(file_name)) {
                return Ok(format!("sha256:{digest}"));
            }
        }
    }
    if let Some((_, text)) = find_manifest(package) {
        if let Some(digest) = digest_from_manifest(&text, file_name) {
            return Ok(format!("sha256:{digest}"));
        }
    }
    bail!(
        "no SHA-256 digest for {}; provide a .sha256 sidecar, SHA256SUMS, or manifest.json",
        package.display()
    )
}

/// 解析单行 `sha256:<hex>`、裸 hex 或 `<hex>  <文件名>` 清单。
fn digest_from_listing(text: &str, wanted: Option<&str>) -> Option<String> {
    let mut fallback = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let first = fields.next()?;
        let digest = digest_hex(first)?;
        let name = fields.next();
        if let Some(wanted) = wanted {
            if let Some(name) = name {
                let name = name.trim_start_matches('*');
                let base = Path::new(name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(name);
                if base.eq_ignore_ascii_case(wanted) {
                    return Some(digest);
                }
                continue;
            }
        }
        if fallback.is_none() {
            fallback = Some(digest);
        }
    }
    fallback
}

fn digest_hex(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text
        .strip_prefix("sha256:")
        .or_else(|| text.strip_prefix("SHA256:"))
        .unwrap_or(text);
    let text = text.split_whitespace().next().unwrap_or("");
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(text.to_ascii_lowercase())
    } else {
        None
    }
}

fn find_manifest(package: &Path) -> Option<(PathBuf, String)> {
    let file_name = package.file_name()?.to_str()?;
    let directory = package.parent().unwrap_or_else(|| Path::new("."));
    let candidates = [
        directory.join(format!("{file_name}.manifest.json")),
        directory.join("manifest.json"),
    ];
    candidates
        .iter()
        .find_map(|path| fs::read_to_string(path).ok().map(|text| (path.clone(), text)))
}

fn digest_from_manifest(text: &str, file_name: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    if let Some(digest) = object.get("sha256").and_then(|v| v.as_str()).and_then(digest_hex) {
        let matches = object
            .get("asset")
            .or_else(|| object.get("name"))
            .or_else(|| object.get("file"))
            .and_then(|v| v.as_str())
            .map(|name| name.eq_ignore_ascii_case(file_name))
            .unwrap_or(true);
        if matches {
            return Some(digest);
        }
    }
    for key in ["files", "assets", "updates"] {
        if let Some(map) = object.get(key).and_then(|v| v.as_object()) {
            let entry = map
                .get(file_name)
                .or_else(|| {
                    map.iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(file_name))
                        .map(|(_, value)| value)
                });
            if let Some(entry) = entry {
                if let Some(digest) = sha_from_value(entry) {
                    return Some(digest);
                }
            }
        }
    }
    for key in ["assets", "updates", "releases"] {
        if let Some(array) = object.get(key).and_then(|v| v.as_array()) {
            for entry in array {
                let name = entry
                    .get("name")
                    .or_else(|| entry.get("asset"))
                    .or_else(|| entry.get("file"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if name.eq_ignore_ascii_case(file_name) {
                    if let Some(digest) = sha_from_value(entry) {
                        return Some(digest);
                    }
                }
            }
        }
    }
    None
}

fn sha_from_value(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .and_then(digest_hex)
        .or_else(|| {
            value
                .get("sha256")
                .and_then(|v| v.as_str())
                .and_then(digest_hex)
        })
        .or_else(|| {
            value
                .get("digest")
                .and_then(|v| v.as_str())
                .and_then(digest_hex)
        })
}

fn version_from_manifest(text: &str, file_name: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(version) = value.get("version").and_then(|v| v.as_str()) {
        if let Some(version) = normalize_version(version) {
            return Some(version);
        }
    }
    for key in ["files", "assets", "updates"] {
        if let Some(map) = value.get(key).and_then(|v| v.as_object()) {
            let entry = map
                .get(file_name)
                .or_else(|| {
                    map.iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(file_name))
                        .map(|(_, value)| value)
                });
            if let Some(version) = entry.and_then(|v| v.get("version")).and_then(|v| v.as_str()) {
                return normalize_version(version);
            }
        }
    }
    None
}

fn target_version(package: &Path, _digest: &str) -> Result<String> {
    let stem = package
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid package name")?;
    if let Some(last) = stem.rsplit('-').next() {
        if let Some(version) = normalize_version(last) {
            return Ok(version);
        }
    }
    if let Some((_, text)) = find_manifest(package) {
        if let Some(file_name) = package.file_name().and_then(|n| n.to_str()) {
            if let Some(version) = version_from_manifest(&text, file_name) {
                return Ok(version);
            }
        }
    }
    bail!(
        "cannot determine target version from {}; name the zip with a trailing x.y.z",
        package.display()
    )
}

fn safe_file_name(name: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > MAX_RELATIVE_LEN
        || name.contains(['\\', '/', ':', '\0'])
        || name == "."
        || name == ".."
    {
        bail!("unsafe asset name: {name}");
    }
    Ok(name.to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// 流式校验文件摘要，避免把整个更新包读入内存。
pub fn verify_file_sha256(path: &Path, expected: &str) -> Result<()> {
    let expected = digest_hex(expected).context("invalid SHA-256 digest")?;
    let mut file = File::open(path).context("open file for SHA-256 verification")?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = hex_encode(&hasher.finalize());
    if actual != expected {
        bail!("SHA-256 mismatch: expected {expected}, got {actual}");
    }
    Ok(())
}

/// 校验字节摘要，供测试与脚本侧包校验复用。
#[allow(dead_code)] // 对外公开 API；安装流程使用流式 verify_file_sha256。
pub fn verify_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let expected = digest_hex(expected).context("invalid SHA-256 digest")?;
    let actual = sha256_hex(bytes);
    if actual != expected {
        bail!("SHA-256 mismatch: expected {expected}, got {actual}");
    }
    Ok(())
}

#[derive(Debug)]
struct EntryMeta {
    index: usize,
    relative: String,
    size: u64,
    is_dir: bool,
    is_link: bool,
}

/// 把 zip 解压到 staging，返回规范化后的相对路径列表。
fn extract_package(package: &Path, version: &str, staging: &Path) -> Result<Vec<String>> {
    let file = File::open(package).context("open update package")?;
    let mut archive = zip::ZipArchive::new(file).context("open update zip")?;
    let mut meta = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).context("read zip entry")?;
        let name = entry.name().replace('\\', "/");
        if entry.enclosed_name().is_none() {
            bail!("unsafe zip entry: {name}");
        }
        let mode = entry.unix_mode().unwrap_or(0);
        meta.push(EntryMeta {
            index,
            relative: name,
            size: entry.size(),
            is_dir: entry.is_dir(),
            is_link: (mode & 0o170000) == 0o120000,
        });
    }

    let prefixes = [
        format!("taskbar-lyrics-rs-{version}/"),
        format!("TaskbarLyrics-{version}/"),
        "taskbar-lyrics-rs/".to_string(),
        "TaskbarLyrics/".to_string(),
    ];
    let file_entries: Vec<&EntryMeta> = meta.iter().filter(|e| !e.is_dir).collect();
    let prefix = prefixes.iter().find(|prefix| {
        meta.iter().all(|entry| {
            entry.relative.starts_with(*prefix)
                || entry.relative.trim_end_matches('/') == prefix.trim_end_matches('/')
        })
    });
    let prefix = match prefix {
        Some(prefix) => Some(prefix.as_str()),
        None if file_entries.iter().all(|e| !e.relative.contains('/')) => None,
        None => bail!("unexpected package layout: multiple root folders"),
    };

    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut directories = HashSet::new();
    let mut total = 0u64;
    let mut has_executable = false;
    for entry in &meta {
        let relative = match prefix {
            Some(prefix) => {
                let rest = entry
                    .relative
                    .strip_prefix(prefix)
                    .unwrap_or(entry.relative.as_str());
                rest.trim_end_matches('/').to_string()
            }
            None => entry.relative.trim_end_matches('/').to_string(),
        };
        if relative.is_empty() {
            continue;
        }
        if entry.is_link {
            bail!("linked update entries are not supported: {relative}");
        }
        let path = contained(staging, &relative)?;
        if entry.is_dir {
            if entry.size != 0 {
                bail!("invalid directory entry: {relative}");
            }
            fs::create_dir_all(&path)?;
            directories.insert(relative.to_ascii_lowercase());
            continue;
        }
        if is_protected(&relative) {
            bail!("reserved package path: {relative}");
        }
        let lowered = relative.to_ascii_lowercase();
        if !seen.insert(lowered.clone()) || directories.contains(&lowered) {
            bail!("duplicate or conflicting package entry: {relative}");
        }
        let mut parent = relative.as_str();
        while let Some(index) = parent.rfind('/') {
            parent = &parent[..index];
            if seen.contains(&parent.to_ascii_lowercase()) {
                bail!("file used as directory: {parent}");
            }
            directories.insert(parent.to_ascii_lowercase());
        }
        total = total
            .checked_add(entry.size)
            .context("expanded size overflow")?;
        if files.len() >= MAX_FILES
            || entry.size > MAX_PACKAGE_BYTES
            || total > MAX_EXPANDED_BYTES
        {
            bail!("update package exceeds extraction limits");
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let input = archive.by_index(entry.index).context("read zip entry")?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .context("create staged file")?;
        let copied = io::copy(&mut input.take(entry.size), &mut output)?;
        if copied != entry.size {
            bail!("truncated zip entry: {relative}");
        }
        output.flush()?;
        output.sync_all()?;
        if relative
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("taskbar-lyrics-rs.exe") || name.eq_ignore_ascii_case("TaskbarLyrics.exe"))
        {
            has_executable = true;
        }
        files.push(relative);
    }
    if files.is_empty() || !has_executable {
        bail!("update package has no application executable");
    }
    files.sort();
    Ok(files)
}

fn is_protected(relative: &str) -> bool {
    let top = relative.split('/').next().unwrap_or("");
    top.eq_ignore_ascii_case("logs") || top.eq_ignore_ascii_case(".tbl-update") || top.eq_ignore_ascii_case(".git")
}

/// 把相对路径安全地限定在 root 内，拒绝绝对路径、回退、保留设备名与链接。
fn contained(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative.is_empty()
        || relative.len() > MAX_RELATIVE_LEN
        || relative.contains('\\')
        || relative.contains(':')
        || relative.contains('\0')
    {
        bail!("invalid update path: {relative}");
    }
    for segment in relative.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || is_reserved_device(segment)
        {
            bail!("invalid update path: {relative}");
        }
    }
    let full_root = fs::canonicalize(root).unwrap_or_else(|_| lexical_clean(root));
    let candidate = relative
        .split('/')
        .fold(full_root.clone(), |path, segment| path.join(segment));
    let resolved = fs::canonicalize(&candidate).unwrap_or_else(|_| lexical_clean(&candidate));
    if !resolved.starts_with(&full_root) {
        bail!("update path escapes installation root: {relative}");
    }
    let mut current = candidate.parent();
    while let Some(directory) = current {
        if directory == full_root {
            break;
        }
        if fs::symlink_metadata(directory)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            bail!("linked update directories are not supported: {relative}");
        }
        current = directory.parent();
    }
    if fs::symlink_metadata(&candidate)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
    {
        bail!("linked update files are not supported: {relative}");
    }
    Ok(candidate)
}

fn is_reserved_device(segment: &str) -> bool {
    let name = segment.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    if name.len() == 4 {
        if let Some(number) = name.strip_prefix("COM").or_else(|| name.strip_prefix("LPT")) {
            return number.len() == 1 && number.bytes().all(|b| b.is_ascii_digit());
        }
    }
    false
}

fn lexical_clean(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut output = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => output.push(prefix.as_os_str()),
            Component::RootDir => output.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            Component::Normal(part) => output.push(part),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scheduled_checks_cannot_replace_restart_or_newer_manual_state() {
        let original = latest_ui_state();
        set_ui_state(UpdateUiState::Restarting {tag: "test".into()});
        let busy_version = ui_state_version();
        assert!(!publish_check_result(busy_version, UpdateUiState::UpToDate("old".into())));
        assert!(matches!(latest_ui_state(), UpdateUiState::Restarting {..}));
        set_ui_state(UpdateUiState::Idle);
        assert!(!publish_check_result(busy_version, UpdateUiState::UpToDate("old".into())));
        assert!(publish_check_result(ui_state_version(), UpdateUiState::UpToDate("current".into())));
        set_ui_state(original);
    }
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tbl-rs-updater-{label}-{}-{}-{:x}",
            std::process::id(),
            nanos(),
            id
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn prepared_fixture(package: PathBuf, executable: PathBuf) -> PreparedDownload {
        PreparedDownload {
            info: serde_json::from_value(serde_json::json!({
                "version": "9.9.9", "tag": "v9.9.9", "current_version": "0.4.0",
                "release_url": "https://example.com/release", "asset_name": "update.zip",
                "download_url": "https://example.com/update.zip", "digest": null,
                "size": 3, "has_update": true
            })).unwrap(),
            package, executable, digest: sha256_hex(b"abc"),
        }
    }

    #[test]
    fn prepared_updates_recheck_hash_version_and_installation_before_install() {
        let root = temp_dir("prepared");
        let downloads = root.join("downloads");
        fs::create_dir(&downloads).unwrap();
        let package = downloads.join("update.exe");
        fs::write(&package, b"abc").unwrap();
        let executable = root.join("app with spaces").join("taskbar-lyrics-rs.exe");
        let pending = prepared_fixture(package.clone(), executable.clone());
        prepared_package_valid(&pending, &downloads, "0.4.0", &executable).unwrap();
        assert!(prepared_package_valid(&pending, &downloads, "9.9.9", &executable).is_err());
        assert!(prepared_package_valid(&pending, &downloads, "0.4.0", &root.join("other.exe")).is_err());
        fs::write(&package, b"tampered").unwrap();
        assert!(prepared_package_valid(&pending, &downloads, "0.4.0", &executable).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prepared_updates_cannot_run_a_package_outside_the_download_cache() {
        let root = temp_dir("prepared-path");
        let downloads = root.join("downloads");
        fs::create_dir(&downloads).unwrap();
        let package = root.join("outside.exe");
        fs::write(&package, b"abc").unwrap();
        let executable = root.join("app.exe");
        let pending = prepared_fixture(package, executable.clone());
        assert!(prepared_package_valid(&pending, &downloads, "0.4.0", &executable).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_updates_select_the_installer_and_pass_update_relaunch_flags() {
        let root = temp_dir("installed-kind");
        let executable = root.join("taskbar-lyrics-rs.exe");
        assert!(!installed_executable(&executable));
        fs::write(root.join("Uninstall.exe"), b"uninstaller").unwrap();
        assert!(installed_executable(&executable));
        let command = installer_command(Path::new("setup.exe"), &root.join("folder with spaces"));
        assert_eq!(command.get_program(), "setup.exe");
        let args: Vec<_> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(&args[..3], ["/P", "/UPDATE", "/R"]);
        assert!(args.last().unwrap().starts_with("/D="));
        assert!(args.last().unwrap().ends_with("folder with spaces"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sha256_known_vector_and_prefix() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), expected);
        verify_sha256(b"abc", expected).expect("bare hex accepted");
        verify_sha256(b"abc", &format!("sha256:{expected}")).expect("prefix accepted");
        verify_sha256(b"abc", &format!("SHA256:{expected}  payload.zip")).expect("listing line accepted");
    }

    #[test]
    fn sha256_rejects_mismatch_and_invalid_digest() {
        let error = verify_sha256(b"abc", &"00".repeat(32)).unwrap_err().to_string();
        assert!(error.contains("SHA-256 mismatch"), "{error}");
        assert!(verify_sha256(b"abc", "not-a-digest").is_err());
        assert!(verify_sha256(b"abc", &"aa".repeat(31)).is_err());
    }

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("V0.0.0+build.7"), Some((0, 0, 0)));
        assert_eq!(parse_version("01.2.3"), None);
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(compare_versions("1.2.3", "1.10.0"), Ordering::Less);
        assert_eq!(compare_versions("v2.0.0", "1.99.99"), Ordering::Greater);
        assert_eq!(compare_versions("1.2.3", "1.2.3"), Ordering::Equal);
        assert!(is_newer_version("1.2.4", "1.2.3"));
        assert!(!is_newer_version("1.2.3", "1.2.4"));
    }

    #[test]
    fn digest_listing_and_manifest_parsing() {
        let hex = sha256_hex(b"payload");
        let listing = format!("# checksums\n{hex}  taskbar-lyrics-rs-1.2.3.zip\n");
        assert_eq!(
            digest_from_listing(&listing, Some("taskbar-lyrics-rs-1.2.3.zip")),
            Some(hex.clone())
        );
        assert_eq!(digest_from_listing(&listing, Some("other.zip")), None);
        let manifest = serde_json::json!({
            "version": "1.2.3",
            "asset": "taskbar-lyrics-rs-1.2.3.zip",
            "sha256": format!("sha256:{hex}")
        })
        .to_string();
        assert_eq!(
            digest_from_manifest(&manifest, "taskbar-lyrics-rs-1.2.3.zip"),
            Some(hex)
        );
    }

    #[test]
    fn contained_rejects_escapes_and_reserved_paths() {
        let root = temp_dir("contained");
        assert!(contained(&root, "app.exe").is_ok());
        for bad in [
            "../outside.exe",
            "a/../../outside.exe",
            "/absolute.exe",
            "a\\b.exe",
            "CON",
            "dir.",
            "dir /file.exe",
        ] {
            assert!(contained(&root, bad).is_err(), "should reject {bad}");
        }
        // 保留目录由解压/回滚分别检查，不归入通用路径校验。
        assert!(is_protected("logs/app.log"));
        assert!(is_protected(".tbl-update/journal.json"));
        assert!(!is_protected("assets/fonts/OFL.txt"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn journal_rollback_restores_backups_and_removes_installed_files() {
        let root = temp_dir("root");
        let transaction = root.join("tx");
        let backup = transaction.join("backup");
        fs::create_dir_all(&backup).expect("create backup dir");
        fs::write(root.join("app.exe"), b"old-app").expect("old app");
        fs::write(root.join("data.txt"), b"old-data").expect("old data");
        fs::write(root.join("fresh.txt"), b"new-only").expect("new file");
        fs::write(backup.join("app.exe"), b"old-app").expect("backup app");
        fs::write(backup.join("data.txt"), b"old-data").expect("backup data");

        let journal = Journal {
            schema_version: SCHEMA_VERSION,
            product: PRODUCT.to_string(),
            transaction_id: "tx".to_string(),
            root: fs::canonicalize(&root).unwrap().to_string_lossy().into_owned(),
            previous_version: "1.0.0".to_string(),
            target_version: "1.1.0".to_string(),
            operation_kind: "upgrade".to_string(),
            phase: "Installed".to_string(),
            backed_up: vec!["app.exe".to_string(), "data.txt".to_string()],
            installed: vec!["app.exe".to_string(), "fresh.txt".to_string()],
        };
        save_journal(&transaction, &journal).expect("save journal");

        recover_at(&root, &transaction).expect("rollback");
        assert_eq!(fs::read(root.join("app.exe")).unwrap(), b"old-app");
        assert_eq!(fs::read(root.join("data.txt")).unwrap(), b"old-data");
        assert!(!root.join("fresh.txt").exists());
        let recovered = load_journal(&transaction).unwrap();
        assert_eq!(recovered.phase, "Recovered");

        // 再次回滚是幂等的。
        recover_at(&root, &transaction).expect("idempotent rollback");
        assert_eq!(fs::read(root.join("app.exe")).unwrap(), b"old-app");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn extract_package_strips_prefix_and_rejects_bad_layout() {
        let directory = temp_dir("extract");
        let package = directory.join("taskbar-lyrics-rs-1.2.3.zip");
        {
            let file = File::create(&package).expect("create zip");
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer
                .start_file("taskbar-lyrics-rs-1.2.3/taskbar-lyrics-rs.exe", options)
                .expect("start exe entry");
            writer.write_all(b"exe").expect("write exe");
            writer
                .start_file("taskbar-lyrics-rs-1.2.3/assets/fonts/OFL.txt", options)
                .expect("start font entry");
            writer.write_all(b"font license").expect("write font");
            writer.finish().expect("finish zip");
        }
        let staging = directory.join("staging");
        fs::create_dir_all(&staging).expect("create staging");
        let files = extract_package(&package, "1.2.3", &staging).expect("extract package");
        assert_eq!(
            files,
            vec![
                "assets/fonts/OFL.txt".to_string(),
                "taskbar-lyrics-rs.exe".to_string()
            ]
        );
        assert_eq!(fs::read(staging.join("taskbar-lyrics-rs.exe")).unwrap(), b"exe");

        let evil = directory.join("evil.zip");
        {
            let file = File::create(&evil).expect("create evil zip");
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "../escape.exe",
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Stored),
                )
                .expect("start evil entry");
            writer.write_all(b"bad").expect("write evil");
            writer.finish().expect("finish evil zip");
        }
        assert!(extract_package(&evil, "1.2.3", &directory.join("evil-staging")).is_err());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn full_install_verifies_sidecar_and_commits_journal() {
        let directory = temp_dir("full-install");
        let root = directory.join("root");
        fs::create_dir_all(&root).expect("create root");
        fs::write(root.join("taskbar-lyrics-rs.exe"), b"v1").expect("old exe");
        let local_app_data = directory.join("localappdata");
        fs::create_dir_all(&local_app_data).expect("create LOCALAPPDATA");
        let previous_local_app_data = std::env::var_os("LOCALAPPDATA");
        std::env::set_var("LOCALAPPDATA", &local_app_data);

        let package = directory.join("taskbar-lyrics-rs-1.2.3.zip");
        {
            let file = File::create(&package).expect("create zip");
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer
                .start_file(
                    "taskbar-lyrics-rs-1.2.3/taskbar-lyrics-rs.exe",
                    options,
                )
                .expect("start exe entry");
            writer.write_all(b"v2").expect("write exe");
            writer.finish().expect("finish zip");
        }
        let hex = sha256_hex(&fs::read(&package).expect("read zip"));
        fs::write(
            sidecar_path(&package),
            format!("sha256:{hex}  {}\n", package.file_name().unwrap().to_string_lossy()),
        )
        .expect("write sidecar");

        let result = install_update_at(&package, &root);
        match previous_local_app_data {
            Some(value) => std::env::set_var("LOCALAPPDATA", value),
            None => std::env::remove_var("LOCALAPPDATA"),
        }
        result.expect("install update");
        assert_eq!(fs::read(root.join("taskbar-lyrics-rs.exe")).unwrap(), b"v2");

        // 篡改包后校验必须失败，且不能触碰安装目录。
        let tampered = directory.join("taskbar-lyrics-rs-9.9.9.zip");
        fs::copy(&package, &tampered).expect("copy package");
        fs::write(sidecar_path(&tampered), format!("sha256:{}  bad\n", "00".repeat(32)))
            .expect("write bad sidecar");
        assert!(install_update_at(&tampered, &root).is_err());
        assert_eq!(fs::read(root.join("taskbar-lyrics-rs.exe")).unwrap(), b"v2");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn applying_and_rolling_back_a_real_package() {
        let root = temp_dir("apply-root");
        let staging = temp_dir("apply-staging");
        let transaction = root.join("tx");
        fs::create_dir_all(&transaction).unwrap();
        fs::write(root.join("taskbar-lyrics-rs.exe"), b"v1").unwrap();
        fs::write(staging.join("taskbar-lyrics-rs.exe"), b"v2").unwrap();
        fs::write(staging.join("asset.txt"), b"new asset").unwrap();
        let journal = Journal {
            schema_version: SCHEMA_VERSION,
            product: PRODUCT.to_string(),
            transaction_id: "tx".to_string(),
            root: fs::canonicalize(&root).unwrap().to_string_lossy().into_owned(),
            previous_version: "1.0.0".to_string(),
            target_version: "1.1.0".to_string(),
            operation_kind: "upgrade".to_string(),
            phase: "Prepared".to_string(),
            backed_up: Vec::new(),
            installed: Vec::new(),
        };
        save_journal(&transaction, &journal).unwrap();
        let files = vec![
            "taskbar-lyrics-rs.exe".to_string(),
            "asset.txt".to_string(),
        ];
        apply_transaction(&root, &transaction, &staging, &files).expect("apply");
        assert_eq!(fs::read(root.join("taskbar-lyrics-rs.exe")).unwrap(), b"v2");
        assert_eq!(fs::read(root.join("asset.txt")).unwrap(), b"new asset");
        recover_at(&root, &transaction).expect("rollback after apply");
        assert_eq!(fs::read(root.join("taskbar-lyrics-rs.exe")).unwrap(), b"v1");
        assert!(!root.join("asset.txt").exists());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(staging);
    }

    #[test]
    fn selects_installer_and_portable_assets_and_formats_progress() {
        let assets = vec![
            GitHubAsset {
                name: "taskbar-lyrics-rs-0.3.2.zip".into(),
                state: "uploaded".into(),
                size: 1024,
                digest: None,
                browser_download_url: "https://example.com/a.zip".into(),
            },
            GitHubAsset {
                name: "taskbar-lyrics-rs-0.3.2-Setup.exe".into(),
                state: "uploaded".into(),
                size: 2048,
                digest: None,
                browser_download_url: "https://example.com/setup.exe".into(),
            },
            GitHubAsset {
                name: "taskbar-lyrics-rs-0.3.2-Portable.exe".into(),
                state: "uploaded".into(),
                size: 3072,
                digest: None,
                browser_download_url: "https://example.com/portable.exe".into(),
            },
        ];
        assert_eq!(
            select_exe_asset(&assets, "0.3.2", "-setup.exe").map(|a| a.name.as_str()),
            Some("taskbar-lyrics-rs-0.3.2-Setup.exe")
        );
        assert_eq!(
            select_exe_asset(&assets, "0.3.2", "-portable.exe").map(|a| a.name.as_str()),
            Some("taskbar-lyrics-rs-0.3.2-Portable.exe")
        );
        assert!(is_portable_executable(Path::new("C:\\Downloads\\taskbar-lyrics-rs-0.3.1-Portable.exe")));
        assert!(!is_portable_executable(Path::new("C:\\Programs\\taskbar-lyrics-rs.exe")));
        let text = format_download_progress("v0.3.2", 5 * 1024 * 1024, 10 * 1024 * 1024);
        assert!(text.contains("v0.3.2") && text.contains("50%") && text.contains("5.0 / 10.0 MB"));
    }
}
