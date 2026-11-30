//! 开机自启：HKCU\...\Run 注册表项（与原版一致的用户级自启方式）。

use windows::core::{PCWSTR, HSTRING};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPEN_CREATE_OPTIONS,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "taskbar-lyrics-rs";

fn open_run() -> Result<HKEY, windows::Win32::Foundation::WIN32_ERROR> {
    let subkey = HSTRING::from(RUN_KEY);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPEN_CREATE_OPTIONS(0),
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

pub fn is_enabled() -> bool {
    let subkey = HSTRING::from(RUN_KEY);
    let name = HSTRING::from(VALUE_NAME);
    let mut hkey = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if opened != ERROR_SUCCESS {
        return false;
    }
    let mut buf = [0u8; 1024];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(hkey) };
    ok == ERROR_SUCCESS
}

pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    let hkey = open_run().map_err(|e| anyhow::anyhow!("open Run key: {e:?}"))?;
    let name = HSTRING::from(VALUE_NAME);
    let res = if on {
        let exe = std::env::current_exe()?;
        let mut data: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().collect();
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
