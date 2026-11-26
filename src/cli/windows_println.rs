use std::sync::OnceLock;

use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::WriteFile,
    System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleMode, GetStdHandle,
        STD_OUTPUT_HANDLE, WriteConsoleW,
    },
};

#[derive(Clone, Copy)]
pub enum OutputKind {
    Console,
    File,
}

pub struct Output {
    handle: usize,
    kind: OutputKind,
}

pub static OUTPUT: OnceLock<Option<Output>> = OnceLock::new();

fn output() -> Option<&'static Output> {
    OUTPUT
        .get_or_init(|| unsafe {
            let handle = match GetStdHandle(STD_OUTPUT_HANDLE) {
                Ok(handle) if !handle.is_invalid() => handle,
                _ => {
                    AttachConsole(ATTACH_PARENT_PROCESS).ok()?;
                    let handle = GetStdHandle(STD_OUTPUT_HANDLE).ok()?;
                    if handle.is_invalid() {
                        return None;
                    }
                    handle
                }
            };

            let mut mode = Default::default();
            let kind = if GetConsoleMode(handle, &mut mode).is_ok() {
                OutputKind::Console
            } else {
                OutputKind::File
            };

            Some(Output {
                handle: handle.0 as usize,
                kind,
            })
        })
        .as_ref()
}

/// We have to do this because Windows won't display the `println!` result when
/// `windows_subsystem = "windows"`
pub fn println(args: std::fmt::Arguments<'_>) {
    let Some(output) = output() else {
        return;
    };

    let handle = HANDLE(output.handle as *mut _);
    let mut text = args.to_string();

    match output.kind {
        OutputKind::Console => {
            let text: Vec<u16> = text
                .encode_utf16()
                .chain(['\r' as u16, '\n' as u16])
                .collect();
            let mut remaining = text.as_slice();

            while !remaining.is_empty() {
                let count = remaining.len().min(u32::MAX as usize);
                let mut written = 0;
                let succeeded = unsafe {
                    WriteConsoleW(
                        handle,
                        &remaining[..count],
                        Some(&mut written),
                        None,
                    )
                };

                if succeeded.is_err() || written == 0 {
                    break;
                }

                remaining = &remaining[written as usize..];
            }
        }
        OutputKind::File => {
            // pipe / file / CI
            text.push('\n');
            let mut remaining = text.as_bytes();

            while !remaining.is_empty() {
                let count = remaining.len().min(u32::MAX as usize);
                let mut written = 0;
                let succeeded = unsafe {
                    WriteFile(
                        handle,
                        Some(&remaining[..count]),
                        Some(&mut written),
                        None,
                    )
                };

                if succeeded.is_err() || written == 0 {
                    break;
                }

                remaining = &remaining[written as usize..];
            }
        }
    }
}
