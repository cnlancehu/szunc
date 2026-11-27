mod scheduler;

use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinError, JoinHandle},
};

use super::connection::NetworkOutcome;

type CheckResult = Result<NetworkOutcome, String>;
type ManualReply = oneshot::Sender<Result<&'static str, String>>;
const STOPPED: &str = "后台任务已结束";
const MANUAL_QUEUE_CAPACITY: usize = 8;

#[derive(Clone, Copy, Default)]
pub(crate) struct ConnectionState {
    pub checking: bool,
    pub status: ConnectionStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConnectionStatus {
    #[default]
    Connecting,
    Online,
    Offline,
}

struct ManualRequest {
    reply: Option<ManualReply>,
}

#[derive(Clone)]
pub(crate) struct Reconnect {
    manual: mpsc::Sender<ManualRequest>,
    #[cfg(any(windows, target_os = "macos"))]
    pub network_changed: watch::Sender<u64>,
    #[cfg(any(windows, target_os = "macos"))]
    pub resumed: mpsc::Sender<()>,
    state: watch::Receiver<ConnectionState>,
}

pub(super) struct Scheduler {
    manual: mpsc::Receiver<ManualRequest>,
    network_changed: Option<watch::Receiver<u64>>,
    resumed: Option<mpsc::Receiver<()>>,
    state: watch::Sender<ConnectionState>,
}

impl Reconnect {
    pub(super) fn channel() -> (Self, Scheduler) {
        let (manual, manual_requests) = mpsc::channel(MANUAL_QUEUE_CAPACITY);
        #[cfg(any(windows, target_os = "macos"))]
        let (network_changed, network_events) = watch::channel(0);
        #[cfg(any(windows, target_os = "macos"))]
        let (resumed, power_events) = mpsc::channel(1);
        let (updates, state) = watch::channel(ConnectionState::default());
        (
            Self {
                manual,
                #[cfg(any(windows, target_os = "macos"))]
                network_changed,
                #[cfg(any(windows, target_os = "macos"))]
                resumed,
                state,
            },
            Scheduler {
                manual: manual_requests,
                network_changed: cfg_select! {
                    any(windows, target_os = "macos") => Some(network_events),
                    _ => None,
                },
                resumed: cfg_select! {
                    any(windows, target_os = "macos") => Some(power_events),
                    _ => None,
                },
                state: updates,
            },
        )
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<ConnectionState> {
        self.state.clone()
    }

    pub(crate) fn request_manual(&self) {
        let _ = self.manual.try_send(ManualRequest { reply: None });
    }

    pub(super) async fn execute(&self) -> Result<String, String> {
        let (reply, result) = oneshot::channel();
        self.manual
            .send(ManualRequest { reply: Some(reply) })
            .await
            .map_err(|_| STOPPED.to_owned())?;
        result
            .await
            .map_err(|_| STOPPED.to_owned())?
            .map(str::to_owned)
    }
}

pub(super) struct ReconnectTask {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl ReconnectTask {
    pub(super) async fn finish(self) -> Result<(), JoinError> {
        let _ = self.stop.send(());
        self.task.await
    }
}
