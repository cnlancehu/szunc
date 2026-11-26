use std::fmt::Display;

use crate::{
    app::Reconnect,
    logging::error,
    service::{network_watcher::NetworkWatcher, power_watcher::PowerWatcher},
};

/// Own native subscriptions for the lifetime of the GUI session.
pub(in crate::ui) struct SystemWatchers {
    _network: Option<NetworkWatcher>,
    _power: Option<PowerWatcher>,
}

impl SystemWatchers {
    pub(in crate::ui) fn start(reconnect: &Reconnect) -> Self {
        Self {
            _network: registered(
                NetworkWatcher::new(reconnect.network_changed.clone()),
                "网络变化",
            ),
            _power: registered(
                PowerWatcher::new(reconnect.resumed.clone()),
                "睡眠唤醒",
            ),
        }
    }
}

fn registered<T>(result: Result<T, impl Display>, name: &str) -> Option<T> {
    result
        .inspect_err(|error| error!("Reconnect", "无法监听{name}：{error}"))
        .ok()
}
