use std::{convert::Infallible, ptr::NonNull};

use block2::RcBlock;
use objc2::{
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use tokio::sync::mpsc::Sender;

pub struct PowerWatcher {
    center: Retained<NSNotificationCenter>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl PowerWatcher {
    pub fn new(tx: Sender<()>) -> Result<Self, Infallible> {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let handler = RcBlock::new(move |_: NonNull<NSNotification>| {
            let _ = tx.try_send(());
        });
        // SAFETY: The center copies the block. It only captures a Send + Sync
        // sender, so AppKit can deliver on the posting thread.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                None,
                &handler,
            )
        };
        Ok(Self { center, observer })
    }
}

impl Drop for PowerWatcher {
    fn drop(&mut self) {
        // SAFETY: This is the exact token returned by this center.
        unsafe { self.center.removeObserver((*self.observer).as_ref()) }
    }
}
