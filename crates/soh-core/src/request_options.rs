//! Immutable request variants and approved per-request video routing.
//! Mirrors Python `request_options.py`.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::User;
use crate::profiles::{scan_only_folder, ProfileError, Profiles};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS request_options(\
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,\
 settings TEXT NOT NULL);";

#[derive(Debug, Clone, PartialEq)]
pub enum RequestOptionsError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl RequestOptionsError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(message) | Self::Invalid(message) | Self::Internal(message) => message,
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

fn internal(error: impl std::fmt::Display) -> RequestOptionsError {
    RequestOptionsError::Internal(error.to_string())
}

fn profile_error(error: ProfileError) -> RequestOptionsError {
    match error {
        ProfileError::Forbidden(message) => RequestOptionsError::Forbidden(message),
        ProfileError::Invalid(message) => RequestOptionsError::Invalid(message),
        ProfileError::Internal(message) => RequestOptionsError::Internal(message),
    }
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap(),
                        canonical_json(&object[key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => serde_json::to_string(other).unwrap(),
    }
}

fn body_truthy(body: &Value) -> bool {
    match body {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

pub struct RequestOptions<'a> {
    pub db: &'a Connection,
}

impl<'a> RequestOptions<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, RequestOptionsError> {
        db.execute_batch(SCHEMA).map_err(internal)?;
        Ok(Self { db })
    }

    pub fn get(&self, request_id: i64) -> Result<Value, RequestOptionsError> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT settings FROM request_options WHERE request_id=?",
                params![request_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)?;
        if let Some(raw) = raw {
            return serde_json::from_str(&raw).map_err(internal);
        }
        let mut columns = self
            .db
            .prepare("PRAGMA table_info(request)")
            .map_err(internal)?;
        let columns: Vec<String> = columns
            .query_map([], |row| row.get(1))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        let selection: Option<(String, String)> = if columns.iter().any(|name| name == "edition") {
            self.db
                .query_row(
                    "SELECT variant,edition FROM request WHERE id=?",
                    params![request_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(internal)?
        } else {
            None
        };
        let mut value = Map::new();
        value.insert(
            "variant".to_string(),
            json!(selection
                .as_ref()
                .map(|row| row.0.as_str())
                .unwrap_or("standard")),
        );
        value.insert("profileId".to_string(), Value::Null);
        value.insert("folderId".to_string(), Value::Null);
        if let Some((_, edition)) = selection.filter(|row| row.1 != "any") {
            value.insert("edition".to_string(), json!(edition));
        }
        Ok(Value::Object(value))
    }

    pub fn snapshot(&self, request_id: i64) -> Result<Option<Value>, RequestOptionsError> {
        let value = self.get(request_id)?;
        let stored = self
            .db
            .query_row(
                "SELECT 1 FROM request_options WHERE request_id=?",
                params![request_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if value.get("variant").and_then(Value::as_str) == Some("4k")
            || value.get("edition").is_some()
            || stored
        {
            Ok(Some(value))
        } else {
            Ok(None)
        }
    }

    pub fn fingerprint(&self, request_id: i64) -> Result<String, RequestOptionsError> {
        let Some(value) = self.snapshot(request_id)? else {
            return Ok(String::new());
        };
        let mut hasher = Sha256::new();
        hasher.update(canonical_json(&value).as_bytes());
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    pub fn scope(&self, request_id: i64, scope: &str) -> Result<String, RequestOptionsError> {
        let fingerprint = self.fingerprint(request_id)?;
        if fingerprint.is_empty() {
            Ok(scope.to_string())
        } else {
            Ok(format!("{scope}|video:{fingerprint}"))
        }
    }

    pub fn choices(&self, catalog_id: i64) -> Result<Value, RequestOptionsError> {
        let kind: Option<String> = self
            .db
            .query_row(
                "SELECT kind FROM catalog WHERE id=?",
                params![catalog_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)?;
        let Some(kind) = kind.filter(|kind| ["movie", "tv", "anime"].contains(&kind.as_str()))
        else {
            return Err(RequestOptionsError::Invalid(
                "Choose a video title.".to_string(),
            ));
        };
        let profiles = Profiles::new(self.db).map_err(profile_error)?;
        let profile_values: Vec<Value> = profiles
            .all()
            .map_err(profile_error)?
            .into_iter()
            .filter(|profile| {
                profile["mediaTypes"].as_array().is_some_and(|types| {
                    types
                        .iter()
                        .any(|value| value.as_str() == Some(kind.as_str()))
                })
            })
            .map(|profile| json!({"id":profile["id"],"name":profile["name"]}))
            .collect();
        let folder_values: Vec<Value> = profiles
            .folders()
            .map_err(profile_error)?
            .into_iter()
            .filter(|folder| {
                folder.get("kind").and_then(Value::as_str) == Some(kind.as_str())
                    && folder.get("scanOnly") != Some(&Value::Bool(true))
            })
            .map(|folder| json!({"id":folder["id"],"name":folder["name"]}))
            .collect();
        let editions: Vec<Value> = if kind == "movie" {
            crate::video_editions::EDITIONS
                .iter()
                .map(|(id, name)| json!({"id":id,"name":name}))
                .collect()
        } else {
            Vec::new()
        };
        Ok(json!({
            "variants":[{"id":"standard","name":"HD"},{"id":"4k","name":"4K"}],
            "editions": editions,
            "profiles": profile_values,
            "folders": folder_values
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn initial(
        &self,
        principal: &User,
        request_id: i64,
        catalog_id: i64,
        variant: &str,
        edition: &str,
        body: &Value,
        existing: bool,
    ) -> Result<(), RequestOptionsError> {
        let kind: String = self
            .db
            .query_row(
                "SELECT kind FROM catalog WHERE id=?",
                params![catalog_id],
                |row| row.get(0),
            )
            .map_err(internal)?;
        if !["movie", "tv", "anime"].contains(&kind.as_str()) {
            return Err(RequestOptionsError::Invalid(
                "Request options apply to video titles.".to_string(),
            ));
        }
        if body_truthy(body) && !principal.is_admin {
            return Err(RequestOptionsError::Forbidden(
                "Only administrators can choose advanced request options.".to_string(),
            ));
        }
        let profile_id = body.get("profileId").cloned().unwrap_or(Value::Null);
        let folder_id = body.get("folderId").cloned().unwrap_or(Value::Null);
        let mut value = json!({"variant":variant,"profileId":profile_id,"folderId":folder_id});
        if edition != "any" {
            value["edition"] = json!(edition);
        }
        if existing {
            if self.get(request_id)? != value {
                return Err(RequestOptionsError::Invalid(
                    "There is already a request for this quality and cut. Edit it under Requests."
                        .to_string(),
                ));
            }
            return Ok(());
        }
        if !profile_id.is_null() {
            let profile: Option<String> = self
                .db
                .query_row(
                    "SELECT media_types FROM quality_profile WHERE id=?",
                    params![profile_id.as_i64()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            let approved = profile
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| value.as_array().cloned())
                .is_some_and(|types| {
                    types
                        .iter()
                        .any(|value| value.as_str() == Some(kind.as_str()))
                });
            if !approved {
                return Err(RequestOptionsError::Invalid(
                    "Choose an approved quality profile.".to_string(),
                ));
            }
        }
        if !folder_id.is_null() {
            let id = folder_id.as_i64().unwrap_or(0);
            let folder: Option<String> = self
                .db
                .query_row(
                    "SELECT kind FROM library_folder WHERE id=?",
                    params![id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            if folder.as_deref() != Some(kind.as_str())
                || scan_only_folder(self.db, id).map_err(profile_error)?
            {
                return Err(RequestOptionsError::Invalid(
                    "Choose an import-enabled library folder.".to_string(),
                ));
            }
        }
        self.db
            .execute(
                "INSERT INTO request_options VALUES(?,?)",
                params![request_id, serde_json::to_string(&value).unwrap()],
            )
            .map_err(internal)?;
        Ok(())
    }

    fn has_gather_user(&self) -> Result<bool, RequestOptionsError> {
        Ok(self
            .db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name='gather_user'",
                [],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some())
    }

    fn authorized(&self, principal: &User, owner: i64) -> Result<bool, RequestOptionsError> {
        if self.has_gather_user()? {
            let user: Option<(i64, Option<i64>, i64, i64)> = self
                .db
                .query_row(
                    "SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?",
                    params![principal.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(internal)?;
            let Some((disabled, merged, can_request, is_admin)) = user else {
                return Ok(false);
            };
            if disabled != 0 || merged.is_some() {
                return Ok(false);
            }
            if owner == principal.id {
                return Ok(can_request != 0 || is_admin != 0);
            }
        } else if owner == principal.id {
            return Ok(principal.can_request || principal.is_admin);
        }
        let capabilities = crate::auth::capabilities(self.db, principal).map_err(internal)?;
        Ok(capabilities
            .get("requests.manage")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    fn advanced_allowed(
        &self,
        principal: &User,
        body: &Map<String, Value>,
    ) -> Result<bool, RequestOptionsError> {
        if !["profileId", "folderId", "edition"]
            .iter()
            .any(|key| body.contains_key(*key))
        {
            return Ok(true);
        }
        if self.has_gather_user()? {
            let user: Option<(i64, i64, Option<i64>)> = self
                .db
                .query_row(
                    "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                    params![principal.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            return Ok(matches!(user, Some((admin, 0, None)) if admin != 0));
        }
        Ok(principal.is_admin)
    }

    pub fn save(
        &self,
        principal: &User,
        request_id: i64,
        body: &Value,
    ) -> Result<Value, RequestOptionsError> {
        let row: Option<(i64, String, String)> = self
            .db
            .query_row(
                "SELECT r.owner_id,r.variant,c.kind FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id=?",
                params![request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((owner, request_variant, kind)) = row else {
            return Err(RequestOptionsError::Invalid(
                "Choose an existing request.".to_string(),
            ));
        };
        if !self.authorized(principal, owner)? {
            return Err(RequestOptionsError::Forbidden(
                "This request belongs to another account or access was revoked.".to_string(),
            ));
        }
        if !["movie", "tv", "anime"].contains(&kind.as_str()) {
            return Err(RequestOptionsError::Invalid(
                "Request options apply to video titles.".to_string(),
            ));
        }
        let Some(body) = body.as_object().filter(|body| {
            body.keys()
                .all(|key| ["variant", "profileId", "folderId", "edition"].contains(&key.as_str()))
        }) else {
            return Err(RequestOptionsError::Invalid(
                "Choose supported request options.".to_string(),
            ));
        };
        let previous = self.get(request_id)?;
        let variant = body
            .get("variant")
            .cloned()
            .unwrap_or_else(|| json!(request_variant));
        let profile_id = body
            .get("profileId")
            .cloned()
            .unwrap_or_else(|| previous.get("profileId").cloned().unwrap_or(Value::Null));
        let folder_id = body
            .get("folderId")
            .cloned()
            .unwrap_or_else(|| previous.get("folderId").cloned().unwrap_or(Value::Null));
        let edition = body
            .get("edition")
            .cloned()
            .or_else(|| previous.get("edition").cloned())
            .unwrap_or_else(|| json!("any"));
        let valid_edition = edition.as_str().is_some_and(|edition| {
            crate::video_editions::EDITIONS
                .iter()
                .any(|(key, _)| *key == edition)
                && (kind == "movie" || edition == "any")
        });
        if !valid_edition {
            return Err(RequestOptionsError::Invalid(
                "Choose a supported movie edition.".to_string(),
            ));
        }
        let mut value = json!({"variant":variant,"profileId":profile_id,"folderId":folder_id});
        if edition != "any" {
            value["edition"] = edition.clone();
        }
        if !self.advanced_allowed(principal, body)? {
            return Err(RequestOptionsError::Forbidden(
                "Only administrators can change request profiles or library folders.".to_string(),
            ));
        }
        if value["variant"].as_str() != Some(request_variant.as_str()) {
            return Err(RequestOptionsError::Invalid(
                "Create a separate request to select another video variant.".to_string(),
            ));
        }
        if [&profile_id, &folder_id]
            .iter()
            .any(|value| !value.is_null() && value.as_i64().is_none_or(|number| number < 1))
        {
            return Err(RequestOptionsError::Invalid(
                "Choose an approved profile and folder.".to_string(),
            ));
        }
        let profiles = Profiles::new(self.db).map_err(profile_error)?;
        if let Some(id) = profile_id.as_i64() {
            profiles.validate(&kind, Some(id)).map_err(profile_error)?;
        }
        if let Some(id) = folder_id.as_i64() {
            let folder: Option<String> = self
                .db
                .query_row(
                    "SELECT kind FROM library_folder WHERE id=?",
                    params![id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            if folder.as_deref() != Some(kind.as_str())
                || scan_only_folder(self.db, id).map_err(profile_error)?
            {
                return Err(RequestOptionsError::Invalid(
                    "Choose an import-enabled folder for this video category.".to_string(),
                ));
            }
        }
        let own_transaction = self.db.is_autocommit();
        if own_transaction {
            self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        }
        let result = (|| -> Result<Value, RequestOptionsError> {
            let current: Option<(i64, String)> = self
                .db
                .query_row(
                    "SELECT owner_id,variant FROM request WHERE id=?",
                    params![request_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            if !matches!(current, Some((current_owner, ref current_variant)) if current_variant == &request_variant && self.authorized(principal, current_owner)?)
                || !self.advanced_allowed(principal, body)?
            {
                return Err(RequestOptionsError::Forbidden(
                    "Current account permissions prevent changing this request.".to_string(),
                ));
            }
            let latest = self.get(request_id)?;
            if latest != previous {
                return Err(RequestOptionsError::Invalid(
                    "Request options changed. Refresh before saving again.".to_string(),
                ));
            }
            let catalog_id: i64 = self
                .db
                .query_row(
                    "SELECT catalog_id FROM request WHERE id=?",
                    params![request_id],
                    |row| row.get(0),
                )
                .map_err(internal)?;
            crate::request_policy::check_actor_content(self.db, principal, &[catalog_id]).map_err(
                |error| match error {
                    crate::request_policy::RpError::Forbidden(message) => {
                        RequestOptionsError::Forbidden(message)
                    }
                    crate::request_policy::RpError::Invalid(message) => {
                        RequestOptionsError::Invalid(message)
                    }
                    crate::request_policy::RpError::Internal(message) => {
                        RequestOptionsError::Internal(message)
                    }
                },
            )?;
            if let Some(id) = profile_id.as_i64() {
                let profile: Option<String> = self
                    .db
                    .query_row(
                        "SELECT media_types FROM quality_profile WHERE id=?",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(internal)?;
                let valid = profile
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .and_then(|value| value.as_array().cloned())
                    .is_some_and(|types| {
                        types
                            .iter()
                            .any(|value| value.as_str() == Some(kind.as_str()))
                    });
                if !valid {
                    return Err(RequestOptionsError::Invalid(
                        "The selected profile changed. Refresh before saving.".to_string(),
                    ));
                }
            }
            if let Some(id) = folder_id.as_i64() {
                let folder: Option<String> = self
                    .db
                    .query_row(
                        "SELECT kind FROM library_folder WHERE id=?",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(internal)?;
                if folder.as_deref() != Some(kind.as_str())
                    || scan_only_folder(self.db, id).map_err(profile_error)?
                {
                    return Err(RequestOptionsError::Invalid(
                        "The selected folder changed. Refresh before saving.".to_string(),
                    ));
                }
            }
            let started = self
                .db
                .query_row(
                    "SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
                     WHERE s.request_id=? AND j.detached=0 AND (j.client_id IS NOT NULL OR \
                     j.state IN ('available','submitting','uncertain','downloading','importing'))",
                    params![request_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?
                .is_some();
            if started {
                return Err(RequestOptionsError::Invalid(
                    "Options cannot change after a download starts or a copy is available. Use a separate variant request."
                        .to_string(),
                ));
            }
            let edition_text = edition.as_str().unwrap();
            let latest_edition = latest
                .get("edition")
                .and_then(Value::as_str)
                .unwrap_or("any");
            if edition_text != latest_edition {
                let duplicate = self
                    .db
                    .query_row(
                        "SELECT 1 FROM request candidate JOIN request original \
                         ON candidate.owner_id=original.owner_id AND candidate.catalog_id=original.catalog_id \
                         AND candidate.variant=original.variant WHERE original.id=? AND candidate.edition=?",
                        params![request_id, edition_text],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(internal)?
                    .is_some();
                if duplicate {
                    return Err(RequestOptionsError::Invalid(
                        "There is already a request for this quality and movie cut.".to_string(),
                    ));
                }
                self.db
                    .execute(
                        "UPDATE request SET edition=? WHERE id=?",
                        params![edition_text, request_id],
                    )
                    .map_err(internal)?;
            }
            self.db
                .execute(
                    "INSERT INTO request_options VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET settings=excluded.settings",
                    params![request_id, serde_json::to_string(&value).unwrap()],
                )
                .map_err(internal)?;
            self.db
                .execute(
                    "DELETE FROM job_subscription WHERE request_id=?",
                    params![request_id],
                )
                .map_err(internal)?;
            self.db
                .execute(
                    "UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)",
                    [],
                )
                .map_err(internal)?;
            Ok(value)
        })();
        if own_transaction {
            match &result {
                Ok(_) => self.db.execute_batch("COMMIT").map_err(internal)?,
                Err(_) => {
                    let _ = self.db.execute_batch("ROLLBACK");
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use serde_json::json;

    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: "u".into(),
            display_name: "U".into(),
            is_admin: admin,
            can_request: true,
        }
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=OFF;\
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,metadata TEXT);\
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT);\
             CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER,can_request INTEGER);\
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT UNIQUE,name TEXT,description TEXT,media_types TEXT,definition TEXT);\
             CREATE TABLE profile_default(kind TEXT PRIMARY KEY,profile_id INTEGER);\
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT,profile_id INTEGER,routing_tags TEXT DEFAULT '[]');\
             CREATE TABLE library_scan_only(folder_id INTEGER PRIMARY KEY);\
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,detached INTEGER DEFAULT 0,client_id INTEGER,state TEXT);\
             CREATE TABLE job_subscription(job_id INTEGER,request_id INTEGER);\
             CREATE TABLE blocked_title(ref TEXT,catalog_id INTEGER);\
             CREATE TABLE media_retirement(ref TEXT);\
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT);\
             INSERT INTO gather_user VALUES(1,1,0,NULL,1),(2,0,0,NULL,1),(3,0,0,NULL,1);\
             INSERT INTO catalog VALUES(10,'movie','tmdb','10','{}'),(11,'tv','tmdb','11','{}'),(12,'book','open','12','{}');\
             INSERT INTO request VALUES(20,2,10,'standard','any'),(21,2,10,'4k','extended');\
             INSERT INTO quality_profile VALUES(50,'custom:movie','Movie','d','[\"movie\"]','{}');\
             INSERT INTO library_folder VALUES(60,'Movies','/movies','movie',50,'[]');",
        ).unwrap();
        db
    }

    #[test]
    fn defaults_snapshots_fingerprints_and_scopes() {
        let db = db();
        let options = RequestOptions::new(&db).unwrap();
        assert_eq!(
            options.get(20).unwrap(),
            json!({"variant":"standard","profileId":null,"folderId":null})
        );
        assert_eq!(options.snapshot(20).unwrap(), None);
        let special = options.get(21).unwrap();
        assert_eq!(special["edition"], "extended");
        let fingerprint = options.fingerprint(21).unwrap();
        assert_eq!(fingerprint.len(), 64);
        assert_eq!(
            options.scope(21, "base").unwrap(),
            format!("base|video:{fingerprint}")
        );
        assert_eq!(options.scope(20, "base").unwrap(), "base");
    }

    #[test]
    fn choices_filter_profiles_and_import_folders() {
        let db = db();
        db.execute("INSERT INTO library_scan_only VALUES(60)", [])
            .unwrap();
        let options = RequestOptions::new(&db).unwrap();
        let choices = options.choices(10).unwrap();
        assert_eq!(choices["variants"].as_array().unwrap().len(), 2);
        assert_eq!(choices["editions"].as_array().unwrap().len(), crate::video_editions::EDITIONS.len());
        assert!(choices["editions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "encore" && e["name"] == "Encore"));
        assert!(choices["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == 50));
        assert!(!choices["folders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["id"] == 60));
        assert_eq!(
            options.choices(12).unwrap_err().message(),
            "Choose a video title."
        );
    }

    #[test]
    fn initial_validates_admin_routing_and_duplicate_options() {
        let db = db();
        let options = RequestOptions::new(&db).unwrap();
        let body = json!({"profileId":50,"folderId":60});
        assert_eq!(
            options
                .initial(&user(2, false), 20, 10, "standard", "any", &body, false)
                .unwrap_err()
                .message(),
            "Only administrators can choose advanced request options."
        );
        options
            .initial(
                &user(1, true),
                20,
                10,
                "standard",
                "theatrical",
                &body,
                false,
            )
            .unwrap();
        assert_eq!(options.get(20).unwrap()["edition"], "theatrical");
        options
            .initial(
                &user(1, true),
                20,
                10,
                "standard",
                "theatrical",
                &body,
                true,
            )
            .unwrap();
        assert_eq!(
            options
                .initial(&user(1, true), 20, 10, "standard", "extended", &body, true)
                .unwrap_err()
                .message(),
            "There is already a request for this quality and cut. Edit it under Requests."
        );
    }

    #[test]
    fn save_enforces_owner_admin_fields_variant_and_started_download() {
        let db = db();
        let options = RequestOptions::new(&db).unwrap();
        let saved = options
            .save(&user(2, false), 20, &json!({"variant":"standard"}))
            .unwrap();
        assert_eq!(
            saved,
            json!({"variant":"standard","profileId":null,"folderId":null})
        );
        assert!(matches!(
            options.save(&user(3, false), 20, &json!({})).unwrap_err(),
            RequestOptionsError::Forbidden(_)
        ));
        assert_eq!(
            options
                .save(&user(2, false), 20, &json!({"bad":1}))
                .unwrap_err()
                .message(),
            "Choose supported request options."
        );
        assert_eq!(
            options
                .save(&user(2, false), 20, &json!({"variant":"4k"}))
                .unwrap_err()
                .message(),
            "Create a separate request to select another video variant."
        );
        assert!(matches!(
            options
                .save(&user(2, false), 20, &json!({"folderId":60}))
                .unwrap_err(),
            RequestOptionsError::Forbidden(_)
        ));
        options
            .save(
                &user(1, true),
                20,
                &json!({"profileId":50,"folderId":60,"edition":"theatrical"}),
            )
            .unwrap();
        db.execute("INSERT INTO acquisition_job(id,catalog_id,unit_key,unit,detached,state) VALUES(1,10,'x','{}',0,'downloading')", []).unwrap();
        db.execute("INSERT INTO job_subscription VALUES(1,20)", [])
            .unwrap();
        assert_eq!(options.save(&user(1, true), 20, &json!({"edition":"extended"})).unwrap_err().message(), "Options cannot change after a download starts or a copy is available. Use a separate variant request.");
    }

    #[test]
    fn fingerprint_matches_python_compact_sorted_json() {
        let db = db();
        let options = RequestOptions::new(&db).unwrap();
        db.execute(
            "INSERT INTO request_options VALUES(20,?)",
            params![r#"{"variant":"standard","profileId":50,"folderId":60}"#],
        )
        .unwrap();
        assert_eq!(
            options.fingerprint(20).unwrap(),
            "6afa5c5a7643e801c59ee73e6cda4485d176bc4003135cd53f9b96c9eab298bc"
        );
    }
}
