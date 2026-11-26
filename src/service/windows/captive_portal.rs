use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};

use anyhow::{Context, Result, bail, ensure};
use windows::{
    Win32::{
        Foundation::{
            ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
            ERROR_SUCCESS, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
                CoInitializeEx, CoUninitialize,
            },
            Registry::{
                HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_SUBKEY_WOW6464KEY,
                RegGetValueW,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{GetExitCodeProcess, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::{PCWSTR, w},
};

const KEY: &str =
    r"SOFTWARE\Policies\Microsoft\Windows\NetworkConnectivityStatusIndicator";
const VALUE: &str = "NoActiveProbe";
const REGISTRY_WAIT_MS: u32 = 15_000;

pub(crate) fn disabled() -> io::Result<bool> {
    let key = wide(KEY);
    let name = wide(VALUE);
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: Both names are NUL-terminated and the output is a DWORD buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    match status {
        ERROR_SUCCESS => Ok(value != 0),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        status => Err(io::Error::from_raw_os_error(status.0 as i32)),
    }
}

pub(crate) fn configure(disable: bool) -> Result<()> {
    if disabled().context("无法读取 Windows 联网探测策略")? == disable
    {
        return Ok(());
    }

    let executable = registry_executable().context("无法定位系统 reg.exe")?;
    let (operation, data) = if disable {
        ("ADD", "/t REG_DWORD /d 1 ")
    } else {
        ("DELETE", "")
    };
    let arguments = wide(&format!(
        r#"{operation} "HKLM\{KEY}" /v {VALUE} {data}/f /reg:64"#
    ));
    let process = launch_elevated(&executable, &arguments)?;
    let handle = HANDLE(process.as_raw_handle());
    // SAFETY: The process handle remains valid until the wait and query finish.
    let wait = unsafe { WaitForSingleObject(handle, REGISTRY_WAIT_MS) };
    if wait == WAIT_FAILED {
        return Err(io::Error::last_os_error())
            .context("无法等待注册表操作完成");
    }
    ensure!(
        wait != WAIT_TIMEOUT,
        "等待注册表操作超时，策略的最终状态请以系统为准"
    );
    ensure!(wait == WAIT_OBJECT_0, "注册表操作未正常结束");
    let mut code = 0;
    unsafe { GetExitCodeProcess(handle, &mut code) }
        .context("无法读取注册表操作结果")?;
    ensure!(code == 0, "注册表操作失败（reg.exe 退出码 {code}）");
    ensure!(
        disabled().context("无法验证 Windows 联网探测策略")? == disable,
        "Windows 联网探测策略未更新"
    );
    Ok(())
}

fn launch_elevated(
    executable: &[u16],
    arguments: &[u16],
) -> Result<OwnedHandle> {
    // SAFETY: The apartment is initialized and dropped on the storage thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
    }
    .context("无法初始化 Windows Shell")?;
    let _apartment = ComApartment;

    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(executable.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: The structure and all of its strings live through the call.
    if let Err(error) = unsafe { ShellExecuteExW(&mut launch) } {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            bail!("已取消管理员授权");
        }
        return Err(error).context("无法启动管理员注册表操作");
    }
    ensure!(
        !launch.hProcess.is_invalid(),
        "Windows 未返回注册表操作的进程句柄"
    );
    // SAFETY: SEE_MASK_NOCLOSEPROCESS transfers a live process handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(launch.hProcess.0) })
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn registry_executable() -> io::Result<Vec<u16>> {
    // SAFETY: A missing buffer queries the length including the terminator.
    let size = unsafe { GetSystemDirectoryW(None) } as usize;
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut directory = vec![0; size];
    // SAFETY: The buffer is writable for the duration of the call.
    let length = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= directory.len() {
        return Err(io::Error::other("系统目录路径超出缓冲区大小"));
    }
    directory.truncate(length);
    directory.extend(r"\reg.exe".encode_utf16().chain(Some(0)));
    Ok(directory)
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: Each successful CoInitializeEx needs one matching call.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

    use super::*;

    #[test]
    fn resolves_system_registry_executable() {
        let executable = registry_executable().unwrap();
        let (terminator, path) = executable.split_last().unwrap();
        assert_eq!(*terminator, 0);
        assert!(PathBuf::from(OsString::from_wide(path)).is_file());
    }
}
