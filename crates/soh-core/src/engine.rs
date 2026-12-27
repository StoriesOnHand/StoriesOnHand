//! DB-backed acquisition queue and state machine.
//!
//! This module owns local queue scheduling only.
//!
//! # Deferred orchestration
//! Indexer/feed searches, catalog metadata refreshes, release assessment and
//! selection, download-client submission/recovery/polling, file validation and
//! library import, media-operation locks, worker leases/wakeups, and filesystem
//! cleanup remain in the web worker. No network, process, or filesystem API is
//! called here; a future orchestrator can place those calls behind its own trait
//! while using this module as the transactional queue boundary.

use std::cmp::Ordering;
use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Tables used directly by the queue. The release and base job tables are
/// initialized by `acquisition_jobs::SCHEMA`; these are the engine additions.
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS request_tv_refresh(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,revision TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_client_observation(
 job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
 client_id TEXT NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('missing','unreachable')),first_seen REAL NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_timing_wait(
 job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,
 reason TEXT NOT NULL,due REAL,job_updated TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS acquisition_timing_due ON acquisition_timing_wait(due);
CREATE TABLE IF NOT EXISTS release_selection(
 job_id INTEGER PRIMARY KEY,release_id INTEGER NOT NULL,replace_active INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS request_language(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,policy TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS acquisition_upgrade(
 job_id INTEGER PRIMARY KEY,next_check REAL NOT NULL DEFAULT 0,previous TEXT,message TEXT NOT NULL DEFAULT '');
CREATE TABLE IF NOT EXISTS saved_request_start(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 manual INTEGER NOT NULL CHECK(manual IN (0,1)),pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0,1)));
CREATE INDEX IF NOT EXISTS acquisition_catalog_unit ON acquisition_job(catalog_id,unit_key);
"#;

pub fn table_exists(conn: &Connection, name: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .map_err(|e| e.to_string())
}

fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>, String> {
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| e.to_string())?;
    statement
        .query_map([], |row| row.get(1))
        .map_err(|e| e.to_string())?
        .collect::<Result<HashSet<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Create current queue tables and upgrade historical additive fields.
pub fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(crate::acquisition_jobs::SCHEMA)
        .map_err(|e| e.to_string())?;
    let job_columns = columns(conn, "acquisition_job")?;
    if !job_columns.contains("scope_key") {
        conn.execute(
            "ALTER TABLE acquisition_job ADD COLUMN scope_key TEXT NOT NULL DEFAULT ''",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    if !job_columns.contains("language_key") {
        conn.execute(
            "ALTER TABLE acquisition_job ADD COLUMN language_key TEXT NOT NULL DEFAULT ''",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    let release_columns = columns(conn, "acquisition_release")?;
    if !release_columns.contains("rejected") {
        conn.execute(
            "ALTER TABLE acquisition_release ADD COLUMN rejected INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    if !release_columns.contains("failed_at") {
        conn.execute(
            "ALTER TABLE acquisition_release ADD COLUMN failed_at REAL",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let deferred = columns(conn, "saved_request_start")?;
    if !deferred.contains("pending") {
        conn.execute(
            "ALTER TABLE saved_request_start ADD COLUMN pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0,1))",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Recover local worker-owned states after the process lock proves that no old
/// worker can still publish. Remote download-client jobs are deliberately left
/// untouched; only process-local public/native chapter clients are requeued.
pub fn recover_worker(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "DELETE FROM engine_setting WHERE key='worker-lease';
         UPDATE acquisition_job SET state='queued'
          WHERE state IN ('searching','expanding') AND detached=0;
         UPDATE acquisition_job SET state='uncertain',
          message='The server restarted during submission. Check the client before retrying.'
          WHERE state='submitting' AND detached=0;
         UPDATE acquisition_job SET state='queued',client_id=NULL
          WHERE client_id LIKE 'public:%' AND state IN ('downloading','importing') AND detached=0;
         UPDATE acquisition_job SET state='queued',client_id=NULL
          WHERE client_id LIKE 'native-chapter:%' AND state IN ('downloading','importing') AND detached=0;",
    )
    .map_err(|e| e.to_string())?;
    crate::release_dates::reclassify(conn, &crate::calendar::today_utc())?;
    Ok(())
}

pub fn downloads_enabled(conn: &Connection) -> Result<bool, String> {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key='enabled'",
        [],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map(|value| value.as_deref() == Some("true"))
    .map_err(|e| e.to_string())
}

pub fn set_downloads_enabled(conn: &Connection, enabled: bool) -> Result<(), String> {
    conn.execute(
        "INSERT INTO engine_setting(key,value) VALUES('enabled',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [if enabled { "true" } else { "false" }],
    )
    .map_err(|e| e.to_string())?;
    if enabled {
        conn.execute(
            "UPDATE acquisition_job SET state='queued' WHERE state='paused' AND detached=0",
            [],
        )
        .map_err(|e| e.to_string())?;
        crate::release_dates::reclassify(conn, &crate::calendar::today_utc())?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct EnqueueOptions {
    pub unit: Value,
    pub scope_key: String,
    pub language_key: String,
    pub language_policy: Option<Value>,
    pub manual: bool,
}

impl Default for EnqueueOptions {
    fn default() -> Self {
        Self {
            unit: json!({}),
            scope_key: String::new(),
            language_key: String::new(),
            language_policy: None,
            manual: false,
        }
    }
}

/// Schedule a catalog item, sharing equivalent work and replacing only this
/// request's obsolete title-expansion subscription. Disabled downloads leave
/// the request saved and create no job.
pub fn enqueue(
    conn: &Connection,
    request_id: i64,
    item: &Value,
    options: &EnqueueOptions,
) -> Result<Option<i64>, String> {
    initialize(conn)?;
    if !downloads_enabled(conn)? {
        return Ok(None);
    }
    let catalog_id = item
        .get("catalogId")
        .and_then(Value::as_i64)
        .ok_or_else(|| "Choose a catalog item to schedule.".to_string())?;
    // Some scheduling paths pass only the raw metadata and catalog id.
    let catalog_kind: String = conn
        .query_row("SELECT kind FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
        .optional().map_err(|e| e.to_string())?.unwrap_or_default();
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or(&catalog_kind);
    if matches!(kind, "book" | "audiobook")
        && crate::calendar::book_release_date(item).is_none()
    {
        return Ok(None);
    }
    let mut unit = options
        .unit
        .as_object()
        .cloned()
        .ok_or_else(|| "Check the acquisition unit.".to_string())?;
    let unit_key = unit
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("title")
        .to_string();
    unit.insert("manual".into(), Value::Bool(options.manual));
    if let Some(policy) = &options.language_policy {
        unit.insert("_language".into(), policy.clone());
    }
    // The request's persisted season selection must travel with the job:
    // episodic expansion reads unit._tvScope and otherwise defaults to ALL
    // seasons, so approving or starting a single-season request queued every
    // season of the show.
    if matches!(kind, "tv" | "anime") && !unit.contains_key("_tvScope") {
        if let Some(policy) = crate::seasons::SeasonRequests::new(conn)?.get(request_id)? {
            unit.insert("_tvScope".into(), policy);
        }
    }
    // Use the same persisted choices for matching, placement and deduplication.
    let mut scope_key = options.scope_key.clone();
    if matches!(kind, "movie" | "tv" | "anime") {
        let video = crate::request_options::RequestOptions::new(conn)
            .map_err(|e| e.message().to_string())?;
        if let Some(snapshot) = video.snapshot(request_id).map_err(|e| e.message().to_string())? {
            unit.insert("_requestOptions".into(), snapshot);
            scope_key = video.scope(request_id, &scope_key).map_err(|e| e.message().to_string())?;
        }
        if let Some(policy) = unit.get("_tvScope") {
            scope_key.push_str("|seasons:");
            scope_key.push_str(&crate::seasons::fingerprint(Some(policy)));
        }
    }
    let unit_text = Value::Object(unit).to_string();

    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let valid = conn
            .query_row(
                "SELECT 1 FROM request WHERE id=? AND catalog_id=?",
                params![request_id, catalog_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .is_some();
        if !valid {
            return Err("This request no longer permits scheduling.".to_string());
        }
        let attached: Option<i64> = conn
            .query_row(
                "SELECT j.id FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                 WHERE s.request_id=? AND j.catalog_id=? AND j.unit_key=? AND j.scope_key=?
                 AND j.language_key=? AND j.detached=0 ORDER BY j.id LIMIT 1",
                params![
                    request_id,
                    catalog_id,
                    unit_key,
                    scope_key,
                    options.language_key
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(identity) = attached {
            return Ok(identity);
        }
        let shared: Option<i64> = conn
            .query_row(
                "SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=?
                 AND scope_key=? AND detached=0 ORDER BY id LIMIT 1",
                params![catalog_id, unit_key, options.language_key, scope_key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let created = shared.is_none();
        let identity = if let Some(identity) = shared {
            identity
        } else {
            conn.query_row(
                "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated,language_key,scope_key)
                 VALUES(?,?,?,?,?,?,?) RETURNING id",
                params![request_id, catalog_id, unit_key, unit_text, crate::acquisition::now(), options.language_key, scope_key],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?
        };
        conn.execute(
            "INSERT INTO job_subscription(request_id,job_id) VALUES(?,?) ON CONFLICT DO NOTHING",
            params![request_id, identity],
        )
        .map_err(|e| e.to_string())?;
        if unit_key == "title" {
            // A compatible subscriber may arrive after expansion has finished.
            if !created && matches!(kind, "tv" | "anime") && conn.query_row(
                "SELECT state='expanded' FROM acquisition_job WHERE id=?", [identity], |r| r.get::<_, bool>(0),
            ).map_err(|e| e.to_string())? {
                // Copy the actual plan from its peers: individual episodes can
                // be shared across season sets, so scope equality is insufficient.
                conn.execute(
                    "DELETE FROM job_subscription WHERE request_id=? AND job_id IN
                     (SELECT id FROM acquisition_job WHERE unit_key GLOB 's[0-9]*e[0-9]*')",
                    [request_id],
                ).map_err(|e| e.to_string())?;
                conn.execute(
                    "INSERT OR IGNORE INTO job_subscription(request_id,job_id)
                     SELECT ?1,id FROM (SELECT child.id, row_number() OVER
                       (PARTITION BY child.unit_key ORDER BY (child.state='available') DESC,child.id) AS preference
                     FROM job_subscription peer
                     JOIN job_subscription link ON link.request_id=peer.request_id
                     JOIN acquisition_job child ON child.id=link.job_id
                     WHERE peer.job_id=?2 AND peer.request_id<>?1 AND child.detached=0
                       AND child.language_key=?3 AND child.catalog_id=?4
                       AND child.unit_key GLOB 's[0-9]*e[0-9]*') WHERE preference=1",
                    params![request_id, identity, options.language_key, catalog_id],
                ).map_err(|e| e.to_string())?;
            }
            conn.execute(
                "DELETE FROM job_subscription WHERE request_id=? AND job_id IN
                 (SELECT id FROM acquisition_job WHERE unit_key='title' AND id<>?)",
                params![request_id, identity],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS
                 (SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)",
                [],
            )
            .map_err(|e| e.to_string())?;
        }
        if created
            && options.manual
            && !matches!(kind, "tv" | "anime" | "manga" | "manhwa" | "webtoon")
        {
            conn.execute(
                "UPDATE acquisition_job SET state='manual',message='Waiting for an administrator to choose a version.',updated=? WHERE id=?",
                params![crate::acquisition::now(), identity],
            )
            .map_err(|e| e.to_string())?;
        }
        // A new job for an unreleased or undated title is parked immediately:
        // it must never reach a provider search until its release date passes.
        if created {
            let unit_value: Value =
                serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
            if crate::release_dates::job_gated(conn, catalog_id, &unit_key, &unit_value) {
                let today = crate::calendar::today_utc();
                let status = crate::release_dates::evaluate_job(
                    conn,
                    catalog_id,
                    &unit_key,
                    &unit_value,
                    &today,
                );
                if status.blocked() {
                    conn.execute(
                        "UPDATE acquisition_job SET state='unreleased',message=?,updated=? WHERE id=?",
                        params![status.message(), crate::acquisition::now(), identity],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }
        conn.execute(
            "INSERT INTO saved_request_start(request_id,manual,pending) VALUES(?,?,0)
             ON CONFLICT(request_id) DO UPDATE SET manual=excluded.manual,pending=0",
            params![request_id, options.manual as i64],
        )
        .map_err(|e| e.to_string())?;
        Ok(identity)
    })();
    match result {
        Ok(identity) => {
            conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            Ok(Some(identity))
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

#[derive(Debug, Default)]
pub struct JobChange<'a> {
    pub state: Option<&'a str>,
    pub message: Option<&'a str>,
    pub selected_release: Option<Option<i64>>,
    pub client_id: Option<Option<&'a str>>,
    pub progress: Option<f64>,
    pub imported: Option<&'a Value>,
    pub detached: Option<bool>,
}

/// Apply bounded mutable job fields and emit the same durable state event used
/// by the Python queue.
pub fn transition(conn: &Connection, job_id: i64, change: JobChange<'_>) -> Result<bool, String> {
    let mut fields = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    macro_rules! push {
        ($name:literal, $value:expr) => {{
            fields.push(concat!($name, "=?"));
            values.push($value);
        }};
    }
    if let Some(value) = change.state {
        push!("state", value.to_string().into());
    }
    if let Some(value) = change.message {
        push!("message", value.to_string().into());
    }
    if let Some(value) = change.selected_release {
        push!(
            "selected_release",
            value
                .map(Into::into)
                .unwrap_or(rusqlite::types::Value::Null)
        );
    }
    if let Some(value) = change.client_id {
        push!(
            "client_id",
            value
                .map(|v| v.to_string().into())
                .unwrap_or(rusqlite::types::Value::Null)
        );
    }
    if let Some(value) = change.progress {
        push!("progress", value.into());
    }
    if let Some(value) = change.imported {
        push!("imported", value.to_string().into());
    }
    if let Some(value) = change.detached {
        push!("detached", (value as i64).into());
    }
    if fields.is_empty() {
        return Err("Invalid job update".to_string());
    }
    fields.push("updated=?");
    values.push(crate::acquisition::now().into());
    values.push(job_id.into());
    // A second worker may have selected the same eligible row before the first
    // claimed it. Only the winner may contact the indexer.
    let guard = match change.state {
        Some("searching") => " AND detached=0 AND client_id IS NULL AND state IN ('queued','retrying')",
        _ => "",
    };
    let changed = conn
        .execute(
            &format!("UPDATE acquisition_job SET {} WHERE id=?{guard}", fields.join(",")),
            rusqlite::params_from_iter(values),
        )
        .map_err(|e| e.to_string())?;
    if changed > 0 {
        if let Some(state) = change.state {
            conn.execute(
                "DELETE FROM acquisition_transfer_estimate WHERE job_id=?",
                [job_id],
            )
            .map_err(|e| e.to_string())?;
            crate::notifications::job_event(conn, job_id, state)?;
        }
    }
    Ok(changed > 0)
}

/// Prefix of a stored download-client identity, e.g. `sabnzbd` for
/// `sabnzbd:abc123`.
pub fn client_kind(identity: &str) -> &str {
    identity.split_once(':').map(|(kind, _)| kind).unwrap_or("")
}

/// Download clients the worker can poll for progress and completion.
pub fn is_supported_transfer_client(identity: &str) -> bool {
    matches!(
        client_kind(identity),
        "sabnzbd" | "qbittorrent" | "qbittorrent-shared"
    )
}

fn client_label(kind: &str) -> String {
    match kind {
        "suwayomi" => "Suwayomi".to_string(),
        "" => "unknown".to_string(),
        other => other.to_string(),
    }
}

/// A job holding an identity from a retired download client cannot be polled
/// or resumed. The message keeps existing files and explains the manual path.
pub fn legacy_client_message(identity: &str) -> String {
    format!(
        "This job uses the legacy {} download client, which Stories on Hand no longer polls. Existing files were kept. Start the request again to search for another copy.",
        client_label(client_kind(identity))
    )
}

pub fn retry(conn: &Connection, job_id: i64) -> Result<bool, String> {
    let row: Option<(String, Option<String>, Option<i64>, i64, String)> = conn
        .query_row(
            "SELECT state,client_id,selected_release,detached,unit FROM acquisition_job WHERE id=?",
            [job_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((state, client_id, selected_release, detached, unit_text)) = row else {
        return Ok(false);
    };
    if detached != 0 || matches!(state.as_str(), "available" | "removed") {
        return Ok(false);
    }
    // Never send a retired client back to `importing`: the worker cannot poll
    // it, so the job would spin forever and starve active slots. Keep every
    // file and identity intact and explain the manual recovery path instead.
    if state == "blocked" {
        if let Some(identity) = client_id.as_deref() {
            let kind = client_kind(identity);
            if !kind.is_empty()
                && !is_supported_transfer_client(identity)
                && !matches!(kind, "public" | "native-chapter")
            {
                let message = legacy_client_message(identity);
                conn.execute(
                    "UPDATE acquisition_job SET message=?,updated=? WHERE id=? AND detached=0 AND state='blocked'",
                    params![message, crate::acquisition::now(), job_id],
                )
                .map_err(|e| e.to_string())?;
                return Err(message);
            }
        }
    }
    // A completed download blocked at import must resume importing from the
    // same client job instead of clearing its identity and downloading again.
    // This is only safe when the worker can still poll that client.
    if state == "blocked"
        && client_id
            .as_deref()
            .is_some_and(is_supported_transfer_client)
        && selected_release.is_some()
    {
        let changed = conn
            .execute(
                "UPDATE acquisition_job SET state='importing',message='Import retry requested.',updated=? WHERE id=? AND detached=0
             AND state='blocked'",
                params![crate::acquisition::now(), job_id],
            )
            .map_err(|e| e.to_string())?;
        if changed > 0 {
            crate::notifications::job_event(conn, job_id, "importing")?;
        }
        return Ok(changed > 0);
    }
    // Fresh search: clear the stale transfer identity but keep `imported` and
    // every library file. Drop a parked `_retryAfter` so a manual retry runs
    // on the next worker tick instead of waiting for the old backoff window.
    let mut unit: Value = serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
    let unit_text = if let Some(object) = unit.as_object_mut() {
        object.remove("_retryAfter");
        object.remove("_retryCount");
        object.remove("_nextMovieSearch");
        Value::Object(object.clone()).to_string()
    } else {
        unit_text
    };
    let changed = conn
        .execute(
            "UPDATE acquisition_job SET state='retrying',message='Retry requested.',client_id=NULL,
         selected_release=NULL,progress=0,unit=?,updated=? WHERE id=? AND detached=0
         AND state IN ('waiting','blocked','failed','paused','manual')",
            params![unit_text, crate::acquisition::now(), job_id],
        )
        .map_err(|e| e.to_string())?;
    if changed > 0 && !crate::release_dates::reclassify(conn, &crate::calendar::today_utc())?.demoted.contains(&job_id) {
        crate::notifications::job_event(conn, job_id, "retrying")?;
    }
    Ok(changed > 0)
}

pub fn cancel(conn: &Connection, job_id: i64) -> Result<bool, String> {
    let changed = conn
        .execute(
            "UPDATE acquisition_job SET state='failed',
             message='Canceled by operator. Existing downloads and library files were kept.',
             detached=1,updated=? WHERE id=? AND detached=0 AND state NOT IN ('available','removed')",
            params![crate::acquisition::now(), job_id],
        )
        .map_err(|e| e.to_string())?;
    if changed > 0 {
        conn.execute(
            "DELETE FROM acquisition_transfer_estimate WHERE job_id=?",
            [job_id],
        )
        .map_err(|e| e.to_string())?;
        crate::notifications::job_event(conn, job_id, "failed")?;
    }
    Ok(changed > 0)
}

pub fn remove(conn: &Connection, job_id: i64) -> Result<bool, String> {
    let changed = conn.execute(
        "UPDATE acquisition_job SET state='removed',message='Removed from library by an administrator. Automatic acquisition is off.',
         client_id=NULL,selected_release=NULL,progress=0,updated=? WHERE id=? AND detached=0 AND state<>'removed'",
        params![crate::acquisition::now(), job_id],
    ).map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub request_id: Option<i64>,
    pub catalog_id: i64,
    pub unit_key: String,
    pub unit: Value,
    pub state: String,
    pub scope_key: String,
    pub language_key: String,
}

fn is_pack_covering(pack: &Value, unit: &Value) -> bool {
    let season = unit.get("season").and_then(Value::as_i64);
    let episode = unit.get("episode").and_then(Value::as_i64);
    if season.is_none() || episode.is_none() {
        return false;
    }
    pack.get("_pack")
        .and_then(Value::as_array)
        .map(|entries| {
            entries.iter().any(|entry| {
                let entry_season = entry
                    .get("season")
                    .and_then(Value::as_i64)
                    .or_else(|| pack.get("season").and_then(Value::as_i64));
                entry_season == season && entry.get("episode").and_then(Value::as_i64) == episode
            })
        })
        .unwrap_or(false)
}

/// Select the next local work item using the Python worker's expansion/pack/
/// unit ordering. Catalogs held by library operations are excluded by caller.
pub fn next_job(conn: &Connection, held_catalogs: &[i64]) -> Result<Option<Job>, String> {
    let active: i64 = conn
        .query_row(
            "SELECT count(*) FROM acquisition_job WHERE detached=0
             AND state IN ('downloading','importing','submitting','uncertain')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if active >= 2 {
        return Ok(None);
    }
    let held: HashSet<i64> = held_catalogs.iter().copied().collect();
    let mut statement = conn
        .prepare(
            "SELECT id,request_id,catalog_id,unit_key,unit,state,scope_key,language_key
         FROM acquisition_job WHERE detached=0 AND client_id IS NULL AND state IN ('queued','retrying')",
        )
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([], |row| {
            let text: String = row.get(4)?;
            Ok(Job {
                id: row.get(0)?,
                request_id: row.get(1)?,
                catalog_id: row.get(2)?,
                unit_key: row.get(3)?,
                unit: serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
                state: row.get(5)?,
                scope_key: row.get(6)?,
                language_key: row.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut jobs: Vec<Job> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    jobs.retain(|job| !held.contains(&job.catalog_id) && crate::release_dates::approved(conn,job.id).unwrap_or(false));
    // Jobs with no eligible release are parked with `_retryAfter` so an
    // unreleased or unmatched title cannot starve every other retrying job.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    jobs.retain(|job| {
        if !crate::release_dates::search_slot_open(conn, job.id, job.catalog_id, &job.unit, now).unwrap_or(false) {
            return false;
        }
        job.state != "retrying"
            || job
                .unit
                .get("_retryAfter")
                .and_then(Value::as_f64)
                .is_none_or(|due| due <= now)
    });

    let packs: Vec<(i64, String, String, Value)> = {
        let mut statement = conn.prepare(
            "SELECT catalog_id,language_key,scope_key,unit FROM acquisition_job
             WHERE detached=0 AND unit_key LIKE 'season-pack:%'
             AND (state IN ('queued','retrying','searching','submitting','uncertain','downloading','importing')
                  OR (state='manual' AND json_extract(unit,'$._submissionReviewHold')=1))",
        ).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                let text: String = row.get(3)?;
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    jobs.retain(|job| {
        if job.unit.get("episode").and_then(Value::as_i64).is_none() {
            return true;
        }
        !packs.iter().any(|pack| {
            pack.0 == job.catalog_id
                && pack.1 == job.language_key
                && pack.2 == job.scope_key
                && is_pack_covering(&pack.3, &job.unit)
        })
    });
    let active_count = |job: &Job| -> i64 {
        job.request_id
            .map(|request_id| {
                conn.query_row(
                    "SELECT count(*) FROM acquisition_job WHERE request_id=? AND detached=0
             AND state IN ('downloading','importing','submitting')",
                    [request_id],
                    |row| row.get(0),
                )
                .unwrap_or(0)
            })
            .unwrap_or(0)
    };
    jobs.sort_by(|left, right| {
        let class = |job: &Job| {
            if job.unit_key == "title"
                && job
                    .unit
                    .get("seasons")
                    .and_then(Value::as_array)
                    .is_some_and(|v| !v.is_empty())
            {
                -1
            } else if job.unit_key.starts_with("season-pack:") {
                0
            } else {
                1
            }
        };
        class(left)
            .cmp(&class(right))
            .then_with(|| {
                let size = |job: &Job| {
                    job.unit
                        .get("_pack")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0)
                };
                size(right).cmp(&size(left))
            })
            .then_with(|| (left.state == "retrying").cmp(&(right.state == "retrying")))
            .then_with(|| active_count(left).cmp(&active_count(right)))
            .then_with(|| left.id.cmp(&right.id))
            .then(Ordering::Equal)
    });
    Ok(jobs.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, OptionalExtension};
    use serde_json::json;

    fn db(enabled: bool) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',provider TEXT,provider_id TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE);
             INSERT INTO catalog(id,title,kind,metadata) VALUES(1,'Film','movie','{\"kind\":\"movie\",\"regionalReleaseDates\":{\"US\":{\"physical\":\"2020-01-01\"}}}'),(2,'Show','tv','{\"kind\":\"tv\",\"seasonList\":[{\"number\":1,\"episodeCount\":1,\"airDate\":\"2020-01-01\"}]}');
             INSERT INTO request VALUES(10,5,1),(11,6,1),(12,5,2);",
        ).unwrap();
        conn.execute(
            "UPDATE catalog SET provider='tmdb',provider_id=CAST(id AS TEXT),
             metadata=json_set(metadata,'$.releaseDatesProviderId',CAST(id AS TEXT),'$.releaseDatesCheckedAt',?) WHERE id=1",
            [crate::auth::now_secs()],
        ).unwrap();
        initialize(&conn).unwrap();
        set_downloads_enabled(&conn, enabled).unwrap();
        conn
    }

    fn item(catalog_id: i64, kind: &str) -> serde_json::Value {
        json!({"catalogId": catalog_id, "kind": kind, "title": "Example"})
    }

    #[test]
    fn initialization_adds_engine_tables_and_legacy_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE request(id INTEGER PRIMARY KEY); CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,request_id INTEGER,catalog_id INTEGER NOT NULL,unit_key TEXT NOT NULL,unit TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'queued',message TEXT NOT NULL DEFAULT '',selected_release INTEGER,client_id TEXT,progress REAL NOT NULL DEFAULT 0,imported TEXT,updated TEXT NOT NULL,detached INTEGER NOT NULL DEFAULT 0); CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,job_id INTEGER NOT NULL,fingerprint TEXT NOT NULL,payload TEXT NOT NULL,UNIQUE(job_id,fingerprint));").unwrap();
        initialize(&conn).unwrap();
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(acquisition_job)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(columns.contains(&"scope_key".to_string()));
        assert!(columns.contains(&"language_key".to_string()));
        let release_columns: Vec<String> = conn
            .prepare("PRAGMA table_info(acquisition_release)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(release_columns.contains(&"rejected".to_string()));
        assert!(release_columns.contains(&"failed_at".to_string()));
        assert!(table_exists(&conn, "saved_request_start").unwrap());
        assert!(table_exists(&conn, "release_selection").unwrap());
    }

    #[test]
    fn book_without_release_date_is_not_queued() {
        let conn = db(true);
        conn.execute_batch(
            "INSERT INTO catalog(id,title,kind,metadata) VALUES(3,'Novel','book','{}'); INSERT INTO request VALUES(13,5,3);",
        )
        .unwrap();
        let options = EnqueueOptions::default();
        assert_eq!(
            enqueue(&conn, 13, &item(3, "book"), &options).unwrap(),
            None
        );
        let jobs: i64 = conn
            .query_row(
                "SELECT count(*) FROM acquisition_job WHERE request_id=13",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs, 0);
        let dated = json!({
            "catalogId": 3, "kind": "book", "title": "Novel", "releaseDate": "2026-02-01"
        });
        assert!(enqueue(&conn, 13, &dated, &options).unwrap().is_some());
    }

    #[test]
    fn enqueue_respects_download_setting_and_uses_python_defaults() {
        let conn = db(false);
        assert_eq!(
            enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default()).unwrap(),
            None
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM acquisition_job", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        set_downloads_enabled(&conn, true).unwrap();
        let id = enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        let row: (String,String,f64,i64,String,String) = conn.query_row(
            "SELECT state,message,progress,detached,unit_key,unit FROM acquisition_job WHERE id=?", [id],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).unwrap();
        assert_eq!(
            (&row.0, &row.1, row.2, row.3, &row.4),
            (
                &"queued".to_string(),
                &"".to_string(),
                0.0,
                0,
                &"title".to_string()
            )
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&row.5).unwrap(),
            json!({"manual": false})
        );
    }

    #[test]
    fn video_jobs_share_only_compatible_versions() {
        let conn = db(true);
        conn.execute_batch("ALTER TABLE request ADD COLUMN variant TEXT DEFAULT 'standard';
            ALTER TABLE request ADD COLUMN edition TEXT DEFAULT 'any';
            UPDATE request SET edition='extended' WHERE id=11;
            INSERT INTO request VALUES(13,7,1,'4k','any'),(14,8,1,'standard','extended');").unwrap();
        let schedule = |id| enqueue(&conn, id, &item(1, "movie"), &EnqueueOptions::default()).unwrap().unwrap();
        let first = schedule(10);
        let extended = schedule(11);
        assert_ne!(extended, first);
        assert_eq!(extended, schedule(14));
        let uhd = schedule(13);
        assert_ne!(uhd, first);
        assert_ne!(uhd, extended);
        let unit = |id| conn.query_row("SELECT unit FROM acquisition_job WHERE id=?", [id], |row| row.get::<_,String>(0)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&unit(extended)).unwrap()["_requestOptions"]["edition"], "extended");
        assert_eq!(serde_json::from_str::<Value>(&unit(uhd)).unwrap()["_requestOptions"]["variant"], "4k");
    }

    #[test]
    fn episode_sharing_preserves_language_and_version() {
        let conn = db(true);
        conn.execute_batch("INSERT INTO request VALUES(13,6,2),(14,7,2),(15,8,2);").unwrap();
        for (id, version, lang) in [(12,"hd","en"),(13,"hd","fr"),(14,"uhd","en"),(15,"hd","en")] {
            let options = EnqueueOptions {
                language_key: lang.into(),
                scope_key: version.into(),
                ..Default::default()
            };
            enqueue(&conn, id, &item(2, "tv"), &options).unwrap().unwrap();
            crate::engine_runtime::tick(&conn, &json!({})).unwrap();
        }
        let child = |id| conn.query_row(
            "SELECT j.id FROM job_subscription s JOIN acquisition_job j ON j.id=s.job_id
             WHERE s.request_id=? AND j.unit_key='s01e01'", [id], |r| r.get::<_,i64>(0)).unwrap();
        assert_ne!(child(12), child(13));
        assert_ne!(child(12), child(14));
        assert_eq!(child(12), child(15));
    }

    #[test]
    fn distinct_season_selections_do_not_share_title_jobs() {
        let conn = db(true);
        conn.execute_batch("INSERT INTO request VALUES(13,6,2),(14,7,2);").unwrap();
        let seasons = crate::seasons::SeasonRequests::new(&conn).unwrap();
        let schedule = |id, season| {
            seasons.store(id, &json!({"mode":"selected","seasons":[season],"futureSeasons":false})).unwrap();
            enqueue(&conn, id, &item(2, "tv"), &EnqueueOptions::default()).unwrap().unwrap()
        };
        let first = schedule(12, 1);
        assert_ne!(first, schedule(13, 2));
        assert_eq!(first, schedule(14, 1));
        crate::engine_runtime::tick(&conn, &json!({})).unwrap();
        let episodes = |id| conn.query_row(
            "SELECT count(*) FROM job_subscription s JOIN acquisition_job j ON j.id=s.job_id
             WHERE s.request_id=? AND j.unit_key='s01e01'", [id], |r| r.get::<_,i64>(0)).unwrap();
        assert_eq!(episodes(12), 1);
        assert_eq!(episodes(13), 0);
        assert_eq!(episodes(14), 1);
        conn.execute("INSERT INTO request VALUES(15,8,2)", []).unwrap();
        assert_eq!(first, schedule(15, 1));
        assert_eq!(episodes(15), 1);
    }

    #[test]
    fn enqueue_deduplicates_shared_work_and_replaces_only_title_subscription() {
        let conn = db(true);
        let first = enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        let same = enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        let shared = enqueue(&conn, 11, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(first, same);
        assert_eq!(first, shared);
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM job_subscription WHERE job_id=?",
                [first],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );

        let changed = EnqueueOptions {
            scope_key: "new-scope".into(),
            ..Default::default()
        };
        let replacement = enqueue(&conn, 10, &item(1, "movie"), &changed)
            .unwrap()
            .unwrap();
        assert_ne!(replacement, first);
        assert!(conn
            .query_row(
                "SELECT 1 FROM job_subscription WHERE request_id=10 AND job_id=?",
                [first],
                |_| Ok(())
            )
            .optional()
            .unwrap()
            .is_none());
        assert_eq!(
            conn.query_row(
                "SELECT detached FROM acquisition_job WHERE id=?",
                [first],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0,
            "other subscriber keeps shared job attached"
        );
    }

    #[test]
    fn manual_enqueue_holds_new_single_title_but_not_series() {
        let conn = db(true);
        let manual = EnqueueOptions {
            manual: true,
            ..Default::default()
        };
        let film = enqueue(&conn, 10, &item(1, "movie"), &manual)
            .unwrap()
            .unwrap();
        let show = enqueue(&conn, 12, &item(2, "tv"), &manual)
            .unwrap()
            .unwrap();
        let film_state: (String, String) = conn
            .query_row(
                "SELECT state,message FROM acquisition_job WHERE id=?",
                [film],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            film_state,
            (
                "manual".into(),
                "Waiting for an administrator to choose a version.".into()
            )
        );
        assert_eq!(
            conn.query_row(
                "SELECT state FROM acquisition_job WHERE id=?",
                [show],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "queued"
        );
    }

    #[test]
    fn cancel_retry_and_remove_are_guarded_transitions() {
        let conn = db(true);
        let id = enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        transition(
            &conn,
            id,
            JobChange {
                state: Some("waiting"),
                message: Some("No release"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(retry(&conn, id).unwrap());
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=?", [id], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "retrying"
        );
        assert!(cancel(&conn, id).unwrap());
        let canceled: (String, String, i64) = conn
            .query_row(
                "SELECT state,message,detached FROM acquisition_job WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            canceled,
            (
                "failed".into(),
                "Canceled by operator. Existing downloads and library files were kept.".into(),
                1
            )
        );
        assert!(!retry(&conn, id).unwrap());
        assert!(!cancel(&conn, id).unwrap());

        let other = enqueue(
            &conn,
            11,
            &item(1, "movie"),
            &EnqueueOptions {
                scope_key: "other".into(),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert!(remove(&conn, other).unwrap());
        assert_eq!(
            conn.query_row(
                "SELECT state FROM acquisition_job WHERE id=?",
                [other],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "removed"
        );
    }

    #[test]
    fn transition_updates_message_import_and_emits_job_event() {
        let conn = db(true);
        crate::notifications::initialize(&conn).unwrap();
        let id = enqueue(&conn, 10, &item(1, "movie"), &EnqueueOptions::default())
            .unwrap()
            .unwrap();
        transition(
            &conn,
            id,
            JobChange {
                state: Some("available"),
                message: Some("Ready in library"),
                imported: Some(&json!({"files":["Movies/Film.mkv"]})),
                progress: Some(100.0),
                ..Default::default()
            },
        )
        .unwrap();
        let row: (String, String, String, f64) = conn
            .query_row(
                "SELECT state,message,imported,progress FROM acquisition_job WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (row.0, row.1, row.3),
            ("available".into(), "Ready in library".into(), 100.0)
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&row.2).unwrap()["files"][0],
            "Movies/Film.mkv"
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM notification_event WHERE category='ready'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn worker_recovery_requeues_safe_work_and_marks_uncertain_submission() {
        let conn = db(true);
        conn.execute_batch(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,client_id,updated) VALUES
             (1,10,1,'title','{}','searching','','', 'old'),
             (2,10,1,'s01e01','{}','submitting','','client', 'old'),
             (3,10,1,'s01e02','{}','downloading','','public:42', 'old'),
             (4,10,1,'s01e03','{}','downloading','','sabnzbd:42', 'old');
             INSERT INTO engine_setting VALUES('worker-lease','9999999999');"
        ).unwrap();
        recover_worker(&conn).unwrap();
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "queued"
        );
        let uncertain: (String, String) = conn
            .query_row(
                "SELECT state,message FROM acquisition_job WHERE id=2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            uncertain,
            (
                "uncertain".into(),
                "The server restarted during submission. Check the client before retrying.".into()
            )
        );
        let recovered: (String, Option<String>) = conn
            .query_row(
                "SELECT state,client_id FROM acquisition_job WHERE id=3",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(recovered, ("queued".into(), None));
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=4", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "downloading"
        );
        assert!(conn
            .query_row(
                "SELECT 1 FROM engine_setting WHERE key='worker-lease'",
                [],
                |_| Ok(())
            )
            .optional()
            .unwrap()
            .is_none());
    }

    #[test]
    fn next_job_prioritizes_expansion_then_largest_pack_then_units() {
        let conn = db(true);
        let insert = |key: &str, unit: serde_json::Value| {
            conn.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated) VALUES(10,1,?,?, 'queued','now')", rusqlite::params![key,unit.to_string()]).unwrap();
            conn.last_insert_rowid()
        };
        let episode = insert("s01e01", json!({"episode":1,"season":1}));
        let small = insert(
            "season-pack:1",
            json!({"_pack":[{"season":1,"episode":1},{"season":1,"episode":2}]}),
        );
        let large = insert("season-pack:2", json!({"_pack":[1,2,3]}));
        let title = insert("title", json!({"seasons":[1]}));
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, title);
        conn.execute(
            "UPDATE acquisition_job SET state='expanded' WHERE id=?",
            [title],
        )
        .unwrap();
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, large);
        conn.execute(
            "UPDATE acquisition_job SET state='manual' WHERE id=?",
            [large],
        )
        .unwrap();
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, small);
        conn.execute(
            "UPDATE acquisition_job SET state='manual' WHERE id=?",
            [small],
        )
        .unwrap();
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, episode);
        assert!(next_job(&conn, &[1]).unwrap().is_none());
    }

    #[test]
    fn next_job_skips_retrying_jobs_until_retry_after() {
        let conn = db(true);
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated) VALUES(10,1,'title','{\"_retryAfter\":9999999999}','retrying','now')",
            [],
        )
        .unwrap();
        let parked = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated) VALUES(11,1,'title','{}','retrying','now')",
            [],
        )
        .unwrap();
        let due = conn.last_insert_rowid();
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, due);
        let past: f64 = 1.0;
        conn.execute(
            "UPDATE acquisition_job SET unit=? WHERE id=?",
            rusqlite::params![json!({"_retryAfter": past}).to_string(), parked],
        )
        .unwrap();
        assert_eq!(next_job(&conn, &[]).unwrap().unwrap().id, parked);
    }

    fn insert_blocked_job(
        conn: &Connection,
        id: i64,
        state: &str,
        client_id: Option<&str>,
        selected_release: Option<i64>,
        unit: &str,
        imported: &str,
    ) {
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,selected_release,client_id,progress,imported,updated) VALUES(?,10,1,'title',?,?,?,?,?,100.0,?,'old')",
            rusqlite::params![
                id,
                unit,
                state,
                "The download is ready, but its location, space or import needs attention. Existing files were kept.",
                selected_release,
                client_id,
                imported
            ],
        )
        .unwrap();
    }

    #[test]
    fn retry_resumes_supported_blocked_import_without_reclearing_identity() {
        let conn = db(true);
        insert_blocked_job(
            &conn,
            20,
            "blocked",
            Some("sabnzbd:abc"),
            Some(7),
            "{}",
            r#"{"files":["Film/Film.mkv"]}"#,
        );
        assert!(retry(&conn, 20).unwrap());
        let row: (String, String, Option<String>, Option<i64>, String) = conn
            .query_row(
                "SELECT state,message,client_id,selected_release,imported FROM acquisition_job WHERE id=20",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row.0, "importing");
        assert_eq!(row.1, "Import retry requested.");
        assert_eq!(row.2.as_deref(), Some("sabnzbd:abc"));
        assert_eq!(row.3, Some(7));
        assert!(row.4.contains("Film/Film.mkv"), "imported kept: {}", row.4);
    }

    #[test]
    fn retry_refuses_retired_client_blocked_job_with_clear_diagnostic() {
        let conn = db(true);
        insert_blocked_job(
            &conn,
            21,
            "blocked",
            Some("suwayomi:1221"),
            Some(9),
            r#"{"number":1221}"#,
            r#"{"files":["Manga/Chapter 1.cbz"]}"#,
        );
        let error = retry(&conn, 21).unwrap_err();
        assert!(error.contains("legacy Suwayomi"), "{error}");
        assert!(error.contains("Existing files were kept"), "{error}");
        let row: (String, String, Option<String>, Option<i64>, String) = conn
            .query_row(
                "SELECT state,message,client_id,selected_release,imported FROM acquisition_job WHERE id=21",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row.0, "blocked");
        assert_eq!(row.1, error);
        assert_eq!(row.2.as_deref(), Some("suwayomi:1221"));
        assert_eq!(row.3, Some(9));
        assert!(row.4.contains("Manga/Chapter 1.cbz"), "{}", row.4);
    }

    #[test]
    fn retry_requeues_blocked_job_near_immediately_and_keeps_imported_files() {
        let conn = db(true);
        insert_blocked_job(
            &conn,
            22,
            "blocked",
            None,
            Some(5),
            r#"{"season":1,"_retryAfter":9999999999}"#,
            r#"{"files":["Show/Existing.mkv"]}"#,
        );
        assert!(retry(&conn, 22).unwrap());
        let row: (String, String, Option<String>, Option<i64>, f64, String, String) = conn
            .query_row(
                "SELECT state,message,client_id,selected_release,progress,unit,imported FROM acquisition_job WHERE id=22",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .unwrap();
        assert_eq!(row.0, "retrying");
        assert_eq!(row.1, "Retry requested.");
        assert_eq!(row.2, None);
        assert_eq!(row.3, None);
        assert_eq!(row.4, 0.0);
        let unit: serde_json::Value = serde_json::from_str(&row.5).unwrap();
        assert!(unit.get("_retryAfter").is_none(), "{unit}");
        assert_eq!(unit["season"], json!(1));
        assert!(row.6.contains("Show/Existing.mkv"), "{}", row.6);
        assert_eq!(
            next_job(&conn, &[]).unwrap().unwrap().id,
            22,
            "manual retry must run without waiting for the stale backoff"
        );
    }
}
