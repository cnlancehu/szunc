use slint::winit_030::winit::{self, window::Window};

#[cfg(target_os = "macos")]
pub(super) fn center(window: &Window) {
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: Slint runs this callback on the main thread. The borrowed
    // AppKit handle keeps winit's NSView valid for the duration of the call.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    if let Some(native) = view.window() {
        native.center();
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn center(window: &Window) {
    use winit::dpi::PhysicalPosition;

    let Some(monitor) = window.current_monitor() else {
        return;
    };
    let origin = monitor.position();
    let screen = monitor.size();
    let size = window.outer_size();

    #[cfg(windows)]
    let (origin, screen) = work_area(&monitor).unwrap_or((origin, screen));
    #[cfg(windows)]
    let (size, offset) =
        visible_frame(window).unwrap_or((size, PhysicalPosition::new(0, 0)));
    #[cfg(not(windows))]
    let offset = PhysicalPosition::new(0i32, 0i32);

    window.set_outer_position(PhysicalPosition::new(
        origin.x + (screen.width.saturating_sub(size.width) / 2) as i32
            - offset.x,
        origin.y + (screen.height.saturating_sub(size.height) / 2) as i32
            - offset.y,
    ));
}

#[cfg(windows)]
use winit::dpi::{PhysicalPosition, PhysicalSize};

#[cfg(windows)]
fn work_area(
    monitor: &winit::monitor::MonitorHandle,
) -> Option<(PhysicalPosition<i32>, PhysicalSize<u32>)> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITORINFO,
    };
    use winit::platform::windows::MonitorHandleExtWindows;

    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let handle = HMONITOR(monitor.hmonitor() as _);
    // SAFETY: info is writable and cbSize matches the buffer.
    if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        return None;
    }
    let rect = info.rcWork;
    Some((
        PhysicalPosition::new(rect.left, rect.top),
        PhysicalSize::new(
            (rect.right - rect.left) as u32,
            (rect.bottom - rect.top) as u32,
        ),
    ))
}

#[cfg(windows)]
fn visible_frame(
    window: &Window,
) -> Option<(PhysicalSize<u32>, PhysicalPosition<i32>)> {
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::GetWindowRect,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window.window_handle().ok()?;
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return None;
    };
    let hwnd = HWND(raw.hwnd.get() as _);
    let mut outer = RECT::default();
    let mut frame = RECT::default();
    // SAFETY: the HWND is borrowed from the live window and both output
    // buffers are RECTs, as required by DWMWA_EXTENDED_FRAME_BOUNDS.
    unsafe {
        GetWindowRect(hwnd, &mut outer).ok()?;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    if frame.right <= frame.left || frame.bottom <= frame.top {
        return None;
    }

    // set_outer_position includes invisible resize borders on Windows.
    Some((
        PhysicalSize::new(
            (frame.right - frame.left) as u32,
            (frame.bottom - frame.top) as u32,
        ),
        PhysicalPosition::new(frame.left - outer.left, frame.top - outer.top),
    ))
}
