use std::{collections::VecDeque, fmt, io, path::PathBuf};

use time::OffsetDateTime;
use tokio::sync::watch;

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
    Append(Vec<LogEntry>),
}

#[derive(Clone, Copy, Default)]
struct LogCursor {
    appended: u64,
    epoch: u64,
}

#[derive(Default)]
struct LogHistory {
    entries: VecDeque<LogEntry>,
    cursor: LogCursor,
}

pub(crate) struct LogUpdates {
    receiver: watch::Receiver<LogHistory>,
    cursor: LogCursor,
}

impl LogUpdates {
    pub(crate) async fn recv(&mut self) -> Option<LogUpdate> {
        self.receiver.changed().await.ok()?;
        Some(self.take_update())
    }

    fn take_update(&mut self) -> LogUpdate {
        // Read and mark the same version seen, even when the writer publishes
        // again between changed() and this snapshot.
        let history = self.receiver.borrow_and_update();
        let added = history.cursor.appended.wrapping_sub(self.cursor.appended);
        let update = if history.cursor.epoch != self.cursor.epoch
            || added >= MAX_LOGS as u64
        {
            LogUpdate::History(history.entries.iter().rev().cloned().collect())
        } else {
            let first = history.entries.len() - added as usize;
            let entries = history.entries.iter().skip(first).cloned().collect();
            LogUpdate::Append(entries)
        };
        self.cursor = history.cursor;
        update
    }
}

pub(crate) struct LogState {
    journal: Option<file::Journal>,
    pending: usize,
    // The one history belongs to the writer. watch stores only its latest
    // version, so a stalled UI never builds up a queue of log messages.
    updates: watch::Sender<LogHistory>,
}

impl LogState {
    pub(crate) fn new() -> (Self, LogUpdates) {
        let (updates, receiver) = watch::channel(LogHistory::default());
        (
            Self {
                journal: None,
                pending: 0,
                updates,
            },
            LogUpdates {
                receiver,
                cursor: LogCursor::default(),
            },
        )
    }

    pub(crate) fn push(&mut self, entry: LogEntry) {
        #[cfg(debug_assertions)]
        print(&entry);

        self.updates.send_modify(|history| {
            if history.entries.len() == MAX_LOGS {
                history.entries.pop_front();
            }
            history.entries.push_back(entry);
            history.cursor.appended = history.cursor.appended.wrapping_add(1);
            self.pending = (self.pending + 1).min(history.entries.len());
        });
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
        self.journal = Some(journal);
        self.updates.send_modify(move |history| {
            merged.append(&mut history.entries);
            merged.drain(..merged.len().saturating_sub(MAX_LOGS));
            history.entries = merged;
            history.cursor.epoch = history.cursor.epoch.wrapping_add(1);
        });
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> io::Result<()> {
        if let Some(journal) = &mut self.journal {
            // This is a shared read guard; Slint can still take its own
            // snapshot while the writer is doing disk I/O.
            journal.flush(&self.updates.borrow().entries, &mut self.pending)?;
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

    fn log_line(line: i32) -> LogEntry {
        LogEntry {
            line,
            ..Default::default()
        }
    }

    fn lines(entries: Vec<LogEntry>) -> Vec<i32> {
        entries.into_iter().map(|entry| entry.line).collect()
    }

    #[tokio::test]
    async fn coalesces_delayed_ui_and_delivers_final_batch_before_close() {
        let (mut state, mut updates) = LogState::new();
        for line in 1..=500 {
            state.push(log_line(line));
        }
        let Some(LogUpdate::History(entries)) = updates.recv().await else {
            panic!("expected a full snapshot after the burst");
        };
        assert_eq!(lines(entries), (401..=500).rev().collect::<Vec<_>>());
        assert!(!updates.receiver.has_changed().unwrap());

        state.push(log_line(501));
        state.push(log_line(502));
        drop(state);
        let Some(LogUpdate::Append(entries)) = updates.recv().await else {
            panic!("expected unread entries to be delivered before disconnect");
        };
        assert_eq!(lines(entries), [501, 502]);
        assert!(updates.recv().await.is_none());
    }

    #[tokio::test]
    async fn updates_between_wakeup_and_snapshot_are_only_delivered_once() {
        let (mut state, mut updates) = LogState::new();
        state.push(log_line(1));
        updates.receiver.changed().await.unwrap();
        state.push(log_line(2));
        let LogUpdate::Append(entries) = updates.take_update() else {
            panic!("expected the two writes in one incremental batch");
        };
        assert_eq!(lines(entries), [1, 2]);
        assert!(!updates.receiver.has_changed().unwrap());

        // New writes during model updates still trigger another wakeup.
        state.push(log_line(3));
        let Some(LogUpdate::Append(entries)) = updates.recv().await else {
            panic!("expected the next incremental batch");
        };
        assert_eq!(lines(entries), [3]);
    }

    #[tokio::test]
    async fn restoring_disk_history_merges_in_memory_startup_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("log.bin");
        let (mut journal, _) = file::Journal::open(&path).unwrap();
        let on_disk = VecDeque::from([log_line(1), log_line(2)]);
        journal.flush(&on_disk, &mut 2).unwrap();
        drop(journal);

        let (mut state, mut updates) = LogState::new();
        state.push(log_line(3));
        let Some(LogUpdate::Append(entries)) = updates.recv().await else {
            panic!("expected the live startup log before restoration");
        };
        assert_eq!(lines(entries), [3]);
        state.load_history(path.clone()).unwrap();
        state.flush().unwrap();
        state.push(log_line(4));
        let Some(LogUpdate::History(entries)) = updates.recv().await else {
            panic!("expected restored history to reset the model once");
        };
        assert_eq!(lines(entries), [4, 3, 2, 1]);
        assert!(!updates.receiver.has_changed().unwrap());
        let (_, restored) = file::Journal::open(&path).unwrap();
        assert_eq!(lines(restored.into()), [1, 2, 3, 4]);
    }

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
