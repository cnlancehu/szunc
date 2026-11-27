#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod app;
pub mod cli;
pub mod config;
pub mod ipc;
pub mod logging;
pub mod networking;
pub mod secret;
pub mod ui;
pub mod update;

#[cfg(any(windows, target_os = "macos"))]
pub mod service;

pub const GIT_REV: &str = env!("GIT_REV");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const IDENTIFIER: &str = "hk.lance.szunc";
pub const SECRET_IDENTIFIER: &str = "hk.lance.szunc.secret";

pub const NAME: &str = "SZU Net Client";
pub const NAME_SHORT: &str = "SZUNC";
pub const AUTOSTART_TASK_NAME: &str = "SZU Net Client Auto Start";

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    sync::LazyLock,
};

pub fn exe_path() -> &'static Path {
    static PATH: LazyLock<PathBuf> = LazyLock::new(|| {
        std::env::current_exe().expect("Failed to get current executable path")
    });

    PATH.as_path()
}

#[cfg(target_os = "macos")]
pub(crate) fn in_app_bundle() -> bool {
    objc2_foundation::NSBundle::mainBundle()
        .bundlePath()
        .pathExtension()
        .isEqualToString(objc2_foundation::ns_string!("app"))
}

/// Writable directory for config.bin and log.bin.
pub fn working_dir() -> &'static Path {
    static PATH: LazyLock<PathBuf> = LazyLock::new(|| {
        #[cfg(target_os = "macos")]
        if in_app_bundle() {
            return PathBuf::from(
                objc2_foundation::NSHomeDirectory().to_string(),
            )
            .join("Library/Application Support")
            .join(IDENTIFIER);
        }
        exe_path()
            .parent()
            .expect("Executable path has no parent directory")
            .to_path_buf()
    });

    PATH.as_path()
}

pub(crate) enum ExitReason {
    Quit,
    Failure,
    Update(PathBuf),
}

fn main() -> ExitCode {
    let mode = match cli::parse(std::env::args_os().skip(1)) {
        Ok(cli::Command::Run(mode)) => mode,
        Ok(cli::Command::Help) => {
            cli::print_help();
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            lprintln!("SZUNC: {error}\nTry `--help` for more information");
            return ExitCode::from(2);
        }
    };
    match app::run(mode).and_then(|reason| match reason {
        ExitReason::Quit => Ok(ExitCode::SUCCESS),
        ExitReason::Failure => Ok(ExitCode::FAILURE),
        ExitReason::Update(path) => {
            update::restart(&path).map(|()| ExitCode::SUCCESS)
        }
    }) {
        Ok(code) => code,
        Err(error) => {
            lprintln!("SZUNC: {error:#}");
            ExitCode::FAILURE
        }
    }
}
