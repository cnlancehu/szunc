use std::ffi::OsString;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    Window,
    Hidden,
    Execute,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Run(LaunchMode),
    Help,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ArgumentError {
    #[error("Unrecognized argument {0:?}")]
    Unknown(OsString),
    #[error("SZUNC accepts at most one argument")]
    TooMany,
}

#[cfg(windows)]
pub mod windows_println;

#[macro_export]
macro_rules! lprintln {
    () => {{
        #[cfg(windows)]
        {
            $crate::cli::windows_println::println(format_args!(""));
        }

        #[cfg(not(windows))]
        {
            ::std::println!("");
        }
    }};

    ($($arg:tt)*) => {{
        #[cfg(windows)]
        {
            $crate::cli::windows_println::println(format_args!($($arg)*));
        }

        #[cfg(not(windows))]
        {
            ::std::println!($($arg)*);
        }
    }};
}

pub(crate) fn parse(
    mut args: impl Iterator<Item = OsString>,
) -> Result<Command, ArgumentError> {
    let Some(arg) = args.next() else {
        return Ok(Command::Run(LaunchMode::Window));
    };
    if args.next().is_some() {
        return Err(ArgumentError::TooMany);
    }

    match arg.to_str() {
        Some("-h" | "--help" | "help") => Ok(Command::Help),
        Some("hidden") => Ok(Command::Run(LaunchMode::Hidden)),
        Some("execute") => Ok(Command::Run(LaunchMode::Execute)),
        _ => Err(ArgumentError::Unknown(arg)),
    }
}

pub(crate) fn print_help() {
    lprintln!("SZU Net Client v{}", crate::VERSION);
    lprintln!();
    lprintln!("Commands:");
    lprintln!(
        "  execute  Check the network and log in to the detected campus portal using saved credentials"
    );
    lprintln!("  hidden   Run with the UI hidden by default");
}
