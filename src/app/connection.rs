use anyhow::{Context, Result};
use tokio::sync::Semaphore;

use crate::{
    logging::info,
    networking::{Status, drcom, probe, srun},
    secret::{self, Credentials},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NetworkCheck {
    Manual,
    Automatic,
}

#[derive(Clone, Copy)]
pub(super) enum NetworkOutcome {
    Online(&'static str),
    Offline,
}

pub(super) async fn check(
    enhanced_security: bool,
    reason: NetworkCheck,
    authenticating: impl Fn(),
) -> Result<NetworkOutcome> {
    let message = match probe::execute(enhanced_security).await {
        Status::Online => {
            let message = "当前在线";
            if reason == NetworkCheck::Manual {
                info!(details: reason, "{message}");
            }
            return Ok(NetworkOutcome::Online(message));
        }
        Status::NeedDrComLogin(portal) => {
            authenticating();
            let credentials = login_credentials().await?;
            drcom::login(&portal, &credentials.username, &credentials.password)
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
            )
            .await?
            {
                srun::LoginOutcome::Authenticated => "教工区认证成功",
                srun::LoginOutcome::AlreadyOnline => "教工区已在线",
            }
        }
        Status::Offline => return Ok(NetworkOutcome::Offline),
    };
    info!(details: reason, "{message}");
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
