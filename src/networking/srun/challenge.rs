use std::net::IpAddr;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::{CLIENT, GatewayStatus, SRUN_HOST, utils::request_jsonp};

#[derive(Deserialize)]
pub(super) struct ChallengeResponse {
    #[serde(flatten)]
    status: GatewayStatus,
    #[serde(default)]
    pub(super) challenge: String,
    #[serde(default)]
    pub(super) client_ip: String,
}

pub(super) async fn fetch(
    username: &str,
    user_ip: Option<IpAddr>,
) -> Result<ChallengeResponse> {
    let ip_hint = user_ip.map(|ip| ip.to_string()).unwrap_or_default();
    let request = CLIENT
        .get(format!("https://{SRUN_HOST}/cgi-bin/get_challenge"))
        .query(&[("username", username), ("ip", ip_hint.as_str())]);
    let mut response: ChallengeResponse = request_jsonp(request).await?;
    if !response.status.code().is_empty() {
        response.status.ensure_ok()?;
    }
    ensure!(!response.challenge.is_empty(), "教工区网关未返回 challenge");
    if response.client_ip.is_empty() {
        response.client_ip = ip_hint;
    }
    response
        .client_ip
        .parse::<IpAddr>()
        .context("教工区网关未提供有效的客户端 IP")?;
    Ok(response)
}
