use slint::ComponentHandle;

use super::initialize;
use crate::{
    app::{Startup, Storage},
    ui::{App, AppState, Config, Page},
};

/// Select the first page and return whether the window should start hidden.
pub(in crate::ui) fn open_startup(
    app: &App,
    startup: Startup,
    storage: &Storage,
) -> bool {
    let state = app.global::<AppState>();
    match startup {
        Startup::Ready { config, hidden } => {
            show_home(app, config);
            hidden
        }
        Startup::Setup(info) => {
            initialize::bind(app, info, storage.clone());
            state.set_page(Page::Setup);
            false
        }
        Startup::ConfigError(detail) => {
            state.set_config_error(detail.into());
            state.set_page(Page::ConfigError);
            false
        }
    }
}

pub(super) fn show_home(app: &App, config: Config) {
    let state = app.global::<AppState>();
    state.set_config(config);
    state.set_page(Page::Home);
}
