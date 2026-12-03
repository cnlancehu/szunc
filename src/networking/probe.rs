use reqwest::StatusCode;

use super::{Status, drcom, srun};
use crate::{
    logging::{error, warn},
    networking::client,
};

pub const STATUS_CHECK_ENDPOINT: &str = "http://116.62.86.125/";

pub(crate) async fn confirm_online() -> bool {
    let Ok(response) = client().get(STATUS_CHECK_ENDPOINT).send().await else {
        return false;
    };
    response.status() == StatusCode::OK
        && response
            .text()
            .await
            .is_ok_and(|body| has_online_marker(&body))
}

fn has_online_marker(body: &str) -> bool {
    body.trim() == "drcomok!"
}

pub async fn execute(drcom_enhanced_security: bool) -> Status {
    let response = match client().get(STATUS_CHECK_ENDPOINT).send().await {
        Ok(response) => response,
        Err(error) => {
            error!(
                "无法访问网络探测地址",
                details: error.without_url(),
            );
            return Status::Offline;
        }
    };

    let status_code = response.status();
    if let Some(props) =
        drcom::probe(status_code, response.headers(), drcom_enhanced_security)
    {
        return Status::NeedDrComLogin(props);
    }

    let headers = response.headers().clone();
    let body = match response.text().await {
        Ok(body) => body,
        Err(error) => {
            error!(
                "无法读取网络探测响应",
                details: error.without_url(),
            );
            return Status::Offline;
        }
    };

    if status_code == StatusCode::OK && has_online_marker(&body) {
        return Status::Online;
    }

    if let Some(props) = srun::probe(status_code, &headers, &body) {
        return Status::NeedSrunLogin(props);
    }

    warn!(
        "响应未匹配已知的校园网认证门户",
        details: format_args!(
            "HTTP 状态码：{status_code}\n响应长度：{} 字节",
            body.len()
        ),
    );

    Status::Offline
}
