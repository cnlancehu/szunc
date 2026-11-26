//! Win32 suspend/resume notifications.

use std::ffi::c_void;

use tokio::sync::mpsc::Sender;
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
            RegisterSuspendResumeNotification,
            UnregisterSuspendResumeNotification,
        },
        UI::WindowsAndMessaging::{
            DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC,
        },
    },
    core::Result,
};

struct PowerContext {
    tx: Sender<()>,
}

pub struct PowerWatcher {
    handle: HPOWERNOTIFY,
    registration:
        Option<(Box<PowerContext>, Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>)>,
}

unsafe extern "system" fn power_callback(
    context: *const c_void,
    event_type: u32,
    _setting: *const c_void,
) -> u32 {
    if event_type == PBT_APMRESUMEAUTOMATIC {
        // The registration owns this context until Windows stops calling it.
        let context = unsafe { &*context.cast::<PowerContext>() };

        let _ = context.tx.try_send(());
    }

    0
}

impl PowerWatcher {
    pub fn new(tx: Sender<()>) -> Result<Self> {
        let context = Box::new(PowerContext { tx });

        let mut params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_callback),
            Context: (&*context as *const PowerContext).cast_mut().cast(),
        });

        let handle = unsafe {
            RegisterSuspendResumeNotification(
                HANDLE(
                    (&mut *params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS)
                        .cast(),
                ),
                DEVICE_NOTIFY_CALLBACK,
            )?
        };

        Ok(Self {
            handle,
            registration: Some((context, params)),
        })
    }
}

impl Drop for PowerWatcher {
    fn drop(&mut self) {
        if let Err(error) =
            unsafe { UnregisterSuspendResumeNotification(self.handle) }
        {
            // Windows may still call the registration after an unsuccessful
            // unsubscribe.
            std::mem::forget(self.registration.take());
            crate::logging::error!(
                "Reconnect",
                "无法取消睡眠唤醒监听：{error}"
            );
        }
    }
}
