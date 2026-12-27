//! Persist normalized catalog items and attach their `catalogId`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Upsert one normalized provider item into `catalog` and return its row id.
///
/// New metadata is merged over existing metadata so a compact discovery result
/// never erases previously enriched fields.
pub fn store_item(conn: &Connection, item: &mut Value) -> Result<i64, rusqlite::Error> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let provider = item.get("provider").and_then(Value::as_str).unwrap_or("");
    let provider_id = item
        .get("providerId")
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let existing: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
            params![kind, provider, provider_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut metadata = existing
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let (Some(old), Some(new)) = (metadata.as_object_mut(), item.as_object()) {
        for (key, value) in new {
            old.insert(key.clone(), value.clone());
        }
    }
    conn.execute(
        "INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,?,?,?,?) \
         ON CONFLICT(kind,provider,provider_id) DO UPDATE SET \
         title=excluded.title, metadata=excluded.metadata",
        params![kind, provider, provider_id, title, metadata.to_string()],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
        params![kind, provider, provider_id],
        |row| row.get(0),
    )?;
    let id = if let Some(object) = item.as_object_mut() {
        object.insert("catalogId".into(), serde_json::json!(id));
        id
    } else {
        id
    };
    let _ = crate::release_dates::refresh_catalog(conn, id);
    Ok(id)
}

/// Load illustrated-reading catalog rows (manga, manhwa, webtoon) that were
/// already imported from AniList or Suwayomi. These kinds have no live TMDB
/// discovery adapter, so Discover and Search are served from the local catalog.
pub fn local_reading_items(
    conn: &Connection,
    kinds: &[&str],
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT id,kind,provider,provider_id,title,metadata FROM catalog \
         WHERE kind IN ('manga','manhwa','webtoon') \
         ORDER BY COALESCE(CAST(json_extract(metadata,'$.rating') AS REAL),0) DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let needle = query.map(|value| value.trim().to_lowercase());
    let mut items = Vec::new();
    for row in rows {
        let (id, kind, provider, provider_id, title, raw) = row?;
        if !kinds.is_empty() && !kinds.contains(&kind.as_str()) {
            continue;
        }
        let Ok(mut meta) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(needle) = needle.as_deref().filter(|value| !value.is_empty()) {
            let mut haystack = title.to_lowercase();
            if let Some(aliases) = meta.get("aliases").and_then(Value::as_array) {
                for alias in aliases.iter().filter_map(Value::as_str) {
                    haystack.push('\n');
                    haystack.push_str(&alias.to_lowercase());
                }
            }
            if !needle
                .split_whitespace()
                .all(|term| haystack.contains(term))
            {
                continue;
            }
        }
        let Some(object) = meta.as_object_mut() else {
            continue;
        };
        object.insert("catalogId".into(), json!(id));
        object.insert("kind".into(), json!(kind));
        object.insert("provider".into(), json!(provider));
        object.insert("providerId".into(), json!(provider_id));
        object.insert("title".into(), json!(title));
        object
            .entry("ref")
            .or_insert_with(|| json!(format!("{provider}:{kind}:{provider_id}")));
        items.push(meta);
        if items.len() >= limit {
            break;
        }
    }
    Ok(items)
}

/// Upsert many items in one transaction.
pub fn store_items(db: &crate::db::Db, mut items: Vec<Value>) -> Result<Vec<Value>, crate::Error> {
    db.write(|conn| {
        for item in &mut items {
            if item.get("catalogId").and_then(Value::as_i64).is_some() {
                continue;
            }
            store_item(conn, item)?;
        }
        Ok(items)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upserts_and_preserves_existing_metadata() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL, provider_id TEXT NOT NULL, title TEXT NOT NULL, metadata TEXT NOT NULL DEFAULT '{}', UNIQUE(kind,provider,provider_id));",
        )
        .unwrap();
        let mut first = json!({"kind":"movie","provider":"tmdb","providerId":"42","title":"A","description":"long","ref":"tmdb:movie:42"});
        let id = store_item(&conn, &mut first).unwrap();
        assert_eq!(first["catalogId"], id);
        let mut second = json!({"kind":"movie","provider":"tmdb","providerId":"42","title":"A2","year":"2024"});
        assert_eq!(store_item(&conn, &mut second).unwrap(), id);
        let raw: String = conn
            .query_row("SELECT metadata FROM catalog WHERE id=?", [id], |r| r.get(0))
            .unwrap();
        let meta: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(meta["description"], "long");
        assert_eq!(meta["year"], "2024");
        assert_eq!(meta["title"], "A2");
    }
}

