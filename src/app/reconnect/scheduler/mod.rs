mod checks;

use std::{
    future::{Future, pending},
    sync::{Arc, atomic::AtomicBool},
};

use tokio::{
    runtime::Runtime,
    sync::{oneshot, watch},
    time::{Instant, sleep_until},
};

use self::checks::ActiveCheck;
use super::{
    ConnectionState, ConnectionStatus, ManualReply, NetworkPath, ReconnectTask,
    Scheduler,
    connection::{self, NetworkOutcome},
};
use crate::{
    app::storage::Configuration, networking::probe,
    preferences::config::ReconnectConfig,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Startup,
    Manual,
    Network,
    Resume,
    Timer,
}

impl Trigger {
    fn label(self) -> &'static str {
        match self {
            Self::Startup => "Startup check",
            Self::Manual => "Manually triggered",
            Self::Network => "Triggered by Network events",
            Self::Resume => "Triggered by Power events",
            Self::Timer => "Triggered by Timer",
        }
    }
}

struct Schedule {
    config: Configuration,
    automatic: bool,
    startup_pending: bool,
    deadline: Option<Instant>,
}

impl Schedule {
    fn new(config: Configuration, automatic: bool) -> Self {
        Self {
            startup_pending: automatic
                && matches!(config, Configuration::Ready(_)),
            config,
            automatic,
            deadline: None,
        }
    }

    fn settings(&self) -> Option<ReconnectConfig> {
        match self.config {
            Configuration::Ready(config) if self.automatic => {
                Some(config.reconnect)
            }
            _ => None,
        }
    }

    fn update(&mut self, config: Configuration) {
        let previous = self.settings();
        self.config = config;
        let current = self.settings();
        self.startup_pending =
            current.is_some() && (previous.is_none() || self.startup_pending);
        if previous.map(|s| s.interval) != current.map(|s| s.interval) {
            self.rearm();
        }
    }

    fn set_automatic(&mut self, enabled: bool) {
        if self.automatic != enabled {
            // A promoted execute request already serves as the startup check.
            self.automatic = enabled;
            self.rearm();
        }
    }

    fn rearm(&mut self) {
        self.deadline = self
            .settings()
            .and_then(|s| s.interval.duration())
            .map(|interval| Instant::now() + interval);
    }

    async fn next_trigger(&self) -> Trigger {
        if self.startup_pending {
            return Trigger::Startup;
        }
        match self.deadline {
            Some(deadline) => {
                sleep_until(deadline).await;
                Trigger::Timer
            }
            None => pending().await,
        }
    }

    fn begin_check(&mut self) -> Configuration {
        self.startup_pending = false;
        self.deadline = None;
        self.config.clone()
    }
}

impl Scheduler {
    pub(in crate::app) fn start(
        self,
        runtime: &Runtime,
        config: watch::Receiver<Configuration>,
        automatic: bool,
    ) -> ReconnectTask {
        let (automatic, mode) = watch::channel(automatic);
        let task = runtime.spawn(self.run(
            config,
            mode,
            connection::check,
            probe::confirm_online,
        ));
        ReconnectTask { task, automatic }
    }

    async fn run<F, V>(
        mut self,
        mut configurations: watch::Receiver<Configuration>,
        mut automatic_mode: watch::Receiver<bool>,
        probe: impl Fn(
            Configuration,
            watch::Sender<ConnectionState>,
            Arc<AtomicBool>,
            NetworkPath,
        ) -> F,
        confirm_online: impl Fn() -> V,
    ) where
        F: Future<Output = anyhow::Result<NetworkOutcome>> + Send + 'static,
        V: Future<Output = bool> + Send + 'static,
    {
        let mut schedule = Schedule::new(
            configurations.borrow_and_update().clone(),
            *automatic_mode.borrow_and_update(),
        );
        let mut check = ActiveCheck::default();
        let mut network_generation = 0;

        loop {
            let settings = schedule.settings();
            let idle = check.is_idle();
            let trigger = tokio::select! {
                biased;
                change = automatic_mode.changed() => {
                    if change.is_err() { break; }
                    schedule.set_automatic(*automatic_mode.borrow_and_update());
                    continue;
                }
                change = configurations.changed() => {
                    if change.is_err() { break; }
                    schedule.update(configurations.borrow_and_update().clone());
                    continue;
                }
                Ok(()) = self.network_changed.changed() => {
                    let generation = *self.network_changed.borrow_and_update();
                    let switched = generation != network_generation;
                    network_generation = generation;
                    let enabled = settings.is_some_and(|s| s.network_events);
                    let follow_active = switched && !idle;
                    if !enabled && !follow_active {
                        continue;
                    }
                    if switched {
                        // Manual requests follow a new path even in execute mode.
                        check.cancel().await;
                        self.state.send_replace(ConnectionState {
                            checking: true,
                            status: ConnectionStatus::Connecting,
                        });
                    }
                    Trigger::Network
                }
                _ = check.complete(&self.state), if !idle => {
                    schedule.rearm();
                    continue;
                }
                request = self.manual.recv() => {
                    let Some(request) = request else { break };
                    if request.reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
                        continue;
                    }
                    check.add_manual(request.reply);
                    Trigger::Manual
                }
                Some(()) = self.resumed.recv() => {
                    if !settings.is_some_and(|s| s.power_events) { continue; }
                    Trigger::Resume
                }
                trigger = schedule.next_trigger(), if idle => trigger,
            };

            if !check.is_idle() {
                continue;
            }
            let config = schedule.begin_check();
            let network = NetworkPath {
                changes: self.network_changed.clone(),
                generation: network_generation,
            };
            let login_network = network.clone();
            let confirmation = confirm_online();
            check.start(
                trigger,
                |submitted| {
                    probe(config, self.state.clone(), submitted, login_network)
                },
                async move { network.is_current() && confirmation.await },
                &self.state,
            );
        }
        check.cancel().await;
    }
}

#[cfg(test)]
mod tests;
