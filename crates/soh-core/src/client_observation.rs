//! Distinguish a lost tracker row from an outage or a brief queue transition.
//! Mirrors Python `client_observation.py`.

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

pub const ABSENCE_WINDOW: f64 = 12.0;
pub const MAX_SAMPLE_GAP: f64 = 300.0;
pub const CHECKING: &str =
    "The client did not list this download. Checking again before changing its status.";
pub const MISSING: &str = "The client still does not list this download. Check its queue and history. Nothing was submitted again.";
pub const OUTAGE: &str = "Could not read the download client. Last known progress is kept. Stories on Hand will check again.";

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(|v| match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    })
}

pub fn observe(
    conn: &Connection,
    job: &Value,
    kind: &str,
    stamp: Option<f64>,
) -> Result<(), String> {
    let client_id = text(job.get("client_id"));
    if !matches!(kind, "missing" | "unreachable") || client_id.as_deref().unwrap_or("").is_empty() {
        return Ok(());
    }
    let job_id = job
        .get("id")
        .and_then(Value::as_i64)
        .ok_or("Invalid acquisition job")?;
    let stamp = stamp.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    });
    let own_tx = conn.is_autocommit();
    if own_tx {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;
    }
    let outcome = (|| -> Result<(), String> {
        let current: Option<(String, Option<String>, String, String, String, bool, String, Option<String>)> = conn.query_row(
            "SELECT client_id,selected_release,unit,scope_key,language_key,detached,state,message FROM acquisition_job WHERE id=?",
            rusqlite::params![job_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)),
        ).optional().map_err(|e| e.to_string())?;
        let Some((
            current_client,
            selected,
            unit,
            scope,
            language,
            detached,
            state,
            current_message,
        )) = current
        else {
            return Ok(());
        };
        let same = !detached
            && matches!(state.as_str(), "downloading" | "importing")
            && Some(current_client.as_str()) == client_id.as_deref()
            && selected == text(job.get("selected_release"))
            && Some(unit) == text(job.get("unit"))
            && Some(scope) == text(job.get("scope_key"))
            && Some(language) == text(job.get("language_key"));
        if !same {
            return Ok(());
        }
        let previous: Option<(String,String,f64)> = conn.query_row("SELECT client_id,kind,first_seen FROM acquisition_client_observation WHERE job_id=?", rusqlite::params![job_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e| e.to_string())?;
        let consecutive = previous.as_ref().is_some_and(|(client, old_kind, first)| {
            client == client_id.as_ref().unwrap()
                && old_kind == kind
                && stamp - *first >= 0.0
                && (kind != "missing" || stamp - *first <= MAX_SAMPLE_GAP)
        });
        let first = if consecutive {
            previous.as_ref().unwrap().2
        } else {
            stamp
        };
        if !consecutive {
            conn.execute("INSERT INTO acquisition_client_observation VALUES(?,?,?,?) ON CONFLICT(job_id) DO UPDATE SET client_id=excluded.client_id,kind=excluded.kind,first_seen=excluded.first_seen", rusqlite::params![job_id,client_id,kind,first]).map_err(|e| e.to_string())?;
        }
        let confirmed = kind == "missing" && stamp - first >= ABSENCE_WINDOW;
        let message = if confirmed {
            MISSING
        } else if kind == "missing" {
            CHECKING
        } else {
            OUTAGE
        };
        if current_message.as_deref() != Some(message) || confirmed {
            conn.execute(
                "UPDATE acquisition_job SET state=?,message=?,updated=? WHERE id=?",
                rusqlite::params![
                    if confirmed { "blocked" } else { state.as_str() },
                    message,
                    crate::acquisition::now(),
                    job_id
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        conn.execute(
            "DELETE FROM acquisition_transfer_estimate WHERE job_id=? AND client_id=?",
            rusqlite::params![job_id, client_id],
        )
        .map_err(|e| e.to_string())?;
        if confirmed {
            crate::notifications::job_event(conn, job_id, "blocked")?;
        }
        Ok(())
    })();
    if own_tx {
        if outcome.is_ok() {
            conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
        } else {
            let _ = conn.execute_batch("ROLLBACK");
        }
    }
    outcome
}

pub fn clear(conn: &Connection, job: &Value) -> Result<(), String> {
    let Some(job_id) = job.get("id").and_then(Value::as_i64) else {
        return Ok(());
    };
    let Some(client_id) = text(job.get("client_id")) else {
        return Ok(());
    };
    let exists = conn
        .query_row(
            "SELECT 1 FROM acquisition_client_observation WHERE job_id=? AND client_id=?",
            rusqlite::params![job_id, client_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if exists {
        conn.execute(
            "DELETE FROM acquisition_client_observation WHERE job_id=? AND client_id=?",
            rusqlite::params![job_id, client_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use serde_json::json;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,client_id TEXT,selected_release TEXT,unit TEXT,scope_key TEXT,language_key TEXT,detached INTEGER,state TEXT,message TEXT,updated TEXT,unit_key TEXT);CREATE TABLE acquisition_client_observation(job_id INTEGER PRIMARY KEY,client_id TEXT,kind TEXT,first_seen REAL);CREATE TABLE acquisition_transfer_estimate(job_id INTEGER,client_id TEXT);INSERT INTO acquisition_job VALUES(1,'sabnzbd:a','release','{}','scope','en',0,'downloading','old','old','title');INSERT INTO acquisition_transfer_estimate VALUES(1,'sabnzbd:a');").unwrap();
        db
    }

    fn job() -> Value {
        json!({"id":1,"client_id":"sabnzbd:a","selected_release":"release","unit":"{}","scope_key":"scope","language_key":"en"})
    }

    #[test]
    fn missing_requires_consecutive_window() {
        let db = db();
        observe(&db, &job(), "missing", Some(100.0)).unwrap();
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "downloading"
        );
        assert_eq!(
            db.query_row("SELECT message FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            CHECKING
        );
        observe(&db, &job(), "missing", Some(112.0)).unwrap();
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "blocked"
        );
        assert_eq!(
            db.query_row("SELECT message FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            MISSING
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM acquisition_transfer_estimate",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn unreachable_and_clear_preserve_tracking_rules() {
        let db = db();
        observe(&db, &job(), "unreachable", Some(5.0)).unwrap();
        assert_eq!(
            db.query_row("SELECT message FROM acquisition_job", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            OUTAGE
        );
        clear(&db, &job()).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM acquisition_client_observation",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        db.execute(
            "UPDATE acquisition_job SET selected_release='different'",
            params![],
        )
        .unwrap();
        observe(&db, &job(), "missing", Some(20.0)).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM acquisition_client_observation",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        observe(
            &db,
            &json!({"id":1,"client_id":null}),
            "missing",
            Some(20.0),
        )
        .unwrap();
    }
}
