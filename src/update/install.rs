use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};
use tempfile::{Builder, TempDir};

use super::UPDATE_PATH_PREFIX;

pub(crate) struct PreparedUpdate {
    _directory: TempDir,
    destination: PathBuf,
    staged: PathBuf,
}

pub(crate) fn can_install() -> bool {
    #[cfg(target_os = "macos")]
    return crate::in_app_bundle();
    #[cfg(not(target_os = "macos"))]
    true
}

pub(super) fn prepare(
    data: &[u8],
    executable: &Path,
) -> Result<PreparedUpdate> {
    #[cfg(target_os = "macos")]
    let destination = installation_path(executable)?;
    #[cfg(not(target_os = "macos"))]
    let destination = executable;
    let parent = destination.parent().context("无法确定应用的安装目录")?;
    let directory = Builder::new()
        .prefix(UPDATE_PATH_PREFIX)
        .tempdir_in(parent)
        .context("无法在安装目录创建更新临时文件")?;
    let staged = stage(data, executable, directory.path())?;

    Ok(PreparedUpdate {
        _directory: directory,
        destination: destination.to_path_buf(),
        staged,
    })
}

impl PreparedUpdate {
    pub(crate) fn install(self) -> Result<PathBuf> {
        replace(&self.staged, &self.destination)?;
        Ok(self.destination)
    }
}

#[cfg(windows)]
fn backup_path(executable: &Path) -> PathBuf {
    executable.with_added_extension("szunc-backup")
}

