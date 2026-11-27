//! WinRT network status notifications.

use std::sync::Mutex;

use tokio::sync::watch;
use windows::{
    Networking::Connectivity::{
        NetworkConnectivityLevel, NetworkInformation,
        NetworkStatusChangedEventHandler,
    },
    core::{GUID, Result},
};

#[derive(PartialEq, Eq)]
struct Network {
    adapter: GUID,
    network: GUID,
    connectivity: NetworkConnectivityLevel,
}

fn current_network() -> Result<Network> {
    let profile = NetworkInformation::GetInternetConnectionProfile()?;
    let adapter = profile.NetworkAdapter()?;
    Ok(Network {
        adapter: adapter.NetworkAdapterId()?,
        network: adapter.NetworkItem()?.NetworkId()?,
        connectivity: profile.GetNetworkConnectivityLevel()?,
    })
}

pub struct NetworkWatcher {
    token: i64,
}

impl NetworkWatcher {
    pub fn new(tx: watch::Sender<u64>) -> Result<Self> {
        let previous = Mutex::new(current_network().ok());
        let handler = NetworkStatusChangedEventHandler::new(move |_| {
            let mut previous =
                previous.lock().unwrap_or_else(|err| err.into_inner());
            let current = current_network().ok();
            if current.is_none() || *previous != current {
                let switched = match (&*previous, &current) {
                    (Some(a), Some(b)) => {
                        a.adapter != b.adapter || a.network != b.network
                    }
                    // Windows can have no identifiable default route during a switch.
                    _ => true,
                };
                *previous = current;
                // A connectivity-level change on the same path can share a running probe.
                tx.send_modify(|generation| {
                    if switched {
                        *generation = generation.wrapping_add(1);
                    }
                });
            }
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
