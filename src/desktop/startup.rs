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
    // SAFETY: `subkey` is a NUL-terminated HSTRING that outlives the call and `hkey` is a local out-parameter, so on ERROR_SUCCESS the caller receives an owned key handle and closes it.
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
    // SAFETY: `subkey` is a NUL-terminated HSTRING valid for the call and `hkey` is a stack slot, so a successful open yields an owned key handle that is later passed to RegCloseKey.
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
    // SAFETY: `hkey` is a key opened by open_run_read, `buf`, `size` and `value_type` are stack locals with size pre-set to buf.len(), so the API truncates instead of overflowing and the length is re-checked below.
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
    // SAFETY: `hkey` is the key handle returned by open_run_read and is never used after this line, so this is its single release point.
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

/// 开机自启的开关意图：写入自启项或删除自启项。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StartupEnabled {
    Enabled,
    Disabled,
}

/// 自定义命令行写入自启项（供安装器/测试使用）。
pub fn set_enabled_with(enabled: StartupEnabled, command_line: &str) -> anyhow::Result<()> {
    let hkey = open_run().map_err(|e| anyhow::anyhow!("open Run key: {e:?}"))?;
    let name = HSTRING::from(value_name());
    let res = if enabled == StartupEnabled::Enabled {
        let mut data: Vec<u16> = command_line.encode_utf16().collect();
        data.push(0);
        let bytes: &[u8] =
            // SAFETY: `data` is a live Vec<u16> of command-line units, so its heap allocation holds exactly data.len()*2 contiguous bytes that are readable as u8 for the borrow taken here.
            unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
        // SAFETY: `hkey` is the writable Run key from open_run, `name` is a NUL-terminated HSTRING, and `bytes` borrows `data` which outlives the call while REG_SZ expects a byte count.
        unsafe { RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)) }
    } else {
        // SAFETY: `hkey` is the writable Run key from open_run and `name` is a NUL-terminated HSTRING valid for the call, while deleting an absent value only returns an error code.
        unsafe { RegDeleteValueW(hkey, PCWSTR(name.as_ptr())) }
    };
    // SAFETY: `hkey` was produced by open_run in this function, this is the only close site on either branch, and the handle is not used afterwards.
    let _ = unsafe { RegCloseKey(hkey) };
    if res == ERROR_SUCCESS {
        Ok(())
    } else {
        anyhow::bail!("registry write failed: {res:?}")
    }
}

pub fn set_enabled(enabled: StartupEnabled) -> anyhow::Result<()> {
    if enabled == StartupEnabled::Enabled {
        let exe = std::env::current_exe()?;
        set_enabled_with(StartupEnabled::Enabled, &command_line_for(&exe))
    } else {
        set_enabled_with(StartupEnabled::Disabled, "")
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
