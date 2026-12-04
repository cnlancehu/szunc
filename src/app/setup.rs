use anyhow::{Context, Result, ensure};

const ALLOWED_FILES: [&str; 2] = ["icon.svg", "log.bin"];

use crate::{
    logging::error,
    preferences::{Config, config},
    secret::{self, Credentials},
};

pub(crate) struct SetupInfo {
    pub directory_has_other_files: bool,
    pub has_secret: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetupMode {
    FirstRun,
    Recover,
}

// Called on the storage thread because credential stores can prompt the user.
pub(super) fn inspect() -> SetupInfo {
    let has_secret = match secret::read() {
        Ok(credentials) => credentials.is_some(),
        Err(error) => {
            error!("无法读取系统凭据", details: error);
            false
        }
    };
    SetupInfo {
        directory_has_other_files: directory_has_other_files(),
        has_secret,
    }
}

fn directory_has_other_files() -> bool {
    // This warning asks the user to relocate a portable executable.
    #[cfg(target_os = "macos")]
    if crate::in_app_bundle() {
        return false;
    }
    !crate::working_dir().read_dir().is_ok_and(|mut entries| {
        entries.all(|entry| {
            entry.is_ok_and(|entry| {
                entry.path() == crate::exe_path()
                    || entry
                        .file_name()
                        .to_str()
                        .is_some_and(|f| ALLOWED_FILES.contains(&f))
            })
        })
    })
}

pub(super) fn save(
    mode: SetupMode,
    config: Config,
    credentials: Option<Credentials>,
) -> Result<Config> {
    let file =
        config::prepare(&config).context("无法在数据目录准备 config.bin")?;
    if let Some(credentials) = credentials {
        secret::write(&credentials).context("无法保存校园网账号")?;
    } else {
        ensure!(
            secret::read().context("无法读取校园网账号")?.is_some(),
            "系统凭据库中的账号已移除，请重新打开首次设置"
        );
    }
    let path = config::path();
    match mode {
        SetupMode::FirstRun => {
            file.persist_noclobber(path)
                .context("无法在数据目录创建 config.bin")?;
        }
        SetupMode::Recover => config::replace_invalid(file, &path)
            .context("无法替换 config.bin")?,
    }
    Ok(config)
}
