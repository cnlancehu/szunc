use std::{sync::atomic::Ordering, time::Duration};

use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{advance, timeout},
};

use super::{
    checks::{CHECK_TIMEOUT, CONFIRMATION_TIMEOUT},
    *,
};
use crate::{
    app::Reconnect,
    ipc::{self, Method},
    preferences::{
        Config,
        config::{ReconnectConfig, ReconnectInterval},
    },
};

type PendingProbe = oneshot::Sender<anyhow::Result<NetworkOutcome>>;

struct Attempt {
    reply: PendingProbe,
    submitted: Arc<AtomicBool>,
    config: Configuration,
}

fn config_with_interval(seconds: i32) -> Config {
    Config {
        reconnect: ReconnectConfig {
            interval: seconds.try_into().unwrap(),
            ..Default::default()
        },
        ..Default::default()
    }
}

struct Harness {
    probes: mpsc::UnboundedReceiver<Attempt>,
    confirmations: mpsc::UnboundedReceiver<oneshot::Sender<bool>>,
    configurations: watch::Sender<Configuration>,
    reconnect: Reconnect,
    task: ReconnectTask,
}

impl Harness {
    fn start(config: Config) -> Self {
        Self::with_mode(config, true)
    }

    fn with_mode(config: Config, automatic: bool) -> Self {
        Self::with_config(Configuration::Ready(config), automatic)
    }

