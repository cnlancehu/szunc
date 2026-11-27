use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
};

use tempfile::NamedTempFile;

pub use crate::ui::Config;

const HEADER: &[u8] = b"SZUNC CONFIG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";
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
    let data = bytes.strip_prefix(HEADER).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "无法识别配置文件格式")
    })?;
    let (config, remaining) = postcard::take_from_bytes::<Config>(data)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !remaining.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "配置文件包含多余数据",
        ));
    }
    validate(&config)?;
    Ok(Some(config))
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
    if !(0..=MAX_RECONNECT_INTERVAL_SECONDS)
        .contains(&config.reconnect_interval_seconds)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "重连间隔必须在 0 到 {MAX_RECONNECT_INTERVAL_SECONDS} 秒之间"
            ),
        ));
    }
    Ok(())
}
