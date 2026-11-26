use std::{
    collections::VecDeque,
    fs,
    io::{self, Write},
    path::Path,
};

use tempfile::NamedTempFile;

use super::LogEntry;

const HEADER: &[u8] = b"SZUNC LOG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";

pub(super) fn load(path: &Path) -> io::Result<VecDeque<LogEntry>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes
            .strip_prefix(HEADER)
            .and_then(|data| postcard::take_from_bytes(data).ok())
            .filter(|(_, trailing)| trailing.is_empty())
            .map(|(entries, _)| entries)
            .unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(VecDeque::new())
        }
        Err(error) => Err(error),
    }
}

pub(super) fn save(
    path: &Path,
    entries: &VecDeque<LogEntry>,
) -> io::Result<()> {
    let bytes = postcard::to_allocvec(entries).map_err(io::Error::other)?;
    let mut temp =
        NamedTempFile::new_in(path.parent().expect("log path has a parent"))?;
    temp.write_all(HEADER)?;
    temp.write_all(&bytes)?;
    temp.persist(path)?;
    Ok(())
}