#[cfg(windows)]
pub(crate) fn cleanup_backup(executable: &Path) -> std::io::Result<()> {
    use std::{
        io::ErrorKind,
        thread::sleep,
        time::{Duration, Instant},
    };

    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

    let backup = backup_path(executable);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match fs::remove_file(&backup) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            // The previous process may still have the backup image mapped.
            Err(error)
                if Instant::now() < deadline
                    && (error.kind() == ErrorKind::PermissionDenied
                        || error.raw_os_error()
                            == Some(ERROR_SHARING_VIOLATION.0 as i32)) =>
            {
                sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(windows)]
fn replace(staged: &Path, executable: &Path) -> Result<()> {
    // Windows keeps the old image open until exit. Reuse one backup path.
    let backup = backup_path(executable);
    fs::rename(executable, &backup).context("无法备份当前版本")?;
    if let Err(error) = fs::rename(staged, executable) {
        return Err(restore(executable, error).context("无法安装更新"));
    }
    Ok(())
}

#[cfg(windows)]
fn restore(executable: &Path, error: std::io::Error) -> anyhow::Error {
    let error = anyhow::Error::new(error);
    let backup = backup_path(executable);
    match fs::rename(&backup, executable) {
        Ok(()) => error.context("已恢复原版本"),
        Err(failure) => error.context(format!(
            "恢复原版本失败（{failure}），原版本位于 {}",
            backup.display()
        )),
    }
}

#[cfg(windows)]
pub(crate) fn restart(executable: &Path) -> Result<()> {
    Command::new(executable).spawn().map_err(|error| {
        restore(executable, error).context("无法启动更新后的应用")
    })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn replace(staged: &Path, executable: &Path) -> Result<()> {
    fs::rename(staged, executable).context("无法安装更新")
}

#[cfg(target_os = "linux")]
pub(crate) fn restart(executable: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;

    Err(Command::new(executable).exec()).context("无法启动更新后的应用")
}

#[cfg(target_os = "macos")]
fn replace(staged: &Path, bundle: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let staged =
        CString::new(staged.as_os_str().as_bytes()).context("更新路径无效")?;
    let bundle =
        CString::new(bundle.as_os_str().as_bytes()).context("应用路径无效")?;
    // SAFETY: both C strings are valid until the call returns.
    let result = unsafe {
        libc::renamex_np(staged.as_ptr(), bundle.as_ptr(), libc::RENAME_SWAP)
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error())
            .context("无法交换 macOS 应用包");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn stage(data: &[u8], executable: &Path, directory: &Path) -> Result<PathBuf> {
    let staged = directory.join("update");
    let permissions = fs::metadata(executable)
        .context("无法读取当前程序的权限")?
        .permissions();
    let mut file = fs::File::create_new(&staged).context("无法创建更新文件")?;
    file.write_all(data).context("无法写入更新文件")?;
    file.set_permissions(permissions)
        .context("无法设置更新文件权限")?;
    file.sync_all().context("无法保存更新文件")?;
    Ok(staged)
}

#[cfg(target_os = "macos")]
fn installation_path(executable: &Path) -> Result<&Path> {
    let contents = executable.parent().and_then(Path::parent);
    contents
        .and_then(Path::parent)
        .filter(|path| {
            path.extension().is_some_and(|extension| extension == "app")
        })
        .context("当前运行的程序没有 .app 应用包")
}

#[cfg(target_os = "macos")]
fn stage(data: &[u8], executable: &Path, directory: &Path) -> Result<PathBuf> {
    let archive = directory.join("update.zip");
    fs::File::create_new(&archive)
        .and_then(|mut file| file.write_all(data))
        .context("无法保存 macOS 更新文件")?;
    let extracted = directory.join("extracted");
    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&archive)
        .arg(&extracted)
        .status()
        .context("无法启动 macOS 解包工具")?;
    anyhow::ensure!(status.success(), "无法解包 macOS 更新文件（{status}）");

    let executable_name =
        executable.file_name().context("无法确定应用程序文件名")?;
    let mut bundle = None;
    for entry in fs::read_dir(extracted).context("无法读取解包后的更新文件")?
    {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir()
            && path.extension().is_some_and(|ext| ext == "app")
        {
            anyhow::ensure!(bundle.is_none(), "更新压缩包包含多个应用包");
            bundle = Some(path);
        }
    }
    let bundle = bundle.context("更新压缩包缺少 .app 应用包")?;
    anyhow::ensure!(
        bundle.join("Contents/Info.plist").is_file()
            && bundle
                .join("Contents/MacOS")
                .join(executable_name)
                .is_file(),
        "更新后的 .app 应用包不完整"
    );
    Ok(bundle)
}

#[cfg(target_os = "macos")]
pub(crate) fn restart(bundle: &Path) -> Result<()> {
    let status = Command::new("/usr/bin/open")
        .arg("-n")
        .arg(bundle)
        .status()
        .context("无法启动更新后的应用")?;
    anyhow::ensure!(status.success(), "无法启动更新后的应用（{status}）");
    Ok(())
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn install_replaces_the_executable_at_its_original_path() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("szunc.exe");
        fs::write(&executable, b"original").unwrap();
        let prepared = prepare(b"update", &executable).unwrap();

        assert_eq!(prepared.install().unwrap(), executable);
        assert_eq!(fs::read(&executable).unwrap(), b"update");

        #[cfg(windows)]
        {
            assert_eq!(
                fs::read(backup_path(&executable)).unwrap(),
                b"original"
            );
            cleanup_backup(&executable).unwrap();
            cleanup_backup(&executable).unwrap();
            assert!(!backup_path(&executable).exists());
            assert_eq!(fs::read(&executable).unwrap(), b"update");
        }
    }

    #[cfg(windows)]
    #[test]
    fn backup_cleanup_retries_while_the_file_is_open() {
        use std::{os::windows::fs::OpenOptionsExt, thread, time::Duration};

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("szunc.exe");
        let backup = backup_path(&executable);
        fs::write(&backup, b"original").unwrap();
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&backup)
            .unwrap();
        assert!(fs::remove_file(&backup).is_err());
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            drop(open);
        });

        cleanup_backup(&executable).unwrap();
        release.join().unwrap();
        assert!(!backup.exists());
    }

    #[cfg(windows)]
    #[test]
    fn failed_restart_restores_the_original_executable() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("szunc.exe");
        fs::write(&executable, b"original").unwrap();
        let installed =
            prepare(b"update", &executable).unwrap().install().unwrap();
        fs::remove_file(&installed).unwrap();

        assert!(restart(&installed).is_err());
        assert_eq!(fs::read(executable).unwrap(), b"original");
    }
}
