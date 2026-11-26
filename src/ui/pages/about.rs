use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::Context;
use slint::ComponentHandle;
use tokio::{runtime::Handle, sync::watch};

use crate::{
    logging::{error, info},
    ui::{App, NewVersion, UpdateProgress, UpdateState, UpdateStatus},
    update::{self, AvailableUpdate, CheckResult, PreparedUpdate, Progress},
};

type Release = Rc<RefCell<Option<AvailableUpdate>>>;
type PendingUpdate = Rc<Cell<Option<PreparedUpdate>>>;

pub(in crate::ui) fn bind(app: &App, runtime: &Handle) -> PendingUpdate {
    let state = app.global::<UpdateState>();
    state.set_can_install(update::can_install());
    let release = Release::default();
    let pending = PendingUpdate::default();
    bind_check(app, runtime.clone(), release.clone());
    bind_install(app, runtime.clone(), release, pending.clone());
    pending
}

fn bind_check(app: &App, runtime: Handle, release: Release) {
    let weak = app.as_weak();
    app.global::<UpdateState>().on_check(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<UpdateState>();
        if !matches!(
            state.get_status(),
            UpdateStatus::Idle | UpdateStatus::Latest | UpdateStatus::Available
        ) {
            return;
        }
        release.replace(None);
        state.set_release(NewVersion::default());
        state.set_status(UpdateStatus::Checking);
        state.set_feedback("".into());
        let task = runtime.spawn(update::check());
        let weak = weak.clone();
        let release = release.clone();
        if let Err(error) = slint::spawn_local(async move {
            let result = task.await.context("检查更新的任务意外停止").flatten();
            let Some(app) = weak.upgrade() else { return };
            let state = app.global::<UpdateState>();
            match result {
                Ok(CheckResult::Latest) => {
                    state.set_status(UpdateStatus::Latest)
                }
                Ok(CheckResult::Available(update)) => {
                    let version = NewVersion {
                        version: update.version.as_str().into(),
                        github_release_page: update
                            .github_release_page()
                            .into(),
                    };
                    release.replace(Some(update));
                    state.set_release(version);
                    state.set_status(UpdateStatus::Available);
                }
                Err(error) => fail(&state, UpdateStatus::Idle, error),
            }
        }) {
            fail(&state, UpdateStatus::Idle, error.into());
        }
    });
}

fn bind_install(
    app: &App,
    runtime: Handle,
    release: Release,
    pending: PendingUpdate,
) {
    let weak = app.as_weak();
    app.global::<UpdateState>().on_install(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<UpdateState>();
        if state.get_status() != UpdateStatus::Available
            || !state.get_can_install()
        {
            return;
        }
        let Some(update) = release.borrow().clone() else {
            return;
        };
        state.set_feedback("".into());
        state.set_progress(UpdateProgress::default());
        state.set_status(UpdateStatus::Downloading);

        let (progress, mut reports) = watch::channel(None);
        let task = runtime.spawn(update::prepare(update, move |report| {
            progress.send_replace(Some(report));
        }));
        let weak = weak.clone();
        let pending = pending.clone();
        if let Err(error) = slint::spawn_local(async move {
            while reports.changed().await.is_ok() {
                let Some(app) = weak.upgrade() else { return };
                if let Some(report) = &*reports.borrow_and_update() {
                    show_progress(&app.global::<UpdateState>(), report);
                }
            }

            let result = task.await.context("下载更新的任务意外停止").flatten();
            let Some(app) = weak.upgrade() else { return };
            let state = app.global::<UpdateState>();
            match result {
                Ok(update) => {
                    info!(
                        "Update",
                        "版本 {} 已下载并验签，正在准备重启",
                        state.get_release().version
                    );
                    pending.set(Some(update));
                    if let Err(error) = slint::quit_event_loop() {
                        drop(pending.take());
                        fail(&state, UpdateStatus::Available, error.into());
                    }
                }
                Err(error) => fail(&state, UpdateStatus::Available, error),
            }
        }) {
            fail(&state, UpdateStatus::Available, error.into());
        }
    });
}

fn fail(state: &UpdateState<'_>, status: UpdateStatus, error: anyhow::Error) {
    let message = format!("{error:#}");
    error!("Update", "{message}");
    state.set_feedback(message.into());
    state.set_status(status);
}

fn show_progress(state: &UpdateState<'_>, report: &Progress) {
    match *report {
        Progress::Downloading {
            received,
            total,
            bytes_per_second,
        } => {
            let received_text = format_size(received);
            let (downloaded_text, fraction, has_total) =
                match total.filter(|&size| size != 0) {
                    Some(size) => {
                        let fraction = (received as f64 / size as f64).min(1.0);
                        let text = format!(
                            "{received_text} / {}（{:.0}%）",
                            format_size(size),
                            fraction * 100.0
                        );
                        (text, fraction as f32, true)
                    }
                    None => (format!("已下载 {received_text}"), 0.0, false),
                };
            let speed = bytes_per_second
                .map(|speed| format!("{}/s", format_size(speed)))
                .unwrap_or_default();
            state.set_progress(UpdateProgress {
                downloaded_text: downloaded_text.into(),
                speed: speed.into(),
                fraction,
                has_total,
            });
        }
        Progress::Verifying => state.set_status(UpdateStatus::Verifying),
    }
}

fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * KIB;
    match bytes {
        0..KIB => format!("{bytes} B"),
        KIB..MIB => format!("{:.1} KiB", bytes as f64 / KIB as f64),
        _ => format!("{:.1} MiB", bytes as f64 / MIB as f64),
    }
}
