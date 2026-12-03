use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Error, Result, anyhow};
use tokio::{sync::watch, task::JoinSet, time::timeout};

use super::{ConnectionState, ConnectionStatus, ManualReply, TIMER_TRIGGER};
use crate::{
    app::connection::NetworkOutcome,
    logging::{error, info},
};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(25);
// Leave time to send the result before the IPC server's 30-second deadline.
pub(super) const CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
#[error("无法确认认证结果")]
struct AuthenticationUnconfirmed;

/// At most one authentication may run. Manual callers share its result,
/// including when a path change requires replacing the in-flight probe.
#[derive(Default)]
pub(super) struct ActiveCheck {
    task: JoinSet<Result<&'static str>>,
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

    pub(super) fn start<F>(
        &mut self,
        trigger: &'static str,
        probe: impl FnOnce(Arc<AtomicBool>) -> F,
        confirm_online: impl Future<Output = bool> + Send + 'static,
        state: &watch::Sender<ConnectionState>,
    ) where
        F: Future<Output = Result<NetworkOutcome>> + Send + 'static,
    {
        let submitted = Arc::new(AtomicBool::new(false));
        let probe = probe(Arc::clone(&submitted));
        state.send_modify(|state| state.checking = true);
        self.task.spawn(async move {
            match check_with_confirmation(probe, &submitted, confirm_online)
                .await
            {
                Ok(NetworkOutcome::AlreadyOnline) => {
                    let message = "当前在线";
                    if trigger != TIMER_TRIGGER {
                        info!("{message}", details: format_args!("{trigger}"));
                    }
                    Ok(message)
                }
                Ok(NetworkOutcome::Online(message)) => {
                    info!("{message}", details: format_args!("{trigger}"));
                    Ok(message)
                }
                Ok(NetworkOutcome::Offline) => {
                    let message = "似乎不在校园网范围内";
                    error!("{message}", details: format_args!("{trigger}"));
                    Err(anyhow!(message))
                }
                Err(error) => {
                    error!(
                        "{error}",
                        details: format_args!("{error:#?}\n{trigger}"),
                    );
                    Err(error)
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
        let result = outcome.unwrap_or_else(|error| Err(error.into()));
        let status = match &result {
            Ok(_) => ConnectionStatus::Online,
            Err(error) if error.is::<AuthenticationUnconfirmed>() => {
                ConnectionStatus::Unknown
            }
            Err(_) => ConnectionStatus::Offline,
        };
        state.send_replace(ConnectionState {
            checking: false,
            status,
        });
        let result = result.map_err(|error| format!("{error:#}"));
        for reply in self.replies.drain(..) {
            let _ = reply.send(result.clone());
        }
    }

    pub(super) async fn cancel(&mut self) {
        self.task.shutdown().await;
    }
}

async fn check_with_confirmation(
    probe: impl Future<Output = Result<NetworkOutcome>>,
    submitted: &AtomicBool,
    confirm_online: impl Future<Output = bool>,
) -> Result<NetworkOutcome> {
    let outcome = timeout(CHECK_TIMEOUT, probe).await;
    let submitted = submitted.load(Ordering::Relaxed);
    let uncertainty = match outcome {
        Ok(Err(error)) if submitted && lost_login_response(&error) => error,
        Err(error) if submitted => Error::new(error).context("网络检查超时"),
        Ok(result) => return result,
        Err(_) => return Err(anyhow!("网络检查超时")),
    };

    if timeout(CONFIRMATION_TIMEOUT, confirm_online)
        .await
        .unwrap_or(false)
    {
        Ok(NetworkOutcome::Online("复查确认当前在线"))
    } else {
        Err(uncertainty.context(AuthenticationUnconfirmed))
    }
}

fn lost_login_response(error: &Error) -> bool {
    error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
        !error.is_connect()
            && (error.is_timeout()
                || error.is_request()
                || error.is_body()
                || error.is_decode())
    })
}
