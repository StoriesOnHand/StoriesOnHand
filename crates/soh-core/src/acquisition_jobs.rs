//! Native acquisition jobs. Mirrors `Jobs` in Python `acquisition.py` for the
//! DB-backed state, release choice ranking, transfer labels and summaries.
//! Notification hooks (`notifications.job_event`) and `enqueue` (needs the
//! request-option/season-policy tables) are tracked as follow-up work.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::acquisition::is_re;
use crate::release_management;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS acquisition_job(
 id INTEGER PRIMARY KEY, request_id INTEGER, catalog_id INTEGER NOT NULL,
 unit_key TEXT NOT NULL, unit TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
 message TEXT NOT NULL DEFAULT '', selected_release INTEGER, client_id TEXT,
 progress REAL NOT NULL DEFAULT 0, imported TEXT, updated TEXT NOT NULL,
 detached INTEGER NOT NULL DEFAULT 0, scope_key TEXT NOT NULL DEFAULT '',
 language_key TEXT NOT NULL DEFAULT '');
CREATE TABLE IF NOT EXISTS acquisition_release(
 id INTEGER PRIMARY KEY, job_id INTEGER NOT NULL REFERENCES acquisition_job(id) ON DELETE CASCADE,
 fingerprint TEXT NOT NULL, payload TEXT NOT NULL, rejected INTEGER NOT NULL DEFAULT 0,
 failed_at REAL, UNIQUE(job_id,fingerprint));
CREATE TABLE IF NOT EXISTS job_subscription(
 request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE,
 job_id INTEGER NOT NULL REFERENCES acquisition_job(id) ON DELETE CASCADE,
 PRIMARY KEY(request_id,job_id));
CREATE TABLE IF NOT EXISTS acquisition_transfer_estimate(
 job_id INTEGER NOT NULL REFERENCES acquisition_job(id) ON DELETE CASCADE,
 client_id TEXT NOT NULL, sampled_at INTEGER NOT NULL, seconds INTEGER NOT NULL,
 PRIMARY KEY(job_id,client_id));
CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn py_round_int(value: f64) -> i64 {
    let rounded = value.round();
    if (value - value.trunc()).abs() == 0.5 && rounded % 2.0 != 0.0 {
        (rounded - value.signum()) as i64
    } else {
        rounded as i64
    }
}

fn py_round_1(value: f64) -> f64 {
    // round(x, 1) on non-tie values is x rounded to 1 decimal; the exact
    // banker's tie case is rare for averaged progress and kept simple.
    (value * 10.0).round() / 10.0
}

pub struct Jobs {
    pub conn: Connection,
}

