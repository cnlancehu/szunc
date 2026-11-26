mod checks;

use std::{
    future::{Future, pending, ready},
    time::Duration,
};

use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};

use self::checks::ActiveChecks;
use super::{
    CheckResult, ConnectionState, ConnectionStatus, MANUAL_QUEUE_CAPACITY,
    ManualReply, ManualRequest, ReconnectTask, Scheduler,
};
use crate::{
    app::{
        connection::{self, NetworkCheck},
        storage::Configuration,
    },
    config::Config,
    logging::error,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Startup,
    Periodic,
    NetworkChange,
    Resume,
    Manual,
}

struct CheckRequest {
    trigger: Trigger,
    replies: Vec<ManualReply>,
}

impl From<Trigger> for CheckRequest {
    fn from(trigger: Trigger) -> Self {
        Self {
            trigger,
            replies: Vec::new(),
        }
    }
}

impl Scheduler {
    pub(in crate::app) fn start(
        self,
        runtime: &Runtime,
        config: watch::Receiver<Configuration>,
        automatic: bool,
    ) -> ReconnectTask {
        let (stop, stopping) = oneshot::channel();
        let task = runtime.spawn(self.run(config, automatic, stopping, check));
        ReconnectTask { stop, task }
    }

    async fn run<F>(
        mut self,
        mut configurations: watch::Receiver<Configuration>,
        automatic: bool,
        mut stopping: oneshot::Receiver<()>,
        probe: impl Fn(
            Configuration,
            NetworkCheck,
            watch::Sender<ConnectionState>,
        ) -> F,
    ) where
        F: Future<Output = CheckResult> + Send + 'static,
    {
        let mut config = configurations.borrow_and_update().clone();
        let mut interval = reconnect_interval(&config, automatic);
        let mut startup_pending = automatic && configured(&config).is_some();
        let mut deadline = None;
        let mut checks = ActiveChecks::default();

        loop {
            let saved = configured(&config).filter(|_| automatic);
            let watch_network =
                saved.is_some_and(|config| config.trigger_network_events);
            let watch_power =
                saved.is_some_and(|config| config.trigger_power_events);
            let request = tokio::select! {
                biased;
                _ = &mut stopping => break,
                change = configurations.changed() => {
                    if change.is_err() { break; }
                    let next = configurations.borrow_and_update().clone();
                    startup_pending |= automatic && configured(&config).is_none() && configured(&next).is_some();
                    let next_interval = reconnect_interval(&next, automatic);
                    if next_interval != interval && checks.is_idle() {
                        deadline = next_deadline(next_interval);
                    }
                    interval = next_interval;
                    config = next;
                    continue;
                }
                _ = checks.complete(&self.state), if !checks.is_idle() => {
                    if checks.is_idle() {
                        deadline = next_deadline(interval);
                    }
                    continue;
                }
                request = self.manual.recv(), if checks.can_start(Trigger::Manual) => {
                    let Some(first) = request else { break; };
                    let Some(request) = self.batch_manual_requests(first) else { continue; };
                    request
                }
                _ = ready(()), if startup_pending && checks.is_idle() => {
                    Trigger::Startup.into()
                }
                _ = receive_event(&mut self.network_changed), if !watch_network || checks.can_start(Trigger::NetworkChange) => {
                    if !watch_network {
                        continue;
                    }
                    Trigger::NetworkChange.into()
                }
                _ = receive_event(&mut self.resumed), if !watch_power || checks.can_start(Trigger::Resume) => {
                    if !watch_power {
                        continue;
                    }
                    Trigger::Resume.into()
                }
                _ = wait_for_tick(deadline) => Trigger::Periodic.into(),
            };

            startup_pending = false;
            deadline = None;
            let reason = match request.trigger {
                Trigger::Manual => NetworkCheck::Manual,
                _ => NetworkCheck::Automatic,
            };
            checks.start(
                request,
                probe(config.clone(), reason, self.state.clone()),
                &self.state,
            );
        }
        checks.shutdown().await;
    }

    fn batch_manual_requests(
        &mut self,
        first: ManualRequest,
    ) -> Option<CheckRequest> {
        let queued = std::iter::once(first).chain(
            (0..MANUAL_QUEUE_CAPACITY)
                .map_while(|_| self.manual.try_recv().ok()),
        );
        let mut request = CheckRequest::from(Trigger::Manual);
        let mut requested = false;
        for ManualRequest { reply } in queued {
            match reply {
                Some(reply) if reply.is_closed() => continue,
                Some(reply) => request.replies.push(reply),
                None => {}
            }
            requested = true;
        }
        requested.then_some(request)
    }
}

async fn receive_event(events: &mut Option<mpsc::Receiver<()>>) {
    if let Some(events) = events
        && events.recv().await.is_some()
    {
        return;
    }
    pending().await
}

fn configured(config: &Configuration) -> Option<&Config> {
    config.as_ref().ok().and_then(Option::as_ref)
}

fn reconnect_interval(
    config: &Configuration,
    automatic: bool,
) -> Option<Duration> {
    let seconds = configured(config)?.reconnect_interval_seconds;
    (automatic && seconds > 0).then(|| Duration::from_secs(seconds as u64))
}

fn next_deadline(interval: Option<Duration>) -> Option<Instant> {
    interval.map(|interval| Instant::now() + interval)
}

async fn wait_for_tick(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

async fn check(
    config: Configuration,
    reason: NetworkCheck,
    state: watch::Sender<ConnectionState>,
) -> CheckResult {
    let result = match config {
        Ok(Some(config)) => {
            connection::check(config.drcom_enhanced_security, reason, || {
                state.send_if_modified(|state| {
                    if state.status == ConnectionStatus::Offline {
                        state.status = ConnectionStatus::Connecting;
                        true
                    } else {
                        false
                    }
                });
            })
            .await
            .map_err(|error| format!("{error:#}"))
        }
        Ok(None) => Err("请先完成首次设置".into()),
        Err(error) => Err(error),
    };
    if let Err(message) = &result {
        error!("Reconnect", "{message}");
    }
    result
}

#[cfg(test)]
mod tests;
