use std::{
    collections::HashMap, future::Future, io, pin::Pin, sync::Arc,
    time::Duration,
};

use tokio::{sync::watch, time::timeout};

use super::{Reply, Request, platform};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STOPPING: &str = "主进程正在退出";

type ReplyFuture = Pin<Box<dyn Future<Output = Reply> + Send>>;
type Route = Box<dyn Fn(Vec<u8>) -> ReplyFuture + Send + Sync>;

#[derive(Default)]
pub(crate) struct Server {
    routes: HashMap<&'static str, Route>,
}

impl Server {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn route<F>(
        mut self,
        method: &'static str,
        handler: impl Fn(Vec<u8>) -> F + Send + Sync + 'static,
    ) -> Self
    where
        F: Future<Output = Reply> + Send + 'static,
    {
        self.routes.insert(
            method,
            Box::new(move |payload| Box::pin(handler(payload))),
        );
        self
    }

    /// Start serving on the local endpoint. Returns `None` if it is already owned.
    pub(crate) async fn listen(self) -> io::Result<Option<PrimaryInstance>> {
        let (stopping, stopped) = watch::channel(false);
        let guard =
            platform::try_start_primary(self.into_handlers(stopped)).await?;
        Ok(guard.map(|guard| PrimaryInstance { guard, stopping }))
    }

    pub(super) fn into_handlers(
        self,
        stopping: watch::Receiver<bool>,
    ) -> Handlers {
        Handlers {
            routes: Arc::new(self.routes),
            stopping,
        }
    }
}

#[derive(Clone)]
pub(super) struct Handlers {
    routes: Arc<HashMap<&'static str, Route>>,
    pub(super) stopping: watch::Receiver<bool>,
}

impl Handlers {
    pub(super) async fn dispatch(&self, request: Request) -> Reply {
        let mut stopping = self.stopping.clone();
        tokio::select! {
            biased;
            _ = stopping.wait_for(|stopping| *stopping) => Err(STOPPING.into()),
            response = timeout(REQUEST_TIMEOUT, self.handle(request)) => {
                response.unwrap_or_else(|_| Err("进程间请求超时".into()))
            }
        }
    }

    async fn handle(&self, request: Request) -> Reply {
        let route = self
            .routes
            .get(request.method.as_str())
            .ok_or_else(|| format!("未知请求：{}", request.method))?;
        route(request.payload).await
    }
}

/// Keep this guard alive through the last access to shared configuration.
pub(crate) struct PrimaryInstance {
    guard: platform::Guard,
    stopping: watch::Sender<bool>,
}

impl PrimaryInstance {
    pub(crate) async fn finish_requests(&mut self) {
        self.stopping.send_replace(true);
        self.guard.finish_requests().await;
    }
}
