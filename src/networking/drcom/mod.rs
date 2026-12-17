mod security;

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::{
    ClientBuilder, RequestBuilder, StatusCode, Version,
    header::{HeaderMap, HeaderValue},
};
use url::{Host, Url};

use crate::{
    logging::error,
    networking::{campus_https_client_builder, client},
    preferences::config::{DrComAuthentication, DrComConfig, DrComDeviceType},
};

const PORTAL_IP: Ipv4Addr = Ipv4Addr::new(172, 30, 255, 42);
const LOGIN_URL: &str = "http://172.30.255.42:801/eportal/";

static PAGE_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<!--\s*Dr\.COMWebLoginID_([0-9]+)\.htm\s*-->")
        .expect("valid page marker")
});
static SUCCESS_BODY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<body\b[^>]*>\s*Login\s+succeed\.\s*</body\s*>\s*(?:</html\s*>)?\s*\z")
        .expect("valid success body")
});

pub struct PortalRedirect {
    pub wlan_user_ip: String,
    pub wlan_ac_name: String,
    pub wlan_ac_ip: String,
}

pub fn probe(
    status_code: StatusCode,
    headers: &HeaderMap,
    enhanced_security: bool,
) -> Option<PortalRedirect> {
    if status_code != StatusCode::FOUND
        || headers.get("Server")
            != Some(&HeaderValue::from_static("NetEngine Server 1.0"))
    {
        return None;
    }

    let location = headers
        .get("Location")
        .or_else(|| {
            error!("宿舍区重定向响应缺少 Location 标头");
            None
        })?
        .to_str()
        .inspect_err(
            |error| error!("宿舍区重定向的 Location 标头无效", details: error),
        )
        .ok()?;
    let url = Url::parse(location)
        .inspect_err(|error| error!("无法解析宿舍区重定向地址", details: error))
        .ok()?;

    if url.scheme() != "http"
        || url.host() != Some(Host::Ipv4(PORTAL_IP))
        || url.path() != "/a79.htm"
    {
        return None;
    }

    let queries: HashMap<_, _> = url.query_pairs().collect();

    let redirect = PortalRedirect {
        wlan_user_ip: queries
            .get("wlanuserip")
            .filter(|value| !value.is_empty())
            .or_else(|| {
                error!("宿舍区重定向地址缺少 wlanuserip 参数");
                None
            })?
            .to_string(),
        wlan_ac_name: queries
            .get("wlanacname")
            .map(ToString::to_string)
            .unwrap_or_default(),
        wlan_ac_ip: queries
            .get("wlanacip")
            .filter(|value| !value.is_empty())
            .or_else(|| {
                error!("宿舍区重定向地址缺少 wlanacip 参数");
                None
            })?
            .to_string(),
    };

    if enhanced_security {
        let current_ip = match local_ip_for_portal() {
            Ok(ip) => ip,
            Err(error) => {
                error!("无法获取本机 IP 地址", details: error);
                return None;
            }
        };

        // This can fail when TUN mode is used in proxy.
        if redirect.wlan_user_ip != current_ip.to_string() {
            let redirected_ip = redirect.wlan_user_ip.parse::<IpAddr>();
            error!(
                "重定向中的用户地址与本机地址不符",
                details: format_args!(
                    "本机 IP：{current_ip}\n重定向 IP：{redirected_ip:#?}"
                ),
            );
            return None;
        }
    }

    Some(redirect)
}

pub(crate) async fn login(
    redirect: &PortalRedirect,
    username: &str,
    password: &str,
    config: DrComConfig,
    same_network: impl FnOnce() -> bool,
    submitting: impl FnOnce(),
) -> Result<()> {
    let mut url = Url::parse(LOGIN_URL).expect("static URL must be valid");

    url.query_pairs_mut()
        .append_pair("c", "ACSetting")
        .append_pair("a", "Login")
        .append_pair("jsVersion", "3.0")
        .append_pair("wlanuserip", &redirect.wlan_user_ip)
        .append_pair("wlanacname", &redirect.wlan_ac_name)
        .append_pair("wlanacip", &redirect.wlan_ac_ip);

    // Prefix	Device type	Authentication mode
    // ,0,	Non-mobile	Standard authentication
    // ,1,	Mobile	Standard authentication
    // ,b,	Non-mobile	Seamless authentication
    // ,a,	Mobile	Seamless authentication
    let prefix = match (config.device_type, config.authentication) {
        (DrComDeviceType::Mobile, DrComAuthentication::Seamless) => ",a,",
        (DrComDeviceType::Mobile, DrComAuthentication::Standard) => ",1,",
        (DrComDeviceType::NonMobile, DrComAuthentication::Seamless) => ",b,",
        (DrComDeviceType::NonMobile, DrComAuthentication::Standard) => ",0,",
    };

    let account = format!("{prefix}{username}");

    let request = client()
        .post(url)
        .version(Version::HTTP_10)
        .header("User-Agent", "Dr.COM HTTP CLIENT")
        .header("Accept-Language", "zh-CN")
        .header("Connection", "Close")
        .form(&[
            ("DDDDD", account.as_str()),
            ("upass", password),
            ("0MKKey", "0123456789"),
            ("ver", "1.3.5.201712141.P.W.A"),
        ]);
    submit_login(
        request,
        config.enhanced_security,
        campus_https_client_builder,
        same_network,
        submitting,
    )
    .await
}

async fn submit_login(
    request: RequestBuilder,
    enhanced_security: bool,
    probe_client: impl FnOnce() -> ClientBuilder,
    same_network: impl FnOnce() -> bool,
    submitting: impl FnOnce(),
) -> Result<()> {
    if enhanced_security {
        let verified = security::verify_campus(probe_client()).await;
        // A path change can be published before the scheduler cancels us.
        ensure!(same_network(), "网络已切换，已取消本次登录");
        verified?;
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("系统时间早于 Unix 纪元")?
        .as_secs();
    let request = request.header("Time", timestamp.to_string());
    submitting();
    let response = request
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("无法连接宿舍区认证网关")?;

    let status = response.status();
    ensure!(status == StatusCode::OK, "宿舍区认证网关返回 HTTP {status}");
    let body = response
        .text()
        .await
        .map_err(reqwest::Error::without_url)
        .context("无法读取宿舍区认证结果")?;
    check_login_result(&body)
}

fn check_login_result(body: &str) -> Result<()> {
    // The login form names both result pages in JavaScript. The HTML
    // comment identifies which page the gateway actually returned.
    let marker = PAGE_ID.captures(body).and_then(|captures| captures.get(1));
    match marker.map(|id| id.as_str()) {
        Some("3") => Ok(()),
        Some("2") => bail!("宿舍区网关拒绝了登录，请核对校园网账号和密码"),
        None if body.trim().eq_ignore_ascii_case("Login succeed.")
            || SUCCESS_BODY.is_match(body) =>
        {
            Ok(())
        }
        _ => bail!("宿舍区网关未返回可识别的登录结果"),
    }
}

fn local_ip_for_portal() -> io::Result<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((PORTAL_IP, 801))?;

    Ok(socket.local_addr()?.ip())
}

#[cfg(test)]
mod tests;
