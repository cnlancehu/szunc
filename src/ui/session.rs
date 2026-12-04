use std::{cell::Cell, rc::Rc};

use slint::ComponentHandle;
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
};

use super::{connection, pages, watch as ui_watch, window};
use crate::{
    app::{Reconnect, Startup, Storage, WindowIntent, updates::Updates},
    logging::LogUpdate,
};

/// Returns whether the UI accepted a restart for the prepared update.
pub(crate) fn run(
    startup: Startup,
    activations: watch::Receiver<WindowIntent>,
    storage: &Storage,
    reconnect: &Reconnect,
    log_updates: mpsc::UnboundedReceiver<LogUpdate>,
    _runtime: &Runtime,
    updates: &Updates,
) -> anyhow::Result<bool> {
    let (app, tray_available) = window::create()?;
    #[cfg(target_os = "linux")]
    let _tray = window::register_tray(&app, tray_available.clone(), _runtime);
    pages::bind(&app, storage);
    #[cfg(any(windows, target_os = "macos"))]
    let _watchers = connection::SystemWatchers::start(reconnect);

    let mut subscriptions = Subscriptions::default();
    let restart = Rc::new(Cell::new(false));
    let restart_requested = restart.clone();
    let updater = updates.clone();
    subscriptions
        .tasks
        .push(pages::bind_update(&app, updates, move || {
            match slint::quit_event_loop() {
                Ok(()) => restart_requested.set(true),
                Err(error) => updater.restart_failed(error.into()),
            }
        })?);
    subscriptions.tasks.push(connection::bind(&app, reconnect)?);
    subscriptions
        .tasks
        .push(pages::bind_logs(&app, log_updates)?);

    let hidden = pages::open_startup(&app, startup, storage);
    window::setup(&app, hidden, tray_available, storage)?;
    // An activation received during startup runs after the initial show/hide.
    subscriptions.tasks.push(ui_watch::bind(
        &app,
        activations,
        |app, intent| {
            if intent == WindowIntent::Show {
                window::show(app.as_weak());
            }
        },
    )?);

    slint::run_event_loop_until_quit()?;
    Ok(restart.get())
}

#[derive(Default)]
struct Subscriptions {
    tasks: Vec<slint::JoinHandle<()>>,
}

impl Drop for Subscriptions {
    fn drop(&mut self) {
        for subscription in self.tasks.drain(..) {
            subscription.abort();
        }
    }
}
