use std::{
    future::{Future, ready},
    io,
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

use super::Reconnect;
use crate::{
    ExitReason,
    cli::LaunchMode,
    ipc::{self, Method, PrimaryInstance, Reply},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowIntent {
    Waiting,
    Show,
    Closing,
}

fn activate(window: &watch::Sender<WindowIntent>) -> Reply {
    if window.send_if_modified(|intent| {
        if *intent == WindowIntent::Closing {
            return false;
        }
        *intent = WindowIntent::Show;
        true
    }) {
        Ok(Vec::new())
    } else {
        Err(ipc::STOPPING.into())
    }
}

fn finish_if_headless(window: &watch::Sender<WindowIntent>) -> bool {
    // Serialize the last exit decision with acceptance of an IPC activation.
    window.send_if_modified(|intent| {
        if *intent != WindowIntent::Waiting {
            return false;
        }
        *intent = WindowIntent::Closing;
        true
    })
}

pub(super) enum Instance<P> {
    Primary(P),
    Forwarded(ExitReason),
}

pub(super) async fn listen_or_forward(
    mode: LaunchMode,
    network: &Reconnect,
    window: &watch::Sender<WindowIntent>,
) -> Result<Instance<PrimaryInstance>> {
    let retry_until = Instant::now() + Duration::from_secs(10);
    loop {
        let ipc_network = network.clone();
        let intent = window.clone();
        let server = ipc::Server::new()
            .route(Method::Execute, move |payload| {
                execute(ipc_network.clone(), payload)
            })
            .route(Method::Activate, move |payload| {
                ready(if payload.is_empty() {
                    activate(&intent)
                } else {
                    Err("activate 不接受参数".into())
                })
            });
        if let Some(primary) = server.listen().await? {
            return Ok(Instance::Primary(primary));
        }
        match forward_launch(mode).await {
            Err(error)
                if mode == LaunchMode::Window
                    && Instant::now() < retry_until
                    && primary_is_closing(&error) =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            result => return result.map(Instance::Forwarded),
        }
    }
}

fn primary_is_closing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock
                | io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
        )
    })
}

pub(super) async fn execute_until_activation(
    check: impl Future<Output = ExitReason> + Send + 'static,
    window: &watch::Sender<WindowIntent>,
    activations: &mut watch::Receiver<WindowIntent>,
) -> (bool, JoinHandle<ExitReason>) {
    let (done, completed) = oneshot::channel();
    let command = tokio::spawn(async move {
        let reason = check.await;
        let _ = done.send(());
        reason
    });
    let open_window = tokio::select! {
        biased;
        _ = activations.changed() => true,
        _ = completed => !finish_if_headless(window),
    };
    (open_window, command)
}

async fn forward_launch(mode: LaunchMode) -> Result<ExitReason> {
    match mode {
        LaunchMode::Execute => {
            let reply = ipc::request(Method::Execute, []).await?;
            Ok(print_execute(reply.and_then(|bytes| {
                String::from_utf8(bytes).map_err(|error| error.to_string())
            })))
        }
        LaunchMode::Hidden => {
            crate::lprintln!("Another SZUNC instance is already running.");
            Ok(ExitReason::Quit)
        }
        LaunchMode::Window => {
            ipc::request(Method::Activate, [])
                .await?
                .map_err(|message| {
                    if message == ipc::STOPPING {
                        io::Error::new(io::ErrorKind::WouldBlock, message)
                    } else {
                        io::Error::other(message)
                    }
                })?;
            Ok(ExitReason::Quit)
        }
    }
}

async fn execute(network: Reconnect, payload: Vec<u8>) -> Reply {
    if !payload.is_empty() {
        return Err("execute 不接受参数".into());
    }
    network.execute().await.map(String::into_bytes)
}

pub(super) fn print_execute(result: Result<String, String>) -> ExitReason {
    let code = if result.is_ok() {
        ExitReason::Quit
    } else {
        ExitReason::Failure
    };
    crate::lprintln!("{}", result.unwrap_or_else(|message| message));
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn activation_opens_a_window_while_the_command_is_still_running() {
        let (window, mut events) = watch::channel(WindowIntent::Waiting);
        let (finish, pending) = oneshot::channel();
        let check = async { pending.await.unwrap() };
        let intent = window.clone();
        tokio::spawn(async move { activate(&intent).unwrap() });
        let (open, command) =
            execute_until_activation(check, &window, &mut events).await;
        assert!(open && !command.is_finished());
        assert!(finish.send(ExitReason::Quit).is_ok());
        assert!(matches!(command.await.unwrap(), ExitReason::Quit));
    }

    #[tokio::test]
    async fn standalone_execute_keeps_its_exit_code() {
        let (window, mut events) = watch::channel(WindowIntent::Waiting);
        let (open, command) = execute_until_activation(
            async { ExitReason::Failure },
            &window,
            &mut events,
        )
        .await;
        assert!(!open);
        assert!(matches!(command.await.unwrap(), ExitReason::Failure));
    }

    #[test]
    fn accepted_activation_prevents_headless_exit() {
        let (window, mut events) = watch::channel(WindowIntent::Waiting);
        assert!(activate(&window).is_ok());
        assert!(!finish_if_headless(&window));
        assert!(events.has_changed().unwrap());
        events.borrow_and_update();
        assert!(activate(&window).is_ok());
        assert!(events.has_changed().unwrap());
    }

    #[test]
    fn activation_after_exit_decision_is_retried() {
        let (window, _events) = watch::channel(WindowIntent::Waiting);
        assert!(finish_if_headless(&window));
        assert_eq!(activate(&window), Err(ipc::STOPPING.into()));
    }
}
