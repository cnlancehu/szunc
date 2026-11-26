use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::{StatusCode, header::LOCATION};
use serde::Deserialize;
use url::Url;

use super::{
    CLIENT, GatewayStatus, LoginOutcome, N, PortalRedirect, SRUN_HOST, TYPE,
    auth::LoginParams, entry_id, is_campus_portal, utils,
};

static CONFIG_AC_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?im)(?:^|[,{])\s*["']?acid["']?\s*:\s*["']?([0-9]+)\b"#)
        .expect("valid SRun AC ID pattern")
});

pub(super) async fn resolve_ac_id(redirect: &PortalRedirect) -> Result<String> {
    let mut page = redirect.page.clone();
    let mut fallback_id = None;
    for _ in 0..4 {
        let id = entry_id(&page);
        fallback_id = id.or(fallback_id);
        let response = CLIENT
            .get(page.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .context("门户重定向缺少地址")?
                .to_str()?;
            let next = page.join(location).context("门户重定向地址无效")?;
            ensure!(is_campus_portal(&next), "教工区门户重定向到了其他站点");
            page = next;
            continue;
        }
        if response.status() != StatusCode::NOT_FOUND || fallback_id.is_none() {
            let html = utils::response_text(response).await?;
            if let Some(captures) = CONFIG_AC_ID.captures(&html) {
                return Ok(captures[1].to_owned());
            }
        }
        // Some index pages load the desktop portal in JavaScript.
        if page.path().starts_with("/index_")
            && let Some(id) = id
        {
            page = desktop_page(&page, id)?;
            continue;
        }
        return fallback_id
            .map(|id| id.to_string())
            .context("门户页面和跳转地址均未提供 AC ID");
    }
    bail!("教工区门户重定向次数过多")
}

fn desktop_page(index: &Url, entry_id: u16) -> Result<Url> {
    let mut page = index.join("/srun_portal_pc")?;
    page.query_pairs_mut()
        .append_pair("ac_id", &entry_id.to_string())
        .append_pair("theme", "proyx")
        .extend_pairs(index.query_pairs().filter(|(name, _)| {
            matches!(
                name.as_ref(),
                "ac-ip"
                    | "ac_ip"
                    | "ssid"
                    | "uaddress"
                    | "user_ip"
                    | "ip"
                    | "umac"
            )
        }));
    Ok(page)
}

#[derive(Deserialize)]
struct PortalResponse {
    #[serde(flatten)]
    status: GatewayStatus,
    #[serde(default)]
    suc_msg: String,
}

pub(super) async fn submit_login(
    ac_id: &str,
    username: &str,
    ip: &str,
    params: &LoginParams,
) -> Result<LoginOutcome> {
    let request = CLIENT
        .get(format!("https://{SRUN_HOST}/cgi-bin/srun_portal"))
        .query(&[
            ("action", "login"),
            ("username", username),
            ("password", params.password_proof.as_str()),
            ("ac_id", ac_id),
            ("ip", ip),
            ("chksum", params.checksum.as_str()),
            ("info", params.encoded_user_info.as_str()),
            ("n", N),
            ("type", TYPE),
            ("os", "Windows"),
            ("name", "Windows"),
            ("double_stack", "0"),
        ]);
    let response: PortalResponse = utils::request_jsonp(request).await?;
    if response.status.code() == "ip_already_online_error" {
        return Ok(LoginOutcome::AlreadyOnline);
    }
    response.status.ensure_ok()?;
    if response.suc_msg == "ip_already_online_error" {
        Ok(LoginOutcome::AlreadyOnline)
    } else {
        Ok(LoginOutcome::Authenticated)
    }
}
