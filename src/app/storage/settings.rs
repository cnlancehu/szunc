use anyhow::{Context, Result};
use tokio::sync::watch;

use super::{Configuration, SavedPreferences, configured};
use crate::{
    app::setup::{self, SetupMode},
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
}

pub(super) fn initialize(
    configuration: &watch::Sender<Configuration>,
    logs: &LogWriter,
    mode: SetupMode,
    config: Config,
    credentials: Option<Credentials>,
    changes: SystemChanges,
) -> Result<SavedPreferences, String> {
    match &*configuration.borrow() {
        Ok(Some(_)) => return Err("设置已经完成".into()),
        Err(error) if mode == SetupMode::FirstRun => return Err(error.clone()),
        _ => {}
    }
    let config = setup::save(mode, config, credentials)
        .map_err(|error| format!("{error:#}"))?;
    logs.enable_file();
    let _ = configuration.send_replace(Ok(Some(config)));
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
    let mut config = configured(&configuration.borrow())?;
    let mut report = SaveReport::default();
    if config != next {
        let result = write_config(&next).map(|()| {
            let _ = configuration.send_replace(Ok(Some(next)));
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
    let changes = current.needed_changes(changes);
    if changes.auto_start.is_none() && changes.captive_portal_disabled.is_none()
    {
        return current;
    }
    if let Some(enabled) = changes.auto_start {
        report.record("登录时启动", system::set_auto_start(enabled));
    }
    if let Some(disabled) = changes.captive_portal_disabled {
        report.record(
            "Windows 认证弹窗",
            system::set_captive_portal_disabled(disabled),
        );
    }
    SystemPreferences::read()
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
    let result = if matches!(*configuration.borrow(), Ok(Some(_))) {
        secret::write(&credentials).context("无法写入系统凭据库")
    } else {
        Err(anyhow::anyhow!("请先完成首次设置"))
    };
    result
        .inspect(|()| info!("校园网账号已更新"))
        .map_err(|error| {
            error!("{error}", details: error);
            format!("{error:#}")
        })
}
