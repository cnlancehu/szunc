use anyhow::{Context, Result};

use crate::{
    config::{self, Config},
    logging::error,
    secret::{self, Credentials},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoStartState {
    #[cfg_attr(windows, allow(dead_code))]
    Unavailable,
    #[cfg_attr(not(windows), allow(dead_code))]
    Unreadable,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    Disabled,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    Enabled,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    RequiresApproval,
}

pub(crate) struct SystemPreferences {
    pub auto_start: AutoStartState,
    pub captive_portal: Option<bool>,
}

impl SystemPreferences {
    pub(super) fn read() -> Self {
        Self {
            auto_start: read_auto_start(),
            captive_portal: cfg_select! {
                windows => crate::service::captive_portal::disabled().ok(),
                _ => None,
            },
        }
    }
}

fn read_auto_start() -> AutoStartState {
    cfg_select! {
        windows => match crate::service::auto_start::status() {
            Ok(Some(task))
                if task.enabled && task.exe_path == crate::exe_path() =>
            {
                AutoStartState::Enabled
            }
            Ok(_) => AutoStartState::Disabled,
            Err(_) => AutoStartState::Unreadable,
        },
        target_os = "macos" => {
            use crate::service::auto_start::{self, LoginItemStatus};
            if !auto_start::available() {
                return AutoStartState::Unavailable;
            }
            match auto_start::status() {
                LoginItemStatus::Unregistered => AutoStartState::Disabled,
                LoginItemStatus::Enabled => AutoStartState::Enabled,
                LoginItemStatus::RequiresApproval => {
                    AutoStartState::RequiresApproval
                }
            }
        }
        _ => AutoStartState::Unavailable,
    }
}

pub(super) struct SystemChanges {
    pub auto_start: Option<bool>,
    pub captive_portal: Option<bool>,
}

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
                error!(details: error, "{name}保存失败");
                self.failures.push(format!("{name}：{error:#}"));
            }
        }
    }
}

impl SystemChanges {
    pub(super) fn apply(self, report: &mut SaveReport) {
        if let Some(enabled) = self.auto_start {
            report.record("登录时启动", configure_auto_start(enabled));
        }
        if let Some(disable) = self.captive_portal {
            report
                .record("Windows 认证弹窗", configure_captive_portal(disable));
        }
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
