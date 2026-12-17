use std::{cell::Cell, net::Ipv4Addr, time::Duration};

use reqwest::Certificate;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig, crypto::aws_lc_rs::default_provider,
        pki_types::PrivatePkcs8KeyDer,
    },
    server::TlsStream,
};

use super::{security::CampusVerificationFailed, *};
use crate::networking::{INTERNAL_REQUEST_TIMEOUT, SRUN_HOST};

struct Campus {
    listener: TcpListener,
    acceptor: TlsAcceptor,
    cert: Certificate,
}

impl Campus {
    async fn new(host: &str) -> Self {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed([host.to_owned()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(signing_key.serialize_der());
        let config =
            ServerConfig::builder_with_provider(default_provider().into())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.der().clone()], key.into())
                .unwrap();
        Self {
            listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap(),
            acceptor: TlsAcceptor::from(std::sync::Arc::new(config)),
            cert: Certificate::from_der(cert.der()).unwrap(),
        }
    }

    fn builder(&self) -> ClientBuilder {
        campus_https_client_builder()
            .resolve(SRUN_HOST, self.listener.local_addr().unwrap())
            .tls_certs_only([self.cert.clone()])
    }

    async fn accept(&self) -> io::Result<TlsStream<TcpStream>> {
        let (socket, _) = self.listener.accept().await?;
        self.acceptor.accept(socket).await
    }
}

async fn headers(socket: &mut (impl AsyncRead + Unpin)) -> String {
    let mut lines = BufReader::new(socket).lines();
    let mut headers = String::new();
    loop {
        let line = lines.next_line().await.unwrap().unwrap();
        if line.is_empty() {
            return headers;
        }
        headers.push_str(&line);
        headers.push('\n');
    }
}

async fn gateway() -> (RequestBuilder, impl Future<Output = ()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!(
        "http://{}/login?wlanuserip=test",
        listener.local_addr().unwrap()
    );
    let request = client().post(url).basic_auth("test", Some("test"));
    (request, async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        assert!(headers(&mut socket).await.starts_with("POST /login?"));
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nLogin succeed.",
            )
            .await
            .unwrap();
    })
}

#[tokio::test]
async fn campus_client_rejects_http_before_connecting() {
    let campus = Campus::new(SRUN_HOST).await;
    let client = campus.builder().no_proxy().build().unwrap();
    tokio::select! {
        result = client.get(format!("http://{SRUN_HOST}/")).send() => {
            assert!(result.unwrap_err().is_builder());
        }
        _ = campus.listener.accept() => panic!("unexpected HTTP connection"),
    }
}

#[tokio::test]
async fn every_login_waits_for_fresh_https_headers_only() {
    let campus = Campus::new(SRUN_HOST).await;
    for status in [
        "302 Found\r\nLocation: https://net.szu.edu.cn/redirect",
        "503 Service Unavailable",
    ] {
        let (request, receive_login) = gateway().await;
        let submitted = Cell::new(false);
        let login = submit_login(
            request,
            DrComConfig::default().enhanced_security,
            || campus.builder(),
            || true,
            || submitted.set(true),
        );
        let serve = async {
            let mut tls = campus.accept().await.unwrap();
            assert_eq!(tls.get_ref().1.server_name(), Some(SRUN_HOST));
            let request = headers(&mut tls).await.to_ascii_lowercase();
            assert!(request.starts_with("get / http/1.1\n"));
            assert!(request.contains("\nhost: net.szu.edu.cn\n"));
            assert!(!request.contains("cookie:"));
            assert!(!request.contains("authorization:"));
            assert!(!submitted.get());
            // Leave the body outstanding until the login completes.
            let reply =
                format!("HTTP/1.1 {status}\r\nContent-Length: 100\r\n\r\n");
            tls.write_all(reply.as_bytes()).await.unwrap();
            receive_login.await;
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(login, serve)
        })
        .await
        .unwrap();
        result.unwrap();
        assert!(submitted.get());
    }
}

#[tokio::test]
async fn a_network_switch_invalidates_an_in_flight_success() {
    let campus = Campus::new(SRUN_HOST).await;
    let (request, _receive_login) = gateway().await;
    let current = Cell::new(true);
    let login = submit_login(
        request,
        true,
        || campus.builder(),
        || current.get(),
        || panic!("stale probe permitted submission"),
    );
    let switch = async {
        let mut tls = campus.accept().await.unwrap();
        headers(&mut tls).await;
        current.set(false);
        tls.write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
            .await
            .unwrap();
        tls
    };
    let (result, _tls) = tokio::join!(login, switch);
    assert!(result.unwrap_err().to_string().contains("网络已切换"));
}

#[tokio::test]
async fn disabled_security_submits_without_initializing_a_probe() {
    let (request, receive_login) = gateway().await;
    let login = submit_login(
        request,
        false,
        || panic!("unexpected probe"),
        || false,
        || {},
    );
    let (result, ()) = tokio::join!(login, receive_login);
    result.unwrap();
}

async fn expect_blocked(builder: ClientBuilder) -> anyhow::Error {
    let (request, _receive_login) = gateway().await;
    let error = submit_login(
        request,
        true,
        || builder,
        || true,
        || panic!("unexpected submission"),
    )
    .await
    .unwrap_err();
    assert!(error.is::<CampusVerificationFailed>());
    assert_eq!(
        format!("{error:#}"),
        "无法验证校园网环境，已取消本次登录。请检查网络连接后重试。"
    );
    let details = format!("{error:#?}");
    assert!(!details.contains("://"));
    assert!(!details.contains("wlanuserip"));
    error
}

#[tokio::test]
async fn client_initialization_failure_blocks_login() {
    expect_blocked(campus_https_client_builder().user_agent("\n")).await;
}

#[tokio::test]
async fn an_untrusted_chain_or_wrong_hostname_blocks_login() {
    let untrusted = Campus::new(SRUN_HOST).await;
    let wrong_host = Campus::new("wrong.invalid").await;
    for campus in [&untrusted, &wrong_host] {
        let builder = campus_https_client_builder()
            .resolve(SRUN_HOST, campus.listener.local_addr().unwrap())
            .tls_certs_only([wrong_host.cert.clone()]);
        let (_, handshake) =
            tokio::join!(expect_blocked(builder), campus.accept());
        assert!(handshake.is_err());
    }
}

#[tokio::test]
async fn a_tls_handshake_without_response_headers_does_not_pass() {
    let campus = Campus::new(SRUN_HOST).await;
    let close = async {
        let mut tls = campus.accept().await.unwrap();
        headers(&mut tls).await;
        tls.shutdown().await.unwrap();
    };
    tokio::join!(expect_blocked(campus.builder()), close);
}

#[tokio::test]
async fn an_unfinished_tls_handshake_times_out_before_submission() {
    let campus = Campus::new(SRUN_HOST).await;
    let stall = async {
        let (socket, _) = campus.listener.accept().await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        socket
    };
    let (error, _socket) =
        tokio::join!(expect_blocked(campus.builder()), stall);
    assert!(format!("{error:#?}").contains("超时"));
}

#[tokio::test]
async fn timeout_waiting_for_headers_blocks_login() {
    let campus = Campus::new(SRUN_HOST).await;
    let stall = async {
        let mut tls = campus.accept().await.unwrap();
        headers(&mut tls).await;
        tokio::time::pause();
        tokio::time::advance(INTERNAL_REQUEST_TIMEOUT).await;
        tls
    };
    let (error, _tls) = tokio::join!(expect_blocked(campus.builder()), stall);
    assert!(format!("{error:#?}").contains("超时"));
}
