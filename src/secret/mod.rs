//! One binary secret under [`crate::SECRET_IDENTIFIER`]. Calls are synchronous
//! and may prompt the user, so keep them off the UI thread.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

#[cfg(not(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "macos"
)))]
compile_error!("secret storage supports only Windows, Linux, and macOS");

pub type Result<T> = std::result::Result<T, Error>;

/// Native errors retain their original codes. No variant contains secret bytes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("校园网账号和密码不能为空")]
    EmptyCredentials,
    #[error("无法解析系统凭据：{0}")]
    Encoding(#[from] postcard::Error),
    #[cfg(target_os = "windows")]
    #[error("Windows 凭据管理器返回 HRESULT {}", .0.code())]
    Windows(#[from] windows::core::Error),
    #[cfg(target_os = "windows")]
    #[error(
        "凭据大小为 {size} 字节，超过 Windows 凭据管理器的 {limit} 字节上限"
    )]
    TooLarge { size: usize, limit: usize },

    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Keychain(#[from] security_framework::base::Error),

    #[cfg(target_os = "linux")]
    #[error("无法加载 libsecret：{0}")]
    Library(#[source] std::sync::Arc<libloading::Error>),
    #[cfg(target_os = "linux")]
    #[error("{domain} ({code}): {message}")]
    SecretService {
        domain: String,
        code: i32,
        message: String,
    },
    #[cfg(target_os = "linux")]
    #[error("凭据标识符包含 NUL 字节：{0}")]
    InvalidIdentifier(#[from] std::ffi::NulError),
    #[cfg(target_os = "linux")]
    #[error("libsecret 返回异常：{0}")]
    UnexpectedResponse(&'static str),
}

/// The account is stored only in the OS credential store, never in config.bin.
/// Deliberately does not implement Debug, to avoid logging credentials.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.username.zeroize();
        self.password.zeroize();
    }
}

impl Credentials {
    fn validate(&self) -> Result<()> {
        if self.username.trim().is_empty() || self.password.is_empty() {
            return Err(Error::EmptyCredentials);
        }
        Ok(())
    }
}

pub fn read() -> Result<Option<Credentials>> {
    let Some(bytes) = get()? else { return Ok(None) };
    let bytes = zeroize::Zeroizing::new(bytes);
    let (credentials, remaining) =
        postcard::take_from_bytes::<Credentials>(&bytes)?;
    if !remaining.is_empty() {
        return Err(Error::Encoding(postcard::Error::DeserializeBadEncoding));
    }
    credentials.validate()?;
    Ok(Some(credentials))
}

pub fn write(credentials: &Credentials) -> Result<()> {
    credentials.validate()?;
    let bytes = zeroize::Zeroizing::new(postcard::to_allocvec(credentials)?);
    set(&bytes)
}

/// Store or replace the binary value, including an empty slice.
/// Windows Credential Manager limits the value to 2,560 bytes.
pub fn set(value: &[u8]) -> Result<()> {
    platform::set(value)
}

/// Read the binary value. `None` means the entry does not exist.
pub fn get() -> Result<Option<Vec<u8>>> {
    platform::get()
}

/// Remove the entry and return its previous value, or `None` if absent.
/// Reading and deleting are separate OS calls, not an atomic operation with
/// respect to concurrent writers. A delete failure returns the native error.
pub fn remove() -> Result<Option<Vec<u8>>> {
    let mut value = zeroize::Zeroizing::new(get()?);
    if value.is_some() && platform::remove()? {
        Ok(value.take())
    } else {
        Ok(None)
    }
}
