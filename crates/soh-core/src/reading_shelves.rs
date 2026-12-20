//! Owner-scoped reading shelves and portable manifests.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::content_policy::ContentPolicies;

pub const FORMAT: &str = "storiesonhand.reading-shelf.v1";
pub const LIMIT: usize = 500;
const READING: [&str; 6] = ["book", "audiobook", "comic", "manga", "manhwa", "webtoon"];

static FREE_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:gutenberg:[1-9][0-9]{0,9}|standard:[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6})$")
        .unwrap()
});
static OPENLIBRARY_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^OL[1-9][0-9]{0,12}W$").unwrap());
static NUMBER_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[1-9][0-9]{0,15}$").unwrap());
static NATIVE_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:mangadex|toonily|webtoon)-[0-9a-f]{24}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingShelfError {
    Invalid(String),
    Forbidden(String),
    Internal(String),
}

impl ReadingShelfError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Forbidden(v) | Self::Internal(v) => v,
        }
    }
}

fn internal(error: impl std::fmt::Display) -> ReadingShelfError {
    ReadingShelfError::Internal(error.to_string())
}

pub fn valid_ref(value: &str) -> bool {
    if value.len() > 112 {
        return false;
    }
    let mut pieces = value.splitn(3, ':');
    let (Some(provider), Some(kind), Some(ident)) = (pieces.next(), pieces.next(), pieces.next())
    else {
        return false;
    };
    if !READING.contains(&kind) {
        return false;
    }
    match provider {
        "free-source" => FREE_REF.is_match(ident),
        "openlibrary" => OPENLIBRARY_REF.is_match(ident),
        "hardcover" | "anilist" => NUMBER_REF.is_match(ident),
        "native-reading" => NATIVE_REF.is_match(ident),
        _ => false,
    }
}

pub struct ReadingShelves<'a> {
    conn: &'a Connection,
}

