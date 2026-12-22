//! Provider-backed import-list fetching and metadata resolution.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};
use url::Url;
use rusqlite::{Connection, OptionalExtension, params};

use crate::catalog::{Catalog, CatalogError};
use crate::collections::book_item;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS import_list_item_exclusion (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  source TEXT NOT NULL,
  identifier TEXT NOT NULL,
  media TEXT NOT NULL CHECK(media IN ('movie','tv','book','anime')),
  external_id TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  created REAL NOT NULL,
  UNIQUE(source, identifier, media, external_id)
);
CREATE INDEX IF NOT EXISTS import_list_item_exclusion_list ON import_list_item_exclusion(source, identifier);
"#;

pub fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn valid_source(source: &str) -> bool {
    matches!(source, "tmdb" | "trakt" | "imdb" | "hardcover")
}
fn valid_media(media: &str) -> bool {
    matches!(media, "movie" | "tv" | "book" | "anime")
}

/// Validate one exclusion rule. External IDs are kept as trimmed strings so
/// numeric TMDb/Trakt IDs and IMDb/Hardcover IDs share one table.
pub fn validate_exclusion(
    source: &str,
    identifier: &str,
    media: &str,
    external_id: &str,
    title: &str,
) -> Result<(String, String, String, String, String), String> {
    let source = source.trim().to_ascii_lowercase();
    let identifier = identifier.trim().to_string();
    let media = media.trim().to_ascii_lowercase();
    let external_id = external_id.trim().to_string();
    let title = title.trim().chars().take(120).collect::<String>();
    if !valid_source(&source) {
        return Err("Choose a supported list source.".into());
    }
    if identifier.is_empty()
        || identifier.chars().count() > 150
        || identifier.chars().any(|c| c.is_control())
    {
        return Err("Choose a valid list identifier.".into());
    }
    if !valid_media(&media) {
        return Err("Choose movies, shows or books for this exclusion.".into());
    }
    if external_id.is_empty()
        || external_id.chars().count() > 120
        || external_id.chars().any(|c| c.is_control())
    {
        return Err("Enter the item ID to exclude from this list.".into());
    }
    if title.chars().any(|c| (c as u32) < 32) {
        return Err("Use a short plain-text title for this exclusion.".into());
    }
    Ok((source, identifier, media, external_id, title))
}

pub fn list_exclusions(conn: &Connection) -> Result<Vec<Value>, String> {
    initialize(conn)?;
    let mut stmt = conn
        .prepare("SELECT id,source,identifier,media,external_id,title,created FROM import_list_item_exclusion ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "source": row.get::<_, String>(1)?,
                "identifier": row.get::<_, String>(2)?,
                "media": row.get::<_, String>(3)?,
                "externalId": row.get::<_, String>(4)?,
                "title": row.get::<_, String>(5)?,
                "created": row.get::<_, f64>(6)?,
            }))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

