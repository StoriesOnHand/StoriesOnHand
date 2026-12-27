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
    if std::env::args().skip(1).any(|arg| arg == "--verify-connections") {
        if let Err(message) = verify_connections().await {
            eprintln!("connection verification failed: {message}");
            std::process::exit(1);
        }
        return;
    }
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

async fn verify_connections() -> Result<(), String> {
    let config_path = std::env::var("SOH_CONFIG")
        .or_else(|_| std::env::var("STORIESONHAND_CONFIG"))
        .unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
    let config = Config::load(&config_path).map_err(|e| e.to_string())?;
    let settings = soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
        .map_err(|e| e.to_string())?;
    let described = settings.describe().map_err(|e| e.to_string())?;
    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for item in &described {
        let id = item["id"].as_str().unwrap_or("");
        let configured = item["configured"].as_bool().unwrap_or(false);
        if !configured {
            missing.push(id.to_string());
            continue;
        }
        rows.push(serde_json::json!({
            "id": id,
            "name": item["name"],
            "configured": true,
            "status": "checking",
        }));
    }
    let raw = settings.raw_config();
    let health = tokio::task::spawn_blocking(move || soh_core::services::health(&raw))
        .await
        .map_err(|e| e.to_string())?;
    let mut all_ok = true;
    for row in &mut rows {
        let id = row["id"].as_str().unwrap_or("");
        if let Some(probe) = health.iter().find(|p| p["id"].as_str() == Some(id)) {
            row["status"] = probe["status"].clone();
            row["message"] = probe["message"].clone();
            if probe["status"].as_str() != Some("connected") {
                all_ok = false;
            }
        } else {
            row["status"] = serde_json::json!("missing");
            row["message"] = serde_json::json!("Connection was not probed.");
            all_ok = false;
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "connections": rows,
            "notConfigured": missing,
            "allConfiguredConnected": all_ok,
        }))
        .map_err(|e| e.to_string())?
    );
    if !all_ok {
        std::process::exit(2);
    }
    Ok(())
}