/// Refresh the stored release-date fields of a title without re-saving the
/// rest of its metadata. Used by the acquisition loop and the detail route so
/// an undated movie gets a chance to be classified instead of being parked
/// forever. Stamps `releaseDatesCheckedAt` even when TMDB has no dates.
pub fn hydrate_release_dates(
    conn: &Connection,
    catalog_id: i64,
    catalog: &crate::catalog::Catalog,
) -> Result<Option<Value>, crate::catalog::CatalogError> {
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT kind, provider, provider_id, metadata FROM catalog WHERE id=?",
            params![catalog_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|_| crate::catalog::CatalogError::InvalidResponse)?;
    let Some((kind, provider, provider_id, raw)) = row else {
        return Ok(None);
    };
    if provider != "tmdb" || !matches!(kind.as_str(), "movie" | "tv" | "anime") {
        return Ok(None);
    }
    let Ok(identity) = provider_id.parse::<i64>() else {
        return Ok(None);
    };
    let media = if kind == "movie" { "movie" } else { "tv" };
    let mut metadata: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let response = catalog.video_detail(media, identity);
    if kind == "movie" && !matches!(&response, Ok(Some(detail)) if detail["releaseDatesProviderId"] == provider_id && detail["regionalReleaseDates"].is_object()) {
        let failures = metadata["releaseDatesFailures"].as_u64().unwrap_or(0).min(7) + 1;
        let delay = (900_i64 << (failures - 1)).min(86_400);
        let retry_at = crate::auth::now_secs() as i64 + delay;
        conn.execute("UPDATE catalog SET metadata=json_set(metadata, '$.releaseDatesRefreshFailed', json('true'),
            '$.releaseDatesFailures', ?, '$.releaseDatesRetryAt', ?) WHERE id=? AND provider='tmdb' AND provider_id=? AND json_valid(metadata)",
            params![failures, retry_at, catalog_id, provider_id]).map_err(|_| crate::catalog::CatalogError::InvalidResponse)?;
        return match response { Err(e) => Err(e), _ => Err(crate::catalog::CatalogError::InvalidResponse) };
    }
    let Some(detail) = response? else { return Ok(None) };
    if let Some(object) = metadata.as_object_mut() {
        for key in [
            "regionalReleaseDates",
            "provider",
            "providerId",
            "releaseDatesProviderId",
            "releaseDatesRefreshFailed",
            "releaseDatesFailures",
            "releaseDatesCheckedAt",
            "releaseYears",
            "originalYear",
        ] {
            if let Some(value) = detail.get(key) {
                object.insert(key.into(), value.clone());
            }
        }
        object.remove("releaseDatesRetryAt");
    }
    conn.execute(
        "UPDATE catalog SET metadata=? WHERE id=?",
        params![metadata.to_string(), catalog_id],
    )
    .map_err(|_| crate::catalog::CatalogError::InvalidResponse)?;
    Ok(Some(metadata))
}

/// Enrich a stored TMDB video title with full provider details the first time
/// it is opened. Returns the current (possibly unchanged) metadata.
pub fn hydrate_video(
    conn: &Connection,
    catalog_id: i64,
    catalog: &crate::catalog::Catalog,
) -> Result<Value, crate::catalog::CatalogError> {
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT kind, provider, provider_id, metadata FROM catalog WHERE id=?",
            params![catalog_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|_| crate::catalog::CatalogError::InvalidResponse)?;
    let Some((kind, provider, provider_id, raw)) = row else {
        return Err(crate::catalog::CatalogError::InvalidResponse);
    };
    let mut metadata: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    if provider != "tmdb" || !matches!(kind.as_str(), "movie" | "tv" | "anime") {
        return Ok(metadata);
    }
    let Ok(identity) = provider_id.parse::<i64>() else {
        return Ok(metadata);
    };
    let seasons_missing = matches!(kind.as_str(), "tv" | "anime")
        && metadata
            .get("seasonList")
            .and_then(Value::as_array)
            .is_none_or(|rows| rows.is_empty());
    let hydrated = metadata
        .get("detailsHydrated")
        .and_then(Value::as_bool)
        == Some(true);
    if hydrated && !seasons_missing {
        return Ok(metadata);
    }
    let media = if kind == "movie" { "movie" } else { "tv" };
    let Some(detail) = catalog.video_detail(media, identity)? else {
        return Ok(metadata);
    };
    if let (Some(existing), Some(fresh)) = (metadata.as_object_mut(), detail.as_object()) {
        for (key, value) in fresh {
            existing.insert(key.clone(), value.clone());
        }
        existing.insert("detailsHydrated".into(), json!(true));
    }
    conn.execute(
        "UPDATE catalog SET metadata=? WHERE id=?",
        params![metadata.to_string(), catalog_id],
    )
    .map_err(|_| crate::catalog::CatalogError::InvalidResponse)?;
    Ok(metadata)
}
