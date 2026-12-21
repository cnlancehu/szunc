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
    header::{HeaderMap, LOCATION},
};
use serde::Deserialize;
use url::{Host, Url};

use super::{SRUN_HOST, SRUN_IP};

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    super::campus_https_client_builder()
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

pub(super) fn probe_redirect(
    status: StatusCode,
    headers: &HeaderMap,
) -> Option<PortalRedirect> {
    if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let mut url = Url::parse(headers.get(LOCATION)?.to_str().ok()?).ok()?;
    // Mirror the gateway's 301 locally. Never request the HTTP entry page.
    if url.scheme() == "http"
        && url.host() == Some(Host::Ipv4(SRUN_IP))
        && url.port_or_known_default() == Some(80)
    {
        url.set_scheme("https").ok()?;
        url.set_host(Some(SRUN_HOST)).ok()?;
    }
    parse_portal(url)
}

pub(super) fn probe_html(body: &str) -> Option<PortalRedirect> {
    let tag = REFRESH_TAG.find(body)?;
    let captures = REFRESH_URL.captures(tag.as_str())?;
    let target = captures.get(1)?.as_str().replace("&amp;", "&");
    parse_portal(Url::parse(&target).ok()?)
}

fn parse_portal(url: Url) -> Option<PortalRedirect> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn redirect(location: &str) -> Option<PortalRedirect> {
        let mut headers = HeaderMap::new();
        headers.insert(LOCATION, location.parse().unwrap());
        probe_redirect(StatusCode::FOUND, &headers)
    }

    #[test]
    fn gateway_redirect_matches_the_https_entry() {
        let path = concat!(
            "/index_12.html?vlan_id1=0&vlan_id2=0",
            "&mac=02%3A00%3A00%3A00%3A00%3A01&user_ip=192.0.2.5",
        );
        let portal = redirect(&format!("http://172.31.63.36{path}")).unwrap();
        let https = format!("https://net.szu.edu.cn{path}");
        assert_eq!(portal.page.as_str(), https.as_str());
        assert_eq!(portal.page, redirect(&https).unwrap().page);
        assert_eq!(entry_id(&portal.page), Some(12));
        assert_eq!(portal.user_ip, Some("192.0.2.5".parse().unwrap()));
    }

    #[test]
    fn unrelated_locations_are_rejected() {
        for url in [
            "http://172.31.63.37/index_12.html",
            "http://172.31.63.36:8080/index_12.html",
            "http://user@172.31.63.36/index_12.html",
            "http://172.31.63.36/other",
            "https://net.szu.edu.cn.example.org/index_12.html",
        ] {
            assert!(redirect(url).is_none(), "{url}");
        }
    }

    #[test]
    fn https_meta_refresh_still_works() {
        let html = concat!(
            r#"<meta http-equiv="refresh" content="0;url="#,
            r#"https://net.szu.edu.cn/index_1.html?a=1&amp;ip=192.0.2.5">"#,
        );
        let page = probe_html(html).unwrap();
        assert_eq!(page.user_ip, Some("192.0.2.5".parse().unwrap()));
    }
}
