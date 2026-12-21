//! Request and reply envelopes for the local IPC protocol.

use std::{io, time::Duration};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_repr::{Deserialize_repr, Serialize_repr};

pub(super) const MAX_FRAME: usize = 8 * 1024 * 1024;

/// The discriminants are part of the wire format.
#[derive(
    Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize_repr, Deserialize_repr,
)]
#[repr(u8)]
pub(crate) enum Method {
    Execute = 1,
    Activate = 2,
}

impl Method {
    pub(super) fn request_timeout(self) -> Duration {
        match self {
            // Leave time for a replacement check when the route changes.
            Self::Execute => Duration::from_secs(60),
            Self::Activate => Duration::from_secs(30),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Request {
    pub(super) method: Method,
    pub(super) payload: Vec<u8>,
}

pub(crate) type Reply = Result<Vec<u8>, String>;

impl Request {
    pub(super) fn new(method: Method, payload: Vec<u8>) -> Self {
        Self { method, payload }
    }
}

pub(super) fn encode_request(request: &Request) -> io::Result<Vec<u8>> {
    if request.payload.len() > MAX_FRAME {
        return Err(invalid("IPC payload is too large"));
    }
    encode(request)
}

pub(super) fn decode_request(bytes: &[u8]) -> io::Result<Request> {
    decode(bytes)
}

pub(super) fn encode_reply(reply: &Reply) -> io::Result<Vec<u8>> {
    let size = match reply {
        Ok(bytes) => bytes.len(),
        Err(message) => message.len(),
    };
    if size >= MAX_FRAME {
        return encode(&Reply::Err("IPC response is too large".into()));
    }
    match encode(reply) {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            encode(&Reply::Err("IPC response is too large".into()))
        }
        result => result,
    }
}

pub(super) fn decode_reply(bytes: &[u8]) -> io::Result<Reply> {
    decode(bytes)
}

fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let bytes = postcard::to_allocvec(value).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME {
        return Err(invalid("IPC frame is too large"));
    }
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    if bytes.len() > MAX_FRAME {
        return Err(invalid("IPC frame is too large"));
    }
    let (value, rest) = postcard::take_from_bytes(bytes).map_err(invalid)?;
    if !rest.is_empty() {
        return Err(invalid("unexpected trailing bytes in IPC frame"));
    }
    Ok(value)
}

fn invalid(
    error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_replies_round_trip_binary_payloads() {
        let payload = vec![0, 0xff, 1, 0];
        for (method, id) in [(Method::Execute, 1), (Method::Activate, 2)] {
            let encoded =
                encode_request(&Request::new(method, payload.clone())).unwrap();
            assert_eq!(encoded, [id, 4, 0, 0xff, 1, 0]);
            let decoded = decode_request(&encoded).unwrap();
            assert_eq!(decoded.method, method);
            assert_eq!(decoded.payload, payload);
        }

        let reply = Ok(payload);
        assert_eq!(
            decode_reply(&encode_reply(&reply).unwrap()).unwrap(),
            reply
        );
    }

    #[test]
    fn rejects_invalid_methods_and_trailing_data() {
        for frame in [&[0xff, 0][..], &[1, 0, 0][..]] {
            assert!(
                matches!(decode_request(frame), Err(error) if error.kind() == io::ErrorKind::InvalidData)
            );
        }
    }
}
