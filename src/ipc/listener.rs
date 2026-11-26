use std::{io, time::Duration};

use tokio::{
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

use super::{Handlers, platform, stream};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_CLIENTS: usize = 32;

pub(super) struct Listener {
    task: Option<JoinHandle<()>>,
}

impl Listener {
    pub(super) fn start(
        server: platform::Socket,
        handlers: Handlers,
        bind: impl Fn() -> io::Result<platform::Socket> + Send + Sync + 'static,
    ) -> Self {
        let task = tokio::spawn(run(server, handlers, bind));
        Self { task: Some(task) }
    }

    pub(super) async fn finish(&mut self) {
        if let Some(task) = &mut self.task {
            let _ = task.await;
            self.task = None;
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn run(
    mut server: platform::Socket,
    handlers: Handlers,
    bind: impl Fn() -> io::Result<platform::Socket>,
) {
    let mut stopping = handlers.stopping.clone();
    while let Err(error) =
        accept_clients(server, &handlers, &mut stopping).await
    {
        crate::logging::error!(
            "IPC Listener",
            "进程间监听失败，将重新绑定：{error}"
        );
        server = tokio::select! {
            biased;
            _ = stopping.wait_for(|stopping| *stopping) => return,
            server = reopen(&bind) => server,
        };
        crate::logging::info!("IPC Listener", "已恢复进程间监听");
    }
}

async fn accept_clients(
    mut server: platform::Socket,
    handlers: &Handlers,
    stopping: &mut watch::Receiver<bool>,
) -> io::Result<()> {
    let mut clients = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            _ = stopping.wait_for(|stopping| *stopping) => break Ok(()),
            Some(_) = clients.join_next(), if !clients.is_empty() => {},
            client = platform::accept(&mut server), if clients.len() < MAX_CLIENTS => match client {
                Ok(client) => { clients.spawn(stream::serve(client, handlers.clone())); }
                Err(error) => break Err(error),
            },
        }
    };
    drop(server);
    if timeout(DRAIN_TIMEOUT, async {
        while clients.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        clients.shutdown().await;
    }
    result
}

async fn reopen(
    bind: &impl Fn() -> io::Result<platform::Socket>,
) -> platform::Socket {
    let mut delay = RETRY_DELAY;
    loop {
        sleep(delay).await;
        match bind() {
            Ok(server) => return server,
            Err(error) if delay == RETRY_DELAY => {
                crate::logging::error!(
                    "IPC Listener",
                    "进程间监听仍不可用：{error}"
                );
            }
            Err(_) => {}
        }
        delay = (delay * 2).min(MAX_RETRY_DELAY);
    }
}
