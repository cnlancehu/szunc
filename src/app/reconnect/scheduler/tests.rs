use tokio::{
    task::JoinHandle,
    time::{advance, timeout},
};

use super::{checks::CHECK_TIMEOUT, *};
use crate::app::Reconnect;

type PendingProbe = oneshot::Sender<anyhow::Result<NetworkOutcome>>;

struct Harness {
    automatic: watch::Sender<bool>,
    probes: mpsc::UnboundedReceiver<PendingProbe>,
    configurations: watch::Sender<Configuration>,
    network_changed: watch::Sender<u64>,
    resumed: mpsc::Sender<()>,
    reconnect: Reconnect,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Harness {
    fn start(config: Config) -> Self {
        Self::with_mode(config, true)
    }

    fn with_mode(config: Config, automatic: bool) -> Self {
        let (automatic, mode) = watch::channel(automatic);
        let (reconnect, mut scheduler) = Reconnect::channel();
        let (network_changed, network_events) = watch::channel(0);
        let (resumed, resumes) = mpsc::channel(1);
        scheduler.network_changed = Some(network_events);
        scheduler.resumed = Some(resumes);
        let (configurations, config) = watch::channel(Ok(Some(config)));
        let (stop, stopping) = oneshot::channel();
        let (started, probes) = mpsc::unbounded_channel();
        let task =
            tokio::spawn(scheduler.run(config, mode, stopping, move |_, _| {
                let (reply, result) = oneshot::channel();
                assert!(started.send(reply).is_ok());
                async move { result.await.unwrap() }
            }));
        Self {
            automatic,
            probes,
            configurations,
            network_changed,
            resumed,
            reconnect,
            stop,
            task,
        }
    }

    async fn next_probe(&mut self) -> PendingProbe {
        timeout(CHECK_TIMEOUT, self.probes.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn idle(&self) -> ConnectionStatus {
        let mut state = self.reconnect.subscribe();
        timeout(CHECK_TIMEOUT, state.wait_for(|state| !state.checking))
            .await
            .unwrap()
            .unwrap()
            .status
    }

    async fn finish(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn periodic_delay_starts_after_completion_and_uses_saved_interval() {
    let mut config = Config {
        reconnect_interval_seconds: 60,
        ..Default::default()
    };
    let mut harness = Harness::start(config.clone());
    let first = harness.next_probe().await;
    advance(Duration::from_secs(20)).await;
    assert!(first.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;
    let completed = Instant::now();

    advance(Duration::from_secs(59)).await;
    assert!(harness.probes.try_recv().is_err());
    advance(Duration::from_secs(1)).await;
    let second = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(60));

    config.reconnect_interval_seconds = 10;
    let _ = harness
        .configurations
        .send_replace(Ok(Some(config.clone())));
    assert!(second.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    let completed = Instant::now();
    let third = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(10));
    assert!(
        third
            .send(Ok(NetworkOutcome::Online("教工区认证成功")))
            .is_ok()
    );
    harness.idle().await;

    config.reconnect_interval_seconds = 0;
    let _ = harness.configurations.send_replace(Ok(Some(config)));
    tokio::task::yield_now().await;
    advance(Duration::from_secs(120)).await;
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn switching_paths_cancels_old_work_and_transfers_manual_waiters() {
    let mut harness = Harness::start(Config {
        reconnect_interval_seconds: 0,
        trigger_network_events: true,
        trigger_power_events: true,
        ..Default::default()
    });
    let old = harness.next_probe().await;
    let network = harness.reconnect.clone();
    let manual = tokio::spawn(async move { network.execute().await });
    harness.network_changed.send_replace(0);
    harness.resumed.try_send(()).unwrap();
    tokio::task::yield_now().await;
    assert!(harness.probes.try_recv().is_err());

    harness
        .network_changed
        .send_modify(|generation| *generation += 1);
    let new = harness.next_probe().await;
    assert!(old.send(Ok(NetworkOutcome::Online("old"))).is_err());
    harness.resumed.try_send(()).unwrap();
    tokio::task::yield_now().await;
    assert!(harness.probes.try_recv().is_err());
    new.send(Ok(NetworkOutcome::Offline)).ok().unwrap();
    assert!(manual.await.unwrap().is_err());
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn promoted_execute_keeps_its_check_and_enables_periodic_probes() {
    let mut harness = Harness::with_mode(
        Config {
            reconnect_interval_seconds: 5,
            ..Default::default()
        },
        false,
    );
    let network = harness.reconnect.clone();
    let manual = tokio::spawn(async move { network.execute().await });
    let original = harness.next_probe().await;
    harness.automatic.send_replace(true);
    tokio::task::yield_now().await;
    assert!(harness.probes.try_recv().is_err());
    original
        .send(Ok(NetworkOutcome::Online("online")))
        .ok()
        .unwrap();
    assert_eq!(manual.await.unwrap().unwrap(), "online");
    let completed = Instant::now();
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(5));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn timed_out_check_releases_its_slot_and_rearms_the_timer() {
    let mut harness = Harness::start(Config {
        reconnect_interval_seconds: 5,
        ..Default::default()
    });
    let blocked = harness.next_probe().await;
    advance(CHECK_TIMEOUT).await;
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    assert!(blocked.is_closed());

    let completed = Instant::now();
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(5));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn system_events_follow_saved_settings_and_manual_requests_bypass_them() {
    let mut config = Config {
        reconnect_interval_seconds: 0,
        trigger_network_events: false,
        trigger_power_events: false,
        ..Default::default()
    };
    let mut harness = Harness::start(config.clone());
    let startup = harness.next_probe().await;
    assert!(startup.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;

    harness
        .network_changed
        .send_modify(|generation| *generation += 1);
    harness.resumed.try_send(()).unwrap();
    assert!(
        timeout(Duration::from_secs(1), harness.probes.recv())
            .await
            .is_err()
    );

    harness.reconnect.request_manual();
    let manual = harness.next_probe().await;
    assert!(manual.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;

    config.trigger_network_events = true;
    let _ = harness
        .configurations
        .send_replace(Ok(Some(config.clone())));
    harness
        .network_changed
        .send_modify(|generation| *generation += 1);
    let network = harness.next_probe().await;
    assert!(network.send(Ok(NetworkOutcome::Online("online"))).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);

    config.trigger_power_events = true;
    let _ = harness.configurations.send_replace(Ok(Some(config)));
    harness.resumed.try_send(()).unwrap();
    let resumed = harness.next_probe().await;
    assert!(resumed.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}
