mod connection;
mod scheduler;
#[cfg(any(windows, target_os = "macos"))]
mod system_events;

use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinError, JoinHandle},
    time::timeout,
};

type CheckResult = Result<&'static str, String>;
type ManualReply = oneshot::Sender<CheckResult>;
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
    Unknown,
}

enum ManualRequest {
    Gui,
    Execute(ManualReply),
}

#[derive(Clone)]
pub(crate) struct Reconnect {
    manual: mpsc::Sender<ManualRequest>,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    network_changed: watch::Sender<u64>,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    resumed: mpsc::Sender<()>,
    state: watch::Receiver<ConnectionState>,
}

pub(super) struct Scheduler {
    manual: mpsc::Receiver<ManualRequest>,
    network: NetworkPath,
    resumed: mpsc::Receiver<()>,
    state: watch::Sender<ConnectionState>,
}

#[derive(Clone)]
struct NetworkPath {
    changes: watch::Receiver<u64>,
    generation: u64,
}

impl NetworkPath {
    fn is_current(&self) -> bool {
        *self.changes.borrow() == self.generation
    }

    /// Connectivity can change without switching to a different path.
    async fn changed(&mut self) -> Result<bool, watch::error::RecvError> {
        self.changes.changed().await?;
        let generation = *self.changes.borrow_and_update();
        let switched = generation != self.generation;
        self.generation = generation;
        Ok(switched)
    }
}

impl Reconnect {
    pub(super) fn channel() -> (Self, Scheduler) {
        let (manual, manual_requests) = mpsc::channel(MANUAL_QUEUE_CAPACITY);
        let (network_changed, network_events) = watch::channel(0);
        let (resumed, power_events) = mpsc::channel(1);
        let (updates, state) = watch::channel(ConnectionState::default());
        (
            Self {
                manual,
                network_changed,
                resumed,
                state,
            },
            Scheduler {
                manual: manual_requests,
                network: NetworkPath {
                    changes: network_events,
                    generation: 0,
                },
                resumed: power_events,
                state: updates,
            },
        )
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<ConnectionState> {
        self.state.clone()
    }

    pub(crate) fn request_manual(&self) {
        let _ = self.manual.try_send(ManualRequest::Gui);
    }

    pub(super) async fn execute(&self) -> Result<String, String> {
        // The caller's deadline spans queueing and all route changes.
        let request = async {
            let (reply, result) = oneshot::channel();
            self.manual
                .send(ManualRequest::Execute(reply))
                .await
                .map_err(|_| STOPPED)?;
            result.await.map_err(|_| STOPPED)?.map(str::to_owned)
        };
        timeout(scheduler::EXECUTE_TIMEOUT, request)
            .await
            .map_err(|_| "等待网络检查结果超时")?
    }
}

pub(super) struct ReconnectTask {
    automatic: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl ReconnectTask {
    pub(super) fn enable_automatic(&self) {
        self.automatic.send_replace(true);
    }

    pub(super) async fn finish(self) -> Result<(), JoinError> {
        // This is the only sender. Closing it stops even an active check.
        drop(self.automatic);
        self.task.await
    }
}
