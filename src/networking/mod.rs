use std::{sync::OnceLock, time::Duration};

pub mod drcom;
pub mod srun;

pub mod probe;

use reqwest::{ClientBuilder, redirect::Policy};

fn client_builder() -> ClientBuilder {
    ClientBuilder::new()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(15))
        .user_agent("Lance Service")
        .redirect(Policy::none())
}

/// HTTP client for internal network
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

    CLIENT.get_or_init(|| {
        client_builder()
            .no_proxy()
            .build()
            .expect("HTTP client should build")
    })
}

/// HTTP client for public internet
pub fn public_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

    CLIENT.get_or_init(|| {
        client_builder()
            .redirect(Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .https_only(true)
            .build()
            .expect("HTTP client should build")
    })
}

pub enum Status {
    Online,
    NeedDrComLogin(drcom::PortalRedirect),
    NeedSrunLogin(srun::PortalRedirect),
    Offline,
}
