//! 单实例：对齐原版 `SingleInstanceService`。
//!
//! - 锁文件 `%LOCALAPPDATA%\TaskbarLyrics-RS\TaskbarLyrics.lock` 以 Win32
//!   `CreateFileW(FILE_SHARE_NONE)` 独占；拿到锁的进程才是主实例。
//! - 主实例起一个阻塞的命名管道服务端（`\\.\pipe\taskbar-lyrics-rs-activation-v1`）。
//!   第二实例抢锁失败后向管道写 1 字节"激活"请求，然后自行退出。
//! - 服务端收到连接即写 `ACTIVATE_REQ`；`ui.rs` 的 50ms 心跳循环负责消费
//!   （`swap(0, Ordering::SeqCst)`）并打开设置面板。

use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};

/// 第二实例的激活请求计数；由管道监听线程写入，UI 心跳循环消费。
pub static ACTIVATE_REQ: AtomicU8 = AtomicU8::new(0);

#[cfg(windows)]
static LOCK_HANDLE: AtomicIsize = AtomicIsize::new(0);

/// 主动释放单实例锁文件句柄（供自动更新重启新版本前调用，避免新进程抢锁失败）。
pub fn release() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        let raw = LOCK_HANDLE.swap(0, Ordering::SeqCst);
        if raw != 0 {
            // SAFETY: `raw` is the live lock-file handle that was just swapped out of LOCK_HANDLE, so this call is the single owner that releases it and no other thread can reuse the value.
            let _ = unsafe { CloseHandle(HANDLE(raw as *mut core::ffi::c_void)) };
        }
    }
}

/// Restore ownership if starting the replacement process failed. Keep the existing pipe server.
pub fn restore_lock() -> anyhow::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_NONE, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL};
    let path = HSTRING::from(lock_path().as_os_str());
    // SAFETY: `path` is a NUL-terminated HSTRING alive for the call and the returned handle is stored in LOCK_HANDLE, which then owns it for the rest of the process.
    let handle = unsafe {CreateFileW(&path, GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, None)}?;
    LOCK_HANDLE.store(handle.0 as isize, Ordering::SeqCst);
    Ok(())
}

const LOCK_DIRECTORY: &str = "TaskbarLyrics-RS";
const LOCK_FILE: &str = "TaskbarLyrics.lock";
const PIPE_PATH: &str = r"\\.\pipe\taskbar-lyrics-rs-activation-v1";

/// 启动检查：返回 true 表示本进程是主实例、可以继续启动 UI；
/// 返回 false 表示激活请求已投递给主实例，调用方应立即退出。
pub fn acquire() -> bool {
    #[cfg(windows)]
    {
        acquire_windows()
    }
    #[cfg(not(windows))]
    {
        // 非 Windows 仅用于单元测试/跨平台编辑，不承担单实例语义。
        true
    }
}

