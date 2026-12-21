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

use super::{
    super::{ManualReply, ManualRequest},
    ConnectionState, ConnectionStatus, NetworkOutcome, Trigger,
};
use crate::logging::{error, info};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(25);
pub(super) const CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(3);
// One original attempt and one replacement, including both confirmations.
pub(in crate::app::reconnect) const EXECUTE_TIMEOUT: Duration = CHECK_TIMEOUT
    .saturating_add(CONFIRMATION_TIMEOUT)
    .saturating_mul(2);

#[derive(Debug, thiserror::Error)]
#[error("无法确认认证结果")]
struct AuthenticationUnconfirmed;

/// At most one authentication may run. Manual callers share its result,
/// including when a path change requires replacing the in-flight probe.
#[derive(Default)]
pub(super) struct ActiveCheck {
    task: JoinSet<(Trigger, Result<NetworkOutcome>)>,
    submitted: Arc<AtomicBool>,
    superseded: bool,
    gui_requested: bool,
    replies: Vec<ManualReply>,
}

impl ActiveCheck {
    pub(super) fn is_idle(&self) -> bool {
        self.task.is_empty()
    }

    pub(super) fn accepts_manual(&self) -> bool {
        self.is_idle() || !self.superseded
    }

    pub(super) fn add_manual(
        &mut self,
        request: ManualRequest,
    ) -> Option<Trigger> {
        match request {
            ManualRequest::Gui => self.gui_requested = true,
            ManualRequest::Execute(reply) => {
                if reply.is_closed() {
                    return None;
                }
                self.replies.retain(|reply| !reply.is_closed());
                self.replies.push(reply);
            }
        }
        self.is_idle().then_some(Trigger::Manual)
    }

    pub(super) fn has_manual(&self) -> bool {
        self.gui_requested || self.replies.iter().any(|r| !r.is_closed())
    }

    pub(super) async fn on_auth_change(&mut self) -> Option<Trigger> {
        if self.is_idle() {
            return None;
        }
        // A submitted login may already have taken effect. Finish it for
        // existing callers, leaving new requests queued for the new settings.
        if self.submitted.load(Ordering::Relaxed) {
            self.superseded = true;
            return None;
        }
        self.cancel().await;
        Some(Trigger::Settings)
    }

    pub(super) fn start<F>(
        &mut self,
        trigger: Trigger,
        probe: impl FnOnce(Arc<AtomicBool>) -> F,
        confirm_online: impl Future<Output = bool> + Send + 'static,
        state: &watch::Sender<ConnectionState>,
    ) where
        F: Future<Output = Result<NetworkOutcome>> + Send + 'static,
    {
        self.superseded = false;
        self.submitted = Arc::default();
        let submitted = Arc::clone(&self.submitted);
        let probe = probe(Arc::clone(&submitted));
        if !state.borrow().checking {
            state.send_modify(|state| state.checking = true);
        }
        self.task.spawn(async move {
            let outcome =
                check_with_confirmation(probe, &submitted, confirm_online)
                    .await;
            (trigger, outcome)
        });
    }

    pub(super) async fn complete(
        &mut self,
        state: &watch::Sender<ConnectionState>,
    ) -> Option<ConnectionStatus> {
        let outcome = self.task.join_next().await?;
        // Only publish results accepted by the scheduler. A path change can
        // discard a finished probe before this branch runs.
        let result = match outcome {
            Ok((trigger, outcome)) => report(trigger, outcome),
            Err(error) => Err(error.into()),
        };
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
        self.gui_requested = false;
        for reply in self.replies.drain(..) {
            let _ = reply.send(result.clone());
        }
        Some(status)
    }

    pub(super) async fn cancel(&mut self) {
        self.task.shutdown().await;
    }
}

fn report(
    trigger: Trigger,
    outcome: Result<NetworkOutcome>,
) -> Result<&'static str> {
    let reason = trigger.label();
    let message = match outcome {
        Ok(NetworkOutcome::AlreadyOnline) if trigger == Trigger::Timer => {
            return Ok("当前在线");
        }
        Ok(NetworkOutcome::AlreadyOnline) => "当前在线",
        Ok(NetworkOutcome::Online(message)) => message,
        Ok(NetworkOutcome::Offline) => {
            let message = "似乎不在校园网范围内";
            error!("{message}", details: format_args!("{reason}"));
            return Err(anyhow!(message));
        }
        Err(error) => {
            error!("{error}", details: format_args!("{error:#?}\n{reason}"));
            return Err(error);
        }
    };
    info!("{message}", details: format_args!("{reason}"));
    Ok(message)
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
