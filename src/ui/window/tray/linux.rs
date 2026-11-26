use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ksni::{
    Handle, Icon, MenuItem, OfflineReason, TrayMethods, menu::StandardItem,
};
use slint::{ComponentHandle, Weak};
use tokio::{runtime::Runtime, time::timeout};

use crate::{
    logging::{log_error, warn},
    ui::App,
};

const ICON_RGBA: &[u8] = include_bytes!("../../../../assets/szunc-icon.rgba");
const REGISTER_TIMEOUT: Duration = Duration::from_secs(2);

struct Tray {
    app: Weak<App>,
    available: Arc<AtomicBool>,
}

pub(in crate::ui) struct Registration(Handle<Tray>);

impl Drop for Registration {
    fn drop(&mut self) {
        drop(self.0.shutdown());
    }
}

pub(in crate::ui) fn register(
    app: &App,
    available: Arc<AtomicBool>,
    runtime: &Runtime,
) -> Option<Registration> {
    let tray = Tray {
        app: app.as_weak(),
        available: available.clone(),
    };
    // The UI starts using the flag after registration returns. An offline
    // callback during registration can already clear it.
    available.store(true, Ordering::Release);
    let error = match runtime
        .block_on(async { timeout(REGISTER_TIMEOUT, tray.spawn()).await })
    {
        Ok(Ok(handle)) => return Some(Registration(handle)),
        Ok(Err(error)) => error.to_string(),
        Err(_) => "注册超时".into(),
    };
    available.store(false, Ordering::Release);
    warn!("Tray", "无法注册系统托盘：{error}");
    None
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        crate::IDENTIFIER.into()
    }

    fn title(&self) -> String {
        crate::NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![Icon {
            width: 64,
            height: 64,
            data: ICON_RGBA
                .chunks_exact(4)
                .flat_map(|rgba| [rgba[3], rgba[0], rgba[1], rgba[2]])
                .collect(),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        super::show(self.app.clone());
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "显示窗口".into(),
                activate: Box::new(|tray: &mut Self| {
                    super::show(tray.app.clone())
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "退出".into(),
                activate: Box::new(|_| {
                    let _ = slint::quit_event_loop();
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.available.store(false, Ordering::Release);
        log_error!(
            "Tray",
            "无法安排托盘掉线后的恢复操作",
            self.app.upgrade_in_event_loop(|app| {
                if !app.window().is_visible() {
                    log_error!("Tray", "无法恢复窗口", app.window().show());
                }
            })
        );
        false
    }
}
