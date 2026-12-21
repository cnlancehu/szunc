use std::{net::Ipv4Addr, sync::OnceLock, time::Duration};

pub mod drcom;
pub mod srun;

pub mod probe;

use reqwest::{ClientBuilder, redirect::Policy};

const SRUN_IP: Ipv4Addr = Ipv4Addr::new(172, 31, 63, 36);
const SRUN_HOST: &str = "net.szu.edu.cn";
const INTERNAL_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

fn client_builder() -> ClientBuilder {
    ClientBuilder::new()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(INTERNAL_REQUEST_TIMEOUT)
        .user_agent("Lance Service")
        .redirect(Policy::none())
}

fn campus_https_client_builder() -> ClientBuilder {
    // Keep the hostname in HTTPS URLs for SNI and certificate verification.
    client_builder()
        .https_only(true)
        .resolve(SRUN_HOST, (SRUN_IP, 443).into())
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
