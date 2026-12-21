//! Stable user identities and media sign-in sessions.
//!
//! Mirrors the still-missing parts of Python `accounts.py`. Directory and
//! preference reads already live in `admin`, while principal/session loading
//! already lives in `auth`; this module reuses those implementations.

use std::collections::{BTreeSet, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::{self, User};
use crate::crypto::{StoreCipher, media_session_key};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
  is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS media_identity(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,
  user_id INTEGER NOT NULL REFERENCES gather_user(id),PRIMARY KEY(provider,server_id,remote_id));
CREATE TABLE IF NOT EXISTS user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS media_membership(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,
  display_name TEXT NOT NULL,email TEXT NOT NULL DEFAULT '',active INTEGER NOT NULL DEFAULT 1,
  server_admin INTEGER NOT NULL DEFAULT 0,last_seen TEXT NOT NULL,
  PRIMARY KEY(provider,server_id,remote_id));
CREATE TABLE IF NOT EXISTS account_audit(id INTEGER PRIMARY KEY,actor_id INTEGER,event TEXT NOT NULL,
  details TEXT NOT NULL,created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS directory_status(provider TEXT PRIMARY KEY,ok INTEGER NOT NULL,
  message TEXT NOT NULL,checked_at TEXT NOT NULL,user_count INTEGER NOT NULL DEFAULT 0);
"#;

#[derive(Debug, Clone, PartialEq)]
pub enum AccountsError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl AccountsError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(v) | Self::Invalid(v) | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}

fn internal<E: std::fmt::Display>(error: E) -> AccountsError {
    AccountsError::Internal(error.to_string())
}
fn provider_ok(provider: &str) -> bool {
    matches!(provider, "plex" | "emby" | "jellyfin")
}
fn table(conn: &Connection, name: &str) -> Result<bool, AccountsError> {
    auth::has_table(conn, name).map_err(internal)
}

pub fn ensure_schema(conn: &Connection, owner: &Value) -> Result<(), AccountsError> {
    conn.execute_batch(SCHEMA).map_err(internal)?;
    let columns: BTreeSet<String> = conn
        .prepare("PRAGMA table_info(gather_user)")
        .map_err(internal)?
        .query_map([], |r| r.get(1))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    if !columns.contains("merged_into") {
        conn.execute("ALTER TABLE gather_user ADD COLUMN merged_into INTEGER", [])
            .map_err(internal)?;
    }
    if !columns.contains("disabled") {
        conn.execute(
            "ALTER TABLE gather_user ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(internal)?;
    }
    let username = owner
        .get("username")
        .and_then(Value::as_str)
        .ok_or_else(|| AccountsError::Invalid("Invalid owner account".into()))?;
    let display = owner
        .get("display_name")
        .and_then(Value::as_str)
        .unwrap_or(username);
    conn.execute(
        "INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(1,?,?,1) ON CONFLICT DO NOTHING",
        params![username, display],
    ).map_err(internal)?;
    // Repair a blank first-run placeholder row if one was inserted before the
    // owner existed; never touch a real existing owner account.
    if !username.trim().is_empty() {
        conn.execute(
            "UPDATE gather_user SET username=?1, display_name=?2 WHERE id=1 AND trim(username)=''",
            params![username, display],
        ).map_err(internal)?;
    }
    Ok(())
}

fn user_value(conn: &Connection, identity: i64) -> Result<Option<Value>, AccountsError> {
    conn.query_row(
        "SELECT id,username,display_name,is_admin,can_request,merged_into,disabled FROM gather_user WHERE id=?",
        params![identity], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,i64>(6)?)),
    ).optional().map_err(internal).map(|row| row.and_then(|(id,username,display,is_admin,can_request,merged,disabled)| {
        merged.is_none().then(|| json!({"id":id,"username":username,"display_name":display,"is_admin":is_admin,"can_request":can_request,"merged_into":Value::Null,"disabled":disabled}))
    }))
}