impl<'a> ReadingShelves<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, ReadingShelfError> {
        conn.execute_batch(crate::community::SCHEMA)
            .map_err(internal)?;
        ContentPolicies::new(conn).map_err(internal)?;
        Ok(Self { conn })
    }

    fn active(&self, user_id: i64) -> Result<(), ReadingShelfError> {
        let active = self
            .conn
            .query_row(
                "SELECT 1 FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
                [user_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if active {
            Ok(())
        } else {
            Err(ReadingShelfError::Forbidden(
                "This account is not active.".into(),
            ))
        }
    }

    fn owns(&self, user_id: i64, shelf_id: i64) -> Result<(), ReadingShelfError> {
        self.active(user_id)?;
        if shelf_id < 1
            || !self
                .conn
                .query_row(
                    "SELECT 1 FROM reading_shelf WHERE id=? AND owner_id=?",
                    params![shelf_id, user_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some()
        {
            return Err(ReadingShelfError::Invalid(
                "Choose one of your reading shelves.".into(),
            ));
        }
        Ok(())
    }

    pub fn list(&self, user_id: i64) -> Result<Vec<Value>, ReadingShelfError> {
        self.active(user_id)?;
        let mut stmt = self.conn.prepare("SELECT id,name FROM reading_shelf WHERE owner_id=? ORDER BY name COLLATE NOCASE,id").map_err(internal)?;
        stmt.query_map([user_id], |r| {
            Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?}))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)
    }

    pub fn create(&self, user_id: i64, name: &str) -> Result<Value, ReadingShelfError> {
        self.active(user_id)?;
        let trimmed = name.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > 64
            || !name.chars().all(|c| !c.is_control())
        {
            return Err(ReadingShelfError::Invalid(
                "Enter a shelf name of up to 64 characters.".into(),
            ));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT name FROM reading_shelf WHERE owner_id=?")
            .map_err(internal)?;
        let names = stmt
            .query_map([user_id], |r| r.get::<_, String>(0))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        if names
            .iter()
            .any(|n| n.to_lowercase() == trimmed.to_lowercase())
        {
            return Err(ReadingShelfError::Invalid(
                "You already have a shelf with that name.".into(),
            ));
        }
        if names.len() >= 32 {
            return Err(ReadingShelfError::Invalid(
                "You can create up to 32 shelves.".into(),
            ));
        }
        self.conn
            .execute(
                "INSERT INTO reading_shelf(owner_id,name) VALUES(?,?)",
                params![user_id, trimmed],
            )
            .map_err(internal)?;
        Ok(json!({"id":self.conn.last_insert_rowid(),"name":trimmed}))
    }

    pub fn remove(
        &self,
        user_id: i64,
        shelf_id: i64,
        confirm_name: &str,
    ) -> Result<(), ReadingShelfError> {
        self.owns(user_id, shelf_id)?;
        let name: String = self
            .conn
            .query_row(
                "SELECT name FROM reading_shelf WHERE id=?",
                [shelf_id],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if confirm_name != name {
            return Err(ReadingShelfError::Invalid(
                "Enter the shelf name to remove this list.".into(),
            ));
        }
        self.conn
            .execute(
                "DELETE FROM reading_shelf_title WHERE shelf_id=?",
                [shelf_id],
            )
            .map_err(internal)?;
        self.conn
            .execute(
                "DELETE FROM reading_shelf WHERE id=? AND owner_id=?",
                params![shelf_id, user_id],
            )
            .map_err(internal)?;
        Ok(())
    }

    fn visible(&self, user_id: i64, catalog_id: i64) -> Result<Option<Value>, ReadingShelfError> {
        let row: Option<(String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT kind,provider,provider_id,title,metadata FROM catalog WHERE id=?",
                [catalog_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((kind, provider, provider_id, title, metadata)) = row else {
            return Ok(None);
        };
        if !READING.contains(&kind.as_str()) {
            return Ok(None);
        }
        let item: Value = serde_json::from_str(&metadata).map_err(internal)?;
        let reference = format!("{provider}:{kind}:{provider_id}");
        if item.get("ref").and_then(Value::as_str) != Some(&reference)
            || item.get("kind").and_then(Value::as_str) != Some(&kind)
        {
            return Ok(None);
        }
        let policies = ContentPolicies::new(self.conn).map_err(internal)?;
        let policy = policies.get(user_id).map_err(internal)?;
        if !policies.permits(&policy, &item).map_err(internal)? {
            return Ok(None);
        }
        let mut external = valid_ref(&reference).then_some(reference.clone());
        let migrated = item
            .get("nativeMigration")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
        if migrated {
            let alias: Option<String> = self
                .conn
                .query_row(
                    "SELECT source_key FROM native_cutover_binding WHERE catalog_id=?",
                    [catalog_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            let Some(alias) = alias else { return Ok(None) };
            let native = format!("native-reading:{kind}:{alias}");
            if !valid_ref(&native) {
                return Ok(None);
            }
            external = Some(native);
        }
        let blocked = self.conn.query_row(
            "SELECT 1 FROM blocked_title WHERE catalog_id=? OR ref=? OR (? IS NOT NULL AND ref=?) LIMIT 1",
            params![catalog_id,reference,external,external], |_| Ok(())
        ).optional().map_err(internal)?.is_some();
        if blocked {
            return Ok(None);
        }
        if migrated {
            if let Some(ext) = external.as_deref() {
                let retired = self
                    .conn
                    .query_row(
                        "SELECT 1 FROM media_retirement WHERE ref IN (?,?) LIMIT 1",
                        params![reference, ext],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(internal)?
                    .is_some();
                if retired {
                    return Ok(None);
                }
            }
        }
        Ok(Some(
            json!({"id":catalog_id,"title":title,"kind":kind,"ref":external}),
        ))
    }

    fn lookup(&self, user_id: i64, reference: &str) -> Result<Option<Value>, ReadingShelfError> {
        let mut pieces = reference.splitn(3, ':');
        let (Some(provider), Some(kind), Some(ident)) =
            (pieces.next(), pieces.next(), pieces.next())
        else {
            return Ok(None);
        };
        let direct: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM catalog WHERE provider=? AND kind=? AND provider_id=?",
                params![provider, kind, ident],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        let catalog_id = if provider == "native-reading" {
            let alias: Option<i64> = self.conn.query_row("SELECT c.id FROM native_cutover_binding b JOIN catalog c ON c.id=b.catalog_id WHERE b.source_key=? AND c.kind=?", params![ident,kind], |r| r.get(0)).optional().map_err(internal)?;
            if direct.is_some() && alias.is_some() && direct != alias {
                return Ok(None);
            }
            direct.or(alias)
        } else {
            direct
        };
        let Some(id) = catalog_id else {
            return Ok(None);
        };
        let item = self.visible(user_id, id)?;
        Ok(item.filter(|v| v.get("ref").and_then(Value::as_str) == Some(reference)))
    }

    pub fn items(&self, user_id: i64, shelf_id: i64) -> Result<Vec<Value>, ReadingShelfError> {
        self.owns(user_id, shelf_id)?;
        let mut stmt = self.conn.prepare("SELECT c.id FROM reading_shelf_title t JOIN catalog c ON c.id=t.catalog_id WHERE t.shelf_id=? ORDER BY c.title COLLATE NOCASE,c.id").map_err(internal)?;
        let ids = stmt
            .query_map([shelf_id], |r| r.get::<_, i64>(0))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        let mut result = Vec::new();
        for id in ids {
            if let Some(item) = self.visible(user_id, id)? {
                result.push(item);
            }
        }
        Ok(result)
    }

    pub fn set_title(
        &self,
        user_id: i64,
        shelf_id: i64,
        catalog_id: i64,
        enabled: bool,
    ) -> Result<(), ReadingShelfError> {
        self.owns(user_id, shelf_id)?;
        if catalog_id < 1 || self.visible(user_id, catalog_id)?.is_none() {
            return Err(ReadingShelfError::Invalid(
                "This title is unavailable.".into(),
            ));
        }
        if !enabled {
            self.conn
                .execute(
                    "DELETE FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?",
                    params![shelf_id, catalog_id],
                )
                .map_err(internal)?;
        } else {
            let exists = self
                .conn
                .query_row(
                    "SELECT 1 FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?",
                    params![shelf_id, catalog_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some();
            if !exists {
                let count: i64 = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM reading_shelf_title WHERE shelf_id=?",
                        [shelf_id],
                        |r| r.get(0),
                    )
                    .map_err(internal)?;
                if count as usize >= LIMIT {
                    return Err(ReadingShelfError::Invalid(
                        "This shelf has reached 500 titles.".into(),
                    ));
                }
                self.conn
                    .execute(
                        "INSERT INTO reading_shelf_title VALUES(?,?)",
                        params![shelf_id, catalog_id],
                    )
                    .map_err(internal)?;
            }
        }
        Ok(())
    }

    pub fn export(&self, user_id: i64, shelf_id: i64) -> Result<Value, ReadingShelfError> {
        let visible = self.items(user_id, shelf_id)?;
        let titles: Vec<&str> = visible
            .iter()
            .filter_map(|v| v.get("ref").and_then(Value::as_str))
            .collect();
        Ok(json!({"format":FORMAT,"localOnly":visible.len()-titles.len(),"titles":titles}))
    }

    pub fn import(
        &self,
        user_id: i64,
        shelf_id: i64,
        manifest: &Value,
        apply: bool,
    ) -> Result<Value, ReadingShelfError> {
        self.owns(user_id, shelf_id)?;
        let valid = manifest.as_object().is_some_and(|m| {
            m.keys()
                .all(|k| matches!(k.as_str(), "format" | "titles" | "localOnly"))
                && m.get("format").and_then(Value::as_str) == Some(FORMAT)
                && m.get("localOnly")
                    .unwrap_or(&json!(0))
                    .as_i64()
                    .is_some_and(|v| (0..=LIMIT as i64).contains(&v))
                && m.get("titles").and_then(Value::as_array).is_some_and(|a| {
                    a.len() <= LIMIT && a.iter().all(|v| v.as_str().is_some_and(valid_ref))
                })
        });
        if !valid {
            return Err(ReadingShelfError::Invalid("Choose a Stories on Hand reading-shelf file containing up to 500 public catalog IDs.".into()));
        }
        let refs: BTreeSet<&str> = manifest["titles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let mut found = HashSet::new();
        for reference in &refs {
            if let Some(item) = self.lookup(user_id, reference)? {
                found.insert(item["id"].as_i64().unwrap());
            }
        }
        let mut stmt = self
            .conn
            .prepare("SELECT catalog_id FROM reading_shelf_title WHERE shelf_id=?")
            .map_err(internal)?;
        let existing: HashSet<i64> = stmt
            .query_map([shelf_id], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let additions: Vec<i64> = found.difference(&existing).copied().collect();
        if existing.len() + additions.len() > LIMIT {
            return Err(ReadingShelfError::Invalid(
                "These titles would exceed the 500-title shelf limit.".into(),
            ));
        }
        if apply {
            for id in &additions {
                self.conn
                    .execute(
                        "INSERT INTO reading_shelf_title VALUES(?,?)",
                        params![shelf_id, id],
                    )
                    .map_err(internal)?;
            }
        }
        Ok(
            json!({"additions":additions.len(),"existing":found.intersection(&existing).count(),"unavailable":refs.len()-found.len()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use serde_json::json;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE gather_user(id INTEGER PRIMARY KEY,disabled INTEGER DEFAULT 0,merged_into INTEGER);
            CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL);
            CREATE TABLE native_cutover_binding(catalog_id INTEGER PRIMARY KEY,source_key TEXT UNIQUE);
            CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);
            CREATE TABLE media_retirement(ref TEXT PRIMARY KEY);
            CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
            INSERT INTO gather_user VALUES(1,0,NULL),(2,0,NULL);").unwrap();
        db
    }

    fn add(
        db: &Connection,
        id: i64,
        kind: &str,
        provider: &str,
        provider_id: &str,
        title: &str,
        extra: Value,
    ) {
        let mut item = json!({"kind":kind,"provider":provider,"providerId":provider_id,"ref":format!("{provider}:{kind}:{provider_id}")});
        item.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        db.execute(
            "INSERT INTO catalog VALUES(?,?,?,?,?,?)",
            params![id, kind, provider, provider_id, title, item.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn validates_only_portable_reading_references() {
        assert!(valid_ref("free-source:book:gutenberg:123"));
        assert!(valid_ref("openlibrary:comic:OL123W"));
        assert!(valid_ref(
            "native-reading:webtoon:webtoon-0123456789abcdef01234567"
        ));
        assert!(!valid_ref("tmdb:book:1"));
        assert!(!valid_ref("openlibrary:movie:OL1W"));
    }

    #[test]
    fn crud_is_owner_scoped_and_case_insensitive() {
        let db = db();
        let shelves = ReadingShelves::new(&db).unwrap();
        let first = shelves.create(1, " Favorites ").unwrap();
        shelves.create(1, "alpha").unwrap();
        assert_eq!(
            shelves
                .list(1)
                .unwrap()
                .iter()
                .map(|v| v["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["alpha", "Favorites"]
        );
        assert_eq!(shelves.create(1, "favorites").unwrap_err().status(), 400);
        assert_eq!(
            shelves
                .items(2, first["id"].as_i64().unwrap())
                .unwrap_err()
                .status(),
            400
        );
        assert!(
            shelves
                .remove(1, first["id"].as_i64().unwrap(), "wrong")
                .is_err()
        );
        shelves
            .remove(1, first["id"].as_i64().unwrap(), "Favorites")
            .unwrap();
    }

    #[test]
    fn membership_filters_policy_blocks_and_orders_titles() {
        let db = db();
        add(&db, 1, "book", "openlibrary", "OL1W", "zulu", json!({}));
        add(&db, 2, "book", "openlibrary", "OL2W", "Alpha", json!({}));
        add(&db, 3, "manga", "anilist", "3", "Hidden kind", json!({}));
        db.execute(
            "INSERT INTO blocked_title VALUES('openlibrary:book:OL2W',2,'now')",
            [],
        )
        .unwrap();
        db.execute("INSERT INTO user_content_policy VALUES(1,?)", [json!({"age":null,"allowedKinds":["book"],"movieRating":null,"tvRating":null,"matureSources":false}).to_string()]).unwrap();
        let shelves = ReadingShelves::new(&db).unwrap();
        let shelf = shelves.create(1, "Read").unwrap()["id"].as_i64().unwrap();
        shelves.set_title(1, shelf, 1, true).unwrap();
        assert!(shelves.set_title(1, shelf, 2, true).is_err());
        assert!(shelves.set_title(1, shelf, 3, true).is_err());
        assert_eq!(shelves.items(1, shelf).unwrap()[0]["title"], "zulu");
        shelves.set_title(1, shelf, 1, false).unwrap();
        assert!(shelves.items(1, shelf).unwrap().is_empty());
    }

    #[test]
    fn export_and_import_report_per_user_state() {
        let db = db();
        add(&db, 1, "book", "openlibrary", "OL1W", "One", json!({}));
        add(
            &db,
            2,
            "book",
            "local",
            "private",
            "Local",
            json!({"ref":"local:book:private"}),
        );
        let shelves = ReadingShelves::new(&db).unwrap();
        let source = shelves.create(1, "Source").unwrap()["id"].as_i64().unwrap();
        db.execute(
            "INSERT INTO reading_shelf_title VALUES(?,1),(?,2)",
            params![source, source],
        )
        .unwrap();
        let manifest = shelves.export(1, source).unwrap();
        assert_eq!(
            manifest,
            json!({"format":FORMAT,"titles":["openlibrary:book:OL1W"],"localOnly":1})
        );
        let target = shelves.create(1, "Target").unwrap()["id"].as_i64().unwrap();
        assert_eq!(
            shelves.import(1, target, &manifest, false).unwrap(),
            json!({"additions":1,"existing":0,"unavailable":0})
        );
        assert!(shelves.items(1, target).unwrap().is_empty());
        shelves.import(1, target, &manifest, true).unwrap();
        assert_eq!(
            shelves.import(1, target, &manifest, false).unwrap()["existing"],
            1
        );
    }
}
