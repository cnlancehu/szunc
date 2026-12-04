use anyhow::{Context, Result};

use crate::{
    logging::error,
    preferences::{Config, config, system::SystemChanges},
    secret::{self, Credentials},
};

#[derive(Default)]
pub(crate) struct SaveReport {
    pub saved: Vec<&'static str>,
    pub failures: Vec<String>,
}

impl SaveReport {
    pub(super) fn record(&mut self, name: &'static str, result: Result<()>) {
        match result {
            Ok(()) => self.saved.push(name),
            Err(error) => {
                error!("{name}保存失败", details: error);
                self.failures.push(format!("{name}：{error:#}"));
            }
        }
    }
}

pub(super) fn save_system_preferences(
    changes: SystemChanges,
    report: &mut SaveReport,
) {
    if let Some(enabled) = changes.auto_start {
        report.record("登录时启动", configure_auto_start(enabled));
    }
    if let Some(disabled) = changes.captive_portal_disabled {
        report.record("Windows 认证弹窗", configure_captive_portal(disabled));
    }
}

fn configure_auto_start(enabled: bool) -> Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    crate::service::auto_start::configure(enabled, crate::exe_path())
        .context("无法设置登录时启动")?;
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = enabled;
    Ok(())
}

fn configure_captive_portal(disable: bool) -> Result<()> {
    #[cfg(windows)]
    crate::service::captive_portal::configure(disable)
        .context("无法保存 Windows 认证弹窗设置")?;
    #[cfg(not(windows))]
    let _ = disable;
    Ok(())
}

pub(super) fn save(next: &Config) -> Result<()> {
    config::prepare(next)
        .context("无法准备新的配置文件")?
        .persist(config::path())
        .context("无法替换 config.bin")?;
    Ok(())
}

pub(super) fn save_account(credentials: &Credentials) -> Result<()> {
    secret::write(credentials).context("无法写入系统凭据库")
}
