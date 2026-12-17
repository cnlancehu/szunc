use std::{fmt, time::Instant};

use reqwest::ClientBuilder;

use crate::networking::{INTERNAL_REQUEST_TIMEOUT, SRUN_HOST};

#[derive(thiserror::Error)]
#[error("无法验证校园网环境，已取消本次登录。请检查网络连接后重试。")]
pub(super) struct CampusVerificationFailed {
    reason: &'static str,
    elapsed_ms: u128,
}

// The scheduler logs Debug and returns Display to the caller.
impl fmt::Debug for CampusVerificationFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}（耗时 {} ms）", self.reason, self.elapsed_ms)
    }
}

/// Check reachability only. The separate Dr.COM gateway still uses HTTP.
pub(super) async fn verify_campus(
    builder: ClientBuilder,
) -> Result<(), CampusVerificationFailed> {
    let started = Instant::now();
    let failed = |reason| CampusVerificationFailed {
        reason,
        elapsed_ms: started.elapsed().as_millis(),
    };

    // A fresh client prevents reuse of a connection from an earlier network.
    let client = builder
        .no_proxy()
        .retry(reqwest::retry::never())
        .timeout(INTERNAL_REQUEST_TIMEOUT)
        .build()
        .map_err(|_| failed("HTTPS 客户端初始化失败"))?;
    // Any verified response headers suffice, including a redirect.
    client
        .get(format!("https://{SRUN_HOST}/"))
        .send()
        .await
        .map_err(|error| {
            failed(if error.is_timeout() {
                "HTTPS 探测超时"
            } else if error.is_connect() {
                "连接或 TLS 握手失败"
            } else {
                "未收到有效的 HTTPS 响应头"
            })
        })?;
    Ok(())
}
