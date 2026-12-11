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
    let created = fs::create_dir_all(&path);
    assert!(created.is_ok(), "create temp dir {path:?}: {created:?}");
    path
}

fn fixture_info_json() -> serde_json::Value {
    serde_json::json!({
        "version": "9.9.9", "tag": "v9.9.9", "current_version": "0.4.0",
        "release_url": "https://example.com/release", "asset_name": "update.zip",
        "download_url": "https://example.com/update.zip", "digest": null,
        "size": 3, "has_update": true
    })
}

fn prepared_fixture(info: UpdateInfo, package: PathBuf, executable: PathBuf) -> PreparedDownload {
    PreparedDownload {
        info,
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
    let info = serde_json::from_value::<UpdateInfo>(fixture_info_json()).unwrap();
    let pending = prepared_fixture(info, package.clone(), executable.clone());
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
    let info = serde_json::from_value::<UpdateInfo>(fixture_info_json()).unwrap();
    let pending = prepared_fixture(info, package, executable.clone());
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
