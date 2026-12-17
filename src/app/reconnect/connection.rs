use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result};
use tokio::sync::{Semaphore, watch};

use super::{ConnectionState, ConnectionStatus, NetworkPath};
use crate::{
    app::storage::Configuration,
    networking::{Status, drcom, probe, srun},
    secret::{self, Credentials},
};

pub(super) enum NetworkOutcome {
    AlreadyOnline,
    Online(&'static str),
    Offline,
}

pub(super) async fn check(
    config: Configuration,
    state: watch::Sender<ConnectionState>,
    submitted: Arc<AtomicBool>,
    network: NetworkPath,
) -> Result<NetworkOutcome> {
    let drcom_config = config.require().map_err(anyhow::Error::msg)?.drcom;
    let submitting = || submitted.store(true, Ordering::Relaxed);
    let message = match probe::execute(drcom_config.enhanced_security).await {
        Status::Online => return Ok(NetworkOutcome::AlreadyOnline),
        Status::NeedDrComLogin(portal) => {
            let credentials = begin_login(&state).await?;
            drcom::login(
                &portal,
                &credentials.username,
                &credentials.password,
                drcom_config,
                || network.is_current(),
                submitting,
            )
            .await?;
            "宿舍区认证成功"
        }
        Status::NeedSrunLogin(portal) => {
            let credentials = begin_login(&state).await?;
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

async fn begin_login(
    state: &watch::Sender<ConnectionState>,
) -> Result<Credentials> {
    static CREDENTIAL_READ: Semaphore = Semaphore::const_new(1);
    state.send_if_modified(|state| {
        if matches!(
            state.status,
            ConnectionStatus::Offline | ConnectionStatus::Unknown
        ) {
            state.status = ConnectionStatus::Connecting;
            true
        } else {
            false
        }
    });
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
