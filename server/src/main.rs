//! The server binary: configuration from the environment, logging, the
//! listening socket and graceful shutdown.

use std::io::IsTerminal;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::ExitCode;

use midad_ota_server::{app, AppState, Config};
use tokio::net::TcpListener;
use tracing::{error, info, warn, Level};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

#[tokio::main]
async fn main() -> ExitCode {
    init_logging();
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(e) => {
            error!("configuration error: {e}");
            return ExitCode::FAILURE;
        }
    };
    describe(&config);

    let state = match AppState::new(config.clone()) {
        Ok(state) => state,
        Err(e) => {
            error!(data_dir = %config.data_dir.display(), "cannot open the data directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match bind(config.port) {
        Ok(listener) => listener,
        Err(e) => {
            error!(port = config.port, "cannot listen: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Ok(addr) = listener.local_addr() {
        info!(%addr, "listening");
    }

    // ConnectInfo gives handlers the TCP peer, used when no proxy header is set.
    let service = app(state).into_make_service_with_connect_info::<SocketAddr>();
    if let Err(e) = axum::serve(listener, service)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        error!("server error: {e}");
        return ExitCode::FAILURE;
    }
    info!("stopped");
    ExitCode::SUCCESS
}

/// Logs to stdout. `RUST_LOG` takes simple directives such as `debug` or
/// `info,tower_http=debug`; the default is `info`.
fn init_logging() {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|value| value.parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(Level::INFO));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(std::io::stdout().is_terminal()))
        .with(filter)
        .init();
}

/// Logs the effective configuration (never the token) and likely mistakes.
fn describe(config: &Config) {
    info!(data_dir = %config.data_dir.display(), keep_builds = config.keep_builds, "configuration");
    match &config.release_token {
        None => warn!("RELEASE_TOKEN is not set: uploads and publishing are disabled (503)"),
        Some(token) if token.len() < 16 => warn!("RELEASE_TOKEN is short; use a long random token"),
        Some(_) => {}
    }
    match &config.public_key {
        Some(key) => info!(key = %hex::encode(key.as_bytes()), "manifest signatures are verified"),
        None => warn!("OTA_PUBLIC_KEY is not set: manifest signatures are not verified"),
    }
    match &config.geoip_url {
        // The query string may carry an API key, so it is not logged.
        Some(url) => info!(
            url = url.split('?').next().unwrap_or_default(),
            "time-zone lookup enabled"
        ),
        None => info!("time-zone lookup disabled"),
    }
    // On Railway only a volume survives a redeploy.
    if std::env::var_os("RAILWAY_SERVICE_ID").is_some() {
        match std::env::var("RAILWAY_VOLUME_MOUNT_PATH") {
            Err(_) => {
                warn!("no Railway volume is attached: releases will be lost on the next deploy")
            }
            Ok(mount) if !config.data_dir.starts_with(&mount) => {
                warn!(%mount, "DATA_DIR is not on the Railway volume: releases will be lost on the next deploy");
            }
            Ok(_) => {}
        }
    }
}

/// Listens on `[::]` with IPv4 mapped in, so one socket serves both (Railway's
/// private network is IPv6-only). Falls back to `0.0.0.0` without IPv6.
fn bind(port: u16) -> std::io::Result<TcpListener> {
    match bind_dual_stack(port) {
        Ok(listener) => Ok(listener),
        Err(e) => {
            warn!("cannot listen on [::]:{port} ({e}); trying 0.0.0.0");
            let listener = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
            listener.set_nonblocking(true)?;
            TcpListener::from_std(listener)
        }
    }
}

fn bind_dual_stack(port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

/// Resolves on SIGTERM (what Railway sends before stopping a deployment) or
/// Ctrl-C. In-flight requests are then allowed to finish.
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    info!("shutting down; finishing in-flight requests");
}
