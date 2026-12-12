use std::fmt::Debug;

use super::Reconnect;
use crate::{
    logging::error,
    service::{network_watcher::NetworkWatcher, power_watcher::PowerWatcher},
};

/// Own native subscriptions for the lifetime of the GUI session.
pub(crate) struct SystemWatchers {
    _network: Option<NetworkWatcher>,
    _power: Option<PowerWatcher>,
}

impl Reconnect {
    pub(crate) fn watch_system_events(&self) -> SystemWatchers {
        SystemWatchers {
            _network: registered(
                NetworkWatcher::new(self.network_changed.clone()),
                "网络变化",
            ),
            _power: registered(
                PowerWatcher::new(self.resumed.clone()),
                "睡眠唤醒",
            ),
        }
    }
}

fn registered<T>(result: Result<T, impl Debug>, name: &str) -> Option<T> {
    result
        .inspect_err(|error| error!("无法监听{name}", details: error))
        .ok()
}
