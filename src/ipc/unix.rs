use std::{
    fs::{self, DirBuilder, OpenOptions, TryLockError},
    io,
    os::unix::fs::{
        DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::{
    net::{UnixListener, UnixStream},
    time::{Instant, sleep},
};

use super::{Handlers, Reply, Request, listener::Listener, stream};

pub(super) type Socket = UnixListener;

pub(super) struct Guard {
    listener: Listener,
    _lock: Arc<fs::File>,
}

impl Guard {
    pub(super) async fn finish_requests(&mut self) {
        self.listener.finish().await;
    }
}

fn effective_uid() -> libc::uid_t {
    // SAFETY: geteuid has no arguments and does not access Rust memory.
    unsafe { libc::geteuid() }
}

fn socket_path() -> io::Result<PathBuf> {
    let uid = effective_uid();
    // GUI and CLI launches of this user must use the same lock, independently
    // of their login session and environment.
    let directory = PathBuf::from(format!("/tmp/{}-{uid}", crate::IDENTIFIER));
    match DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    check_private_directory(&directory, uid)?;
    Ok(directory.join("ipc.sock"))
}

fn check_private_directory(path: &Path, uid: libc::uid_t) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid() != uid
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("IPC 目录不属于当前用户或权限不安全：{}", path.display()),
        ));
    }
    Ok(())
}

pub(super) async fn try_start_primary(
    handlers: Handlers,
) -> io::Result<Option<Guard>> {
    start_primary(socket_path()?, handlers)
}

fn start_primary(
    socket: PathBuf,
    handlers: Handlers,
) -> io::Result<Option<Guard>> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(socket.with_extension("lock"))?;
    let metadata = lock.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != effective_uid()
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "IPC 锁文件不属于当前用户或权限不安全",
        ));
    }
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let lock = Arc::new(lock);
    let listener_lock = lock.clone();
    let open = move || bind(&socket, &listener_lock);
    let listener = Listener::start(open()?, handlers, open);
    Ok(Some(Guard {
        listener,
        _lock: lock,
    }))
}

fn bind(socket: &Path, _lock: &fs::File) -> io::Result<Socket> {
    // Only the lock owner may remove a stale socket. Never unlink the lock
    // file: concurrent launches must all lock the same inode, including
    // after a crash.
    match fs::remove_file(socket) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub(super) async fn accept(listener: &mut Socket) -> io::Result<UnixStream> {
    loop {
        let (stream, _) = listener.accept().await?;
        if stream
            .peer_cred()
            .is_ok_and(|cred| cred.uid() == effective_uid())
        {
            return Ok(stream);
        }
    }
}

async fn connect(socket: &Path) -> io::Result<UnixStream> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(socket).await {
            Ok(stream) if stream.peer_cred()?.uid() == effective_uid() => {
                return Ok(stream);
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPC 套接字属于其他用户",
                ));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                sleep(Duration::from_millis(10)).await
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) async fn request(message: Request) -> io::Result<Reply> {
    stream::request(connect(&socket_path()?).await?, message).await
}

#[cfg(test)]
mod tests {
    use tokio::sync::watch;

    use super::{
        super::{Method, Server},
        *,
    };

    #[tokio::test]
    async fn unix_listener_keeps_ownership_after_draining_and_recovers_stale_socket()
     {
        let directory = tempfile::tempdir_in("/tmp").unwrap();
        let socket = directory.path().join("ipc.sock");
        let (stop, stopping) = watch::channel(false);
        let handlers = Server::new()
            .route(Method::Execute, |data| async { Ok(data) })
            .into_handlers(stopping);

        let mut guard = start_primary(socket.clone(), handlers.clone())
            .unwrap()
            .unwrap();
        assert!(
            start_primary(socket.clone(), handlers.clone())
                .unwrap()
                .is_none()
        );
        let reply = stream::request(
            connect(&socket).await.unwrap(),
            Request::new(Method::Execute, vec![42]),
        )
        .await
        .unwrap();
        assert_eq!(reply, Ok(vec![42]));
        stop.send_replace(true);
        guard.finish_requests().await;
        assert!(start_primary(socket.clone(), handlers).unwrap().is_none());
        drop(guard);

        let (stop, stopping) = watch::channel(false);
        let handlers = Server::new().into_handlers(stopping);
        let mut restarted = start_primary(socket, handlers).unwrap().unwrap();
        stop.send_replace(true);
        restarted.finish_requests().await;
    }
}
