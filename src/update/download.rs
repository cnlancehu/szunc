mod progress;

use std::{ops::Range, time::Duration};

use anyhow::{Context, Result, ensure};
use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{
        ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG,
        HeaderValue, IF_RANGE, RANGE,
    },
};
use tokio::{
    sync::{Mutex, MutexGuard},
    time::sleep,
};

use self::progress::{DownloadProgress, ProgressCallback};
use super::verify::SIGNATURE_SIZE;
use crate::networking::public_client;

const ARTIFACT_LIMIT: usize = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const SMALL_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const BINARY_ACCEPT: &str = "application/octet-stream";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum DownloadError {
    #[error("服务器无法继续提供同一文件的剩余内容")]
    RangeRejected,
    #[error("传输提前结束")]
    Interrupted,
    #[error("响应内容过大")]
    BodyTooLarge,
}

pub(super) struct DownloadedAsset {
    content: Vec<u8>,
    pub(super) signature: [u8; SIGNATURE_SIZE],
    // Keep ownership through verification and staging as well.
    _guard: MutexGuard<'static, Option<PartialDownload>>,
}

impl DownloadedAsset {
    pub(super) fn content(&self) -> &[u8] {
        &self.content
    }
}

pub(super) async fn fetch_update(
    download_link: &str,
    signature_download_link: &str,
    on_progress: &mut ProgressCallback<'_>,
) -> Result<DownloadedAsset> {
    let mut cache = DOWNLOAD.try_lock().context("更新下载正在进行")?;
    let client = public_client();
    let signature: [u8; SIGNATURE_SIZE] = get_small(
        client,
        signature_download_link,
        BINARY_ACCEPT,
        SIGNATURE_SIZE,
    )
    .await
    .context("无法下载更新签名")?
    .try_into()
    .map_err(|_| anyhow::anyhow!("更新签名长度无效"))?;
    let content = download_artifact(
        client,
        download_link,
        &signature,
        &mut cache,
        on_progress,
    )
    .await
    .context("无法下载更新文件")?;
    Ok(DownloadedAsset {
        content,
        signature,
        _guard: cache,
    })
}

