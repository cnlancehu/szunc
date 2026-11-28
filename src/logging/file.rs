//! Persistent, bounded in-memory logging backed by a journal file.
//! Entries are appended to a `VecDeque` and oldest entries are dropped before display.

use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

use super::{LogEntry, MAX_LOGS};

const HEADER: &[u8] = b"SZUNC LOG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";
pub(super) const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const LENGTH_BYTES: usize = size_of::<u32>();

pub(super) struct Journal {
    file: Option<File>,
    path: PathBuf,
    length: usize,
    records: usize,
}

impl Journal {
    pub(super) fn open(path: &Path) -> io::Result<(Self, VecDeque<LogEntry>)> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_FILE_BYTES as u64)
            .read_to_end(&mut bytes)?;
        let mut entries = VecDeque::new();
        let mut length = HEADER.len();
        let mut records = 0;
        if bytes.starts_with(HEADER) {
            // A crash during the last append leaves the preceding frames readable.
            while let Some((entry, size)) = decode_frame(&bytes[length..]) {
                if entries.len() == MAX_LOGS {
                    entries.pop_front();
                }
                entries.push_back(entry);
                records += 1;
                length += size;
            }
        } else {
            file.rewind()?;
            file.write_all(HEADER)?;
        }
        if file.metadata()?.len() != length as u64 {
            file.set_len(length as u64)?;
        }
        file.seek(SeekFrom::Start(length as u64))?;
        Ok((
            Self {
                file: Some(file),
                path: path.to_owned(),
                length,
                records,
            },
            entries,
        ))
    }

    pub(super) fn flush(
        &mut self,
        entries: &VecDeque<LogEntry>,
        pending: &mut usize,
    ) -> io::Result<()> {
        while *pending > 0 {
            let frame = encode_frame(&entries[entries.len() - *pending])?;
            if self.length + frame.len() > MAX_FILE_BYTES
                || self.records >= MAX_LOGS * 2
            {
                self.compact(entries)?;
                *pending = 0;
                return Ok(());
            }
            let file = match &mut self.file {
                Some(file) => file,
                None => {
                    let mut file =
                        OpenOptions::new().write(true).open(&self.path)?;
                    file.set_len(self.length as u64)?;
                    file.seek(SeekFrom::Start(self.length as u64))?;
                    self.file.insert(file)
                }
            };
            if let Err(error) = file.write_all(&frame) {
                self.file.take();
                return Err(error);
            }
            self.length += frame.len();
            self.records += 1;
            *pending -= 1;
        }
        Ok(())
    }

    fn compact(&mut self, entries: &VecDeque<LogEntry>) -> io::Result<()> {
        // Leave room for future appends even when the latest records are large.
        let mut length = HEADER.len();
        let mut frames = Vec::new();
        for entry in entries.iter().rev() {
            let frame = encode_frame(entry)?;
            if length + frame.len() > MAX_FILE_BYTES / 2 {
                break;
            }
            length += frame.len();
            frames.push(frame);
        }
        let mut temp = NamedTempFile::new_in(
            self.path.parent().expect("log path has a parent"),
        )?;
        temp.write_all(HEADER)?;
        for frame in frames.iter().rev() {
            temp.write_all(frame)?;
        }
        temp.as_file().sync_all()?;
        // Windows requires the destination handle to close before replacement.
        // On failure the next flush reopens the original at its committed length.
        self.file.take();
        self.file = Some(temp.persist(&self.path)?);
        self.records = frames.len();
        self.length = length;
        Ok(())
    }
}

fn encode_frame(entry: &LogEntry) -> io::Result<Vec<u8>> {
    let mut frame = postcard::to_extend(entry, vec![0; LENGTH_BYTES])
        .map_err(io::Error::other)?;
    let size =
        u32::try_from(frame.len() - LENGTH_BYTES).map_err(io::Error::other)?;
    frame[..LENGTH_BYTES].copy_from_slice(&size.to_le_bytes());
    Ok(frame)
}

fn decode_frame(bytes: &[u8]) -> Option<(LogEntry, usize)> {
    let (size, payload) = bytes.split_at_checked(LENGTH_BYTES)?;
    let size = u32::from_le_bytes(size.try_into().ok()?) as usize;
    let (entry, trailing) =
        postcard::take_from_bytes(payload.get(..size)?).ok()?;
    trailing.is_empty().then_some((entry, LENGTH_BYTES + size))
}
