use std::path::PathBuf;

use axum::Router;
use soh_server::app::{AppState, router};
use soh_core::{Config, Db};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;


const DEFAULT_CONFIG: &str = "/config/settings.json";
const DEFAULT_BIND: &str = "0.0.0.0:8080";

#[tokio::main]
async fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--healthcheck") {
        let address = std::env::var("SOH_BIND").unwrap_or_else(|_| DEFAULT_BIND.to_string());
        let target = address
            .rsplit_once(':')
            .map(|(_, port)| format!("127.0.0.1:{port}"))
            .unwrap_or_else(|| "127.0.0.1:8080".to_string());
        match std::net::TcpStream::connect(&target) {
            Ok(mut stream) => {
                use std::io::{Read, Write};
                let request = "GET /health HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n";
                if stream.write_all(request.as_bytes()).is_err() {
                    std::process::exit(1);
                }
                let mut response = String::new();
                let _ = stream.read_to_string(&mut response);
                if response.starts_with("HTTP/1.0 200") || response.starts_with("HTTP/1.1 200") {
                    std::process::exit(0);
                }
                std::process::exit(1);
            }
            Err(_) => std::process::exit(1),
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,soh_server=info,soh_core=info")),
        )
        .with_target(false)
        .init();

    if let Err(message) = run().await {
        tracing::error!(error = %message, "startup failed");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let config_path = std::env::var("SOH_CONFIG")
        .or_else(|_| std::env::var("STORIESONHAND_CONFIG"))
        .unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
    let config = Config::load(&config_path).map_err(|e| e.to_string())?;
    let assets_dir = std::env::var("SOH_ASSETS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let bundled = PathBuf::from("/app/assets");
            if bundled.join("index.html").is_file() {
                bundled
            } else {
                PathBuf::from("assets")
            }
        });
    if !assets_dir.join("index.html").is_file() {
        return Err(format!(
            "assets directory {} does not contain index.html (set SOH_ASSETS_DIR)",
            assets_dir.display()
        ));
    }

    let db_path = config.database_path();
    if !db_path.is_file() {
        return Err(format!(
            "database {} does not exist; refusing to create a fresh schema (restore or point SOH_DATA_DIR at existing data)",
            db_path.display()
        ));
    }
    let db = Db::open(&db_path).map_err(|e| e.to_string())?;
    let version = db.schema_version().map_err(|e| e.to_string())?;
    if version == 0 {
        return Err(format!(
            "{} has no schema_version row; is it a Stories on Hand database?",
            db_path.display()
        ));
    }
    let tables = db.table_names().map_err(|e| e.to_string())?;
    tracing::info!(schema_version = version, tables = tables.len(), "database opened");
    tracing::info!(
        public_url = %config.public_url,
        health_mode = config.health_mode(),
        "configuration loaded"
    );

    let state = AppState::new(config, db, assets_dir);
    let bind = std::env::var("SOH_BIND").unwrap_or_else(|_| DEFAULT_BIND.to_string());
    let listener = TcpListener::bind(&bind)
        .await
        .map_err(|e| format!("cannot bind {bind}: {e}"))?;
    tracing::info!(%bind, "listening");

    let mut worker_config = (*state.config).clone();
    if let Ok(settings) =
        soh_core::connections::ConnectionSettings::load(&worker_config.raw, &worker_config.data_dir)
    {
        worker_config.raw = settings.raw_config();
    }
    let workers = soh_server::workers::Supervisor::start_from_env_with_reader(
        std::sync::Arc::new(worker_config),
        state.db.clone(),
        state.reader_transport.clone(),
    )
    .await
    .map_err(|e| format!("cannot start background workers: {e}"))?;
    let application: Router = router(state);
    let serve_result = axum::serve(
        listener,
        application.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(shutdown_signal())
        .await;
    workers.shutdown().await;
    serve_result.map_err(|e| e.to_string())?;
    tracing::info!("shutdown complete");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
