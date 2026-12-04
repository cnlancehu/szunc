mod save;

use slint::ComponentHandle;

use super::preferences;
use crate::{
    app::Storage,
    preferences::Config,
    secret::Credentials,
    ui::{App, AppState, SaveFeedback, SaveStatus, SettingsState},
};

pub(super) fn bind(app: &App, storage: Storage) {
    let state = app.global::<SettingsState>();
    let weak = app.as_weak();
    let preferences_storage = storage.clone();
    state.on_save_preferences(move |draft| {
        let Some(app) = weak.upgrade() else { return };
        let storage = preferences_storage.clone();
        let system_changes = preferences::system_changes(&app, draft.system);
        save::submit(
            &app,
            async move {
                let config = Config::try_from(draft.config)
                    .map_err(|error| error.to_string())?;
                storage.save_preferences(config, system_changes).await
            },
            |app, saved| {
                let state = app.global::<AppState>();
                preferences::show_system_preferences(app, saved.system);
                state.set_config(saved.config.into());
                saved.report.into()
            },
        );
    });

    let weak = app.as_weak();
    state.on_save_campus_account(move |username, password| {
        let Some(app) = weak.upgrade() else { return };
        let storage = storage.clone();
        let credentials = Credentials {
            username: username.trim().to_owned(),
            password: password.to_string(),
        };
        save::submit(
            &app,
            async move { storage.save_account(credentials).await },
            |_, ()| SaveFeedback {
                status: SaveStatus::Succeeded,
                message: "账号已更新".into(),
            },
        );
    });
}
