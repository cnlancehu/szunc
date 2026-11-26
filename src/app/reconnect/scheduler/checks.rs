use std::{collections::HashMap, future::Future, time::Duration};

use tokio::{
    sync::watch,
    task::{Id, JoinSet},
    time::timeout,
};

use super::{CheckRequest, Trigger};
use crate::{
    app::{
        ConnectionStatus,
        connection::NetworkOutcome,
        reconnect::{CheckResult, ConnectionState},
    },
    logging::error,
};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_ACTIVE_CHECKS: usize = 2;

#[derive(Default)]
pub(super) struct ActiveChecks {
    tasks: JoinSet<CheckResult>,
    requests: HashMap<Id, CheckRequest>,
    found_online: bool,
}

impl ActiveChecks {
    pub(super) fn is_idle(&self) -> bool {
        self.tasks.is_empty()
    }

    pub(super) fn can_start(&self, trigger: Trigger) -> bool {
        self.tasks.len() < MAX_ACTIVE_CHECKS
            && !self
                .requests
                .values()
                .any(|request| request.trigger == trigger)
    }

    pub(super) fn start(
        &mut self,
        request: CheckRequest,
        probe: impl Future<Output = CheckResult> + Send + 'static,
        state: &watch::Sender<ConnectionState>,
    ) {
        if self.is_idle() {
            self.found_online = false;
            state.send_modify(|state| state.checking = true);
        }
        let task = self.tasks.spawn(async move {
            match timeout(CHECK_TIMEOUT, probe).await {
                Ok(result) => result,
                Err(_) => {
                    let message = "网络检查超时";
                    error!("Reconnect", "{message}");
                    Err(message.into())
                }
            }
        });
        self.requests.insert(task.id(), request);
    }

    pub(super) async fn complete(
        &mut self,
        state: &watch::Sender<ConnectionState>,
    ) {
        let Some(outcome) = self.tasks.join_next_with_id().await else {
            return;
        };
        let (id, result) = outcome
            .unwrap_or_else(|error| (error.id(), Err(error.to_string())));
        let request = self
            .requests
            .remove(&id)
            .expect("every probe has a request");
        self.found_online |= matches!(result, Ok(NetworkOutcome::Online(_)));
        let checking = !self.is_idle();
        state.send_modify(|state| {
            state.checking = checking;
            if self.found_online {
                state.status = ConnectionStatus::Online;
            } else if !checking {
                state.status = ConnectionStatus::Offline;
            }
        });
        if request.trigger == Trigger::Manual {
            let result = result.and_then(|outcome| match outcome {
                NetworkOutcome::Online(message) => Ok(message),
                NetworkOutcome::Offline => {
                    let message = "似乎不在校园网范围内";
                    error!("Reconnect", "{message}");
                    Err(message.into())
                }
            });
            for reply in request.replies {
                let _ = reply.send(result.clone());
            }
        }
    }

    pub(super) async fn shutdown(mut self) {
        self.tasks.shutdown().await;
    }
}
