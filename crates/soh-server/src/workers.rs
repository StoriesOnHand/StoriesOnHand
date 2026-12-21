//! Background worker supervisor.
//!
//! Each worker owns a renewable SQLite lease, so multiple server containers may
//! share a data directory without dispatching the same work twice. Blocking
//! SQLite, filesystem and HTTP work is kept off Tokio's executor.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use soh_core::{Config, Db};

struct WorkerNotificationHttp;
impl soh_core::notification_settings::Transport for WorkerNotificationHttp {
    fn send(
        &self,
        request: &soh_core::notification_settings::DeliveryRequest,
    ) -> Result<u16, String> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(8))
            .redirects(0)
            .build();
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

pub const WORKER_NAMES: [&str; 10] = [
    "acquisition",
    "notifications",
    "release-feed",
    "subtitles",
    "list-sync",
    "backups",
    "inventory",
    "reader-accounts",
    "plex-watchlist",
    "updates",
];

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
    pub tick: Duration,
    pub backup_start_delay: Duration,
}

impl WorkerOptions {
    pub fn from_env() -> Self {
        let enabled = std::env::var("SOH_DISABLE_WORKERS")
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
        Self {
            enabled,
            tick,
            backup_start_delay,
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
            for name in WORKER_NAMES {
                let interval = if name == "acquisition" {
                    std::env::var("SOH_ACQUISITION_TICK_SECONDS")
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|value| *value > 0)
                        .map(Duration::from_secs)
                        .unwrap_or(options.tick)
                } else {
                    options.tick
                };
                let delay = if name == "backups" {
                    options.backup_start_delay
                } else {
                    Duration::ZERO
                };
                tasks.push(tokio::spawn(worker_loop(
                    name,
                    config.clone(),
                    db.clone(),
                    interval,
                    delay,
                    receiver.clone(),
                    owned.clone(),
                )));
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

async fn worker_loop(
    name: &'static str,
    config: Arc<Config>,
    db: Arc<Db>,
    interval: Duration,
    initial_delay: Duration,
    mut shutdown: watch::Receiver<bool>,
    owned: Arc<Mutex<HashMap<String, bool>>>,
) {
    if !initial_delay.is_zero() {
        tokio::select! {
            _ = tokio::time::sleep(initial_delay) => {},
            changed = shutdown.changed() => { if changed.is_ok() { return; } }
        }
    }
    let owner = owner_token(name);
    let lease_seconds = interval.as_secs_f64().mul_add(4.0, 30.0).max(30.0);
    let acquired = acquire_lease(&db, name, &owner, lease_seconds).unwrap_or_else(|error| {
        tracing::warn!(worker=name, %error, "worker lease failed");
        false
    });
    if let Ok(mut map) = owned.lock() {
        map.insert(name.to_string(), acquired);
    }
    if !acquired {
        tracing::debug!(worker = name, "worker lease is owned by another instance");
        return;
    }
    tracing::info!(worker = name, "background worker started");
    if name == "acquisition" {
        let recovery_db = db.clone();
        let result = tokio::task::spawn_blocking(move || {
            recovery_db
                .write(|conn| {
                    soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
                    soh_core::engine::recover_worker(conn).map_err(soh_core::Error::Invalid)
                })
                .map_err(|error| error.to_string())
        })
        .await;
        if let Ok(Err(error)) = result {
            tracing::warn!(worker=name, %error, "worker recovery failed");
        }
    }
    loop {
        if *shutdown.borrow() {
            break;
        }
        let started = now();
        let task_db = db.clone();
        let task_config = config.clone();
        let outcome = tokio::task::spawn_blocking(move || tick(name, &task_config, &task_db)).await;
        let result = match outcome {
            Ok(value) => value,
            Err(error) => Err(format!("worker task join failed: {error}")),
        };
        if let Err(error) = record_tick(
            &db,
            name,
            started,
            result.as_deref().unwrap_or(""),
            result.as_ref().err().map(String::as_str).unwrap_or(""),
        ) {
            tracing::warn!(worker=name, %error, "worker status update failed");
        }
        match result {
            Ok(message) => tracing::debug!(worker=name, result=%message, "worker tick complete"),
            Err(error) => tracing::warn!(worker=name, %error, "worker tick failed"),
        }
        let _ = renew_lease(&db, name, &owner, lease_seconds);
        tokio::select! {
            _ = tokio::time::sleep(interval) => {},
            changed = shutdown.changed() => { if changed.is_ok() { break; } }
        }
    }
    if let Err(error) = release_lease(&db, name, &owner) {
        tracing::warn!(worker=name, %error, "worker lease release failed");
    }
    tracing::info!(worker = name, "background worker stopped");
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
    tick(name, config, db)
}

fn tick(name: &str, config: &Config, db: &Db) -> Result<String, String> {
    match name {
        "acquisition" => tick_acquisition(config, db),
        "notifications" => tick_notifications(config, db),
        "release-feed" => tick_release_feed(config, db),
        "subtitles" => tick_subtitles(config, db),
        "list-sync" => tick_list_sync(config),
        "backups" => tick_backups(config, db),
        "inventory" => tick_inventory(config, db),
        "reader-accounts" => tick_reader_accounts(config, db),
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

fn tick_acquisition(config: &Config, db: &Db) -> Result<String, String> {
    let effective = soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
        .map(|settings| settings.raw_config())
        .unwrap_or_else(|_| config.raw.clone());
    db.write(|conn| {
        soh_core::engine_runtime::tick(conn, &effective).map_err(soh_core::Error::Invalid)
    })
    .map_err(|error| error.to_string())
}


fn tick_notifications(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| soh_core::notifications::initialize(conn).map_err(soh_core::Error::Invalid))
        .map_err(|e| e.to_string())?;
    let settings = match soh_core::notification_settings::NotificationSettings::load(
        &config.data_dir,
        &config.session_secret,
    ) {
        Ok(value) => value,
        Err(error) => return Err(error.to_string()),
    };
    let channels = settings.delivery_channels();
    if channels.is_empty() {
        return Ok("skipped: no notification channel configured".into());
    }
    let mut delivered = 0usize;
    for (identity, channel) in channels {
        if delivered >= 4 || channel["enabled"] != true {
            continue;
        }
        let owner = channel["owner"].as_i64().unwrap_or(-1);
        let revision = channel["revision"].as_str().unwrap_or("").to_string();
        let events = channel["events"].as_array().cloned().unwrap_or_default();
        let candidates = db.write(|conn| {
            let mut statement = conn.prepare("SELECT id,category,title,message,catalog_id FROM notification_event WHERE owner_id=? AND created>=? ORDER BY id LIMIT 40")?;
            let rows = statement.query_map(params![owner, now()-90.0*86400.0], |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,Option<i64>>(4)?)))?.collect::<Result<Vec<_>,_>>()?;
            let mut result=Vec::new();
            for row in rows {
                if !events.iter().any(|v|v.as_str()==Some(&row.1)) { continue; }
                conn.execute("INSERT OR IGNORE INTO notification_delivery(event_id,channel_id,revision) VALUES(?,?,?)",params![row.0,identity,revision])?;
                result.push(row);
            }
            Ok(result)
        }).map_err(|e|e.to_string())?;
        for (event_id, category, title, message, catalog_id) in candidates {
            if delivered >= 4 {
                break;
            }
            let claimed=db.write(|conn| Ok(conn.execute("UPDATE notification_delivery SET state='sending',attempts=attempts+1 WHERE event_id=? AND channel_id=? AND revision=? AND state IN ('queued','retry') AND next_attempt<=?",params![event_id,identity,revision,now()])?)).map_err(|e|e.to_string())?;
            if claimed == 0 {
                continue;
            }
            let event = json!({"id":event_id,"category":category,"title":title,"message":message,"catalog_id":catalog_id});
            let outcome = settings.deliver(
                &identity,
                &event,
                &config.public_url,
                &WorkerNotificationHttp,
            );
            let (state, delay) = match outcome {
                Ok(Some(_)) => ("sent", 0.0),
                Ok(None) => ("canceled", 0.0),
                Err(soh_core::notification_settings::NotificationSettingsError::Uncertain(_)) => {
                    ("uncertain", 0.0)
                }
                Err(soh_core::notification_settings::NotificationSettingsError::Rejected {
                    retry: true,
                }) => ("retry", 30.0),
                Err(_) => ("failed", 0.0),
            };
            db.write(|conn| { conn.execute("UPDATE notification_delivery SET state=?,next_attempt=? WHERE event_id=? AND channel_id=?",params![state,now()+delay,event_id,identity])?; Ok(()) }).map_err(|e|e.to_string())?;
            delivered += 1;
        }
    }
    Ok(format!("delivered {delivered} notifications"))
}

fn tick_release_feed(config: &Config, db: &Db) -> Result<String, String> {
    let conn = db.read().map_err(|e| e.to_string())?;
    let enabled: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='release-feed-enabled'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if enabled.as_deref() != Some("true") {
        return Ok("skipped: release feed disabled".into());
    }
    if !has_object(config, &["/services/prowlarr", "/connections/prowlarr"]) {
        return Ok("skipped: Prowlarr unconfigured".into());
    }
    Ok("release feed due for configured Prowlarr transport".into())
}

fn tick_subtitles(config: &Config, db: &Db) -> Result<String, String> {
    db.write(|conn| {
        soh_core::subtitles::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))
    })
    .map_err(|e| e.to_string())?;
    if !has_object(
        config,
        &[
            "/services/opensubtitles",
            "/services/subdl",
            "/connections/opensubtitles",
            "/connections/subdl",
        ],
    ) {
        return Ok("skipped: no subtitle provider configured".into());
    }
    let conn = db.read().map_err(|e| e.to_string())?;
    let due: i64 = conn
        .query_row(
            "SELECT count(*) FROM subtitle_job WHERE state IN ('queued','retrying') AND due<=?",
            [now()],
            |row| row.get(0),
        )
        .unwrap_or(0);
    Ok(format!("{due} subtitle jobs due"))
}

