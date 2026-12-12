use std::{
    fs,
    io::{self, Write},
    num::NonZeroU32,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const HEADER: &[u8] = b"SZUNC CONFIG FILE\nPLEASE DO NOT OPEN IT DIRECTLY\n";

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub(crate) struct Config {
    pub drcom: DrComConfig,
    pub close_behavior: CloseBehavior,
    pub reconnect: ReconnectConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DrComConfig {
    pub enhanced_security: bool,
    pub device_type: DrComDeviceType,
    pub authentication: DrComAuthentication,
}

impl Default for DrComConfig {
    fn default() -> Self {
        Self {
            enhanced_security: true,
            device_type: DrComDeviceType::default(),
            authentication: DrComAuthentication::default(),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub(crate) enum DrComDeviceType {
    #[default]
    NonMobile,
    Mobile,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub(crate) enum DrComAuthentication {
    #[default]
    Standard,
    Seamless,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
pub(crate) enum CloseBehavior {
    Quit,
    #[default]
    HideToTray,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReconnectConfig {
    pub interval: ReconnectInterval,
    pub network_events: bool,
    pub power_events: bool,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            interval: ReconnectInterval::default(),
            network_events: true,
            power_events: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i32", into = "i32")]
pub(crate) struct ReconnectInterval(Option<NonZeroU32>);

impl ReconnectInterval {
    pub(crate) const MIN_SECONDS: i32 = 10;
    pub(crate) const MAX_SECONDS: i32 = 3600;
    pub(crate) const DISABLED: Self = Self(None);

    pub(crate) fn duration(self) -> Option<Duration> {
        self.0
            .map(|seconds| Duration::from_secs(u64::from(seconds.get())))
    }
}

impl Default for ReconnectInterval {
    fn default() -> Self {
        Self(NonZeroU32::new(60))
    }
}

impl TryFrom<i32> for ReconnectInterval {
    type Error = io::Error;

    fn try_from(seconds: i32) -> io::Result<Self> {
        match seconds {
            0 => Ok(Self::DISABLED),
            Self::MIN_SECONDS..=Self::MAX_SECONDS => {
                Ok(Self(NonZeroU32::new(seconds as u32)))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "重连间隔必须在 {} 到 {} 秒之间，0 表示关闭",
                    Self::MIN_SECONDS,
                    Self::MAX_SECONDS,
                ),
            )),
        }
    }
}

impl From<ReconnectInterval> for i32 {
    fn from(interval: ReconnectInterval) -> Self {
        interval.0.map_or(0, |seconds| seconds.get() as i32)
    }
}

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

impl LoadError {
    pub(crate) fn recoverable(&self) -> bool {
        matches!(self, Self::Invalid(_))
    }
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
    let (config, remaining) = postcard::take_from_bytes::<Config>(data)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !remaining.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "配置文件包含多余数据",
        ));
    }
    Ok(config)
}

// Prepare the whole file in the destination directory before replacing an
// existing config.
pub(crate) fn prepare(config: &Config) -> io::Result<NamedTempFile> {
    let bytes = postcard::to_allocvec(config).map_err(io::Error::other)?;
    #[cfg(target_os = "macos")]
    std::fs::create_dir_all(crate::working_dir())?;
    let mut file = NamedTempFile::new_in(crate::working_dir())?;
    file.write_all(HEADER)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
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
    fn reconnect_intervals_use_the_same_validation_for_editing_and_loading() {
        for seconds in [-1_i32, 0, 1, 9, 10, 3600, 3601] {
            let bytes = postcard::to_allocvec(&seconds).unwrap();
            let valid = matches!(seconds, 0 | 10..=3600);
            assert_eq!(ReconnectInterval::try_from(seconds).is_ok(), valid);
            let decoded = postcard::from_bytes::<ReconnectInterval>(&bytes);
            assert_eq!(decoded.is_ok(), valid);
            if let Ok(interval) = decoded {
                assert_eq!(i32::from(interval), seconds);
            }
        }
    }
}
