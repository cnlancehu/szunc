pub(super) fn select(
    #[cfg(not(target_os = "linux"))] tray: super::tray::Tray,
) -> Result<(), slint::PlatformError> {
    let backend = slint::BackendSelector::new();
    #[cfg(not(target_os = "linux"))]
    let backend = backend.with_winit_custom_application_handler(tray);
    #[cfg(target_os = "macos")]
    let backend = {
        use slint::winit_030::winit::{
            event_loop::EventLoop, platform::macos::EventLoopBuilderExtMacOS,
        };
        let mut events = EventLoop::with_user_event();
        events.with_activate_ignoring_other_apps(false);
        backend.with_winit_event_loop_builder(events)
    };
    backend.select()
}