pub(super) async fn get_small(
    client: &Client,
    url: &str,
    accept: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    retry(|| async {
        let response = client
            .get(url)
            .header(ACCEPT, accept)
            .timeout(SMALL_REQUEST_TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        ensure!(
            response.status().is_success(),
            "服务器返回 HTTP {}",
            response.status()
        );
        read_body(response, limit, None).await
    })
    .await
}

static DOWNLOAD: Mutex<Option<PartialDownload>> = Mutex::const_new(None);

struct PartialDownload {
    url: String,
    signature: [u8; SIGNATURE_SIZE],
    size: u64,
    etag: HeaderValue,
    content: Vec<u8>,
}

impl PartialDownload {
    fn from_response(
        url: &str,
        signature: &[u8; SIGNATURE_SIZE],
        response: &Response,
    ) -> Option<Self> {
        let size = response.content_length()?;
        let etag = response.headers().get(ETAG)?;
        let tag = etag.as_bytes();
        // If-Range requires a strong validator.
        if tag.len() < 2 || tag[0] != b'"' || tag[tag.len() - 1] != b'"' {
            return None;
        }
        Some(Self {
            url: url.to_owned(),
            signature: *signature,
            size,
            etag: etag.clone(),
            content: Vec::new(),
        })
    }

    fn accepts(&self, response: &Response) -> bool {
        let position = self.content.len() as u64;
        response.status() == StatusCode::PARTIAL_CONTENT
            && identity_encoding(response)
            && content_range(response) == Some((position..self.size, self.size))
            && response.headers().get(ETAG) == Some(&self.etag)
    }

    async fn append(
        &mut self,
        response: Response,
        on_progress: &mut ProgressCallback<'_>,
    ) -> Result<()> {
        self.content
            .try_reserve_exact(self.size as usize - self.content.len())
            .context("无法为更新下载分配内存")?;
        let mut progress = DownloadProgress::new(
            on_progress,
            self.content.len() as u64,
            Some(self.size),
        );
        copy_body(response, &mut self.content, self.size, Some(&mut progress))
            .await?;
        if self.content.len() as u64 != self.size {
            return Err(DownloadError::Interrupted.into());
        }
        progress.finish(self.size);
        Ok(())
    }
}

async fn download_artifact(
    client: &Client,
    url: &str,
    signature: &[u8; SIGNATURE_SIZE],
    cache: &mut Option<PartialDownload>,
    on_progress: &mut ProgressCallback<'_>,
) -> Result<Vec<u8>> {
    if let Some(part) = cache
        && (part.url != url || &part.signature != signature)
    {
        *cache = None;
    }
    let mut retries = Retries::new();
    loop {
        match download_once(client, url, signature, cache, on_progress).await {
            Err(error)
                if error.downcast_ref::<DownloadError>()
                    == Some(&DownloadError::RangeRejected) =>
            {
                *cache = None
            }
            Err(error) if retries.wait(&error).await => (),
            result => return result,
        }
    }
}

async fn download_once(
    client: &Client,
    url: &str,
    signature: &[u8; SIGNATURE_SIZE],
    cache: &mut Option<PartialDownload>,
    on_progress: &mut ProgressCallback<'_>,
) -> Result<Vec<u8>> {
    // Start downloading immediately. Only request a range after an interruption.
    let mut req = request(client, url);
    if let Some(part) = cache {
        let position = part.content.len();
        req = req
            .header(RANGE, format!("bytes={position}-{}", part.size - 1))
            .header(IF_RANGE, part.etag.clone());
    }
    let response = req.send().await?;
    if cache.is_some() && response.status() == StatusCode::RANGE_NOT_SATISFIABLE
    {
        return Err(DownloadError::RangeRejected.into());
    }
    response.error_for_status_ref()?;
    let mut part = if response.status() == StatusCode::OK {
        // A server that ignores Range or rejects If-Range sends the whole file.
        *cache = None;
        ensure!(identity_encoding(&response), "更新文件响应无效");
        let Some(part) =
            PartialDownload::from_response(url, signature, &response)
        else {
            return read_body(response, ARTIFACT_LIMIT, Some(on_progress))
                .await;
        };
        ensure!(part.size <= ARTIFACT_LIMIT as u64, "响应内容过大");
        part
    } else {
        let part = cache.take().context("更新文件响应无效")?;
        ensure!(part.accepts(&response), DownloadError::RangeRejected);
        part
    };

    let resuming = !part.content.is_empty();
    if let Err(error) = part.append(response, on_progress).await {
        if resuming
            && error.downcast_ref::<DownloadError>()
                == Some(&DownloadError::BodyTooLarge)
        {
            return Err(DownloadError::RangeRejected.into());
        }
        if !part.content.is_empty() && (part.content.len() as u64) < part.size {
            *cache = Some(part);
        }
        return Err(error);
    }
    Ok(part.content)
}

fn request(client: &Client, url: &str) -> RequestBuilder {
    client
        .get(url)
        .header(ACCEPT, BINARY_ACCEPT)
        .header(ACCEPT_ENCODING, "identity")
        .timeout(DOWNLOAD_TIMEOUT)
}

fn identity_encoding(response: &Response) -> bool {
    response
        .headers()
        .get(CONTENT_ENCODING)
        .is_none_or(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"))
}

fn content_range(response: &Response) -> Option<(Range<u64>, u64)> {
    let value = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (unit, rest) = value.split_once(' ')?;
    let (range, size) = rest.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let (first, last, size) = (
        first.parse::<u64>().ok()?,
        last.parse::<u64>().ok()?,
        size.parse::<u64>().ok()?,
    );
    (unit.eq_ignore_ascii_case("bytes") && first <= last && last < size)
        .then(|| (first..last + 1, size))
}

async fn retry<T, F: Future<Output = Result<T>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<T> {
    let mut retries = Retries::new();
    loop {
        match attempt().await {
            Err(error) if retries.wait(&error).await => (),
            result => return result,
        }
    }
}

struct Retries(std::array::IntoIter<u64, 3>);

impl Retries {
    fn new() -> Self {
        Self([500, 1000, 2000].into_iter())
    }

    async fn wait(&mut self, error: &anyhow::Error) -> bool {
        if !retryable(error) {
            return false;
        }
        let Some(delay) = self.0.next() else {
            return false;
        };
        sleep(Duration::from_millis(delay)).await;
        true
    }
}

fn retryable(error: &anyhow::Error) -> bool {
    error.downcast_ref::<DownloadError>() == Some(&DownloadError::Interrupted)
        || error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
            match error.status() {
                Some(status) => {
                    status.is_server_error()
                        || matches!(
                            status,
                            StatusCode::REQUEST_TIMEOUT
                                | StatusCode::TOO_MANY_REQUESTS
                        )
                }
                None => {
                    error.is_timeout()
                        || error.is_connect()
                        || error.is_request()
                        || error.is_body()
                        || error.is_decode()
                }
            }
        })
}

async fn read_body(
    response: Response,
    limit: usize,
    on_progress: Option<&mut ProgressCallback<'_>>,
) -> Result<Vec<u8>> {
    let total = response.content_length();
    if total.is_some_and(|size| size > limit as u64) {
        return Err(DownloadError::BodyTooLarge.into());
    }
    let mut data = Vec::new();
    let mut progress =
        on_progress.map(|report| DownloadProgress::new(report, 0, total));
    copy_body(response, &mut data, limit as u64, progress.as_mut()).await?;
    let received = data.len() as u64;
    if total.is_some_and(|size| size != received) {
        return Err(DownloadError::Interrupted.into());
    }
    if let Some(progress) = progress {
        progress.finish(received);
    }
    Ok(data)
}

