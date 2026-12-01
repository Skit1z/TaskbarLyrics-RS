//! 开机自启：HKCU\...\Run 注册表项（与原版 StartupService 一致的用户级自启方式）。

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;

use windows::core::{PCWSTR, HSTRING};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE,
};

/// 注册表 Run 键路径（公开给设置页展示用）。
pub fn run_key_path() -> &'static str {
    "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
}

/// 自启项名称（公开给设置页展示用）。
pub fn value_name() -> &'static str {
    "taskbar-lyrics-rs"
}

/// 原版 StartupService 写入的是带引号的 exe 路径。
pub fn command_line_for(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

fn open_run() -> Result<HKEY, windows::Win32::Foundation::WIN32_ERROR> {
    let subkey = HSTRING::from(run_key_path());
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if res == ERROR_SUCCESS {
        Ok(hkey)
    } else {
        Err(res)
    }
}

fn open_run_read() -> Option<HKEY> {
    let subkey = HSTRING::from(run_key_path());
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    (res == ERROR_SUCCESS).then_some(hkey)
}

/// 读取已注册的自启命令行（非 REG_SZ 值视为未启用）。
pub fn registered_value() -> Option<String> {
    let name = HSTRING::from(value_name());
    let hkey = open_run_read()?;
    let mut buf = [0u8; 2048];
    let mut size = buf.len() as u32;
    let mut value_type = REG_VALUE_TYPE::default();
    let res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut value_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(hkey) };
    if res != ERROR_SUCCESS || value_type != REG_SZ || size as usize > buf.len() || !size.is_multiple_of(2) {
        return None;
    }
    let words: Vec<u16> = buf[..size as usize]
        .as_chunks::<2>().0.iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let text = OsString::from_wide(&words).to_string_lossy().trim_end_matches('\0').to_string();
    (!text.is_empty()).then_some(text)
}

/// 是否配置了自启（与原版一致：值存在即视为启用）。
pub fn is_enabled() -> bool {
    registered_value().is_some()
}

/// 严格校验：自启命令行与当前可执行文件一致。
pub fn is_enabled_strict() -> bool {
    match (registered_value(), std::env::current_exe()) {
        (Some(registered), Ok(exe)) => registered.trim() == command_line_for(&exe),
        _ => false,
    }
}

/// 自定义命令行写入自启项（供安装器/测试使用）。
pub fn set_enabled_with(on: bool, command_line: &str) -> anyhow::Result<()> {
    let hkey = open_run().map_err(|e| anyhow::anyhow!("open Run key: {e:?}"))?;
    let name = HSTRING::from(value_name());
    let res = if on {
        let mut data: Vec<u16> = command_line.encode_utf16().collect();
        data.push(0);
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
        unsafe { RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)) }
    } else {
        unsafe { RegDeleteValueW(hkey, PCWSTR(name.as_ptr())) }
    };
    let _ = unsafe { RegCloseKey(hkey) };
    if res == ERROR_SUCCESS {
        Ok(())
    } else {
        anyhow::bail!("registry write failed: {res:?}")
    }
}

pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    if on {
        let exe = std::env::current_exe()?;
        set_enabled_with(true, &command_line_for(&exe))
    } else {
        set_enabled_with(false, "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_is_quoted_like_the_original() {
        assert_eq!(command_line_for(Path::new(r"C:\Apps\TaskbarLyrics.exe")), r#""C:\Apps\TaskbarLyrics.exe""#);
    }

    #[test]
    fn registry_names_match_the_original_keys() {
        assert_eq!(value_name(), "taskbar-lyrics-rs");
        assert_eq!(run_key_path(), "Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    }
}
