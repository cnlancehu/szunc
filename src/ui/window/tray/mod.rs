use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use slint::winit_030::{CustomApplicationHandler, EventResult, winit};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder,
    TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

use super::show;
use crate::{logging::error, ui::App};

const ICON_RGBA: &[u8] = include_bytes!("../../../../assets/szunc-icon.rgba");
const SHOW: &str = "open";
const QUIT: &str = "quit";

#[derive(Default)]
pub(super) struct Tray {
    icon: Option<TrayIcon>,
    available: Arc<AtomicBool>,
}

impl Tray {
    pub(super) fn availability(&self) -> Arc<AtomicBool> {
        self.available.clone()
    }

    pub(super) fn bind(app: slint::Weak<App>) {
        let menu_app = app.clone();
        MenuEvent::set_event_handler(Some(Arc::new(
            move |event: MenuEvent| match event.id.0.as_str() {
                SHOW => show(menu_app.clone()),
                QUIT => {
                    let _ = slint::quit_event_loop();
                }
                _ => {}
            },
        )));

        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(app.clone());
            }
        }));
    }
}

impl CustomApplicationHandler for Tray {
    fn resumed(
        &mut self,
        _: &winit::event_loop::ActiveEventLoop,
    ) -> EventResult {
        if self.icon.is_none() {
            #[cfg(target_os = "macos")]
            crate::service::auto_start::capture_launch_event();
            match create_icon() {
                Ok(icon) => {
                    self.icon = Some(icon);
                    self.available.store(true, Ordering::Release);
                }
                Err(error) => {
                    error!(details: error, "无法创建系统托盘");
                }
            }
        }

        EventResult::Propagate
    }
}

fn create_icon() -> anyhow::Result<TrayIcon> {
    let icon = Icon::from_rgba(ICON_RGBA.to_vec(), 64, 64)?;
    let menu = Menu::with_items(&[
        &MenuItem::with_id(SHOW, "显示窗口", true, None),
        &MenuItem::with_id(QUIT, "退出", true, None),
    ])?;
    Ok(TrayIconBuilder::new()
        .with_title(crate::NAME)
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?)
}
