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

    pub(crate) fn needed_changes(
        &self,
        requested: SystemChanges,
    ) -> SystemChanges {
        let auto_start = match self.auto_start {
            AutoStartState::Enabled | AutoStartState::RequiresApproval => {
                Some(true)
            }
            AutoStartState::Disabled => Some(false),
            AutoStartState::Unavailable | AutoStartState::Unreadable => None,
        };
        SystemChanges {
            auto_start: requested.auto_start.filter(|enabled| {
                auto_start.is_some_and(|current| current != *enabled)
            }),
            captive_portal_disabled: requested.captive_portal_disabled.filter(
                |disabled| {
                    self.captive_portal_disabled
                        .is_some_and(|current| current != *disabled)
                },
            ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_changes_use_the_readable_system_values() {
        let current = SystemPreferences {
            auto_start: AutoStartState::RequiresApproval,
            captive_portal_disabled: None,
        };
        let changes = current.needed_changes(SystemChanges {
            auto_start: Some(true),
            captive_portal_disabled: Some(true),
        });
        assert_eq!(changes.auto_start, None);
        assert_eq!(changes.captive_portal_disabled, None);

        let current = SystemPreferences {
            auto_start: AutoStartState::Disabled,
            captive_portal_disabled: Some(true),
        };
        let changes = current.needed_changes(SystemChanges {
            auto_start: Some(true),
            captive_portal_disabled: None,
        });
        assert_eq!(changes.auto_start, Some(true));
        assert_eq!(changes.captive_portal_disabled, None);
    }
}
