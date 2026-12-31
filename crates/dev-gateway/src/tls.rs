use std::future::Future;
use std::io::BufReader;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt as _;
use tracing::{debug, error};

use crate::config::TlsConfig;

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const GRACEFUL_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_CLOSE_NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);

/// Builds a `TlsAcceptor` from configured PEM files, or generates a throwaway
/// self-signed localhost certificate when `self_signed = true` (dev only).
pub fn build_tls_acceptor(tls: &TlsConfig) -> Result<TlsAcceptor, String> {
    let (certs, key) = if tls.self_signed {
        generate_self_signed()?
    } else {
        let cert_path = tls
            .cert_path
            .as_ref()
            .ok_or_else(|| "TLS cert_path is required when self_signed = false".to_string())?;
        let key_path = tls
            .key_path
            .as_ref()
            .ok_or_else(|| "TLS key_path is required when self_signed = false".to_string())?;
        load_pem_pair(cert_path, key_path)?
    };

    let mut server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("Failed to build TLS server configuration: {e}"))?;

    // Explicitly negotiate HTTP/1.1 to match the upstream pool and WebSocket upgrades.
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

/// Serves TLS-terminated HTTP/1.1 connections (with upgrade support and bounded
/// graceful draining) over a TCP listener using an `axum::Router`.
pub async fn serve_tls<F>(
    tcp_listener: TcpListener,
    app: axum::Router,
    acceptor: TlsAcceptor,
    shutdown: F,
) -> Result<(), std::io::Error>
where
    F: Future<Output = ()>,
{
    let make_service = app.into_make_service_with_connect_info::<SocketAddr>();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut tasks = JoinSet::new();

    tokio::pin!(shutdown);

    loop {
        // Reap finished connection tasks so memory stays bounded.
        while tasks.try_join_next().is_some() {}

        tokio::select! {
            _ = &mut shutdown => break,
            accepted = tcp_listener.accept() => {
                let (stream, addr) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        error!("Failed to accept connection: {err}");
                        continue;
                    }
                };

                let acceptor = acceptor.clone();
                let mut conn_shutdown = shutdown_rx.clone();
                let tower_service = match make_service.clone().oneshot(addr).await {
                    Ok(service) => service,
                    Err(err) => {
                        error!("Failed to build service for {addr}: {err}");
                        continue;
                    }
                };

                tasks.spawn(async move {
                    let tls_stream = match tokio::time::timeout(
                        TLS_HANDSHAKE_TIMEOUT,
                        acceptor.accept(stream),
                    )
                    .await
                    {
                        Ok(Ok(stream)) => ShutdownTlsStream::new(stream),
                        Ok(Err(err)) => {
                            debug!("TLS handshake failed for {addr}: {err}");
                            return;
                        }
                        Err(_) => {
                            debug!("TLS handshake timed out for {addr}");
                            return;
                        }
                    };

                    let io = TokioIo::new(tls_stream);
                    let hyper_service = TowerToHyperService::new(tower_service);
                    let conn = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(HEADER_READ_TIMEOUT)
                        .serve_connection(io, hyper_service)
                        .with_upgrades();
                    tokio::pin!(conn);

                    let result = tokio::select! {
                        res = conn.as_mut() => res,
                        _ = conn_shutdown.changed() => {
                            conn.as_mut().graceful_shutdown();
                            conn.await
                        }
                    };

                    if let Err(err) = result {
                        debug!("TLS connection ended with error for {addr}: {err}");
                    }
                });
            }
        }
    }

    // Stop accepting new connections and allow in-flight requests to drain cleanly.
    drop(tcp_listener);
    let _ = shutdown_tx.send(true);

    let _ = tokio::time::timeout(GRACEFUL_DRAIN_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;

    Ok(())
}

fn load_pem_pair(
    cert_path: &std::path::Path,
    key_path: &std::path::Path,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let cert_file = std::fs::File::open(cert_path).map_err(|e| {
        format!(
            "Failed to open TLS cert file {}: {}",
            cert_path.display(),
            e
        )
    })?;
    let certs = rustls_pemfile::certs(&mut BufReader::new(cert_file))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            format!(
                "Failed to parse TLS certs from {}: {}",
                cert_path.display(),
                e
            )
        })?;
    if certs.is_empty() {
        return Err(format!("No certificates found in {}", cert_path.display()));
    }

    let key_file = std::fs::File::open(key_path)
        .map_err(|e| format!("Failed to open TLS key file {}: {}", key_path.display(), e))?;
    let key = rustls_pemfile::private_key(&mut BufReader::new(key_file))
        .map_err(|e| format!("Failed to parse TLS key from {}: {}", key_path.display(), e))?
        .ok_or_else(|| format!("No private key found in {}", key_path.display()))?;

    Ok((certs, key))
}

fn generate_self_signed() -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String>
{
    let rcgen::CertifiedKey { cert, key_pair } = rcgen::generate_simple_self_signed(vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ])
    .map_err(|e| format!("Failed to generate self-signed certificate: {e}"))?;

    Ok((
        vec![CertificateDer::from(cert.der().to_vec())],
        PrivateKeyDer::try_from(key_pair.serialize_der())
            .map_err(|e| format!("Failed to encode self-signed private key: {e}"))?,
    ))
}

/// Wraps a `tokio_rustls::server::TlsStream` so that a bounded TLS `close_notify`
/// is sent when the connection finishes, avoiding abrupt-disconnect errors on
/// strict TLS clients (such as Windows Schannel).
struct ShutdownTlsStream {
    inner: Option<TlsStream<TcpStream>>,
}

impl ShutdownTlsStream {
    fn new(inner: TlsStream<TcpStream>) -> Self {
        Self { inner: Some(inner) }
    }
}

impl AsyncRead for ShutdownTlsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(self.inner.as_mut().expect("alive during read")).poll_read(cx, buf)
    }
}

impl AsyncWrite for ShutdownTlsStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(self.inner.as_mut().expect("alive during write")).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(self.inner.as_mut().expect("alive during flush")).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(self.inner.as_mut().expect("alive during shutdown")).poll_shutdown(cx)
    }
}

impl Drop for ShutdownTlsStream {
    fn drop(&mut self) {
        let Some(mut inner) = self.inner.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        tokio::task::spawn(async move {
            let _ = tokio::time::timeout(TLS_CLOSE_NOTIFY_TIMEOUT, inner.shutdown()).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TlsConfig;

    #[test]
    fn generates_self_signed_acceptor() {
        rustls::crypto::ring::default_provider()
            .install_default()
            .ok();

        let tls = TlsConfig {
            cert_path: None,
            key_path: None,
            self_signed: true,
        };

        assert!(build_tls_acceptor(&tls).is_ok());
    }

    #[test]
    fn rejects_missing_paths_when_not_self_signed() {
        rustls::crypto::ring::default_provider()
            .install_default()
            .ok();

        let tls = TlsConfig {
            cert_path: None,
            key_path: None,
            self_signed: false,
        };

        assert!(build_tls_acceptor(&tls).is_err());
    }
}
