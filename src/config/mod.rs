use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
};

use tempfile::NamedTempFile;

pub use crate::ui::Config;

const HEADER: &[u8] = b"SZUNC CONFIG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";
const MIN_RECONNECT_INTERVAL_SECONDS: i32 = 10;
const MAX_RECONNECT_INTERVAL_SECONDS: i32 = 3600;

pub(crate) fn path() -> PathBuf {
    crate::working_dir().join("config.bin")
}

pub(crate) fn load() -> io::Result<Option<Config>> {
    let bytes = match fs::read(path()) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    decode(&bytes).map(Some)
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
