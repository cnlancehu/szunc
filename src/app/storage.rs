use std::{io, sync::mpsc as thread_channel, thread, time::Duration};

use tokio::sync::{mpsc, oneshot, watch};

use super::{
    settings::{self, SaveReport, SystemChanges, SystemPreferences},
    setup::{self, SetupMode},
};
use crate::{
    config::Config,
    ipc::PrimaryInstance,
    logging::{LogState, LogWriter, error, info},
    secret::Credentials,
};

pub(super) type Configuration = Result<Option<Config>, String>;
type Reply<T> = oneshot::Sender<Result<T, String>>;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
const WORKER_STOPPED: &str = "存储线程已停止";

enum Command {
    InspectSetup(Reply<setup::SetupInfo>),
    ReadSystemPreferences(Reply<SystemPreferences>),
    Initialize(
        SetupMode,
        Config,
        Option<Credentials>,
        SystemChanges,
        Reply<SaveReport>,
    ),
    SavePreferences(Config, SystemChanges, Reply<SaveReport>),
    SaveAccount(Credentials, Reply<()>),
    Shutdown(PrimaryInstance),
}

#[derive(Clone)]
pub(crate) struct Storage {
    commands: mpsc::UnboundedSender<Command>,
    configuration: watch::Receiver<Configuration>,
}

pub(super) struct StorageThread {
    pub handle: Storage,
    finished: thread_channel::Receiver<io::Result<PrimaryInstance>>,
}

impl StorageThread {
    pub(super) fn start(
        initial: Configuration,
        logs: LogState,
    ) -> io::Result<Self> {
        let writer = LogWriter::start(logs, matches!(&initial, Ok(Some(_))))?;
        let (sender, commands) = mpsc::unbounded_channel();
        let (published, configuration) = watch::channel(initial);
        let (done, finished) = thread_channel::channel();
        thread::Builder::new().name("szunc-storage".into()).spawn(
            move || {
                #[cfg(windows)]
                if let Err(error) =
                    crate::update::cleanup_backup(crate::exe_path())
                {
                    crate::logging::warn!("无法清理更新备份", details: error);
                }
                let primary = run(commands, &writer, published);
                let flushed = writer.finish();
                let _ = done
                    .send(primary.and_then(|guard| flushed.map(|()| guard)));
            },
        )?;
        Ok(Self {
            handle: Storage {
                commands: sender,
                configuration,
            },
            finished,
        })
    }

    pub(super) fn finish(
        self,
        primary: PrimaryInstance,
    ) -> io::Result<PrimaryInstance> {
        // The storage thread keeps instance ownership if the main thread's
        // shutdown grace expires during a native call.
        let _ = self.handle.commands.send(Command::Shutdown(primary));
        match self.finished.recv_timeout(SHUTDOWN_GRACE) {
            Ok(result) => result,
            Err(thread_channel::RecvTimeoutError::Timeout) => Err(
                io::Error::new(io::ErrorKind::TimedOut, "等待存储线程退出超时"),
            ),
            Err(thread_channel::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("存储线程意外停止"))
            }
        }
    }
}

impl Storage {
    pub(super) fn subscribe_config(&self) -> watch::Receiver<Configuration> {
        self.configuration.clone()
    }

    /// Read the last committed app configuration.
    pub(crate) fn config(&self) -> Result<Config, String> {
        self.configuration
            .borrow()
            .clone()?
            .ok_or_else(|| "请先完成首次设置".into())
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

    pub(crate) async fn inspect_setup(
        &self,
    ) -> Result<setup::SetupInfo, String> {
        self.request(Command::InspectSetup).await
    }

    pub(crate) async fn system_preferences(
        &self,
    ) -> Result<SystemPreferences, String> {
        self.request(Command::ReadSystemPreferences).await
    }

    pub(crate) async fn initialize(
        &self,
        mode: SetupMode,
        config: Config,
        credentials: Option<Credentials>,
        auto_start: Option<bool>,
        captive_portal: Option<bool>,
    ) -> Result<SaveReport, String> {
        let changes = SystemChanges {
            auto_start,
            captive_portal,
        };
        self.request(move |reply| {
            Command::Initialize(mode, config, credentials, changes, reply)
        })
        .await
    }

    pub(crate) async fn save_preferences(
        &self,
        config: Config,
        auto_start: Option<bool>,
        captive_portal: Option<bool>,
    ) -> Result<SaveReport, String> {
        let changes = SystemChanges {
            auto_start,
            captive_portal,
        };
        self.request(move |reply| {
            Command::SavePreferences(config, changes, reply)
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

fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    logs: &LogWriter,
    config: watch::Sender<Configuration>,
) -> io::Result<PrimaryInstance> {
    let mut primary_guard = None;
    while let Some(command) = commands.blocking_recv() {
        match command {
            Command::InspectSetup(reply) => {
                let _ = reply.send(Ok(setup::inspect()));
            }
            Command::ReadSystemPreferences(reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(Ok(SystemPreferences::read()));
                }
            }
            Command::Initialize(mode, next, credentials, changes, reply) => {
                let current = config.borrow().clone();
                let result = match (current, mode) {
                    (Ok(Some(_)), _) => Err("设置已经完成".into()),
                    (Err(error), SetupMode::FirstRun) => Err(error),
                    _ => setup::save(mode, next, credentials)
                        .map_err(|error| format!("{error:#}")),
                };
                let _ = reply.send(result.map(|saved| {
                    logs.enable_file();
                    let _ = config.send_replace(Ok(Some(saved)));
                    let name = match mode {
                        SetupMode::FirstRun => "首次设置已完成",
                        SetupMode::Recover => "配置已手动恢复",
                    };
                    info!("{name}");
                    let mut report = SaveReport::default();
                    report.saved.push(name);
                    changes.apply(&mut report);
                    report
                }));
            }
            Command::SavePreferences(next, changes, reply) => {
                let _ = reply.send(save_preferences(&config, next, changes));
            }
            Command::SaveAccount(credentials, reply) => {
                let result = if matches!(*config.borrow(), Ok(Some(_))) {
                    settings::save_account(&credentials)
                } else {
                    Err(anyhow::anyhow!("请先完成首次设置"))
                };
                let result = result
                    .inspect(|()| info!("校园网账号已更新"))
                    .map_err(|error| {
                        error!("{error}", details: error);
                        format!("{error:#}")
                    });
                let _ = reply.send(result);
            }
            Command::Shutdown(primary) => {
                primary_guard = Some(primary);
                commands.close();
            }
        }
    }
    primary_guard.ok_or_else(|| io::Error::other("存储线程退出时缺少实例锁"))
}

fn save_preferences(
    config: &watch::Sender<Configuration>,
    next: Config,
    changes: SystemChanges,
) -> Result<SaveReport, String> {
    let changed = match &*config.borrow() {
        Ok(Some(current)) => *current != next,
        Ok(None) => return Err("请先完成首次设置".into()),
        Err(error) => return Err(error.clone()),
    };
    let mut report = SaveReport::default();
    if changed {
        let result = settings::save(&next).map(|()| {
            let _ = config.send_replace(Ok(Some(next)));
        });
        report.record("应用配置", result);
    }
    changes.apply(&mut report);
    if report.failures.is_empty() {
        info!("设置已保存");
    }
    Ok(report)
}