async fn run() -> Result<(), String> {
    let demo = std::env::var("SOH_DEMO_MODE").ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    let config_path = std::env::var("SOH_CONFIG")
        .or_else(|_| std::env::var("STORIESONHAND_CONFIG"))
        .unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
    if !std::path::Path::new(&config_path).is_file() {
        if demo {
            bootstrap_demo_first_run(&config_path)?;
        } else {
            bootstrap_first_run(&config_path)?;
        }
    }
    let mut config = Config::load(&config_path).map_err(|e| e.to_string())?;
    if demo && config.raw.get("demo").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err("SOH_DEMO_MODE requires a dedicated settings file marked demo=true; personal settings are refused".into());
    }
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

    let setup_required = demo
        || config
            .raw
            .get("setup_required")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    if demo {
        config.raw["demo"] = serde_json::json!(true);
        config.raw["setup_required"] = serde_json::json!(false);
    }
    let db_path = config.database_path();
    if !db_path.is_file() && !setup_required {
        return Err(format!(
            "database {} does not exist; refusing to create a fresh schema (restore or point SOH_DATA_DIR at existing data)",
            db_path.display()
        ));
    }
    let db = Db::open(&db_path).map_err(|e| e.to_string())?;
    let mut version = db.schema_version().map_err(|e| e.to_string())?;
    let trial = soh_server::workers::ui_trial();
    if trial && (version != soh_core::schema::LATEST || demo || setup_required) {
        return Err("UI trial requires an existing installation at the current schema".into());
    }
    if version == 0 && setup_required {
        version = db
            .write(|conn| {
                if demo {
                    let owner = config
                        .raw
                        .get("owner")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    soh_core::accounts::ensure_schema(conn, &owner)
                        .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))?;
                }
                soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)
            })
            .map_err(|e| e.to_string())?;
        tracing::info!(schema_version = version, demo, "initialized fresh database");
    }
    if version == 0 {
        return Err(format!(
            "{} has no schema_version row; is it a Stories on Hand database?",
            db_path.display()
        ));
    }
    if version < soh_core::schema::LATEST {
        version = db
            .write(|conn| {
                soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)
            })
            .map_err(|e| e.to_string())?;
        tracing::info!(schema_version = version, "migrated existing database");
    }
    let (refreshed, parked, promoted) = db.write(|conn| {
        if trial {
            return Ok((0, 0, 0));
        }
        conn.execute_batch(soh_core::release_dates::SCHEMA)?;
        soh_core::release_dates::migrate_columns(conn)?;
        let refreshed = soh_core::release_dates::sync_all(conn)
            .map_err(soh_core::Error::Invalid)?;
        let reclass = soh_core::release_dates::reclassify(conn, &soh_core::calendar::today_utc())
            .map_err(soh_core::Error::Invalid)?;
        Ok((
            refreshed,
            reclass.demoted.len(),
            reclass.promoted.len(),
        ))
    }).map_err(|e| e.to_string())?;
    {
        tracing::info!(
            release_rows_refreshed = refreshed,
            jobs_parked_unreleased = parked,
            jobs_promoted_released = promoted,
            "release-date awareness applied"
        );
    }
    let tables = db.table_names().map_err(|e| e.to_string())?;
    tracing::info!(schema_version = version, tables = tables.len(), "database opened");
    if !trial && let Ok(retired) = db.write(|conn| {
        soh_core::diagnostics::Diagnostics
            .retire_legacy(conn)
            .map_err(|error| soh_core::Error::Invalid(error.to_string()))
    }) {
        if retired > 0 {
            tracing::info!(problems = retired, "retired legacy Python-era problems");
        }
    }
    if demo {
        soh_server::app::seed_demo_data(&db)
            .map_err(|error| format!("cannot seed isolated demo data: {error}"))?;
    }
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
    let mut worker_options = soh_server::workers::WorkerOptions::from_env();
    if demo {
        worker_options.enabled = false;
    }
    let workers = soh_server::workers::Supervisor::start_with_events(
        std::sync::Arc::new(worker_config),
        state.db.clone(),
        worker_options,
        Some(state.reader_transport.clone()),
        Some(state.library_events.clone()),
    )
    .await
    .map_err(|e| format!("cannot start background workers: {e}"))?;
    spawn_memory_logger();
    let application: Router = router(state.clone());
    let restart_notify = state.restart_notify.clone();
    let serve_result = axum::serve(
        listener,
        application.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(shutdown_signal(restart_notify))
        .await;
    workers.shutdown().await;
    serve_result.map_err(|e| e.to_string())?;
    tracing::info!("shutdown complete");
    Ok(())
}

/// Log process RSS / peak RSS / thread count once at startup and every 60
/// seconds, so memory regressions are visible in container logs and can be
/// charted without waiting for an OOM kill.
fn spawn_memory_logger() {
    let log = || {
        let memory = soh_core::memory::stats();
        tracing::info!(
            rss_mb = memory.rss_mb(),
            peak_rss_mb = memory.peak_rss_mb(),
            threads = memory.threads,
            "process memory"
        );
    };
    log();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // first tick fires immediately; already logged above
        loop {
            ticker.tick().await;
            log();
        }
    });
}

