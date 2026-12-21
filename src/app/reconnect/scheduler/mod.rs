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
pub(super) use self::checks::EXECUTE_TIMEOUT;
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
    Settings,
    Resume,
    Timer,
}

impl Trigger {
    fn label(self) -> &'static str {
        match self {
            Self::Startup => "Startup check",
            Self::Manual => "Manually triggered",
            Self::Network => "Triggered by Network events",
            Self::Settings => "Authentication settings changed",
            Self::Resume => "Triggered by Power events",
            Self::Timer => "Triggered by Timer",
        }
    }
}

struct Schedule {
    config: Configuration,
    automatic: bool,
    startup_pending: bool,
    resume_pending: bool,
    deadline: Option<Instant>,
}

impl Schedule {
    fn new(config: Configuration, automatic: bool) -> Self {
        Self {
            startup_pending: automatic
                && matches!(config, Configuration::Ready(_)),
            resume_pending: false,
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

    /// Return whether an active check used different authentication settings.
    fn update(&mut self, config: Configuration) -> bool {
        let auth_changed = matches!(
            (&self.config, &config),
            (Configuration::Ready(old), Configuration::Ready(new))
                if old.drcom != new.drcom
        );
        let previous = self.settings();
        self.config = config;
        let current = self.settings();
        if !current.is_some_and(|s| s.power_events) {
            self.resume_pending = false;
        }
        self.startup_pending =
            current.is_some() && (previous.is_none() || self.startup_pending);
        if previous.map(|s| s.interval) != current.map(|s| s.interval) {
            self.rearm();
        }
        auth_changed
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

    fn network_trigger(&self, manual: bool) -> Option<Trigger> {
        if self.settings().is_some_and(|s| s.network_events) {
            Some(Trigger::Network)
        } else if manual {
            Some(Trigger::Manual)
        } else if self.resume_pending {
            Some(Trigger::Resume)
        } else {
            None
        }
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
        self.resume_pending = false;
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
        let mut wait_for_login = false;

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
                    let next = configurations.borrow_and_update().clone();
                    let auth_changed = schedule.update(next);
                    if idle || !auth_changed { continue; }
                    // A pending path change will already cancel this check.
                    if *self.network_changed.borrow() != network_generation {
                        continue;
                    }
                    // A submitted login may already have taken effect. Let it
                    // finish, but don't give its result to new manual callers.
                    if check.submitted() {
                        wait_for_login = true;
                        continue;
                    }
                    check.cancel().await;
                    Trigger::Settings
                }
                Ok(()) = self.network_changed.changed() => {
                    let generation = *self.network_changed.borrow_and_update();
                    let switched = generation != network_generation;
                    network_generation = generation;
                    if !idle {
                        if !switched { continue; }
                        check.cancel().await;
                        wait_for_login = false;
                    }
                    let Some(trigger) = schedule.network_trigger(check.has_manual()) else {
                        if !idle {
                            self.state.send_replace(ConnectionState {
                                checking: false,
                                status: ConnectionStatus::Unknown,
                            });
                            schedule.rearm();
                        }
                        continue;
                    };
                    if switched {
                        self.state.send_replace(ConnectionState {
                            checking: true,
                            status: ConnectionStatus::Connecting,
                        });
                    }
                    trigger
                }
                Some(()) = self.resumed.recv() => {
                    if !settings.is_some_and(|s| s.power_events) { continue; }
                    if !idle {
                        schedule.resume_pending = true;
                        continue;
                    }
                    Trigger::Resume
                }
                status = check.complete(&self.state), if !idle => {
                    wait_for_login = false;
                    let resume = std::mem::take(&mut schedule.resume_pending);
                    if !resume || status == ConnectionStatus::Online {
                        schedule.rearm();
                        continue;
                    }
                    Trigger::Resume
                }
                request = self.manual.recv(), if !wait_for_login => {
                    let Some(request) = request else { break };
                    if request.reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
                        continue;
                    }
                    check.add_manual(request.reply);
                    Trigger::Manual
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
