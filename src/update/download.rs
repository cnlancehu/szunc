use std::{
    io::SeekFrom,
    ops::Range,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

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
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    time::sleep,
};

const ARTIFACT_LIMIT: usize = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, thiserror::Error)]
#[error("服务器无法继续提供同一文件的剩余内容")]
struct RangeRejected;

#[derive(Debug, thiserror::Error)]
#[error("传输提前结束")]
struct Interrupted;

struct PartialDownload {
    path: PathBuf,
    _lock: std::fs::File,
}

impl PartialDownload {
    async fn open(directory: &Path, identity: &[u8]) -> Result<Self> {
        fs::create_dir_all(directory).await?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("lock"))
            .await?
            .into_std()
            .await;
        lock.try_lock().context("更新下载缓存正在使用")?;
        let cache = Self {
            path: directory.join("download.part"),
            _lock: lock,
        };
        let marker = directory.join("identity");
        if fs::read(&marker).await.as_deref().ok() != Some(identity) {
            cache.clear().await?;
            fs::write(marker, identity).await?;
        }
        Ok(cache)
    }

    async fn clear(&self) -> Result<()> {
        match fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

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
        file: &mut fs::File,
        position: &mut u64,
        on_progress: &mut impl FnMut(u64, Option<u64>),
    ) -> Result<()> {
        let mut response = request(self.client, self.url)
            .header(RANGE, format!("bytes={}-{}", *position, self.size - 1))
            .header(IF_RANGE, self.etag.clone())
            .send()
            .await?;
        if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(RangeRejected.into());
        }
        response.error_for_status_ref()?;
        if response.status() != StatusCode::PARTIAL_CONTENT
            || !identity_encoding(&response)
            || content_range(&response)
                != Some((*position..self.size, self.size))
            || response.headers().get(ETAG) != Some(&self.etag)
        {
            return Err(RangeRejected.into());
        }

        let mut last_progress = Instant::now();
        while let Some(chunk) = response.chunk().await? {
            let len = chunk.len() as u64;
            if len > self.size - *position {
                return Err(RangeRejected.into());
            }
            file.write_all(&chunk).await?;
            *position += len;
            if last_progress.elapsed() >= PROGRESS_INTERVAL {
                on_progress(*position, Some(self.size));
                last_progress = Instant::now();
            }
        }
        if *position != self.size {
            return Err(Interrupted.into());
        }
        Ok(())
    }

    async fn download(
        &self,
        cache: &PartialDownload,
        on_progress: &mut impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&cache.path)
            .await?;
        let mut position = file.metadata().await?.len();
        if position > self.size {
            file.set_len(0).await?;
            position = 0;
        }
        file.seek(SeekFrom::Start(position)).await?;
        on_progress(position, Some(self.size));

        let mut retries = Retries::new();
        while position < self.size {
            let result = self
                .read_remaining(&mut file, &mut position, on_progress)
                .await;
            file.flush().await?;
            match result {
                Err(error) if retries.wait(&error).await => (),
                result => result?,
            }
        }

        file.rewind().await?;
        let mut data = Vec::with_capacity(self.size as usize);
        file.take(self.size + 1).read_to_end(&mut data).await?;
        ensure!(data.len() as u64 == self.size, "更新文件长度不符");
        on_progress(self.size, Some(self.size));
        Ok(data)
    }
}

pub(super) async fn download_artifact(
    client: &Client,
    url: &str,
    signature: &[u8],
    directory: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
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
    let mut initial = (probe.status() == StatusCode::OK).then_some(probe);
    if let Some(artifact) = ranged {
        ensure!(artifact.size <= ARTIFACT_LIMIT as u64, "响应内容过大");
        let identity = artifact.identity(signature);
        let cache = PartialDownload::open(directory, identity.as_ref())
            .await
            .context("无法打开更新下载缓存")?;
        match artifact.download(&cache, &mut on_progress).await {
            Ok(data) => {
                cache.clear().await?;
                return Ok(data);
            }
            Err(error) if error.is::<RangeRejected>() => cache.clear().await?,
            Err(error) => return Err(error),
        }
    }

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
            read_body(response, ARTIFACT_LIMIT, &mut on_progress).await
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
        .header(ACCEPT, "application/octet-stream")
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

pub(super) async fn retry<T, F: Future<Output = Result<T>>>(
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
    error.is::<Interrupted>()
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

pub(super) async fn read_body(
    mut response: Response,
    limit: usize,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let total = response.content_length();
    ensure!(
        total.is_none_or(|size| size <= limit as u64),
        "响应内容过大"
    );
    let mut data = Vec::new();
    let mut last = Instant::now();
    on_progress(0, total);

    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - data.len(), "响应内容过大");
        data.extend_from_slice(&chunk);
        if last.elapsed() >= PROGRESS_INTERVAL {
            on_progress(data.len() as u64, total);
            last = Instant::now();
        }
    }

    if total.is_some_and(|size| size != data.len() as u64) {
        return Err(Interrupted.into());
    }
    on_progress(data.len() as u64, total);
    Ok(data)
}
