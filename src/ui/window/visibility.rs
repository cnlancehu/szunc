use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use slint::{
    CloseRequestResponse, ComponentHandle, EventLoopError, Weak,
    winit_030::{
        WinitWindowAccessor,
        winit::{dpi::LogicalPosition, window::Window},
    },
};

use crate::{
    logging::log_error,
    ui::{App, AppState, Page, WindowActions},
};

pub(super) fn bind_close(app: &App, tray_available: Arc<AtomicBool>) {
    let weak = app.as_weak();
    let tray = tray_available.clone();
    app.global::<WindowActions>().on_request_close(move || {
        if let Some(app) = weak.upgrade() {
            request_close(&app, tray.load(Ordering::Acquire));
        }
    });

    let weak = app.as_weak();
    app.window().on_close_requested(move || {
        if let Some(app) = weak.upgrade() {
            request_close(&app, tray_available.load(Ordering::Acquire));
        }
        CloseRequestResponse::KeepWindowShown
    });
}

fn request_close(app: &App, tray_available: bool) {
    let state = app.global::<AppState>();
    if tray_available
        && state.get_page() == Page::Home
        && state.get_config().exit_behavior
    {
        log_error!("Window", "无法隐藏窗口", app.window().hide());
    } else {
        log_error!("Window", "无法退出应用", slint::quit_event_loop());
    }
}

pub(super) fn initialize(
    app: &App,
    hidden: bool,
    tray_available: Arc<AtomicBool>,
) -> Result<(), EventLoopError> {
    let weak = app.as_weak();
    slint::invoke_from_event_loop(move || {
        let Some(app) = weak.upgrade() else { return };
        let window = app.window();

        #[cfg(target_os = "macos")]
        let hidden = hidden
            || (app.global::<AppState>().get_page() == Page::Home
                && crate::service::auto_start::launched_at_login());
        if hidden && tray_available.load(Ordering::Acquire) {
            log_error!("Window", "无法隐藏启动窗口", window.hide());
            return;
        }
        log_error!("Window", "无法显示启动窗口", window.show());
        window.with_winit_window(|window| {
            window.focus_window();
            center(window);
        });
    })
}

fn center(window: &Window) {
    let Some(monitor) = window.current_monitor() else {
        return;
    };
    let scale = monitor.scale_factor();
    let position = monitor.position().to_logical::<i32>(scale);
    let monitor_size = monitor.size().to_logical::<i32>(scale);
    let window_size = window.outer_size().to_logical::<i32>(scale);
    window.set_outer_position(LogicalPosition::new(
        position.x + (monitor_size.width - window_size.width) / 2,
        position.y + (monitor_size.height - window_size.height) / 2,
    ));
}

pub(in crate::ui) fn show(app: Weak<App>) {
    log_error!(
        "Window",
        "无法安排窗口激活",
        slint::invoke_from_event_loop(move || {
            let Some(app) = app.upgrade() else { return };
            let window = app.window();
            log_error!("Window", "无法显示窗口", window.show());
            window.with_winit_window(|window| {
                if window.is_minimized() == Some(true) {
                    window.set_minimized(false);
                }
                window.focus_window();
            });
        })
    );
}