pub fn add_exclusion(
    conn: &Connection,
    source: &str,
    identifier: &str,
    media: &str,
    external_id: &str,
    title: &str,
) -> Result<Value, String> {
    initialize(conn)?;
    let (source, identifier, media, external_id, title) =
        validate_exclusion(source, identifier, media, external_id, title)?;
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    conn.execute(
        "INSERT INTO import_list_item_exclusion(source,identifier,media,external_id,title,created) VALUES(?,?,?,?,?,?) ON CONFLICT(source,identifier,media,external_id) DO UPDATE SET title=CASE WHEN excluded.title<>'' THEN excluded.title ELSE import_list_item_exclusion.title END",
        params![source, identifier, media, external_id, title, created],
    )
    .map_err(|e| e.to_string())?;
    let id: i64 = conn
        .query_row(
            "SELECT id FROM import_list_item_exclusion WHERE source=? AND identifier=? AND media=? AND external_id=?",
            params![source, identifier, media, external_id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(json!({
        "id": id,
        "source": source,
        "identifier": identifier,
        "media": media,
        "externalId": external_id,
        "title": title,
        "created": created,
    }))
}

pub fn remove_exclusion(conn: &Connection, identity: i64) -> Result<bool, String> {
    initialize(conn)?;
    let changed = conn
        .execute("DELETE FROM import_list_item_exclusion WHERE id=?", [identity])
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

pub fn is_excluded(
    conn: &Connection,
    source: &str,
    identifier: &str,
    media: &str,
    external_id: &str,
) -> bool {
    if conn
        .execute_batch(SCHEMA)
        .is_err()
    {
        return false;
    }
    conn.query_row(
        "SELECT 1 FROM import_list_item_exclusion WHERE source=? AND identifier=? AND media=? AND external_id=?",
        params![source, identifier, media, external_id.trim()],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

const HARDCOVER_LIST_QUERY: &str = "query ImportList($id:Int!,$offset:Int!){lists(where:{id:{_eq:$id}}){id list_books(limit:50,offset:$offset,order_by:{id:asc}){book_id}}}";
const HARDCOVER_BOOKS_QUERY: &str = "query ImportBooks($where:books_bool_exp!,$limit:Int!){books(where:$where,limit:$limit){id title alternative_titles release_date rating description cached_image editions(limit:24){title isbn_10 isbn_13 compilation language{code2 code3}} contributions(where:{contribution:{_eq:\"Author\"}}){author{id name}}}}";

#[derive(Clone)]
pub struct ImportListProviders {
    catalog: Catalog,
    imdb_base: String,
    hardcover_base: String,
}

impl ImportListProviders {
    pub fn new(tmdb_key: String) -> Self {
        Self {
            catalog: Catalog::new(tmdb_key),
            imdb_base: "https://www.imdb.com".into(),
            hardcover_base: "https://api.hardcover.app/v1/graphql".into(),
        }
    }

    pub fn with_bases(
        mut self,
        tmdb_base: impl Into<String>,
        imdb_base: impl Into<String>,
        hardcover_base: impl Into<String>,
    ) -> Self {
        self.catalog = self.catalog.with_http_base(tmdb_base);
        self.imdb_base = imdb_base.into().trim_end_matches('/').to_string();
        self.hardcover_base = hardcover_base.into().to_string();
        self
    }

    pub fn tmdb_list(&self, identifier: &str) -> Result<Vec<(String, i64)>, String> {
        let mut entries = Vec::new();
        for page in 1..=25 {
            let document = self
                .catalog
                .import_list_page(identifier, page)
                .map_err(catalog_error)?;
            let items = document
                .get("items")
                .and_then(Value::as_array)
                .ok_or_else(|| "The list service returned invalid items.".to_string())?;
            for item in items.iter().take(500 - entries.len()) {
                if let (Some(media), Some(id)) = (
                    item.get("media_type").and_then(Value::as_str),
                    item.get("id").and_then(Value::as_i64),
                ) {
                    if matches!(media, "movie" | "tv") && id > 0 {
                        entries.push((media.into(), id));
                    }
                }
            }
            let pages = document
                .get("total_pages")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            if entries.len() >= 500 || items.is_empty() || page as i64 >= pages {
                break;
            }
        }
        Ok(entries)
    }

    pub fn imdb_list(&self, identifier: &str) -> Result<Vec<(String, i64)>, String> {
        let path = if identifier.starts_with("ls") {
            format!("list/{identifier}/export")
        } else {
            format!("user/{identifier}/watchlist/export")
        };
        let url = format!("{}/{path}", self.imdb_base);
        let body = get_text(&url, 4 * 1024 * 1024)?;
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(body.as_bytes());
        let headers = reader
            .headers()
            .map_err(|_| "IMDb returned an invalid CSV list.".to_string())?
            .clone();
        let const_index = headers
            .iter()
            .position(|name| name.trim_start_matches('\u{feff}') == "Const")
            .ok_or_else(|| "IMDb returned an invalid CSV list.".to_string())?;
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for record in reader.records().take(500) {
            let record = record.map_err(|_| "IMDb returned an invalid CSV list.".to_string())?;
            let Some(imdb_id) = record.get(const_index).filter(|id| valid_imdb_id(id)) else {
                continue;
            };
            if !seen.insert(imdb_id.to_string()) {
                continue;
            }
            let document = self.catalog.resolve_imdb(imdb_id).map_err(catalog_error)?;
            for (media, key) in [("movie", "movie_results"), ("tv", "tv_results")] {
                if let Some(id) = document
                    .get(key)
                    .and_then(Value::as_array)
                    .and_then(|rows| rows.first())
                    .and_then(|row| row.get("id"))
                    .and_then(Value::as_i64)
                    .filter(|id| *id > 0)
                {
                    entries.push((media.into(), id));
                    break;
                }
            }
        }
        Ok(entries)
    }

    pub fn video(&self, media: &str, id: i64) -> Result<Option<Value>, String> {
        self.catalog.import_video(media, id).map_err(catalog_error)
    }

    pub fn hardcover_list(&self, identifier: i64, key: &str) -> Result<Vec<Value>, String> {
        if key.trim().is_empty() {
            return Err("Connect Hardcover before syncing this list.".into());
        }
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for offset in (0..500).step_by(50) {
            let data = self.hardcover(
                key,
                HARDCOVER_LIST_QUERY,
                json!({"id":identifier,"offset":offset}),
            )?;
            let lists = data
                .get("lists")
                .and_then(Value::as_array)
                .ok_or_else(|| "Hardcover returned an invalid list page.".to_string())?;
            if lists.len() != 1 || lists[0].get("id").and_then(Value::as_i64) != Some(identifier) {
                return Err(
                    "Hardcover did not return this list. Check the numeric ID and API key access."
                        .into(),
                );
            }
            let rows = lists[0]
                .get("list_books")
                .and_then(Value::as_array)
                .filter(|rows| rows.len() <= 50)
                .ok_or_else(|| "Hardcover returned an invalid list page.".to_string())?;
            for row in rows {
                if let Some(id) = row
                    .get("book_id")
                    .and_then(Value::as_i64)
                    .filter(|id| *id > 0)
                {
                    if seen.insert(id) {
                        ids.push(id);
                    }
                }
            }
            if rows.len() < 50 {
                break;
            }
        }
        let mut records = BTreeMap::new();
        for batch in ids.chunks(25) {
            let data = self.hardcover(
                key,
                HARDCOVER_BOOKS_QUERY,
                json!({"where":{"id":{"_in":batch},"canonical_id":{"_is_null":true}},"limit":batch.len()}),
            )?;
            let books = data.get("books").and_then(Value::as_array).ok_or_else(|| {
                "Hardcover book metadata could not be read. Check the connection and try again."
                    .to_string()
            })?;
            for row in books {
                if let Some(id) = row.get("id").and_then(Value::as_i64) {
                    records.insert(id, row.clone());
                }
            }
        }
        Ok(ids
            .into_iter()
            .filter_map(|id| records.get(&id))
            .filter_map(|row| book_item(row, "book", None, None).ok())
            .collect())
    }

    fn hardcover(&self, key: &str, query: &str, variables: Value) -> Result<Value, String> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(22))
            .build();
        let payload = serde_json::to_vec(&json!({"query":query,"variables":variables}))
            .map_err(|_| "The Hardcover request could not be encoded.".to_string())?;
        let response = agent
            .post(&self.hardcover_base)
            .set(
                "Authorization",
                &format!(
                    "Bearer {}",
                    key.trim()
                        .strip_prefix("Bearer ")
                        .unwrap_or(key.trim())
                        .trim()
                ),
            )
            .set("Content-Type", "application/json")
            .send_bytes(&payload)
            .map_err(|error| match error {
                ureq::Error::Status(code, _) => format!(
                    "The Hardcover list service answered {code}. Check the list and connection."
                ),
                ureq::Error::Transport(_) => "The Hardcover list service did not respond.".into(),
            })?;
        let body = response
            .into_string()
            .map_err(|_| "Hardcover returned invalid JSON.".to_string())?;
        let document: Value = serde_json::from_str(&body)
            .map_err(|_| "Hardcover returned invalid JSON.".to_string())?;
        if document.get("errors").is_some() {
            return Err(
                "The Hardcover list could not be read. Check the Hardcover connection.".into(),
            );
        }
        document
            .get("data")
            .cloned()
            .filter(Value::is_object)
            .ok_or_else(|| "Hardcover returned invalid JSON.".to_string())
    }
}

fn get_text(url: &str, maximum: usize) -> Result<String, String> {
    Url::parse(url).map_err(|_| "The list service address is invalid.".to_string())?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(22))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", "Stories on Hand/0.1")
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(code, _) => {
                format!("The list service answered {code}. Check the list is public.")
            }
            ureq::Error::Transport(_) => "The list service did not respond.".into(),
        })?;
    if response
        .header("Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|size| size > maximum)
    {
        return Err("The list is too large to import.".into());
    }
    let body = response
        .into_string()
        .map_err(|_| "The list service returned invalid text.".to_string())?;
    if body.len() > maximum {
        return Err("The list is too large to import.".into());
    }
    Ok(body)
}

fn valid_imdb_id(value: &str) -> bool {
    let Some(digits) = value.strip_prefix("tt") else {
        return false;
    };
    (6..=10).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn catalog_error(error: CatalogError) -> String {
    match error {
        CatalogError::MissingCredential => "Connect TMDB before syncing this list.".into(),
        CatalogError::RejectedCredential => "TMDB rejected the configured credential.".into(),
        CatalogError::Busy => "TMDB is busy. Try the list sync again later.".into(),
        CatalogError::Unreachable => "TMDB did not respond.".into(),
        _ => "The list service returned invalid metadata.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::valid_imdb_id;

    #[test]
    fn validates_imdb_title_ids() {
        assert!(valid_imdb_id("tt123456"));
        assert!(valid_imdb_id("tt1234567890"));
        assert!(!valid_imdb_id("tt12345"));
        assert!(!valid_imdb_id("nm123456"));
    }
}
