use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use http_body_util::BodyExt as _;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Debug)]
struct AcceptAnyCert;

impl ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[tokio::test]
async fn proxies_https_with_pem_cert_and_forwarded_proto() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();

    let dir = TempDirGuard::new("dev-gw-tls-pem");
    let rcgen::CertifiedKey { cert, key_pair } =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_path = dir.0.join("cert.pem");
    let key_path = dir.0.join("key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key_pair.serialize_pem()).unwrap();

    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let upstream_app = axum::Router::new().fallback(|req: Request<Body>| async move {
        let proto = req
            .headers()
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("missing")
            .to_string();
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(proto))
            .unwrap()
    });
    let _upstream_task = tokio::spawn(async move {
        let _ = axum::serve(upstream, upstream_app).await;
    });

    let port = free_port().await;
    let config_path = dir.0.join("gateway.toml");
    // Use relative PEM filenames to verify config-relative path resolution too.
    std::fs::write(
        &config_path,
        format!(
            "[server]\nhost = \"127.0.0.1\"\nport = {port}\n\n[server.tls]\ncert_path = \"cert.pem\"\nkey_path = \"key.pem\"\n\n[[routes]]\npath = \"/\"\ntarget = \"http://{upstream_addr}\"\nstrip_prefix = false\n"
        ),
    )
    .unwrap();

    let _gw = spawn_gateway(&config_path);
    wait_for_port(port).await;

    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(cert.der().to_vec()))
        .unwrap();
    let client_config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();

    let (status, headers, body) = send_https_get(port, client_config.clone(), "/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"https", "X-Forwarded-Proto must be https");
    assert!(headers.contains_key("x-request-id"));

    let (health_status, _, health_body) =
        send_https_get(port, client_config, "/_gateway/health").await;
    assert_eq!(health_status, StatusCode::OK);
    let health_json: serde_json::Value = serde_json::from_slice(&health_body).unwrap();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["routes"], 1);
    assert_eq!(health_json["scheme"], "https");
}

#[tokio::test]
async fn proxies_https_with_self_signed_cert() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();

    let dir = TempDirGuard::new("dev-gw-tls-self");
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let upstream_app = axum::Router::new().fallback(|req: Request<Body>| async move {
        let proto = req
            .headers()
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("missing")
            .to_string();
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(proto))
            .unwrap()
    });
    let _upstream_task = tokio::spawn(async move {
        let _ = axum::serve(upstream, upstream_app).await;
    });

    let port = free_port().await;
    let config_path = dir.0.join("gateway.toml");
    std::fs::write(
        &config_path,
        format!(
            "[server]\nhost = \"127.0.0.1\"\nport = {port}\n\n[server.tls]\nself_signed = true\n\n[[routes]]\npath = \"/\"\ntarget = \"http://{upstream_addr}\"\nstrip_prefix = false\n"
        ),
    )
    .unwrap();

    let _gw = spawn_gateway(&config_path);
    wait_for_port(port).await;

    let client_config = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCert))
        .with_no_client_auth();

    let (status, _, body) = send_https_get(port, client_config, "/hello").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"https");
}

async fn send_https_get(
    port: u16,
    client_config: rustls::ClientConfig,
    path: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let connector = TlsConnector::from(Arc::new(client_config));
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let server_name = ServerName::try_from("localhost").unwrap().to_owned();
    let tls_stream = connector.connect(server_name, stream).await.unwrap();

    let (mut sender, conn) = http1::handshake(TokioIo::new(tls_stream)).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let resp = sender
        .send_request(
            axum::http::Request::builder()
                .uri(path)
                .header("host", format!("localhost:{port}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes().to_vec();
    (parts.status, parts.headers, bytes)
}

fn spawn_gateway(config_path: &std::path::Path) -> ChildGuard {
    let child = Command::new(env!("CARGO_BIN_EXE_dev-gateway"))
        .env("GATEWAY_CONFIG", config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    ChildGuard(child)
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn wait_for_port(port: u16) {
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gateway did not bind in time");
}
