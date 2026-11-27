use std::{cell::RefCell, io, ptr::NonNull};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::{rc::Retained, runtime::AnyObject};
use tokio::sync::watch;

// Network.framework exposes the monitor and path as Objective-C OS objects.
#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut AnyObject;
    fn nw_path_monitor_set_queue(monitor: &AnyObject, queue: &DispatchQueue);
    fn nw_path_monitor_set_update_handler(
        monitor: &AnyObject,
        handler: &DynBlock<dyn Fn(NonNull<AnyObject>)>,
    );
    fn nw_path_is_equal(a: &AnyObject, b: &AnyObject) -> bool;
    fn nw_path_monitor_start(monitor: &AnyObject);
    fn nw_path_monitor_cancel(monitor: &AnyObject);
}

pub struct NetworkWatcher(Retained<AnyObject>);

impl NetworkWatcher {
    pub fn new(tx: watch::Sender<u64>) -> io::Result<Self> {
        // SAFETY: The create rule transfers one strong reference.
        let monitor =
            unsafe { Retained::from_raw(nw_path_monitor_create()) }
                .ok_or_else(|| io::Error::other("无法创建网络路径监听器"))?;
        let queue = DispatchQueue::new("hk.lance.szunc.network", None);
        let previous = RefCell::new(None::<Retained<AnyObject>>);
        let handler = RcBlock::new(move |path: NonNull<AnyObject>| {
            // SAFETY: Network.framework provides a live path on this serial queue.
            let path = unsafe { Retained::retain(path.as_ptr()) }
                .expect("non-null network path");
            let mut previous = previous.borrow_mut();
            if let Some(last) = &*previous
                && !unsafe { nw_path_is_equal(last, &path) }
            {
                tx.send_modify(|generation| {
                    *generation = generation.wrapping_add(1)
                });
            }
            *previous = Some(path);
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
