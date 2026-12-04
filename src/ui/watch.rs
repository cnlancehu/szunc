use slint::{ComponentHandle, EventLoopError, JoinHandle};
use tokio::sync::watch;

use super::App;

pub(super) fn bind<T: Clone + 'static>(
    app: &App,
    mut updates: watch::Receiver<T>,
    mut render: impl FnMut(&App, T) + 'static,
) -> Result<JoinHandle<()>, EventLoopError> {
    let weak = app.as_weak();
    slint::spawn_local(async move {
        loop {
            {
                let Some(app) = weak.upgrade() else { return };
                let snapshot = updates.borrow_and_update().clone();
                render(&app, snapshot);
            }
            if updates.changed().await.is_err() {
                return;
            }
        }
    })
}
