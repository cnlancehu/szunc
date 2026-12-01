use std::{collections::VecDeque, fmt, io, path::PathBuf};

use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::GIT_REV;
pub use crate::ui::{LogEntry, LogLevel};

mod file;
mod worker;
pub(crate) use worker::LogWriter;

pub(crate) const MAX_LOGS: usize = 100;

macro_rules! log {
    ($level:ident, $($args:tt)+) => {
        $crate::logging::log!(@message $level [] $($args)+)
    };
    (@message $level:ident [$($message:tt)+] , details: $details:expr $(,)?) => {
        $crate::logging::emit(
            $crate::logging::LogLevel::$level,
            format_args!($($message)+),
            format_args!("{:#?}", $details),
            file!(),
            line!(),
        )
    };
    (@message $level:ident [$($message:tt)+]) => {
        $crate::logging::emit(
            $crate::logging::LogLevel::$level,
            format_args!($($message)+),
            format_args!(""),
            file!(),
            line!(),
        )
    };
    (@message $level:ident [$($message:tt)*] $next:tt $($rest:tt)*) => {
        $crate::logging::log!(@message $level [$($message)* $next] $($rest)*)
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
            $crate::logging::error!($message, details: error);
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
    journal: Option<file::Journal>,
    pending: usize,
    updates: mpsc::UnboundedSender<LogUpdate>,
}

impl LogState {
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<LogUpdate>) {
        let (updates, receiver) = mpsc::unbounded_channel();
        (
            Self {
                entries: VecDeque::new(),
                journal: None,
                pending: 0,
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
        self.pending = (self.pending + 1).min(self.entries.len());
        if let Err(error) = self.flush() {
            crate::lprintln!("无法写入日志\n{error:#?}");
        }
    }

    pub(crate) fn enable_file(&mut self) {
        let path = crate::working_dir().join("log.bin");
        if let Err(error) = self.load_history(path).and_then(|()| self.flush())
        {
            error!("无法启用日志文件", details: error);
        }
    }

    fn load_history(&mut self, path: PathBuf) -> io::Result<()> {
        let (journal, mut merged) = file::Journal::open(&path)?;
        merged.append(&mut self.entries);
        merged.drain(..merged.len().saturating_sub(MAX_LOGS));

        self.journal = Some(journal);
        self.entries = merged;
        let history = self.entries.iter().rev().cloned().collect();
        let _ = self.updates.send(LogUpdate::History(history));
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        if let Some(journal) = &mut self.journal {
            journal.flush(&self.entries, &mut self.pending)?;
        }
        Ok(())
    }
}

// Keep both the cause and the end of very long diagnostics on UTF-8 boundaries.
const MAX_TEXT_BYTES: usize = 128 * 1024;
fn limit_text(value: &mut slint::SharedString) {
    let text = value.as_str();
    if text.len() <= MAX_TEXT_BYTES {
        return;
    }
    const OMITTED: &str = "\n..此处省略114514个字..\n";
    let half = (MAX_TEXT_BYTES - OMITTED.len()) / 2;
    let head = &text[..text.floor_char_boundary(half)];
    let tail = &text[text.ceil_char_boundary(text.len() - half)..];
    *value = format!("{head}{OMITTED}{tail}").into();
}

pub(crate) fn emit(
    level: LogLevel,
    message: fmt::Arguments<'_>,
    details: fmt::Arguments<'_>,
    file: &'static str,
    line: u32,
) {
    worker::record(entry(level, message, details, file, line));
}

fn entry(
    level: LogLevel,
    message: fmt::Arguments<'_>,
    details: fmt::Arguments<'_>,
    file: &'static str,
    line: u32,
) -> LogEntry {
    let now = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc());
    let (year, month, day) = now.to_calendar_date();
    let month = u8::from(month);
    let (hour, minute, second) = now.to_hms();
    let mut entry = LogEntry {
        time: format!(
            "{year:04}/{month}/{day} {hour:02}:{minute:02}:{second:02}"
        )
        .into(),
        level,
        message: message.to_string().into(),
        details: details.to_string().into(),
        rev: GIT_REV.into(),
        file: file.into(),
        line: line as i32,
    };
    limit_text(&mut entry.message);
    limit_text(&mut entry.details);
    entry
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
    fn appends_and_recovers_a_partial_tail() {
        use std::io::Write;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.bin");
        let (mut state, _) = LogState::new();
        state.push(LogEntry {
            message: "启动".into(),
            ..Default::default()
        });
        state.load_history(path.clone()).unwrap();
        state.flush().unwrap();
        let prefix = std::fs::read(&path).unwrap();
        state.push(LogEntry {
            details: "多行\n详情".into(),
            ..Default::default()
        });
        let complete = std::fs::read(&path).unwrap();
        assert!(complete.len() > prefix.len() && complete.starts_with(&prefix));
        drop(state);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[8, 0, 0, 0, 1])
            .unwrap();
        let (_journal, entries) = file::Journal::open(&path).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), complete);
        assert_eq!(entries[0].message.as_str(), "启动");
        assert_eq!(entries[1].details.as_str(), "多行\n详情");
    }

    #[test]
    fn reopening_exposes_only_the_latest_hundred_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.bin");
        let (mut journal, mut entries) = file::Journal::open(&path).unwrap();
        for line in 1..=225 {
            if entries.len() == MAX_LOGS {
                entries.pop_front();
            }
            entries.push_back(LogEntry {
                line,
                ..Default::default()
            });
            journal.flush(&entries, &mut 1).unwrap();
        }
        drop(journal);
        let (_, restored) = file::Journal::open(&path).unwrap();
        assert_eq!(restored.len(), MAX_LOGS);
        assert_eq!(restored.front().unwrap().line, 126);
        assert_eq!(restored.back().unwrap().line, 225);
    }

    #[test]
    fn compaction_keeps_the_newest_records_within_the_byte_budget() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.bin");
        let (mut journal, _) = file::Journal::open(&path).unwrap();
        let mut entries = VecDeque::new();
        let details = "错".repeat(MAX_TEXT_BYTES / 3 + 200);
        let mut entry = LogEntry {
            details: details.into(),
            ..Default::default()
        };
        limit_text(&mut entry.details);
        assert!(
            entry.details.len() <= MAX_TEXT_BYTES
                && entry.details.contains("此处省略114514个字")
        );
        let total = (file::MAX_FILE_BYTES / MAX_TEXT_BYTES + 8) as i32;
        for line in 0..total {
            entry.line = line;
            entries.push_back(entry.clone());
            let mut pending = 1;
            journal.flush(&entries, &mut pending).unwrap();
            assert_eq!(pending, 0);
            assert!(
                std::fs::metadata(&path).unwrap().len()
                    <= file::MAX_FILE_BYTES as u64
            );
        }
        let (_, restored) = file::Journal::open(&path).unwrap();
        assert!(restored.len() < entries.len());
        assert_eq!(restored.back().unwrap().line, total - 1);
        assert_eq!(restored.back().unwrap().details, entry.details);
        assert!(
            restored
                .iter()
                .zip(restored.iter().skip(1))
                .all(|(a, b)| a.line + 1 == b.line)
        );
    }
}
