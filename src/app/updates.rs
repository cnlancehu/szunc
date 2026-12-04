use std::sync::{Arc, Mutex};

use anyhow::Context;
use tokio::{runtime::Handle, sync::watch};

use crate::{
    logging::{error, info},
    update::{self, AvailableUpdate, CheckResult, PreparedUpdate, Progress},
};

#[derive(Clone, Copy, Default)]
pub(crate) enum Phase {
    #[default]
    Idle,
    Checking,
    Latest,
    Available,
    Preparing(Option<Progress>),
    ReadyToRestart,
}

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub phase: Phase,
    pub release: Option<AvailableUpdate>,
    pub feedback: String,
}

#[derive(Clone)]
pub(crate) struct Updates {
    runtime: Handle,
    state: watch::Sender<Snapshot>,
    prepared: Arc<Mutex<Option<PreparedUpdate>>>,
}

impl Updates {
    pub(super) fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            state: watch::channel(Snapshot::default()).0,
            prepared: Arc::default(),
        }
    }

    pub(crate) fn can_install(&self) -> bool {
        update::can_install()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.state.subscribe()
    }

    pub(crate) fn check(&self) {
        if !self.state.send_if_modified(|state| {
            if !matches!(
                state.phase,
                Phase::Idle | Phase::Latest | Phase::Available
            ) {
                return false;
            }
            *state = Snapshot {
                phase: Phase::Checking,
                ..Default::default()
            };
            true
        }) {
            return;
        }

        let task = self.runtime.spawn(update::check());
        let updates = self.clone();
        self.runtime.spawn(async move {
            match task.await.context("检查更新的任务意外停止").flatten()
            {
                Ok(CheckResult::Latest) => updates.state.send_modify(|state| {
                    state.phase = Phase::Latest;
                }),
                Ok(CheckResult::Available(release)) => {
                    updates.state.send_modify(|state| {
                        state.release = Some(release);
                        state.phase = Phase::Available;
                    })
                }
                Err(error) => updates.fail(Phase::Idle, error),
            }
        });
    }

    pub(crate) fn install(&self) {
        if !self.can_install() {
            return;
        }
        let mut release = None;
        self.state.send_if_modified(|state| {
            if !matches!(state.phase, Phase::Available)
                || state.release.is_none()
            {
                return false;
            }
            release = state.release.clone();
            state.feedback.clear();
            state.phase = Phase::Preparing(None);
            true
        });
        let Some(release) = release else { return };

        let version = release.version.clone();
        let state = self.state.clone();
        let task =
            self.runtime
                .spawn(update::prepare(release, move |progress| {
                    state.send_modify(|state| {
                        state.phase = Phase::Preparing(Some(progress))
                    });
                }));
        let updates = self.clone();
        self.runtime.spawn(async move {
            match task.await.context("下载更新的任务意外停止").flatten()
            {
                Ok(prepared) => {
                    *updates.prepared.lock().unwrap() = Some(prepared);
                    info!("版本 {version} 已下载并验签，正在准备重启");
                    updates.state.send_modify(|state| {
                        state.phase = Phase::ReadyToRestart
                    });
                }
                Err(error) => updates.fail(Phase::Available, error),
            }
        });
    }

    pub(crate) fn restart_failed(&self, error: anyhow::Error) {
        drop(self.take_prepared());
        self.fail(Phase::Available, error);
    }

    pub(super) fn take_prepared(&self) -> Option<PreparedUpdate> {
        self.prepared.lock().unwrap().take()
    }

    fn fail(&self, phase: Phase, error: anyhow::Error) {
        error!("{error}", details: error);
        self.state.send_modify(|state| {
            state.feedback = format!("{error:#}");
            state.phase = phase;
        });
    }
}
