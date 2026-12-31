mod config;
mod errors;
mod handlers;
mod models;
mod routes;

use tokio::net::TcpListener;
use tokio::signal;
use tracing::{error, info};
use tracing_subscriber::{fmt, EnvFilter};

use crate::config::AppConfig;
use crate::routes::{create_router, AppState};

#[tokio::main]
async fn main() {
    let system_config = match AppConfig::load() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Initialization halted. Configuration loading failed: {err}");
            std::process::exit(1);
        }
    };

    let level_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        let trace_level = if system_config.environment == "development" {
            "todo_api=debug,axum=info"
        } else {
            "todo_api=info,axum=warn"
        };
        EnvFilter::new(trace_level)
    });

    fmt().with_env_filter(level_filter).init();

    info!(
        "Bootstrapping server environment: {}",
        system_config.environment
    );

    let application_router = create_router(AppState::new());

    let tcp_listener = match TcpListener::bind((
        system_config.server_host.as_str(),
        system_config.server_port,
    ))
    .await
    {
        Ok(listener) => listener,
        Err(err) => {
            error!(
                "Failed to bind TCP listener on {}:{}: {}",
                system_config.server_host, system_config.server_port, err
            );
            std::process::exit(1);
        }
    };

    let bound_addr = tcp_listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| {
            format!(
                "{}:{}",
                system_config.server_host, system_config.server_port
            )
        });
    info!("HTTP Server listening on http://{bound_addr}");

    if let Err(err) = axum::serve(tcp_listener, application_router)
        .with_graceful_shutdown(register_shutdown_signals())
        .await
    {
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

    info!("Initiating graceful server shutdown...");
}
