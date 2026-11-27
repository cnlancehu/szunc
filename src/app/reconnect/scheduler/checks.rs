use std::{future::Future, time::Duration};

use tokio::{sync::watch, task::JoinSet, time::timeout};

use super::{
    CheckResult, ConnectionState, ConnectionStatus, ManualReply, NetworkCheck,
};
use crate::{app::connection::NetworkOutcome, logging::error};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(25);

/// At most one authentication may run. Manual callers share its result,
/// including when a path change requires replacing the in-flight probe.
#[derive(Default)]
pub(super) struct ActiveCheck {
    task: JoinSet<CheckResult>,
    replies: Vec<ManualReply>,
    manual: bool,
}

impl ActiveCheck {
    pub(super) fn is_idle(&self) -> bool {
        self.task.is_empty()
    }

    pub(super) fn add_manual(&mut self, reply: Option<ManualReply>) {
        self.manual = true;
        self.replies.retain(|reply| !reply.is_closed());
        self.replies.extend(reply);
    }

    pub(super) fn reason(&self) -> NetworkCheck {
        if self.manual {
            NetworkCheck::Manual
        } else {
            NetworkCheck::Automatic
        }
    }

    pub(super) fn start(
        &mut self,
        probe: impl Future<Output = CheckResult> + Send + 'static,
        state: &watch::Sender<ConnectionState>,
    ) {
        state.send_modify(|state| state.checking = true);
        self.task.spawn(async move {
            timeout(CHECK_TIMEOUT, probe).await.unwrap_or_else(|error| {
                let message = "网络检查超时";
                error!(details: error, "{message}");
                Err(message.into())
            })
        });
    }

    pub(super) async fn complete(
        &mut self,
        state: &watch::Sender<ConnectionState>,
    ) {
        let Some(outcome) = self.task.join_next().await else {
            return;
        };
        let result = outcome.unwrap_or_else(|error| Err(error.to_string()));
        let status = if matches!(result, Ok(NetworkOutcome::Online(_))) {
            ConnectionStatus::Online
        } else {
            ConnectionStatus::Offline
        };
        state.send_replace(ConnectionState {
            checking: false,
            status,
        });
        if std::mem::take(&mut self.manual) {
            let result = result.and_then(|outcome| match outcome {
                NetworkOutcome::Online(message) => Ok(message),
                NetworkOutcome::Offline => {
                    let message = "似乎不在校园网范围内";
                    error!("{message}");
                    Err(message.into())
                }
            });
            for reply in self.replies.drain(..) {
                let _ = reply.send(result.clone());
            }
        }
    }

    pub(super) async fn cancel(&mut self) {
        self.task.shutdown().await;
    }
}
