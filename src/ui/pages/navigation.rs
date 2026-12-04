use slint::ComponentHandle;

use super::{config_error, initialize};
use crate::{
    app::{SetupInfo, SetupMode, Startup, Storage},
    preferences::Config,
    ui::{App, AppState, Page},
};

/// Select the first page and return whether the window should start hidden.
pub(in crate::ui) fn open_startup(
    app: &App,
    startup: Startup,
    storage: &Storage,
) -> bool {
    match startup {
        Startup::Ready { config, hidden } => {
            show_home(app, config);
            hidden
        }
        Startup::Setup(info) => {
            show_setup(app, info, storage.clone(), SetupMode::FirstRun);
            false
        }
        Startup::ConfigError(error) => {
            config_error::show(app, error, storage);
            false
        }
    }
}

pub(super) fn show_setup(
    app: &App,
    info: SetupInfo,
    storage: Storage,
    mode: SetupMode,
) {
    initialize::bind(app, info, storage, mode);
    app.global::<AppState>().set_page(Page::Setup);
}

pub(super) fn show_home(app: &App, config: Config) {
    let state = app.global::<AppState>();
    state.set_config(config.into());
    state.set_page(Page::Home);
}
