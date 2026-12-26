//! DB-backed library inventory and pure file reconciliation.
//! Mirrors the state, matching, and manifest portions of Python `inventory.py`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use crate::acquisition::normalize;
use crate::reading_identity::{identifiers, person_matches};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));\nCREATE TABLE IF NOT EXISTS inventory_status(source TEXT PRIMARY KEY,ok INTEGER NOT NULL,checked_at TEXT NOT NULL,count INTEGER NOT NULL);";

pub type InventoryRow = (String, Value);

pub struct Inventory<'a> {
    pub db: &'a Connection,
}

fn internal(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn path_is_recycled(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|part| part == ".storiesonhand-recycle")
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn normalized_people(value: Option<&Value>) -> BTreeSet<String> {
    strings(value)
        .into_iter()
        .map(|name| normalize(&name))
        .filter(|name| !name.is_empty())
        .collect()
}

fn audiobook_edition_matches(entry: &Value, wanted: &Map<String, Value>) -> bool {
    if entry.get("source").and_then(Value::as_str) != Some("audiobookshelf") {
        return true;
    }
    if let Some(wanted_isbn) = wanted.get("isbn") {
        if !identifiers(wanted_isbn).is_empty()
            && identifiers(wanted_isbn)
                .is_disjoint(&identifiers(entry.get("isbn").unwrap_or(&Value::Null)))
        {
            return false;
        }
    }
    if let Some(narrators) = wanted.get("narrators").and_then(Value::as_array) {
        let actual = entry
            .get("narrators")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if narrators
            .iter()
            .any(|wanted| !actual.iter().any(|name| person_matches(wanted, name)))
        {
            return false;
        }
    }
    if let Some(expected) = wanted.get("durationSeconds").and_then(Value::as_f64) {
        let Some(duration) = entry.get("duration").and_then(Value::as_f64) else {
            return false;
        };
        if duration < expected * 0.85 || duration > expected * 1.15 {
            return false;
        }
    }
    if let Some(count) = wanted.get("trackCount").and_then(Value::as_i64) {
        if entry.get("playableTracks").and_then(Value::as_i64) != Some(count) {
            return false;
        }
    }
    !matches!(wanted.get("production").and_then(Value::as_str), Some(value) if !value.is_empty() && value != "any")
}

pub(crate) type EpisodeIndex = std::collections::HashMap<String, HashSet<(i64, i64)>>;

pub(crate) fn index_episodes(index: &mut EpisodeIndex, entry: &Value, jellyfin: bool) {
    let Some(paths) = entry["paths"].as_array() else { return };
    for reference in entry["refs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let Some((series, key)) = reference.rsplit_once(':') else { continue };
        let Some((s, e)) = key.strip_prefix('s').and_then(|v| v.split_once('e')) else { continue };
        let (Ok(s), Ok(e)) = (s.parse::<i64>(), e.parse::<i64>()) else { continue };
        if s >= 0 && e > 0 && !series.is_empty() && paths.iter().filter_map(Value::as_str)
            // Jellyfin paths belong to its own container, not necessarily our mount namespace.
            .any(|path| Path::new(path).is_absolute() && !path_is_recycled(path) && (jellyfin || Path::new(path).is_file())) {
            index.entry(series.to_owned()).or_default().insert((s, e));
        }
    }
}

pub(crate) fn local_episodes(conn: &Connection, catalog_id: i64, item: &Value) -> HashSet<(i64, i64)> {
    let reference = item["ref"].as_str().filter(|r| !r.is_empty()).map(str::to_owned).or_else(|| {
        conn.query_row("SELECT provider || ':' || kind || ':' || provider_id FROM catalog WHERE id=?",
            [catalog_id], |r| r.get::<_, String>(0)).ok()
    });
    let Some(reference) = reference else { return HashSet::new() };
    let mut index = EpisodeIndex::new();
    if let Ok(mut stmt) = conn.prepare("SELECT payload,lower(source)='jellyfin' FROM inventory_item WHERE instr(payload, ?) > 0") {
        if let Ok(rows) = stmt.query_map([format!("{reference}:s")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))) {
            for (raw, jellyfin) in rows.flatten() {
                if let Ok(entry) = serde_json::from_str(&raw) {
                    index_episodes(&mut index, &entry, jellyfin);
                }
            }
        }
    }
    index.remove(&reference).unwrap_or_default()
}

