use anyhow::{Context as _, Result, ensure};
use hmac::{Hmac, KeyInit as _, Mac as _};
use md5::{Digest as _, Md5};
use reqwest::{RequestBuilder, Response};
use serde::de::DeserializeOwned;
use sha1::Sha1;

pub(super) async fn response_text(response: Response) -> Result<String> {
    let status = response.status();
    ensure!(status.is_success(), "教工区网关返回 HTTP {status}");
    Ok(response.text().await.map_err(reqwest::Error::without_url)?)
}

pub(super) async fn request_jsonp<T: DeserializeOwned>(
    request: RequestBuilder,
) -> Result<T> {
    const CALLBACK: &str = "callback";
    let response = request
        .query(&[("callback", CALLBACK)])
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    let body = response_text(response).await?;
    let body = body.trim().trim_start_matches('\u{feff}').trim();
    let json = if body.starts_with('{') {
        body
    } else {
        body.trim_end_matches(';')
            .trim_end()
            .strip_prefix(CALLBACK)
            .and_then(|rest| rest.trim_start().strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
            .context("教工区网关未返回预期的 JSONP 回调")?
    };
    serde_json::from_str(json).context("无法解析教工区网关响应")
}

pub fn hmac_md5_hex(password: &str, challenge: &str) -> Result<String> {
    type HmacMd5 = Hmac<Md5>;

    let mut mac = HmacMd5::new_from_slice(challenge.as_bytes())
        .context("HMAC 密钥无效")?;

    mac.update(password.as_bytes());

    Ok(hex(mac.finalize().into_bytes().as_slice()))
}

#[must_use]
pub fn xencode(content: &[u8], key: &[u8]) -> Vec<u8> {
    if content.is_empty() {
        return Vec::new();
    }

    let mut v = sencode(content, true);
    let mut k = sencode(key, false);

    while k.len() < 4 {
        k.push(0);
    }

    let n = v.len() - 1;

    let mut z = v[n];

    // 0x86014019 | 0x183639a0
    const DELTA: u32 = 0x9E37_79B9;

    let mut sum = 0u32;
    let rounds = 6 + 52 / (n as u32 + 1);

    for _ in 0..rounds {
        sum = sum.wrapping_add(DELTA);

        let e = ((sum >> 2) & 3) as usize;
        for p in 0..v.len() {
            // The last word uses the first word already updated in this round.
            let y = v[(p + 1) % v.len()];
            let left = (z >> 5) ^ (y << 2);
            let right = (y >> 3) ^ (z << 4) ^ (sum ^ y);
            let mixed =
                left.wrapping_add(right).wrapping_add(k[(p & 3) ^ e] ^ z);
            v[p] = v[p].wrapping_add(mixed);
            z = v[p];
        }
    }

    lencode(&v)
}

#[must_use]
pub fn sencode(bytes: &[u8], include_len: bool) -> Vec<u32> {
    let mut out =
        Vec::with_capacity(bytes.len().div_ceil(4) + usize::from(include_len));

    for chunk in bytes.chunks(4) {
        let mut value = 0u32;

        for (i, &byte) in chunk.iter().enumerate() {
            value |= (byte as u32) << (i * 8);
        }

        out.push(value);
    }

    if include_len {
        out.push(bytes.len() as u32);
    }

    out
}

#[must_use]
pub fn lencode(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);

    for &value in values {
        out.extend_from_slice(&[
            value as u8,
            (value >> 8) as u8,
            (value >> 16) as u8,
            (value >> 24) as u8,
        ]);
    }

    out
}

#[must_use]
pub fn sha1_hex(data: &[u8]) -> String {
    let digest = Sha1::digest(data);
    hex(digest.as_slice())
}

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";

    let mut out = String::with_capacity(bytes.len() * 2);

    for &byte in bytes {
        out.push(TABLE[(byte >> 4) as usize] as char);
        out.push(TABLE[(byte & 0x0f) as usize] as char);
    }

    out
}
