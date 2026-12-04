mod api;
mod download;
mod install;
mod verify;

use anyhow::{Context, Result};
pub(crate) use api::{AvailableUpdate, CheckResult, check};
#[cfg(windows)]
pub(crate) use install::cleanup_backup;
pub(crate) use install::{PreparedUpdate, can_install, restart};

const UPDATE_PATH_PREFIX: &str = ".szunc-update-";

pub const UPDATE_ARTIFACT: &str = cfg_select! {
    all(target_os = "windows", target_arch = "x86_64") => {
        "szunc-windows-x64.exe"
    }
    all(target_os = "windows", target_arch = "aarch64") => {
        "szunc-windows-arm64.exe"
    }
    all(target_os = "macos", target_arch = "x86_64") => "szunc-macos-intel.zip",
    all(target_os = "macos", target_arch = "aarch64") => {
        "szunc-macos-apple-silicon.zip"
    }
    all(target_os = "linux", target_arch = "x86_64") => "szunc-linux-x64",
    all(target_os = "linux", target_arch = "aarch64") => "szunc-linux-arm64",
};

pub const DOWNLOAD_ARTIFACT: &str = cfg_select! {
    all(target_os = "windows", target_arch = "x86_64") => {
        "szunc-windows-x64.zip"
    }
    all(target_os = "windows", target_arch = "aarch64") => {
        "szunc-windows-arm64.zip"
    }
    all(target_os = "macos", target_arch = "x86_64") => "szunc-macos-intel.zip",
    all(target_os = "macos", target_arch = "aarch64") => {
        "szunc-macos-apple-silicon.zip"
    }
    all(target_os = "linux", target_arch = "x86_64") => {
        "szunc-linux-x64.tar.gz"
    }
    all(target_os = "linux", target_arch = "aarch64") => {
        "szunc-linux-arm64.tar.gz"
    }
};

#[derive(Clone, Copy)]
pub(crate) enum Progress {
    Downloading {
        received: u64,
        total: Option<u64>,
        bytes_per_second: Option<u64>,
    },
    Verifying,
}

pub(crate) async fn prepare(
    update: AvailableUpdate,
    mut on_progress: impl FnMut(Progress) + Send,
) -> Result<PreparedUpdate> {
    let assets = download::fetch_update(
        &update.download_link,
        &update.signature_download_link,
        &mut on_progress,
    )
    .await?;

    on_progress(Progress::Verifying);
    tokio::task::spawn_blocking(move || {
        let content = assets.content();
        verify::verify(content, &assets.signature)?;
        install::prepare(content, crate::exe_path())
    })
    .await
    .context("准备更新的任务意外停止")?
}
