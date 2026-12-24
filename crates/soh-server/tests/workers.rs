use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use soh_core::{Config, Db};
use soh_server::workers::{Supervisor, WORKER_NAMES, WorkerOptions, WorkerStatus, worker_interval};

/// Wait until every worker has recorded at least one tick. Fixed sleeps are
/// not enough when the whole workspace runs in parallel: a slow first tick
/// (SQLite contention, scheduler pressure) left the status table empty and
/// the old test panicked on `.find(..).unwrap()`.
async fn wait_for_all_workers(supervisor: &Supervisor, timeout: Duration) -> Vec<WorkerStatus> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let status = supervisor.status().unwrap();
        let ready = WORKER_NAMES
            .iter()
            .all(|name| status.iter().any(|row| row.name == *name && row.ticks > 0));
        if ready {
            return status;
        }
        if tokio::time::Instant::now() >= deadline {
            let seen: Vec<String> = status
                .iter()
                .map(|row| format!("{}={}", row.name, row.ticks))
                .collect();
            panic!("workers did not tick within {timeout:?}; seen: {seen:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Poll until every worker's tick count is strictly above `baseline`.
async fn wait_for_more_ticks(
    supervisor: &Supervisor,
    baseline: &[WorkerStatus],
    timeout: Duration,
) -> Vec<WorkerStatus> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let status = supervisor.status().unwrap();
        let progressed = WORKER_NAMES.iter().all(|name| {
            let initial = baseline
                .iter()
                .find(|row| row.name == *name)
                .map(|row| row.ticks)
                .unwrap_or(0);
            status
                .iter()
                .find(|row| row.name == *name)
                .is_some_and(|row| row.ticks > initial)
        });
        if progressed {
            return status;
        }
        if tokio::time::Instant::now() >= deadline {
            let seen: Vec<String> = status
                .iter()
                .map(|row| format!("{}={}", row.name, row.ticks))
                .collect();
            panic!("workers stopped ticking within {timeout:?}; seen: {seen:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}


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
    // Fast uniform cadence: every worker runs at `tick` with no stagger or
    // skip-backoff so supervisor lifecycle tests finish quickly.
    WorkerOptions {
        enabled: true,
        tick: Duration::from_millis(20),
        backup_start_delay: Duration::ZERO,
        max_concurrent: 2,
        cadence: false,
        stagger: false,
    }
}

#[test]
fn production_cadence_keeps_queue_responsive_and_slows_pollers() {
    let options = WorkerOptions {
        enabled: true,
        tick: Duration::from_secs(15),
        backup_start_delay: Duration::from_secs(120),
        max_concurrent: 2,
        cadence: true,
        stagger: true,
    };
    let expected = [
        ("acquisition", 15),
        ("notifications", 30),
        ("subtitles", 30),
        ("reader-accounts", 60),
        ("plex-watchlist", 60),
        ("release-feed", 300),
        ("backups", 300),
        ("list-sync", 600),
        ("inventory", 900),
        ("metadata-refresh", 3600),
        ("updates", 3600),
    ];
    for (name, seconds) in expected {
        assert_eq!(
            worker_interval(name, &options),
            Duration::from_secs(seconds),
            "unexpected cadence for {name}"
        );
    }
    // Slow workers are the ones that poll externally or rescan; acquisition
    // must stay the fastest.
    assert!(worker_interval("metadata-refresh", &options) > worker_interval("acquisition", &options));
}

#[tokio::test]
async fn supervisor_runs_all_scheduled_ticks() {
    let (_dir, config, db) = fixture();
    let supervisor = Supervisor::start(config, db.clone(), fast()).await.unwrap();
    let status = wait_for_all_workers(&supervisor, Duration::from_secs(15)).await;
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
    let before = wait_for_all_workers(&first, Duration::from_secs(15)).await;
    let second = Supervisor::start(config, db, fast()).await.unwrap();
    let second_status = wait_for_more_ticks(&second, &before, Duration::from_secs(15)).await;
    for name in WORKER_NAMES {
        let initial = before.iter().find(|row| row.name == name).unwrap().ticks;
        let later = second_status
            .iter()
            .find(|row| row.name == name)
            .unwrap()
            .ticks;
        assert!(later > initial, "first supervisor stopped ticking {name}");
    }
    // The second supervisor records its ownership attempt on its first loop;
    // wait for that instead of assuming it already ran.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if WORKER_NAMES
            .iter()
            .all(|name| second.owned(name) == Some(false))
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let owned: Vec<String> = WORKER_NAMES
                .iter()
                .map(|name| format!("{name}={:?}", second.owned(name)))
                .collect();
            panic!("second supervisor did not settle its ownership: {owned:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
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
    wait_for_all_workers(&supervisor, Duration::from_secs(15)).await;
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
