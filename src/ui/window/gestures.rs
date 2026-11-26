use slint::{
    ComponentHandle,
    winit_030::{
        WinitWindowAccessor, winit::window::ResizeDirection as WinitDirection,
    },
};

use crate::ui::{App, ResizeDirection, WindowActions};

pub(super) fn bind(app: &App) {
    let actions = app.global::<WindowActions>();
    let weak = app.as_weak();
    actions.on_start_resize(move |direction| {
        if let Some(app) = weak.upgrade() {
            app.window().with_winit_window(|window| {
                let _ = window.drag_resize_window(resize_direction(direction));
            });
        }
    });

    let weak = app.as_weak();
    actions.on_start_drag(move || {
        if let Some(app) = weak.upgrade() {
            app.window().with_winit_window(|window| {
                let _ = window.drag_window();
            });
        }
    });
}

fn resize_direction(direction: ResizeDirection) -> WinitDirection {
    match direction {
        ResizeDirection::North => WinitDirection::North,
        ResizeDirection::East => WinitDirection::East,
        ResizeDirection::South => WinitDirection::South,
        ResizeDirection::West => WinitDirection::West,
        ResizeDirection::NorthEast => WinitDirection::NorthEast,
        ResizeDirection::NorthWest => WinitDirection::NorthWest,
        ResizeDirection::SouthEast => WinitDirection::SouthEast,
        ResizeDirection::SouthWest => WinitDirection::SouthWest,
    }
}
