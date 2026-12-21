use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use soh_core::{Config, Db};
use soh_server::workers::{Supervisor, WORKER_NAMES, WorkerOptions};

fn fixture() -> (tempfile::TempDir, Arc<Config>, Arc<Db>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize(conn)?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url":"http://localhost:8080",
        "session_secret":"0123456789abcdef0123456789abcdef",
        "owner":{"username":"owner","password_hash":"pbkdf2:sha256$1$x$y"},
        "data_dir":dir.path(),
        "engine":{"configured":false}
    }))
    .unwrap();
    (dir, Arc::new(config), Arc::new(db))
}

fn fast() -> WorkerOptions {
    WorkerOptions {
        enabled: true,
        tick: Duration::from_millis(20),
        backup_start_delay: Duration::ZERO,
    }
}

#[tokio::test]
async fn supervisor_runs_all_scheduled_ticks() {
    let (_dir, config, db) = fixture();
    let supervisor = Supervisor::start(config, db.clone(), fast()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(140)).await;
    let status = supervisor.status().unwrap();
    for name in WORKER_NAMES {
        let row = status.iter().find(|row| row.name == name).unwrap();
        assert!(row.ticks > 0, "{name} did not tick");
    }
    supervisor.shutdown().await;
}

#[tokio::test]
async fn lease_prevents_a_second_supervisor_from_ticking() {
    let (_dir, config, db) = fixture();
    let first = Supervisor::start(config.clone(), db.clone(), fast())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let before = first.status().unwrap();
    let second = Supervisor::start(config, db, fast()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let second_status = second.status().unwrap();
    for name in WORKER_NAMES {
        let initial = before.iter().find(|row| row.name == name).unwrap().ticks;
        let later = second_status
            .iter()
            .find(|row| row.name == name)
            .unwrap()
            .ticks;
        assert!(later > initial, "first supervisor stopped ticking {name}");
        assert_eq!(second.owned(name), Some(false));
    }
    second.shutdown().await;
    first.shutdown().await;
}

#[tokio::test]
async fn disabled_supervisor_spawns_no_workers() {
    let (_dir, config, db) = fixture();
    // SAFETY: the other tests pass explicit options and never read this variable.
    unsafe { std::env::set_var("SOH_DISABLE_WORKERS", "1") };
    let options = WorkerOptions::from_env();
    unsafe { std::env::remove_var("SOH_DISABLE_WORKERS") };
    assert!(!options.enabled);
    let supervisor = Supervisor::start(config, db, options).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(supervisor.status().unwrap().is_empty());
    assert_eq!(supervisor.task_count(), 0);
    supervisor.shutdown().await;
}

#[tokio::test]
async fn shutdown_releases_leases_and_stops_ticks() {
    let (_dir, config, db) = fixture();
    let supervisor = Supervisor::start(config.clone(), db.clone(), fast())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    supervisor.shutdown().await;
    let stopped: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT coalesce(sum(ticks),0) FROM worker_status",
            [],
            |row| row.get(0),
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let still_stopped: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT coalesce(sum(ticks),0) FROM worker_status",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stopped, still_stopped);
    let leases: i64 = db
        .read()
        .unwrap()
        .query_row("SELECT count(*) FROM worker_lock", [], |row| row.get(0))
        .unwrap();
    assert_eq!(leases, 0);
}
