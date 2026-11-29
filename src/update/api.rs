use std::cmp::Ordering;

use anyhow::{Context as _, Result};
use semver::Version;
use serde::Deserialize;

use super::{UPDATE_ARTIFACT, download::get_small};
use crate::networking::public_client;

const LATEST_RELEASE_API: &str =
    "https://git.lance.hk/api/v1/repos/Lance/szunc-releases/releases/latest";

const RELEASE_LIMIT: usize = 1024 * 1024;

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
    pub(super) download_link: String,
    pub(super) signature_download_link: String,
}

impl AvailableUpdate {
    pub(crate) fn github_release_page(&self) -> String {
        format!(
            "https://github.com/cnlancehu/szunc/releases/tag/{}",
            self.version
        )
    }
}

pub(crate) async fn check() -> Result<CheckResult> {
    let bytes = get_small(
        public_client(),
        LATEST_RELEASE_API,
        "application/json",
        RELEASE_LIMIT,
    )
    .await
    .context("无法获取最新发行信息")?;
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
