//! Background worker supervisor.
//!
//! Each worker owns a renewable SQLite lease, so multiple server containers may
//! share a data directory without dispatching the same work twice. Blocking
//! SQLite, filesystem and HTTP work is kept off Tokio's executor.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use soh_core::{Config, Db};

struct WorkerNotificationHttp;
impl soh_core::notification_settings::Transport for WorkerNotificationHttp {
    fn send(
        &self,
        request: &soh_core::notification_settings::DeliveryRequest,
    ) -> Result<u16, String> {
        let agent = soh_core::outbound::agent(0, None)?;
        let mut call = agent.post(&request.url);
        for (key, value) in &request.headers {
            call = call.set(key, value);
        }
        let response = if let Some(value) = &request.json {
            call.send_json(value.clone())
        } else if let Some(form) = &request.form {
            let pairs = form
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>();
            call.send_form(&pairs)
        } else {
            call.call()
        };
        match response {
            Ok(v) => Ok(v.status()),
            Err(ureq::Error::Status(code, _)) => Ok(code),
            Err(e) => Err(e.to_string()),
        }
    }
}
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Dedicated OS thread per worker.
///
/// The previous implementation called `tokio::task::spawn_blocking` for every
/// tick. Tokio's blocking pool retires idle threads, so each tick created (and
/// dropped) up to eleven OS threads. glibc gives every new thread its own
/// malloc arena (64 MiB reservation, tens of MiB touched for our JSON and
/// regex working sets) and keeps those arenas after the thread exits; RSS
/// climbed steadily with no plateau. Keeping one long-lived thread per worker
/// means a fixed, small set of arenas and no thread churn.
fn sleep_unless_shutdown(
    shutdown: &watch::Receiver<bool>,
    duration: Duration,
) -> bool {
    let deadline = std::time::Instant::now() + duration;
    loop {
        if *shutdown.borrow() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(200)));
    }
}

/// Bounds how many worker threads execute a tick at once. Worker loops stay on
/// their dedicated OS threads; this gate stops several slow ticks (release
/// feed, inventory, metadata refresh) from piling external calls together. A
/// waiting worker polls shutdown every 200 ms so stop stays responsive.
struct TickGate {
    active: Mutex<usize>,
    available: Condvar,
    permits: usize,
}

impl TickGate {
    fn new(permits: usize) -> Self {
        Self {
            active: Mutex::new(0),
            available: Condvar::new(),
            permits: permits.max(1),
        }
    }

    fn acquire(&self, shutdown: &watch::Receiver<bool>) -> bool {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if *shutdown.borrow() {
                return false;
            }
            if *active < self.permits {
                *active += 1;
                return true;
            }
            let (guard, _) = self
                .available
                .wait_timeout(active, Duration::from_millis(200))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            active = guard;
        }
    }

    fn release(&self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = active.saturating_sub(1);
        self.available.notify_one();
    }
}

pub const WORKER_NAMES: [&str; 12] = [
    "acquisition",
    "notifications",
    "release-feed",
    "subtitles",
    "list-sync",
    "backups",
    "inventory",
    "metadata-refresh",
    "profilarr-sync",
    "reader-accounts",
    "plex-watchlist",
    "updates",
];

const MAX_SKIP_BACKOFF: Duration = Duration::from_secs(900);

const SUPERVISOR_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS worker_lock(
 name TEXT PRIMARY KEY, owner TEXT NOT NULL, expires REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS worker_status(
 name TEXT PRIMARY KEY, ticks INTEGER NOT NULL DEFAULT 0,
 last_started REAL, last_finished REAL, last_result TEXT NOT NULL DEFAULT '',
 last_error TEXT NOT NULL DEFAULT ''
);
"#;

#[derive(Debug, Clone)]
pub struct WorkerOptions {
    pub enabled: bool,
    /// Base cadence. Acquisition runs at this interval; other workers run at a
    /// multiple of it (see [`worker_interval`]) unless individually overridden.
    pub tick: Duration,
    pub backup_start_delay: Duration,
    /// Upper bound on worker ticks executing at once (each worker runs on its
    /// own dedicated OS thread; see [`TickGate`]).
    pub max_concurrent: usize,
    /// Apply the per-worker cadence table (production). When false every worker
    /// runs at `tick` (used by fast supervisor tests).
    pub cadence: bool,
    /// Spread first ticks across one base interval instead of firing together.
    pub stagger: bool,
}

/// Per-worker cadence multipliers over the base tick (15 s by default).
///
/// Interactive queue/acquisition work stays responsive; feed, inventory,
/// metadata and update polling run minutes-to-hourly. Disabled or
/// unconfigured workers back off further dynamically in `worker_loop`.
fn cadence_multiple(name: &str) -> u32 {
    match name {
        "acquisition" => 1,       // 15 s
        "notifications" => 2,     // 30 s
        "subtitles" => 2,         // 30 s
        "reader-accounts" => 4,   // 60 s
        "plex-watchlist" => 4,    // 60 s
        "release-feed" => 20,     // 5 min
        "backups" => 20,          // 5 min
        "list-sync" => 40,        // 10 min
        "inventory" => 60,        // 15 min
        "metadata-refresh" => 240, // 1 hour
        "profilarr-sync" => 240,   // 1 hour; the stored schedule decides whether a run is due
        "updates" => 240,         // 1 hour
        _ => 1,
    }
}

fn env_interval(name: &str) -> Option<Duration> {
    let key = format!(
        "SOH_{}_TICK_SECONDS",
        name.replace('-', "_").to_uppercase()
    );
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_secs)
}

/// Effective cadence for one worker, including an explicit environment override.
pub fn worker_interval(name: &str, options: &WorkerOptions) -> Duration {
    let base = if options.cadence {
        options.tick.saturating_mul(cadence_multiple(name))
    } else {
        options.tick
    };
    env_interval(name).unwrap_or(base)
}

// Deployment-only switch. Fail closed on malformed values; remove to resume.
pub fn ui_trial() -> bool {
    std::env::var_os("SOH_UI_TRIAL").is_some_and(|value| value != "0")
}