pub struct Accounts<'a> {
    pub conn: &'a Connection,
}
impl<'a> Accounts<'a> {
    pub fn new(conn: &'a Connection, owner: &Value) -> Result<Self, AccountsError> {
        ensure_schema(conn, owner)?;
        Ok(Self { conn })
    }
    pub fn get(&self, identity: i64) -> Result<Option<Value>, AccountsError> {
        user_value(self.conn, identity)
    }

    pub fn canonical(&self, mut identity: i64) -> Result<Option<i64>, AccountsError> {
        let mut seen = HashSet::new();
        while seen.insert(identity) {
            let row: Option<(i64, Option<i64>)> = self
                .conn
                .query_row(
                    "SELECT id,merged_into FROM gather_user WHERE id=?",
                    params![identity],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            match row {
                None => return Ok(None),
                Some((id, None)) => return Ok(Some(id)),
                Some((_, Some(next))) => identity = next,
            }
        }
        Err(AccountsError::Invalid("Invalid account mapping".into()))
    }

    pub fn external(
        &self,
        provider: &str,
        server_id: &str,
        remote_id: &str,
        display_name: &str,
        owner_bindings: &[Value],
    ) -> Result<Value, AccountsError> {
        if !provider_ok(provider)
            || [server_id, remote_id, display_name]
                .iter()
                .any(|v| v.is_empty() || v.chars().count() > 150)
        {
            return Err(AccountsError::Invalid(
                "Invalid media account identity".into(),
            ));
        }
        self.conn
            .execute_batch("SAVEPOINT soh_accounts")
            .map_err(internal)?;
        let outcome = (|| {
            let linked: Option<i64> = self.conn.query_row(
                "SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?",
                params![provider,server_id,remote_id], |r| r.get(0),
            ).optional().map_err(internal)?;
            let user_id = if let Some(id) = linked {
                id
            } else {
                let owner_match = owner_bindings.iter().any(|b| {
                    b.get("provider").and_then(Value::as_str) == Some(provider)
                        && b.get("server_id").and_then(Value::as_str) == Some(server_id)
                        && b.get("remote_id").and_then(Value::as_str) == Some(remote_id)
                });
                let id = if owner_match {
                    1
                } else {
                    self.conn
                        .execute(
                            "INSERT INTO gather_user(username,display_name,is_admin) VALUES(?,?,0)",
                            params![display_name, display_name],
                        )
                        .map_err(internal)?;
                    self.conn.last_insert_rowid()
                };
                self.conn
                    .execute(
                        "INSERT INTO media_identity VALUES(?,?,?,?)",
                        params![provider, server_id, remote_id, id],
                    )
                    .map_err(internal)?;
                id
            };
            Ok(user_id)
        })();
        match outcome {
            Ok(id) => self
                .conn
                .execute_batch("RELEASE soh_accounts")
                .map_err(internal)
                .map(|_| id),
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK TO soh_accounts; RELEASE soh_accounts");
                Err(e)
            }
        }
        .and_then(|id| {
            let user = self.get(id)?.ok_or_else(|| {
                AccountsError::Forbidden("This Stories on Hand account is disabled.".into())
            })?;
            if user["disabled"].as_i64().unwrap_or(0) != 0 {
                Err(AccountsError::Forbidden(
                    "This Stories on Hand account is disabled.".into(),
                ))
            } else {
                Ok(user)
            }
        })
    }

    pub fn audit(
        &self,
        actor: Option<i64>,
        event: &str,
        details: &Value,
    ) -> Result<(), AccountsError> {
        self.conn.execute(
            "INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
            params![actor,event,serde_json::to_string(details).map_err(internal)?],
        ).map_err(internal)?;
        Ok(())
    }

