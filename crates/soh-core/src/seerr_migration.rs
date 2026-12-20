//! Write reviewed Seerr lists without scheduling requests or reviving deleted rows.
//! Mirrors Python `seerr_migration.py`.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::content_policy::ContentPolicies;

#[derive(Debug, Clone, PartialEq)]
pub enum SeerrError {
    Invalid(String),
    Internal(String),
}
impl SeerrError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(m) | Self::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}
fn internal<E: std::fmt::Display>(e: E) -> SeerrError {
    SeerrError::Internal(e.to_string())
}

pub fn eligible_owner(
    conn: &Connection,
    source_user: &Value,
    target: Option<i64>,
) -> Result<Option<i64>, SeerrError> {
    let Some(target) = target else {
        return Ok(None);
    };
    let matched =
        crate::history::match_account(conn, source_user.get("identities").unwrap_or(&Value::Null))
            .map_err(internal)?;
    Ok((matched == Some(target)).then_some(target))
}

pub fn catalog_key(row: &Value) -> Option<(String, String)> {
    let kind = row.get("type").and_then(Value::as_str)?;
    if !matches!(kind, "movie" | "tv") {
        return None;
    }
    let raw = row.get("tmdbId").and_then(Value::as_str)?;
    if raw.is_empty()
        || raw.len() > 10
        || !raw.is_ascii()
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let id: i64 = raw.parse().ok()?;
    if !(1..=i32::MAX as i64).contains(&id) {
        return None;
    }
    Some((kind.to_string(), id.to_string()))
}

pub fn is_admin(conn: &Connection, actor: i64) -> Result<bool, SeerrError> {
    conn.query_row("SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL", params![actor], |_| Ok(()))
        .optional().map(|v| v.is_some()).map_err(internal)
}