async fn copy_body(
    mut response: Response,
    output: &mut Vec<u8>,
    limit: u64,
    mut progress: Option<&mut DownloadProgress<'_>>,
) -> Result<()> {
    loop {
        let received = output.len() as u64;
        let chunk = if let Some(progress) = progress.as_deref_mut() {
            tokio::select! {
                biased;
                _ = progress.tick(received) => continue,
                chunk = response.chunk() => chunk?,
            }
        } else {
            response.chunk().await?
        };
        let Some(chunk) = chunk else { return Ok(()) };
        if chunk.len() as u64 > limit - received {
            return Err(DownloadError::BodyTooLarge.into());
        }
        output.extend_from_slice(&chunk);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        task::JoinHandle,
        time::timeout,
    };

    use super::*;

    const INTERRUPTED: &str = "200 OK\r\nConnection: close\r\nETag: \"first\"\r\nContent-Length: 6\r\n\r\nup";
    const COMPLETE: &str = "200 OK\r\nConnection: close\r\nETag: \"first\"\r\nContent-Length: 6\r\n\r\nupdate";

    async fn serve<const N: usize>(
        exchanges: [(&'static str, &'static str); N],
    ) -> (String, JoinHandle<()>) {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}/artifact", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for (range, reply) in exchanges {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut requested_range = String::new();
                let mut if_range = String::new();
                loop {
                    let mut line = String::new();
                    let len = reader.read_line(&mut line).await.unwrap();
                    if len == 0 || line == "\r\n" {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("range:") {
                        requested_range = line;
                    } else if line.to_ascii_lowercase().starts_with("if-range:")
                    {
                        if_range = line;
                    }
                }
                assert_eq!(requested_range.to_ascii_lowercase(), range);
                if range.is_empty() {
                    assert!(if_range.is_empty());
                } else {
                    assert_eq!(
                        if_range.to_ascii_lowercase(),
                        "if-range: \"first\"\r\n"
                    );
                }
                let response = format!("HTTP/1.1 {reply}");
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, server)
    }

    async fn assert_download<const N: usize>(
        exchanges: [(&'static str, &'static str); N],
    ) {
        let (url, server) = serve(exchanges).await;
        let mut cache = None;
        let client = Client::builder().no_proxy().build().unwrap();
        let result = timeout(
            Duration::from_secs(5),
            download_artifact(
                &client,
                &url,
                &[0; SIGNATURE_SIZE],
                &mut cache,
                &mut |_| {},
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, b"update");
        assert!(cache.is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn uninterrupted_download_needs_only_one_request() {
        assert_download([("", COMPLETE)]).await;
    }

    #[tokio::test]
    async fn full_response_to_range_replaces_the_partial_without_refetching() {
        assert_download([
            ("", INTERRUPTED),
            ("range: bytes=2-5\r\n", COMPLETE),
        ])
        .await;
    }

    #[tokio::test]
    async fn mismatched_etag_clears_the_partial_and_retries_without_a_range() {
        assert_download([
            ("", INTERRUPTED),
            (
                "range: bytes=2-5\r\n",
                "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 2-5/6\r\nETag: \"changed\"\r\nContent-Length: 4\r\n\r\nxxxx",
            ),
            ("", COMPLETE),
        ])
        .await;
    }

    #[tokio::test]
    async fn weak_etag_retries_without_a_range() {
        assert_download([
            ("", "200 OK\r\nConnection: close\r\nETag: W/\"first\"\r\nContent-Length: 6\r\n\r\nup"),
            ("", COMPLETE),
        ]).await;
    }

    #[tokio::test]
    async fn a_later_attempt_resumes_into_the_same_buffer() {
        let (url, server) = serve([
            ("", INTERRUPTED),
            (
                "range: bytes=2-5\r\n",
                "403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            ),
            (
                "range: bytes=2-5\r\n",
                "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 2-5/6\r\nETag: \"first\"\r\nContent-Length: 4\r\n\r\ndate",
            ),
        ])
        .await;
        let client = Client::builder().no_proxy().build().unwrap();
        let mut cache = None;
        let signature = [0; SIGNATURE_SIZE];
        let result = timeout(
            Duration::from_secs(5),
            download_artifact(
                &client,
                &url,
                &signature,
                &mut cache,
                &mut |_| {},
            ),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        let part = cache.as_ref().unwrap();
        assert_eq!(part.content, b"up");
        let original = part.content.as_ptr();

        let result = timeout(
            Duration::from_secs(5),
            download_artifact(
                &client,
                &url,
                &signature,
                &mut cache,
                &mut |_| {},
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, b"update");
        assert_eq!(result.as_ptr(), original);
        assert!(cache.is_none());
        server.await.unwrap();
    }
}
