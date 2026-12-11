use std::{env, fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=assets/player-icons/app-icon.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");
    // 开发构建在「关于」页展示构建时间：相对构建脚本运行的时刻，优先取本机时间。
    println!("cargo:rustc-env=BUILD_TIMESTAMP={}", build_timestamp());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") { return Ok(()); }
    let version = env::var("CARGO_PKG_VERSION")?;
    let numbers = format!("{},0", version.replace('.', ","));
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join("assets/player-icons/app-icon.ico").display().to_string().replace('\\', "/");
    let rc = format!(r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "TaskbarLyrics RS"
   VALUE "ProductName", "TaskbarLyrics RS"
   VALUE "FileVersion", "{version}"
   VALUE "ProductVersion", "{version}"
   VALUE "OriginalFilename", "taskbar-lyrics-rs.exe"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
"#);
    let path = PathBuf::from(env::var("OUT_DIR")?).join("app.rc");
    fs::write(&path, rc)?;
    embed_resource::compile(path, embed_resource::NONE)
        .manifest_required()
        .map_err(|error| std::io::Error::other(format!("embed resources: {error}")))?;
    Ok(())
}

fn build_timestamp() -> String {
    #[cfg(windows)]
    {
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "(Get-Date).ToString('yyyy-MM-dd HH:mm')"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (y, m, d, hh, mm) = civil_from_unix(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02} UTC")
}

/// 把 Unix 秒换算成 (年, 月, 日, 时, 分)，用于取本机时间失败时的兜底。
fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(0);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(0);
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        u32::try_from(rem / 3_600).unwrap_or(0),
        u32::try_from((rem % 3_600) / 60).unwrap_or(0),
    )
}
