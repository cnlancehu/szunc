//! Slint runs on the calling thread, Tokio handles network and IPC, and
//! separate threads handle native settings and log writes.

mod connection;
mod launch;
mod reconnect;
mod settings;
mod setup;
mod storage;

use anyhow::{Context, Result};
pub(crate) use launch::WindowIntent;
pub(crate) use reconnect::{ConnectionStatus, Reconnect};
pub(crate) use settings::{AutoStartState, SaveReport, SystemPreferences};
pub(crate) use setup::{SetupInfo, SetupMode};
pub(crate) use storage::Storage;
use tokio::{
    runtime::{Builder, Runtime},
    sync::watch,
};

use crate::{
    ExitReason,
    cli::LaunchMode,
    config::{self, Config},
    logging::{LogState, error},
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
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("szunc-network")
        .enable_all()
        .build()?;
    let (network, scheduler) = Reconnect::channel();
    let (window, mut activations) = watch::channel(WindowIntent::Waiting);
    let mut primary = match runtime
        .block_on(launch::listen_or_forward(mode, &network, &window))?
    {
        launch::Instance::Primary(primary) => primary,
        launch::Instance::Forwarded(reason) => return Ok(reason),
    };

    let config = config::load();
    let (logs, log_updates) = LogState::new();
    let current = config
        .as_ref()
        .cloned()
        .map_err(|error| format!("无法打开 config.bin：{error}"));
    let storage = storage::StorageThread::start(current, logs)?;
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
    let update = if open_window {
        automatic.send_replace(true);
        Startup::for_window(
            &runtime,
            &storage.handle,
            config,
            mode == LaunchMode::Hidden,
        )
        .and_then(|startup| {
            ui::run(
                startup,
                activations,
                &storage.handle,
                &network,
                log_updates,
                &runtime,
            )
        })
    } else {
        Ok(None)
    };

    // Hold the instance lock through the last write, including on UI startup
    // errors.
    runtime.block_on(primary.finish_requests());
    let network_result = runtime.block_on(reconnect.finish());
    let exit_reason = match command {
        Some(command) => {
            runtime.block_on(command).unwrap_or(ExitReason::Failure)
        }
        None => ExitReason::Quit,
    };
    let storage_result = storage.finish(primary);
    // A native credential prompt can outlive an aborted network task.
    runtime.shutdown_background();
    network_result.context("network scheduler stopped unexpectedly")?;
    let _primary =
        storage_result.context("could not finish storage operations")?;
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
