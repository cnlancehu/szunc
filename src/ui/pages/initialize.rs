use slint::ComponentHandle;

use super::{navigation, preferences};
use crate::{
    app::{SetupInfo, Storage},
    logging::error,
    secret::Credentials,
    ui::{
        App, AppState, Page, SaveFeedback, SaveStatus, SettingsState,
        SetupState,
    },
};

pub(super) fn bind(app: &App, info: SetupInfo, storage: Storage) {
    let setup = app.global::<SetupState>();
    setup.set_storage_directory(
        crate::working_dir().to_string_lossy().as_ref().into(),
    );
    setup.set_directory_has_other_files(info.directory_has_other_files);
    setup.set_has_saved_account(info.has_secret);

    let weak = app.as_weak();
    setup.on_complete_setup(
        move |config, username, password, auto_start, captive_portal| {
            let Some(app) = weak.upgrade() else { return };
            let setup = app.global::<SetupState>();
            let state = app.global::<AppState>();
            if state.get_page() != Page::Setup
                || setup.get_save_feedback().status == SaveStatus::Saving
            {
                return;
            }
            let credentials =
                (!setup.get_has_saved_account()).then(|| Credentials {
                    username: username.trim().to_owned(),
                    password: password.to_string(),
                });
            setup.set_save_feedback(SaveFeedback {
                status: SaveStatus::Saving,
                ..Default::default()
            });
            let (auto_start, captive_portal) =
                preferences::changes(&app, auto_start, captive_portal);
            let storage = storage.clone();

            let weak = weak.clone();
            if let Err(error) = slint::spawn_local(async move {
                let result = storage
                    .initialize(config, credentials, auto_start, captive_portal)
                    .await;
                let Some(app) = weak.upgrade() else { return };
                app.global::<AppState>().invoke_refresh_system_preferences();
                match result {
                    Ok(saved) => {
                        if let Some(error) = saved.system_error {
                            app.global::<SettingsState>().set_save_feedback(
                                SaveFeedback {
                                    status: SaveStatus::Failed,
                                    message: error.into(),
                                },
                            );
                        }
                        navigation::show_home(&app, saved.config);
                        app.global::<SetupState>()
                            .set_save_feedback(SaveFeedback::default());
                    }
                    Err(error) => show_error(&app, error),
                }
            }) {
                show_error(&app, error);
            }
        },
    );
}

fn show_error(app: &App, error: impl std::fmt::Display + std::fmt::Debug) {
    error!(details: error, "保存首次设置失败");
    app.global::<SetupState>().set_save_feedback(SaveFeedback {
        status: SaveStatus::Failed,
        message: format!("保存失败：{error}").into(),
    });
}