    fn with_config(initial: Configuration, automatic: bool) -> Self {
        let (automatic, mode) = watch::channel(automatic);
        let (reconnect, scheduler) = Reconnect::channel();
        let (configurations, config) = watch::channel(initial);
        let (started, probes) = mpsc::unbounded_channel();
        let (confirm, confirmations) = mpsc::unbounded_channel();
        let task = tokio::spawn(scheduler.run(
            config,
            mode,
            move |config, _, submitted, network| {
                assert!(network.is_current());
                let (reply, result) = oneshot::channel();
                let attempt = Attempt {
                    reply,
                    submitted,
                    config,
                };
                assert!(started.send(attempt).is_ok());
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
            probes,
            confirmations,
            configurations,
            reconnect,
            task: ReconnectTask { automatic, task },
        }
    }

    fn configure(&self, config: Config) {
        self.configurations
            .send_replace(Configuration::Ready(config));
    }

    fn switch_path(&self) {
        self.reconnect
            .network_changed
            .send_modify(|generation| *generation += 1);
    }

    async fn next_probe(&mut self) -> PendingProbe {
        self.next_attempt().await.reply
    }

    async fn next_probe_for(&mut self, config: Config) -> PendingProbe {
        let attempt = self.next_attempt().await;
        assert_eq!(attempt.config.require().unwrap(), config);
        attempt.reply
    }

    async fn next_login(&mut self) -> PendingProbe {
        let attempt = self.next_attempt().await;
        attempt.submitted.store(true, Ordering::Relaxed);
        attempt.reply
    }

    async fn next_attempt(&mut self) -> Attempt {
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

    fn execute_via_ipc(&self) -> JoinHandle<ipc::Reply> {
        let reconnect = self.reconnect.clone();
        let server = ipc::Server::new().route(Method::Execute, move |_| {
            let network = reconnect.clone();
            async move { network.execute().await.map(String::into_bytes) }
        });
        tokio::spawn(server.request_in_memory(Method::Execute))
    }

    async fn resume(&self) {
        let resumed = &self.reconnect.resumed;
        resumed.try_send(()).unwrap();
        // The one-slot channel is writable once the event has been received.
        drop(resumed.reserve().await.unwrap());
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
        self.task.finish().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn setup_during_a_manual_request_still_checks_the_saved_config() {
    let mut harness = Harness::with_config(Configuration::Missing, true);
    let manual = harness.execute();
    let before_setup = harness.next_probe().await;
    harness.configure(config_with_interval(0));
    tokio::task::yield_now().await;
    assert!(
        before_setup
            .send(Err(anyhow::anyhow!("请先完成首次设置")))
            .is_ok()
    );
    assert_eq!(manual.await.unwrap().unwrap_err(), "请先完成首次设置");

    let startup = harness.next_probe().await;
    assert!(startup.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_the_probe_and_releases_manual_callers() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let pending = harness.next_probe().await;
    harness.finish().await;
    assert!(pending.is_closed());
    assert_eq!(
        manual.await.unwrap().unwrap_err(),
        crate::app::reconnect::STOPPED
    );
}

#[tokio::test(start_paused = true)]
async fn unrelated_edits_do_not_postpone_the_timer() {
    let mut config = config_with_interval(60);
    let mut harness = Harness::start(config);
    let first = harness.next_probe().await;
    assert!(first.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    harness.idle().await;
    let completed = Instant::now();

    advance(Duration::from_secs(55)).await;
    config.reconnect.power_events = false;
    harness.configure(config);
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(60));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn periodic_delay_starts_after_completion_and_uses_saved_interval() {
    let mut config = config_with_interval(60);
    let mut harness = Harness::start(config);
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

    config.reconnect.interval = 10.try_into().unwrap();
    harness.configure(config);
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

    config.reconnect.interval = ReconnectInterval::DISABLED;
    harness.configure(config);
    tokio::task::yield_now().await;
    advance(Duration::from_secs(120)).await;
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn switching_paths_cancels_old_work_and_transfers_manual_waiters() {
    let mut harness = Harness::start(config_with_interval(0));
    let old = harness.next_probe().await;
    let manual = harness.execute();
    harness.reconnect.network_changed.send_replace(0);
    harness.resume().await;
    assert!(harness.probes.try_recv().is_err());

    harness.switch_path();
    let new = harness.next_probe().await;
    assert!(old.send(Ok(NetworkOutcome::Online("old"))).is_err());
    harness.resume().await;
    assert!(harness.probes.try_recv().is_err());
    new.send(Ok(NetworkOutcome::Offline)).ok().unwrap();
    assert!(manual.await.unwrap().is_err());
    let retry = harness.next_probe().await;
    assert!(retry.send(Ok(NetworkOutcome::Offline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn busy_resumes_only_retry_a_failed_check_once_without_a_timer() {
    let mut harness = Harness::start(config_with_interval(0));
    let first = harness.next_probe().await;
    harness.resume().await;
    harness.resume().await;
    assert!(first.send(Ok(NetworkOutcome::Offline)).is_ok());
    let retry = harness.next_probe().await;
    assert!(retry.send(Ok(NetworkOutcome::Offline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);

    harness.resume().await;
    let next = harness.next_probe().await;
    harness.resume().await;
    assert!(next.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn disabling_power_events_clears_a_pending_resume() {
    let mut config = config_with_interval(0);
    let mut harness = Harness::start(config);
    let probe = harness.next_probe().await;
    harness.resume().await;
    config.reconnect.power_events = false;
    harness.configure(config);
    assert!(probe.send(Ok(NetworkOutcome::Offline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_simultaneous_edit_and_switch_start_one_check_on_the_new_path() {
    let mut config = config_with_interval(0);
    let mut harness = Harness::start(config);
    let old = harness.next_probe().await;
    config.drcom.enhanced_security = !config.drcom.enhanced_security;
    harness.configure(config);
    harness.switch_path();
    let replacement = harness.next_probe_for(config).await;
    assert!(old.is_closed());
    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn disabled_network_events_only_transfer_manual_checks() {
    let mut config = config_with_interval(60);
    config.reconnect.network_events = false;
    let mut harness = Harness::start(config);
    let startup = harness.next_probe().await;
    assert!(startup.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    harness.idle().await;
    advance(Duration::from_secs(60)).await;
    let timer = harness.next_probe().await;
    harness.switch_path();
    assert_eq!(harness.idle().await, ConnectionStatus::Unknown);
    assert!(timer.is_closed());
    let restarted = Instant::now();
    advance(Duration::from_secs(59)).await;
    assert!(harness.probes.try_recv().is_err());
    let timer = harness.next_probe().await;
    assert_eq!(restarted.elapsed(), Duration::from_secs(60));
    assert!(timer.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;

    harness.reconnect.request_manual();
    let manual = harness.next_probe().await;
    harness.switch_path();
    let replacement = harness.next_probe().await;
    assert!(manual.is_closed());
    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn drcom_edits_replace_unsubmitted_work_and_keep_waiters() {
    let mut config = config_with_interval(0);
    let mut harness = Harness::with_mode(config, false);
    let first = harness.execute();
    let old = harness.next_probe().await;
    config.drcom.enhanced_security = !config.drcom.enhanced_security;
    harness.configure(config);
    let second = harness.execute();
    let replacement = harness.next_probe_for(config).await;
    assert!(old.is_closed());
    tokio::task::yield_now().await;
    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(first.await.unwrap().unwrap(), "当前在线");
    assert_eq!(second.await.unwrap().unwrap(), "当前在线");
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_new_caller_does_not_join_a_submitted_login_after_an_edit() {
    let mut config = config_with_interval(0);
    let mut harness = Harness::start(config);
    let old = harness.next_login().await;
    config.drcom.enhanced_security = !config.drcom.enhanced_security;
    harness.configure(config);
    let manual = harness.execute();
    tokio::task::yield_now().await;
    assert!(old.send(Err(anyhow::anyhow!("old login"))).is_ok());
    let next = harness.next_probe_for(config).await;
    assert!(next.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(manual.await.unwrap().unwrap(), "当前在线");
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_path_switch_lets_queued_callers_join_the_replacement_login() {
    let mut config = config_with_interval(0);
    let mut harness = Harness::with_mode(config, false);
    let first = harness.execute();
    let old = harness.next_login().await;

    config.drcom.enhanced_security = !config.drcom.enhanced_security;
    harness.configure(config);
    let second = harness.execute();
    tokio::task::yield_now().await;
    assert!(!old.is_closed());

    harness.switch_path();
    let replacement = harness.next_probe_for(config).await;
    assert!(old.is_closed());
    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(first.await.unwrap().unwrap(), "当前在线");
    assert_eq!(second.await.unwrap().unwrap(), "当前在线");
    assert!(harness.probes.try_recv().is_err());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn ipc_waits_for_the_replacement_check_after_a_switch() {
    let mut harness = Harness::with_mode(config_with_interval(0), false);
    let manual = harness.execute_via_ipc();
    let old = harness.next_probe().await;
    advance(Duration::from_secs(18)).await;
    harness.switch_path();
    let replacement = harness.next_probe().await;
    assert!(old.is_closed());
    advance(Duration::from_secs(13)).await;
    assert!(replacement.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(manual.await.unwrap().unwrap(), "当前在线".as_bytes());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn repeated_path_changes_do_not_extend_the_callers_deadline() {
    let mut harness = Harness::with_mode(config_with_interval(0), false);
    let start = Instant::now();
    let manual = harness.execute_via_ipc();
    let mut attempt = harness.next_probe().await;
    for _ in 0..2 {
        advance(Duration::from_secs(20)).await;
        harness.switch_path();
        let new = harness.next_probe().await;
        assert!(attempt.is_closed());
        attempt = new;
    }
    assert_eq!(manual.await.unwrap().unwrap_err(), "等待网络检查结果超时");
    assert_eq!(start.elapsed(), EXECUTE_TIMEOUT);
    harness.switch_path();
    assert_eq!(harness.idle().await, ConnectionStatus::Unknown);
    assert!(attempt.is_closed());
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn promoted_execute_keeps_its_check_and_enables_periodic_probes() {
    let mut harness = Harness::with_mode(config_with_interval(10), false);
    let manual = harness.execute();
    let original = harness.next_probe().await;
    harness.task.enable_automatic();
    tokio::task::yield_now().await;
    assert!(harness.probes.try_recv().is_err());
    original
        .send(Ok(NetworkOutcome::Online("online")))
        .ok()
        .unwrap();
    assert_eq!(manual.await.unwrap().unwrap(), "online");
    let completed = Instant::now();
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(10));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn timed_out_check_releases_its_slot_and_rearms_the_timer() {
    let mut harness = Harness::start(config_with_interval(10));
    let blocked = harness.next_probe().await;
    advance(CHECK_TIMEOUT).await;
    assert_eq!(harness.idle().await, ConnectionStatus::Offline);
    assert!(blocked.is_closed());
    assert!(harness.confirmations.try_recv().is_err());

    let completed = Instant::now();
    let _periodic = harness.next_probe().await;
    assert_eq!(completed.elapsed(), Duration::from_secs(10));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_submitted_check_can_confirm_online_after_its_deadline() {
    let mut harness = Harness::with_mode(Config::default(), false);
    let manual = harness.execute();
    let attempt = harness.next_login().await;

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
    let _attempt = harness.next_login().await;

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
    let _attempt = harness.next_login().await;

    advance(CHECK_TIMEOUT).await;
    let confirm = harness.next_confirmation().await;
    harness.switch_path();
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
    let attempt = harness.next_login().await;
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
    let attempt = harness.next_login().await;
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
    let mut config = config_with_interval(0);
    config.reconnect.network_events = false;
    config.reconnect.power_events = false;
    let mut harness = Harness::start(config);
    let startup = harness.next_probe().await;
    assert!(startup.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;

    harness.switch_path();
    harness.reconnect.resumed.try_send(()).unwrap();
    assert!(
        timeout(Duration::from_secs(1), harness.probes.recv())
            .await
            .is_err()
    );

    harness.reconnect.request_manual();
    let manual = harness.next_probe().await;
    assert!(manual.send(Ok(NetworkOutcome::Offline)).is_ok());
    harness.idle().await;

    config.reconnect.network_events = true;
    harness.configure(config);
    harness.switch_path();
    let network = harness.next_probe().await;
    assert!(network.send(Ok(NetworkOutcome::Online("online"))).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);

    config.reconnect.power_events = true;
    harness.configure(config);
    harness.reconnect.resumed.try_send(()).unwrap();
    let resumed = harness.next_probe().await;
    assert!(resumed.send(Ok(NetworkOutcome::AlreadyOnline)).is_ok());
    assert_eq!(harness.idle().await, ConnectionStatus::Online);
    harness.finish().await;
}
