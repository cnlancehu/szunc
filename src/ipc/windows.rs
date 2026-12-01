use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Duration,
};

use tokio::{
    net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    },
    time::{Instant, sleep},
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, ERROR_PIPE_BUSY, GetLastError, HANDLE,
        },
        System::{Pipes::GetNamedPipeServerProcessId, Threading::CreateMutexW},
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    },
    core::PCWSTR,
};

use super::{Handlers, Method, Reply, Request, listener::Listener, stream};

pub(super) type Socket = NamedPipeServer;

pub(super) struct Guard {
    _mutex: OwnedHandle,
    listener: Listener,
}

impl Guard {
    pub(super) async fn finish_requests(&mut self) {
        self.listener.finish().await;
    }
}

fn pipe_name() -> String {
    format!(r"\\.\pipe\{}", crate::IDENTIFIER)
}

pub(super) async fn try_start_primary(
    handlers: Handlers,
) -> io::Result<Option<Guard>> {
    let name: Vec<u16> =
        crate::IDENTIFIER.encode_utf16().chain(Some(0)).collect();
    // SAFETY: name is NUL-terminated; the returned handle is owned below.
    let raw = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
        .map_err(native_error)?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    if already_exists {
        return Ok(None);
    }
    Ok(Some(Guard {
        _mutex: mutex,
        listener: Listener::start(bind()?, handlers, bind),
    }))
}

fn bind() -> io::Result<Socket> {
    ServerOptions::new()
        .first_pipe_instance(true)
        .create(pipe_name())
}

pub(super) async fn accept(server: &mut Socket) -> io::Result<NamedPipeServer> {
    server.connect().await?;
    let next = ServerOptions::new().create(pipe_name())?;
    Ok(std::mem::replace(server, next))
}

async fn connect() -> io::Result<NamedPipeClient> {
    let pipe = pipe_name();
    // The mutex can exist before the first process has created its pipe.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match ClientOptions::new().open(&pipe) {
            Ok(client) => return Ok(client),
            Err(error)
                if (error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error()
                        == Some(ERROR_PIPE_BUSY.0 as i32))
                    && Instant::now() < deadline =>
            {
                sleep(Duration::from_millis(10)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) async fn request(message: Request) -> io::Result<Reply> {
    let client = connect().await?;
    if message.method == Method::Activate {
        grant_foreground(&client)?;
    }
    stream::request(client, message).await
}

fn grant_foreground(client: &NamedPipeClient) -> io::Result<()> {
    // SAFETY: client owns the live pipe handle and pid is writable.
    unsafe {
        let mut pid = 0;
        GetNamedPipeServerProcessId(HANDLE(client.as_raw_handle()), &mut pid)
            .map_err(native_error)?;
        if let Err(error) = AllowSetForegroundWindow(pid) {
            crate::logging::warn!(
                "无法授权主进程激活前台窗口",
                details: error,
            );
        }
    }
    Ok(())
}

fn native_error(error: windows::core::Error) -> io::Error {
    // Preserve Win32 error kinds and raw_os_error instead of treating HRESULT
    // (which includes facility/severity bits) as a raw OS error code.
    let code = error.code().0 as u32;
    if code & 0xffff_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error)
    }
}
