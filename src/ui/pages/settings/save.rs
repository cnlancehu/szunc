use std::future::Future;

use slint::ComponentHandle;

use crate::ui::{App, AppState, Page, SaveFeedback, SaveStatus, SettingsState};

pub(super) fn submit<T: 'static>(
    app: &App,
    request: impl Future<Output = Result<T, String>> + 'static,
    complete: impl FnOnce(&App, Result<T, String>) -> Result<&'static str, String>
    + 'static,
) {
    let state = app.global::<SettingsState>();
    if app.global::<AppState>().get_page() != Page::Home
        || state.get_save_feedback().status == SaveStatus::Saving
    {
        return;
    }

    state.set_save_feedback(SaveFeedback {
        status: SaveStatus::Saving,
        ..Default::default()
    });

    let weak = app.as_weak();
    let task = slint::spawn_local(async move {
        let result = request.await;
        let Some(app) = weak.upgrade() else { return };
        finish(&app, complete(&app, result));
    });
    if let Err(error) = task {
        finish(app, Err(error.to_string()));
    }
}

fn finish(app: &App, result: Result<&'static str, String>) {
    let feedback = match result {
        Ok(message) => SaveFeedback {
            status: SaveStatus::Succeeded,
            message: message.into(),
        },
        Err(message) => SaveFeedback {
            status: SaveStatus::Failed,
            message: message.into(),
        },
    };
    app.global::<SettingsState>().set_save_feedback(feedback);
}
