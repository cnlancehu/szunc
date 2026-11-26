mod save;

use slint::ComponentHandle;

use super::preferences;
use crate::{
    app::Storage,
    secret::Credentials,
    ui::{App, AppState, SettingsState},
};

pub(super) fn bind(app: &App, storage: Storage) {
    let state = app.global::<SettingsState>();
    let weak = app.as_weak();
    let preferences_storage = storage.clone();
    state.on_save_preferences(move |config, auto_start, captive_portal| {
        let Some(app) = weak.upgrade() else { return };
        let storage = preferences_storage.clone();
        let (auto_start, captive_portal) =
            preferences::changes(&app, auto_start, captive_portal);
        save::submit(
            &app,
            async move {
                storage
                    .save_preferences(config, auto_start, captive_portal)
                    .await
            },
            |app, result| {
                let state = app.global::<AppState>();
                state.invoke_refresh_system_preferences();
                let saved = result?;
                state.set_config(saved.config);
                saved.system_error.map_or(Ok("设置已保存"), Err)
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
            |_, result| result.map(|()| "账号已更新"),
        );
    });
}
