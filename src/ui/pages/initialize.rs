use slint::ComponentHandle;

use super::{navigation, preferences};
use crate::{
    app::{SetupInfo, SetupMode, Storage},
    logging::error,
    secret::Credentials,
    ui::{
        App, AppState, Page, SaveFeedback, SaveStatus, SettingsState,
        SetupState,
    },
};

pub(super) fn bind(
    app: &App,
    info: SetupInfo,
    storage: Storage,
    mode: SetupMode,
) {
    let setup = app.global::<SetupState>();
    let recovering = mode == SetupMode::Recover;
    setup.set_recovering(recovering);
    setup.set_storage_directory(
        crate::working_dir().to_string_lossy().as_ref().into(),
    );
    setup.set_directory_has_other_files(
        !recovering && info.directory_has_other_files,
    );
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
                let result = async {
                    let report = storage
                        .initialize(
                            mode,
                            config,
                            credentials,
                            auto_start,
                            captive_portal,
                        )
                        .await?;
                    let config = storage.config()?;
                    let system = storage.system_preferences().await;
                    Ok::<_, String>((report, config, system))
                }
                .await;
                let Some(app) = weak.upgrade() else { return };
                match result {
                    Ok((report, config, system)) => {
                        preferences::show_system_preferences(&app, system);
                        if !report.failures.is_empty() {
                            app.global::<SettingsState>()
                                .set_save_feedback(report.into());
                        }
                        navigation::show_home(&app, config);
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
    error!("无法保存设置向导中的配置", details: error);
    app.global::<SetupState>().set_save_feedback(SaveFeedback {
        status: SaveStatus::Failed,
        message: format!("保存失败：{error}").into(),
    });
}