#[allow(clippy::too_many_arguments)]
pub fn import_list(
    conn: &Connection,
    source: &str,
    list_kind: &str,
    row: &Value,
    item: &Value,
    owner: i64,
    actor: i64,
) -> Result<bool, SeerrError> {
    let Some((media_type, tmdb_id)) = catalog_key(row) else {
        return Ok(false);
    };
    if !is_admin(conn, actor)? || !matches!(list_kind, "watchlist" | "blocklist") {
        return Ok(false);
    }
    let item_kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let valid_kind = if media_type == "movie" {
        item_kind == "movie"
    } else {
        matches!(item_kind, "tv" | "anime")
    };
    let provider_id = match item.get("providerId") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if item.get("provider").and_then(Value::as_str) != Some("tmdb")
        || provider_id != tmdb_id
        || !valid_kind
    {
        return Ok(false);
    }
    let policies = ContentPolicies::new(conn).map_err(internal)?;
    let policy_owner = if list_kind == "watchlist" {
        owner
    } else {
        actor
    };
    if !policies
        .permits(&policies.get(policy_owner).map_err(internal)?, item)
        .map_err(internal)?
    {
        return Ok(false);
    }
    let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
    if reference.is_empty() {
        return Ok(false);
    }
    if list_kind == "watchlist" {
        let refs = if media_type == "movie" {
            vec![reference.to_string()]
        } else {
            vec![
                reference.to_string(),
                format!("tmdb:tv:{tmdb_id}"),
                format!("tmdb:anime:{tmdb_id}"),
            ]
        };
        for candidate in refs {
            if conn
                .query_row(
                    "SELECT 1 FROM blocked_title WHERE ref=?",
                    params![candidate],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some()
            {
                return Ok(false);
            }
        }
    }
    let source_user_id = if list_kind == "watchlist" {
        row.get("userId").and_then(Value::as_i64).unwrap_or(0)
    } else {
        0
    };
    let exists = conn.query_row(
        "SELECT 1 FROM seerr_list_import WHERE source=? AND list_kind=? AND source_user_id=? AND media_type=? AND tmdb_id=?",
        params![source, list_kind, source_user_id, media_type, tmdb_id], |_| Ok(())
    ).optional().map_err(internal)?.is_some();
    if exists {
        return Ok(false);
    }
    let created = row
        .get("createdAt")
        .and_then(Value::as_str)
        .and_then(|s| crate::history::timestamp(s).ok())
        .unwrap_or_else(crate::community::stamp);
    conn.execute(
        "INSERT INTO seerr_list_import VALUES(?,?,?,?,?)",
        params![source, list_kind, source_user_id, media_type, tmdb_id],
    )
    .map_err(internal)?;
    let existing: Option<(i64, String)> = conn.query_row(
        "SELECT id,metadata FROM catalog WHERE provider='tmdb' AND provider_id=? AND (kind=? OR (?='tv' AND kind IN ('tv','anime'))) ORDER BY (kind=?) DESC,id LIMIT 1",
        params![tmdb_id, item_kind, media_type, item_kind], |r| Ok((r.get(0)?, r.get(1)?))
    ).optional().map_err(internal)?;
    let (catalog_id, stored_ref) = if let Some((id, metadata)) = existing {
        let stored: Value = serde_json::from_str(&metadata).unwrap_or(Value::Null);
        (
            id,
            stored
                .get("ref")
                .and_then(Value::as_str)
                .unwrap_or(reference)
                .to_string(),
        )
    } else {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        conn.execute(
            "INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,'tmdb',?,?,?)",
            params![item_kind, tmdb_id, title, item.to_string()],
        )
        .map_err(internal)?;
        (conn.last_insert_rowid(), reference.to_string())
    };
    let changed = if list_kind == "watchlist" {
        conn.execute(
            "INSERT OR IGNORE INTO watchlist VALUES(?,?,?)",
            params![owner, catalog_id, created],
        )
        .map_err(internal)?
    } else {
        conn.execute(
            "INSERT OR IGNORE INTO blocked_title VALUES(?,?,?)",
            params![stored_ref, catalog_id, created],
        )
        .map_err(internal)?
    };
    Ok(changed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER);CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT);CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT);CREATE TABLE title_audience(ref TEXT PRIMARY KEY,min_age INTEGER);CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);CREATE TABLE watchlist(user_id INTEGER,catalog_id INTEGER,created_at TEXT,PRIMARY KEY(user_id,catalog_id));CREATE TABLE seerr_list_import(source TEXT,list_kind TEXT,source_user_id INTEGER,media_type TEXT,tmdb_id TEXT,PRIMARY KEY(source,list_kind,source_user_id,media_type,tmdb_id));INSERT INTO gather_user VALUES(1,1,0,NULL),(5,0,0,NULL);").unwrap();
        c
    }

    #[test]
    fn catalog_keys_are_strict() {
        assert_eq!(
            catalog_key(&json!({"type":"movie","tmdbId":"0012"})),
            Some(("movie".into(), "12".into()))
        );
        assert_eq!(catalog_key(&json!({"type":"movie","tmdbId":12})), None);
        assert_eq!(catalog_key(&json!({"type":"other","tmdbId":"12"})), None);
    }

    #[test]
    fn import_is_admin_idempotent_and_does_not_schedule() {
        let c = db();
        let row =
            json!({"type":"movie","tmdbId":"12","userId":5,"createdAt":"2024-01-02T03:04:05Z"});
        let item = json!({"ref":"tmdb:movie:12","provider":"tmdb","providerId":"12","kind":"movie","title":"Film"});
        assert!(import_list(&c, "seerr", "watchlist", &row, &item, 5, 1).unwrap());
        assert!(!import_list(&c, "seerr", "watchlist", &row, &item, 5, 1).unwrap());
        assert!(!import_list(&c, "seerr", "watchlist", &row, &item, 5, 5).unwrap());
        assert_eq!(
            c.query_row("SELECT count(*) FROM watchlist", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