impl WorkerOptions {
    pub fn from_env() -> Self {
        let enabled = !ui_trial() && std::env::var("SOH_DISABLE_WORKERS")
            .ok()
            .is_none_or(|value| !matches!(value.trim(), "1" | "true" | "yes" | "on"));
        let tick = std::env::var("SOH_WORKER_TICK_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(15));
        let backup_start_delay = std::env::var("SOH_BACKUP_START_DELAY_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(120));
        let max_concurrent = std::env::var("SOH_WORKER_MAX_CONCURRENT")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(2)
            .clamp(1, WORKER_NAMES.len());
        Self {
            enabled,
            tick,
            backup_start_delay,
            max_concurrent,
            cadence: true,
            stagger: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WorkerStatus {
    pub name: String,
    pub ticks: u64,
    pub last_started: Option<f64>,
    pub last_finished: Option<f64>,
    pub last_result: String,
    pub last_error: String,
}

pub struct Supervisor {
    db: Arc<Db>,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
    owned: Arc<Mutex<HashMap<String, bool>>>,
}

impl Supervisor {
    pub async fn start(
        config: Arc<Config>,
        db: Arc<Db>,
        options: WorkerOptions,
    ) -> Result<Self, String> {
        Self::start_with_reader(config, db, options, None).await
    }

    pub async fn start_with_reader(
        config: Arc<Config>,
        db: Arc<Db>,
        options: WorkerOptions,
        reader_transport: Option<Arc<dyn soh_core::reader_accounts::ReaderTransport>>,
    ) -> Result<Self, String> {
        Self::start_with_events(config, db, options, reader_transport, None).await
    }

    /// Starts the workers and forwards acquisition imports as live-event feed
    /// payloads on `library_events` (Bazarr library-sync analogue, row 151).
    pub async fn start_with_events(
        config: Arc<Config>,
        db: Arc<Db>,
        options: WorkerOptions,
        reader_transport: Option<Arc<dyn soh_core::reader_accounts::ReaderTransport>>,
        library_events: Option<tokio::sync::broadcast::Sender<Value>>,
    ) -> Result<Self, String> {
        if options.enabled {
            db.write(|conn| {
                conn.execute_batch(SUPERVISOR_SCHEMA)?;
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        }
        let (shutdown, receiver) = watch::channel(false);
        let owned = Arc::new(Mutex::new(HashMap::new()));
        let mut tasks = Vec::new();
        if options.enabled {
            let gate = Arc::new(TickGate::new(options.max_concurrent.clamp(1, WORKER_NAMES.len())));
            for (index, name) in WORKER_NAMES.into_iter().enumerate() {
                let interval = worker_interval(name, &options);
                let lease_seconds = interval.as_secs_f64().mul_add(4.0, 30.0).max(30.0);
                // Stagger first ticks across the base interval so eleven workers
                // do not all enter their first tick at the same instant.
                let stagger = if options.stagger {
                    options
                        .tick
                        .mul_f64(index as f64 / WORKER_NAMES.len() as f64)
                } else {
                    Duration::ZERO
                };
                let delay = if name == "backups" {
                    options.backup_start_delay
                } else {
                    stagger
                };
                let worker_config = config.clone();
                let worker_db = db.clone();
                let worker_shutdown = receiver.clone();
                let worker_owned = owned.clone();
                let worker_reader = reader_transport.clone();
                let worker_gate = gate.clone();
                let worker_events = library_events.clone();
                let cadence_enabled = options.cadence;
                tasks.push(tokio::task::spawn_blocking(move || {
                    worker_loop(
                        name,
                        worker_config,
                        worker_db,
                        interval,
                        delay,
                        lease_seconds,
                        cadence_enabled,
                        worker_gate,
                        worker_shutdown,
                        worker_owned,
                        worker_reader,
                        worker_events,
                    )
                }));
            }
        } else {
            tracing::info!("background workers disabled by SOH_DISABLE_WORKERS");
        }
        Ok(Self {
            db,
            shutdown,
            tasks,
            owned,
        })
    }

    pub async fn start_from_env(config: Arc<Config>, db: Arc<Db>) -> Result<Self, String> {
        Self::start(config, db, WorkerOptions::from_env()).await
    }

    pub async fn start_from_env_with_reader(
        config: Arc<Config>,
        db: Arc<Db>,
        reader_transport: Arc<dyn soh_core::reader_accounts::ReaderTransport>,
    ) -> Result<Self, String> {
        Self::start_with_reader(config, db, WorkerOptions::from_env(), Some(reader_transport)).await
    }

    pub async fn start_from_env_with_events(
        config: Arc<Config>,
        db: Arc<Db>,
        reader_transport: Arc<dyn soh_core::reader_accounts::ReaderTransport>,
        library_events: tokio::sync::broadcast::Sender<Value>,
    ) -> Result<Self, String> {
        Self::start_with_events(
            config,
            db,
            WorkerOptions::from_env(),
            Some(reader_transport),
            Some(library_events),
        )
        .await
    }

    pub fn task_count(&self) -> usize {
        self.tasks.len()
    }

    pub fn owned(&self, name: &str) -> Option<bool> {
        self.owned.lock().ok()?.get(name).copied()
    }

    pub fn status(&self) -> Result<Vec<WorkerStatus>, String> {
        if !self
            .db
            .table_exists("worker_status")
            .map_err(|e| e.to_string())?
        {
            return Ok(Vec::new());
        }
        let conn = self.db.read().map_err(|e| e.to_string())?;
        let mut statement = conn.prepare(
            "SELECT name,ticks,last_started,last_finished,last_result,last_error FROM worker_status ORDER BY name"
        ).map_err(|e| e.to_string())?;
        statement
            .query_map([], |row| {
                Ok(WorkerStatus {
                    name: row.get(0)?,
                    ticks: row.get::<_, i64>(1)?.max(0) as u64,
                    last_started: row.get(2)?,
                    last_finished: row.get(3)?,
                    last_result: row.get(4)?,
                    last_error: row.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        for task in self.tasks.drain(..) {
            if let Err(error) = task.await {
                tracing::warn!(%error, "worker task failed during shutdown");
            }
        }
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn owner_token(name: &str) -> String {
    use rand::RngCore;
    let mut random = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut random);
    format!(
        "{}-{}-{}",
        std::process::id(),
        name,
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

fn worker_loop(
    name: &'static str,
    config: Arc<Config>,
    db: Arc<Db>,
    interval: Duration,
    initial_delay: Duration,
    lease_seconds: f64,
    cadence_enabled: bool,
    gate: Arc<TickGate>,
    shutdown: watch::Receiver<bool>,
    owned: Arc<Mutex<HashMap<String, bool>>>,
    reader_transport: Option<Arc<dyn soh_core::reader_accounts::ReaderTransport>>,
    library_events: Option<tokio::sync::broadcast::Sender<Value>>,
) {
    if !initial_delay.is_zero() && sleep_unless_shutdown(&shutdown, initial_delay) {
        return;
    }
    let owner = owner_token(name);
    let mut acquired = acquire_lease(&db, name, &owner, lease_seconds).unwrap_or_else(|error| {
        tracing::warn!(worker=name, %error, "worker lease failed");
        false
    });
    if let Ok(mut map) = owned.lock() {
        map.insert(name.to_string(), acquired);
    }
    while !acquired {
        // A replacement container can briefly overlap the previous process's
        // lease. Keep waiting instead of exiting forever, otherwise a restart
        // silently disables every worker until the next restart.
        tracing::debug!(worker = name, "waiting for another instance's worker lease");
        if sleep_unless_shutdown(&shutdown, Duration::from_secs(2)) {
            return;
        }
        acquired = acquire_lease(&db, name, &owner, lease_seconds).unwrap_or_else(|error| {
            tracing::warn!(worker=name, %error, "worker lease failed");
            false
        });
        if acquired {
            if let Ok(mut map) = owned.lock() {
                map.insert(name.to_string(), true);
            }
        }
    }
    tracing::info!(worker = name, "background worker started");
    if name == "acquisition" {
        let result = db
            .write(|conn| {
                soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
                soh_core::engine::recover_worker(conn).map_err(soh_core::Error::Invalid)
            })
            .map_err(|error| error.to_string());
        if let Err(error) = result {
            tracing::warn!(worker=name, %error, "worker recovery failed");
        }
    }
    let mut skip_streak: u32 = 0;
    loop {
        if *shutdown.borrow() {
            break;
        }
        // Bound concurrent ticks so several slow workers (release feed,
        // inventory, metadata) do not multiply external work and memory spikes.
        if !gate.acquire(&shutdown) {
            break;
        }
        let started = now();
        let result = tick(name, &config, &db, reader_transport.as_deref(), library_events.as_ref());
        gate.release();
        let skipped = matches!(result.as_ref(), Ok(message) if message.starts_with("skipped"));
        if let Err(error) = record_tick(
            &db,
            name,
            started,
            result.as_deref().unwrap_or(""),
            result.as_ref().err().map(String::as_str).unwrap_or(""),
        ) {
            tracing::warn!(worker=name, %error, "worker status update failed");
        }
        match &result {
            Ok(message) => {
                let notable = name == "acquisition"
                    && !(message.starts_with("idle") || message.starts_with("skipped"));
                if notable {
                    tracing::info!(worker=name, result=%message, "worker tick complete");
                } else {
                    tracing::debug!(worker=name, result=%message, "worker tick complete");
                }
            }
            Err(error) => tracing::warn!(worker=name, %error, "worker tick failed"),
        }
        // Unconfigured/disabled workers (release feed off, backups disabled,
        // no reader service, ...) should not re-poll every base interval.
        if skipped {
            skip_streak = skip_streak.saturating_add(1);
        } else {
            skip_streak = 0;
        }
        let mut wait = interval;
        if cadence_enabled && skip_streak > 0 {
            let factor = 1u32 << skip_streak.min(4);
            wait = wait
                .saturating_mul(factor)
                .min(MAX_SKIP_BACKOFF)
                .max(interval);
        }
        let _ = renew_lease(&db, name, &owner, lease_seconds);
        if !sleep_with_renew(wait, &db, name, &owner, lease_seconds, &shutdown) {
            break;
        }
    }
    if let Err(error) = release_lease(&db, name, &owner) {
        tracing::warn!(worker=name, %error, "worker lease release failed");
    }
    tracing::info!(worker = name, "background worker stopped");
}

/// Sleep for `duration`, renewing the lease periodically so hour-long cadences
/// never leave a worker holding an expired lock between ticks. Returns false
/// when shutdown was requested.
fn sleep_with_renew(
    duration: Duration,
    db: &Db,
    name: &str,
    owner: &str,
    lease_seconds: f64,
    shutdown: &watch::Receiver<bool>,
) -> bool {
    let deadline = std::time::Instant::now() + duration;
    let chunk_cap = Duration::from_secs_f64((lease_seconds / 3.0).max(5.0));
    loop {
        if *shutdown.borrow() {
            return false;
        }
        let current = std::time::Instant::now();
        if current >= deadline {
            return true;
        }
        let chunk = (deadline - current).min(chunk_cap);
        if sleep_unless_shutdown(shutdown, chunk) {
            return false;
        }
        if std::time::Instant::now() < deadline {
            if let Err(error) = renew_lease(db, name, owner, lease_seconds) {
                tracing::warn!(worker=name, %error, "worker lease renewal failed");
            }
        }
    }
}

fn acquire_lease(db: &Db, name: &str, owner: &str, seconds: f64) -> Result<bool, String> {
    db.write(|conn| {
        let stamp = now();
        conn.execute(
            "INSERT INTO worker_lock(name,owner,expires) VALUES(?,?,?) ON CONFLICT(name) DO UPDATE SET owner=excluded.owner,expires=excluded.expires WHERE worker_lock.expires<=?",
            params![name, owner, stamp + seconds, stamp],
        )?;
        let held: Option<String> = conn.query_row("SELECT owner FROM worker_lock WHERE name=?", [name], |row| row.get(0)).optional()?;
        Ok(held.as_deref() == Some(owner))
    }).map_err(|error| error.to_string())
}

fn renew_lease(db: &Db, name: &str, owner: &str, seconds: f64) -> Result<(), String> {
    db.write(|conn| {
        conn.execute(
            "UPDATE worker_lock SET expires=? WHERE name=? AND owner=?",
            params![now() + seconds, name, owner],
        )?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

fn release_lease(db: &Db, name: &str, owner: &str) -> Result<(), String> {
    db.write(|conn| {
        conn.execute(
            "DELETE FROM worker_lock WHERE name=? AND owner=?",
            params![name, owner],
        )?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

fn record_tick(db: &Db, name: &str, started: f64, result: &str, error: &str) -> Result<(), String> {
    db.write(|conn| {
        conn.execute(
            "INSERT INTO worker_status(name,ticks,last_started,last_finished,last_result,last_error) VALUES(?,1,?,?,?,?) ON CONFLICT(name) DO UPDATE SET ticks=ticks+1,last_started=excluded.last_started,last_finished=excluded.last_finished,last_result=excluded.last_result,last_error=excluded.last_error",
            params![name, started, now(), result, error],
        )?;
        Ok(())
    }).map_err(|error| error.to_string())
}

pub fn tick_once(name: &str, config: &Config, db: &Db) -> Result<String, String> {
    tick(name, config, db, None, None)
}

fn tick(
    name: &str,
    config: &Config,
    db: &Db,
    reader_transport: Option<&dyn soh_core::reader_accounts::ReaderTransport>,
    library_events: Option<&tokio::sync::broadcast::Sender<Value>>,
) -> Result<String, String> {
    match name {
        "acquisition" => tick_acquisition(config, db, library_events),
        "notifications" => tick_notifications(config, db),
        "release-feed" => tick_release_feed(config, db),
        "subtitles" => tick_subtitles(config, db),
        "list-sync" => tick_list_sync(config, db),
        "backups" => tick_backups(config, db),
        "inventory" => tick_inventory(config, db),
        "metadata-refresh" => tick_metadata_refresh(config, db),
        "profilarr-sync" => tick_profilarr_sync(config, db),
        "reader-accounts" => tick_reader_accounts(config, db, reader_transport),
        "plex-watchlist" => tick_plex_watchlist(config, db),
        "updates" => tick_updates(config, db),
        _ => Err("unknown worker".into()),
    }
}

fn has_object(config: &Config, pointers: &[&str]) -> bool {
    pointers.iter().any(|pointer| {
        config
            .raw
            .pointer(pointer)
            .and_then(Value::as_object)
            .is_some_and(|value| !value.is_empty())
    })
}

fn tick_acquisition(
    config: &Config,
    db: &Db,
    library_events: Option<&tokio::sync::broadcast::Sender<Value>>,
) -> Result<String, String> {
    let effective = soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
        .map(|settings| settings.raw_config())
        .unwrap_or_else(|_| config.raw.clone());
    // Do not hold the global SQLite writer mutex across Prowlarr and downloader
    // HTTP calls or filesystem imports. That blocked every interactive write
    // for the whole tick. Database statements contend briefly via SQLite's
    // busy timeout instead; the worker retries on the next tick if needed.
    let conn = db.read().map_err(|error| error.to_string())?;
    let (message, events) = soh_core::engine_runtime::tick_with_events(&conn, &effective)?;
    if let Some(sender) = library_events {
        for event in events {
            let _ = sender.send(event);
        }
    }
    Ok(message)
}


fn tick_notifications(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| soh_core::notifications::initialize(conn).map_err(soh_core::Error::Invalid))
        .map_err(|e| e.to_string())?;
    let settings = soh_core::notification_settings::NotificationSettings::load(
        &config.data_dir,
        &config.session_secret,
    )
    .map_err(|e| e.to_string())?;
    let mut delivered = 0usize;
    for (identity, channel) in settings.delivery_channels() {
        if delivered >= 4 || channel["enabled"] != true {
            continue;
        }
        let owner = channel["owner"].as_i64().unwrap_or(-1);
        let revision = channel["revision"].as_str().unwrap_or("").to_string();
        let events = channel["events"].as_array().cloned().unwrap_or_default();
        if events.is_empty() { continue; }
        db.write(|conn| {
            let mut statement = conn.prepare("SELECT id,category,catalog_id FROM notification_event WHERE owner_id=? AND created>=? ORDER BY id LIMIT 40")?;
            let rows = statement.query_map(params![owner, now()-90.0*86400.0], |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,Option<i64>>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
            for (event_id, category, catalog_id) in rows {
                if !events.iter().any(|v|v.as_str()==Some(&category)) { continue; }
                // Tag-scoped channels only receive events for titles carrying
                // one of the selected tags; unscoped channels get everything.
                let tags: Vec<String> = catalog_id
                    .map(|id| soh_core::user_tags::tags_for_catalog_event(conn, id))
                    .unwrap_or_default();
                if !soh_core::notification_settings::channel_matches_tags(&channel, &tags) { continue; }
                conn.execute("INSERT OR IGNORE INTO notification_delivery(event_id,channel_id,revision) VALUES(?,?,?)",params![event_id,identity,revision])?;
            }
            Ok(())
        }).map_err(|e|e.to_string())?;
        let pending = db.write(|conn| {
            let mut statement=conn.prepare("SELECT e.id,e.category,e.title,e.message,e.catalog_id,d.attempts,d.revision FROM notification_delivery d JOIN notification_event e ON e.id=d.event_id WHERE d.channel_id=? AND d.state IN ('queued','retry') AND d.next_attempt<=? ORDER BY e.id LIMIT 4")?;
            Ok(statement.query_map(params![identity,now()],|row|Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,Option<i64>>(4)?,row.get::<_,i64>(5)?,row.get::<_,String>(6)?)))?.collect::<Result<Vec<_>,_>>()?)
        }).map_err(|e|e.to_string())?;
        for (event_id, category, title, message, catalog_id, attempts, saved_revision) in pending {
            if delivered >= 4 { break; }
            if saved_revision != revision {
                db.write(|conn| { conn.execute("UPDATE notification_delivery SET state='canceled' WHERE event_id=? AND channel_id=?",params![event_id,identity])?; Ok(()) }).map_err(|e|e.to_string())?;
                continue;
            }
            let kind=channel["kind"].as_str().unwrap_or("");
            if kind=="email" && settings.smtp().get("host").and_then(Value::as_str).unwrap_or("").is_empty() { continue; }
            let claimed=db.write(|conn| Ok(conn.execute("UPDATE notification_delivery SET state='sending',attempts=attempts+1 WHERE event_id=? AND channel_id=? AND state IN ('queued','retry')",params![event_id,identity])?)).map_err(|e|e.to_string())?;
            if claimed == 0 { continue; }
            let tags: Vec<String> = catalog_id
                .map(|id| db.read().map(|conn| soh_core::user_tags::tags_for_catalog_event(&conn, id)).unwrap_or_default())
                .unwrap_or_default();
            let event = json!({"id":event_id,"category":category,"title":title,"message":message,"catalog_id":catalog_id,"tags":tags});
            let outcome: Result<(), (&str,bool)> = if kind=="email" {
                if channel["verified"] != true { Err(("failed",false)) } else {
                    let subject=format!("Stories on Hand · {}",event["title"].as_str().unwrap_or(""));
                    let text=format!("{}\n{}/requests",event["message"].as_str().unwrap_or(""),config.public_url.trim_end_matches('/'));
                    crate::admin_service_routes::smtp_send(&settings.smtp(),channel["address"].as_str().unwrap_or(""),&subject,&text).map_err(|_|("retry",true))
                }
            } else {
                settings.deliver(&identity,&event,&config.public_url,&WorkerNotificationHttp).map(|_|()).map_err(|error| match error {
                    soh_core::notification_settings::NotificationSettingsError::Uncertain(_) => ("uncertain",false),
                    soh_core::notification_settings::NotificationSettingsError::Rejected{retry} => ("retry",retry),
                    _ => ("failed",false),
                })
            };
            let (state,delay)=match outcome {
                Ok(())=>("sent",0.0),
                Err(("uncertain",_))=>("uncertain",0.0),
                Err((_,true)) if attempts < 4 => ("retry",(30.0*2f64.powi(attempts as i32)).min(900.0)),
                Err(_)=>("failed",0.0),
            };
            db.write(|conn| {conn.execute("UPDATE notification_delivery SET state=?,next_attempt=? WHERE event_id=? AND channel_id=?",params![state,now()+delay,event_id,identity])?;Ok(())}).map_err(|e|e.to_string())?;
            delivered+=1;
        }
    }
    if delivered < 4 {
        if let Ok(push)=soh_core::webpush::BrowserPush::load(&config.data_dir,&config.session_secret) {
            for (identity,owner,revision) in push.delivery_subscriptions() {
                if delivered>=4 {break;}
                db.write(|conn| {let mut statement=conn.prepare("SELECT id FROM notification_event WHERE owner_id=? AND created>=? ORDER BY id LIMIT 40")?;let ids=statement.query_map(params![owner,now()-90.0*86400.0],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;for id in ids{conn.execute("INSERT OR IGNORE INTO notification_delivery(event_id,channel_id,revision) VALUES(?,?,?)",params![id,format!("webpush:{identity}"),revision])?;}Ok(())}).map_err(|e|e.to_string())?;
                let channel_id=format!("webpush:{identity}");
                let pending:Option<(i64,i64)>=db.write(|conn|Ok(conn.query_row("SELECT event_id,attempts FROM notification_delivery WHERE channel_id=? AND state IN ('queued','retry') AND next_attempt<=? ORDER BY event_id LIMIT 1",params![channel_id,now()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)).map_err(|e|e.to_string())?;
                let Some((event_id,attempts))=pending else{continue};
                db.write(|conn|{conn.execute("UPDATE notification_delivery SET state='sending',attempts=attempts+1 WHERE event_id=? AND channel_id=?",params![event_id,channel_id])?;Ok(())}).map_err(|e|e.to_string())?;
                let (state,delay)=match push.deliver(&identity,&crate::admin_service_routes::WebPushHttp){Ok(())=>("sent",0.0),Err(_) if attempts<4=>("retry",(30.0*2f64.powi(attempts as i32)).min(900.0)),Err(_)=>("failed",0.0)};
                db.write(|conn|{conn.execute("UPDATE notification_delivery SET state=?,next_attempt=? WHERE event_id=? AND channel_id=?",params![state,now()+delay,event_id,channel_id])?;Ok(())}).map_err(|e|e.to_string())?;
                delivered+=1;
            }
        }
    }
    Ok(format!("delivered {delivered} notifications"))
}

fn tick_release_feed(config: &Config, db: &Db) -> Result<String, String> {
    let enabled:Option<String>=db.read().map_err(|e|e.to_string())?.query_row("SELECT value FROM engine_setting WHERE key='release-feed-enabled'",[],|r|r.get(0)).optional().map_err(|e|e.to_string())?;
    if enabled.as_deref()!=Some("true"){return Ok("skipped: release feed disabled".into());}
    let eligible = db.write(|conn| {
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        soh_core::release_dates::reclassify(conn,&soh_core::calendar::today_utc()).map_err(soh_core::Error::Invalid)?;
        let mut stmt = conn.prepare("SELECT id FROM acquisition_job WHERE detached=0 AND client_id IS NULL AND state='waiting'")?;
        for id in stmt.query_map([],|r|r.get::<_,i64>(0))? {
            if soh_core::release_dates::approved(conn,id?).map_err(soh_core::Error::Invalid)? { return Ok(true); }
        }
        Ok(false)
    }).map_err(|e|e.to_string())?;
    if !eligible { return Ok("skipped: no eligible feed requests".into()); }
    let connections=soh_core::connections::ConnectionSettings::load(&config.raw,&config.data_dir).map_err(|e|e.to_string())?;
    let prowlarr=connections.current("prowlarr").map_err(|_|"Prowlarr unconfigured".to_string())?;
    let base=prowlarr.get("url").and_then(Value::as_str).unwrap_or("");
    let key=prowlarr.get("api_key").and_then(Value::as_str).unwrap_or("");
    if base.is_empty()||key.is_empty(){return Ok("skipped: Prowlarr unconfigured".into());}
    let transport=soh_core::release_feed::ProwlarrTransport::new(base,key).map_err(|e|e.message().to_string())?;
    let sources=soh_core::release_feed::discover_sources(&transport).map_err(|e|e.message().to_string())?;
    if sources.is_empty(){return Ok("release feed: no RSS sources".into());}
    let mut fetched=None;
    let mut last_error=String::new();
    for source in sources.iter().take(10){
        let provider=json!({"url":base,"protocol":source.protocol});
        match soh_core::release_feed::fetch_source(&transport,source,now(),|link,_|soh_core::services::safe_link(&provider,link)){
            Ok(releases)=>{fetched=Some(releases);break;}
            Err(error)=>{last_error=error.message().to_string();}
        }
    }
    let Some(releases)=fetched else{return Err(if last_error.is_empty(){"Prowlarr release feeds are unavailable.".into()}else{last_error});};
    let matched=db.write(|conn|{
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        soh_core::release_dates::reclassify(conn,&soh_core::calendar::today_utc()).map_err(soh_core::Error::Invalid)?;
        let mut statement=conn.prepare("SELECT j.id,j.catalog_id,c.title FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.detached=0 AND j.client_id IS NULL AND j.state='waiting' ORDER BY j.id LIMIT 20")?;
        let jobs=statement.query_map([],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
        drop(statement);
        let mut matched=0usize;
        for (job,catalog_id,title) in jobs {
            if !soh_core::release_dates::approved(conn,job).map_err(soh_core::Error::Invalid)? { continue; }
            // Tag-scoped feed rules: a configured tag selector only delivers
            // feed releases to titles carrying at least one selected tag.
            let tags=soh_core::user_tags::tags_for_catalog_event(conn,catalog_id);
            if !soh_core::tag_scopes::feed_allows_tags(conn,&tags) { continue; }
            let wanted=soh_core::acquisition::normalize(&title);
            let mut touched=false;
            for release in releases.iter().filter(|row|{let name=soh_core::acquisition::normalize(row["title"].as_str().unwrap_or(""));!wanted.is_empty()&&format!(" {name} ").contains(&format!(" {wanted} "))}).take(20) {
                let fingerprint=Sha256::digest(format!("{}\0{}",release["provider"].as_str().unwrap_or(""),release["guid"].as_str().unwrap_or("")).as_bytes()).iter().map(|b|format!("{b:02x}")).collect::<String>();
                let payload=release.to_string();
                let existing:Option<String>=conn.query_row("SELECT payload FROM acquisition_release WHERE job_id=? AND fingerprint=?",params![job,fingerprint],|r|r.get(0)).optional()?;
                match existing.as_deref() {
                    None=>{conn.execute("INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)",params![job,fingerprint,payload])?;matched+=1;touched=true;}
                    Some(old) if old!=payload=>{conn.execute("UPDATE acquisition_release SET payload=? WHERE job_id=? AND fingerprint=?",params![payload,job,fingerprint])?;matched+=1;touched=true;}
                    _=>{}
                }
            }
            // Only wake a waiting job when this feed actually delivered a new or
            // changed release. Reopening it for an already-assessed, ineligible
            // release makes the acquisition worker retry the same job forever.
            if touched {
                conn.execute("UPDATE acquisition_job SET state='retrying',message='A new release may match. Checking permissions and your library before downloading.',updated=? WHERE id=? AND state='waiting'",params![now().to_string(),job])?;
            }
        }
        conn.execute("INSERT INTO engine_setting(key,value) VALUES('release-feed-status',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[json!({"checkedAt":now(),"message":"Monitoring new releases through Prowlarr.","sources":sources.len(),"matched":matched}).to_string()])?;
        Ok(matched)
    }).map_err(|e|e.to_string())?;
    Ok(format!("release feed fetched {} releases, matched {matched}",releases.len()))
}

/// Processes and atomically writes a subtitle beside `media`, applies the
/// configured permissions and audio sync, and returns the saved path.
fn write_subtitle_sidecar(
    media: &std::path::Path,
    content: &[u8],
    policy: &soh_core::subtitles::SubtitlePolicy,
    hearing_impaired: bool,
    output_settings: &soh_core::subtitles::SubtitleOutputSettings,
) -> Result<std::path::PathBuf, String> {
    if !media.is_file() {
        return Err("subtitle video is unavailable".into());
    }
    let processed = soh_core::subtitles::process_subtitle_bytes(content, output_settings)
        .map_err(|e| format!("{e:?}"))?;
    let name = soh_core::subtitles::target_filename_with_suffix(
        media.file_name().and_then(|v| v.to_str()).unwrap_or("video.mkv"),
        policy,
        hearing_impaired,
        &output_settings.hearing_suffix,
    );
    let target = media.with_file_name(name);
    if target.exists() {
        return Err("matching subtitle already exists".into());
    }
    let pending = target.with_extension("srt.pending");
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)
            .map_err(|e| e.to_string())?;
        file.write_all(&processed).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&pending, &target).map_err(|e| e.to_string())?;
    soh_core::subtitles::set_subtitle_permissions(&target, output_settings.chmod)
        .map_err(|e| format!("{e:?}"))?;
    if output_settings.audio_sync {
        let _ = soh_core::subtitles::run_audio_sync(media, &target, output_settings);
    }
    Ok(target)
}

/// Automatic Whisper fallback: transcribe the video's own audio track with the
/// configured speech service/command and save it as a subtitle sidecar.
fn whisper_fallback(
    job: &soh_core::subtitles::SubtitleJob,
    speech: &Value,
    output_settings: &soh_core::subtitles::SubtitleOutputSettings,
) -> Result<std::path::PathBuf, String> {
    let media = std::path::Path::new(&job.media);
    if !media.is_file() {
        return Err("subtitle video is unavailable".into());
    }
    if !soh_core::speech::ready(speech) {
        return Err(
            "No matching subtitles were found and Whisper is not configured under Connections."
                .into(),
        );
    }
    let content = soh_core::speech::transcribe_media(media, &job.policy.language, speech)
        .map_err(|error| format!("Whisper subtitle generation failed: {}", error.message()))?;
    write_subtitle_sidecar(media, content.as_bytes(), &job.policy, false, output_settings)
}

fn tick_subtitles(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| {
        soh_core::subtitles::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))
    })
    .map_err(|e| e.to_string())?;
    let effective = soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
        .map(|settings| settings.raw_config())
        .unwrap_or_else(|_| config.raw.clone());
    // Optional anti-captcha solver for provider challenges on the worker path.
    let captcha = db
        .read()
        .ok()
        .and_then(|conn| soh_core::anti_captcha::solver_config(&conn).ok().flatten());
    let provider = effective
        .pointer("/services/opensubtitles")
        .cloned()
        .unwrap_or(Value::Null);
    let Some(api_key) = provider
        .get("api_key")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    else {
        return Ok("skipped: no subtitle provider configured".into());
    };
    let base = provider
        .get("url")
        .or_else(|| provider.get("base"))
        .and_then(Value::as_str)
        .unwrap_or("https://api.opensubtitles.com/api/v1")
        .trim_end_matches('/');
    db.write(|conn| {
        soh_core::subtitles::queue_due_upgrades(conn, now())
            .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))
    })
    .map_err(|e| e.to_string())?;
    let due: Option<String> = db
        .write(|conn| {
            Ok(conn.query_row(
                "SELECT id FROM subtitle_job WHERE state IN ('queued','retrying') AND due<=? ORDER BY due,id LIMIT 1",
                [now()],
                |r| r.get(0),
            )
            .optional()?)
        })
        .map_err(|e| e.to_string())?;
    let Some(id) = due else {
        return Ok("0 subtitle jobs due".into());
    };
    let job = db
        .write(|conn| {
            soh_core::subtitles::load_job(conn, &id)
                .map_err(|e| soh_core::Error::Invalid(e.to_string()))
        })
        .map_err(|e| e.to_string())?
        .ok_or("subtitle job disappeared")?;
    let output_settings = db
        .read()
        .map_err(|e| e.to_string())
        .and_then(|conn| {
            soh_core::subtitles::output_settings(&conn).map_err(|e| format!("{e:?}"))
        })?;
    // Per-title/season preferences picked up from the title policy (falling
    // back to the server policy) drive the automatic Whisper fallback.
    let preferences = db
        .read()
        .ok()
        .and_then(|conn| soh_core::subtitles::settings(&conn, Some(job.catalog_id)).ok())
        .unwrap_or_default();
    let speech_settings = effective
        .pointer("/services/speech")
        .cloned()
        .unwrap_or(Value::Null);
    let result = (|| -> Result<(), String> {
        let mut url = url::Url::parse(&format!("{base}/subtitles")).map_err(|e| e.to_string())?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("languages", &job.policy.language);
            q.append_pair(
                "type",
                if job.identity.get("episode").is_some() {
                    "episode"
                } else {
                    "movie"
                },
            );
            if let Some(id) = job
                .identity
                .get("imdbId")
                .or_else(|| job.identity.get("imdb_id"))
                .and_then(Value::as_str)
            {
                q.append_pair("imdb_id", id.trim_start_matches("tt"));
            }
            if let Some(id) = job
                .identity
                .get("tmdbId")
                .or_else(|| job.identity.get("tmdb_id"))
                .and_then(Value::as_i64)
            {
                q.append_pair("tmdb_id", &id.to_string());
            }
            if let Some(v) = job.identity.get("season").and_then(Value::as_i64) {
                q.append_pair("season_number", &v.to_string());
            }
            if let Some(v) = job.identity.get("episode").and_then(Value::as_i64) {
                q.append_pair("episode_number", &v.to_string());
            }
        }
        let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(15)))
            .map_err(|error| error.to_string())?;
        let search: Value = crate::subtitle_routes::provider_call(captcha.as_ref(), |token| {
            let req = agent
                .get(url.as_str())
                .set("Api-Key", api_key)
                .set("User-Agent", "StoriesOnHand/0.3")
                .set("Accept", "application/json");
            match token {
                Some(token) => req.set("X-Captcha-Token", token).call(),
                None => req.call(),
            }
        })
        .map_err(|e| e)?
        .into_json()
        .map_err(|_| "subtitle provider returned invalid JSON".to_string())?;
        let rows = search
            .get("data")
            .and_then(Value::as_array)
            .ok_or("subtitle provider returned invalid results")?;
        // Releases on the global subtitle blacklist are never offered again.
        let blacklisted = db
            .read()
            .ok()
            .and_then(|conn| soh_core::subtitles::blacklist(&conn).ok())
            .unwrap_or_default();
        let rows: Vec<Value> = rows
            .iter()
            .filter(|row| {
                let Some(files) = row
                    .get("attributes")
                    .and_then(|a| a.get("files"))
                    .and_then(Value::as_array)
                else {
                    return true;
                };
                !files.iter().any(|file| {
                    file.get("file_id")
                        .map(|value| {
                            value
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| value.to_string())
                        })
                        .is_some_and(|id| blacklisted.contains(&("opensubtitles".to_string(), id)))
                })
            })
            .cloned()
            .collect();
        if job.policy.upgrade {
            let existing = job.selected.clone().unwrap_or_default();
            let provider_rows: Vec<Value> = rows
                .iter()
                .take(100)
                .filter_map(|row| {
                    let a = row.get("attributes")?;
                    let files = a.get("files")?.as_array()?;
                    if files.len() != 1 {
                        return None;
                    }
                    let file_id = files[0].get("file_id")?.as_i64()?;
                    if existing == file_id.to_string() {
                        return None;
                    }
                    let release = a
                        .get("release")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(500)
                        .collect::<String>();
                    Some(json!({
                        "provider": "opensubtitles",
                        "fileId": file_id,
                        "release": release,
                        "language": job.policy.language,
                        "hearingImpaired": a.get("hearing_impaired").and_then(Value::as_bool).unwrap_or(false),
                        "forced": job.policy.forced,
                        "exact": false,
                        "hashMatch": a.get("moviehash_match").and_then(Value::as_bool).unwrap_or(false),
                        "downloads": a.get("download_count").and_then(Value::as_i64).unwrap_or(0).clamp(0, 1_000_000_000)
                    }))
                })
                .collect();
            if provider_rows.is_empty() {
                db.write(|conn| {
                    conn.execute(
                        "UPDATE subtitle_job SET state='available',message=?,updated=? WHERE id=?",
                        params!["No stronger subtitle match was found.", now(), id],
                    )?;
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
                return Ok(());
            }
            let candidates = soh_core::subtitles::candidates_from_rows(&provider_rows);
            db.write(|conn| {
                soh_core::subtitles::save_candidates(conn, &id, &candidates, now())
                    .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))?;
                conn.execute(
                    "UPDATE subtitle_job SET state='review',message=?,selected=NULL,attempts=0,due=?,updated=? WHERE id=?",
                    params![
                        "Review alternate subtitle choices for the upgrade.",
                        now(),
                        now(),
                        id
                    ],
                )?;
                Ok(())
            })
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
        let min_score = preferences.min_score;
        let video_name = std::path::Path::new(&job.media)
            .file_name()
            .and_then(|v| v.to_str())
            .map(str::to_string);
        let candidate = rows
            .iter()
            .take(100)
            .filter(|row| {
                if min_score <= 0 {
                    return true;
                }
                let Some(video_name) = video_name.as_deref() else {
                    return true;
                };
                let release = row
                    .pointer("/attributes/release")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                soh_core::subtitles::release_score(video_name, release) >= min_score
            })
            .find_map(|row| {
                let a = row.get("attributes")?;
                let files = a.get("files")?.as_array()?;
                if files.len() != 1 {
                    return None;
                }
                let file_id = files[0].get("file_id")?.as_i64()?;
                Some((
                    file_id,
                    a.get("hearing_impaired")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    a.get("release")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                ))
            });
        // No provider candidate cleared the minimum score: optionally generate
        // the subtitle from the video's audio track with the configured Whisper
        // service or command.
        let Some(candidate) = candidate else {
            if preferences.auto_whisper {
                let target = whisper_fallback(&job, &speech_settings, &output_settings)?;
                db.write(|conn| {
                    conn.execute(
                        "UPDATE subtitle_job SET state='available',message='Subtitle generated from speech with Whisper.',selected=NULL,updated=? WHERE id=?",
                        params![now(), id],
                    )?;
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
                if output_settings.refresh_media_server {
                    crate::subtitle_routes::refresh_media_servers(
                        &effective,
                        &output_settings.refresh_libraries,
                    );
                }
                let _ = target;
                return Ok(());
            }
            return Err("No matching subtitles were found".into());
        };
        let download: Value = crate::subtitle_routes::provider_call(captcha.as_ref(), |token| {
            let mut req = agent
                .post(&format!("{base}/download"))
                .set("Api-Key", api_key)
                .set("User-Agent", "StoriesOnHand/0.3")
                .set("Accept", "application/json");
            if let Some(token) = token {
                req = req.set("X-Captcha-Token", token);
            }
            req.send_json(json!({"file_id": candidate.0, "sub_format": "srt"}))
        })
        .map_err(|e| e)?
        .into_json()
        .map_err(|_| "subtitle provider returned invalid download".to_string())?;
        let link = download
            .get("link")
            .and_then(Value::as_str)
            .ok_or("subtitle provider omitted download link")?;
        let parsed = url::Url::parse(link).map_err(|e| e.to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("unsupported subtitle download".into());
        }
        let response = crate::subtitle_routes::provider_call(captcha.as_ref(), |token| {
            let req = agent.get(link).set("User-Agent", "StoriesOnHand/0.3");
            match token {
                Some(token) => req.set("X-Captcha-Token", token).call(),
                None => req.call(),
            }
        })
        .map_err(|e| e)?;
        let mut content = Vec::new();
        response
            .into_reader()
            .take(4_000_001)
            .read_to_end(&mut content)
            .map_err(|e| e.to_string())?;
        if content.len() > 4_000_000
            || std::str::from_utf8(&content)
                .ok()
                .is_none_or(|v| !v.contains("-->"))
        {
            return Err("downloaded subtitle failed verification".into());
        }
        let media = std::path::Path::new(&job.media);
        write_subtitle_sidecar(
            media,
            &content,
            &job.policy,
            candidate.1,
            &output_settings,
        )?;
        db.write(|conn| {
            conn.execute(
                "UPDATE subtitle_job SET state='available',message='Subtitle saved.',selected=?,updated=? WHERE id=?",
                params![candidate.0.to_string(), now(), id],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        if output_settings.refresh_media_server {
            crate::subtitle_routes::refresh_media_servers(
                &effective,
                &output_settings.refresh_libraries,
            );
        }
        Ok(())
    })();
    if let Err(message) = result {
        db.write(|conn| {
            let attempts: i64 = conn.query_row(
                "SELECT attempts FROM subtitle_job WHERE id=?",
                [&id],
                |r| r.get(0),
            )?;
            let state = if attempts >= 3 { "failed" } else { "retrying" };
            conn.execute(
                "UPDATE subtitle_job SET state=?,message=?,attempts=attempts+1,due=?,updated=? WHERE id=?",
                params![
                    state,
                    message,
                    now() + (60.0 * 2f64.powi(attempts as i32)).min(3600.0),
                    now(),
                    id
                ],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    Ok("processed 1 subtitle job".into())
}

fn tick_list_sync(config: &Config, db: &Db) -> Result<String, String> {
    let due:Vec<i64>=db.write(|conn| {
        conn.execute("CREATE TABLE IF NOT EXISTS import_list(id INTEGER PRIMARY KEY,source TEXT NOT NULL,identifier TEXT NOT NULL,name TEXT NOT NULL,kind TEXT NOT NULL DEFAULT 'both',owner_id INTEGER NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,last_sync REAL,last_result TEXT,UNIQUE(source,identifier))",[])?;
        let mut statement=conn.prepare("SELECT id FROM import_list WHERE enabled=1 AND (last_sync IS NULL OR last_sync<=?) ORDER BY COALESCE(last_sync,0),id LIMIT 2")?;
        Ok(statement.query_map([now()-86400.0],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?)
    }).map_err(|e|e.to_string())?;
    for identity in &due {
        crate::admin_service_routes::run_list_sync(
            db,*identity,
            config.raw.get("tmdb_key").and_then(Value::as_str).unwrap_or("").to_string(),
            config.raw.get("tmdb_base").and_then(Value::as_str).unwrap_or("https://api.themoviedb.org/3").to_string(),
            config.raw.get("trakt_base").and_then(Value::as_str).unwrap_or("https://api.trakt.tv").to_string(),
            config.raw.get("imdb_base").and_then(Value::as_str).unwrap_or("https://www.imdb.com").to_string(),
            config.raw.get("hardcover_key").and_then(Value::as_str).unwrap_or("").to_string(),
            config.raw.get("hardcover_base").and_then(Value::as_str).unwrap_or("https://api.hardcover.app/v1/graphql").to_string(),
        );
    }
    Ok(format!("synced {} import lists",due.len()))
}

fn tick_backups(config: &Config, db: &Db) -> Result<String, String> {
    let conn = db.read().map_err(|e| e.to_string())?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='backup-settings'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let settings = raw
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({"enabled":false,"intervalHours":24,"keep":7}));
    if settings.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Ok("skipped: scheduled backups disabled".into());
    }
    let interval = settings
        .get("intervalHours")
        .and_then(Value::as_f64)
        .unwrap_or(24.0)
        * 3600.0;
    let newest = std::fs::read_dir(config.data_dir.join("backups"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            entry
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|v| v.as_secs_f64())
        })
        .fold(0.0, f64::max);
    if newest > 0.0 && now() - newest < interval {
        return Ok("idle: backup not due".into());
    }
    let keep = settings
        .get("keep")
        .and_then(Value::as_u64)
        .unwrap_or(7)
        .clamp(1, 60) as usize;
    let item = soh_core::backup::create(&config.data_dir, keep)?;
    Ok(format!("created {}", item.name))
}

fn tick_inventory(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| soh_core::inventory::Inventory::new(conn).map(|_|()).map_err(soh_core::Error::Invalid)).map_err(|e|e.to_string())?;
    if config.raw.pointer("/library_inventory/enabled").and_then(Value::as_bool)!=Some(true){return Ok("skipped: library inventory disabled".into());}
    let options=config.raw.pointer("/library_inventory").cloned().unwrap_or(Value::Null);
    let mut refreshed=0usize;
    if let Some(path)=options.get("manifest_file").and_then(Value::as_str).filter(|v|!v.is_empty()) {
        let mut bytes=Vec::new();
        std::fs::File::open(path).map_err(|e|e.to_string())?.take(16*1024*1024+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
        let roots=[config.raw.pointer("/engine/library_root").and_then(Value::as_str).unwrap_or("/library"),config.raw.pointer("/engine/existing_root").and_then(Value::as_str).unwrap_or("/existing")].into_iter().filter_map(|p|std::fs::canonicalize(p).ok()).collect::<Vec<_>>();
        let rows=soh_core::inventory::validate_manifest(&bytes,&roots,|p|p.canonicalize().ok().filter(|v|v.is_file()))?;
        { let conn=db.lock_writer().map_err(|e|e.to_string())?; soh_core::inventory::Inventory::new(&conn)?.refresh_source("manifest",&rows,true,false,&now().to_string(),&[])?; }
        refreshed+=1;
    }
    if let Some(sources)=options.get("sources").and_then(Value::as_object) {
        for (name,source) in sources.iter().take(3) {
            let Some(url)=source.get("url").and_then(Value::as_str) else{continue};
            let agent=soh_core::outbound::agent_or_closed(0, Some(Duration::from_secs(20)));
            let mut request=agent.get(url).set("Accept","application/json");
            if let Some(token)=source.get("token").and_then(Value::as_str).filter(|v|!v.is_empty()){request=request.set("Authorization",&format!("Bearer {token}"));}
            let response=request.call().map_err(|e|e.to_string())?;
            let mut bytes=Vec::new();response.into_reader().take(12_000_001).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
            if bytes.len()>12_000_000{return Err("Inventory response exceeds limit".into());}
            let value:Value=serde_json::from_slice(&bytes).map_err(|_|"Inventory source returned invalid JSON".to_string())?;
            let list=value.get("items").and_then(Value::as_array).or_else(||value.as_array()).ok_or("Inventory source returned invalid rows")?;
            let rows=list.iter().take(30_000).enumerate().filter_map(|(index,row)|{
                let payload=row.get("payload").unwrap_or(row).clone();
                let identity=row.get("identity").and_then(Value::as_str).map(str::to_string).unwrap_or_else(||index.to_string());
                payload.get("kind")?.as_str()?;Some((identity,payload))
            }).collect::<Vec<_>>();
            { let conn=db.lock_writer().map_err(|e|e.to_string())?; soh_core::inventory::Inventory::new(&conn)?.refresh_source(name,&rows,true,false,&now().to_string(),&[])?; }
            refreshed+=1;
        }
    }
    Ok(format!("refreshed {refreshed} inventory sources"))
}

fn tick_reader_accounts(
    config: &Config,
    db: &Db,
    transport: Option<&dyn soh_core::reader_accounts::ReaderTransport>,
) -> Result<String, String> {
    if !has_object(config, &["/services/kavita", "/services/grimmory"]) {
        return Ok("skipped: no reader service configured".into());
    }
    let Some(transport)=transport else {
        return Ok("skipped: reader transport unavailable".into());
    };
    db.write(|conn| {
        let accounts=soh_core::reader_accounts::ReaderAccounts::new(&config.raw,conn,transport)
            .map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;
        let mut attempted=0usize;
        for provider in accounts.connected() {
            let settings=accounts.setting(&provider).map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;
            let configured=if provider=="kavita" {
                settings.get("api_key").and_then(Value::as_str).is_some_and(|v|!v.is_empty())
                    && settings.get("invitation_logging_safe").and_then(Value::as_bool)==Some(true)
            } else {
                settings.get("username").and_then(Value::as_str).is_some_and(|v|!v.is_empty())
                    && settings.get("password").and_then(Value::as_str).is_some_and(|v|!v.is_empty())
            };
            if !configured {continue;}
            let server=accounts.server_key(&provider).map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;
            let mut statement=conn.prepare("SELECT u.id FROM gather_user u WHERE u.id<>1 AND u.disabled=0 AND u.merged_into IS NULL AND EXISTS(SELECT 1 FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=u.id AND COALESCE(m.active,1)=1) AND NOT EXISTS(SELECT 1 FROM reader_account r WHERE r.user_id=u.id AND r.provider=? AND r.server_key=? AND r.state='ready') AND NOT EXISTS(SELECT 1 FROM reader_account r WHERE r.user_id=u.id AND r.provider=? AND r.server_key=? AND r.updated>?) ORDER BY u.id LIMIT 8")?;
            let users=statement.query_map(params![provider,server,provider,server,now()-600.0],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;
            drop(statement);
            for user in users {
                if accounts.provision(user,&provider).is_ok(){attempted+=1;}
                if attempted>=8{break;}
            }
            if attempted>=8{break;}
        }
        Ok(format!("provisioned {attempted} reader accounts"))
    }).map_err(|e|e.to_string())
}

fn tick_plex_watchlist(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn|{
        let owner = config.raw.get("owner").unwrap_or(&Value::Null);
        if owner.get("username").and_then(Value::as_str).is_some_and(|u| !u.trim().is_empty()) {
            soh_core::accounts::ensure_schema(conn, owner).map_err(|e|soh_core::Error::Invalid(e.message().into()))?;
        }
        soh_core::library::Library::initialize(conn).map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced');CREATE TABLE IF NOT EXISTS plex_watchlist_seen(owner_id INTEGER NOT NULL,remote_key TEXT NOT NULL,catalog_id INTEGER NOT NULL,requested INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(owner_id,remote_key));")?;
        Ok(())
    }).map_err(|e|e.to_string())?;
    let due:Vec<(i64,String,Option<String>,i64)>=db.write(|conn|{let mut s=conn.prepare("SELECT owner_id,mode,payload,offset FROM plex_watchlist_sync WHERE mode<>'off' AND next_check<=? ORDER BY next_check LIMIT 2")?;Ok(s.query_map([now()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?.collect::<Result<Vec<_>,_>>()?)}).map_err(|e|e.to_string())?;
    let cipher=soh_core::crypto::StoreCipher::new(&config.session_secret,soh_core::crypto::Store::PlexWatchlist);
    let base=config.raw.get("plex_watchlist_base").and_then(Value::as_str).unwrap_or("https://discover.provider.plex.tv").trim_end_matches('/');
    let tmdb_base=config.raw.get("tmdb_base").and_then(Value::as_str).unwrap_or("https://api.themoviedb.org/3").trim_end_matches('/');
    let tmdb_key=config.raw.get("tmdb_key").and_then(Value::as_str).unwrap_or("");
    let agent=soh_core::outbound::agent_or_closed(0, Some(Duration::from_secs(12)));
    let mut checked=0usize;
    for (owner,mode,payload,offset) in due {
        let result=(||->Result<(usize,usize,i64),String>{
            let payload=payload.as_deref().ok_or("invalid Plex identity")?;let identity=cipher.decrypt_json(payload).map_err(|_|"invalid Plex identity".to_string())?;
            let token=identity.get("token").and_then(Value::as_str).filter(|v|!v.is_empty()).ok_or("invalid Plex identity")?;
            let mut url=url::Url::parse(&format!("{base}/library/sections/watchlist/all")).map_err(|e|e.to_string())?;
            url.query_pairs_mut().append_pair("X-Plex-Container-Start",&offset.to_string()).append_pair("X-Plex-Container-Size","20");
            let response=agent.get(url.as_str()).set("Accept","application/json").set("X-Plex-Token",token).call().map_err(|e|e.to_string())?;
            let value:Value=response.into_json().map_err(|_|"Plex returned invalid JSON".to_string())?;
            let container=value.get("MediaContainer").ok_or("Plex returned an unsupported watchlist page")?;
            let rows=container.get("Metadata").and_then(Value::as_array).ok_or("Plex returned an unsupported watchlist page")?;
            if rows.len()>20{return Err("Plex returned an unsupported watchlist page".into())}
            let total=container.get("totalSize").and_then(Value::as_i64);
            let next=if total.is_some_and(|v|offset+(rows.len() as i64)<v)||(total.is_none()&&rows.len()==20){(offset+rows.len() as i64).min(9999)}else{0};
            let mut saved=0usize;let mut requested=0usize;
            for row in rows {
                let key=row.get("ratingKey").and_then(Value::as_str).unwrap_or("");
                if key.is_empty()||key.len()>100{continue}
                let media=match row.get("type").and_then(Value::as_str){Some("movie")=>"movie",Some("show")=>"tv",_=>continue};
                let guids=row.get("Guid").and_then(Value::as_array).cloned().unwrap_or_default();
                let tmdb=guids.iter().filter_map(|g|g.get("id").and_then(Value::as_str)).filter_map(|v|v.strip_prefix("tmdb://")).filter(|v|!v.is_empty()&&v.len()<=8&&v.bytes().all(|b|b.is_ascii_digit())).collect::<Vec<_>>();
                if tmdb.len()!=1{continue}
                let already:bool=db.read().map_err(|e|e.to_string())?.query_row("SELECT EXISTS(SELECT 1 FROM plex_watchlist_seen WHERE owner_id=? AND remote_key=? AND (requested=1 OR ?='save'))",params![owner,key,mode],|r|r.get(0)).unwrap_or(false);
                if already{continue}
                let mut tmdb_url=url::Url::parse(&format!("{tmdb_base}/{media}/{}",tmdb[0])).map_err(|e|e.to_string())?;
                if !tmdb_key.is_empty(){tmdb_url.query_pairs_mut().append_pair("api_key",tmdb_key);}
                let meta:Value=agent.get(tmdb_url.as_str()).set("Accept","application/json").call().map_err(|e|e.to_string())?.into_json().map_err(|_|"TMDB returned invalid JSON".to_string())?;
                let title=meta.get(if media=="movie"{"title"}else{"name"}).and_then(Value::as_str).unwrap_or("");if title.is_empty(){continue}
                {
                    let conn=db.lock_writer().map_err(|e|e.to_string())?;
                    let user:(bool,bool)=conn.query_row("SELECT can_request,is_admin FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",[owner],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|e.to_string())?;
                    let library=soh_core::library::Library::new(&conn);let principal=soh_core::library::Principal::new(owner,user.0,user.1).map_err(|e|format!("{e:?}"))?;
                    let item=json!({"ref":format!("tmdb:{media}:{}",tmdb[0]),"kind":media,"provider":"tmdb","providerId":tmdb[0],"title":title,"metadata":meta});
                    let catalog=library.catalog(media,"tmdb",tmdb[0],title,Some(&item),true).map_err(|e|format!("{e:?}"))?;
                    if mode=="request"{library.request(&principal,catalog,"standard","any",None,None).map_err(|e|format!("{e:?}"))?;requested+=1;}
                    conn.execute("INSERT OR IGNORE INTO watchlist(user_id,catalog_id,created_at) VALUES(?,?,?)",params![owner,catalog,now().to_string()]).map_err(|e|e.to_string())?;
                    conn.execute("INSERT INTO plex_watchlist_seen VALUES(?,?,?,?) ON CONFLICT(owner_id,remote_key) DO UPDATE SET requested=excluded.requested",params![owner,key,catalog,mode=="request"]).map_err(|e|e.to_string())?;saved+=1;
                }
            }
            Ok((saved,requested,next))
        })();
        let (message,next)=match result{Ok((saved,requested,next))=>(format!("{saved} new titles saved{}",if mode=="request"{format!("; {requested} requested.")}else{".".into()}),next),Err(error)=>(format!("Some titles could not be synced: {error}"),offset)};
        db.write(|conn|{conn.execute("UPDATE plex_watchlist_sync SET offset=?,checked=?,next_check=?,message=? WHERE owner_id=?",params![next,now(),now()+900.0,message,owner])?;Ok(())}).map_err(|e|e.to_string())?;checked+=1;
    }
    Ok(format!("checked {checked} Plex watchlists"))
}

fn tick_metadata_refresh(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| {
        soh_core::metadata_refresh::initialize(conn).map_err(soh_core::Error::Invalid)
    })
    .map_err(|error| error.to_string())?;
    let connections = soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
        .map_err(|error| error.to_string())?;
    let tmdb_key = connections
        .current("tmdb")
        .ok()
        .and_then(|map| map.get("api_key").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    if tmdb_key.trim().is_empty() {
        return Ok("skipped: no metadata provider configured".into());
    }
    // Expire-based rotation: only titles whose baseline check is older than the
    // refresh window are due, oldest/never-checked first, in bounded batches.
    let expire_hours = std::env::var("SOH_METADATA_REFRESH_EXPIRE_HOURS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(24) as f64;
    let batch = std::env::var("SOH_METADATA_REFRESH_BATCH")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(25)
        .clamp(1, 200);
    let rows: Vec<(i64, String, String)> = db
        .read()
        .ok()
        .and_then(|conn| {
            soh_core::metadata_refresh::due_candidates(&conn, now() - expire_hours * 3600.0, batch)
                .ok()
        })
        .unwrap_or_default();
    let mut checked = 0usize;
    let mut changed = 0usize;
    let mut failed = 0usize;
    if rows.is_empty() {
        let _ = db.write(|conn| {
            let status = json!({
                "checkedAt": now(),
                "checked": 0,
                "changed": 0,
                "failed": 0,
                "message": "No titles are due for metadata refresh."
            });
            conn.execute(
                "INSERT INTO engine_setting(key,value) VALUES('metadata-refresh-status',?) \
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [status.to_string()],
            )?;
            Ok(())
        });
    } else {
        let catalog = soh_core::catalog::Catalog::new(tmdb_key);
        let mut items = Vec::new();
        for (_id, kind, provider_id) in &rows {
            let media = if kind == "movie" { "movie" } else { "tv" };
            let Ok(identity) = provider_id.parse::<i64>() else {
                continue;
            };
            match catalog.video_detail(media, identity) {
                Ok(Some(mut item)) => {
                    if let Some(object) = item.as_object_mut() {
                        object.insert("kind".into(), json!(kind));
                        object.insert("provider".into(), json!("tmdb"));
                        object.insert("providerId".into(), json!(provider_id));
                        object
                            .entry("ref")
                            .or_insert_with(|| json!(format!("tmdb:{kind}:{provider_id}")));
                    }
                    items.push(item);
                }
                Ok(None) => {}
                Err(_) => failed += 1,
            }
        }
        checked = items.len();
        changed = db
            .write(|conn| {
                let outcomes = soh_core::metadata_refresh::reconcile(conn, &items)
                    .map_err(soh_core::Error::Invalid)?;
                let changed = outcomes.iter().filter(|row| row.changed).count();
                let status = json!({
                    "checkedAt": now(),
                    "checked": checked,
                    "changed": changed,
                    "failed": failed,
                    "message": format!("Checked {checked} titles; {changed} changed upstream.")
                });
                let _ = conn.execute(
                    "INSERT INTO engine_setting(key,value) VALUES('metadata-refresh-status',?) \
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    [status.to_string()],
                );
                Ok(changed)
            })
            .map_err(|error| error.to_string())?;
    }
    let collections = soh_core::collections::Collections::new(
        soh_core::catalog::Catalog::new(
            config.raw.get("tmdb_key").and_then(Value::as_str).unwrap_or("").to_string(),
        ),
        config.raw.get("hardcover_key").and_then(Value::as_str).unwrap_or("").to_string(),
    );
    let auto_add = db
        .write(|conn| {
            let outcome = soh_core::collection_auto_add::process_due(
                conn,
                &collections,
                now(),
                &now().to_string(),
            );
            let (status, count) = match outcome {
                Ok(Some(value)) => {
                    let added = value.get("added").and_then(Value::as_i64).unwrap_or(0);
                    (format!("{} collection title(s) added", added), added)
                }
                Ok(None) => ("disabled or idle".to_string(), 0),
                Err(message) => (format!("failed: {message}"), 0),
            };
            let _ = conn.execute(
                "INSERT INTO engine_setting(key,value) VALUES('collection-auto-add-status',?) \
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [json!({"checkedAt": now(), "added": count, "message": status}).to_string()],
            );
            Ok(count)
        })
        .unwrap_or(0);
    Ok(format!(
        "metadata refresh: {checked} titles checked, {changed} changed, {auto_add} collection title(s) auto-added"
    ))
}

fn tick_profilarr_sync(config: &Config, db: &Db) -> Result<String, String> {
    let raw = if let Some(value) = config.raw.get("guide_snapshot") {
        value.clone()
    } else {
        let installed = config.data_dir.join("guide-snapshot.json");
        if !installed.is_file() {
            return Ok("skipped: no guide snapshot installed".into());
        }
        let bytes = std::fs::read(&installed).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?
    };
    let snapshot = soh_core::profilarr::Snapshot::from_value(&raw)?;
    db.write(|conn| {
        let Some(interval) = soh_core::profilarr_lifecycle::due_interval_hours(conn)
            .map_err(soh_core::Error::Invalid)?
        else {
            return Ok("skipped: schedule off or not due".to_string());
        };
        let result = soh_core::profilarr::import(conn, &snapshot, true)
            .map_err(soh_core::Error::Invalid)?;
        soh_core::profilarr_lifecycle::mark_scheduled_run(conn, interval)
            .map_err(soh_core::Error::Invalid)?;
        let _ = soh_core::profilarr_lifecycle::record_history(
            conn,
            "database",
            0,
            "TRaSH Guides",
            "scheduled-sync",
            "revision",
            "",
            &snapshot.revision,
            result.get("runId").and_then(Value::as_i64),
            json!({"intervalHours": interval, "counts": result.get("counts")}),
        );
        let counts = result.get("counts").cloned().unwrap_or(json!({}));
        Ok(format!("scheduled guide sync applied: {counts}"))
    })
    .map_err(|error| error.to_string())
}

fn tick_updates(config: &Config, db: &Db) -> Result<String, String> {
    let Some(url) = config.raw.pointer("/updates/url").and_then(Value::as_str) else {
        return Ok("skipped: update service unconfigured".into());
    };
    let response = soh_core::outbound::agent(0, None)
        .map_err(|_| "The update service could not be reached.".to_string())?
        .get(url)
        .set("Accept", "application/json")
        .set("Accept-Encoding", "identity")
        .call();
    let response = match response {
        Ok(v) => v,
        Err(e) => {
            db.write(|conn| { conn.execute("INSERT INTO engine_setting(key,value) VALUES('update-state',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[json!({"checkFailed":true,"checkedAt":now()}).to_string()])?; Ok(()) }).map_err(|x|x.to_string())?;
            return Err(format!("update fetch failed: {e}"));
        }
    };
    let status = response.status();
    let encoding = response.header("Content-Encoding").map(str::to_string);
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(131073)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let manifest =
        soh_core::settings_ext::parse_update_response(status, encoding.as_deref(), &bytes)
            .map_err(|e| e.to_string())?;
    let channel = soh_core::updates::channel(&config.raw);
    let manifest = soh_core::updates::filter_manifest(&manifest, &channel);
    let installed = soh_core::updates::installed_version(&config.raw);
    let mut state = soh_core::settings_ext::UpdateState::new(
        installed,
        json!({"channel": channel, "releases": []}),
    );
    let manifest_text = manifest.to_string();
    state.record_success(manifest, now().to_string());
    let snapshot = state.snapshot();
    db.write(|conn| {
        conn.execute("INSERT INTO engine_setting(key,value) VALUES('update-state',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[snapshot.to_string()])?;
        conn.execute("INSERT INTO engine_setting(key,value) VALUES('update-manifest',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[manifest_text])?;
        Ok(())
    }).map_err(|e|e.to_string())?;
    Ok(format!(
        "update check: {}",
        snapshot["status"].as_str().unwrap_or("unknown")
    ))
}