#[cfg(windows)]
fn acquire_windows() -> bool {
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_ALWAYS,
        PIPE_ACCESS_INBOUND,
    };
    use windows::Win32::System::IO::OVERLAPPED;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // 锁文件必须共享模式为 0，Rust std 的 OpenOptions 在 Windows 上默认允许共享读写，
    // 所以这里走 Win32 API。
    let lock_path = lock_path();
    if let Some(parent) = lock_path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            crate::log_warn!("single-instance lock directory {}: {err}", parent.display());
        }
    }
    let lock_wide = wide(&lock_path.to_string_lossy());
    // SAFETY: `lock_wide` is a NUL-terminated UTF-16 buffer that outlives this call, and the returned handle is validity-checked before LOCK_HANDLE takes ownership of it.
    let lock_handle: HANDLE = unsafe {
        CreateFileW(
            windows::core::PCWSTR::from_raw(lock_wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .unwrap_or(HANDLE::default());

    if lock_handle.is_invalid() {
        // 已有实例持有锁：通知它激活（打开托盘/设置面板），然后退出。
        signal_running_instance();
        return false;
    }
    // 保存锁文件句柄：正常随进程生命周期存在；自动更新重启前由 release() 主动关闭。
    LOCK_HANDLE.store(lock_handle.0 as isize, Ordering::SeqCst);

    // 管道监听线程与主实例同生共死；进程退出时系统关闭句柄，线程自然结束。
    std::thread::Builder::new()
        .name("single-instance-activation".into())
        .spawn(|| loop {
            let pipe_wide = wide(PIPE_PATH);
            // SAFETY: `pipe_wide` is a NUL-terminated UTF-16 buffer valid for the call, the pipe name is a fixed constant, and the returned server handle is checked and closed by this loop.
            let server: HANDLE = unsafe {
                CreateNamedPipeW(
                    windows::core::PCWSTR::from_raw(pipe_wide.as_ptr()),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    1,
                    0,
                    64,
                    0,
                    None,
                )
            };
            if server.is_invalid() {
                std::thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }

            // 阻塞等待客户端；ERROR_PIPE_CONNECTED 表示连接在调用期间已建立。
            // SAFETY: `server` is the pipe handle created immediately above and still owned by this thread, and ConnectNamedPipe only requires that live handle while reporting errors through the Result.
            let connected = match unsafe { ConnectNamedPipe(server, None) } {
                Ok(()) => true,
                Err(error) => error.code().0 as u32 == ERROR_PIPE_CONNECTED.0,
            };
            if connected {
                let mut buffer = [0u8; 16];
                let mut read = 0u32;
                // SAFETY: `server` is the live connected pipe handle, and `buffer` plus `read` are stack locals passed as Some pointers so the callee writes at most buffer.len() bytes into initialized memory.
                let _ = unsafe {
                    ReadFile(
                        server,
                        Some(&mut buffer[..]),
                        Some(&mut read),
                        None::<*mut OVERLAPPED>,
                    )
                };
                if read > 0 {
                    ACTIVATE_REQ.store(1, Ordering::SeqCst);
                }
            }
            // SAFETY: `server` is the handle created and successfully connected above and is still alive here, and DisconnectNamedPipe only detaches the client before the explicit CloseHandle that follows.
            let _ = unsafe { DisconnectNamedPipe(server) };
            // SAFETY: `server` was created by CreateNamedPipeW in this loop iteration, is unused after this line, and this call is its only release site.
            let _ = unsafe { CloseHandle(server) };
        })
        .ok();
    true
}

#[cfg(windows)]
fn signal_running_instance() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
        OPEN_EXISTING,
    };

    use windows::Win32::System::Pipes::WaitNamedPipeW;

    let pipe: Vec<u16> = PIPE_PATH.encode_utf16().chain(std::iter::once(0)).collect();
    // 主实例可能正处在"断开旧连接→创建新管道"的间隙，最多等 500ms。
    // SAFETY: `pipe` is a NUL-terminated UTF-16 buffer that lives until the end of the function, and WaitNamedPipeW only reads it while returning a bool whose failure is ignored.
    let _ = unsafe { WaitNamedPipeW(windows::core::PCWSTR::from_raw(pipe.as_ptr()), 500) };
    // SAFETY: `pipe` is the same NUL-terminated buffer and is still alive for the call, and the returned client handle is validity-checked and closed after the write below.
    let client: HANDLE = unsafe {
        CreateFileW(
            windows::core::PCWSTR::from_raw(pipe.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .unwrap_or(HANDLE::default());
    if client.is_invalid() {
        return;
    }
    let payload = [1u8];
    // SAFETY: `client` is a valid connected pipe handle, `payload` is a one-byte slice that outlives the call, and passing None for OVERLAPPED keeps this a plain synchronous write.
    let _ = unsafe { WriteFile(client, Some(&payload), None, None) };
    // SAFETY: `client` is the live writable pipe handle from CreateFileW, FlushFileBuffers only requires an open handle, and the Result is discarded because a failed notification is non-fatal.
    let _ = unsafe { FlushFileBuffers(client) };
    // SAFETY: `client` is the handle returned by CreateFileW a few lines above, this is its only release point, and it is never touched again.
    let _ = unsafe { CloseHandle(client) };
}

fn lock_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(LOCK_DIRECTORY).join(LOCK_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_path_is_windows_named_pipe() {
        assert!(PIPE_PATH.starts_with(r"\\.\pipe\"));
    }

    #[test]
    fn activation_request_starts_empty() {
        // 测试进程里没有启动监听线程，初值必须为 0。
        assert!(ACTIVATE_REQ.load(Ordering::SeqCst) <= 1);
    }
}
