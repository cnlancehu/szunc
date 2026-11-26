//! Slint runs on the calling thread, Tokio handles network and IPC, and a
//! dedicated thread serializes storage operations.

mod connection;
mod reconnect;
mod settings;
mod setup;
mod storage;

use std::{future::ready, io};

use anyhow::{Context, Result};
pub(crate) use reconnect::{ConnectionStatus, Reconnect};
pub(crate) use settings::{AutoStartState, SystemPreferences};
pub(crate) use setup::SetupInfo;
pub(crate) use storage::{Storage, record_log};
use tokio::{
    runtime::{Builder, Runtime},
    sync::watch,
};

use crate::{
    ExitReason,
    cli::LaunchMode,
    config::{self, Config},
    ipc::{self, ACTIVATE, Reply},
    logging::{LogState, error},
    ui,
};

const EXECUTE: &str = "execute";

pub(crate) enum Startup {
    Setup(SetupInfo),
    Ready { config: Config, hidden: bool },
    ConfigError(String),
}

impl Startup {
    fn for_window(
        runtime: &Runtime,
        storage: &Storage,
        config: io::Result<Option<Config>>,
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
                error!("Configuration", "无法读取配置文件：{error}");
                Self::ConfigError(format!(
                    "{}\n{error}",
                    config::path().display()
                ))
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
    let ipc_network = network.clone();
    let (activate, activations) = watch::channel(());
    let server = ipc::Server::new()
        .route(EXECUTE, move |payload| {
            execute(ipc_network.clone(), payload)
        })
        .route(ACTIVATE, move |payload| {
            ready(if payload.is_empty() {
                activate.send_replace(());
                Ok(Vec::new())
            } else {
                Err("activate 不接受参数".into())
            })
        });
    let Some(mut primary) = runtime.block_on(server.listen())? else {
        return runtime.block_on(forward_launch(mode));
    };

    let config = config::load();
    let (logs, log_updates) = LogState::new();
    let current = config
        .as_ref()
        .cloned()
        .map_err(|error| format!("无法打开 config.bin：{error}"));
    let storage = storage::StorageThread::start(current, logs)?;
    let reconnect = scheduler.start(
        &runtime,
        storage.config.clone(),
        mode != LaunchMode::Execute,
    );

    let (update, exit_reason) = match mode {
        LaunchMode::Execute => {
            (Ok(None), print_execute(runtime.block_on(network.execute())))
        }
        _ => (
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
            }),
            ExitReason::Quit,
        ),
    };

    // Hold the instance lock through the last write, including on UI startup
    // errors.
    runtime.block_on(primary.finish_requests());
    let network_result = runtime.block_on(reconnect.finish());
    let storage_result = storage.finish(primary);
    // A native credential prompt can outlive an aborted network task.
    runtime.shutdown_background();
    network_result.context("network scheduler stopped unexpectedly")?;
    let _primary =
        storage_result.context("could not finish storage operations")?;
    match update? {
        Some(update) => Ok(ExitReason::Update(update.install()?)),
        None => Ok(exit_reason),
    }
}

async fn forward_launch(mode: LaunchMode) -> Result<ExitReason> {
    match mode {
        LaunchMode::Execute => {
            let reply = ipc::request(EXECUTE, []).await?;
            Ok(print_execute(reply.and_then(|bytes| {
                String::from_utf8(bytes).map_err(|error| error.to_string())
            })))
        }
        LaunchMode::Hidden => {
            crate::lprintln!("Another SZUNC instance is already running.");
            Ok(ExitReason::Quit)
        }
        LaunchMode::Window => {
            ipc::request(ACTIVATE, [])
                .await?
                .map_err(io::Error::other)?;
            Ok(ExitReason::Quit)
        }
    }
}

async fn execute(network: Reconnect, payload: Vec<u8>) -> Reply {
    if !payload.is_empty() {
        return Err("execute 不接受参数".into());
    }
    network.execute().await.map(String::into_bytes)
}

fn print_execute(result: Result<String, String>) -> ExitReason {
    let code = if result.is_ok() {
        ExitReason::Quit
    } else {
        ExitReason::Failure
    };
    crate::lprintln!("{}", result.unwrap_or_else(|message| message));
    code
}
