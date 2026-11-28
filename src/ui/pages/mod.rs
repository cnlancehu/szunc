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
    ui::{App, AppInfo},
};

pub(super) fn bind(app: &App, storage: &Storage) {
    app.global::<AppInfo>().set_version(crate::VERSION.into());
    preferences::bind(app, storage);
    settings::bind(app, storage.clone());
}
