use std::{
    io,
    sync::{OnceLock, mpsc as thread_channel},
    thread,
    time::Duration,
};

use tokio::sync::{mpsc, oneshot, watch};

use super::{
    settings::{self, SystemChanges, SystemPreferences},
    setup,
};
use crate::{
    config::Config,
    ipc::PrimaryInstance,
    logging::{LogEntry, LogState, error, info},
    secret::Credentials,
};

pub(super) type Configuration = Result<Option<Config>, String>;
type Reply<T> = oneshot::Sender<Result<T, String>>;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
const WORKER_STOPPED: &str = "存储线程已停止";

pub(crate) struct SavedPreferences {
    pub config: Config,
    pub system_error: Option<String>,
}

enum Command {
    Log(LogEntry),
    InspectSetup(Reply<setup::SetupInfo>),
    ReadSystemPreferences(Reply<SystemPreferences>),
    Initialize(
        Config,
        Option<Credentials>,
        SystemChanges,
        Reply<SavedPreferences>,
    ),
    SavePreferences(Config, SystemChanges, Reply<SavedPreferences>),
    SaveAccount(Credentials, Reply<()>),
    Shutdown(PrimaryInstance),
}

static LOG_SENDER: OnceLock<mpsc::WeakUnboundedSender<Command>> =
    OnceLock::new();

pub(crate) fn record_log(entry: LogEntry) {
    let entry = match LOG_SENDER.get().and_then(|sender| sender.upgrade()) {
        Some(sender) => match sender.send(Command::Log(entry)) {
            Ok(()) => return,
            Err(mpsc::error::SendError(Command::Log(entry))) => entry,
            Err(_) => unreachable!("only log commands are sent here"),
        },
        None => entry,
    };
    crate::lprintln!(
        "{} {:?} [{}] {}",
        entry.time,
        entry.level,
        entry.stage,
        entry.message
    );
}

#[derive(Clone)]
pub(crate) struct Storage(mpsc::UnboundedSender<Command>);

pub(super) struct StorageThread {
    pub handle: Storage,
    pub config: watch::Receiver<Configuration>,
    finished: thread_channel::Receiver<io::Result<PrimaryInstance>>,
}

impl StorageThread {
    pub(super) fn start(
        initial: Configuration,
        logs: LogState,
    ) -> io::Result<Self> {
        let (sender, commands) = mpsc::unbounded_channel();
        let (published, config) = watch::channel(initial);
        let (done, finished) = thread_channel::channel();
        LOG_SENDER
            .set(sender.downgrade())
            .map_err(|_| io::Error::other("存储线程已经启动"))?;
        thread::Builder::new().name("szunc-storage".into()).spawn(
            move || {
                let _ = done.send(run(commands, logs, published));
            },
        )?;
        Ok(Self {
            handle: Storage(sender),
            config,
            finished,
        })
    }

    pub(super) fn finish(
        self,
        primary: PrimaryInstance,
    ) -> io::Result<PrimaryInstance> {
        // The storage thread keeps instance ownership if the main thread's
        // shutdown grace expires during a native call.
        let _ = self.handle.0.send(Command::Shutdown(primary));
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
    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, String> {
        let (reply, result) = oneshot::channel();
        self.0
            .send(command(reply))
            .map_err(|_| WORKER_STOPPED.to_owned())?;
        result.await.map_err(|_| WORKER_STOPPED.to_owned())?
    }

    pub(super) async fn inspect_setup(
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
        config: Config,
        credentials: Option<Credentials>,
        auto_start: Option<bool>,
        captive_portal: Option<bool>,
    ) -> Result<SavedPreferences, String> {
        let changes = SystemChanges {
            auto_start,
            captive_portal,
        };
        self.request(move |reply| {
            Command::Initialize(config, credentials, changes, reply)
        })
        .await
    }

    pub(crate) async fn save_preferences(
        &self,
        config: Config,
        auto_start: Option<bool>,
        captive_portal: Option<bool>,
    ) -> Result<SavedPreferences, String> {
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
    mut logs: LogState,
    config: watch::Sender<Configuration>,
) -> io::Result<PrimaryInstance> {
    let mut primary_guard = None;
    if matches!(*config.borrow(), Ok(Some(_))) {
        logs.enable_file();
    }
    while let Some(command) = commands.blocking_recv() {
        match command {
            Command::Log(entry) => logs.push(entry),
            Command::InspectSetup(reply) => {
                let _ = reply.send(Ok(setup::inspect()));
            }
            Command::ReadSystemPreferences(reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(Ok(SystemPreferences::read()));
                }
            }
            Command::Initialize(next, credentials, changes, reply) => {
                let current = config.borrow().clone();
                let result = match current {
                    Ok(None) => setup::save(next, credentials)
                        .map_err(|error| format!("{error:#}")),
                    Ok(Some(_)) => Err("首次设置已经完成".to_owned()),
                    Err(error) => Err(error),
                };
                let _ = reply.send(result.map(|saved| {
                    logs.enable_file();
                    publish(&saved, &config);
                    info!("Setup", "首次设置已保存");
                    SavedPreferences {
                        config: saved,
                        system_error: apply_system_changes(changes),
                    }
                }));
            }
            Command::SavePreferences(next, changes, reply) => {
                let _ = reply.send(save_preferences(&config, next, changes));
            }
            Command::SaveAccount(credentials, reply) => {
                let result = if matches!(*config.borrow(), Ok(Some(_))) {
                    settings::save_account(&credentials)
                        .map_err(|error| format!("{error:#}"))
                } else {
                    Err("请先完成首次设置".to_owned())
                };
                match &result {
                    Ok(()) => info!("Settings", "校园网账号已更新"),
                    Err(message) => error!("Settings", "{message}"),
                }
                let _ = reply.send(result);
            }
            Command::Shutdown(primary) => {
                primary_guard = Some(primary);
                commands.close();
            }
        }
    }
    logs.flush()?;
    primary_guard.ok_or_else(|| io::Error::other("存储线程退出时缺少实例锁"))
}

fn save_preferences(
    config: &watch::Sender<Configuration>,
    next: Config,
    changes: SystemChanges,
) -> Result<SavedPreferences, String> {
    let current = match &*config.borrow() {
        Ok(Some(current)) => current.clone(),
        Ok(None) => return Err("请先完成首次设置".into()),
        Err(error) => return Err(error.clone()),
    };
    let result =
        settings::save(&current, next).map_err(|error| format!("{error:#}"));
    if let Ok(saved) = &result {
        publish(saved, config);
    }
    let system_error = apply_system_changes(changes);
    match result {
        Ok(saved) => {
            if system_error.is_none() {
                info!("Settings", "设置已保存");
            }
            Ok(SavedPreferences {
                config: saved,
                system_error,
            })
        }
        Err(mut error) => {
            error!("Settings", "无法保存应用配置：{error}");
            if let Some(system_error) = system_error {
                error.push('\n');
                error.push_str(&system_error);
            }
            Err(error)
        }
    }
}

fn apply_system_changes(changes: SystemChanges) -> Option<String> {
    changes
        .apply()
        .inspect(|message| error!("System Preferences", "{message}"))
}

fn publish(saved: &Config, config: &watch::Sender<Configuration>) {
    config.send_if_modified(|current| {
        if current.as_ref().ok().and_then(Option::as_ref) == Some(saved) {
            return false;
        }
        *current = Ok(Some(saved.clone()));
        true
    });
}
