#[cfg(any(windows, target_os = "macos"))]
use anyhow::Context;
use anyhow::Result;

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
    pub captive_portal_disabled: Option<bool>,
}

impl SystemPreferences {
    pub(crate) fn read() -> Self {
        Self {
            auto_start: read_auto_start(),
            captive_portal_disabled: cfg_select! {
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

pub(crate) struct SystemChanges {
    pub auto_start: Option<bool>,
    pub captive_portal_disabled: Option<bool>,
}

pub(crate) fn set_auto_start(enabled: bool) -> Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    crate::service::auto_start::configure(enabled, crate::exe_path())
        .context("无法设置登录时启动")?;
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = enabled;
    Ok(())
}

pub(crate) fn set_captive_portal_disabled(disabled: bool) -> Result<()> {
    #[cfg(windows)]
    crate::service::captive_portal::configure(disabled)
        .context("无法保存 Windows 认证弹窗设置")?;
    #[cfg(not(windows))]
    let _ = disabled;
    Ok(())
}
