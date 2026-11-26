use std::{cell::Cell, io, ptr::NonNull};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::{rc::Retained, runtime::AnyObject};
use tokio::sync::mpsc::Sender;

// Network.framework exposes the monitor and path as Objective-C OS objects.
#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut AnyObject;
    fn nw_path_monitor_set_queue(monitor: &AnyObject, queue: &DispatchQueue);
    fn nw_path_monitor_set_update_handler(
        monitor: &AnyObject,
        handler: &DynBlock<dyn Fn(NonNull<AnyObject>)>,
    );
    fn nw_path_monitor_start(monitor: &AnyObject);
    fn nw_path_monitor_cancel(monitor: &AnyObject);
}

pub struct NetworkWatcher(Retained<AnyObject>);

impl NetworkWatcher {
    pub fn new(tx: Sender<()>) -> io::Result<Self> {
        // SAFETY: The create rule transfers one strong reference.
        let monitor =
            unsafe { Retained::from_raw(nw_path_monitor_create()) }
                .ok_or_else(|| io::Error::other("无法创建网络路径监听器"))?;
        let queue = DispatchQueue::new("hk.lance.szunc.network", None);
        let initial = Cell::new(true);
        let handler = RcBlock::new(move |_: NonNull<AnyObject>| {
            // The first report describes the current path. The scheduler
            // already probes on startup. Subsequent path changes matter
            // even when both paths have the same connectivity status.
            if !initial.replace(false) {
                let _ = tx.try_send(());
            }
        });
        // SAFETY: The monitor retains the serial queue and copies the block.
        // The block owns its state, including during asynchronous cancellation.
        unsafe {
            nw_path_monitor_set_queue(&monitor, &queue);
            nw_path_monitor_set_update_handler(&monitor, &handler);
            nw_path_monitor_start(&monitor);
        }
        Ok(Self(monitor))
    }
}

impl Drop for NetworkWatcher {
    fn drop(&mut self) {
        // SAFETY: The monitor is still retained until Drop returns.
        unsafe { nw_path_monitor_cancel(&self.0) }
    }
}
