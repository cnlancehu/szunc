use slint::{ComponentHandle, EventLoopError, JoinHandle};

use crate::{
    app::updates::{Phase, Updates},
    ui::{App, NewVersion, UpdateProgress, UpdateState, UpdateStatus, watch},
    update::Progress,
};

pub(in crate::ui) fn bind(
    app: &App,
    updates: &Updates,
    on_ready: impl Fn() + 'static,
) -> Result<JoinHandle<()>, EventLoopError> {
    let state = app.global::<UpdateState>();
    state.set_can_install(updates.can_install());
    let check = updates.clone();
    state.on_check(move || check.check());
    let install = updates.clone();
    state.on_install(move || install.install());

    watch::bind(app, updates.subscribe(), move |app, snapshot| {
        let state = app.global::<UpdateState>();
        state.set_release(snapshot.release.map_or_else(
            NewVersion::default,
            |release| {
                let github_release_page = release.github_release_page().into();
                NewVersion {
                    version: release.version.into(),
                    github_release_page,
                }
            },
        ));
        state.set_feedback(snapshot.feedback.into());
        let status = match snapshot.phase {
            Phase::Idle => UpdateStatus::Idle,
            Phase::Checking => UpdateStatus::Checking,
            Phase::Latest => UpdateStatus::Latest,
            Phase::Available => UpdateStatus::Available,
            Phase::Preparing(None) => {
                state.set_progress(UpdateProgress::default());
                UpdateStatus::Downloading
            }
            Phase::Preparing(Some(Progress::Downloading {
                received,
                total,
                bytes_per_second,
            })) => {
                show_progress(&state, received, total, bytes_per_second);
                UpdateStatus::Downloading
            }
            Phase::Preparing(Some(Progress::Verifying))
            | Phase::ReadyToRestart => UpdateStatus::Verifying,
        };
        state.set_status(status);
        if matches!(snapshot.phase, Phase::ReadyToRestart) {
            on_ready();
        }
    })
}

fn show_progress(
    state: &UpdateState<'_>,
    received: u64,
    total: Option<u64>,
    bytes_per_second: Option<u64>,
) {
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

fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * KIB;
    match bytes {
        0..KIB => format!("{bytes} B"),
        KIB..MIB => format!("{:.1} KiB", bytes as f64 / KIB as f64),
        _ => format!("{:.1} MiB", bytes as f64 / MIB as f64),
    }
}
