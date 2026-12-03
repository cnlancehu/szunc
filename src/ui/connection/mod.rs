#[cfg(any(windows, target_os = "macos"))]
mod system_events;

use slint::{ComponentHandle, EventLoopError, JoinHandle};
#[cfg(any(windows, target_os = "macos"))]
pub(super) use system_events::SystemWatchers;

use super::{App, AppState, ConnectionStatus, UpdateState};
use crate::app::{self, Reconnect};

pub(super) fn bind(
    app: &App,
    reconnect: &Reconnect,
) -> Result<JoinHandle<()>, EventLoopError> {
    let state = app.global::<AppState>();
    let manual = reconnect.clone();
    state.on_request_network_check(move || manual.request_manual());

    let weak = app.as_weak();
    let mut updates = reconnect.subscribe();
    slint::spawn_local(async move {
        loop {
            let Some(app) = weak.upgrade() else { return };
            let snapshot = *updates.borrow_and_update();
            let state = app.global::<AppState>();
            let status = match snapshot.status {
                app::ConnectionStatus::Connecting => {
                    ConnectionStatus::Connecting
                }
                app::ConnectionStatus::Online => ConnectionStatus::Online,
                app::ConnectionStatus::Offline => ConnectionStatus::Offline,
                app::ConnectionStatus::Unknown => ConnectionStatus::Unknown,
            };
            let came_online = status == ConnectionStatus::Online
                && state.get_connection_status() != ConnectionStatus::Online;
            state.set_connection_status(status);
            state.set_network_check_in_progress(snapshot.checking);
            if came_online {
                app.global::<UpdateState>().invoke_check();
            }
            drop(app);
            if updates.changed().await.is_err() {
                return;
            }
        }
    })
}
