mod progress;

use std::{mem, ops::Range, time::Duration};

use anyhow::{Context, Result, ensure};
use aws_lc_rs::digest;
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
    _guard: MutexGuard<'static, PartialDownload>,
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

#[derive(Default)]
struct PartialDownload {
    identity: Option<digest::Digest>,
    content: Vec<u8>,
}

static DOWNLOAD: Mutex<PartialDownload> = Mutex::const_new(PartialDownload {
    identity: None,
    content: Vec::new(),
});

struct RangedArtifact<'a> {
    client: &'a Client,
    url: &'a str,
    size: u64,
    etag: HeaderValue,
}

impl<'a> RangedArtifact<'a> {
    fn from_probe(
        client: &'a Client,
        url: &'a str,
        probe: &Response,
    ) -> Option<Self> {
        if probe.status() != StatusCode::PARTIAL_CONTENT
            || !identity_encoding(probe)
        {
            return None;
        }
        let (range, size) = content_range(probe)?;
        let etag = probe.headers().get(ETAG)?;
        let tag = etag.as_bytes();
        if range != (0..1)
            || tag.len() < 2
            || tag[0] != b'"'
            || tag[tag.len() - 1] != b'"'
        {
            return None;
        }
        Some(Self {
            client,
            url,
            size,
            etag: etag.clone(),
        })
    }

    fn identity(&self, signature: &[u8]) -> digest::Digest {
        let mut hash = digest::Context::new(&digest::SHA256);
        hash.update(signature);
        hash.update(&self.size.to_le_bytes());
        hash.update(self.etag.as_bytes());
        hash.update(self.url.as_bytes());
        hash.finish()
    }

    async fn read_remaining(
        &self,
        content: &mut Vec<u8>,
        progress: &mut DownloadProgress<'_>,
    ) -> Result<()> {
        let position = content.len() as u64;
        let response = request(self.client, self.url)
            .header(RANGE, format!("bytes={position}-{}", self.size - 1))
            .header(IF_RANGE, self.etag.clone())
            .send()
            .await?;
        if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(DownloadError::RangeRejected.into());
        }
        response.error_for_status_ref()?;
        if response.status() != StatusCode::PARTIAL_CONTENT
            || !identity_encoding(&response)
            || content_range(&response)
                != Some((position..self.size, self.size))
            || response.headers().get(ETAG) != Some(&self.etag)
        {
            return Err(DownloadError::RangeRejected.into());
        }

        let result =
            copy_body(response, content, self.size, Some(progress)).await;
        if let Err(error) = &result
            && error.downcast_ref::<DownloadError>()
                == Some(&DownloadError::BodyTooLarge)
        {
            return Err(DownloadError::RangeRejected.into());
        }
        result?;
        if content.len() as u64 != self.size {
            return Err(DownloadError::Interrupted.into());
        }
        Ok(())
    }

    async fn download(
        &self,
        content: &mut Vec<u8>,
        on_progress: &mut ProgressCallback<'_>,
    ) -> Result<()> {
        content
            .try_reserve_exact(self.size as usize - content.len())
            .context("无法为更新下载分配内存")?;
        let mut progress = DownloadProgress::new(
            on_progress,
            content.len() as u64,
            Some(self.size),
        );

        let mut retries = Retries::new();
        while (content.len() as u64) < self.size {
            match self.read_remaining(content, &mut progress).await {
                Err(error) if retries.wait(&error).await => (),
                result => result?,
            }
        }

        progress.finish(self.size);
        Ok(())
    }
}

