use slint::ComponentHandle;
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
};

use super::{connection, pages, window};
use crate::{
    app::{Reconnect, Startup, Storage},
    logging::LogUpdate,
    update::PreparedUpdate,
};

pub(crate) fn run(
    startup: Startup,
    mut activations: watch::Receiver<crate::app::WindowIntent>,
    storage: &Storage,
    reconnect: &Reconnect,
    log_updates: mpsc::UnboundedReceiver<LogUpdate>,
    runtime: &Runtime,
) -> anyhow::Result<Option<PreparedUpdate>> {
    let (app, tray_available) = window::create()?;
    #[cfg(target_os = "linux")]
    let _tray = window::register_tray(&app, tray_available.clone(), runtime);
    pages::bind(&app, storage);
    let pending_update = pages::bind_update(&app, runtime.handle());

    #[cfg(any(windows, target_os = "macos"))]
    let _watchers = connection::SystemWatchers::start(reconnect);

    let mut subscriptions = Subscriptions::default();
    subscriptions.tasks.push(connection::bind(&app, reconnect)?);
    subscriptions
        .tasks
        .push(pages::bind_logs(&app, log_updates)?);

    let hidden = pages::open_startup(&app, startup, storage);
    window::setup(&app, hidden, tray_available, storage)?;
    // An activation received during startup runs after the initial show/hide.
    let weak = app.as_weak();
    subscriptions.tasks.push(slint::spawn_local(async move {
        while activations.changed().await.is_ok() {
            window::show(weak.clone());
        }
    })?);

    slint::run_event_loop_until_quit()?;
    Ok(pending_update.take())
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
