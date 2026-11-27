use std::{
    io,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use tokio::sync::mpsc;

use super::{LogEntry, LogLevel, LogState};

enum Command {
    Entry(LogEntry),
    EnableFile,
    Stop,
}

static SENDER: OnceLock<mpsc::WeakSender<Command>> = OnceLock::new();
static DROPPED: AtomicUsize = AtomicUsize::new(0);

pub(super) fn record(entry: LogEntry) {
    if let Some(tx) = SENDER.get().and_then(mpsc::WeakSender::upgrade) {
        match tx.try_send(Command::Entry(entry)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
            Err(mpsc::error::TrySendError::Closed(Command::Entry(entry))) => {
                super::print(&entry)
            }
            Err(_) => unreachable!("only entries are submitted here"),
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
                    if commands.is_empty() {
                        let dropped = DROPPED.swap(0, Ordering::Relaxed);
                        if dropped != 0 {
                            logs.push(super::entry(
                                LogLevel::Warn,
                                format_args!(
                                    "日志队列已满，跳过了 {dropped} 条记录"
                                ),
                                format_args!(""),
                                file!(),
                                line!(),
                            ));
                        }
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