/// Create a dedicated, synthetic-only settings file for the isolated preview.
/// It refuses to reuse an existing data directory or database.
fn bootstrap_demo_first_run(config_path: &str) -> Result<(), String> {
    let data_dir = std::env::var("SOH_DATA_DIR")
        .or_else(|_| std::env::var("STORIESONHAND_DATA_DIR"))
        .unwrap_or_else(|_| "/data".to_string());
    let data_dir_path = PathBuf::from(&data_dir);
    if data_dir_path.join("settings.json").is_file()
        || data_dir_path.join("gather.sqlite3").is_file()
    {
        return Err(format!(
            "{} already contains application state; choose a new isolated SOH_DATA_DIR for the demo",
            data_dir_path.display()
        ));
    }
    std::fs::create_dir_all(&data_dir_path).map_err(|e| {
        format!(
            "cannot create demo data directory {}: {e}",
            data_dir_path.display()
        )
    })?;
    let public_url = std::env::var("SOH_PUBLIC_URL")
        .or_else(|_| std::env::var("STORIESONHAND_PUBLIC_URL"))
        .unwrap_or_else(|_| "http://localhost:18187".to_string());
    let public_url = public_url.trim().trim_end_matches('/').to_string();
    let parsed = url::Url::parse(&public_url)
        .map_err(|_| "SOH_PUBLIC_URL must be a valid http(s) URL".to_string())?;
    let local = parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("localhost" | "127.0.0.1")
        );
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.scheme() != "https" && !local)
    {
        return Err("SOH_PUBLIC_URL must use HTTPS, or HTTP on localhost only".to_string());
    }
    let settings = serde_json::json!({
        "public_url": public_url,
        "data_dir": data_dir,
        "session_secret": soh_core::auth::url_token(48),
        "owner": {"username": "demo", "display_name": "Demo Visitor", "password_hash": "demo$only"},
        "demo": true,
        "setup_required": false,
        "media_providers": {},
        "user_directory": {},
        "services": {},
        "download_clients": {},
        "planned_folders": [],
        "engine": {"configured": false},
        "library_inventory": {"enabled": false, "path_mappings": {}, "reading_roots": [], "interval_seconds": 600}
    });
    soh_core::web_core_misc::write_bootstrap_config(std::path::Path::new(config_path), &settings)
        .map_err(|e| format!("cannot create isolated demo configuration at {config_path}: {e}"))?;
    tracing::info!(config = %config_path, data_dir = %data_dir, "isolated demo configuration created");
    Ok(())
}

/// Create the pre-configuration settings file and one-time setup code for a
/// brand-new installation. Existing installations (configuration present) are
/// never modified here.
fn bootstrap_first_run(config_path: &str) -> Result<(), String> {
    let data_dir = std::env::var("SOH_DATA_DIR")
        .or_else(|_| std::env::var("STORIESONHAND_DATA_DIR"))
        .unwrap_or_else(|_| "/data".to_string());
    let data_dir_path = PathBuf::from(&data_dir);
    if data_dir_path.join("settings.json").is_file() {
        return Err(format!(
            "{} contains settings.json but no configuration exists at {config_path}; set SOH_CONFIG to that file instead of starting fresh",
            data_dir_path.display()
        ));
    }
    soh_core::onboarding_ext::FirstRunState::open(&data_dir_path)
        .map_err(|e| format!("cannot prepare first-run setup in {}: {e}", data_dir_path.display()))?;
    let public_url = std::env::var("SOH_PUBLIC_URL")
        .or_else(|_| std::env::var("STORIESONHAND_PUBLIC_URL"))
        .unwrap_or_else(|_| "http://localhost:18187".to_string());
    let public_url = public_url.trim().trim_end_matches('/').to_string();
    let parsed = url::Url::parse(&public_url)
        .map_err(|_| "SOH_PUBLIC_URL must be a valid http(s) URL".to_string())?;
    let local = parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1"));
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.scheme() != "https" && !local)
    {
        return Err("SOH_PUBLIC_URL must use HTTPS, or HTTP on localhost only".to_string());
    }
    let settings = serde_json::json!({
        "public_url": public_url,
        "data_dir": data_dir,
        "session_secret": soh_core::auth::url_token(48),
        "owner": {"username": "", "password_hash": ""},
        "setup_required": true,
        "media_providers": {},
        "user_directory": {},
        "services": {},
        "download_clients": {},
        "planned_folders": [],
        "engine": {
            "configured": true,
            "test_library": "/testing",
            "existing_root": "/library",
            "downloads_root": "/downloads",
            "library_root": "/library",
            "import_mode": "isolated"
        },
        "library_inventory": {
            "enabled": true,
            "path_mappings": {},
            "reading_roots": [],
            "interval_seconds": 600
        }
    });
    soh_core::web_core_misc::write_bootstrap_config(std::path::Path::new(config_path), &settings)
        .map_err(|e| format!("cannot create first-run configuration at {config_path}: {e}"))?;
    tracing::info!(
        config = %config_path,
        data_dir = %data_dir,
        "first-run setup required; the one-time code is in {}/setup-code.txt",
        data_dir
    );
    Ok(())
}

async fn shutdown_signal(restart_notify: std::sync::Arc<tokio::sync::Notify>) {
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
    let restart = async {
        restart_notify.notified().await;
    };
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
        _ = restart => {
            tracing::info!("in-app restart requested");
        },
    }
    tracing::info!("shutdown signal received");
}