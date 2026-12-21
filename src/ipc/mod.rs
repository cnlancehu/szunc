//! Local request routing and primary-instance ownership.

use std::io;

mod listener;
mod protocol;
mod server;
mod stream;

#[cfg(unix)]
#[path = "unix.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

use protocol::Request;
pub(crate) use protocol::{Method, Reply};
use server::Handlers;
pub(crate) use server::{PrimaryInstance, STOPPING, Server};

/// Send a request to the primary instance. The inner result is the route's reply.
pub(crate) async fn request(
    method: Method,
    payload: impl Into<Vec<u8>>,
) -> io::Result<Reply> {
    platform::request(Request::new(method, payload.into())).await
}

#[cfg(test)]
impl Server {
    /// Exercise both IPC deadlines without opening a platform endpoint.
    pub(crate) async fn request_in_memory(self, method: Method) -> Reply {
        let (_stop, stopping) = tokio::sync::watch::channel(false);
        let (client, server) = tokio::io::duplex(128);
        let handlers = self.into_handlers(stopping);
        let (served, reply) = tokio::join!(
            stream::serve(server, handlers),
            stream::request(client, Request::new(method, Vec::new())),
        );
        served.unwrap();
        reply.unwrap()
    }
}
