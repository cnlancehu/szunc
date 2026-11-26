use std::{collections::VecDeque, fmt, io, path::PathBuf};

use time::OffsetDateTime;
use tokio::sync::mpsc;

pub use crate::ui::{LogEntry, LogLevel};

mod file;

pub(crate) const MAX_LOGS: usize = 100;

macro_rules! log {
    ($level:ident, details: $details:expr, $($message:tt)+) => {
        $crate::logging::emit(
            $crate::logging::LogLevel::$level,
            format_args!($($message)+),
            format_args!("{:#?}", $details),
            file!(),
            line!(),
        )
    };
    ($level:ident, $($message:tt)+) => {
        $crate::logging::emit(
            $crate::logging::LogLevel::$level,
            format_args!($($message)+),
            format_args!(""),
            file!(),
            line!(),
        )
    };
}

macro_rules! info {
    ($($arg:tt)+) => { $crate::logging::log!(Info, $($arg)+) };
}

macro_rules! warning {
    ($($arg:tt)+) => { $crate::logging::log!(Warn, $($arg)+) };
}

macro_rules! error {
    ($($arg:tt)+) => { $crate::logging::log!(Error, $($arg)+) };
}

macro_rules! log_error {
    ($message:literal, $result:expr) => {
        if let Err(error) = $result {
            $crate::logging::error!(details: error, $message);
        }
    };
}

pub(crate) use error;
pub(crate) use info;
pub(crate) use log;
pub(crate) use log_error;
pub(crate) use warning as warn;

pub(crate) enum LogUpdate {
    History(Vec<LogEntry>),
    Entry(LogEntry),
}

pub(crate) struct LogState {
    entries: VecDeque<LogEntry>,
    path: Option<PathBuf>,
    dirty: bool,
    updates: mpsc::UnboundedSender<LogUpdate>,
}

impl LogState {
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<LogUpdate>) {
        let (updates, receiver) = mpsc::unbounded_channel();
        (
            Self {
                entries: VecDeque::new(),
                path: None,
                dirty: false,
                updates,
            },
            receiver,
        )
    }

    pub(crate) fn push(&mut self, entry: LogEntry) {
        #[cfg(debug_assertions)]
        print(&entry);

        if self.entries.len() == MAX_LOGS {
            self.entries.pop_front();
        }
        self.entries.push_back(entry.clone());
        let _ = self.updates.send(LogUpdate::Entry(entry));
        self.dirty = true;
        if let Err(error) = self.flush() {
            crate::lprintln!("无法写入日志\n{error:#?}");
        }
    }

    pub(crate) fn enable_file(&mut self) {
        let path = crate::working_dir().join("log.bin");
        if let Err(error) = self.load_history(path).and_then(|()| self.flush())
        {
            error!(details: error, "无法启用日志文件");
        }
    }

    fn load_history(&mut self, path: PathBuf) -> io::Result<()> {
        let mut merged = file::load(&path)?;
        merged.append(&mut self.entries);
        merged.drain(..merged.len().saturating_sub(MAX_LOGS));

        self.path = Some(path);
        self.entries = merged;
        let history = self.entries.iter().rev().cloned().collect();
        let _ = self.updates.send(LogUpdate::History(history));
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        if self.dirty
            && let Some(path) = &self.path
        {
            file::save(path, &self.entries)?;
            self.dirty = false;
        }
        Ok(())
    }
}

pub(crate) fn emit(
    level: LogLevel,
    message: fmt::Arguments<'_>,
    details: fmt::Arguments<'_>,
    file: &'static str,
    line: u32,
) {
    let now = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc());
    let (year, month, day) = now.to_calendar_date();
    let month = u8::from(month);
    let (hour, minute, second) = now.to_hms();
    crate::app::record_log(LogEntry {
        time: format!(
            "{year:04}/{month}/{day} {hour:02}:{minute:02}:{second:02}"
        )
        .into(),
        level,
        message: message.to_string().into(),
        details: details.to_string().into(),
        file: file.into(),
        line: line as i32,
    });
}

pub(crate) fn print(entry: &LogEntry) {
    let separator = if entry.details.is_empty() { "" } else { "\n" };
    crate::lprintln!(
        "{} {:?} {}{separator}{}",
        entry.time,
        entry.level,
        entry.message,
        entry.details
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_contains_only_the_latest_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.bin");
        let entries = VecDeque::from([LogEntry::default()]);
        std::fs::write(&path, postcard::to_allocvec(&entries).unwrap())
            .unwrap();
        assert!(file::load(&path).unwrap().is_empty());
        let (mut state, _) = LogState::new();

        state.entries.extend((0..MAX_LOGS).map(|index| LogEntry {
            line: index as i32,
            ..Default::default()
        }));
        state.load_history(path.clone()).unwrap();
        state.push(LogEntry {
            line: MAX_LOGS as i32,
            message: "无法读取配置文件".into(),
            details: "Kind(\n    InvalidData,\n)".into(),
            ..Default::default()
        });
        state.flush().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"SZUNC LOG FILE V2\n"));
        let saved = file::load(&path).unwrap();
        assert_eq!(saved.len(), MAX_LOGS);
        assert_eq!(saved.front().unwrap().line, 1);
        let latest = saved.back().unwrap();
        assert_eq!(latest.line, MAX_LOGS as i32);
        assert_eq!(latest.message.as_str(), "无法读取配置文件");
        assert_eq!(latest.details.as_str(), "Kind(\n    InvalidData,\n)");
    }
}
