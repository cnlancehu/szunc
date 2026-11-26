mod api;
mod download;
mod install;
mod verify;

use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
pub(crate) use api::{AvailableUpdate, CheckResult, check};
pub(crate) use install::{PreparedUpdate, can_install, restart};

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
    mut on_progress: impl FnMut(Progress),
) -> Result<PreparedUpdate> {
    let mut sample = None::<(Instant, u64)>;
    let assets = api::download(&update, |received, total| {
        let now = Instant::now();
        let bytes_per_second = sample.and_then(|(time, before)| {
            let elapsed = now.duration_since(time);
            let bytes = received.checked_sub(before)?;
            (elapsed >= Duration::from_millis(200))
                .then(|| (bytes as f64 / elapsed.as_secs_f64()) as u64)
        });
        if sample.is_none_or(|(_, before)| received < before)
            || total == Some(received)
            || bytes_per_second.is_some()
        {
            sample = Some((now, received));
            on_progress(Progress::Downloading {
                received,
                total,
                bytes_per_second,
            });
        }
    })
    .await?;

    on_progress(Progress::Verifying);
    tokio::task::spawn_blocking(move || {
        verify::verify(&assets.content, &assets.signature)
            .map_err(|_| anyhow!("更新文件的 Ed25519 签名无效"))?;
        install::prepare(&assets.content, crate::exe_path())
    })
    .await
    .context("准备更新的任务意外停止")?
}