async fn download_artifact(
    client: &Client,
    url: &str,
    signature: &[u8],
    cache: &mut PartialDownload,
    on_progress: &mut ProgressCallback<'_>,
) -> Result<Vec<u8>> {
    let probe = retry(|| async {
        let response = request(client, url)
            .header(RANGE, "bytes=0-0")
            .send()
            .await?;
        if response.status() != StatusCode::RANGE_NOT_SATISFIABLE {
            response.error_for_status_ref()?;
        }
        Ok(response)
    })
    .await?;

    let ranged = RangedArtifact::from_probe(client, url, &probe);
    let initial = (probe.status() == StatusCode::OK).then_some(probe);
    if let Some(artifact) = ranged {
        ensure!(artifact.size <= ARTIFACT_LIMIT as u64, "响应内容过大");
        let identity = artifact.identity(signature);
        if cache.identity.as_ref().map(AsRef::as_ref) != Some(identity.as_ref())
        {
            *cache = PartialDownload {
                identity: Some(identity),
                content: Vec::new(),
            };
        }
        match artifact.download(&mut cache.content, on_progress).await {
            Ok(()) => return Ok(mem::take(cache).content),
            Err(error)
                if error.downcast_ref::<DownloadError>()
                    == Some(&DownloadError::RangeRejected) => {}
            Err(error) => return Err(error),
        }
    }

    *cache = PartialDownload::default();
    download_full(client, url, initial, on_progress).await
}

async fn download_full(
    client: &Client,
    url: &str,
    mut initial: Option<Response>,
    on_progress: &mut ProgressCallback<'_>,
) -> Result<Vec<u8>> {
    let mut retries = Retries::new();
    loop {
        let result = async {
            let response = match initial.take() {
                Some(response) => response,
                None => {
                    request(client, url).send().await?.error_for_status()?
                }
            };
            ensure!(
                response.status() == StatusCode::OK
                    && identity_encoding(&response),
                "更新文件响应无效"
            );
            read_body(response, ARTIFACT_LIMIT, Some(on_progress)).await
        }
        .await;
        match result {
            Err(error) if retries.wait(&error).await => (),
            result => return result,
        }
    }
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

    const PROBE: &str = "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 0-0/6\r\nETag: \"first\"\r\nContent-Length: 1\r\n\r\nu";
    const SHORT_PARTIAL: &str = "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 0-5/6\r\nETag: \"first\"\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nup\r\n0\r\n\r\n";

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
                loop {
                    let mut line = String::new();
                    let len = reader.read_line(&mut line).await.unwrap();
                    if len == 0 || line == "\r\n" {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("range:") {
                        requested_range = line;
                    }
                }
                assert_eq!(requested_range.to_ascii_lowercase(), range);
                let response = format!("HTTP/1.1 {reply}");
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, server)
    }

    #[tokio::test]
    async fn mismatched_etag_clears_the_partial_and_retries_without_a_range() {
        let (url, server) = serve([
            ("range: bytes=0-0\r\n", PROBE),
            ("range: bytes=0-5\r\n", SHORT_PARTIAL),
            (
                "range: bytes=2-5\r\n",
                "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 2-5/6\r\nETag: \"changed\"\r\nContent-Length: 4\r\n\r\nxxxx",
            ),
            (
                "",
                "200 OK\r\nConnection: close\r\nContent-Length: 6\r\n\r\nupdate",
            ),
        ])
        .await;

        let mut cache = PartialDownload::default();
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
        assert!(cache.content.is_empty() && cache.identity.is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_later_attempt_resumes_into_the_same_buffer() {
        let (url, server) = serve([
            ("range: bytes=0-0\r\n", PROBE),
            ("range: bytes=0-5\r\n", SHORT_PARTIAL),
            (
                "range: bytes=2-5\r\n",
                "403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            ),
            ("range: bytes=0-0\r\n", PROBE),
            (
                "range: bytes=2-5\r\n",
                "206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 2-5/6\r\nETag: \"first\"\r\nContent-Length: 4\r\n\r\ndate",
            ),
        ])
        .await;
        let client = Client::builder().no_proxy().build().unwrap();
        let mut cache = PartialDownload::default();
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
        assert_eq!(cache.content, b"up");
        let original = cache.content.as_ptr();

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
        assert!(cache.content.is_empty() && cache.identity.is_none());
        server.await.unwrap();
    }
}
