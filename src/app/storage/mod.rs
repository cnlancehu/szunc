mod settings;
mod setup;
mod worker;

use std::sync::Arc;

pub(crate) use settings::SaveReport;
pub(crate) use setup::SetupInfo;
use tokio::sync::{mpsc, oneshot, watch};
pub(super) use worker::StorageThread;

use crate::{
    ipc::PrimaryInstance,
    preferences::{Config, SystemPreferences, config, system::SystemChanges},
    secret::Credentials,
};

/// The last committed configuration, shared by startup, the UI and reconnect.
#[derive(Clone)]
pub(super) enum Configuration {
    Missing,
    Ready(Config),
    Failed(Arc<config::LoadError>),
}

impl Configuration {
    fn load() -> Self {
        match config::load() {
            Ok(Some(config)) => Self::Ready(config),
            Ok(None) => Self::Missing,
            Err(error) => Self::Failed(Arc::new(error)),
        }
    }

    pub(super) fn require(&self) -> Result<Config, String> {
        match self {
            Self::Ready(config) => Ok(*config),
            Self::Missing => Err("请先完成首次设置".into()),
            Self::Failed(error) => Err(format!("无法打开 config.bin：{error}")),
        }
    }
}

type Reply<T> = oneshot::Sender<Result<T, String>>;
const WORKER_STOPPED: &str = "存储线程已停止";

pub(crate) struct SavedPreferences {
    pub config: Config,
    pub system: SystemPreferences,
    pub report: SaveReport,
}

enum Command {
    InspectSetup(Reply<SetupInfo>),
    ReadSystemPreferences(Reply<SystemPreferences>),
    Initialize {
        config: Config,
        credentials: Option<Credentials>,
        changes: SystemChanges,
        reply: Reply<SavedPreferences>,
    },
    SavePreferences {
        config: Config,
        changes: SystemChanges,
        reply: Reply<SavedPreferences>,
    },
    SaveAccount(Credentials, Reply<()>),
    Shutdown(PrimaryInstance),
}

#[derive(Clone)]
pub(crate) struct Storage {
    commands: mpsc::UnboundedSender<Command>,
    configuration: watch::Receiver<Configuration>,
}

impl Storage {
    pub(super) fn snapshot(&self) -> Configuration {
        self.configuration.borrow().clone()
    }

    pub(super) fn subscribe_config(&self) -> watch::Receiver<Configuration> {
        self.configuration.clone()
    }

    /// Read the last committed app configuration.
    pub(crate) fn config(&self) -> Result<Config, String> {
        self.configuration.borrow().require()
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, String> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| WORKER_STOPPED.to_owned())?;
        result.await.map_err(|_| WORKER_STOPPED.to_owned())?
    }

    pub(crate) async fn inspect_setup(&self) -> Result<SetupInfo, String> {
        self.request(Command::InspectSetup).await
    }

    pub(crate) async fn system_preferences(
        &self,
    ) -> Result<SystemPreferences, String> {
        self.request(Command::ReadSystemPreferences).await
    }

    pub(crate) async fn initialize(
        &self,
        config: Config,
        credentials: Option<Credentials>,
        changes: SystemChanges,
    ) -> Result<SavedPreferences, String> {
        self.request(move |reply| Command::Initialize {
            config,
            credentials,
            changes,
            reply,
        })
        .await
    }

    pub(crate) async fn save_preferences(
        &self,
        config: Config,
        changes: SystemChanges,
    ) -> Result<SavedPreferences, String> {
        self.request(move |reply| Command::SavePreferences {
            config,
            changes,
            reply,
        })
        .await
    }

    pub(crate) async fn save_account(
        &self,
        credentials: Credentials,
    ) -> Result<(), String> {
        self.request(move |reply| Command::SaveAccount(credentials, reply))
            .await
    }
}
