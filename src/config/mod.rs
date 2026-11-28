use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

pub use crate::ui::Config;

const HEADER: &[u8] = b"SZUNC CONFIG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";
const MIN_RECONNECT_INTERVAL_SECONDS: i32 = 10;
const MAX_RECONNECT_INTERVAL_SECONDS: i32 = 3600;

pub(crate) fn path() -> PathBuf {
    crate::working_dir().join("config.bin")
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LoadError {
    #[error(transparent)]
    Read(io::Error),
    #[error(transparent)]
    Invalid(io::Error),
}

pub(crate) fn load() -> Result<Option<Config>, LoadError> {
    load_from(&path())
}

fn load_from(path: &Path) -> Result<Option<Config>, LoadError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(LoadError::Read(error)),
    };
    decode(&bytes).map(Some).map_err(LoadError::Invalid)
}

pub(crate) fn replace_invalid(
    file: NamedTempFile,
    path: &Path,
) -> io::Result<()> {
    match load_from(path) {
        Err(LoadError::Invalid(_)) => file.persist(path)?,
        Ok(None) => file.persist_noclobber(path)?,
        Ok(Some(_)) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "已有可读取的配置，请重新打开应用",
            ));
        }
        Err(LoadError::Read(error)) => return Err(error),
    };
    Ok(())
}

fn decode(bytes: &[u8]) -> io::Result<Config> {
    let data = bytes.strip_prefix(HEADER).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "无法识别配置文件格式")
    })?;
    let (mut config, remaining) = postcard::take_from_bytes::<Config>(data)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !remaining.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "配置文件包含多余数据",
        ));
    }
    if (1..MIN_RECONNECT_INTERVAL_SECONDS)
        .contains(&config.reconnect_interval_seconds)
    {
        config.reconnect_interval_seconds = MIN_RECONNECT_INTERVAL_SECONDS;
    }
    validate(&config)?;
    Ok(config)
}

// Prepare the whole file in the destination directory before replacing an
// existing config.
pub(crate) fn prepare(config: &Config) -> io::Result<NamedTempFile> {
    validate(config)?;
    let bytes = postcard::to_allocvec(config).map_err(io::Error::other)?;
    #[cfg(target_os = "macos")]
    std::fs::create_dir_all(crate::working_dir())?;
    let mut file = NamedTempFile::new_in(crate::working_dir())?;
    file.write_all(HEADER)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn validate(config: &Config) -> io::Result<()> {
    let seconds = config.reconnect_interval_seconds;
    if seconds != 0
        && !(MIN_RECONNECT_INTERVAL_SECONDS..=MAX_RECONNECT_INTERVAL_SECONDS)
            .contains(&seconds)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "重连间隔必须在 {MIN_RECONNECT_INTERVAL_SECONDS} 到 {MAX_RECONNECT_INTERVAL_SECONDS} 秒之间，0 表示关闭"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_replaces_invalid_data_and_preserves_a_valid_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.bin");
        fs::write(&path, b"unrecognized format").unwrap();
        assert!(matches!(load_from(&path), Err(LoadError::Invalid(_))));

        let config = Config::default();
        let contents = postcard::to_extend(&config, HEADER.to_vec()).unwrap();
        let mut replacement = NamedTempFile::new_in(dir.path()).unwrap();
        replacement.write_all(&contents).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"unrecognized format");
        replace_invalid(replacement, &path).unwrap();
        assert!(load_from(&path).unwrap().unwrap() == config);

        let replacement = NamedTempFile::new_in(dir.path()).unwrap();
        assert_eq!(
            replace_invalid(replacement, &path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&path).unwrap(), contents);
    }

    #[test]
    fn recovery_refuses_a_path_with_a_read_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.bin");
        fs::create_dir(&path).unwrap();
        assert!(matches!(load_from(&path), Err(LoadError::Read(_))));

        let replacement = NamedTempFile::new_in(dir.path()).unwrap();
        assert!(replace_invalid(replacement, &path).is_err());
        assert!(path.is_dir());
    }

    #[test]
    fn short_legacy_intervals_load_at_the_new_minimum() {
        for (seconds, loaded) in
            [(0, 0), (1, 10), (9, 10), (10, 10), (3600, 3600)]
        {
            let config = Config {
                reconnect_interval_seconds: seconds,
                ..Default::default()
            };
            assert_eq!(validate(&config).is_ok(), seconds == loaded);
            let bytes = postcard::to_extend(&config, HEADER.to_vec()).unwrap();
            assert_eq!(
                decode(&bytes).unwrap().reconnect_interval_seconds,
                loaded
            );
        }
    }
}
