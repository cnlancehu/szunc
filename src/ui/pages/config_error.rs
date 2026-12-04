use slint::ComponentHandle;

use super::navigation;
use crate::{
    app::{SetupMode, Storage},
    preferences::config::{self, LoadError},
    ui::{App, AppState, ConfigErrorState, Page},
};

pub(super) fn show(app: &App, error: LoadError, storage: &Storage) {
    let state = app.global::<ConfigErrorState>();
    let recoverable = matches!(error, LoadError::Invalid(_));
    state.set_path(config::path().to_string_lossy().as_ref().into());
    state.set_message(error.to_string().into());
    state.set_recoverable(recoverable);
    if recoverable {
        bind_recovery(app, storage.clone());
    }
    app.global::<AppState>().set_page(Page::ConfigError);
}

fn bind_recovery(app: &App, storage: Storage) {
    let weak = app.as_weak();
    app.global::<ConfigErrorState>().on_reconfigure(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<ConfigErrorState>();
        if app.global::<AppState>().get_page() != Page::ConfigError
            || state.get_preparing()
        {
            return;
        }
        state.set_preparing(true);
        state.set_feedback("".into());
        let weak = app.as_weak();
        let storage = storage.clone();
        if let Err(error) = slint::spawn_local(async move {
            let result = storage.inspect_setup().await;
            let Some(app) = weak.upgrade() else { return };
            app.global::<ConfigErrorState>().set_preparing(false);
            match result {
                Ok(info) => navigation::show_setup(
                    &app,
                    info,
                    storage,
                    SetupMode::Recover,
                ),
                Err(error) => show_error(&app, error),
            }
        }) {
            show_error(&app, error);
        }
    });
}

fn show_error(app: &App, error: impl std::fmt::Display) {
    let state = app.global::<ConfigErrorState>();
    state.set_preparing(false);
    state.set_feedback(format!("无法打开设置向导。{error}").into());
}