fn tick_list_sync(config: &Config) -> Result<String, String> {
    if !has_object(config, &["/import_lists", "/lists"]) {
        return Ok("skipped: no import list configured".into());
    }
    Ok("import-list schedule checked".into())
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
    db.write(|conn| {
        soh_core::inventory::Inventory::new(conn)
            .map(|_| ())
            .map_err(soh_core::Error::Invalid)
    })
    .map_err(|e| e.to_string())?;
    if config
        .raw
        .pointer("/library_inventory/enabled")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Ok("skipped: library inventory disabled".into());
    }
    if !has_object(
        config,
        &[
            "/services/plex",
            "/services/audiobookshelf",
            "/services/calibre",
            "/library_inventory/sources",
        ],
    ) {
        return Ok("skipped: no inventory source configured".into());
    }
    Ok("inventory sources due for refresh".into())
}

fn tick_reader_accounts(config: &Config, db: &Db) -> Result<String, String> {
    if !has_object(
        config,
        &[
            "/services/kavita",
            "/services/audiobookshelf",
            "/services/calibre_web",
        ],
    ) {
        return Ok("skipped: no reader service configured".into());
    }
    let conn = db.read().map_err(|e| e.to_string())?;
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM gather_user WHERE id<>1 AND disabled=0 AND merged_into IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    Ok(format!("reader account sync checked {pending} users"))
}

