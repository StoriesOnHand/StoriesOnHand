//! Shared catalog, grouped collections, and owner-scoped requests.
//! Mirrors Python `library.py`; no acquisition or filesystem writes occur here.

use std::collections::{BTreeSet, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::acquisition::{normalize, now};
use crate::auth::User;
use crate::{chapter_scope, notifications, request_policy};

pub const KINDS: [&str; 9] = crate::content_policy::KINDS;
pub const SCHEMA: &str = r#"
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS catalog (
 id INTEGER PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL,
 provider_id TEXT NOT NULL, title TEXT NOT NULL, metadata TEXT NOT NULL DEFAULT '{}',
 UNIQUE(kind, provider, provider_id));
CREATE TABLE IF NOT EXISTS native_cutover_binding(
 catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE, source_key TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS native_cutover_chapter(
 catalog_id INTEGER REFERENCES catalog(id) ON DELETE CASCADE, chapter_id TEXT NOT NULL,
 PRIMARY KEY(catalog_id,chapter_id));
CREATE TABLE IF NOT EXISTS native_cutover_preview(
 actor INTEGER, catalog_id INTEGER, review TEXT, expires REAL, snapshot TEXT, plan TEXT,
 PRIMARY KEY(actor,catalog_id));
CREATE TABLE IF NOT EXISTS collection (
 id INTEGER PRIMARY KEY,title TEXT NOT NULL,
 expected_count INTEGER CHECK(expected_count IS NULL OR expected_count >= 0),
 source_complete INTEGER NOT NULL DEFAULT 0 CHECK(source_complete IN (0,1)));
CREATE TABLE IF NOT EXISTS collection_member (
 collection_id INTEGER NOT NULL REFERENCES collection(id),
 catalog_id INTEGER NOT NULL REFERENCES catalog(id),position INTEGER NOT NULL CHECK(position >= 0),
 PRIMARY KEY(collection_id,catalog_id),UNIQUE(collection_id,position));
CREATE TABLE IF NOT EXISTS request (
 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL CHECK(owner_id > 0),
 catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,
 variant TEXT NOT NULL DEFAULT 'standard' CHECK(variant IN ('standard','4k')),
 edition TEXT NOT NULL DEFAULT 'any',UNIQUE(owner_id,catalog_id,variant,edition));
CREATE TABLE IF NOT EXISTS collection_request(
 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,source_ref TEXT NOT NULL,
 root_catalog_id INTEGER NOT NULL,collection_id INTEGER NOT NULL REFERENCES collection(id),
 UNIQUE(owner_id,source_ref));
CREATE TABLE IF NOT EXISTS collection_request_member(
 group_id INTEGER NOT NULL REFERENCES collection_request(id) ON DELETE CASCADE,
 request_id INTEGER NOT NULL REFERENCES request(id) ON DELETE CASCADE,
 created_for_group INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(group_id,request_id));
CREATE TABLE IF NOT EXISTS reading_collection_monitor(
 group_id INTEGER PRIMARY KEY REFERENCES collection_request(id) ON DELETE CASCADE,
 enabled INTEGER NOT NULL DEFAULT 1,checked_at TEXT,next_check REAL NOT NULL DEFAULT 0,
 message TEXT NOT NULL DEFAULT 'Waiting for the next catalog refresh');
CREATE TABLE IF NOT EXISTS library_schema_feature(feature TEXT PRIMARY KEY,version INTEGER NOT NULL);
"#;

#[derive(Debug, Clone, PartialEq)]
pub enum LibraryError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}
impl LibraryError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(m) | Self::Invalid(m) | Self::Internal(m) => m,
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
fn internal(error: impl std::fmt::Display) -> LibraryError {
    LibraryError::Internal(error.to_string())
}
fn invalid(message: impl Into<String>) -> LibraryError {
    LibraryError::Invalid(message.into())
}
fn forbidden(message: impl Into<String>) -> LibraryError {
    LibraryError::Forbidden(message.into())
}
fn policy_error(error: request_policy::RpError) -> LibraryError {
    match error {
        request_policy::RpError::Forbidden(m) => LibraryError::Forbidden(m),
        request_policy::RpError::Invalid(m) => LibraryError::Invalid(m),
        request_policy::RpError::Internal(m) => LibraryError::Internal(m),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub id: i64,
    pub can_request: bool,
    pub is_admin: bool,
}
impl Principal {
    pub fn new(id: i64, can_request: bool, is_admin: bool) -> Result<Self, LibraryError> {
        if id < 1 {
            return Err(invalid("An authenticated account is required"));
        }
        Ok(Self {
            id,
            can_request,
            is_admin,
        })
    }
    fn user(&self) -> User {
        User {
            id: self.id,
            username: String::new(),
            display_name: String::new(),
            is_admin: self.is_admin,
            can_request: self.can_request,
        }
    }
}

pub struct Library<'a> {
    pub db: &'a Connection,
}

fn parse_json(raw: &str) -> Result<Value, LibraryError> {
    serde_json::from_str(raw).map_err(internal)
}
fn string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(normalize)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
fn bindings(value: Option<&Value>) -> BTreeSet<(String, String)> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    Some((
                        v.get("sourceId")?.to_string().trim_matches('"').to_string(),
                        v.get("mangaId")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}
fn begin(db: &Connection) -> Result<(), LibraryError> {
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)
}
fn rollback(db: &Connection) {
    let _ = db.execute_batch("ROLLBACK");
}
fn commit(db: &Connection) -> Result<(), LibraryError> {
    db.execute_batch("COMMIT").map_err(internal)
}

impl<'a> Library<'a> {
    pub fn new(db: &'a Connection) -> Self {
        Self { db }
    }

    pub fn initialize(db: &Connection) -> Result<(), LibraryError> {
        db.execute_batch(SCHEMA).map_err(internal)?;
        Self::upgrade_request_editions(db)?;
        db.execute_batch(request_policy::SCHEMA).map_err(internal)?;
        db.execute_batch(notifications::SCHEMA).map_err(internal)?;
        db.execute_batch(chapter_scope::SCHEMA).map_err(internal)?;
        db.execute(
            "INSERT OR IGNORE INTO library_schema_feature VALUES('request-variants',1)",
            [],
        )
        .map_err(internal)?;
        db.execute("INSERT OR IGNORE INTO request_approval(request_id,state) SELECT id,'approved' FROM request", []).map_err(internal)?;
        db.execute("INSERT OR IGNORE INTO reading_collection_monitor(group_id) SELECT g.id FROM collection_request g JOIN catalog c ON c.id=g.root_catalog_id WHERE c.kind IN ('book','audiobook') AND (g.source_ref LIKE 'hardcover:series:%' OR g.source_ref LIKE 'hardcover:author:%')", []).map_err(internal)?;
        Ok(())
    }

    fn upgrade_request_editions(db: &Connection) -> Result<(), LibraryError> {
        let columns: Vec<String> = db
            .prepare("PRAGMA table_info(request)")
            .map_err(internal)?
            .query_map([], |row| row.get(1))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        if columns.iter().any(|name| name == "edition") {
            return Ok(());
        }
        let objects: Vec<String> = db
            .prepare("SELECT sql FROM sqlite_master WHERE tbl_name='request' AND type IN ('index','trigger') AND sql IS NOT NULL")
            .map_err(internal)?
            .query_map([], |row| row.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        db.execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE")
            .map_err(internal)?;
        let result = (|| {
            db.execute_batch(
                "CREATE TABLE request_edition_migration(
                 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL CHECK(owner_id>0),
                 catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,
                 variant TEXT NOT NULL DEFAULT 'standard' CHECK(variant IN ('standard','4k')),
                 edition TEXT NOT NULL DEFAULT 'any',UNIQUE(owner_id,catalog_id,variant,edition))",
            )
            .map_err(internal)?;
            let quality = if columns.iter().any(|name| name == "variant") {
                "variant"
            } else {
                "'standard'"
            };
            db.execute(
                &format!("INSERT INTO request_edition_migration(id,owner_id,catalog_id,created_at,variant) SELECT id,owner_id,catalog_id,created_at,{quality} FROM request"),
                [],
            )
            .map_err(internal)?;
            let has_options = db
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE name='request_options'",
                    [],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some();
            if has_options {
                let options: Vec<(i64, String)> = db
                    .prepare("SELECT o.request_id,o.settings FROM request_options o JOIN request r ON r.id=o.request_id JOIN catalog c ON c.id=r.catalog_id WHERE c.kind='movie'")
                    .map_err(internal)?
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(internal)?
                    .collect::<Result<_, _>>()
                    .map_err(internal)?;
                for (request_id, raw) in options {
                    let edition = parse_json(&raw)?
                        .get("edition")
                        .and_then(Value::as_str)
                        .unwrap_or("any")
                        .to_string();
                    if edition != "any"
                        && crate::video_editions::EDITIONS
                            .iter()
                            .any(|(key, _)| *key == edition)
                    {
                        db.execute(
                            "UPDATE request_edition_migration SET edition=? WHERE id=?",
                            params![edition, request_id],
                        )
                        .map_err(internal)?;
                    }
                }
            }
            db.execute_batch(
                "DROP TABLE request; ALTER TABLE request_edition_migration RENAME TO request",
            )
            .map_err(internal)?;
            for sql in objects {
                db.execute_batch(&sql).map_err(internal)?;
            }
            if db
                .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
                .optional()
                .map_err(internal)?
                .is_some()
            {
                return Err(invalid(
                    "The request schema could not be upgraded without preserving its references.",
                ));
            }
            commit(db)
        })();
        if result.is_err() {
            rollback(db);
        }
        let pragma = db.execute_batch("PRAGMA foreign_keys=ON").map_err(internal);
        result.and(pragma)
    }

    fn request_actor(&self, principal: &Principal) -> Result<Principal, LibraryError> {
        let has_users = self
            .db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name='gather_user'",
                [],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if has_users {
            let actor: Option<(i64, Option<i64>, i64, i64)> = self
                .db
                .query_row(
                    "SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?",
                    [principal.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(internal)?;
            let Some((disabled, merged, can_request, is_admin)) = actor else {
                return Err(forbidden("Requests are disabled for this account."));
            };
            if disabled != 0 || merged.is_some() || (can_request == 0 && is_admin == 0) {
                return Err(forbidden("Requests are disabled for this account."));
            }
            return Principal::new(principal.id, can_request != 0, is_admin != 0);
        }
        if !principal.can_request && !principal.is_admin {
            return Err(forbidden("Requests are disabled for this account."));
        }
        Ok(principal.clone())
    }

    pub fn catalog(
        &self,
        kind: &str,
        provider: &str,
        provider_id: &str,
        title: &str,
        metadata: Option<&Value>,
        commit_change: bool,
    ) -> Result<i64, LibraryError> {
        if !KINDS.contains(&kind) {
            return Err(invalid("Unsupported media kind"));
        }
        if [provider, provider_id, title]
            .iter()
            .any(|v| v.trim().is_empty())
        {
            return Err(invalid("A stable provider identity and title are required"));
        }
        let mut kind = kind.to_string();
        let mut provider = provider.to_string();
        let mut provider_id = provider_id.to_string();
        let original = metadata.cloned().unwrap_or_else(|| json!({}));
        let mut meta = original.as_object().cloned().unwrap_or_default();
        if provider == "native-reading" {
            if let Some(id) = self
                .db
                .query_row(
                    "SELECT catalog_id FROM native_cutover_binding WHERE source_key=?",
                    [&provider_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?
            {
                return Ok(id);
            }
        }
        meta.remove("nativeMigration");
        if ["hardcover", "openlibrary"].contains(&provider.as_str())
            && ["book", "audiobook", "comic"].contains(&kind.as_str())
        {
            let exact = self
                .db
                .query_row(
                    "SELECT 1 FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
                    params![kind, provider, provider_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some();
            if !exact {
                let authors = string_set(meta.get("authors"));
                let isbns =
                    crate::reading_identity::identifiers(meta.get("isbn").unwrap_or(&Value::Null));
                let mut stmt = self.db.prepare("SELECT kind,provider,provider_id,title,metadata FROM catalog WHERE kind=? AND provider IN ('hardcover','openlibrary') AND provider<>?").map_err(internal)?;
                let rows = stmt
                    .query_map(params![kind, provider], |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .map_err(internal)?;
                let mut matches = Vec::new();
                for row in rows {
                    let row = row.map_err(internal)?;
                    let stored = parse_json(&row.3)?;
                    let same_isbn = !isbns.is_disjoint(&crate::reading_identity::identifiers(
                        stored.get("isbn").unwrap_or(&Value::Null),
                    ));
                    let mut same_work = normalize(title) == normalize(&row.2)
                        && !authors.is_empty()
                        && authors == string_set(stored.get("authors"));
                    let mut isbn_match = same_isbn;
                    if meta.get("wantedEdition").is_some() || stored.get("wantedEdition").is_some()
                    {
                        same_work = false;
                        if meta.get("wantedEdition") != stored.get("wantedEdition") {
                            isbn_match = false;
                        }
                    }
                    if isbn_match || same_work {
                        matches.push(row);
                    }
                }
                if matches.len() == 1 {
                    let row = matches.remove(0);
                    meta.insert(
                        "metadataSource".into(),
                        json!({"provider":provider,"providerId":provider_id}),
                    );
                    provider = row.0;
                    provider_id = row.1;
                    meta.insert("kind".into(), json!(kind));
                    meta.insert("provider".into(), json!(provider));
                    meta.insert("providerId".into(), json!(provider_id));
                    meta.insert(
                        "ref".into(),
                        json!(format!("{provider}:{kind}:{provider_id}")),
                    );
                }
            }
        }
        if ["anilist", "suwayomi"].contains(&provider.as_str())
            && ["manga", "manhwa", "webtoon"].contains(&kind.as_str())
        {
            let mut stmt = self.db.prepare("SELECT id,kind,provider,provider_id,metadata FROM catalog WHERE provider=? AND provider_id=? AND kind IN ('manga','manhwa','webtoon') ORDER BY EXISTS(SELECT 1 FROM request WHERE catalog_id=catalog.id) DESC,id").map_err(internal)?;
            let mut rows: Vec<(i64, String, String, String, String)> = stmt
                .query_map(params![provider, provider_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(internal)?
                .collect::<Result<_, _>>()
                .map_err(internal)?;
            if rows.is_empty() && !bindings(meta.get("sourceBindings")).is_empty() {
                let wanted = bindings(meta.get("sourceBindings"));
                let mut all = self.db.prepare("SELECT id,kind,provider,provider_id,metadata FROM catalog WHERE provider IN ('anilist','suwayomi') AND kind IN ('manga','manhwa','webtoon')").map_err(internal)?;
                let found: Vec<_> = all
                    .query_map([], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                    })
                    .map_err(internal)?
                    .collect::<Result<Vec<(i64, String, String, String, String)>, _>>()
                    .map_err(internal)?
                    .into_iter()
                    .filter(|r| {
                        parse_json(&r.4).ok().is_some_and(|v| {
                            !wanted.is_disjoint(&bindings(v.get("sourceBindings")))
                        })
                    })
                    .collect();
                if found.len() == 1 {
                    rows = found;
                }
            }
            if let Some(row) = rows.first() {
                let stored = parse_json(&row.4)?;
                kind = row.1.clone();
                provider = row.2.clone();
                provider_id = row.3.clone();
                meta.insert("kind".into(), json!(kind));
                meta.insert("provider".into(), json!(provider));
                meta.insert("providerId".into(), json!(provider_id));
                meta.insert(
                    "ref".into(),
                    json!(format!("{provider}:{kind}:{provider_id}")),
                );
                if let Some(v) = stored.get("destination") {
                    meta.insert("destination".into(), v.clone());
                }
                let mut merged = meta
                    .get("sourceBindings")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for value in stored
                    .get("sourceBindings")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    if !merged.contains(&value) {
                        merged.push(value);
                    }
                }
                meta.insert("sourceBindings".into(), Value::Array(merged));
                if provider == "anilist" && meta.get("countryOfOrigin").is_none_or(Value::is_null) {
                    for key in [
                        "cover",
                        "description",
                        "authors",
                        "aliases",
                        "subjects",
                        "countryOfOrigin",
                        "readingFormat",
                        "categories",
                        "isAdult",
                        "publicationStatus",
                        "chapters",
                        "volumes",
                    ] {
                        if let Some(v) = stored.get(key).filter(|v| !v.is_null()) {
                            meta.insert(key.into(), v.clone());
                        }
                    }
                }
            }
        }
        if let Some(raw) = self
            .db
            .query_row(
                "SELECT metadata FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
                params![kind, provider, provider_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(internal)?
        {
            let stored = parse_json(&raw)?;
            if ["movie", "tv", "anime"].contains(&kind.as_str()) {
                for key in [
                    "seasonList",
                    "movieCollection",
                    "backdrop",
                    "cast",
                    "trailer",
                    "status",
                    "tagline",
                    "runtime",
                    "seasons",
                    "originalYear",
                    "releaseYears",
                    "originCountries",
                    "productionCountries",
                    "spokenLanguages",
                    "keywordIds",
                    "keywordNames",
                    "routingMetadataVerified",
                    "routingCheckedAt",
                    "genres",
                ] {
                    if !meta.contains_key(key) {
                        if let Some(v) = stored.get(key) {
                            meta.insert(key.into(), v.clone());
                        }
                    }
                }
                if stored
                    .get("routingMetadataVerified")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    && original.get("routingCheckedAt").is_none()
                {
                    for key in ["language", "originCountries", "genreIds"] {
                        if let Some(v) = stored.get(key) {
                            meta.insert(key.into(), v.clone());
                        }
                    }
                }
            }
            if stored.get("nativeMigration").is_some_and(|v| !v.is_null()) {
                for key in ["nativeMigration", "nativeSource", "cover"] {
                    meta.insert(key.into(), stored.get(key).cloned().unwrap_or(Value::Null));
                }
                meta.insert(
                    "requiresMature".into(),
                    json!(
                        stored
                            .get("requiresMature")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                            || meta
                                .get("requiresMature")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                    ),
                );
            }
            for key in [
                "seriesRef",
                "seriesPosition",
                "wantedEdition",
                "editions",
                "nativeSource",
                "requiresMature",
                "sourceMaturity",
                "sourceMaturityProvider",
            ] {
                if meta.get(key).is_none_or(Value::is_null) {
                    if let Some(v) = stored.get(key).filter(|v| !v.is_null()) {
                        meta.insert(key.into(), v.clone());
                    }
                }
            }
            if ["movie", "tv", "anime"].contains(&kind.as_str())
                && stored
                    .get("usRatingChecked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                && !meta
                    .get("usRatingChecked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                for key in [
                    "certification",
                    "usRatings",
                    "usRatingChecked",
                    "usRatingCheckedAt",
                    "destination",
                ] {
                    if let Some(v) = stored.get(key) {
                        meta.insert(key.into(), v.clone());
                    }
                }
            }
        }
        if provider == "tmdb"
            && ["movie", "tv", "anime"].contains(&kind.as_str())
            && matches!(
                meta.get("destination").and_then(Value::as_str),
                Some("Asian Movies" | "Asian TV")
            )
        {
            let mut item = Value::Object(meta.clone());
            item["kind"] = json!(kind);
            meta.insert(
                "destination".into(),
                json!(crate::catalog_tags::video_destination(&item)),
            );
        }
        self.db.execute("INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,?,?,?,?) ON CONFLICT(kind,provider,provider_id) DO UPDATE SET title=excluded.title,metadata=excluded.metadata WHERE catalog.title<>excluded.title OR catalog.metadata<>excluded.metadata", params![kind,provider,provider_id,title,Value::Object(meta).to_string()]).map_err(internal)?;
        let id = self
            .db
            .query_row(
                "SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
                params![kind, provider, provider_id],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if commit_change && !self.db.is_autocommit() { /* caller owns the active transaction */ }
        Ok(id)
    }

    pub fn collection(
        &self,
        title: &str,
        members: &[i64],
        expected_count: Option<i64>,
        source_complete: bool,
    ) -> Result<i64, LibraryError> {
        if title.trim().is_empty() {
            return Err(invalid("A collection title is required"));
        }
        if members.iter().collect::<HashSet<_>>().len() != members.len() {
            return Err(invalid("A collection cannot contain the same item twice"));
        }
        if expected_count.is_some_and(|n| n < members.len() as i64) {
            return Err(invalid(
                "Known total cannot be smaller than cataloged membership",
            ));
        }
        if source_complete && expected_count != Some(members.len() as i64) {
            return Err(invalid("A complete catalog requires every expected member"));
        }
        begin(self.db)?;
        let result = (|| {
            self.db
                .execute(
                    "INSERT INTO collection(title,expected_count,source_complete) VALUES(?,?,?)",
                    params![title, expected_count, source_complete as i64],
                )
                .map_err(internal)?;
            let id = self.db.last_insert_rowid();
            for (position, member) in members.iter().enumerate() {
                self.db
                    .execute(
                        "INSERT INTO collection_member VALUES(?,?,?)",
                        params![id, member, position as i64],
                    )
                    .map_err(internal)?;
            }
            commit(self.db)?;
            Ok(id)
        })();
        if result.is_err() {
            rollback(self.db);
        }
        result
    }

    pub fn request(
        &self,
        principal: &Principal,
        catalog_id: i64,
        variant: &str,
        edition: &str,
        video_options: Option<&Value>,
        chapter_selection: Option<&Value>,
    ) -> Result<i64, LibraryError> {
        self.request_with_options(
            principal,
            catalog_id,
            variant,
            edition,
            video_options,
            chapter_selection,
        )
    }

    /// Create a request with per-add options (root folder, quality profile,
    /// monitor policy, tags and metadata-profile gate). `options` may include
    /// both the legacy video keys and the new add-flow keys.
    pub fn request_with_options(
        &self,
        principal: &Principal,
        catalog_id: i64,
        variant: &str,
        edition: &str,
        options: Option<&Value>,
        chapter_selection: Option<&Value>,
    ) -> Result<i64, LibraryError> {
        let video_options = options.filter(|value| {
            value.as_object().is_some_and(|object| {
                ["variant", "profileId", "folderId", "edition"]
                    .iter()
                    .any(|key| object.contains_key(*key))
            })
        });
        if !principal.can_request && !principal.is_admin {
            return Err(forbidden("Requests are disabled for this account"));
        }
        if !["standard", "4k"].contains(&variant) {
            return Err(invalid("Choose HD or 4K."));
        }
        if !crate::video_editions::EDITIONS
            .iter()
            .any(|(key, _)| key == &edition)
        {
            return Err(invalid("Choose a supported movie edition."));
        }
        let kind: Option<String> = self
            .db
            .query_row("SELECT kind FROM catalog WHERE id=?", [catalog_id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(internal)?;
        if edition != "any" && (!principal.is_admin || kind.as_deref() != Some("movie")) {
            return Err(forbidden(
                "Only administrators can request a specific movie edition.",
            ));
        }
        if variant == "4k" && !matches!(kind.as_deref(), Some("movie" | "tv" | "anime")) {
            return Err(invalid("4K variants require a video title."));
        }
        begin(self.db)?;
        let result = (|| {
            let actor = self.request_actor(principal)?;
            let user = actor.user();
            request_policy::check_actor_content(self.db, &user, &[catalog_id])
                .map_err(policy_error)?;
            // Build the normalized item used by the metadata-profile gate.
            let (catalog_kind, title, provider, provider_id, raw_metadata): (String, String, String, String, String) = self
                .db
                .query_row(
                    "SELECT kind,title,provider,provider_id,metadata FROM catalog WHERE id=?",
                    [catalog_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .map_err(internal)?;
            let mut item = parse_json(&raw_metadata)?;
            if let Some(object) = item.as_object_mut() {
                object.entry("kind").or_insert_with(|| json!(catalog_kind.clone()));
                object.entry("title").or_insert_with(|| json!(title.clone()));
                object.entry("provider").or_insert_with(|| json!(provider.clone()));
                object.entry("providerId").or_insert_with(|| json!(provider_id.clone()));
            }
            let prepared_add = match options {
                Some(value) if value.as_object().is_some_and(|object| !object.is_empty()) => Some(
                    crate::request_add_options::prepare(self.db, &user, &catalog_kind, &item, value)
                        .map_err(|e| match e {
                            crate::request_add_options::AddOptionsError::Forbidden(m) => forbidden(m),
                            crate::request_add_options::AddOptionsError::Invalid(m) => invalid(m),
                            crate::request_add_options::AddOptionsError::Internal(m) => internal(m),
                        })?,
                ),
                _ => None,
            };
            let existing: Option<i64> = self.db.query_row("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?", params![actor.id,catalog_id,variant,edition], |r| r.get(0)).optional().map_err(internal)?;
            let pending =
                request_policy::reserve(self.db, &user, &[catalog_id], variant, edition, false)
                    .map_err(policy_error)?;
            self.db.execute("INSERT INTO request(owner_id,catalog_id,created_at,variant,edition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING", params![actor.id,catalog_id,now(),variant,edition]).map_err(internal)?;
            if existing.is_none() {
                crate::analytics::record(self.db, "request_create");
            }
            let id = self.db.query_row("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?", params![actor.id,catalog_id,variant,edition], |r| r.get(0)).map_err(internal)?;
            if let Some(video_options) = video_options.filter(|_| matches!(catalog_kind.as_str(), "movie" | "tv" | "anime")) {
                let body = video_options.as_object().map(|object| {
                    let mut filtered = serde_json::Map::new();
                    for key in ["variant", "profileId", "folderId", "edition"] {
                        if let Some(value) = object.get(key) {
                            filtered.insert(key.to_string(), value.clone());
                        }
                    }
                    Value::Object(filtered)
                });
                let body = body.unwrap_or_else(|| json!({}));
                if !body.as_object().is_some_and(|object| object.is_empty()) {
                    crate::request_options::RequestOptions::new(self.db)
                        .map_err(|e| internal(e.message()))?
                        .initial(
                            &user,
                            id,
                            catalog_id,
                            variant,
                            edition,
                            &body,
                            existing.is_some(),
                        )
                        .map_err(|e| match e {
                            crate::request_options::RequestOptionsError::Forbidden(m) => forbidden(m),
                            crate::request_options::RequestOptionsError::Invalid(m) => invalid(m),
                            crate::request_options::RequestOptionsError::Internal(m) => internal(m),
                        })?;
                }
            }
            if let Some(prepared) = prepared_add {
                crate::request_add_options::apply(self.db, id, catalog_id, &prepared)
                    .map_err(|e| match e {
                        crate::request_add_options::AddOptionsError::Forbidden(m) => forbidden(m),
                        crate::request_add_options::AddOptionsError::Invalid(m) => invalid(m),
                        crate::request_add_options::AddOptionsError::Internal(m) => internal(m),
                    })?;
            }
            if let Some(selection) = chapter_selection {
                let raw: String = self
                    .db
                    .query_row(
                        "SELECT metadata FROM catalog WHERE id=?",
                        [catalog_id],
                        |r| r.get(0),
                    )
                    .map_err(internal)?;
                chapter_scope::save(
                    self.db,
                    id,
                    &parse_json(&raw)?,
                    selection,
                    existing.is_some(),
                )
                .map_err(invalid)?;
            }
            request_policy::register(self.db, id, pending).map_err(policy_error)?;
            commit(self.db)?;
            Ok(id)
        })();
        if result.is_err() {
            rollback(self.db);
        }
        result
    }

    pub fn request_collection(
        &self,
        principal: &Principal,
        collection_id: i64,
    ) -> Result<Vec<i64>, LibraryError> {
        if !principal.can_request && !principal.is_admin {
            return Err(forbidden("Requests are disabled for this account"));
        }
        let collection: Option<i64> = self
            .db
            .query_row(
                "SELECT source_complete FROM collection WHERE id=?",
                [collection_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        let Some(complete) = collection else {
            return Err(invalid("Unknown collection"));
        };
        if complete == 0 {
            return Err(invalid(
                "Full-series requests require a complete catalog; partial availability must be explicit",
            ));
        }
        let mut stmt = self
            .db
            .prepare(
                "SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position",
            )
            .map_err(internal)?;
        let members: Vec<i64> = stmt
            .query_map([collection_id], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        begin(self.db)?;
        let result = (|| {
            let actor = self.request_actor(principal)?;
            let user = actor.user();
            request_policy::check_actor_content(self.db, &user, &members).map_err(policy_error)?;
            let pending =
                request_policy::reserve(self.db, &user, &members, "standard", "any", false)
                    .map_err(policy_error)?;
            let stamp = now();
            let mut ids = Vec::new();
            for member in &members {
                self.db.execute("INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?) ON CONFLICT DO NOTHING",params![actor.id,member,stamp]).map_err(internal)?;
                let id=self.db.query_row("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",params![actor.id,member],|r|r.get(0)).map_err(internal)?;
                request_policy::register(self.db, id, pending).map_err(policy_error)?;
                ids.push(id);
            }
            commit(self.db)?;
            Ok(ids)
        })();
        if result.is_err() {
            rollback(self.db);
        }
        result
    }

    pub fn requests(
        &self,
        principal: &Principal,
        owner_id: Option<i64>,
        kind: Option<&str>,
    ) -> Result<Vec<Value>, LibraryError> {
        let owner = owner_id.unwrap_or(principal.id);
        if owner != principal.id && !principal.is_admin {
            return Err(forbidden("You cannot view another account request history"));
        }
        if kind.is_some_and(|k| !KINDS.contains(&k)) {
            return Err(invalid("Unsupported media kind"));
        }
        let mut stmt=self.db.prepare("SELECT r.id,r.owner_id,r.created_at,r.variant,r.edition,c.kind,c.title,c.provider,c.provider_id FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.owner_id=? AND (? IS NULL OR c.kind=? OR EXISTS(SELECT 1 FROM json_each(c.metadata,'$.categories') WHERE value=?)) ORDER BY r.created_at DESC,r.id DESC").map_err(internal)?;
        let rows=stmt.query_map(params![owner,kind,kind,kind],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"owner_id":r.get::<_,i64>(1)?,"created_at":r.get::<_,String>(2)?,"variant":r.get::<_,String>(3)?,"edition":r.get::<_,String>(4)?,"kind":r.get::<_,String>(5)?,"title":r.get::<_,String>(6)?,"provider":r.get::<_,String>(7)?,"provider_id":r.get::<_,String>(8)?}))).map_err(internal)?;
        rows.collect::<Result<_, _>>().map_err(internal)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request_group(
        &self,
        principal: &Principal,
        root_catalog_id: i64,
        source_ref: &str,
        title: &str,
        members: &[i64],
        mut expected_count: Option<i64>,
        mut source_complete: bool,
        allow_partial: bool,
    ) -> Result<(i64, Vec<i64>), LibraryError> {
        if !principal.can_request && !principal.is_admin {
            return Err(forbidden("Requests are disabled for this account"));
        }
        if members.is_empty()
            || members.len() > 1000
            || members.iter().collect::<HashSet<_>>().len() != members.len()
        {
            return Err(invalid(
                "The collection needs unique catalog members (maximum 1000).",
            ));
        }
        if !source_complete && !allow_partial {
            return Err(invalid(
                "The catalog does not verify the full collection. Choose known titles explicitly instead.",
            ));
        }
        if source_complete && expected_count != Some(members.len() as i64) {
            return Err(invalid("The source count does not match the collection."));
        }
        if expected_count.is_some_and(|n| n < members.len() as i64) {
            expected_count = None;
        }
        begin(self.db)?;
        let result = (|| {
            let actor = self.request_actor(principal)?;
            let user = actor.user();
            request_policy::check_actor_content(self.db, &user, members).map_err(policy_error)?;
            let pending =
                request_policy::reserve(self.db, &user, members, "standard", "any", false)
                    .map_err(policy_error)?;
            let existing:Option<(i64,i64)>=self.db.query_row("SELECT id,collection_id FROM collection_request WHERE owner_id=? AND source_ref=?",params![actor.id,source_ref],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
            let (group, collection, all_members) = if let Some((group, collection)) = existing {
                let mut previous=self.db.prepare("SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position").map_err(internal)?.query_map([collection],|r|r.get(0)).map_err(internal)?.collect::<Result<Vec<i64>,_>>().map_err(internal)?;
                let mut all = members.to_vec();
                previous.retain(|id| !all.contains(id));
                all.extend(previous);
                if source_ref.ends_with(":selected") {
                    expected_count = Some(all.len() as i64);
                    source_complete = true;
                } else if all.len() != members.len() {
                    source_complete = false;
                }
                if let Some(n) = expected_count {
                    expected_count = Some(n.max(all.len() as i64));
                }
                self.db.execute("UPDATE collection SET title=?,expected_count=?,source_complete=? WHERE id=?",params![title,expected_count,source_complete as i64,collection]).map_err(internal)?;
                self.db
                    .execute(
                        "DELETE FROM collection_member WHERE collection_id=?",
                        [collection],
                    )
                    .map_err(internal)?;
                (group, collection, all)
            } else {
                self.db.execute("INSERT INTO collection(title,expected_count,source_complete) VALUES(?,?,?)",params![title,expected_count,source_complete as i64]).map_err(internal)?;
                let collection = self.db.last_insert_rowid();
                self.db.execute("INSERT INTO collection_request(owner_id,source_ref,root_catalog_id,collection_id) VALUES(?,?,?,?)",params![actor.id,source_ref,root_catalog_id,collection]).map_err(internal)?;
                (self.db.last_insert_rowid(), collection, members.to_vec())
            };
            for (position, id) in all_members.iter().enumerate() {
                self.db
                    .execute(
                        "INSERT INTO collection_member VALUES(?,?,?)",
                        params![collection, id, position as i64],
                    )
                    .map_err(internal)?;
            }
            let stamp = now();
            let mut ids = Vec::new();
            for id in &all_members {
                let prior=self.db.query_row("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",params![actor.id,id],|r|r.get::<_,i64>(0)).optional().map_err(internal)?;
                self.db.execute("INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?) ON CONFLICT(owner_id,catalog_id,variant,edition) DO NOTHING",params![actor.id,id,stamp]).map_err(internal)?;
                let request_id=self.db.query_row("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",params![actor.id,id],|r|r.get(0)).map_err(internal)?;
                request_policy::register(self.db, request_id, pending).map_err(policy_error)?;
                self.db.execute("INSERT INTO collection_request_member VALUES(?,?,?) ON CONFLICT DO NOTHING",params![group,request_id,prior.is_none() as i64]).map_err(internal)?;
                ids.push(request_id);
            }
            let root: Option<String> = self
                .db
                .query_row(
                    "SELECT kind FROM catalog WHERE id=?",
                    [root_catalog_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            if matches!(root.as_deref(), Some("book" | "audiobook"))
                && source_ref.split(':').count() == 3
                && (source_ref.starts_with("hardcover:series:")
                    || source_ref.starts_with("hardcover:author:"))
            {
                self.db
                    .execute(
                        "INSERT OR IGNORE INTO reading_collection_monitor(group_id) VALUES(?)",
                        [group],
                    )
                    .map_err(internal)?;
            }
            commit(self.db)?;
            Ok((group, ids))
        })();
        if result.is_err() {
            rollback(self.db);
        }
        result
    }

    pub fn delete_group(&self, principal: &Principal, identity: i64) -> Result<bool, LibraryError> {
        let row: Option<(i64, i64)> = self
            .db
            .query_row(
                "SELECT owner_id,collection_id FROM collection_request WHERE id=?",
                [identity],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((owner, collection)) = row else {
            return Ok(false);
        };
        if owner != principal.id && !principal.is_admin {
            return Err(forbidden("This collection belongs to another account"));
        }
        begin(self.db)?;
        let result = (|| {
            let tables: HashSet<String> = self
                .db
                .prepare("SELECT name FROM sqlite_master WHERE type='table'")
                .map_err(internal)?
                .query_map([], |r| r.get(0))
                .map_err(internal)?
                .collect::<Result<_, _>>()
                .map_err(internal)?;
            let members:Vec<(i64,i64)>=self.db.prepare("SELECT request_id,created_for_group FROM collection_request_member WHERE group_id=?").map_err(internal)?.query_map([identity],|r|Ok((r.get(0)?,r.get(1)?))).map_err(internal)?.collect::<Result<_,_>>().map_err(internal)?;
            for (request_id, created) in members {
                let shared=self.db.query_row("SELECT 1 FROM collection_request_member WHERE request_id=? AND group_id<>?",params![request_id,identity],|_|Ok(())).optional().map_err(internal)?.is_some();
                if created == 0 || shared {
                    continue;
                }
                if tables.contains("job_subscription") {
                    self.db
                        .execute(
                            "DELETE FROM job_subscription WHERE request_id=?",
                            [request_id],
                        )
                        .map_err(internal)?;
                }
                if tables.contains("request_state") {
                    self.db
                        .execute("DELETE FROM request_state WHERE request_id=?", [request_id])
                        .map_err(internal)?;
                }
                self.db
                    .execute("DELETE FROM request WHERE id=?", [request_id])
                    .map_err(internal)?;
            }
            self.db
                .execute(
                    "DELETE FROM collection_request_member WHERE group_id=?",
                    [identity],
                )
                .map_err(internal)?;
            self.db
                .execute("DELETE FROM collection_request WHERE id=?", [identity])
                .map_err(internal)?;
            self.db
                .execute(
                    "DELETE FROM collection_member WHERE collection_id=?",
                    [collection],
                )
                .map_err(internal)?;
            self.db
                .execute("DELETE FROM collection WHERE id=?", [collection])
                .map_err(internal)?;
            if tables.contains("job_subscription") && tables.contains("acquisition_job") {
                self.db.execute("UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)",[]).map_err(internal)?;
            }
            commit(self.db)?;
            Ok(true)
        })();
        if result.is_err() {
            rollback(self.db);
        }
        result
    }
}

pub fn merge_collection_groups(
    db: &Connection,
    target_id: i64,
    source_id: i64,
) -> Result<(), LibraryError> {
    let sources: Vec<(i64, String, i64)> = db
        .prepare("SELECT id,source_ref,collection_id FROM collection_request WHERE owner_id=?")
        .map_err(internal)?
        .query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    for (source, source_ref, source_collection) in sources {
        let target: Option<(i64, i64)> = db
            .query_row(
                "SELECT id,collection_id FROM collection_request WHERE owner_id=? AND source_ref=?",
                params![target_id, source_ref],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((target, target_collection)) = target else {
            db.execute(
                "UPDATE collection_request SET owner_id=? WHERE id=?",
                params![target_id, source],
            )
            .map_err(internal)?;
            continue;
        };
        db.execute("INSERT INTO collection_request_member SELECT ?,request_id,created_for_group FROM collection_request_member WHERE group_id=? ON CONFLICT(group_id,request_id) DO UPDATE SET created_for_group=min(created_for_group,excluded.created_for_group)",params![target,source]).map_err(internal)?;
        let list = |collection: i64| -> Result<Vec<i64>, LibraryError> {
            db.prepare(
                "SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position",
            )
            .map_err(internal)?
            .query_map([collection], |r| r.get(0))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)
        };
        let mut combined = list(target_collection)?;
        for id in list(source_collection)? {
            if !combined.contains(&id) {
                combined.push(id);
            }
        }
        db.execute(
            "DELETE FROM collection_member WHERE collection_id=?",
            [target_collection],
        )
        .map_err(internal)?;
        for (position, id) in combined.iter().enumerate() {
            db.execute(
                "INSERT INTO collection_member VALUES(?,?,?)",
                params![target_collection, id, position as i64],
            )
            .map_err(internal)?;
        }
        let counts: Vec<(Option<i64>, i64)> = db
            .prepare("SELECT expected_count,source_complete FROM collection WHERE id IN (?,?)")
            .map_err(internal)?
            .query_map(params![target_collection, source_collection], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        let expected = counts
            .iter()
            .filter_map(|r| r.0)
            .chain(std::iter::once(combined.len() as i64))
            .max()
            .unwrap_or(combined.len() as i64);
        let complete =
            (combined.len() as i64 == expected && counts.iter().all(|r| r.1 != 0)) as i64;
        db.execute(
            "UPDATE collection SET expected_count=?,source_complete=? WHERE id=?",
            params![expected, complete, target_collection],
        )
        .map_err(internal)?;
        db.execute(
            "DELETE FROM collection_request_member WHERE group_id=?",
            [source],
        )
        .map_err(internal)?;
        db.execute("DELETE FROM collection_request WHERE id=?", [source])
            .map_err(internal)?;
        db.execute(
            "DELETE FROM collection_member WHERE collection_id=?",
            [source_collection],
        )
        .map_err(internal)?;
        db.execute("DELETE FROM collection WHERE id=?", [source_collection])
            .map_err(internal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tempfile::tempdir;

    fn library() -> (Connection, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let conn = Connection::open(dir.path().join("library.sqlite3")).unwrap();
        Library::initialize(&conn).unwrap();
        (conn, dir)
    }
    fn member(id: i64) -> Principal {
        Principal::new(id, true, false).unwrap()
    }

    #[test]
    fn upgrades_legacy_request_schema_and_preserves_edition() {
        let dir = tempdir().unwrap();
        let conn = Connection::open(dir.path().join("legacy.sqlite3")).unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));
             INSERT INTO catalog VALUES(1,'movie','tmdb','1','Movie','{}');
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,created_at TEXT NOT NULL,variant TEXT NOT NULL DEFAULT 'standard',UNIQUE(owner_id,catalog_id,variant));
             INSERT INTO request VALUES(4,7,1,'stamp','standard');
             CREATE TABLE request_options(request_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             INSERT INTO request_options VALUES(4,'{\"edition\":\"extended\"}');",
        )
        .unwrap();
        Library::initialize(&conn).unwrap();
        let edition: String = conn
            .query_row("SELECT edition FROM request WHERE id=4", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(edition, "extended");
    }

    #[test]
    fn principal_catalog_and_metadata_preservation() {
        assert_eq!(Principal::new(0, true, false).unwrap_err().status(), 400);
        let (conn, _dir) = library();
        let lib = Library::new(&conn);
        let id=lib.catalog("movie","tmdb","1","First",Some(&json!({"cast":["A"],"routingMetadataVerified":true,"routingCheckedAt":1,"language":"ja"})),true).unwrap();
        assert_eq!(
            lib.catalog("movie", "tmdb", "1", "Renamed", Some(&json!({})), true)
                .unwrap(),
            id
        );
        let raw: String = conn
            .query_row("SELECT metadata FROM catalog WHERE id=?", [id], |r| {
                r.get(0)
            })
            .unwrap();
        let stored: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(stored["cast"], json!(["A"]));
        assert_eq!(stored["language"], "ja");
        assert!(matches!(
            lib.catalog("music", "x", "1", "Bad", None, true),
            Err(LibraryError::Invalid(_))
        ));
    }

    #[test]
    fn collections_requests_and_access_control() {
        let (conn, _dir) = library();
        let lib = Library::new(&conn);
        let a = lib
            .catalog("book", "openlibrary", "a", "A", None, true)
            .unwrap();
        let b = lib
            .catalog("book", "openlibrary", "b", "B", None, true)
            .unwrap();
        assert!(lib.collection("Set", &[a, a], Some(2), true).is_err());
        let collection = lib.collection("Set", &[a, b], Some(2), true).unwrap();
        let ids = lib.request_collection(&member(7), collection).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(lib.request_collection(&member(7), collection).unwrap(), ids);
        let own = lib.requests(&member(7), None, Some("book")).unwrap();
        assert_eq!(own.len(), 2);
        assert_eq!(own[0]["owner_id"], 7);
        assert_eq!(
            lib.requests(&member(8), Some(7), None)
                .unwrap_err()
                .status(),
            403
        );
    }

    #[test]
    fn groups_delete_and_merge_without_orphaning_shared_requests() {
        let (conn, _dir) = library();
        let lib = Library::new(&conn);
        let a = lib
            .catalog("book", "hardcover", "a", "A", None, true)
            .unwrap();
        let b = lib
            .catalog("book", "hardcover", "b", "B", None, true)
            .unwrap();
        let (group, requests) = lib
            .request_group(
                &member(1),
                a,
                "hardcover:series:1",
                "Series",
                &[a, b],
                Some(2),
                true,
                false,
            )
            .unwrap();
        assert_eq!(requests.len(), 2);
        assert!(lib.delete_group(&member(2), group).is_err());
        assert!(lib.delete_group(&member(1), group).unwrap());
        let count: i64 = conn
            .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let (source_group, _) = lib
            .request_group(
                &member(2),
                a,
                "hardcover:series:2",
                "Source",
                &[a],
                Some(1),
                true,
                false,
            )
            .unwrap();
        let (target_group, _) = lib
            .request_group(
                &member(1),
                a,
                "hardcover:series:2",
                "Target",
                &[b],
                Some(1),
                true,
                false,
            )
            .unwrap();
        merge_collection_groups(&conn, 1, 2).unwrap();
        let members:i64=conn.query_row("SELECT count(*) FROM collection_member m JOIN collection_request g ON g.collection_id=m.collection_id WHERE g.id=?",[target_group],|r|r.get(0)).unwrap();
        assert_eq!(members, 2);
        assert!(
            conn.query_row(
                "SELECT 1 FROM collection_request WHERE id=?",
                [source_group],
                |_| Ok(())
            )
            .is_err()
        );
    }
}
