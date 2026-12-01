use std::{future::Future, time::Duration};

use tokio::{sync::watch, task::JoinSet, time::timeout};

use super::{ConnectionState, ConnectionStatus, ManualReply, TIMER_TRIGGER};
use crate::{
    app::{connection::NetworkOutcome, reconnect::CheckResult},
    logging::{error, info},
};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(25);

/// At most one authentication may run. Manual callers share its result,
/// including when a path change requires replacing the in-flight probe.
#[derive(Default)]
pub(super) struct ActiveCheck {
    task: JoinSet<CheckResult>,
    replies: Vec<ManualReply>,
}

impl ActiveCheck {
    pub(super) fn is_idle(&self) -> bool {
        self.task.is_empty()
    }

    pub(super) fn add_manual(&mut self, reply: Option<ManualReply>) {
        self.replies.retain(|reply| !reply.is_closed());
        self.replies.extend(reply);
    }

    pub(super) fn start(
        &mut self,
        trigger: &'static str,
        probe: impl Future<Output = anyhow::Result<NetworkOutcome>> + Send + 'static,
        state: &watch::Sender<ConnectionState>,
    ) {
        state.send_modify(|state| state.checking = true);
        self.task.spawn(async move {
            match timeout(CHECK_TIMEOUT, probe).await {
                Ok(Ok(NetworkOutcome::AlreadyOnline)) => {
                    let message = "当前在线";
                    if trigger != TIMER_TRIGGER {
                        info!("{message}", details: format_args!("{trigger}"));
                    }
                    Ok(message)
                }
                Ok(Ok(NetworkOutcome::Online(message))) => {
                    info!("{message}", details: format_args!("{trigger}"));
                    Ok(message)
                }
                Ok(Ok(NetworkOutcome::Offline)) => {
                    let message = "似乎不在校园网范围内";
                    error!("{message}", details: format_args!("{trigger}"));
                    Err(message.into())
                }
                Ok(Err(error)) => {
                    error!(
                        "{error}",
                        details: format_args!("{error:#?}\n{trigger}"),
                    );
                    Err(format!("{error:#}"))
                }
                Err(error) => {
                    let message = "网络检查超时";
                    error!(
                        "{message}",
                        details: format_args!("{error:#?}\n{trigger}"),
                    );
                    Err(message.into())
                }
            }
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
        let status = if result.is_ok() {
            ConnectionStatus::Online
        } else {
            ConnectionStatus::Offline
        };
        state.send_replace(ConnectionState {
            checking: false,
            status,
        });
        for reply in self.replies.drain(..) {
            let _ = reply.send(result.clone());
        }
    }

    pub(super) async fn cancel(&mut self) {
        self.task.shutdown().await;
    }
}
