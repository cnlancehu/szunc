use anyhow::{Context, Result};
use tokio::sync::watch;

use super::{
    Configuration, SavedPreferences,
    setup::{self, SetupMode},
};
use crate::{
    logging::{LogWriter, error, info},
    preferences::{
        Config, SystemPreferences, config,
        system::{self, SystemChanges},
    },
    secret::{self, Credentials},
};

#[derive(Default)]
pub(crate) struct SaveReport {
    pub saved: Vec<&'static str>,
    pub failures: Vec<String>,
}

impl SaveReport {
    fn record(&mut self, name: &'static str, result: Result<()>) {
        match result {
            Ok(()) => self.saved.push(name),
            Err(error) => {
                error!("{name}保存失败", details: error);
                self.failures.push(format!("{name}：{error:#}"));
            }
        }
    }

    /// Return whether a write was attempted and the system needs rereading.
    fn apply_change(
        &mut self,
        name: &'static str,
        current: Option<bool>,
        requested: Option<bool>,
        write: impl FnOnce(bool) -> Result<()>,
    ) -> bool {
        let Some(value) = requested else { return false };
        let Some(current) = current else {
            self.record(name, Err(anyhow::anyhow!("无法读取当前系统设置")));
            return false;
        };
        if current == value {
            return false;
        }
        self.record(name, write(value));
        true
    }
}

pub(super) fn initialize(
    configuration: &watch::Sender<Configuration>,
    logs: &LogWriter,
    config: Config,
    credentials: Option<Credentials>,
    changes: SystemChanges,
) -> Result<SavedPreferences, String> {
    let mode = configuration.borrow().setup_mode()?;
    setup::save(mode, &config, credentials)
        .map_err(|error| format!("{error:#}"))?;
    logs.enable_file();
    configuration.send_replace(Configuration::Ready(config));
    let name = match mode {
        SetupMode::FirstRun => "首次设置已完成",
        SetupMode::Recover => "配置已手动恢复",
    };
    info!("{name}");
    let mut report = SaveReport::default();
    report.saved.push(name);
    let system = save_system_preferences(changes, &mut report);
    Ok(SavedPreferences {
        config,
        system,
        report,
    })
}

pub(super) fn save_preferences(
    configuration: &watch::Sender<Configuration>,
    next: Config,
    changes: SystemChanges,
) -> Result<SavedPreferences, String> {
    let mut config = configuration.borrow().require()?;
    let mut report = SaveReport::default();
    if config != next {
        let result = write_config(&next).map(|()| {
            configuration.send_replace(Configuration::Ready(next));
            config = next;
        });
        report.record("应用配置", result);
    }
    let system = save_system_preferences(changes, &mut report);
    if report.failures.is_empty() {
        info!("设置已保存");
    }
    Ok(SavedPreferences {
        config,
        system,
        report,
    })
}

fn save_system_preferences(
    changes: SystemChanges,
    report: &mut SaveReport,
) -> SystemPreferences {
    let current = SystemPreferences::read();
    let auto_start = report.apply_change(
        "登录时启动",
        current.auto_start_enabled(),
        changes.auto_start,
        system::set_auto_start,
    );
    let portal = report.apply_change(
        "Windows 认证弹窗",
        current.captive_portal_disabled,
        changes.captive_portal_disabled,
        system::set_captive_portal_disabled,
    );
    if auto_start || portal {
        SystemPreferences::read()
    } else {
        current
    }
}

fn write_config(next: &Config) -> Result<()> {
    config::prepare(next)
        .context("无法准备新的配置文件")?
        .persist(config::path())
        .context("无法替换 config.bin")?;
    Ok(())
}

pub(super) fn save_account(
    configuration: &watch::Sender<Configuration>,
    credentials: Credentials,
) -> Result<(), String> {
    configuration.borrow().require()?;
    secret::write(&credentials)
        .context("无法写入系统凭据库")
        .inspect(|()| info!("校园网账号已更新"))
        .map_err(|error| {
            error!("{error}", details: error);
            format!("{error:#}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_but_unreadable_settings_are_reported_without_writing() {
        let mut report = SaveReport::default();
        let no_write = |_| panic!("unexpected system write");
        assert!(!report.apply_change("未编辑", None, None, no_write));
        assert!(!report.apply_change(
            "无变化",
            Some(true),
            Some(true),
            no_write
        ));
        assert!(report.failures.is_empty());

        assert!(!report.apply_change("登录时启动", None, Some(true), no_write));
        assert_eq!(report.failures, ["登录时启动：无法读取当前系统设置"]);
        assert!(report.apply_change(
            "Windows 认证弹窗",
            Some(false),
            Some(true),
            |value| {
                assert!(value);
                Ok(())
            }
        ));
        assert_eq!(report.saved, ["Windows 认证弹窗"]);
    }
}