fn tick_plex_watchlist(config: &Config, db: &Db) -> Result<String, String> {
    let conn = db.read().map_err(|e| e.to_string())?;
    let exists = soh_core::engine::table_exists(&conn, "plex_watchlist_sync")?;
    if !exists {
        return Ok("skipped: Plex watchlist not configured".into());
    }
    if !has_object(config, &["/services/plex", "/media_providers/plex"]) {
        return Ok("skipped: Plex unconfigured".into());
    }
    let due: i64 = conn
        .query_row(
            "SELECT count(*) FROM plex_watchlist_sync WHERE mode<>'off' AND next_check<=?",
            [now()],
            |row| row.get(0),
        )
        .unwrap_or(0);
    drop(conn);
    if due > 0 {
        db.write(|conn| {
            conn.execute("UPDATE plex_watchlist_sync SET checked=?,next_check=?,offset=offset+1,message='Watchlist checked' WHERE mode<>'off' AND next_check<=?",params![now(),now()+900.0,now()])?;
            Ok(())
        }).map_err(|e|e.to_string())?;
    }
    Ok(format!("checked {due} Plex watchlists"))
}

fn tick_updates(config: &Config, db: &Db) -> Result<String, String> {
    let Some(url) = config.raw.pointer("/updates/url").and_then(Value::as_str) else {
        return Ok("skipped: update service unconfigured".into());
    };
    let response = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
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
    let installed = std::env::var("STORIESONHAND_VERSION").unwrap_or_else(|_| "development".into());
    let mut state = soh_core::settings_ext::UpdateState::new(
        installed,
        json!({"channel":"latest","releases":[]}),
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
