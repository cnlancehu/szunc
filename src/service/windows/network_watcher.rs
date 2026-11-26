//! WinRT network status notifications.

use tokio::sync::mpsc::Sender;
use windows::{
    Networking::Connectivity::{
        NetworkInformation, NetworkStatusChangedEventHandler,
    },
    core::Result,
};

pub struct NetworkWatcher {
    token: i64,
}

impl NetworkWatcher {
    pub fn new(tx: Sender<()>) -> Result<Self> {
        let handler = NetworkStatusChangedEventHandler::new(move |_| {
            let _ = tx.try_send(());
            Ok(())
        });

        let token = NetworkInformation::NetworkStatusChanged(&handler)?;

        Ok(Self { token })
    }
}

impl Drop for NetworkWatcher {
    fn drop(&mut self) {
        let _ = NetworkInformation::RemoveNetworkStatusChanged(self.token);
    }
}
