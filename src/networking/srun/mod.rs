mod auth;
mod challenge;
mod info;
mod portal;
mod utils;

use std::{net::IpAddr, sync::LazyLock};

use anyhow::{Context, Result, bail};
use regex::Regex;
use reqwest::{
    StatusCode,
    header::{CONTENT_TYPE, HeaderMap, LOCATION},
};
use serde::Deserialize;
use url::Url;

const SRUN_HOST: &str = "net.szu.edu.cn";
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    // Keep the hostname in HTTPS URLs for SNI and certificate verification.
    super::client_builder()
        .https_only(true)
        .resolve(SRUN_HOST, ([172, 31, 63, 36], 443).into())
        .build()
        .expect("SRun HTTPS client should build")
});

const N: &str = "200";
const TYPE: &str = "1";
const SRUN_BASE64_ALPHA: &str =
    "LVoJPiCN2R8G90yg+hmFHuacZ1OWMnrsSTXkYpUq/3dlbfKwv6xztjI7DeBE45QA";

static REFRESH_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<meta\b[^>]*\bhttp-equiv\s*=\s*(?:"refresh"|'refresh'|refresh\b)[^>]*>"#)
        .expect("valid meta refresh pattern")
});
static REFRESH_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\burl\s*=\s*['"]?(https://[^'"\s<>]+)"#)
        .expect("valid refresh URL pattern")
});

pub struct PortalRedirect {
    page: Url,
    user_ip: Option<IpAddr>,
}

pub enum LoginOutcome {
    Authenticated,
    AlreadyOnline,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GatewayStatus {
    error: String,
    res: String,
    error_msg: String,
}

impl GatewayStatus {
    fn code(&self) -> &str {
        if self.error.is_empty() {
            &self.res
        } else {
            &self.error
        }
    }

    fn ensure_ok(&self) -> Result<()> {
        match self.code() {
            "ok" => Ok(()),
            "" => bail!("教工区网关未返回认证结果"),
            code if self.error_msg.is_empty() => bail!("{code}"),
            code => bail!("{code}（{}）", self.error_msg),
        }
    }
}

fn is_campus_portal(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(SRUN_HOST)
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

fn entry_id(url: &Url) -> Option<u16> {
    if url.path() == "/srun_portal_pc" {
        url.query_pairs()
            .find(|(name, _)| name == "ac_id")
            .and_then(|(_, value)| value.parse().ok())
    } else {
        url.path()
            .strip_prefix("/index_")?
            .strip_suffix(".html")?
            .parse()
            .ok()
    }
}

pub fn probe(
    status: StatusCode,
    headers: &HeaderMap,
    body: &str,
) -> Option<PortalRedirect> {
    let url = if status.is_redirection() {
        Url::parse(headers.get(LOCATION)?.to_str().ok()?).ok()?
    } else {
        let mime = headers
            .get(CONTENT_TYPE)?
            .to_str()
            .ok()?
            .split(';')
            .next()?;
        if status != StatusCode::OK
            || !mime.trim().eq_ignore_ascii_case("text/html")
        {
            return None;
        }
        let tag = REFRESH_TAG.find(body)?;
        let captures = REFRESH_URL.captures(tag.as_str())?;
        Url::parse(&captures.get(1)?.as_str().replace("&amp;", "&")).ok()?
    };
    if !is_campus_portal(&url)
        || (url.path() != "/srun_portal_pc" && entry_id(&url).is_none())
    {
        return None;
    }

    let user_ip = url
        .query_pairs()
        .filter(|(name, _)| {
            matches!(name.as_ref(), "uaddress" | "user_ip" | "ip")
        })
        .find_map(|(_, value)| value.parse().ok());

    Some(PortalRedirect { page: url, user_ip })
}

pub async fn login(
    redirect: &PortalRedirect,
    username: &str,
    password: &str,
    submitting: impl FnOnce(),
) -> Result<LoginOutcome> {
    let ac_id = portal::resolve_ac_id(redirect)
        .await
        .context("无法取得教工区认证 AC ID")?;
    let challenge = challenge::fetch(username, redirect.user_ip)
        .await
        .context("无法取得教工区认证挑战")?;
    let params = auth::build_login_params(
        username,
        password,
        &challenge.client_ip,
        &challenge.challenge,
        &ac_id,
    )?;
    submitting();
    portal::submit_login(&ac_id, username, &challenge.client_ip, &params)
        .await
        .context("教工区登录请求出错")
}
