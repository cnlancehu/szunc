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

pub(crate) use protocol::Reply;
use protocol::{RESPONSE_TIMEOUT, Request};
use server::Handlers;
pub(crate) use server::{PrimaryInstance, Server};

pub(crate) const ACTIVATE: &str = "activate";

/// Send a request to the primary instance. The inner result is the route's reply.
pub(crate) async fn request(
    method: &str,
    payload: impl Into<Vec<u8>>,
) -> io::Result<Reply> {
    platform::request(Request::new(method, payload.into())).await
}
