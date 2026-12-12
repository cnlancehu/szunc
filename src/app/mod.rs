//! Slint runs on the calling thread, Tokio handles network and IPC, and
//! separate threads handle native settings and log writes.

mod launch;
mod reconnect;
mod storage;
pub(crate) mod updates;

use std::sync::Arc;

use anyhow::{Context, Result};
pub(crate) use launch::WindowIntent;
pub(crate) use reconnect::{ConnectionStatus, Reconnect};
pub(crate) use storage::{SaveReport, SetupInfo, Storage};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, watch},
    task::JoinHandle,
};

use self::{
    launch::Instance,
    reconnect::ReconnectTask,
    storage::{Configuration, StorageThread},
};
use crate::{
    ExitReason,
    cli::LaunchMode,
    ipc::PrimaryInstance,
    logging::{LogUpdate, error},
    preferences::{Config, config},
    ui,
    update::PreparedUpdate,
};

pub(crate) enum Startup {
    Setup(SetupInfo),
    Ready { config: Config, hidden: bool },
    ConfigError(Arc<config::LoadError>),
}

pub(crate) fn run(mode: LaunchMode) -> Result<ExitReason> {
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
        Instance::Forwarded(reason) => return Ok(reason),
    };

    let (storage, log_updates) = StorageThread::start()?;
    let reconnect = scheduler.start(
        &runtime,
        storage.handle.subscribe_config(),
        mode != LaunchMode::Execute,
    );
    let app = App {
        runtime,
        primary,
        storage,
        reconnect,
        network,
    };

    let (open_window, command) = if mode == LaunchMode::Execute {
        let client = app.network.clone();
        let (open, task) =
            app.runtime.block_on(launch::execute_until_activation(
                async move { launch::print_execute(client.execute().await) },
                &window,
                &mut activations,
            ));
        (open, Some(task))
    } else {
        (true, None)
    };

    // Always drain the workers, including when creating the window fails.
    let update = if open_window {
        app.run_window(mode == LaunchMode::Hidden, activations, log_updates)
    } else {
        Ok(None)
    };
    let (reason, _primary) = app.shutdown(command)?;
    let Some(update) = update? else {
        return Ok(reason);
    };

    let path = update.install()?;
    // On Windows a second instance must wait for launch or rollback.
    #[cfg(not(windows))]
    drop(_primary);
    crate::update::restart(&path)?;
    Ok(ExitReason::Quit)
}

struct App {
    runtime: Runtime,
    primary: PrimaryInstance,
    storage: StorageThread,
    reconnect: ReconnectTask,
    network: Reconnect,
}

impl App {
    fn run_window(
        &self,
        hidden: bool,
        activations: watch::Receiver<WindowIntent>,
        log_updates: mpsc::UnboundedReceiver<LogUpdate>,
    ) -> Result<Option<PreparedUpdate>> {
        self.reconnect.enable_automatic();
        let storage = &self.storage.handle;
        let startup = match storage.snapshot() {
            Configuration::Ready(config) => Startup::Ready { config, hidden },
            Configuration::Missing => Startup::Setup(
                self.runtime
                    .block_on(storage.inspect_setup())
                    .map_err(anyhow::Error::msg)?,
            ),
            Configuration::Failed(error) => {
                error!("无法读取配置文件", details: error);
                Startup::ConfigError(error)
            }
        };
        ui::run(
            startup,
            activations,
            storage,
            &self.network,
            log_updates,
            &self.runtime,
        )
    }

    fn shutdown(
        self,
        command: Option<JoinHandle<ExitReason>>,
    ) -> Result<(ExitReason, PrimaryInstance)> {
        let Self {
            runtime,
            mut primary,
            storage,
            reconnect,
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
