//! Local catalog lookup by external provider identifier.
//!
//! Supports ISBN, ASIN, Goodreads, TMDB, IMDb, TVDb, AniList and MusicBrainz
//! identifiers against titles already stored in the local catalog.
use rusqlite::Connection;
use serde_json::{Value, json};

pub const PROVIDERS: [&str; 8] = [
    "isbn",
    "asin",
    "goodreads",
    "tmdb",
    "imdb",
    "tvdb",
    "anilist",
    "musicbrainz",
];

pub fn normalize_provider(input: &str) -> Option<&'static str> {
    let key: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Some(match key.as_str() {
        "isbn" | "isbn10" | "isbn13" => "isbn",
        "asin" | "audible" => "asin",
        "goodreads" | "goodreadsid" => "goodreads",
        "tmdb" | "tmdbid" | "themoviedb" => "tmdb",
        "imdb" | "imdbid" => "imdb",
        "tvdb" | "tvdbid" | "thetvdb" => "tvdb",
        "anilist" | "anilistid" => "anilist",
        "musicbrainz" | "musicbrainzid" | "mbid" => "musicbrainz",
        _ => return None,
    })
}

/// Normalise and validate an identifier for its provider.
pub fn normalize_id(provider: &str, input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() || raw.chars().count() > 120 || raw.chars().any(|c| c.is_control()) {
        return Err("Enter an external ID.".to_string());
    }
    match provider {
        "isbn" => crate::reading_identity::isbn(&json!(raw))
            .ok_or_else(|| "Enter a valid ISBN-10 or ISBN-13.".to_string()),
        "imdb" => {
            if raw.to_ascii_lowercase().starts_with("tt")
                && raw[2..].chars().all(|c| c.is_ascii_digit())
                && raw.len() >= 4
            {
                Ok(raw.to_ascii_lowercase())
            } else {
                Err("Enter a valid IMDb ID such as tt0133093.".to_string())
            }
        }
        "tmdb" | "tvdb" | "anilist" | "goodreads" => {
            if raw.chars().all(|c| c.is_ascii_digit()) {
                Ok(raw.to_string())
            } else {
                Err(format!("Enter a numeric {} ID.", provider))
            }
        }
        "asin" => {
            if raw.len() >= 5 && raw.chars().all(|c| c.is_ascii_alphanumeric()) {
                Ok(raw.to_ascii_uppercase())
            } else {
                Err("Enter a valid ASIN.".to_string())
            }
        }
        _ => Ok(raw.to_string()),
    }
}

fn text_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn meta_matches(meta: &Value, keys: &[&str], wanted: &str, ignore_case: bool) -> bool {
    keys.iter().any(|key| {
        let Some(value) = meta.get(*key) else { return false };
        let candidates: Vec<String> = match value {
            Value::Array(items) => items.iter().filter_map(text_value).collect(),
            other => text_value(other).into_iter().collect(),
        };
        candidates.iter().any(|candidate| {
            if ignore_case {
                candidate.eq_ignore_ascii_case(wanted)
            } else {
                candidate == wanted
            }
        })
    })
}

fn matches(
    provider: &str,
    provider_col: &str,
    provider_id: &str,
    meta: &Value,
    wanted: &str,
) -> bool {
    match provider {
        "tmdb" => {
            (provider_col == "tmdb" && provider_id == wanted)
                || meta_matches(meta, &["tmdbId", "tmdb_id"], wanted, false)
        }
        "imdb" => meta_matches(meta, &["imdbId", "imdb_id"], wanted, true),
        "tvdb" => meta_matches(meta, &["tvdbId", "tvdb_id"], wanted, false),
        "anilist" => {
            (provider_col == "anilist" && provider_id == wanted)
                || meta_matches(meta, &["anilistId", "anilist_id"], wanted, false)
        }
        "goodreads" => {
            (provider_col == "goodreads" && provider_id == wanted)
                || meta_matches(meta, &["goodreadsId", "goodreads_id"], wanted, false)
        }
        "musicbrainz" => {
            (provider_col == "musicbrainz" && provider_id == wanted)
                || meta_matches(
                    meta,
                    &["musicbrainzId", "musicbrainz_id", "mbid"],
                    wanted,
                    true,
                )
        }
        "isbn" => {
            if provider_col == "isbn" && provider_id == wanted {
                return true;
            }
            let primary = meta.get("isbn").unwrap_or(&Value::Null);
            let extra = meta.get("isbns").unwrap_or(&Value::Null);
            crate::reading_identity::identifiers(primary).contains(wanted)
                || crate::reading_identity::identifiers(extra).contains(wanted)
        }
        "asin" => {
            (provider_col == "asin" && provider_id.eq_ignore_ascii_case(wanted))
                || meta_matches(meta, &["asin", "asins"], wanted, true)
        }
        _ => false,
    }
}

