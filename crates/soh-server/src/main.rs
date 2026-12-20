use std::path::PathBuf;

use axum::Router;
use soh_server::app::{AppState, router};
use soh_core::{Config, Db};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;


const DEFAULT_CONFIG: &str = "/config/settings.json";
const DEFAULT_BIND: &str = "0.0.0.0:8000";

#[tokio::main]
async fn main() {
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
    let config_path = std::env::var("SOH_CONFIG").unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
    let config = Config::load(&config_path).map_err(|e| e.to_string())?;
    let assets_dir = std::env::var("SOH_ASSETS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("assets"));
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

    let application: Router = router(state);
    axum::serve(
        listener,
        application.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| e.to_string())?;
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
