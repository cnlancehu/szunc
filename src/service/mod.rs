//! System-specific services

#[cfg_attr(windows, path = "windows/mod.rs")]
#[cfg_attr(target_os = "macos", path = "macos/mod.rs")]
mod platform;

#[cfg(windows)]
pub(crate) use platform::captive_portal;
pub use platform::{auto_start, network_watcher, power_watcher};
