use std::{io, sync::mpsc as thread_channel, thread, time::Duration};

use tokio::sync::{mpsc, watch};

use super::{Command, Configuration, Storage, settings, setup};
use crate::{
    ipc::PrimaryInstance,
    logging::{LogState, LogUpdate, LogWriter},
    preferences::SystemPreferences,
};

const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

pub(in crate::app) struct StorageThread {
    pub handle: Storage,
    finished: thread_channel::Receiver<io::Result<PrimaryInstance>>,
}

impl StorageThread {
    pub(in crate::app) fn start()
    -> io::Result<(Self, mpsc::UnboundedReceiver<LogUpdate>)> {
        let initial = Configuration::load();
        let (logs, updates) = LogState::new();
        let writer =
            LogWriter::start(logs, matches!(initial, Configuration::Ready(_)))?;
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
        let thread = Self {
            handle: Storage {
                commands: sender,
                configuration,
            },
            finished,
        };
        Ok((thread, updates))
    }

    pub(in crate::app) fn finish(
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

fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    logs: &LogWriter,
    configuration: watch::Sender<Configuration>,
) -> io::Result<PrimaryInstance> {
    let mut primary_guard = None;
    while let Some(command) = commands.blocking_recv() {
        match command {
            Command::InspectSetup(reply) => {
                let mode = configuration.borrow().setup_mode();
                let _ = reply.send(mode.map(setup::inspect));
            }
            Command::ReadSystemPreferences(reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(Ok(SystemPreferences::read()));
                }
            }
            Command::Initialize {
                config,
                credentials,
                changes,
                reply,
            } => {
                let _ = reply.send(settings::initialize(
                    &configuration,
                    logs,
                    config,
                    credentials,
                    changes,
                ));
            }
            Command::SavePreferences {
                config,
                changes,
                reply,
            } => {
                let _ = reply.send(settings::save_preferences(
                    &configuration,
                    config,
                    changes,
                ));
            }
            Command::SaveAccount(credentials, reply) => {
                let _ = reply
                    .send(settings::save_account(&configuration, credentials));
            }
            Command::Shutdown(primary) => {
                primary_guard = Some(primary);
                commands.close();
            }
        }
    }
    primary_guard.ok_or_else(|| io::Error::other("存储线程退出时缺少实例锁"))
}
