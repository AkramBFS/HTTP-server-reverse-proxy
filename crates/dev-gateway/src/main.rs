mod client;
mod config;
mod errors;
mod middleware;
mod proxy;
mod routes;
mod tls;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{extract::State, routing::get, Json, Router};
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::signal;
use tracing::{error, info};
use tracing_subscriber::{fmt, EnvFilter};

use crate::config::GatewayConfig;
use crate::proxy::GatewayState;

#[derive(Serialize)]
struct GatewayHealth {
    status: &'static str,
    routes: usize,
    scheme: &'static str,
}

async fn health_handler(State(state): State<GatewayState>) -> Json<GatewayHealth> {
    Json(GatewayHealth {
        status: "ok",
        routes: state.config.routes.len(),
        scheme: state.scheme,
    })
}

#[tokio::main]
async fn main() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();

    // Step 1: Load configuration from TOML or environment.
    let gateway_config = match GatewayConfig::load() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Initialization halted. Configuration loading failed: {err}");
            std::process::exit(1);
        }
    };

    // Step 2: Initialize structured logging with a sensible default filter.
    let level_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("dev_gateway=info,axum=info"));

    fmt().with_env_filter(level_filter).init();

    info!(
        "Starting dev-gateway on {}:{}",
        gateway_config.bind_host, gateway_config.bind_port
    );
    info!(
        "Loaded {} route(s); retry attempts: {}, backoff: {}ms",
        gateway_config.routes.len(),
        gateway_config.retry.attempts,
        gateway_config.retry.backoff_ms
    );
    for route in &gateway_config.routes {
        info!(
            "Routing {} -> {} (strip_prefix: {}, preserve_host: {})",
            route.path, route.target, route.strip_prefix, route.preserve_host
        );
    }

    // Step 3: Build the shared upstream client.
    let http_client = Arc::new(client::build_client());

    // Step 4: Prepare inbound TLS acceptor when configured.
    let tls_acceptor = match &gateway_config.tls {
        Some(tls_config) => match tls::build_tls_acceptor(tls_config) {
            Ok(acceptor) => {
                info!("Inbound TLS termination enabled");
                Some(acceptor)
            }
            Err(err) => {
                error!("TLS setup failed: {err}");
                std::process::exit(1);
            }
        },
        None => None,
    };

    let scheme = gateway_config.scheme();

    // Step 5: Build shared gateway state.
    let state = GatewayState {
        config: Arc::new(gateway_config.clone()),
        client: http_client,
        scheme,
    };

    // Step 6: Build the router with layered middleware.
    //   Outermost to innermost: logging (+ X-Request-Id) -> body limit -> timeout -> handler.
    let app = Router::new()
        .route("/_gateway/health", get(health_handler))
        .fallback(proxy::proxy_handler)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::limits::request_timeout,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::limits::body_limit,
        ))
        .layer(axum::middleware::from_fn(middleware::logging::log_requests))
        .with_state(state);

    // Step 7: Bind TCP listener (supports IPv4, IPv6, and hostnames such as "localhost").
    let tcp_listener = match TcpListener::bind((
        gateway_config.bind_host.as_str(),
        gateway_config.bind_port,
    ))
    .await
    {
        Ok(listener) => listener,
        Err(err) => {
            error!(
                "Failed to bind TCP listener on {}:{}: {}",
                gateway_config.bind_host, gateway_config.bind_port, err
            );
            std::process::exit(1);
        }
    };

    let bound_addr = tcp_listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| format!("{}:{}", gateway_config.bind_host, gateway_config.bind_port));
    info!("Dev Gateway listening on {scheme}://{bound_addr}");

    // Step 8: Launch server with graceful shutdown.
    let result = match tls_acceptor {
        Some(acceptor) => {
            tls::serve_tls(tcp_listener, app, acceptor, register_shutdown_signals()).await
        }
        None => {
            axum::serve(
                tcp_listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(register_shutdown_signals())
            .await
        }
    };

    if let Err(err) = result {
        error!("Runtime error encountered: {err}");
    }
}

/// Listens for standard termination signals from the operating system.
async fn register_shutdown_signals() {
    let ctrl_c_signal = async {
        signal::ctrl_c()
            .await
            .expect("Failed to initialize SIGINT listener");
    };

    #[cfg(unix)]
    let terminate_signal = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("Failed to initialize SIGTERM listener")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate_signal = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c_signal => {},
        _ = terminate_signal => {},
    }

    info!("Initiating graceful gateway shutdown...");
}
