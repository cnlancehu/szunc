//! Framed requests shared by Windows named pipes and Unix sockets.

use std::{io, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

use super::{
    Handlers, RESPONSE_TIMEOUT, Reply, Request,
    protocol::{self, MAX_FRAME},
};

const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn serve(
    mut client: impl AsyncRead + AsyncWrite + Unpin,
    handlers: Handlers,
) -> io::Result<()> {
    let bytes = timeout(IO_TIMEOUT, read_frame(&mut client)).await??;
    let reply = handlers.dispatch(protocol::decode_request(&bytes)?).await;
    let bytes = protocol::encode_reply(&reply)?;
    timeout(IO_TIMEOUT, write_frame(&mut client, &bytes)).await??;

    // Closing the Windows server end can discard bytes the client hasn't read.
    // The client closes its end after reading the complete reply.
    match timeout(IO_TIMEOUT, client.read_u8()).await? {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected data after IPC request",
        )),
    }
}

pub(super) async fn request(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    request: Request,
) -> io::Result<Reply> {
    let bytes = protocol::encode_request(&request)?;
    timeout(IO_TIMEOUT, write_frame(&mut stream, &bytes)).await??;
    let bytes = timeout(RESPONSE_TIMEOUT, read_frame(&mut stream)).await??;
    protocol::decode_reply(&bytes)
}

async fn read_frame(
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<Vec<u8>> {
    let len = stream.read_u32().await? as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame is too large",
        ));
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(bytes).await
}

#[cfg(test)]
mod tests {
    use tokio::{io::duplex, sync::watch};

    use super::{super::Server, *};

    #[tokio::test]
    async fn routes_framed_requests_and_returns_errors() {
        let (_stop, stopping) = watch::channel(false);
        let handlers = Server::new()
            .route("execute", |_| async { Ok(b"executed".to_vec()) })
            .route("test.echo", |payload| async { Ok(payload) })
            .into_handlers(stopping);
        for (message, expected) in [
            (
                Request::new("execute", Vec::new()),
                Ok(b"executed".to_vec()),
            ),
            (Request::new("test.echo", vec![0xff]), Ok(vec![0xff])),
            (
                Request::new("missing", Vec::new()),
                Err("未知请求：missing".into()),
            ),
        ] {
            let (client, server) = duplex(128);
            let task = tokio::spawn(serve(server, handlers.clone()));
            assert_eq!(request(client, message).await.unwrap(), expected);
            task.await.unwrap().unwrap();
        }
    }
}
