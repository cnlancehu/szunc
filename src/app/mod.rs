//! Slint runs on the calling thread, Tokio handles network and IPC, and
//! separate threads handle native settings and log writes.

mod connection;
mod launch;
mod reconnect;
mod setup;
mod storage;
pub(crate) mod updates;

use anyhow::{Context, Result};
pub(crate) use launch::WindowIntent;
pub(crate) use reconnect::{ConnectionStatus, Reconnect};
pub(crate) use setup::{SetupInfo, SetupMode};
pub(crate) use storage::{SaveReport, Storage};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, watch},
    task::JoinHandle,
};

use self::{
    launch::Instance, reconnect::ReconnectTask, storage::StorageThread,
};
use crate::{
    ExitReason,
    cli::LaunchMode,
    ipc::PrimaryInstance,
    logging::{LogState, LogUpdate, error},
    preferences::{Config, config},
    ui,
};

pub(crate) enum Startup {
    Setup(SetupInfo),
    Ready { config: Config, hidden: bool },
    ConfigError(config::LoadError),
}

impl Startup {
    fn for_window(
        runtime: &Runtime,
        storage: &Storage,
        config: Result<Option<Config>, config::LoadError>,
        hidden: bool,
    ) -> Result<Self> {
        Ok(match config {
            Ok(Some(config)) => Self::Ready { config, hidden },
            Ok(None) => Self::Setup(
                runtime
                    .block_on(storage.inspect_setup())
                    .map_err(anyhow::Error::msg)?,
            ),
            Err(error) => {
                error!("无法读取配置文件", details: error);
                Self::ConfigError(error)
            }
        })
    }
}

pub(crate) fn run(mode: LaunchMode) -> Result<ExitReason> {
    match App::start(mode)? {
        Instance::Primary(app) => app.wait(),
        Instance::Forwarded(reason) => Ok(reason),
    }
}

struct App {
    runtime: Runtime,
    primary: PrimaryInstance,
    storage: StorageThread,
    reconnect: ReconnectTask,
    network: Reconnect,
    automatic: watch::Sender<bool>,
    command: Option<JoinHandle<ExitReason>>,
    window: Option<WindowStartup>,
}

struct WindowStartup {
    config: Result<Option<Config>, config::LoadError>,
    log_updates: mpsc::UnboundedReceiver<LogUpdate>,
    activations: watch::Receiver<WindowIntent>,
    hidden: bool,
}

impl App {
    fn start(mode: LaunchMode) -> Result<Instance<Self>> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("szunc-network")
            .enable_all()
            .build()?;
        let (network, scheduler) = Reconnect::channel();
        let (window, mut activations) = watch::channel(WindowIntent::Waiting);
        let primary = match runtime
            .block_on(launch::listen_or_forward(mode, &network, &window))?
        {
            Instance::Primary(primary) => primary,
            Instance::Forwarded(reason) => {
                return Ok(Instance::Forwarded(reason));
            }
        };

        let config = config::load();
        let (logs, log_updates) = LogState::new();
        let current = config
            .as_ref()
            .cloned()
            .map_err(|error| format!("无法打开 config.bin：{error}"));
        let storage = StorageThread::start(current, logs)?;
        let (automatic, automatic_mode) =
            watch::channel(mode != LaunchMode::Execute);
        let reconnect = scheduler.start(
            &runtime,
            storage.handle.subscribe_config(),
            automatic_mode,
        );

        let (open_window, command) = if mode == LaunchMode::Execute {
            let client = network.clone();
            let (open, task) = runtime.block_on(launch::execute_until_activation(
                async move { launch::print_execute(client.execute().await) },
                &window,
                &mut activations,
            ));
            (open, Some(task))
        } else {
            (true, None)
        };

        Ok(Instance::Primary(Self {
            runtime,
            primary,
            storage,
            reconnect,
            network,
            automatic,
            command,
            window: open_window.then_some(WindowStartup {
                config,
                log_updates,
                activations,
                hidden: mode == LaunchMode::Hidden,
            }),
        }))
    }

    fn wait(mut self) -> Result<ExitReason> {
        let update = if let Some(window) = self.window.take() {
            self.automatic.send_replace(true);
            Startup::for_window(
                &self.runtime,
                &self.storage.handle,
                window.config,
                window.hidden,
            )
            .and_then(|startup| {
                let updates =
                    updates::Updates::new(self.runtime.handle().clone());
                let restart = ui::run(
                    startup,
                    window.activations,
                    &self.storage.handle,
                    &self.network,
                    window.log_updates,
                    &self.runtime,
                    &updates,
                )?;
                Ok(if restart {
                    updates.take_prepared()
                } else {
                    None
                })
            })
        } else {
            Ok(None)
        };

        let (exit_reason, _primary) = self.shutdown()?;
        match update? {
            Some(update) => {
                let path = update.install()?;
                // On Windows a second instance must wait for launch or rollback.
                #[cfg(not(windows))]
                drop(_primary);
                crate::update::restart(&path)?;
                Ok(ExitReason::Quit)
            }
            None => Ok(exit_reason),
        }
    }

    fn shutdown(self) -> Result<(ExitReason, PrimaryInstance)> {
        let Self {
            runtime,
            mut primary,
            storage,
            reconnect,
            command,
            ..
        } = self;
        runtime.block_on(primary.finish_requests());
        let network_result = runtime.block_on(reconnect.finish());
        let exit_reason = match command {
            Some(command) => {
                runtime.block_on(command).unwrap_or(ExitReason::Failure)
            }
            None => ExitReason::Quit,
        };
        // The storage thread holds the instance lock through the last write.
        let storage_result = storage.finish(primary);
        // A native credential prompt can outlive an aborted network task.
        runtime.shutdown_background();

        network_result.context("network scheduler stopped unexpectedly")?;
        let primary =
            storage_result.context("could not finish storage operations")?;
        Ok((exit_reason, primary))
    }
}