    pub fn provision(&self, entry: &Value, target_id: Option<i64>) -> Result<i64, AccountsError> {
        let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
        let server = entry.get("server_id").and_then(Value::as_str).unwrap_or("");
        let remote = entry.get("remote_id").and_then(Value::as_str).unwrap_or("");
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        if !provider_ok(provider) || server.is_empty() || remote.is_empty() || name.is_empty() {
            return Err(AccountsError::Invalid("Invalid media account".into()));
        }
        self.conn
            .execute_batch("SAVEPOINT soh_accounts")
            .map_err(internal)?;
        let result = (|| {
            let linked: Option<i64>=self.conn.query_row("SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?",params![provider,server,remote],|r|r.get(0)).optional().map_err(internal)?;
            if let Some(target) = target_id {
                if self.get(target)?.is_none() {
                    return Err(AccountsError::Invalid(
                        "Choose an existing Stories on Hand account".into(),
                    ));
                }
            }
            let identity = if let Some(linked) = linked {
                let id = self.canonical(linked)?.ok_or_else(|| {
                    AccountsError::Invalid("An account is no longer available".into())
                })?;
                if target_id.is_some_and(|t| t != id) {
                    return Err(AccountsError::Invalid(
                        "This sign-in already belongs to another account; review a merge first"
                            .into(),
                    ));
                }
                id
            } else {
                let id = if let Some(t) = target_id {
                    t
                } else {
                    self.conn
                        .execute(
                            "INSERT INTO gather_user(username,display_name,is_admin) VALUES(?,?,0)",
                            params![name, name],
                        )
                        .map_err(internal)?;
                    self.conn.last_insert_rowid()
                };
                self.conn
                    .execute(
                        "INSERT INTO media_identity VALUES(?,?,?,?)",
                        params![provider, server, remote, id],
                    )
                    .map_err(internal)?;
                self.audit(
                    None,
                    "server-account-provisioned",
                    &json!({"userId":id,"provider":provider,"remoteId":remote}),
                )?;
                id
            };
            self.conn.execute("INSERT INTO media_membership VALUES(?,?,?,?,?,?,?,strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) ON CONFLICT(provider,server_id,remote_id) DO UPDATE SET display_name=excluded.display_name,email=excluded.email,active=excluded.active,server_admin=excluded.server_admin,last_seen=excluded.last_seen",
                params![provider,server,remote,name,entry.get("email").and_then(Value::as_str).unwrap_or(""),i64::from(entry.get("active").and_then(Value::as_bool).unwrap_or(true)),i64::from(entry.get("admin").and_then(Value::as_bool).unwrap_or(false))]).map_err(internal)?;
            Ok(identity)
        })();
        match result {
            Ok(v) => self
                .conn
                .execute_batch("RELEASE soh_accounts")
                .map_err(internal)
                .map(|_| v),
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK TO soh_accounts; RELEASE soh_accounts");
                Err(e)
            }
        }
    }

    pub fn transfer_shelves(&self, target: i64, source: i64) -> Result<(), AccountsError> {
        let mut occupied: BTreeSet<String> = self
            .conn
            .prepare("SELECT name FROM reading_shelf WHERE owner_id=?")
            .map_err(internal)?
            .query_map(params![target], |r| r.get::<_, String>(0))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect();
        let shelves: Vec<(i64, String)> = self
            .conn
            .prepare("SELECT id,name FROM reading_shelf WHERE owner_id=? ORDER BY id")
            .map_err(internal)?
            .query_map(params![source], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let mut reserved = occupied.clone();
        reserved.extend(shelves.iter().map(|(_, n)| n.to_lowercase()));
        for (id, name) in shelves {
            let mut chosen = name.clone();
            if occupied.contains(&name.to_lowercase()) {
                let mut number = 2;
                loop {
                    let suffix = format!(" ({number})");
                    let keep = 64usize.saturating_sub(suffix.chars().count());
                    chosen = format!(
                        "{}{}",
                        name.chars().take(keep).collect::<String>().trim_end(),
                        suffix
                    );
                    if !reserved.contains(&chosen.to_lowercase()) {
                        break;
                    }
                    number += 1;
                }
            }
            occupied.insert(chosen.to_lowercase());
            reserved.insert(chosen.to_lowercase());
            self.conn
                .execute(
                    "UPDATE reading_shelf SET owner_id=?,name=? WHERE id=?",
                    params![target, chosen, id],
                )
                .map_err(internal)?;
        }
        Ok(())
    }

    /// Account linking for the common cross-module tables. Specialized reader,
    /// chapter/season and collection reconciliation remains with those modules.
    pub fn merge(
        &self,
        principal: &User,
        target_id: i64,
        source_ids: &[i64],
        evidence: &str,
    ) -> Result<Value, AccountsError> {
        if !principal.is_admin {
            return Err(AccountsError::Forbidden(
                "Administrator access required".into(),
            ));
        }
        if source_ids.is_empty() {
            return Err(AccountsError::Invalid(
                "Choose the accounts to combine".into(),
            ));
        }
        let mut sources = Vec::new();
        for id in source_ids {
            if !sources.contains(id) {
                sources.push(*id);
            }
        }
        if sources.contains(&1) {
            return Err(AccountsError::Invalid(
                "The owner account must remain the primary account".into(),
            ));
        }
        if sources.contains(&target_id) {
            return Err(AccountsError::Invalid("Choose different accounts".into()));
        }
        self.conn
            .execute_batch("SAVEPOINT soh_accounts")
            .map_err(internal)?;
        let result = (|| {
            let actor = self.get(principal.id)?;
            if !actor.as_ref().is_some_and(|u| {
                u["is_admin"].as_i64() == Some(1) && u["disabled"].as_i64() == Some(0)
            }) {
                return Err(AccountsError::Forbidden(
                    "Active administrator access required".into(),
                ));
            }
            if self.get(target_id)?.is_none()
                || sources
                    .iter()
                    .any(|id| self.get(*id).ok().flatten().is_none())
            {
                return Err(AccountsError::Invalid(
                    "An account is no longer available".into(),
                ));
            }
            crate::content_policy::ContentPolicies::new(self.conn)
                .map_err(internal)?
                .merge(target_id, &sources)
                .map_err(internal)?;
            for source in &sources {
                for (table_name, column) in [
                    ("request_budget", "owner_id"),
                    ("media_issue", "owner_id"),
                    ("issue_comment", "author_id"),
                ] {
                    if table(self.conn, table_name)? {
                        self.conn
                            .execute(
                                &format!("UPDATE {table_name} SET {column}=? WHERE {column}=?"),
                                params![target_id, source],
                            )
                            .map_err(internal)?;
                    }
                }
                if table(self.conn, "taste_feedback")? {
                    self.conn.execute("INSERT INTO taste_feedback SELECT ?,catalog_id,value FROM taste_feedback WHERE user_id=? ON CONFLICT DO NOTHING",params![target_id,source]).map_err(internal)?;
                    self.conn
                        .execute(
                            "DELETE FROM taste_feedback WHERE user_id=?",
                            params![source],
                        )
                        .map_err(internal)?;
                }
                if table(self.conn, "watchlist")? {
                    self.conn.execute("INSERT INTO watchlist SELECT ?,catalog_id,created_at FROM watchlist WHERE user_id=? ON CONFLICT DO NOTHING",params![target_id,source]).map_err(internal)?;
                    self.conn
                        .execute("DELETE FROM watchlist WHERE user_id=?", params![source])
                        .map_err(internal)?;
                }
                if table(self.conn, "reading_shelf")? {
                    self.transfer_shelves(target_id, *source)?;
                }
                self.conn.execute("INSERT INTO user_preferences SELECT ?,settings FROM user_preferences WHERE user_id=? ON CONFLICT DO NOTHING",params![target_id,source]).map_err(internal)?;
                self.conn
                    .execute(
                        "DELETE FROM user_preferences WHERE user_id=?",
                        params![source],
                    )
                    .map_err(internal)?;
                self.conn
                    .execute(
                        "UPDATE media_identity SET user_id=? WHERE user_id=?",
                        params![target_id, source],
                    )
                    .map_err(internal)?;
                if table(self.conn, "local_identity")? {
                    self.conn
                        .execute(
                            "UPDATE local_identity SET user_id=? WHERE user_id=?",
                            params![target_id, source],
                        )
                        .map_err(internal)?;
                    if table(self.conn, "local_session")? {
                        self.conn
                            .execute("DELETE FROM local_session WHERE user_id=?", params![source])
                            .map_err(internal)?;
                    }
                }
                if table(self.conn, "media_auth_session")? {
                    self.conn
                        .execute(
                            "DELETE FROM media_auth_session WHERE user_id=?",
                            params![source],
                        )
                        .map_err(internal)?;
                }
                self.conn
                    .execute(
                        "UPDATE gather_user SET merged_into=?,disabled=1 WHERE id=?",
                        params![target_id, source],
                    )
                    .map_err(internal)?;
            }
            self.audit(
                Some(principal.id),
                "accounts-linked",
                &json!({"targetId":target_id,"sourceIds":sources,"evidence":evidence}),
            )?;
            self.get(target_id)?
                .ok_or_else(|| AccountsError::Internal("target disappeared".into()))
        })();
        match result {
            Ok(v) => self
                .conn
                .execute_batch("RELEASE soh_accounts")
                .map_err(internal)
                .map(|_| v),
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK TO soh_accounts; RELEASE soh_accounts");
                Err(e)
            }
        }
    }
}