impl<'a> Inventory<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, String> {
        db.execute_batch(SCHEMA).map_err(internal)?;
        Ok(Self { db })
    }

    /// Atomically record a source refresh. Failed refreshes update status but
    /// retain the last good item snapshot, as the Python implementation does.
    pub fn refresh_source(
        &self,
        source: &str,
        rows: &[InventoryRow],
        succeeded: bool,
        partial: bool,
        checked_at: &str,
        clear_sources: &[&str],
    ) -> Result<(), String> {
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            if succeeded {
                self.db
                    .execute("DELETE FROM inventory_item WHERE source=?", [source])
                    .map_err(internal)?;
                for (identity, payload) in rows {
                    self.db
                        .execute(
                            "INSERT INTO inventory_item(source,identity,payload) VALUES(?,?,?)",
                            params![
                                source,
                                identity,
                                serde_json::to_string(payload).map_err(internal)?
                            ],
                        )
                        .map_err(internal)?;
                }
                for other in clear_sources {
                    if *other != source {
                        self.db
                            .execute("DELETE FROM inventory_item WHERE source=?", [other])
                            .map_err(internal)?;
                    }
                }
            }
            self.db.execute(
                "INSERT INTO inventory_status(source,ok,checked_at,count) VALUES(?,?,?,?) \
                 ON CONFLICT(source) DO UPDATE SET ok=excluded.ok,checked_at=excluded.checked_at,count=excluded.count",
                params![source, (succeeded && !partial) as i64, checked_at, rows.len() as i64],
            ).map_err(internal)?;
            self.db.execute_batch("COMMIT").map_err(internal)
        })();
        if result.is_err() {
            let _ = self.db.execute_batch("ROLLBACK");
        }
        result
    }

    /// Return inventory records matching provider identity or bounded reading
    /// metadata. Movie paths are narrowed to the requested edition.
    /// Load every stored inventory record once. Callers that resolve many
    /// catalog items can reuse this snapshot through `entries_from` instead of
    /// decoding the whole table for every item.
    pub fn all_entries(&self) -> Result<Vec<Value>, String> {
        let mut stmt = self
            .db
            .prepare("SELECT payload FROM inventory_item ORDER BY rowid")
            .map_err(internal)?;
        let encoded = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(internal)?;
        let mut out = Vec::new();
        for raw in encoded {
            let entry: Value =
                serde_json::from_str(&raw.map_err(internal)?).map_err(internal)?;
            out.push(entry);
        }
        Ok(out)
    }

    pub fn entries(&self, item: &Value, unit: Option<&Value>) -> Result<Vec<Value>, String> {
        let all = self.all_entries()?;
        Ok(self.entries_from(&all, item, unit))
    }

    /// Match against a preloaded snapshot from `all_entries`.
    pub fn entries_from(&self, all: &[Value], item: &Value, unit: Option<&Value>) -> Vec<Value> {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let mut reference = item
            .get("ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(unit) = unit {
            if let (Some(season), Some(episode)) = (
                unit.get("season").and_then(Value::as_i64),
                unit.get("episode")
                    .and_then(Value::as_i64)
                    .filter(|n| *n != 0),
            ) {
                reference.push_str(&format!(":s{season:02}e{episode:02}"));
            }
        }
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(normalize)
            .unwrap_or_default();
        let authors = normalized_people(item.get("authors"));
        let wanted_isbn: HashSet<String> = strings(item.get("isbn"))
            .into_iter()
            .map(|value| value.replace('-', ""))
            .collect();
        let illustrated = matches!(kind, "manga" | "manhwa" | "webtoon");
        let wanted_edition = item.get("wantedEdition").and_then(Value::as_object);
        let mut result = Vec::new();
        for stored in all {
            let mut entry = stored.clone();
            let refs = strings(entry.get("refs"));
            let by_ref = !reference.is_empty() && refs.iter().any(|value| value == &reference);
            let stored_isbn: HashSet<String> = strings(entry.get("isbn"))
                .into_iter()
                .map(|value| value.replace('-', ""))
                .collect();
            let by_isbn = kind != "movie"
                && entry.get("kind").and_then(Value::as_str) == Some(kind)
                && !wanted_isbn.is_empty()
                && !wanted_isbn.is_disjoint(&stored_isbn);
            let same_title = kind != "movie"
                && entry.get("kind").and_then(Value::as_str) == Some(kind)
                && entry
                    .get("title")
                    .and_then(Value::as_str)
                    .map(normalize)
                    .as_deref()
                    == Some(title.as_str());
            let existing_authors = normalized_people(entry.get("authors"));
            let by_title = same_title
                && ((!authors.is_empty()
                    && !existing_authors.is_empty()
                    && authors == existing_authors)
                    || illustrated);
            if !(by_ref || by_isbn || by_title) {
                continue;
            }
            if kind == "movie" && crate::video_editions::wanted(item) != "any" {
                let declared = entry
                    .get("edition")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let filtered: Vec<Value> = strings(entry.get("paths"))
                    .into_iter()
                    .filter(|path| {
                        let stem = Path::new(path)
                            .file_stem()
                            .and_then(|v| v.to_str())
                            .unwrap_or("");
                        crate::video_editions::matches(stem, item, declared.as_deref())
                    })
                    .map(Value::String)
                    .collect();
                entry["paths"] = Value::Array(filtered);
            }
            if kind == "audiobook" {
                if let Some(wanted) = wanted_edition {
                    if !wanted.is_empty() && !audiobook_edition_matches(&entry, wanted) {
                        continue;
                    }
                }
            }
            result.push(entry);
        }
        result
    }

    pub fn matching_paths<F>(
        &self,
        item: &Value,
        unit: Option<&Value>,
        mut is_file: F,
    ) -> Result<Vec<String>, String>
    where
        F: FnMut(&Path) -> bool,
    {
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for entry in self.entries(item, unit)? {
            for path in strings(entry.get("paths")) {
                if seen.insert(path.clone())
                    && !path_is_recycled(&path)
                    && is_file(Path::new(&path))
                {
                    found.push(path);
                }
            }
        }
        Ok(found)
    }

    pub fn missing_paths<F>(
        &self,
        item: &Value,
        unit: Option<&Value>,
        mut is_file: F,
    ) -> Result<Vec<String>, String>
    where
        F: FnMut(&Path) -> bool,
    {
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for entry in self.entries(item, unit)? {
            for path in strings(entry.get("paths")) {
                if seen.insert(path.clone())
                    && !path_is_recycled(&path)
                    && !is_file(Path::new(&path))
                {
                    missing.push(path);
                }
            }
        }
        Ok(missing)
    }

    /// Rewrite exact path references after a caller has performed a rename.
    /// This function never touches the filesystem.
    pub fn rename_path(&self, old: &Path, new: &Path) -> Result<usize, String> {
        let old = old.to_string_lossy();
        let new = new.to_string_lossy();
        let mut stmt = self
            .db
            .prepare("SELECT source,identity,payload FROM inventory_item")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        drop(stmt);
        let mut changed = 0;
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            for (source, identity, raw) in rows {
                let mut payload: Value = serde_json::from_str(&raw).map_err(internal)?;
                let Some(paths) = payload.get_mut("paths").and_then(Value::as_array_mut) else {
                    continue;
                };
                let mut touched = false;
                for path in paths {
                    if path.as_str() == Some(old.as_ref()) {
                        *path = json!(new.as_ref());
                        touched = true;
                    }
                }
                if touched {
                    self.db
                        .execute(
                            "UPDATE inventory_item SET payload=? WHERE source=? AND identity=?",
                            params![payload.to_string(), source, identity],
                        )
                        .map_err(internal)?;
                    changed += 1;
                }
            }
            self.db.execute_batch("COMMIT").map_err(internal)
        })();
        if result.is_err() {
            let _ = self.db.execute_batch("ROLLBACK");
        }
        result.map(|_| changed)
    }

    pub fn summary(&self, refreshing: bool) -> Result<Value, String> {
        let mut stmt = self
            .db
            .prepare("SELECT source,ok,checked_at,count FROM inventory_status ORDER BY source")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "source": row.get::<_, String>(0)?,
                    "ok": row.get::<_, i64>(1)? != 0,
                    "checkedAt": row.get::<_, String>(2)?,
                    "files": row.get::<_, i64>(3)?,
                }))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        Ok(json!({"items": rows, "refreshing": refreshing}))
    }

    pub fn preserve_unreadable(
        &self,
        source: &str,
        rows: &[InventoryRow],
        denied: &[PathBuf],
    ) -> Result<Vec<InventoryRow>, String> {
        if denied.is_empty() {
            return Ok(rows.to_vec());
        }
        let mut fresh: HashMap<String, Value> = rows.iter().cloned().collect();
        let mut stmt = self
            .db
            .prepare("SELECT identity,payload FROM inventory_item WHERE source=?")
            .map_err(internal)?;
        let old = stmt
            .query_map([source], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(internal)?;
        for row in old {
            let (identity, raw) = row.map_err(internal)?;
            if fresh.contains_key(&identity) {
                continue;
            }
            let record: Value = serde_json::from_str(&raw).map_err(internal)?;
            if strings(record.get("paths")).iter().any(|value| {
                let path = Path::new(value);
                denied
                    .iter()
                    .any(|root| path == root || path.starts_with(root))
            }) {
                fresh.insert(identity, record);
            }
        }
        let mut result: Vec<_> = fresh.into_iter().collect();
        result.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }
}

