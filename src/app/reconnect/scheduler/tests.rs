use tokio::{
    task::JoinHandle,
    time::{advance, timeout},
};

use super::{
    checks::{CHECK_TIMEOUT, CONFIRMATION_TIMEOUT},
    *,
};
use crate::app::Reconnect;

type PendingProbe = oneshot::Sender<anyhow::Result<NetworkOutcome>>;

struct Harness {
    automatic: watch::Sender<bool>,
    probes: mpsc::UnboundedReceiver<(PendingProbe, Arc<AtomicBool>)>,
    confirmations: mpsc::UnboundedReceiver<oneshot::Sender<bool>>,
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
        let (confirm, confirmations) = mpsc::unbounded_channel();
        let task = tokio::spawn(scheduler.run(
            config,
            mode,
            stopping,
            move |_, _, submitted| {
                let (reply, result) = oneshot::channel();
                assert!(started.send((reply, submitted)).is_ok());
                async move { result.await.unwrap() }
            },
            move || {
                let confirm = confirm.clone();
                async move {
                    let (reply, result) = oneshot::channel();
                    assert!(confirm.send(reply).is_ok());
                    result.await.unwrap()
                }
            },
        ));
        Self {
            automatic,
            probes,
            confirmations,
            configurations,
            network_changed,
            resumed,
            reconnect,
            stop,
            task,
        }
    }

    async fn next_probe(&mut self) -> PendingProbe {
        self.next_attempt().await.0
    }

    async fn next_attempt(&mut self) -> (PendingProbe, Arc<AtomicBool>) {
        timeout(CHECK_TIMEOUT, self.probes.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn next_confirmation(&mut self) -> oneshot::Sender<bool> {
        timeout(CONFIRMATION_TIMEOUT, self.confirmations.recv())
            .await
            .unwrap()
            .unwrap()
    }

    fn execute(&self) -> JoinHandle<Result<String, String>> {
        let reconnect = self.reconnect.clone();
        tokio::spawn(async move { reconnect.execute().await })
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
    assert!(harness.confirmations.try_recv().is_err());

    let completed = Instant::now();
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(5));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_submitted_check_can_confirm_online_after_its_deadline() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let (attempt, submitted) = harness.next_attempt().await;
    submitted.store(true, Ordering::Relaxed);

    advance(CHECK_TIMEOUT).await;
    let confirm = harness.next_confirmation().await;
    assert!(attempt.is_closed());
    assert!(harness.reconnect.subscribe().borrow().checking);
    assert!(!manual.is_finished());
    assert!(harness.probes.try_recv().is_err());

    confirm.send(true).unwrap();
    assert_eq!(manual.await.unwrap().unwrap(), "复查确认当前在线");
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn confirmation_timeout_reports_an_unknown_result() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let (_attempt, submitted) = harness.next_attempt().await;
    submitted.store(true, Ordering::Relaxed);

    advance(CHECK_TIMEOUT).await;
    let confirm = harness.next_confirmation().await;
    advance(CONFIRMATION_TIMEOUT).await;

    let message = manual.await.unwrap().unwrap_err();
    assert!(message.starts_with("无法确认认证结果"));
    assert_eq!(harness.idle().await, ConnectionStatus::Unknown);
    assert!(confirm.is_closed());
    assert!(harness.confirmations.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_path_change_cancels_confirmation_and_transfers_the_manual_caller() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let (_attempt, submitted) = harness.next_attempt().await;
    submitted.store(true, Ordering::Relaxed);

    advance(CHECK_TIMEOUT).await;
    let confirm = harness.next_confirmation().await;
    harness.network_changed.send_replace(1);
    let replacement = harness.next_probe().await;
    assert!(confirm.is_closed());
    assert!(!manual.is_finished());

    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(manual.await.unwrap().unwrap(), "当前在线");
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_gateway_rejection_does_not_trigger_confirmation() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let (attempt, submitted) = harness.next_attempt().await;
    submitted.store(true, Ordering::Relaxed);
    assert!(attempt.send(Err(anyhow::anyhow!("网关拒绝登录"))).is_ok());

    assert_eq!(manual.await.unwrap().unwrap_err(), "网关拒绝登录");
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    assert!(harness.confirmations.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test]
async fn losing_the_login_response_triggers_confirmation_before_the_deadline() {
    use std::net::Ipv4Addr;

    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}/login", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n"
            {
                break;
            }
        }
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\na")
            .await
            .unwrap();
    });
    let error = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(url)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap_err();
    server.await.unwrap();

    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let (attempt, submitted) = harness.next_attempt().await;
    submitted.store(true, Ordering::Relaxed);
    assert!(
        attempt
            .send(Err(anyhow::Error::new(error).context("读取登录响应失败")))
            .is_ok()
    );
    harness.next_confirmation().await.send(true).unwrap();
    assert_eq!(manual.await.unwrap().unwrap(), "复查确认当前在线");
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
