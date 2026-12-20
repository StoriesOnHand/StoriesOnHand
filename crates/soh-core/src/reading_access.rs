//! Folder grants and per-title exceptions for shared reading.
//! Mirrors Python `reading_access.py`; content policy and blocks are hard denies.

use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::User;
use crate::content_policy::ContentPolicies;

pub const READING_KINDS: [&str; 6] = ["book", "audiobook", "manga", "manhwa", "comic", "webtoon"];
pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS reading_folder_grant(\
 id INTEGER PRIMARY KEY,user_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,\
 folder_id INTEGER NOT NULL REFERENCES library_folder(id) ON DELETE CASCADE,\
 created_by INTEGER NOT NULL REFERENCES gather_user(id),created_at TEXT NOT NULL,UNIQUE(user_id,folder_id));\
CREATE INDEX IF NOT EXISTS reading_folder_grant_folder ON reading_folder_grant(folder_id);\
CREATE TABLE IF NOT EXISTS reading_title_exception(\
 id INTEGER PRIMARY KEY,user_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,\
 catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,\
 effect TEXT NOT NULL CHECK(effect IN ('allow','deny')),created_by INTEGER NOT NULL REFERENCES gather_user(id),\
 created_at TEXT NOT NULL,UNIQUE(user_id,catalog_id));\
CREATE INDEX IF NOT EXISTS reading_title_exception_catalog ON reading_title_exception(catalog_id);";

#[derive(Debug, Clone, PartialEq)]
pub enum ReadingAccessError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl ReadingAccessError {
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

fn internal<E: std::fmt::Display>(error: E) -> ReadingAccessError {
    ReadingAccessError::Internal(error.to_string())
}

fn now_iso() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm, with days measured from 1970-01-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 }.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    let hour = day_seconds / 3600;
    let minute = day_seconds % 3600 / 60;
    let second = day_seconds % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

fn has_table(conn: &Connection, name: &str) -> Result<bool, ReadingAccessError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            params![name],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some())
}

fn normalized(path: &Path) -> Option<PathBuf> {
    if let Ok(value) = std::fs::canonicalize(path) {
        return Some(value);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(p) => clean.push(p.as_os_str()),
            Component::RootDir => clean.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            Component::Normal(p) => clean.push(p),
        }
    }
    Some(clean)
}

pub struct ReadingAccess<'a> {
    conn: &'a Connection,
}