fn truncate(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

pub fn validate_manifest<F>(
    raw: &[u8],
    approved_roots: &[PathBuf],
    mut resolve_file: F,
) -> Result<Vec<InventoryRow>, String>
where
    F: FnMut(&Path) -> Option<PathBuf>,
{
    if raw.len() > 16 * 1024 * 1024 {
        return Err("Inventory manifest exceeds limit".into());
    }
    let value: Value =
        serde_json::from_slice(raw).map_err(|_| "Invalid inventory manifest".to_string())?;
    let rows = value
        .as_array()
        .filter(|rows| rows.len() <= 30_000)
        .ok_or_else(|| "Invalid inventory manifest".to_string())?;
    let supported = [
        "movie",
        "tv",
        "anime",
        "book",
        "audiobook",
        "manga",
        "manhwa",
        "comic",
        "webtoon",
    ];
    let mut result = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(object) = row.as_object() else {
            continue;
        };
        let Some(kind) = object
            .get("kind")
            .and_then(Value::as_str)
            .filter(|kind| supported.contains(kind))
        else {
            continue;
        };
        let mut paths = Vec::new();
        for value in strings(object.get("paths")) {
            let raw_path = Path::new(&value);
            if !raw_path.is_absolute()
                || raw_path
                    .components()
                    .any(|part| part == Component::ParentDir)
                || path_is_recycled(&value)
            {
                continue;
            }
            let Some(path) = resolve_file(raw_path) else {
                continue;
            };
            if approved_roots.iter().any(|root| path.starts_with(root)) {
                paths.push(path.to_string_lossy().to_string());
            }
        }
        if paths.is_empty() {
            continue;
        }
        let mut entry = Map::new();
        entry.insert("kind".into(), json!(kind));
        entry.insert(
            "title".into(),
            json!(truncate(
                object.get("title").and_then(Value::as_str).unwrap_or(""),
                500
            )),
        );
        entry.insert(
            "authors".into(),
            json!(
                strings(object.get("authors"))
                    .into_iter()
                    .take(20)
                    .map(|v| truncate(&v, 200))
                    .collect::<Vec<_>>()
            ),
        );
        entry.insert(
            "isbn".into(),
            json!(
                strings(object.get("isbn"))
                    .into_iter()
                    .take(20)
                    .map(|v| v.replace('-', ""))
                    .collect::<Vec<_>>()
            ),
        );
        entry.insert(
            "refs".into(),
            json!(
                strings(object.get("refs"))
                    .into_iter()
                    .take(20)
                    .map(|v| truncate(&v, 200))
                    .collect::<Vec<_>>()
            ),
        );
        entry.insert("paths".into(), json!(paths));
        if let Some(reader) = object.get("reader").and_then(Value::as_object) {
            if reader.get("provider").and_then(Value::as_str) == Some("grimmory")
                && reader
                    .get("bookId")
                    .and_then(Value::as_i64)
                    .is_some_and(|id| id > 0)
            {
                let position = reader
                    .get("position")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite());
                entry.insert("reader".into(), json!({
                    "provider": "grimmory",
                    "bookId": reader["bookId"],
                    "title": truncate(reader.get("title").and_then(Value::as_str).unwrap_or(""), 500),
                    "position": position,
                }));
            }
        }
        result.push((index.to_string(), Value::Object(entry)));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn fixture() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    #[test]
    fn refresh_replaces_success_and_retains_failed_snapshot() {
        let db = fixture();
        let inventory = Inventory::new(&db).unwrap();
        inventory
            .refresh_source(
                "jellyfin",
                &[("old".into(), json!({"kind":"movie","refs":[],"paths":[]}))],
                true,
                false,
                "first",
                &[],
            )
            .unwrap();
        inventory
            .refresh_source("jellyfin", &[], false, false, "second", &[])
            .unwrap();
        assert_eq!(
            db.query_row("SELECT identity FROM inventory_item", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "old"
        );
        let status = db
            .query_row(
                "SELECT ok,checked_at,count FROM inventory_status",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(status, (0, "second".to_string(), 0));
        inventory
            .refresh_source(
                "plex",
                &[("new".into(), json!({"kind":"movie","refs":[],"paths":[]}))],
                true,
                false,
                "third",
                &["jellyfin"],
            )
            .unwrap();
        assert_eq!(
            db.query_row("SELECT source FROM inventory_item", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "plex"
        );
    }

    #[test]
    fn matches_refs_episodes_isbn_and_title_author_without_duplicates() {
        let dir = tempdir().unwrap();
        let movie = dir.path().join("film.mkv");
        let book = dir.path().join("book.epub");
        std::fs::write(&movie, b"x").unwrap();
        std::fs::write(&book, b"x").unwrap();
        let db = fixture();
        let inventory = Inventory::new(&db).unwrap();
        inventory.refresh_source("manifest", &[
            ("m".into(), json!({"kind":"tv","refs":["tmdb:tv:7:s01e02"],"paths":[movie, movie]})),
            ("b".into(), json!({"kind":"book","title":"Sample Book","authors":["Example Author"],"isbn":["978-0-00-000002"],"refs":[],"paths":[book]})),
        ], true, false, "now", &[]).unwrap();
        let episode = inventory
            .matching_paths(
                &json!({"ref":"tmdb:tv:7","kind":"tv","title":"Show"}),
                Some(&json!({"season":1,"episode":2})),
                Path::is_file,
            )
            .unwrap();
        assert_eq!(episode, vec![movie.to_string_lossy()]);
        assert!(
            inventory
                .matching_paths(
                    &json!({"ref":"x","kind":"book","title":"Sample Book","authors":["Wrong"]}),
                    None,
                    Path::is_file
                )
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            inventory
                .matching_paths(
                    &json!({"ref":"x","kind":"book","title":"Other","isbn":["978-0-00-000002"]}),
                    None,
                    Path::is_file
                )
                .unwrap(),
            vec![book.to_string_lossy()]
        );
    }

    #[test]
    fn movie_editions_missing_paths_and_renames_are_reconciled() {
        let db = fixture();
        let inventory = Inventory::new(&db).unwrap();
        inventory.refresh_source("manifest", &[("1".into(), json!({"kind":"movie","refs":["tmdb:movie:1"],"paths":["/library/Movie.Extended.mkv","/library/gone.mkv"]}))], true, false, "now", &[]).unwrap();
        let item = json!({"ref":"tmdb:movie:1","kind":"movie","title":"Movie","_requestOptions":{"edition":"extended"}});
        assert_eq!(
            inventory
                .matching_paths(&item, None, |p| p.ends_with("Movie.Extended.mkv"))
                .unwrap(),
            vec!["/library/Movie.Extended.mkv"]
        );
        let any = json!({"ref":"tmdb:movie:1","kind":"movie","title":"Movie"});
        assert_eq!(
            inventory
                .missing_paths(&any, None, |p| p.ends_with("Movie.Extended.mkv"))
                .unwrap(),
            vec!["/library/gone.mkv"]
        );
        assert_eq!(
            inventory
                .rename_path(
                    Path::new("/library/gone.mkv"),
                    Path::new("/library/found.mkv")
                )
                .unwrap(),
            1
        );
        let raw: String = db
            .query_row("SELECT payload FROM inventory_item", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap()["paths"][1],
            json!("/library/found.mkv")
        );
    }

    #[test]
    fn manifest_is_bounded_sanitized_and_confined() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("book.epub");
        let outside = dir.path().join("outside.epub");
        std::fs::write(&inside, b"x").unwrap();
        std::fs::write(&outside, b"x").unwrap();
        let raw = serde_json::to_vec(&json!([{"kind":"book","title":"Sample","authors":["A"],"owner":"private","paths":[inside,outside],"reader":{"provider":"grimmory","bookId":4,"title":"Read","position":1.5}}])).unwrap();
        let rows = validate_manifest(&raw, std::slice::from_ref(&root), |p| {
            p.canonicalize().ok().filter(|p| p.is_file())
        })
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1["paths"], json!([inside]));
        assert!(rows[0].1.get("owner").is_none());
        assert_eq!(rows[0].1["reader"]["position"], json!(1.5));
        assert_eq!(
            validate_manifest(&vec![b' '; 16 * 1024 * 1024 + 1], &[root], |_| None).unwrap_err(),
            "Inventory manifest exceeds limit"
        );
    }

    #[test]
    fn partial_read_preserves_only_denied_subtree_and_summary_shape() {
        let db = fixture();
        let inventory = Inventory::new(&db).unwrap();
        inventory
            .refresh_source(
                "reading",
                &[
                    (
                        "locked".into(),
                        json!({"kind":"book","paths":["/library/locked/a.epub"],"refs":[]}),
                    ),
                    (
                        "deleted".into(),
                        json!({"kind":"book","paths":["/library/deleted.epub"],"refs":[]}),
                    ),
                ],
                true,
                false,
                "first",
                &[],
            )
            .unwrap();
        let rows = inventory
            .preserve_unreadable(
                "reading",
                &[(
                    "new".into(),
                    json!({"kind":"book","paths":["/library/new.epub"],"refs":[]}),
                )],
                &[PathBuf::from("/library/locked")],
            )
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.0.as_str()).collect::<BTreeSet<_>>(),
            BTreeSet::from(["locked", "new"])
        );
        inventory
            .refresh_source("reading", &rows, true, true, "second", &[])
            .unwrap();
        assert_eq!(
            inventory.summary(true).unwrap(),
            json!({"items":[{"source":"reading","ok":false,"checkedAt":"second","files":2}],"refreshing":true})
        );
    }
}
