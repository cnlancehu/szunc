use std::{cmp::Ordering, time::Duration};

use anyhow::{Context as _, Result, ensure};
use reqwest::{Response, header::ACCEPT};
use semver::Version;
use serde::Deserialize;

use super::{
    UPDATE_ARTIFACT,
    download::{download_artifact, read_body, retry},
};
use crate::networking::public_client;

const LATEST_RELEASE_API: &str =
    "https://git.lance.hk/api/v1/repos/Lance/szunc-releases/releases/latest";

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

const RELEASE_LIMIT: usize = 1024 * 1024;
const SIGNATURE_SIZE: usize = 64;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub(crate) enum CheckResult {
    Latest,
    Available(AvailableUpdate),
}

#[derive(Clone)]
pub(crate) struct AvailableUpdate {
    pub version: String,
    download_link: String,
    signature_download_link: String,
}

impl AvailableUpdate {
    pub(crate) fn github_release_page(&self) -> String {
        format!(
            "https://github.com/cnlancehu/szunc/releases/tag/{}",
            self.version
        )
    }
}

pub(super) struct DownloadedAsset {
    pub content: Vec<u8>,
    pub signature: Vec<u8>,
}

pub(crate) async fn check() -> Result<CheckResult> {
    let bytes = retry(|| async {
        let response =
            get(LATEST_RELEASE_API, "application/json", CHECK_TIMEOUT)
                .await
                .context("无法获取最新发行信息")?;
        read_body(response, RELEASE_LIMIT, |_, _| {})
            .await
            .context("无法读取发行信息")
    })
    .await?;
    let release = serde_json::from_slice(&bytes).context("无法解析发行信息")?;
    select_update(release, crate::VERSION)
}

fn select_update(
    release: Release,
    current_version: &str,
) -> Result<CheckResult> {
    let tag = &release.tag_name;
    let latest = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .with_context(|| format!("发行版本号无效：{tag}"))?;
    let current = Version::parse(current_version).context("当前版本号无效")?;
    if latest.cmp_precedence(&current) != Ordering::Greater {
        return Ok(CheckResult::Latest);
    }

    let signature_name = format!("{UPDATE_ARTIFACT}.sig");
    let download_link = find_asset(&release.assets, UPDATE_ARTIFACT)
        .context("发行版本缺少当前平台的更新文件")?;
    let signature_download_link = find_asset(&release.assets, &signature_name)
        .context("发行版本缺少当前平台更新文件的签名")?;
    Ok(CheckResult::Available(AvailableUpdate {
        version: release.tag_name,
        download_link,
        signature_download_link,
    }))
}

fn find_asset(assets: &[Asset], name: &str) -> Option<String> {
    assets
        .iter()
        .find(|asset| asset.name == name)
        .map(|asset| asset.browser_download_url.clone())
}

pub(super) async fn download(
    update: &AvailableUpdate,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<DownloadedAsset> {
    let signature = retry(|| async {
        let response = get(
            &update.signature_download_link,
            "application/octet-stream",
            CHECK_TIMEOUT,
        )
        .await?;
        read_body(response, SIGNATURE_SIZE, |_, _| {}).await
    })
    .await
    .context("无法下载更新签名")?;
    ensure!(signature.len() == SIGNATURE_SIZE, "更新签名长度无效");

    let content = download_artifact(
        public_client(),
        &update.download_link,
        &signature,
        &crate::working_dir().join(".szunc-update-cache"),
        on_progress,
    )
    .await
    .context("无法下载更新文件")?;
    Ok(DownloadedAsset { content, signature })
}

async fn get(url: &str, accept: &str, timeout: Duration) -> Result<Response> {
    let response = public_client()
        .get(url)
        .header(ACCEPT, accept)
        .timeout(timeout)
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.status().is_success(),
        "服务器返回 HTTP {}",
        response.status()
    );
    Ok(response)
}