/// Find local catalog rows matching one external identifier.
pub fn lookup(conn: &Connection, provider: &str, id: &str) -> Result<Vec<Value>, String> {
    let provider = normalize_provider(provider)
        .ok_or_else(|| "Choose a supported external ID type: isbn, asin, goodreads, tmdb, imdb, tvdb, anilist or musicbrainz.".to_string())?;
    let wanted = normalize_id(provider, id)?;
    let mut stmt = conn
        .prepare("SELECT id,kind,provider,provider_id,title,metadata FROM catalog ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for row in rows {
        let (catalog_id, kind, provider_col, provider_id, title, raw) =
            row.map_err(|e| e.to_string())?;
        let Ok(mut meta) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !matches(provider, &provider_col, &provider_id, &meta, &wanted) {
            continue;
        }
        let Some(object) = meta.as_object_mut() else {
            continue;
        };
        object.insert("catalogId".into(), json!(catalog_id));
        object.insert("kind".into(), json!(kind));
        object.insert("provider".into(), json!(provider_col));
        object.insert("providerId".into(), json!(provider_id));
        object.insert("title".into(), json!(title));
        object
            .entry("ref")
            .or_insert_with(|| json!(format!("{provider_col}:{kind}:{provider_id}")));
        items.push(meta);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT);
             INSERT INTO catalog VALUES
               (1,'book','openlibrary','OL1','Dune','{\"isbn\":[\"9780441013593\"],\"title\":\"Dune\"}'),
               (2,'audiobook','audiobookshelf','a1','Dune Audio','{\"asin\":\"B002V1TEST\",\"title\":\"Dune Audio\"}'),
               (3,'movie','tmdb','603','The Matrix','{\"imdbId\":\"tt0133093\",\"tmdbId\":603,\"title\":\"The Matrix\"}'),
               (4,'tv','tmdb','1396','Breaking Bad','{\"tvdbId\":81189,\"imdbId\":\"tt0903747\",\"title\":\"Breaking Bad\"}'),
               (5,'manga','anilist','21','One Piece','{\"title\":\"One Piece\"}'),
               (6,'book','goodreads','123','Good Book','{\"goodreadsId\":\"123\",\"title\":\"Good Book\"}'),
               (7,'audiobook','musicbrainz','mb-1','MB Audio','{\"musicbrainzId\":\"mb-1\",\"title\":\"MB Audio\"}');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn normalizes_provider_aliases() {
        assert_eq!(normalize_provider("ISBN-13"), Some("isbn"));
        assert_eq!(normalize_provider("imdbId"), Some("imdb"));
        assert_eq!(normalize_provider("music_brainz"), Some("musicbrainz"));
        assert_eq!(normalize_provider("bogus"), None);
    }

    #[test]
    fn lookup_matches_every_supported_provider() {
        let conn = conn();
        let cases = [
            ("isbn", "978-0-441-01359-3", 1),
            ("asin", "b002v1test", 2),
            ("imdb", "tt0133093", 3),
            ("tmdb", "603", 3),
            ("tvdb", "81189", 4),
            ("anilist", "21", 5),
            ("goodreads", "123", 6),
            ("musicbrainz", "mb-1", 7),
        ];
        for (provider, id, expected) in cases {
            let rows = lookup(&conn, provider, id).unwrap();
            assert_eq!(rows.len(), 1, "{provider}");
            assert_eq!(rows[0]["catalogId"], expected, "{provider}");
        }
        assert!(lookup(&conn, "isbn", "9780306406157").unwrap().is_empty());
        assert!(lookup(&conn, "bogus", "1").unwrap_err().contains("supported external ID"));
        assert!(lookup(&conn, "isbn", "not-an-isbn").unwrap_err().contains("valid ISBN"));
        assert!(lookup(&conn, "imdb", "nope").unwrap_err().contains("valid IMDb"));
    }
}
