use anyhow::{Context, Result, ensure};

use super::Configuration;
use crate::{
    logging::error,
    preferences::{Config, config},
    secret::{self, Credentials},
};

const ALLOWED_FILES: [&str; 2] = ["icon.svg", "log.bin"];

pub(crate) struct SetupInfo {
    pub recovering: bool,
    pub directory_has_other_files: bool,
    pub has_secret: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SetupMode {
    FirstRun,
    Recover,
}

impl Configuration {
    pub(super) fn setup_mode(&self) -> Result<SetupMode, String> {
        match self {
            Self::Missing => Ok(SetupMode::FirstRun),
            Self::Failed(error) if error.recoverable() => {
                Ok(SetupMode::Recover)
            }
            Self::Failed(error) => Err(format!("无法打开 config.bin：{error}")),
            Self::Ready(_) => Err("设置已经完成".into()),
        }
    }
}

impl SetupMode {
    // Recheck the destination before changing the account. The file may
    // have been restored by the user while the wizard was open.
    fn check_destination(self, current: &Configuration) -> Result<()> {
        let mode = current
            .setup_mode()
            .map_err(anyhow::Error::msg)
            .context("配置文件已变化，请重新打开应用")?;
        ensure!(
            mode == Self::FirstRun || self == Self::Recover,
            "首次设置期间出现了已有配置，请重新打开应用"
        );
        Ok(())
    }
}

// Called on the storage thread because credential stores can prompt the user.
pub(super) fn inspect(mode: SetupMode) -> SetupInfo {
    let has_secret = match secret::read() {
        Ok(credentials) => credentials.is_some(),
        Err(error) => {
            error!("无法读取系统凭据", details: error);
            false
        }
    };
    SetupInfo {
        recovering: mode == SetupMode::Recover,
        directory_has_other_files: mode == SetupMode::FirstRun
            && directory_has_other_files(),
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
    config: &Config,
    credentials: Option<Credentials>,
) -> Result<()> {
    let file =
        config::prepare(config).context("无法在数据目录准备 config.bin")?;
    let account_changed = credentials.is_some();
    if let Some(credentials) = credentials {
        mode.check_destination(&Configuration::load())?;
        secret::write(&credentials).context("无法保存校园网账号")?;
    } else {
        ensure!(
            secret::read().context("无法读取校园网账号")?.is_some(),
            "系统凭据库中的账号已移除，请重新打开首次设置"
        );
    }
    let path = config::path();
    let result = match mode {
        SetupMode::FirstRun => file
            .persist_noclobber(path)
            .map(|_| ())
            .context("无法在数据目录创建 config.bin"),
        SetupMode::Recover => {
            config::replace_invalid(file, &path).context("无法替换 config.bin")
        }
    };
    if account_changed {
        result.context("校园网账号已保存，但配置文件写入失败")
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use std::{io, sync::Arc};

    use super::*;

    #[test]
    fn only_missing_or_invalid_files_allow_setup() {
        let ready = Configuration::Ready(Config::default());
        let invalid = Configuration::Failed(Arc::new(
            config::LoadError::Invalid(io::ErrorKind::InvalidData.into()),
        ));
        let unreadable = Configuration::Failed(Arc::new(
            config::LoadError::Read(io::ErrorKind::PermissionDenied.into()),
        ));

        assert_eq!(
            Configuration::Missing.setup_mode(),
            Ok(SetupMode::FirstRun)
        );
        assert_eq!(invalid.setup_mode(), Ok(SetupMode::Recover));
        assert!(ready.setup_mode().is_err());
        assert!(unreadable.setup_mode().is_err());
        assert_eq!(
            unreadable.require().unwrap_err(),
            unreadable.setup_mode().unwrap_err()
        );
    }

    #[test]
    fn a_restored_config_blocks_account_changes_in_both_modes() {
        let restored = Configuration::Ready(Config::default());
        let invalid = Configuration::Failed(Arc::new(
            config::LoadError::Invalid(io::ErrorKind::InvalidData.into()),
        ));
        for mode in [SetupMode::FirstRun, SetupMode::Recover] {
            assert!(mode.check_destination(&restored).is_err());
            assert!(mode.check_destination(&Configuration::Missing).is_ok());
        }
        assert!(SetupMode::FirstRun.check_destination(&invalid).is_err());
        assert!(SetupMode::Recover.check_destination(&invalid).is_ok());
    }
}
