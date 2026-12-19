mod backend;
mod center;
mod events;
mod font;
mod gestures;
#[cfg_attr(target_os = "linux", path = "tray/linux.rs")]
mod tray;
mod visibility;

use std::sync::{Arc, atomic::AtomicBool};

use slint::{ComponentHandle, EventLoopError};
#[cfg(target_os = "linux")]
pub(super) use tray::register as register_tray;
pub(super) use visibility::show;

#[cfg(not(target_os = "linux"))]
use self::tray::Tray;
use super::App;
use crate::app::Storage;

pub(super) fn create() -> anyhow::Result<(App, Arc<AtomicBool>)> {
    #[cfg(not(target_os = "linux"))]
    let tray = Tray::default();
    #[cfg(not(target_os = "linux"))]
    let tray_available = tray.availability();
    #[cfg(target_os = "linux")]
    let tray_available = Arc::default();
    backend::select(
        #[cfg(not(target_os = "linux"))]
        tray,
    )?;
    font::setup();

    let app = App::new()?;
    #[cfg(not(target_os = "linux"))]
    Tray::bind(app.as_weak());
    Ok((app, tray_available))
}

pub(super) fn setup(
    app: &App,
    hidden: bool,
    tray_available: Arc<AtomicBool>,
    storage: &Storage,
) -> Result<(), EventLoopError> {
    events::bind(app);
    gestures::bind(app);
    visibility::bind_close(app, tray_available.clone(), storage.clone());
    visibility::initialize(app, hidden, tray_available)
}
