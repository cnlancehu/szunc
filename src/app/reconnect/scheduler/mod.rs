mod checks;

use std::{
    future::{Future, pending},
    sync::{Arc, atomic::AtomicBool},
};

use tokio::{
    runtime::Runtime,
    sync::watch,
    time::{Instant, sleep_until},
};

use self::checks::ActiveCheck;
pub(super) use self::checks::EXECUTE_TIMEOUT;
use super::{
    ConnectionState, ConnectionStatus, NetworkPath, ReconnectTask, Scheduler,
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
        self.resume_pending &= current.is_some_and(|s| s.power_events);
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

    async fn on_network_change(
        &mut self,
        switched: bool,
        check: &mut ActiveCheck,
        state: &watch::Sender<ConnectionState>,
    ) -> Option<Trigger> {
        let enabled = self.settings().is_some_and(|s| s.network_events);
        if !switched {
            return (enabled && check.is_idle()).then_some(Trigger::Network);
        }

        // A path switch invalidates the old probe even with events disabled.
        if !check.is_idle() {
            check.cancel().await;
        } else if !enabled {
            return None;
        }
        let trigger = if enabled {
            Trigger::Network
        } else if check.has_manual() {
            Trigger::Manual
        } else if self.resume_pending {
            Trigger::Resume
        } else {
            state.send_replace(ConnectionState {
                checking: false,
                status: ConnectionStatus::Unknown,
            });
            self.rearm();
            return None;
        };
        state.send_replace(ConnectionState {
            checking: true,
            status: ConnectionStatus::Connecting,
        });
        Some(trigger)
    }

    fn after_check(&mut self, status: ConnectionStatus) -> Option<Trigger> {
        let resume = std::mem::take(&mut self.resume_pending);
        if resume && status != ConnectionStatus::Online {
            return Some(Trigger::Resume);
        }
        self.rearm();
        None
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
                    let config = configurations.borrow_and_update().clone();
                    let auth_changed = schedule.update(config);
                    // A pending path switch already replaces the check.
                    if !auth_changed || !self.network.is_current() { continue; }
                    check.on_auth_change().await
                }
                Ok(switched) = self.network.changed() => {
                    schedule.on_network_change(switched, &mut check, &self.state)
                        .await
                }
                Some(()) = self.resumed.recv() => {
                    if !settings.is_some_and(|s| s.power_events) { continue; }
                    schedule.resume_pending = !idle;
                    idle.then_some(Trigger::Resume)
                }
                Some(status) = check.complete(&self.state), if !idle => {
                    schedule.after_check(status)
                }
                request = self.manual.recv(), if check.accepts_manual() => {
                    let Some(request) = request else { break };
                    check.add_manual(request)
                }
                trigger = schedule.next_trigger(), if idle => Some(trigger),
            };

            let Some(trigger) = trigger else { continue };
            let config = schedule.begin_check();
            let login_network = self.network.clone();
            let network = self.network.clone();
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
