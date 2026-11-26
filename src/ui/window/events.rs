use std::time::Duration;

use slint::{
    ComponentHandle, Timer,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::event::{ElementState, Touch, TouchPhase, WindowEvent},
    },
};

use crate::ui::{App, WindowState};

pub(super) fn bind(app: &App) {
    let weak = app.as_weak();
    let mut first_redraw = Some(weak.clone());
    app.window().on_winit_window_event(move |_, event| {
        if matches!(event, WindowEvent::RedrawRequested)
            && let Some(weak) = first_redraw.take()
        {
            // Paint the opening state before starting the fade.
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = weak.upgrade() {
                    app.global::<WindowState>().set_opening(false);
                }
            });
        }

        let keyboard = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed() => true,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(Touch {
                phase: TouchPhase::Started,
                ..
            })
            | WindowEvent::Focused(false) => false,
            _ => return EventResult::Propagate,
        };
        if let Some(app) = weak.upgrade() {
            app.global::<WindowState>().set_keyboard_input(keyboard);
        }
        EventResult::Propagate
    });
}
