//! Administrator invitations for member sign-in independent of media servers.
//!
//! Mirrors `storiesonhand_core/local_accounts.py`. The owner password and local
//! reader sessions already live in [`crate::auth`]; this module adds the
//! invitation workflow (issue, list, revoke, accept) on the same
//! `local_identity` / `local_session` tables so Python and Rust interoperate.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::auth::{self, LOCAL_SESSION_SECONDS, now_secs};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::password::{hash_password, verify_password};

const INVITE_MESSAGE: &str = "Only active administrators can manage invitations.";
const RESET_MESSAGE: &str = "This invitation is invalid or expired.";
const INVITE_SECONDS: f64 = 86400.0;

/// Python's `SCHEMA`, minus the standalone cleanup `DELETE`, which Python runs
/// once at startup; call [`prune_orphans`] after [`ensure_schema`] for that.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS local_identity(
    username TEXT PRIMARY KEY COLLATE NOCASE,
    user_id INTEGER NOT NULL REFERENCES gather_user(id),
    password_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS local_invitation(
    username TEXT PRIMARY KEY COLLATE NOCASE,
    digest TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    actor_id INTEGER NOT NULL REFERENCES gather_user(id),
    expires REAL NOT NULL,
    reset_user INTEGER REFERENCES gather_user(id)
);
CREATE TABLE IF NOT EXISTS local_session(
    digest TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES gather_user(id),
    expires REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS local_session_user ON local_session(user_id);
CREATE TRIGGER IF NOT EXISTS local_invitation_issuer_revoked
AFTER UPDATE OF is_admin,disabled,merged_into ON gather_user
WHEN NEW.is_admin<>1 OR NEW.disabled<>0 OR NEW.merged_into IS NOT NULL
  OR OLD.is_admin<>1 OR OLD.disabled<>0 OR OLD.merged_into IS NOT NULL
BEGIN
    DELETE FROM local_invitation WHERE actor_id=NEW.id;
END;
";

/// Create the local-account tables if absent. Safe to run at startup.
pub fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    prune_orphans(conn)?;
    Ok(())
}

/// Drop invitations whose issuer is no longer an active administrator.
pub fn prune_orphans(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM local_invitation WHERE NOT EXISTS (
             SELECT 1 FROM gather_user u WHERE u.id=local_invitation.actor_id
               AND u.is_admin=1 AND u.disabled=0 AND u.merged_into IS NULL)",
        [],
    )?;
    Ok(())
}

/// `local_accounts.digest`: SHA-256 hex of the ASCII code.
fn digest(value: &str) -> String {
    auth::session_digest(value)
}

fn live_admin(conn: &Connection, actor_id: i64) -> Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM gather_user
             WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL",
            params![actor_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn require_live_admin(conn: &Connection, actor_id: i64, message: &str) -> Result<()> {
    if live_admin(conn, actor_id)? {
        Ok(())
    } else {
        Err(Error::Forbidden(message.to_string()))
    }
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.to_string())
}

fn fold(value: &str) -> String {
    value.to_lowercase()
}

fn valid_username(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=64).contains(&bytes.len()) {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'.' | b'-'))
}

fn valid_invite_code(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub struct LocalAccounts<'a> {
    pub db: &'a Db,
    pub owner_name: String,
    pub duration: i64,
}

impl<'a> LocalAccounts<'a> {
    pub fn new(db: &'a Db, owner_name: &str) -> Self {
        Self {
            db,
            owner_name: fold(owner_name),
            duration: LOCAL_SESSION_SECONDS,
        }
    }

