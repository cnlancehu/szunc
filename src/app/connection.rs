use anyhow::{Context, Result};
use tokio::sync::Semaphore;

use crate::{
    networking::{Status, drcom, probe, srun},
    secret::{self, Credentials},
};

pub(super) enum NetworkOutcome {
    AlreadyOnline,
    Online(&'static str),
    Offline,
}

pub(super) async fn check(
    drcom_seamless_auth: bool,
    drcom_reported_device_type: bool,
    drcom_enhanced_security: bool,

    authenticating: impl Fn(),
    submitting: impl FnOnce(),
) -> Result<NetworkOutcome> {
    let message = match probe::execute(drcom_enhanced_security).await {
        Status::Online => return Ok(NetworkOutcome::AlreadyOnline),
        Status::NeedDrComLogin(portal) => {
            authenticating();
            let credentials = login_credentials().await?;
            drcom::login(
                &portal,
                &credentials.username,
                &credentials.password,
                drcom_seamless_auth,
                drcom_reported_device_type,
                submitting,
            )
            .await?;
            "宿舍区认证成功"
        }
        Status::NeedSrunLogin(portal) => {
            authenticating();
            let credentials = login_credentials().await?;
            match srun::login(
                &portal,
                &credentials.username,
                &credentials.password,
                submitting,
            )
            .await?
            {
                srun::LoginOutcome::Authenticated => "教工区认证成功",
                srun::LoginOutcome::AlreadyOnline => "教工区已在线",
            }
        }
        Status::Offline => return Ok(NetworkOutcome::Offline),
    };
    Ok(NetworkOutcome::Online(message))
}

async fn login_credentials() -> Result<Credentials> {
    static CREDENTIAL_READ: Semaphore = Semaphore::const_new(1);
    let permit = CREDENTIAL_READ
        .acquire()
        .await
        .context("无法读取系统凭据库")?;
    // A timeout can drop the waiter while the native call still owns its prompt.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        secret::read()
    })
    .await
    .context("读取凭据的任务意外结束")?
    .context("无法读取系统凭据库")?
    .context("系统凭据库中没有保存校园网账号，请在设置中重新设置账号")
}
