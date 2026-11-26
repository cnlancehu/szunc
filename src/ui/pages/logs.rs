use std::rc::Rc;

use slint::{ComponentHandle, Model, VecModel};
use tokio::sync::mpsc;

use crate::{
    logging::{LogUpdate, MAX_LOGS},
    ui::{App, LogViewModel},
};

pub(in crate::ui) fn bind(
    app: &App,
    mut updates: mpsc::UnboundedReceiver<LogUpdate>,
) -> Result<slint::JoinHandle<()>, slint::EventLoopError> {
    let model = Rc::new(VecModel::default());
    app.global::<LogViewModel>()
        .set_entries(model.clone().into());
    slint::spawn_local(async move {
        while let Some(update) = updates.recv().await {
            match update {
                LogUpdate::History(entries) => model.set_vec(entries),
                LogUpdate::Entry(entry) => {
                    if model.row_count() == MAX_LOGS {
                        model.remove(MAX_LOGS - 1);
                    }
                    model.insert(0, entry);
                }
            }
        }
    })
}
