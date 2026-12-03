mod checks;

use std::{
    future::{Future, pending, ready},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};

use self::checks::ActiveCheck;
use super::{
    ConnectionState, ConnectionStatus, ManualReply, ReconnectTask, Scheduler,
};
use crate::{
    app::{
        connection::{self, NetworkOutcome},
        storage::Configuration,
    },
    config::Config,
    networking::probe,
};

const TIMER_TRIGGER: &str = "Triggered by Timer";

impl Scheduler {
    pub(in crate::app) fn start(
        self,
        runtime: &Runtime,
        config: watch::Receiver<Configuration>,
        automatic: watch::Receiver<bool>,
    ) -> ReconnectTask {
        let (stop, stopping) = oneshot::channel();
        let task = runtime.spawn(self.run(
            config,
            automatic,
            stopping,
            check,
            probe::confirm_online,
        ));
        ReconnectTask { stop, task }
    }

    async fn run<F, V>(
        mut self,
        mut configurations: watch::Receiver<Configuration>,
        mut automatic_mode: watch::Receiver<bool>,
        mut stopping: oneshot::Receiver<()>,
        probe: impl Fn(
            Configuration,
            watch::Sender<ConnectionState>,
            Arc<AtomicBool>,
        ) -> F,
        confirm_online: impl Fn() -> V,
    ) where
        F: Future<Output = anyhow::Result<NetworkOutcome>> + Send + 'static,
        V: Future<Output = bool> + Send + 'static,
    {
        let mut automatic = *automatic_mode.borrow_and_update();
        let mut config = configurations.borrow_and_update().clone();
        let mut interval = reconnect_interval(&config, automatic);
        let mut startup_pending = automatic && configured(&config).is_some();
        let mut deadline = None;
        let mut check = ActiveCheck::default();
        let mut network_generation = 0;

        loop {
            let saved = configured(&config).filter(|_| automatic);
            let watch_network =
                saved.is_some_and(|config| config.trigger_network_events);
            let watch_power =
                saved.is_some_and(|config| config.trigger_power_events);
            let trigger = tokio::select! {
                biased;
                _ = &mut stopping => break,
                enabled = automatic_mode.changed(), if !automatic => {
                    if enabled.is_err() { break; }
                    automatic = *automatic_mode.borrow_and_update();
                    if !automatic { continue; }
                    interval = reconnect_interval(&config, true);
                    if check.is_idle() { deadline = next_deadline(interval); }
                    continue;
                }
                change = configurations.changed() => {
                    if change.is_err() { break; }
                    let next = configurations.borrow_and_update().clone();
                    startup_pending |= automatic && configured(&config).is_none() && configured(&next).is_some();
                    let next_interval = reconnect_interval(&next, automatic);
                    if next_interval != interval && check.is_idle() {
                        deadline = next_deadline(next_interval);
                    }
                    interval = next_interval;
                    config = next;
                    continue;
                }
                generation = next_network_event(&mut self.network_changed) => {
                    let switched = generation != network_generation;
                    network_generation = generation;
                    if !watch_network && (!switched || check.is_idle()) { continue; }
                    if switched {
                        // A manual request also follows the current path if automatic checks are disabled.
                        check.cancel().await;
                        self.state.send_replace(ConnectionState { checking: true, status: ConnectionStatus::Connecting });
                    }
                    "Triggered by Network events"
                }
                _ = check.complete(&self.state), if !check.is_idle() => {
                    deadline = next_deadline(interval);
                    continue;
                }
                request = self.manual.recv() => {
                    let Some(request) = request else { break; };
                    if request.reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
                        continue;
                    }
                    check.add_manual(request.reply);
                    "Manually triggered"
                }
                _ = ready(()), if startup_pending => "Startup check",
                _ = receive_event(&mut self.resumed) => {
                    if !watch_power { continue; }
                    "Triggered by Power events"
                }
                _ = wait_for_tick(deadline) => TIMER_TRIGGER,
            };

            startup_pending = false;
            deadline = None;
            if check.is_idle() {
                let network = self.network_changed.clone();
                let confirmation = confirm_online();
                check.start(
                    trigger,
                    |submitted| {
                        probe(config.clone(), self.state.clone(), submitted)
                    },
                    async move {
                        let same_network =
                            network.as_ref().is_none_or(|events| {
                                *events.borrow() == network_generation
                            });
                        same_network && confirmation.await
                    },
                    &self.state,
                );
            }
        }
        check.cancel().await;
    }
}

async fn next_network_event(events: &mut Option<watch::Receiver<u64>>) -> u64 {
    if let Some(events) = events
        && events.changed().await.is_ok()
    {
        return *events.borrow_and_update();
    }
    pending().await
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
    state: watch::Sender<ConnectionState>,
    submitted: Arc<AtomicBool>,
) -> anyhow::Result<NetworkOutcome> {
    match config {
        Ok(Some(config)) => {
            connection::check(
                config.drcom_seamless_auth,
                config.drcom_reported_device_type,
                config.drcom_enhanced_security,
                || {
                    state.send_if_modified(|state| {
                        if matches!(
                            state.status,
                            ConnectionStatus::Offline
                                | ConnectionStatus::Unknown
                        ) {
                            state.status = ConnectionStatus::Connecting;
                            true
                        } else {
                            false
                        }
                    });
                },
                || submitted.store(true, Ordering::Relaxed),
            )
            .await
        }
        Ok(None) => Err(anyhow::anyhow!("请先完成首次设置")),
        Err(error) => Err(anyhow::Error::msg(error)),
    }
}

#[cfg(test)]
mod tests;
