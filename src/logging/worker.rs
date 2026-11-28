use std::{io, sync::OnceLock, thread};

use tokio::sync::mpsc;

use super::{LogEntry, LogState};

enum Command {
    Entry(LogEntry),
    EnableFile,
    Stop,
}

static SENDER: OnceLock<mpsc::WeakSender<Command>> = OnceLock::new();

pub(super) fn record(entry: LogEntry) {
    if let Some(tx) = SENDER.get().and_then(mpsc::WeakSender::upgrade) {
        if let Err(error) = tx.try_send(Command::Entry(entry))
            && let Command::Entry(entry) = error.into_inner()
        {
            super::print(&entry);
        }
    } else {
        super::print(&entry);
    }
}

pub(crate) struct LogWriter {
    sender: mpsc::Sender<Command>,
    thread: thread::JoinHandle<io::Result<()>>,
}

impl LogWriter {
    pub(crate) fn start(
        mut logs: LogState,
        configured: bool,
    ) -> io::Result<Self> {
        let (sender, mut commands) = mpsc::channel(128);
        SENDER
            .set(sender.downgrade())
            .map_err(|_| io::Error::other("日志线程已经启动"))?;
        let thread = thread::Builder::new().name("szunc-log".into()).spawn(
            move || {
                if configured {
                    logs.enable_file();
                }
                while let Some(command) = commands.blocking_recv() {
                    match command {
                        Command::Entry(entry) => logs.push(entry),
                        Command::EnableFile => logs.enable_file(),
                        Command::Stop => commands.close(),
                    }
                }
                logs.flush()
            },
        )?;
        Ok(Self { sender, thread })
    }

    pub(crate) fn enable_file(&self) {
        let _ = self.sender.blocking_send(Command::EnableFile);
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        let _ = self.sender.blocking_send(Command::Stop);
        self.thread
            .join()
            .map_err(|_| io::Error::other("日志线程意外停止"))?
    }
}
