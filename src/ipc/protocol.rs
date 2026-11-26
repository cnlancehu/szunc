//! Request and reply envelopes for the local IPC protocol.

use std::{io, time::Duration};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) const MAX_FRAME: usize = 8 * 1024 * 1024;
pub(super) const RESPONSE_TIMEOUT: Duration = Duration::from_secs(35);
const VERSION: u8 = 1;
const MAX_METHOD: usize = 128;

#[derive(Serialize, Deserialize)]
pub(super) struct Request {
    pub(super) method: String,
    pub(super) payload: Vec<u8>,
}

pub(crate) type Reply = Result<Vec<u8>, String>;

impl Request {
    pub(super) fn new(method: &str, payload: Vec<u8>) -> Self {
        Self {
            method: method.into(),
            payload,
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.method.is_empty()
            || self.method.len() > MAX_METHOD
            || !self.method.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'.' | b'-' | b'_')
            })
        {
            return Err(invalid("invalid IPC method name"));
        }
        Ok(())
    }
}

pub(super) fn encode_request(request: &Request) -> io::Result<Vec<u8>> {
    request.validate()?;
    if request.payload.len() > MAX_FRAME {
        return Err(invalid("IPC payload is too large"));
    }
    encode(request)
}

pub(super) fn decode_request(bytes: &[u8]) -> io::Result<Request> {
    let request: Request = decode(bytes)?;
    request.validate()?;
    Ok(request)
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
    let mut bytes = vec![VERSION];
    bytes = postcard::to_extend(value, bytes).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME {
        return Err(invalid("IPC frame is too large"));
    }
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    if bytes.len() > MAX_FRAME {
        return Err(invalid("IPC frame is too large"));
    }
    let Some((&VERSION, body)) = bytes.split_first() else {
        return Err(invalid("unsupported IPC protocol version"));
    };
    let (value, rest) = postcard::take_from_bytes(body).map_err(invalid)?;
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
        let request = Request::new("test.echo", payload.clone());
        let decoded =
            decode_request(&encode_request(&request).unwrap()).unwrap();
        assert_eq!(decoded.method, request.method);
        assert_eq!(decoded.payload, payload);

        let reply = Ok(payload);
        assert_eq!(
            decode_reply(&encode_reply(&reply).unwrap()).unwrap(),
            reply
        );
    }

    #[test]
    fn rejects_unknown_versions_invalid_methods_and_trailing_data() {
        let mut encoded =
            encode_request(&Request::new("test", Vec::new())).unwrap();
        let mut incorrect_version = encoded.clone();
        incorrect_version[0] = VERSION + 1;
        assert!(decode_request(&incorrect_version).is_err());
        encoded.push(0);
        assert!(decode_request(&encoded).is_err());
        assert!(
            encode_request(&Request::new("not a method", Vec::new())).is_err()
        );
    }
}