impl Jobs {
    pub fn new(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    fn setting(&self, key: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM engine_setting WHERE key=?",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn preference(&self) -> String {
        match self.setting("download-preference") {
            Some(v) if v == "usenet-first" || v == "torrent-first" => v,
            _ => "usenet-first".to_string(),
        }
    }

    pub fn set_preference(&self, value: &str) -> Result<(), String> {
        if value != "usenet-first" && value != "torrent-first" {
            return Err("Choose Usenet first or torrents first.".to_string());
        }
        self.set_setting("download-preference", value)
    }

    pub fn enabled(&self) -> bool {
        self.setting("enabled").as_deref() == Some("true")
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.set_setting("enabled", &serde_json::to_string(&enabled).unwrap())
    }

    pub fn feed_enabled(&self) -> bool {
        self.setting("release-feed-enabled").as_deref() == Some("true")
    }

    pub fn set_feed_enabled(&self, enabled: &Value) -> Result<(), String> {
        match enabled {
            Value::Bool(b) => self.set_setting(
                "release-feed-enabled",
                &serde_json::to_string(b).unwrap(),
            ),
            _ => Err("Choose whether to monitor new releases.".to_string()),
        }
    }

    pub fn reject(&self, job_id: i64, release_id: i64) -> Result<i64, String> {
        let stamp = epoch_now();
        let changed = self
            .conn
            .execute(
                "UPDATE acquisition_release SET rejected=1,failed_at=? WHERE id=? AND job_id=?",
                params![stamp, release_id, job_id],
            )
            .map_err(|e| e.to_string())?;
        if changed > 0 {
            release_management::record(&self.conn, job_id, Some(release_id), "failed");
        }
        self.conn
            .query_row(
                "SELECT count(*) FROM acquisition_release WHERE job_id=? AND failed_at>=?",
                params![job_id, stamp - 21600.0],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())
    }

    pub fn record_release(&self, job_id: i64, release: &Value) -> Result<i64, String> {
        let fp = release_management::fingerprint(release);
        self.conn
            .query_row(
                "INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?) \
                 ON CONFLICT(job_id,fingerprint) DO UPDATE SET payload=excluded.payload RETURNING id",
                params![job_id, fp, serde_json::to_string(release).unwrap()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    }

    pub fn releases(&self, job_id: i64, releases: &[Value]) -> Result<(), String> {
        for release in releases {
            self.record_release(job_id, release)?;
        }
        Ok(())
    }

    fn choice_order(
        eligible: bool,
        selectable: bool,
        assessment: &Value,
        protocol: &str,
        preferred: &str,
        arr_order: bool,
    ) -> Vec<f64> {
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let rank = -assessment.get("qualityRank").and_then(Value::as_f64).unwrap_or(0.0);
        let cfs = -assessment
            .get("customFormatScore")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let proto = flag(protocol != preferred);
        let mut key = vec![flag(!eligible), flag(!selectable)];
        if arr_order {
            key.extend([rank, cfs, proto]);
        } else {
            key.extend([proto, rank, cfs]);
        }
        key.push(-assessment.get("score").and_then(Value::as_f64).unwrap_or(0.0));
        key.push(
            -assessment
                .get("correction")
                .and_then(|c| c.get("revision"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        );
        key
    }

    fn difference(best: &[f64], other: &[f64], arr_order: bool) -> &'static str {
        let names: [&str; 7] = if arr_order {
            [
                "profile",
                "availability",
                "quality",
                "custom-format",
                "protocol",
                "preferences",
                "revision",
            ]
        } else {
            [
                "profile",
                "availability",
                "protocol",
                "quality",
                "custom-format",
                "preferences",
                "revision",
            ]
        };
        for (name, (a, b)) in names.iter().zip(best.iter().zip(other.iter())) {
            if a != b {
                return name;
            }
        }
        "tie"
    }

    /// Python `Jobs.choices`.
    pub fn choices(&self, job_id: i64) -> Result<Vec<Value>, String> {
        let blocked = release_management::blocked_fingerprints(&self.conn);
        let mut stmt = self
            .conn
            .prepare("SELECT id,payload,rejected,fingerprint FROM acquisition_release WHERE job_id=?")
            .map_err(|e| e.to_string())?;
        let rows: Vec<(i64, String, i64, String)> = stmt
            .query_map(params![job_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let cutoff = epoch_now() - 3600.0;
        let mut result: Vec<Value> = Vec::new();
        for (id, payload, rejected, fingerprint) in rows {
            let r: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
            if truthy(r.get("baselineOnly").unwrap_or(&Value::Null)) {
                continue;
            }
            if let Some(fetched) = r.get("fetched").and_then(Value::as_f64) {
                if truthy(&json!(fetched)) && fetched < cutoff {
                    continue;
                }
            }
            let mut assessment = r
                .get("assessment")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if rejected != 0 {
                assessment.insert("eligible".into(), Value::Bool(false));
                assessment.insert("selectable".into(), Value::Bool(false));
                let mut reasons: Vec<Value> = assessment
                    .get("reasons")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                reasons.push(json!("This copy previously failed; skipped automatically"));
                assessment.insert("reasons".into(), Value::Array(reasons));
            }
            if blocked.contains(&fingerprint) {
                assessment.insert("eligible".into(), Value::Bool(false));
                assessment.insert("selectable".into(), Value::Bool(false));
                assessment.insert("releaseBlocked".into(), Value::Bool(true));
                let mut reasons: Vec<Value> = assessment
                    .get("reasons")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                reasons.push(json!("This release is blocked by an administrator"));
                assessment.insert("reasons".into(), Value::Array(reasons));
            }
            let mut entry = Map::new();
            for key in ["title", "provider", "protocol", "size", "seeders"] {
                entry.insert(key.into(), r.get(key).cloned().unwrap_or(Value::Null));
            }
            entry.insert("assessment".into(), Value::Object(assessment));
            entry.insert("id".into(), json!(id));
            result.push(Value::Object(entry));
        }
        let preferred = if self.preference() == "torrent-first" {
            "torrent"
        } else {
            "usenet"
        };
        let arr_order = result.iter().any(|r| {
            r["assessment"]
                .get("arrOrder")
                .map(truthy)
                .unwrap_or(false)
        });
        let key_of = |r: &Value| -> Vec<f64> {
            let a = &r["assessment"];
            let eligible = a.get("eligible").map(|v| truthy(v) || v.as_f64() == Some(1.0)).unwrap_or(false);
            let selectable = a
                .get("selectable")
                .or_else(|| a.get("identityMatches"))
                .map(truthy)
                .unwrap_or(false);
            Self::choice_order(
                eligible,
                selectable,
                a,
                r.get("protocol").and_then(Value::as_str).unwrap_or(""),
                preferred,
                arr_order,
            )
        };
        result.sort_by(|a, b| {
            let ka = key_of(a);
            let kb = key_of(b);
            ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
        });
        let keys: Vec<Vec<f64>> = result.iter().map(&key_of).collect();
        let eligible_indices: Vec<usize> = result
            .iter()
            .enumerate()
            .filter(|(_, r)| r["assessment"].get("eligible").map(truthy).unwrap_or(false))
            .map(|(i, _)| i)
            .collect();
        for idx in 0..result.len() {
            let assessment = result[idx]["assessment"].clone();
            let eligible = assessment.get("eligible").map(truthy).unwrap_or(false);
            let decision = if eligible {
                let best = eligible_indices[0];
                if idx == best {
                    let basis = if eligible_indices.len() > 1 {
                        Self::difference(&keys[best], &keys[eligible_indices[1]], arr_order)
                    } else {
                        "only-eligible"
                    };
                    json!({"status": "first", "basis": basis})
                } else {
                    json!({
                        "status": "alternative",
                        "basis": Self::difference(&keys[best], &keys[idx], arr_order)
                    })
                }
            } else {
                let selectable = assessment
                    .get("selectable")
                    .or_else(|| assessment.get("identityMatches"))
                    .map(truthy)
                    .unwrap_or(false);
                json!({"status": if selectable { "manual" } else { "unavailable" }})
            };
            result[idx]["decision"] = decision;
        }
        Ok(result)
    }

    /// Python `Jobs.summary`.
    pub fn summary(&self, request_id: i64) -> Result<Value, String> {
        summary(&self.conn, request_id).map_err(|e| e.to_string())
    }

    /// Python `Jobs.transfers`.
    pub fn transfers(&self, request_id: Option<i64>, catalog_id: Option<i64>) -> Result<Vec<Value>, String> {
        if request_id.is_some() == catalog_id.is_some() {
            return Err("Choose a request or a catalog title".to_string());
        }
        let scope = if request_id.is_none() {
            "j.catalog_id=?"
        } else {
            "j.id IN (SELECT job_id FROM job_subscription WHERE request_id=?)"
        };
        let sql = format!(
            "SELECT j.unit_key,json_extract(j.unit,'$.number'),j.progress,e.sampled_at,e.seconds \
             FROM acquisition_job j LEFT JOIN acquisition_transfer_estimate e ON e.job_id=j.id AND e.client_id=j.client_id \
             WHERE j.detached=0 AND j.state='downloading' AND {scope} ORDER BY j.id"
        );
        let arg = catalog_id.or(request_id).unwrap();
        let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows: Vec<(String, Option<Value>, Option<f64>, Option<i64>, Option<i64>)> = stmt
            .query_map(params![arg], |r| {
                let chapter: Option<rusqlite::types::Value> = r.get(1)?;
                let chapter = chapter.map(|v| match v {
                    rusqlite::types::Value::Null => Value::Null,
                    rusqlite::types::Value::Integer(i) => json!(i),
                    rusqlite::types::Value::Real(f) => json!(f),
                    rusqlite::types::Value::Text(s) => json!(s),
                    rusqlite::types::Value::Blob(_) => Value::Null,
                });
                Ok((r.get(0)?, chapter, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let stamp = epoch_now() as i64;
        let mut out = Vec::new();
        let count = rows.len();
        for (index, (key, chapter, percent, sampled, seconds)) in rows.into_iter().enumerate() {
            let index = index + 1;
            let mut label = if count == 1 {
                "Download".to_string()
            } else {
                format!("Download {index}")
            };
            if let Ok(Some(caps)) = crate::acquisition::re(r"(?i)^s(\d+)e(\d+)$").captures(&key) {
                let s: i64 = caps.get(1).unwrap().as_str().parse().unwrap_or(0);
                let e: i64 = caps.get(2).unwrap().as_str().parse().unwrap_or(0);
                label = format!("S{s:02}E{e:02}");
            } else if let Some(rest) = key.strip_prefix("chapter:") {
                let chapter_text = match &chapter {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => "None".to_string(),
                    Some(other) => other.to_string(),
                };
                label = if is_re(&crate::acquisition::re(r"^\d+(?:\.\d+)?$"), &chapter_text) {
                    format!("Chapter {chapter_text}")
                } else {
                    format!("Chapter download {index}")
                };
                let _ = rest;
            } else if let Some(seasons) = key.strip_prefix("season-pack:") {
                label = if is_re(&crate::acquisition::re(r"^\d+(?:-\d+)*$"), seasons) {
                    format!("Season {seasons} pack")
                } else {
                    "Season pack".to_string()
                };
            }
            let age = sampled.map(|s| stamp - s);
            let remaining = match (age, seconds) {
                (Some(a), Some(sec)) if (0..=120).contains(&a) && sec > a => Some(sec - a),
                _ => None,
            };
            let pct = percent.unwrap_or(0.0);
            let clamped = pct.clamp(0.0, 100.0);
            out.push(json!({
                "label": label,
                "percent": py_round_int(clamped),
                "secondsLeft": remaining
            }));
        }
        Ok(out)
    }

    /// Python `Jobs.detach`.
    pub fn detach(&self, request_id: i64) -> Result<(), String> {
        self.conn
            .execute(
                "DELETE FROM job_subscription WHERE request_id=?",
                params![request_id],
            )
            .map_err(|e| e.to_string())?;
        self.conn
            .execute(
                "UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription \
                 WHERE job_id=acquisition_job.id)",
                [],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Python `Jobs.update_in_transaction` (including release-history hooks
    /// and transfer estimate; notification delivery is a separate module).
    pub fn update_in_transaction(&self, identity: i64, values: &Map<String, Value>) -> Result<(), String> {
        let mut values = values.clone();
        let estimate = values
            .remove("eta_seconds")
            .and_then(|v| match v {
                Value::Number(n) => n.as_i64(),
                _ => None,
            });
        let allowed = ["state", "message", "selected_release", "client_id", "progress", "imported", "detached"];
        if values.is_empty() || values.keys().any(|k| !allowed.contains(&k.as_str())) {
            return Err("Invalid job update".to_string());
        }
        let state = values.get("state").and_then(Value::as_str).map(str::to_string);
        let previous: Option<(String, Option<i64>)> = if matches!(state.as_deref(), Some("downloading") | Some("available"))
            && release_management::installed(&self.conn)
        {
            self.conn
                .query_row(
                    "SELECT state,selected_release FROM acquisition_job WHERE id=?",
                    params![identity],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
        } else {
            None
        };
        let assignments: Vec<String> = values.keys().map(|k| format!("{k}=?")).collect();
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        for v in values.values() {
            bound.push(json_to_sql(v));
        }
        bound.push(rusqlite::types::Value::Text(crate::acquisition::now()));
        bound.push(rusqlite::types::Value::Integer(identity));
        let sql = format!(
            "UPDATE acquisition_job SET {},updated=? WHERE id=?",
            assignments.join(",")
        );
        self.conn
            .execute(&sql, rusqlite::params_from_iter(bound.iter()))
            .map_err(|e| e.to_string())?;
        if let Some((prev_state, prev_release)) = previous {
            let release = values
                .get("selected_release")
                .and_then(|v| v.as_i64())
                .or(prev_release);
            if state.as_deref() == Some("downloading")
                && (prev_state == "submitting" || prev_state == "uncertain")
            {
                release_management::record(&self.conn, identity, release, "grabbed");
            }
            if state.as_deref() == Some("available")
                && prev_state == "importing"
                && values.get("imported").map(truthy).unwrap_or(false)
            {
                release_management::record(&self.conn, identity, release, "imported");
            }
        }
        if let Some(state) = &state {
            self.conn
                .execute(
                    "DELETE FROM acquisition_transfer_estimate WHERE job_id=?",
                    params![identity],
                )
                .map_err(|e| e.to_string())?;
            if state == "downloading" {
                if let Some(est) = estimate {
                    if est > 0 {
                        self.conn.execute(
                            "INSERT INTO acquisition_transfer_estimate(job_id,client_id,sampled_at,seconds) \
                             SELECT id,client_id,?,? FROM acquisition_job WHERE id=? AND client_id IS NOT NULL",
                            params![epoch_now() as i64, est, identity],
                        ).map_err(|e| e.to_string())?;
                    }
                }
            }
            crate::notifications::job_event(&self.conn, identity, state)?;
        }
        Ok(())
    }

    pub fn update(&self, identity: i64, values: &Map<String, Value>) -> Result<(), String> {
        self.update_in_transaction(identity, values)
    }
}

fn json_to_sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Sql::Integer(i)
            } else {
                Sql::Real(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// Aggregate the attached acquisition jobs for one request into the summary
/// consumed by both the Library and Requests pages. Title rows are parent
/// metadata when real unit rows exist (including retrying title rows next to
/// expanded children); season packs report active transfers without inflating
/// episode/chapter counts.
pub fn summary(conn: &Connection, request_id: i64) -> rusqlite::Result<Value> {
    let mut stmt = conn.prepare(
        "SELECT j.state,j.progress,j.message,j.unit_key FROM acquisition_job j \
         JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 \
         ORDER BY j.id",
    )?;
    let rows: Vec<(String, f64, String, String)> = stmt
        .query_map(params![request_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        // Downloads can be enabled while a request has no job yet (for example
        // one saved before this build started scheduling on confirm). Say that
        // plainly instead of blaming disabled downloads.
        let message = if crate::auth::jobs_enabled(conn).unwrap_or(false) {
            "Not started yet. Use Start request to begin."
        } else {
            "Saved before downloads were enabled. Use Start request to begin."
        };
        return Ok(json!({"state":"saved","progress":0,"message":message,"total":0,"ready":0}));
    }
    let is_pack = |key: &str| key.starts_with("season-pack:");
    let unit_rows: Vec<&(String, f64, String, String)> = rows
        .iter()
        .filter(|row| row.3 != "title" && !is_pack(&row.3))
        .collect();
    let pack_rows: Vec<&(String, f64, String, String)> = rows
        .iter()
        .filter(|row| is_pack(&row.3))
        .collect();
    let title_rows: Vec<&(String, f64, String, String)> =
        rows.iter().filter(|row| row.3 == "title").collect();
    let active_pack = pack_rows.iter().copied().find(|row| {
        matches!(
            row.0.as_str(),
            "downloading" | "importing" | "submitting" | "uncertain"
        )
    });
    let has_unit_rows = !unit_rows.is_empty();
    // While a broader season selection awaits expansion the existing episodes
    // describe only the previous selection, not a completed new request.
    let pending_expansion = title_rows.iter().any(|row| row.0 == "queued")
        && unit_rows.iter().any(|row| row.3.starts_with('s') && row.3.contains('e'));
    let (units, pack_active) = if pending_expansion {
        (title_rows, None)
    } else if has_unit_rows {
        (unit_rows, active_pack)
    } else if !pack_rows.is_empty() {
        (pack_rows, None)
    } else {
        (title_rows, None)
    };
    let total = units.len();
    let ready = units.iter().filter(|row| row.0 == "available").count();
    let monitoring = rows.iter().any(|row| row.0 == "monitoring");
    let mut decision_states: Vec<&str> = units.iter().map(|row| row.0.as_str()).collect();
    if let Some(pack) = pack_active {
        decision_states.push(pack.0.as_str());
    }
    if monitoring {
        decision_states.push("monitoring");
    }
    if decision_states.iter().all(|state| *state == "removed") {
        return Ok(json!({"state":"removed","progress":0,"message":"Removed from library. Automatic acquisition is off; history and recommendations are kept.","total":total,"ready":0}));
    }
    let state = if total > 0 && ready == total && pack_active.is_none() {
        "available"
    } else if ready > 0 {
        "partial"
    } else {
        [
            "downloading",
            "importing",
            "retrying",
            "searching",
            "expanding",
            "submitting",
            "blocked",
            "failed",
            "uncertain",
            "manual",
            "unreleased",
            "queued",
            "waiting",
            "expanded",
            "paused",
            "monitoring",
            "removed",
        ]
        .into_iter()
        .find(|candidate| decision_states.contains(candidate))
        .unwrap_or("waiting")
    };
    let progress = py_round_1(match pack_active {
        Some(pack) => pack.1,
        None => units.iter().map(|row| row.1).sum::<f64>() / total.max(1) as f64,
    });
    let label = if units[0].3.starts_with("chapter:") {
        "chapters"
    } else {
        "episodes"
    };
    let mut message = if units.len() == 1 {
        units[0].2.clone()
    } else {
        format!("{ready} of {total} {label} ready")
    };
    if monitoring {
        message.push_str(" · series is still monitored");
    }
    if pack_active.is_some() && has_unit_rows {
        message.push_str(" · season pack in progress");
    }
    Ok(json!({"state": state, "progress": progress, "message": message, "total": total, "ready": ready}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE request(id INTEGER PRIMARY KEY, catalog_id INTEGER); \
             CREATE TABLE catalog(id INTEGER PRIMARY KEY);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn settings_and_releases() {
        let jobs = Jobs::new(db()).unwrap();
        assert_eq!(jobs.preference(), "usenet-first");
        assert!(jobs.set_preference("torrent-first").is_ok());
        assert!(jobs.set_preference("bogus").is_err());
        assert_eq!(jobs.preference(), "torrent-first");
        assert!(!jobs.enabled());
        jobs.set_enabled(true).unwrap();
        assert!(jobs.enabled());
        assert!(jobs.set_feed_enabled(&json!("yes")).is_err());
        jobs.set_feed_enabled(&json!(true)).unwrap();
        assert!(jobs.feed_enabled());
    }

    #[test]
    fn choices_rank_and_decisions() {
        let jobs = Jobs::new(db()).unwrap();
        jobs.conn
            .execute(
                "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,updated) VALUES(1,NULL,1,'title','{}','now')",
                [],
            )
            .unwrap();
        let release = |title: &str, protocol: &str, eligible: bool, score: i64| {
            json!({"provider": "p", "guid": title, "title": title, "protocol": protocol, "size": 1,
                   "assessment": {"eligible": eligible, "identityMatches": true, "selectable": eligible,
                                  "reasons": [], "score": score}})
        };
        jobs.releases(1, &[
            release("usenet-good", "usenet", true, 50),
            release("torrent-better", "torrent", true, 90),
            release("usenet-bad", "usenet", false, 10),
        ]).unwrap();
        let choices = jobs.choices(1).unwrap();
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[0]["title"], "usenet-good");
        assert_eq!(choices[0]["decision"], json!({"status": "first", "basis": "protocol"}));
        assert_eq!(choices[1]["title"], "torrent-better");
        assert_eq!(choices[1]["decision"], json!({"status": "alternative", "basis": "protocol"}));
        assert_eq!(choices[2]["decision"], json!({"status": "unavailable"}));
    }

    #[test]
    fn summary_and_transfers() {
        let jobs = Jobs::new(db()).unwrap();
        jobs.conn.execute("INSERT INTO request VALUES(1,1)", []).unwrap();
        jobs.conn.execute("INSERT INTO catalog VALUES(1)", []).unwrap();
        assert_eq!(jobs.summary(1).unwrap()["state"], "saved");
        jobs.conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,progress,message,updated) \
             VALUES(1,1,1,'s01e01','{}','downloading',50,'Working','now'),\
                    (2,1,1,'s01e02','{}','available',1,'Done','now')",
            [],
        ).unwrap();
        jobs.conn.execute("INSERT INTO job_subscription VALUES(1,1),(1,2)", []).unwrap();
        let summary = jobs.summary(1).unwrap();
        assert_eq!(summary["state"], "partial");
        assert_eq!(summary["ready"], 1);
        assert_eq!(summary["total"], 2);
        assert_eq!(summary["progress"], 25.5);
        let transfers = jobs.transfers(Some(1), None).unwrap();
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0]["label"], "S01E01");
        assert_eq!(transfers[0]["percent"], 50);
        assert!(transfers[0]["secondsLeft"].is_null());
        assert!(jobs.transfers(None, None).is_err());
        jobs.detach(1).unwrap();
        assert_eq!(jobs.summary(1).unwrap()["state"], "saved");
    }

    #[test]
    fn update_tracks_state() {
        let jobs = Jobs::new(db()).unwrap();
        jobs.conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,updated) VALUES(1,NULL,1,'title','{}','queued','now')",
            [],
        ).unwrap();
        let mut values = Map::new();
        values.insert("state".into(), json!("downloading"));
        values.insert("client_id".into(), json!("c1"));
        values.insert("eta_seconds".into(), json!(120));
        jobs.update(1, &values).unwrap();
        let (state, client): (String, String) = jobs.conn
            .query_row("SELECT state,client_id FROM acquisition_job WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((state.as_str(), client.as_str()), ("downloading", "c1"));
        let est: i64 = jobs.conn
            .query_row("SELECT seconds FROM acquisition_transfer_estimate WHERE job_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(est, 120);
        let mut bad = Map::new();
        bad.insert("bogus".into(), json!(1));
        assert!(jobs.update(1, &bad).is_err());
    }
}