pub fn directory(conn: &Connection) -> Result<Vec<Value>, AccountsError> {
    crate::admin::directory(conn).map_err(internal)
}
pub fn preferences(conn: &Connection, user_id: i64) -> Result<Value, AccountsError> {
    let row: Option<String> = conn
        .query_row(
            "SELECT settings FROM user_preferences WHERE user_id=?",
            params![user_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    row.map(|s| serde_json::from_str(&s).map_err(internal))
        .unwrap_or_else(|| Ok(json!({"recommendationsEnabled":true,"hideRequested":true})))
}

pub struct AuthSessions<'a> {
    conn: &'a Connection,
    cipher: StoreCipher,
}
impl<'a> AuthSessions<'a> {
    pub fn new(conn: &'a Connection, secret: &str) -> Result<Self, AccountsError> {
        conn.execute("CREATE TABLE IF NOT EXISTS media_auth_session(id TEXT PRIMARY KEY,user_id INTEGER NOT NULL,payload BLOB NOT NULL,checked REAL NOT NULL,expires REAL NOT NULL)",[]).map_err(internal)?;
        Ok(Self {
            conn,
            cipher: StoreCipher::from_key(&media_session_key(secret)),
        })
    }
    pub fn create(&self, user_id: i64, identity: &Value) -> Result<String, AccountsError> {
        let id = auth::url_token(32);
        let now = auth::now_secs();
        self.conn
            .execute(
                "DELETE FROM media_auth_session WHERE expires<?",
                params![now],
            )
            .map_err(internal)?;
        let payload = self.cipher.encrypt(
            serde_json::to_string(identity)
                .map_err(internal)?
                .as_bytes(),
        );
        self.conn
            .execute(
                "INSERT INTO media_auth_session VALUES(?,?,?,?,?)",
                params![id, user_id, payload.as_bytes(), now, now + 7.0 * 86400.0],
            )
            .map_err(internal)?;
        Ok(id)
    }
    pub fn get(&self, id: &str, user_id: i64) -> Result<Option<Value>, AccountsError> {
        let now = auth::now_secs();
        let row:Option<(Vec<u8>,f64)>=self.conn.query_row("SELECT payload,checked FROM media_auth_session WHERE id=? AND user_id=? AND expires>?",params![id,user_id,now],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
        let Some((payload, checked)) = row else {
            return Ok(None);
        };
        let token = String::from_utf8(payload).map_err(internal)?;
        match self
            .cipher
            .decrypt(&token)
            .ok()
            .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
        {
            Some(identity) => Ok(Some(json!({"identity":identity,"checked":checked}))),
            None => Ok(None),
        }
    }
    pub fn checked(&self, id: &str) -> Result<(), AccountsError> {
        self.conn
            .execute(
                "UPDATE media_auth_session SET checked=? WHERE id=?",
                params![auth::now_secs(), id],
            )
            .map_err(internal)?;
        Ok(())
    }
    pub fn delete(&self, id: &str) -> Result<(), AccountsError> {
        self.conn
            .execute("DELETE FROM media_auth_session WHERE id=?", params![id])
            .map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Connection {
        Connection::open_in_memory().unwrap()
    }
    #[test]
    fn external_is_stable_and_disabled_is_forbidden() {
        let c = db();
        let a = Accounts::new(&c, &json!({"username":"owner"})).unwrap();
        let u = a.external("plex", "srv", "remote", "Alice", &[]).unwrap();
        assert_eq!(u["id"], 2);
        assert_eq!(
            a.external("plex", "srv", "remote", "Changed", &[]).unwrap()["id"],
            2
        );
        c.execute("UPDATE gather_user SET disabled=1 WHERE id=2", [])
            .unwrap();
        let e = a
            .external("plex", "srv", "remote", "Alice", &[])
            .unwrap_err();
        assert_eq!(e.status(), 403);
        assert_eq!(e.message(), "This Stories on Hand account is disabled.");
    }
    #[test]
    fn external_provision_and_merge_work_inside_db_write_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path().join("gather.sqlite3")).unwrap();
        let owner = json!({"username":"owner"});
        let user = db
            .write(|conn| {
                let accounts = Accounts::new(conn, &owner)
                    .map_err(|e| crate::Error::Invalid(e.message().into()))?;
                let user = accounts
                    .external("plex", "srv", "remote", "Alice", &[])
                    .map_err(|e| crate::Error::Invalid(e.message().into()))?;
                Ok(user)
            })
            .unwrap();
        assert_eq!(user["id"], 2);
        let id = db
            .write(|conn| {
                Accounts::new(conn, &owner)
                    .map_err(|e| crate::Error::Invalid(e.message().into()))?
                    .provision(
                        &json!({"provider":"emby","server_id":"s","remote_id":"r","name":"N","email":"n@x"}),
                        None,
                    )
                    .map_err(|e| crate::Error::Invalid(e.message().into()))
            })
            .unwrap();
        assert_eq!(id, 3);
        let admin = User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        };
        db.write(|conn| {
            Accounts::new(conn, &owner)
                .map_err(|e| crate::Error::Invalid(e.message().into()))?
                .merge(&admin, 2, &[3], "administrator-confirmed")
                .map_err(|e| crate::Error::Invalid(e.message().into()))
        })
        .unwrap();
    }
    #[test]
    fn owner_binding_and_canonical_cycle() {
        let c = db();
        let a = Accounts::new(&c, &json!({"username":"owner","display_name":"Owner"})).unwrap();
        let u = a
            .external(
                "jellyfin",
                "s",
                "r",
                "Owner",
                &[json!({"provider":"jellyfin","server_id":"s","remote_id":"r"})],
            )
            .unwrap();
        assert_eq!(u["id"], 1);
        c.execute("INSERT INTO gather_user(id,username,display_name,merged_into) VALUES(2,'a','A',3),(3,'b','B',2)",[]).unwrap();
        assert_eq!(
            a.canonical(2).unwrap_err().message(),
            "Invalid account mapping"
        );
    }
    #[test]
    fn provision_preferences_and_sessions() {
        let c = db();
        let a = Accounts::new(&c, &json!({"username":"owner"})).unwrap();
        let id=a.provision(&json!({"provider":"emby","server_id":"s","remote_id":"r","name":"N","email":"n@x"}),None).unwrap();
        assert_eq!(id, 2);
        assert_eq!(preferences(&c, id).unwrap()["hideRequested"], true);
        let sessions = AuthSessions::new(&c, "secret").unwrap();
        let token = sessions.create(id, &json!({"access_token":"x"})).unwrap();
        assert_eq!(
            sessions.get(&token, id).unwrap().unwrap()["identity"]["access_token"],
            "x"
        );
        sessions.delete(&token).unwrap();
        assert!(sessions.get(&token, id).unwrap().is_none());
    }
    #[test]
    fn transfer_shelves_renames_collisions() {
        let c = db();
        let a = Accounts::new(&c, &json!({"username":"owner"})).unwrap();
        c.execute_batch("CREATE TABLE reading_shelf(id INTEGER PRIMARY KEY,owner_id INTEGER,name TEXT);INSERT INTO reading_shelf VALUES(1,1,'Favorites'),(2,2,'Favorites'),(3,2,'Other');").unwrap();
        a.transfer_shelves(1, 2).unwrap();
        let n: String = c
            .query_row("SELECT name FROM reading_shelf WHERE id=2", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, "Favorites (2)");
    }
}
