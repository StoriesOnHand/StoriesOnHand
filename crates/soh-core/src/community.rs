//! Personal watchlists, administrator blocks and owner-scoped media issues.
//! Mirrors Python `community.py`.
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::auth::{capabilities, now_secs, User};
use crate::notifications::emit;
use crate::request_policy::check_actor_content;

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS watchlist(user_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,PRIMARY KEY(user_id,catalog_id));
CREATE TABLE IF NOT EXISTS reading_shelf(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,name TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS reading_shelf_owner ON reading_shelf(owner_id);
CREATE TABLE IF NOT EXISTS reading_shelf_title(shelf_id INTEGER NOT NULL REFERENCES reading_shelf(id) ON DELETE CASCADE,\
 catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,PRIMARY KEY(shelf_id,catalog_id));
CREATE TABLE IF NOT EXISTS blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS media_issue(id INTEGER PRIMARY KEY,catalog_id INTEGER NOT NULL REFERENCES catalog(id),owner_id INTEGER NOT NULL,type TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'open',body TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS issue_comment(id INTEGER PRIMARY KEY,issue_id INTEGER NOT NULL REFERENCES media_issue(id),author_id INTEGER NOT NULL,body TEXT NOT NULL,created_at TEXT NOT NULL);";
pub const ISSUE_TYPES: [(&str, &str); 7] = [
    ("video", "Picture / video"),
    ("audio", "Audio"),
    ("subtitles", "Subtitles"),
    ("missing", "Missing content"),
    ("reading", "Reading / pages"),
    ("metadata", "Title / metadata"),
    ("other", "Something else"),
];

#[derive(Debug, Clone)]
pub enum CommError {
    Invalid(String),
    Forbidden(String),
    Internal(String),
}

impl CommError {
    pub fn message(&self) -> &str {
        match self {
            CommError::Invalid(m) | CommError::Forbidden(m) | CommError::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            CommError::Invalid(_) => 400,
            CommError::Forbidden(_) => 403,
            CommError::Internal(_) => 500,
        }
    }
}

fn internal<E: std::fmt::Display>(e: E) -> CommError {
    CommError::Internal(e.to_string())
}

pub fn stamp() -> String {
    // Mirrors Python's timezone-aware ISO timestamp; seconds precision is enough
    // for ordering and matches the rest of the Rust core.
    let secs = now_secs();
    let days = (secs / 86400.0).floor() as i64;
    let rem = secs - (days as f64) * 86400.0;
    let (y, m, d) = civil_from_days(days);
    let h = (rem / 3600.0).floor() as i64;
    let mi = ((rem - h as f64 * 3600.0) / 60.0).floor() as i64;
    let s = (rem - h as f64 * 3600.0 - mi as f64 * 60.0).floor() as i64;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn notify(conn: &Connection, identity: i64, message: &str, key: &str, administrators: bool) -> Result<(), CommError> {
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT i.owner_id,i.catalog_id,c.title FROM media_issue i JOIN catalog c ON c.id=i.catalog_id WHERE i.id=?",
            params![identity],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((owner, catalog_id, title)) = row else { return Ok(()) };
    let _ = emit(conn, owner, "issue", &title, message, Some(catalog_id), &format!("{key}:owner"));
    if administrators {
        let _ = emit(conn, 0, "issue", &title, message, Some(catalog_id), &format!("{key}:administrators"));
    }
    Ok(())
}

pub fn text(value: &Value) -> Result<String, CommError> {
    let Some(s) = value.as_str() else {
        return Err(CommError::Invalid("Describe the issue in 3–3,000 characters.".into()));
    };
    let trimmed = s.trim();
    let len = trimmed.chars().count();
    if !(3..=3000).contains(&len) {
        return Err(CommError::Invalid("Describe the issue in 3–3,000 characters.".into()));
    }
    Ok(trimmed.to_string())
}

pub struct Community<'a> {
    pub conn: &'a Connection,
}

fn allows(conn: &Connection, user: &User, capability: &str) -> Result<bool, CommError> {
    let caps = capabilities(conn, user).map_err(internal)?;
    Ok(caps.get(capability).and_then(Value::as_bool).unwrap_or(false))
}

fn active(conn: &Connection, user: &User) -> Result<bool, CommError> {
    let ok: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
            params![user.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(ok.is_some())
}

impl<'a> Community<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn blocks(&self) -> Result<std::collections::BTreeSet<String>, CommError> {
        let mut stmt = self
            .conn
            .prepare("SELECT ref FROM blocked_title")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        let mut set = std::collections::BTreeSet::new();
        for r in rows {
            set.insert(r.map_err(internal)?);
        }
        Ok(set)
    }

    pub fn watch(&self, user: i64, catalog_id: i64, enabled: bool) -> Result<(), CommError> {
        if enabled {
            self.conn
                .execute(
                    "INSERT INTO watchlist VALUES(?,?,?) ON CONFLICT DO NOTHING",
                    params![user, catalog_id, stamp()],
                )
                .map_err(internal)?;
        } else {
            self.conn
                .execute(
                    "DELETE FROM watchlist WHERE user_id=? AND catalog_id=?",
                    params![user, catalog_id],
                )
                .map_err(internal)?;
        }
        Ok(())
    }

    pub fn issue(&self, principal: &User, identity: i64) -> Result<Value, CommError> {
        let row: Option<(i64, i64, i64, String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT id,catalog_id,owner_id,type,state,body,created_at,updated_at FROM media_issue WHERE id=?",
                params![identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((id, catalog_id, owner_id, kind, state, body, created_at, updated_at)) = row else {
            return Err(CommError::Invalid("Issue not found.".into()));
        };
        let row = json!({
            "id": id, "catalog_id": catalog_id, "owner_id": owner_id, "type": kind,
            "state": state, "body": body, "created_at": created_at, "updated_at": updated_at
        });
        let owner = owner_id;
        if owner != principal.id && !allows(self.conn, principal, "issues.view")? {
            return Err(CommError::Forbidden("This issue belongs to another account.".into()));
        }
        Ok(row)
    }

    pub fn create(&self, principal: &User, catalog_id: i64, kind: &str, body: &Value) -> Result<i64, CommError> {
        if !ISSUE_TYPES.iter().any(|(k, _)| *k == kind) {
            return Err(CommError::Invalid("Choose the kind of issue.".into()));
        }
        let body = text(body)?;
        let open: i64 = self
            .conn
            .query_row(
                "SELECT count(*) FROM media_issue WHERE owner_id=? AND state='open'",
                params![principal.id],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if open >= 50 {
            return Err(CommError::Invalid(
                "You already have 50 open issues. Update an existing report instead.".into(),
            ));
        }
        let now = stamp();
        self.conn
            .execute(
                "INSERT INTO media_issue(catalog_id,owner_id,type,body,created_at,updated_at) VALUES(?,?,?,?,?,?)",
                params![catalog_id, principal.id, kind, body, now, now],
            )
            .map_err(internal)?;
        let identity = self.conn.last_insert_rowid();
        notify(
            self.conn,
            identity,
            "An issue was reported. Open Issues for details.",
            &format!("issue:{identity}"),
            true,
        )?;
        Ok(identity)
    }

    pub fn comment(&self, principal: &User, identity: i64, body: &Value) -> Result<(), CommError> {
        let row = self.issue(principal, identity)?;
        let owner = row.get("owner_id").and_then(Value::as_i64).unwrap_or(0);
        let body = text(body)?;
        if owner != principal.id && !allows(self.conn, principal, "issues.reply")? {
            return Err(CommError::Forbidden("Issue reply permission is required.".into()));
        }
        let current = self.issue(principal, identity)?;
        let current_owner = current.get("owner_id").and_then(Value::as_i64).unwrap_or(0);
        if !active(self.conn, principal)?
            || (current_owner != principal.id && !allows(self.conn, principal, "issues.reply")?)
        {
            return Err(CommError::Forbidden("Issue reply permission is required.".into()));
        }
        let catalog_id = current.get("catalog_id").and_then(Value::as_i64).unwrap_or(0);
        check_actor_content(self.conn, principal, &[catalog_id]).map_err(|e| match e {
            crate::request_policy::RpError::Internal(m) => CommError::Internal(m),
            other => CommError::Forbidden(other.message().to_string()),
        })?;
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM issue_comment WHERE issue_id=?", params![identity], |r| r.get(0))
            .map_err(internal)?;
        if count >= 200 {
            return Err(CommError::Invalid("This issue has reached its comment limit.".into()));
        }
        self.conn
            .execute(
                "INSERT INTO issue_comment(issue_id,author_id,body,created_at) VALUES(?,?,?,?)",
                params![identity, principal.id, body, stamp()],
            )
            .map_err(internal)?;
        let comment = self.conn.last_insert_rowid();
        let message = if principal.is_admin {
            "There is a new reply to your issue."
        } else {
            "An issue has a new reply."
        };
        notify(
            self.conn,
            identity,
            message,
            &format!("comment:{comment}"),
            !principal.is_admin,
        )?;
        let now = stamp();
        self.conn
            .execute("UPDATE media_issue SET updated_at=? WHERE id=?", params![now, identity])
            .map_err(internal)?;
        Ok(())
    }

    pub fn state(&self, principal: &User, identity: i64, state: &str) -> Result<(), CommError> {
        let row = self.issue(principal, identity)?;
        let owner = row.get("owner_id").and_then(Value::as_i64).unwrap_or(0);
        if state != "open" && state != "resolved" {
            return Err(CommError::Invalid("Choose Open or Resolved.".into()));
        }
        if (state == "resolved" || owner != principal.id) && !allows(self.conn, principal, "issues.resolve")? {
            return Err(CommError::Forbidden("Issue resolution permission is required.".into()));
        }
        let current = self.issue(principal, identity)?;
        let current_owner = current.get("owner_id").and_then(Value::as_i64).unwrap_or(0);
        if !active(self.conn, principal)?
            || ((state == "resolved" || current_owner != principal.id)
                && !allows(self.conn, principal, "issues.resolve")?)
        {
            return Err(CommError::Forbidden("Issue resolution permission is required.".into()));
        }
        let catalog_id = current.get("catalog_id").and_then(Value::as_i64).unwrap_or(0);
        check_actor_content(self.conn, principal, &[catalog_id]).map_err(|e| match e {
            crate::request_policy::RpError::Internal(m) => CommError::Internal(m),
            other => CommError::Forbidden(other.message().to_string()),
        })?;
        let now = stamp();
        self.conn
            .execute(
                "UPDATE media_issue SET state=?,updated_at=? WHERE id=?",
                params![state, now, identity],
            )
            .map_err(internal)?;
        let previous = row.get("state").and_then(Value::as_str).unwrap_or("");
        if previous != state {
            notify(
                self.conn,
                identity,
                &format!("This issue is now {state}."),
                &format!("issue-state:{identity}:{now}"),
                !principal.is_admin,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,provider TEXT,provider_id TEXT,metadata TEXT);
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute_batch(SCHEMA.replace("", "").as_str()).ok();
        conn.execute("INSERT INTO gather_user VALUES(1,1,0,NULL)", []).unwrap();
        conn.execute("INSERT INTO gather_user VALUES(5,0,0,NULL)", []).unwrap();
        conn.execute("INSERT INTO catalog VALUES(10,'movie','Title','tmdb','10','{\"certification\":\"G\"}')", []).unwrap();
        conn
    }

    fn user(id: i64, admin: bool) -> User {
        User { id, username: "u".into(), display_name: "U".into(), is_admin: admin, can_request: !admin }
    }

    #[test]
    fn issue_lifecycle_and_text_validation() {
        let conn = setup();
        let comm = Community::new(&conn);
        assert!(text(&json!(" hi ")).is_err());
        assert_eq!(text(&json!(" Something broke ")).unwrap(), "Something broke");
        let a = user(1, true);
        let member = user(5, false);
        assert!(comm.create(&member, 10, "bogus", &json!("Bad kind")).is_err());
        let id = comm.create(&member, 10, "video", &json!("Picture is broken")).unwrap();
        let row = comm.issue(&member, id).unwrap();
        assert_eq!(row["state"], "open");
        // Another member without issues.view cannot read someone else's issue.
        conn.execute("INSERT INTO gather_user VALUES(6,0,0,NULL)", []).unwrap();
        assert!(matches!(comm.issue(&user(6, false), id).unwrap_err(), CommError::Forbidden(_)));
        comm.comment(&member, id, &json!("More detail")).unwrap();
        assert!(matches!(comm.state(&member, id, "resolved").unwrap_err(), CommError::Forbidden(_)));
        comm.state(&a, id, "resolved").unwrap();
        assert_eq!(comm.issue(&member, id).unwrap()["state"], "resolved");
        assert!(comm.state(&member, id, "bogus").is_err());
        assert!(comm.issue(&a, 9999).is_err());
    }

    #[test]
    fn blocks_and_watchlist() {
        let conn = setup();
        let comm = Community::new(&conn);
        conn.execute("INSERT INTO blocked_title VALUES('tmdb:movie:10',10,'now')", []).unwrap();
        assert!(comm.blocks().unwrap().contains("tmdb:movie:10"));
        comm.watch(5, 10, true).unwrap();
        comm.watch(5, 10, true).unwrap();
        comm.watch(5, 10, false).unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM watchlist", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0);
    }
}