    /// `LocalAccounts.pending`: invitations still live and issued by an active admin.
    pub fn pending(&self, actor_id: i64) -> Result<Vec<Value>> {
        let conn = self.db.read()?;
        require_live_admin(&conn, actor_id, INVITE_MESSAGE)?;
        let mut statement = conn.prepare(
            "SELECT i.username, i.display_name, i.expires, i.reset_user
             FROM local_invitation i JOIN gather_user u ON u.id=i.actor_id
             WHERE i.expires>? AND u.is_admin=1 AND u.disabled=0 AND u.merged_into IS NULL
             ORDER BY i.expires, i.username LIMIT 50",
        )?;
        let rows = statement
            .query_map(params![now_secs()], |row| {
                Ok(json!({
                    "username": row.get::<_, String>(0)?,
                    "displayName": row.get::<_, String>(1)?,
                    "expiresAt": row.get::<_, f64>(2)?,
                    "reset": row.get::<_, Option<i64>>(3)?.is_some(),
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// `LocalAccounts.reset_accounts`: active non-admin local accounts.
    pub fn reset_accounts(&self, actor_id: i64) -> Result<Vec<Value>> {
        let conn = self.db.read()?;
        require_live_admin(&conn, actor_id, INVITE_MESSAGE)?;
        let mut statement = conn.prepare(
            "SELECT i.username, u.display_name
             FROM local_identity i JOIN gather_user u ON u.id=i.user_id
             WHERE u.is_admin=0 AND u.disabled=0 AND u.merged_into IS NULL
             ORDER BY i.username LIMIT 500",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(json!({
                    "username": row.get::<_, String>(0)?,
                    "displayName": row.get::<_, String>(1)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// `LocalAccounts.revoke`.
    pub fn revoke(&self, actor_id: i64, body: &Value) -> Result<Value> {
        let pick = || invalid("Choose a pending invitation.");
        let Some(map) = body.as_object() else {
            return Err(pick());
        };
        if map.len() != 2 || !map.contains_key("username") || !map.contains_key("expiresAt") {
            return Err(pick());
        }
        let username = map["username"].as_str().ok_or_else(pick)?;
        if !valid_username(username) {
            return Err(pick());
        }
        let expires = match &map["expiresAt"] {
            Value::Number(number) => number.as_f64(),
            _ => None,
        }
        .filter(|value| *value > 0.0 && *value < 9007199254740992.0)
        .ok_or_else(pick)?;
        let folded = fold(username);
        self.db.write(|conn| {
            require_live_admin(conn, actor_id, INVITE_MESSAGE)?;
            let count = conn.execute(
                "DELETE FROM local_invitation WHERE username=? AND expires=? AND expires>?",
                params![folded, expires, now_secs()],
            )?;
            if count != 1 {
                return Err(invalid(
                    "This code expired, was used or was replaced. Refresh the list.",
                ));
            }
            Ok(json!({
                "message": "Code revoked. Existing accounts and passwords were not changed."
            }))
        })
    }

    /// `LocalAccounts.invite`: issue or replace an invitation code.
    pub fn invite(&self, actor_id: i64, body: &Value) -> Result<Value> {
        let Some(map) = body.as_object() else {
            return Err(invalid("Check the invitation details."));
        };
        if map
            .keys()
            .any(|key| !matches!(key.as_str(), "username" | "displayName" | "reset"))
        {
            return Err(invalid("Check the invitation details."));
        }
        let reset = map.get("reset").and_then(Value::as_bool).unwrap_or(false);
        let Some(username) = map.get("username").and_then(Value::as_str) else {
            return Err(invalid(
                "Use 3–64 letters, digits, dots, underscores or dashes for the username.",
            ));
        };
        if !valid_username(username) {
            return Err(invalid(
                "Use 3–64 letters, digits, dots, underscores or dashes for the username.",
            ));
        }
        let username = fold(username);
        let mut display = String::new();
        if !reset {
            let raw = match map.get("displayName") {
                None => "",
                Some(Value::String(text)) => text.as_str(),
                Some(_) => return Err(invalid("Enter a display name up to 80 characters.")),
            };
            if raw.trim().is_empty()
                || raw.chars().count() > 80
                || raw.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(invalid("Enter a display name up to 80 characters."));
            }
            display = raw.trim().to_string();
        }
        if username == self.owner_name {
            return Err(invalid("Choose a different username."));
        }
        let token = auth::url_token(24);
        let stamp = now_secs();
        let code_digest = digest(&token);
        self.db.write(|conn| {
            require_live_admin(conn, actor_id, "Only active administrators can invite members.")?;
            let existing: Option<(i64, String, i64, i64, Option<i64>)> = conn
                .query_row(
                    "SELECT u.id, u.display_name, u.is_admin, u.disabled, u.merged_into
                     FROM local_identity i JOIN gather_user u ON u.id=i.user_id
                     WHERE i.username=?",
                    params![username],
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
                .optional()?;
            let reset_user = if reset {
                match &existing {
                    Some((id, existing_name, 0, 0, None)) => {
                        display = existing_name.clone();
                        Some(*id)
                    }
                    _ => return Err(invalid("Choose an active local member account.")),
                }
            } else {
                if existing.is_some() {
                    return Err(invalid("This local username is already in use."));
                }
                None
            };
            conn.execute("DELETE FROM local_invitation WHERE expires<=?", params![stamp])?;
            let count: i64 =
                conn.query_row("SELECT count(*) FROM local_invitation", [], |row| row.get(0))?;
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM local_invitation WHERE username=?",
                    params![username],
                    |row| row.get(0),
                )
                .optional()?;
            if count >= 50 && exists.is_none() {
                return Err(invalid(
                    "Wait for an existing invitation to expire before creating another.",
                ));
            }
            conn.execute(
                "INSERT INTO local_invitation(username, digest, display_name, actor_id, expires, reset_user)
                 VALUES(?,?,?,?,?,?)
                 ON CONFLICT(username) DO UPDATE SET
                    digest=excluded.digest, display_name=excluded.display_name,
                    actor_id=excluded.actor_id, expires=excluded.expires,
                    reset_user=excluded.reset_user",
                params![
                    username,
                    code_digest,
                    display,
                    actor_id,
                    stamp + INVITE_SECONDS,
                    reset_user
                ],
            )?;
            Ok(())
        })?;
        Ok(json!({
            "code": token,
            "username": username,
            "expiresAt": stamp + INVITE_SECONDS,
        }))
    }

    fn new_session(conn: &Connection, user_id: i64, duration: i64) -> Result<String> {
        let stamp = now_secs();
        conn.execute("DELETE FROM local_session WHERE expires<=?", params![stamp])?;
        let token = auth::url_token(32);
        conn.execute(
            "INSERT INTO local_session VALUES(?,?,?)",
            params![auth::session_digest(&token), user_id, stamp + duration as f64],
        )?;
        Ok(token)
    }

    /// `LocalAccounts.accept`: redeem an invitation for a session token.
    pub fn accept(&self, body: &Value) -> Result<(i64, String)> {
        let Some(map) = body.as_object() else {
            return Err(invalid("Enter an invitation code and password."));
        };
        if map.len() != 2 || !map.contains_key("code") || !map.contains_key("password") {
            return Err(invalid("Enter an invitation code and password."));
        }
        let Some(code) = map["code"].as_str() else {
            return Err(invalid(RESET_MESSAGE));
        };
        if !valid_invite_code(code) {
            return Err(invalid(RESET_MESSAGE));
        }
        let Some(password) = map["password"].as_str() else {
            return Err(invalid("Choose a password between 12 and 256 characters."));
        };
        let length = password.chars().count();
        if !(12..=256).contains(&length) {
            return Err(invalid("Choose a password between 12 and 256 characters."));
        }
        let key = digest(code);
        const QUERY: &str =
            "SELECT username, display_name, actor_id, reset_user FROM local_invitation WHERE digest=? AND expires>?";
        let accepted: Option<(String, String, i64, Option<i64>)> = {
            let conn = self.db.read()?;
            let row = conn
                .query_row(QUERY, params![key, now_secs()], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?;
            match row {
                Some(row) if live_admin(&conn, row.2)? => Some(row),
                _ => None,
            }
        };
        let Some(_preliminary) = accepted else {
            return Err(invalid(RESET_MESSAGE));
        };
        let encoded = hash_password(password)?;
        let owner_name = self.owner_name.clone();
        let duration = self.duration;
        self.db.write(|conn| {
            let row: Option<(String, String, i64, Option<i64>)> = conn
                .query_row(QUERY, params![key, now_secs()], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?;
            let Some((username, display, actor, reset_user)) = row else {
                return Err(invalid(RESET_MESSAGE));
            };
            if !live_admin(conn, actor)? || username == owner_name {
                return Err(invalid(RESET_MESSAGE));
            }
            let user_id = if let Some(reset_id) = reset_user {
                let active: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM local_identity i JOIN gather_user u ON u.id=i.user_id
                         WHERE i.username=? AND u.id=? AND u.is_admin=0 AND u.disabled=0 AND u.merged_into IS NULL",
                        params![username, reset_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if active.is_none() {
                    return Err(invalid(RESET_MESSAGE));
                }
                conn.execute(
                    "UPDATE local_identity SET password_hash=? WHERE username=? AND user_id=?",
                    params![encoded, username, reset_id],
                )?;
                conn.execute("DELETE FROM local_session WHERE user_id=?", params![reset_id])?;
                reset_id
            } else {
                let taken: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM local_identity WHERE username=?",
                        params![username],
                        |row| row.get(0),
                    )
                    .optional()?;
                if taken.is_some() {
                    return Err(invalid(RESET_MESSAGE));
                }
                conn.execute(
                    "INSERT INTO gather_user(username, display_name) VALUES(?,?)",
                    params![username, display],
                )?;
                let id = conn.last_insert_rowid();
                conn.execute(
                    "INSERT INTO local_identity VALUES(?,?,?)",
                    params![username, id, encoded],
                )?;
                id
            };
            conn.execute("DELETE FROM local_invitation WHERE digest=?", params![key])?;
            let token = Self::new_session(conn, user_id, duration)?;
            Ok((user_id, token))
        })
    }
}

/// Convenience used by tests: verify a password against a stored hash.
pub fn check_password(stored: &str, password: &str) -> bool {
    verify_password(stored, password)
}

/// JSON response for `POST /api/admin/local-invitations`.
pub fn invitation_body(result: &Value) -> Value {
    let mut map = Map::new();
    if let Some(object) = result.as_object() {
        for key in ["code", "username", "expiresAt"] {
            if let Some(value) = object.get(key) {
                map.insert(key.to_string(), value.clone());
            }
        }
    }
    Value::Object(map)
}
