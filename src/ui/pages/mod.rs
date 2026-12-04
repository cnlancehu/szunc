mod about;
mod config_error;
mod initialize;
mod logs;
mod navigation;
mod preferences;
mod settings;

pub(super) use about::bind as bind_update;
pub(super) use logs::bind as bind_logs;
pub(super) use navigation::open_startup;
use slint::ComponentHandle;

use crate::{
    app::Storage,
    preferences::{Config, config::ReconnectInterval},
    ui::{App, AppInfo, AppState},
};

pub(super) fn bind(app: &App, storage: &Storage) {
    app.global::<AppInfo>().set_version(crate::VERSION.into());
    let state = app.global::<AppState>();
    state.set_config(Config::default().into());
    state
        .set_minimum_reconnect_interval_seconds(ReconnectInterval::MIN_SECONDS);
    state
        .set_maximum_reconnect_interval_seconds(ReconnectInterval::MAX_SECONDS);
    preferences::bind(app, storage);
    settings::bind(app, storage.clone());
}
