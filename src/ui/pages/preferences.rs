use std::{cell::Cell, rc::Rc};

use slint::ComponentHandle;

use crate::{
    app::{SaveReport, Storage},
    logging::warn,
    preferences::{
        SystemPreferences,
        system::{AutoStartState, SystemChanges},
    },
    ui::{
        App, AppState, AutoStartState as UiAutoStartState, SaveFeedback,
        SaveStatus, SystemPreferencesDraft, SystemPreferencesState,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Idle,
    Reading,
    RequestedAgain,
}

pub(super) fn bind(app: &App, storage: &Storage) {
    let state = app.global::<AppState>();
    let weak = app.as_weak();
    let storage = storage.clone();
    let refresh = Rc::new(Cell::new(Refresh::Idle));
    state.on_refresh_system_preferences(move || {
        if refresh.get() != Refresh::Idle {
            refresh.set(Refresh::RequestedAgain);
            return;
        }
        refresh.set(Refresh::Reading);
        let app_handle = weak.clone();
        let storage = storage.clone();
        let pending = Rc::clone(&refresh);
        if let Err(error) = slint::spawn_local(async move {
            loop {
                let result = storage.system_preferences().await;
                let Some(app) = app_handle.upgrade() else {
                    return;
                };
                show_system_preferences(&app, result);
                if pending.replace(Refresh::Reading) != Refresh::RequestedAgain
                {
                    break;
                }
            }
            pending.set(Refresh::Idle);
        }) {
            refresh.set(Refresh::Idle);
            if let Some(app) = weak.upgrade() {
                read_failed(&app, error);
            }
        }
    });
    state.invoke_refresh_system_preferences();
}

pub(super) fn show_system_preferences(
    app: &App,
    result: Result<SystemPreferences, String>,
) {
    match result {
        Ok(system) => app
            .global::<AppState>()
            .set_system_preferences(system.into()),
        Err(error) => read_failed(app, error),
    }
}

impl From<SystemPreferences> for SystemPreferencesState {
    fn from(system: SystemPreferences) -> Self {
        let auto_start = match system.auto_start {
            AutoStartState::Unavailable => UiAutoStartState::Unavailable,
            AutoStartState::Unreadable => UiAutoStartState::Unreadable,
            AutoStartState::Disabled => UiAutoStartState::Disabled,
            AutoStartState::Enabled => UiAutoStartState::Enabled,
            AutoStartState::RequiresApproval => {
                UiAutoStartState::RequiresApproval
            }
        };
        Self {
            initialized: true,
            auto_start,
            captive_portal_readable: system.captive_portal_disabled.is_some(),
            captive_portal_disabled: system
                .captive_portal_disabled
                .unwrap_or_default(),
        }
    }
}

pub(super) fn system_changes(
    app: &App,
    draft: SystemPreferencesDraft,
) -> SystemChanges {
    let state = app.global::<AppState>();
    let system = state.get_system_preferences();
    SystemChanges {
        auto_start: (state.get_auto_start_readable()
            && state.get_auto_start_enabled() != draft.auto_start_enabled)
            .then_some(draft.auto_start_enabled),
        captive_portal_disabled: (system.captive_portal_readable
            && system.captive_portal_disabled != draft.captive_portal_disabled)
            .then_some(draft.captive_portal_disabled),
    }
}

fn read_failed(app: &App, error: impl std::fmt::Debug) {
    warn!("无法读取系统设置", details: error);
    app.global::<AppState>()
        .set_system_preferences(SystemPreferencesState {
            initialized: true,
            ..Default::default()
        });
}

impl From<SaveReport> for SaveFeedback {
    fn from(report: SaveReport) -> Self {
        let mut lines = Vec::new();
        if !report.saved.is_empty() {
            lines.push(format!("已保存：{}", report.saved.join("、")));
        }
        let status = if report.failures.is_empty() {
            if lines.is_empty() {
                lines.push("设置已保存".into());
            }
            SaveStatus::Succeeded
        } else {
            let partial = !lines.is_empty();
            for failure in report.failures {
                lines.push(format!("保存失败：{failure}"));
            }
            if partial {
                SaveStatus::Partial
            } else {
                SaveStatus::Failed
            }
        };
        Self {
            status,
            message: lines.join("\n").into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_feedback_names_successful_and_failed_changes() {
        for (saved, failed) in
            [("应用配置", "登录时启动"), ("登录时启动", "应用配置")]
        {
            let feedback = SaveFeedback::from(SaveReport {
                saved: vec![saved],
                failures: vec![format!("{failed}：拒绝访问")],
            });
            assert_eq!(feedback.status, SaveStatus::Partial);
            assert_eq!(
                feedback.message.as_str(),
                format!("已保存：{saved}\n保存失败：{failed}：拒绝访问")
            );
        }
    }
}