impl<'a> ReadingAccess<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, ReadingAccessError> {
        conn.execute_batch(crate::profiles::SCHEMA)
            .map_err(internal)?;
        conn.execute_batch(SCHEMA).map_err(internal)?;
        Ok(Self { conn })
    }

    pub fn gate(
        &self,
        principal: &User,
        item: &Value,
        catalog_id: i64,
    ) -> Result<&'static str, ReadingAccessError> {
        if !self.account_open_id(principal.id)?
            || !self.policy_allows(principal, item)?
            || self.blocked(item)?
        {
            return Ok("denied");
        }
        if self.effect(principal.id, catalog_id)?.as_deref() == Some("deny") {
            return Ok("denied");
        }
        if principal.is_admin || self.effect(principal.id, catalog_id)?.as_deref() == Some("allow")
        {
            Ok("title")
        } else {
            Ok("limited")
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn can_read(
        &self,
        principal: &User,
        item: &Value,
        catalog_id: i64,
        path: Option<&str>,
        request_owner: bool,
        from_own_job: bool,
        gate: Option<&str>,
    ) -> Result<bool, ReadingAccessError> {
        let decision = match gate {
            Some(value) if !value.is_empty() => value,
            _ => self.gate(principal, item, catalog_id)?,
        };
        if decision == "denied" {
            return Ok(false);
        }
        if decision == "title" || request_owner || from_own_job {
            return Ok(true);
        }
        match path {
            Some(value) => self.covers(principal.id, value),
            None => Ok(false),
        }
    }

    pub fn has_grant(&self, user_id: i64) -> Result<bool, ReadingAccessError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM reading_folder_grant WHERE user_id=? LIMIT 1",
                params![user_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some())
    }

    pub fn effect(
        &self,
        user_id: i64,
        catalog_id: i64,
    ) -> Result<Option<String>, ReadingAccessError> {
        self.conn
            .query_row(
                "SELECT effect FROM reading_title_exception WHERE user_id=? AND catalog_id=?",
                params![user_id, catalog_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)
    }

    pub fn covers<P: AsRef<Path>>(
        &self,
        user_id: i64,
        path: P,
    ) -> Result<bool, ReadingAccessError> {
        if !has_table(self.conn, "library_folder")? {
            return Ok(false);
        }
        let Some(target) = normalized(path.as_ref()) else {
            return Ok(false);
        };
        let mut statement = self.conn.prepare(
            "SELECT f.path FROM reading_folder_grant g JOIN library_folder f ON f.id=g.folder_id WHERE g.user_id=?"
        ).map_err(internal)?;
        let rows = statement
            .query_map(params![user_id], |row| row.get::<_, String>(0))
            .map_err(internal)?;
        for row in rows {
            let folder = row.map_err(internal)?;
            let Some(root) = normalized(Path::new(&folder)) else {
                continue;
            };
            if target != root && target.starts_with(&root) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn overview(&self, actor: &User) -> Result<Value, ReadingAccessError> {
        self.admin(actor)?;
        let placeholders = READING_KINDS
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT id,name,path,kind FROM library_folder WHERE kind IN ({placeholders}) ORDER BY name,id"
        );
        let mut folders_stmt = self.conn.prepare(&sql).map_err(internal)?;
        let folders = folders_stmt.query_map(rusqlite::params_from_iter(READING_KINDS), |r| Ok(json!({
            "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "path": r.get::<_, String>(2)?, "kind": r.get::<_, String>(3)?
        }))).and_then(|rows| rows.collect::<Result<Vec<_>, _>>()).map_err(internal)?;
        let mut users_stmt = self.conn.prepare("SELECT id,username,display_name FROM gather_user WHERE disabled=0 AND merged_into IS NULL ORDER BY display_name,id LIMIT 300").map_err(internal)?;
        let users = users_stmt.query_map([], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "username": r.get::<_, String>(1)?, "displayName": r.get::<_, String>(2)?})))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()).map_err(internal)?;
        let mut grants_stmt = self.conn.prepare("SELECT id,user_id,folder_id,created_at FROM reading_folder_grant ORDER BY id LIMIT 200").map_err(internal)?;
        let grants = grants_stmt.query_map([], |r| Ok(json!({"id":r.get::<_,i64>(0)?,"userId":r.get::<_,i64>(1)?,"folderId":r.get::<_,i64>(2)?,"createdAt":r.get::<_,String>(3)?})))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()).map_err(internal)?;
        let mut exceptions_stmt = self.conn.prepare("SELECT e.id,e.user_id,e.catalog_id,c.title,e.effect,e.created_at FROM reading_title_exception e JOIN catalog c ON c.id=e.catalog_id ORDER BY e.id LIMIT 200").map_err(internal)?;
        let exceptions = exceptions_stmt.query_map([], |r| Ok(json!({"id":r.get::<_,i64>(0)?,"userId":r.get::<_,i64>(1)?,"catalogId":r.get::<_,i64>(2)?,"title":r.get::<_,String>(3)?,"effect":r.get::<_,String>(4)?,"createdAt":r.get::<_,String>(5)?})))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()).map_err(internal)?;
        Ok(json!({"folders":folders,"users":users,"grants":grants,"exceptions":exceptions}))
    }

    pub fn grant_folder(
        &self,
        actor: &User,
        user_id: i64,
        folder_id: i64,
    ) -> Result<Value, ReadingAccessError> {
        self.admin(actor)?;
        self.member(user_id)?;
        let folder_name = self.reading_folder(folder_id)?;
        let exists = self
            .conn
            .query_row(
                "SELECT 1 FROM reading_folder_grant WHERE user_id=? AND folder_id=?",
                params![user_id, folder_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if exists {
            return Err(ReadingAccessError::Invalid(
                "This member already has access to that folder.".into(),
            ));
        }
        if !self.account_open_id(actor.id)? || !actor.is_admin {
            return Err(ReadingAccessError::Forbidden(
                "Only an active administrator can grant reading access.".into(),
            ));
        }
        let stamp = now_iso();
        self.conn.execute("INSERT INTO reading_folder_grant(user_id,folder_id,created_by,created_at) VALUES(?,?,?,?)",
            params![user_id,folder_id,actor.id,stamp]).map_err(internal)?;
        let id = self.conn.last_insert_rowid();
        Ok(
            json!({"id":id,"userId":user_id,"folderId":folder_id,"folderName":folder_name,"createdAt":stamp,
            "message":"Folder access saved. It does not override age limits or a title deny."}),
        )
    }

    pub fn revoke_folder(&self, actor: &User, grant_id: i64) -> Result<Value, ReadingAccessError> {
        self.admin(actor)?;
        if grant_id < 1 {
            return Err(ReadingAccessError::Invalid("Choose a folder grant.".into()));
        }
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT user_id,folder_id FROM reading_folder_grant WHERE id=?",
                params![grant_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((user_id, folder_id)) = row else {
            return Err(ReadingAccessError::Invalid(
                "That folder grant is no longer active.".into(),
            ));
        };
        let removed = self.drop_devices(user_id)?;
        self.conn
            .execute(
                "DELETE FROM reading_folder_grant WHERE id=?",
                params![grant_id],
            )
            .map_err(internal)?;
        Ok(
            json!({"ok":true,"userId":user_id,"folderId":folder_id,"devicesRevoked":removed,
            "message":"Folder access removed. That member's phone reading apps were signed out."}),
        )
    }

    pub fn save_exception(
        &self,
        actor: &User,
        user_id: i64,
        catalog_id: i64,
        effect: &str,
    ) -> Result<Value, ReadingAccessError> {
        self.admin(actor)?;
        self.member(user_id)?;
        if effect != "allow" && effect != "deny" {
            return Err(ReadingAccessError::Invalid(
                "Choose allow or deny for this title.".into(),
            ));
        }
        let title = self.reading_title(catalog_id)?;
        let previous = self.effect(user_id, catalog_id)?;
        let tightened = effect == "deny" && previous.as_deref() != Some("deny");
        let removed = if tightened {
            self.drop_devices(user_id)?
        } else {
            0
        };
        let stamp = now_iso();
        self.conn.execute("INSERT INTO reading_title_exception(user_id,catalog_id,effect,created_by,created_at) VALUES(?,?,?,?,?) ON CONFLICT(user_id,catalog_id) DO UPDATE SET effect=excluded.effect,created_by=excluded.created_by,created_at=excluded.created_at",
            params![user_id,catalog_id,effect,actor.id,stamp]).map_err(internal)?;
        let id: i64 = self
            .conn
            .query_row(
                "SELECT id FROM reading_title_exception WHERE user_id=? AND catalog_id=?",
                params![user_id, catalog_id],
                |r| r.get(0),
            )
            .map_err(internal)?;
        let message = if tightened {
            "Title denied. Phone reading apps for this member were signed out."
        } else {
            "Title exception saved. Age limits still apply."
        };
        Ok(
            json!({"id":id,"userId":user_id,"catalogId":catalog_id,"title":title,"effect":effect,"devicesRevoked":removed,"message":message}),
        )
    }

    pub fn revoke_exception(
        &self,
        actor: &User,
        exception_id: i64,
    ) -> Result<Value, ReadingAccessError> {
        self.admin(actor)?;
        if exception_id < 1 {
            return Err(ReadingAccessError::Invalid(
                "Choose a title exception.".into(),
            ));
        }
        let row: Option<(i64, i64, String)> = self
            .conn
            .query_row(
                "SELECT user_id,catalog_id,effect FROM reading_title_exception WHERE id=?",
                params![exception_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((user_id, catalog_id, effect)) = row else {
            return Err(ReadingAccessError::Invalid(
                "That title exception is no longer active.".into(),
            ));
        };
        let removed = if effect == "allow" {
            self.drop_devices(user_id)?
        } else {
            0
        };
        self.conn
            .execute(
                "DELETE FROM reading_title_exception WHERE id=?",
                params![exception_id],
            )
            .map_err(internal)?;
        let suffix = if removed > 0 {
            " That member's phone reading apps were signed out."
        } else {
            ""
        };
        Ok(
            json!({"ok":true,"userId":user_id,"catalogId":catalog_id,"effect":effect,"devicesRevoked":removed,"message":format!("Title exception removed.{suffix}")}),
        )
    }

    fn drop_devices(&self, user_id: i64) -> Result<usize, ReadingAccessError> {
        if !has_table(self.conn, "reader_device")? {
            return Ok(0);
        }
        self.conn
            .execute(
                "DELETE FROM reader_device WHERE owner_id=?",
                params![user_id],
            )
            .map_err(internal)
    }
    fn policy_allows(&self, principal: &User, item: &Value) -> Result<bool, ReadingAccessError> {
        let policies = ContentPolicies::new(self.conn).map_err(internal)?;
        let policy = policies.get(principal.id).map_err(internal)?;
        policies.permits(&policy, item).map_err(internal)
    }
    fn blocked(&self, item: &Value) -> Result<bool, ReadingAccessError> {
        let Some(reference) = item
            .get("ref")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Ok(false);
        };
        if !has_table(self.conn, "blocked_title")? {
            return Ok(false);
        }
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM blocked_title WHERE ref=?",
                params![reference],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some())
    }
    fn account_open_id(&self, user_id: i64) -> Result<bool, ReadingAccessError> {
        if !has_table(self.conn, "gather_user")? {
            return Ok(true);
        }
        let row: Option<(bool, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT disabled,merged_into FROM gather_user WHERE id=?",
                params![user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        Ok(row
            .map(|(disabled, merged)| !disabled && merged.is_none())
            .unwrap_or(true))
    }
    fn admin(&self, actor: &User) -> Result<(), ReadingAccessError> {
        if actor.is_admin {
            Ok(())
        } else {
            Err(ReadingAccessError::Forbidden(
                "Only administrators can manage reading access.".into(),
            ))
        }
    }
    fn member(&self, user_id: i64) -> Result<(), ReadingAccessError> {
        if user_id < 1 {
            return Err(ReadingAccessError::Invalid("Choose a member.".into()));
        }
        let row: Option<(bool, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT disabled,merged_into FROM gather_user WHERE id=?",
                params![user_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        if !matches!(row, Some((false, None))) {
            return Err(ReadingAccessError::Invalid(
                "Choose an active member.".into(),
            ));
        }
        Ok(())
    }
    fn reading_folder(&self, folder_id: i64) -> Result<String, ReadingAccessError> {
        if folder_id < 1 {
            return Err(ReadingAccessError::Invalid(
                "Choose a reading folder.".into(),
            ));
        }
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT name,kind FROM library_folder WHERE id=?",
                params![folder_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        match row {
            Some((name, kind)) if READING_KINDS.contains(&kind.as_str()) => Ok(name),
            _ => Err(ReadingAccessError::Invalid(
                "Choose a book, audiobook, or illustrated reading folder.".into(),
            )),
        }
    }
    fn reading_title(&self, catalog_id: i64) -> Result<String, ReadingAccessError> {
        if catalog_id < 1 {
            return Err(ReadingAccessError::Invalid("Choose a title.".into()));
        }
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT title,kind FROM catalog WHERE id=?",
                params![catalog_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        match row {
            Some((title, kind)) if READING_KINDS.contains(&kind.as_str()) => Ok(title),
            _ => Err(ReadingAccessError::Invalid(
                "Choose a book, audiobook, or illustrated title.".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::Connection;
    use serde_json::json;

    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: format!("u{id}"),
            display_name: format!("U{id}"),
            is_admin: admin,
            can_request: true,
        }
    }
    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,disabled INTEGER,merged_into INTEGER);\
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT); CREATE TABLE reader_device(id INTEGER PRIMARY KEY,owner_id INTEGER);\
             INSERT INTO gather_user VALUES(1,'admin','Admin',1,0,NULL),(2,'member','Member',0,0,NULL);\
             INSERT INTO catalog VALUES(10,'Marked','book'); INSERT INTO reader_device VALUES(1,2);").unwrap();
        conn
    }
    #[test]
    fn grants_exceptions_and_gate_enforce_precedence() {
        let conn = setup();
        let access = ReadingAccess::new(&conn).unwrap();
        conn.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Books','/library/books','book')",
            [],
        )
        .unwrap();
        let grant = access.grant_folder(&user(1, true), 2, 1).unwrap();
        assert_eq!(grant["folderName"], "Books");
        assert!(access.covers(2, "/library/books/title/file.epub").unwrap());
        assert!(!access.covers(2, "/library/books").unwrap());
        assert_eq!(
            access
                .gate(&user(2, false), &json!({"kind":"book"}), 10)
                .unwrap(),
            "limited"
        );
        let denied = access
            .save_exception(&user(1, true), 2, 10, "deny")
            .unwrap();
        assert_eq!(denied["devicesRevoked"], 1);
        assert_eq!(
            access
                .gate(&user(2, false), &json!({"kind":"book"}), 10)
                .unwrap(),
            "denied"
        );
        assert!(
            !access
                .can_read(
                    &user(2, false),
                    &json!({"kind":"book"}),
                    10,
                    Some("/library/books/title/file.epub"),
                    false,
                    false,
                    None
                )
                .unwrap()
        );
    }
    #[test]
    fn validates_admin_member_folder_and_title() {
        let conn = setup();
        let access = ReadingAccess::new(&conn).unwrap();
        assert_eq!(
            access
                .grant_folder(&user(2, false), 2, 1)
                .unwrap_err()
                .message(),
            "Only administrators can manage reading access."
        );
        assert_eq!(
            access
                .save_exception(&user(1, true), 2, 10, "maybe")
                .unwrap_err()
                .message(),
            "Choose allow or deny for this title."
        );
        assert_eq!(
            access
                .revoke_folder(&user(1, true), 0)
                .unwrap_err()
                .message(),
            "Choose a folder grant."
        );
    }
}
