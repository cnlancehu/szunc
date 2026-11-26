use reqwest::StatusCode;

use super::{Status, drcom, srun};
use crate::{
    logging::{error, warn},
    networking::client,
};

pub const STATUS_CHECK_ENDPOINT: &str = "http://116.62.86.125/";

pub async fn execute(drcom_enhanced_security: bool) -> Status {
    let response = match client().get(STATUS_CHECK_ENDPOINT).send().await {
        Ok(response) => response,
        Err(e) => {
            error!(
                "Network Probe",
                "无法访问网络探测地址：{}",
                e.without_url()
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
        Err(e) => {
            error!(
                "Network Probe",
                "无法读取网络探测响应：{}",
                e.without_url()
            );
            return Status::Offline;
        }
    };

    if status_code == StatusCode::OK && body.trim() == "drcomok!" {
        return Status::Online;
    }

    if let Some(props) = srun::probe(status_code, &headers, &body) {
        return Status::NeedSrunLogin(props);
    }

    warn!("Network Probe", "响应未匹配已知的校园网认证门户");

    Status::Offline
}
