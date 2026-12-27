//! Onboarding, guide, reviewed-match, and native cutover core services.
//!
//! Network access is deliberately excluded. Native-cutover callers provide a
//! `CutoverSource`; guide data is supplied as an immutable snapshot value.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use rand::RngCore;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::auth::User;
use crate::trash_import::{ImportPreview, TrashImportError};

const REVIEWED_IMPORT_MESSAGE: &str = "Importing a reviewed unmatched staging file.";
const INTERRUPTED_IMPORT_MESSAGE: &str =
    "Reviewed import interrupted. Check the library copy and preview again.";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum OnboardingError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    Internal(String),
}

impl OnboardingError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) => 409,
            Self::RateLimited(_) => 429,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::Conflict(v)
            | Self::RateLimited(v)
            | Self::Internal(v) => v,
        }
    }
}

fn invalid(value: impl Into<String>) -> OnboardingError {
    OnboardingError::Invalid(value.into())
}
fn internal(value: impl std::fmt::Display) -> OnboardingError {
    OnboardingError::Internal(value.to_string())
}
impl From<TrashImportError> for OnboardingError {
    fn from(value: TrashImportError) -> Self {
        match value {
            TrashImportError::Forbidden(v) => Self::Forbidden(v),
            TrashImportError::Invalid(v) => Self::Invalid(v),
            TrashImportError::Internal(v) => Self::Internal(v),
        }
    }
}

/// Validate an idle Wanted row against a reviewed staging-file suffix.
pub fn manual_match_candidate(job: &Value, suffix: &str) -> Result<bool, OnboardingError> {
    let row = job
        .as_object()
        .ok_or_else(|| invalid("Choose an available Wanted item."))?;
    let kind = row.get("kind").and_then(Value::as_str).unwrap_or("");
    let state = row.get("state").and_then(Value::as_str).unwrap_or("");
    let available = row.get("detached").and_then(Value::as_bool) == Some(false)
        && row.get("client_id").is_none_or(Value::is_null)
        && ["waiting", "failed", "blocked", "manual", "paused"].contains(&state)
        && !["queued", "searching", "retrying"].contains(&state)
        && !matches!(
            row.get("message").and_then(Value::as_str),
            Some("Downloading") | Some("Importing")
        );
    if !available {
        return Ok(false);
    }
    let extension = if suffix.starts_with('.') {
        suffix.to_ascii_lowercase()
    } else {
        format!(".{}", suffix.to_ascii_lowercase())
    };
    let unit = row.get("unit").and_then(Value::as_object);
    let compatible = match kind {
        "movie" => [".mkv", ".mp4", ".m4v", ".avi"].contains(&extension.as_str()),
        "tv" | "anime" => {
            [".mkv", ".mp4", ".m4v", ".avi"].contains(&extension.as_str())
                && unit
                    .and_then(|u| u.get("season"))
                    .and_then(Value::as_i64)
                    .is_some_and(|v| v >= 0)
                && unit
                    .and_then(|u| u.get("episode"))
                    .and_then(Value::as_i64)
                    .is_some_and(|v| v >= 1)
                && unit.is_some_and(|u| {
                    u.get("episodeEnd").is_none_or(Value::is_null) && !u.contains_key("_pack")
                })
        }
        "book" => [".epub", ".pdf"].contains(&extension.as_str()),
        "audiobook" => [".m4b", ".mp3", ".flac"].contains(&extension.as_str()),
        _ => false,
    };
    Ok(compatible)
}

pub fn claim_manual_match(
    db: &Connection,
    actor: i64,
    batch: &str,
    ordinal: i64,
    job: i64,
    now: i64,
) -> Result<(), OnboardingError> {
    if !Regex::new(r"^[a-f0-9]{32}$").unwrap().is_match(batch)
        || !(0..1000).contains(&ordinal)
        || job <= 0
    {
        return Err(invalid("Choose a file from a bulk import preview."));
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    let claimed = tx.execute("UPDATE bulk_import_batch SET state='executing',message=? WHERE id=? AND actor_id=? AND state='preview' AND expires_at>=?", params![REVIEWED_IMPORT_MESSAGE,batch,actor,now]).map_err(internal)?;
    if claimed != 1 {
        return Err(invalid(
            "This staging preview expired. Scan the folder again.",
        ));
    }
    let mapped = tx.execute("UPDATE bulk_import_item SET job_id=?,detail=? WHERE batch_id=? AND ordinal=? AND match_state IN ('unmatched','ambiguous')", params![job,REVIEWED_IMPORT_MESSAGE,batch,ordinal]).map_err(internal)?;
    if mapped != 1 {
        return Err(invalid(
            "The staged file is no longer eligible. Scan the folder again.",
        ));
    }
    tx.commit().map_err(internal)
}

pub fn complete_manual_match(
    db: &Connection,
    batch: &str,
    ordinal: i64,
) -> Result<(), OnboardingError> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    let item = tx.execute("UPDATE bulk_import_item SET match_state='imported',detail='Imported. The source file was kept.' WHERE batch_id=? AND ordinal=? AND detail=?", params![batch,ordinal,REVIEWED_IMPORT_MESSAGE]).map_err(internal)?;
    let parent = tx.execute("UPDATE bulk_import_batch SET state='complete',imported_count=1,message='Imported the reviewed match. The original staging file was kept.' WHERE id=? AND state='executing' AND message=?", params![batch,REVIEWED_IMPORT_MESSAGE]).map_err(internal)?;
    if item != 1 || parent != 1 {
        return Err(internal(
            "The import record changed. Verify the proposed library path before trying again.",
        ));
    }
    tx.commit().map_err(internal)
}

pub fn recover_manual_matches(
    db: &Connection,
    batch: Option<&str>,
) -> Result<usize, OnboardingError> {
    let mut sql = "SELECT b.id,i.job_id FROM bulk_import_batch b JOIN bulk_import_item i ON i.batch_id=b.id WHERE b.state='executing' AND b.message=? AND i.detail=?".to_string();
    if batch.is_some() {
        sql.push_str(" AND b.id=?");
    }
    let mut stmt = db.prepare(&sql).map_err(internal)?;
    let rows: Vec<(String, i64)> = if let Some(batch) = batch {
        stmt.query_map(
            params![REVIEWED_IMPORT_MESSAGE, REVIEWED_IMPORT_MESSAGE, batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?
    } else {
        stmt.query_map(
            params![REVIEWED_IMPORT_MESSAGE, REVIEWED_IMPORT_MESSAGE],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?
    };
    for (identity, job) in &rows {
        db.execute(
            "UPDATE acquisition_job SET message=? WHERE id=? AND state='manual' AND message=?",
            params![INTERRUPTED_IMPORT_MESSAGE, job, REVIEWED_IMPORT_MESSAGE],
        )
        .map_err(internal)?;
        db.execute("UPDATE bulk_import_batch SET state='failed',message='This reviewed import did not finish. No source files were removed.' WHERE id=?", [identity]).map_err(internal)?;
    }
    Ok(rows.len())
}

#[derive(Debug, Clone)]
pub struct GuideSnapshot {
    revision: String,
    files: Map<String, Value>,
}
impl GuideSnapshot {
    pub fn from_value(value: Value) -> Result<Self, OnboardingError> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("The installed guide snapshot is invalid."))?;
        let revision = object.get("revision").and_then(Value::as_str).unwrap_or("");
        if object.get("license").and_then(Value::as_str) != Some("MIT")
            || !Regex::new(r"^[a-f0-9]{40}$").unwrap().is_match(revision)
        {
            return Err(invalid("The installed guide snapshot is invalid."));
        }
        let files = object
            .get("files")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| invalid("The installed guide snapshot is invalid."))?;
        Ok(Self {
            revision: revision.into(),
            files,
        })
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    pub fn profiles(&self) -> Vec<(String, Value)> {
        let profile =
            Regex::new(r"^docs/json/(radarr|sonarr)/quality-profiles/[a-z0-9_-]+\.json$").unwrap();
        self.files
            .iter()
            .filter(|(path, value)| {
                profile.is_match(path)
                    && value.get("visible").and_then(Value::as_bool) != Some(false)
            })
            .map(|(p, v)| (p.clone(), v.clone()))
            .collect()
    }
    pub fn plan(
        &self,
        actor: &User,
        path: &str,
        revision: &str,
        max_size_gb: Option<f64>,
        scores: Option<&Value>,
    ) -> Result<ImportPreview, OnboardingError> {
        let captures =
            Regex::new(r"^docs/json/(radarr|sonarr)/quality-profiles/[a-z0-9_-]+\.json$")
                .unwrap()
                .captures(path);
        if revision != self.revision {
            return Err(invalid(
                "Choose a profile from the installed official guide snapshot and review it again.",
            ));
        }
        let application = captures.as_ref().map(|c| c[1].to_string()).ok_or_else(|| {
            invalid(
                "Choose a profile from the installed official guide snapshot and review it again.",
            )
        })?;
        let mut profile = self.files.get(path).cloned().ok_or_else(|| {
            invalid(
                "Choose a profile from the installed official guide snapshot and review it again.",
            )
        })?;
        let mut groups = Vec::new();
        for (key, group) in &self.files {
            let default_group = group.get("default") == Some(&Value::Bool(true))
                || group.get("default").and_then(Value::as_str) == Some("true");
            if !key.starts_with(&format!("docs/json/{application}/cf-groups/")) || !default_group {
                continue;
            }
            let profile_id = profile.get("trash_id");
            let included = group
                .pointer("/quality_profiles/include")
                .and_then(Value::as_object)
                .is_some_and(|v| v.values().any(|x| Some(x) == profile_id));
            if !included {
                continue;
            }
            if let Some(name) = group.get("name").and_then(Value::as_str) {
                groups.push(json!(name));
            }
            for member in group
                .get("custom_formats")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if member.get("required").and_then(Value::as_bool) == Some(true)
                    || member.get("default").and_then(Value::as_bool) == Some(true)
                {
                    if let (Some(name), Some(id)) = (
                        member.get("name").and_then(Value::as_str),
                        member.get("trash_id"),
                    ) {
                        profile
                            .as_object_mut()
                            .unwrap()
                            .entry("formatItems")
                            .or_insert_with(|| json!({}))[name] = id.clone();
                    }
                }
            }
        }
        profile["storiesAppliedGroups"] = Value::Array(groups);
        let required: HashSet<String> = profile
            .get("formatItems")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(_, v)| v.as_str().map(str::to_string))
            .collect();
        let formats: Vec<Value> = self
            .files
            .iter()
            .filter(|(k, v)| {
                k.starts_with(&format!("docs/json/{application}/cf/"))
                    && v.get("trash_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| required.contains(id))
            })
            .map(|(_, v)| v.clone())
            .collect();
        let supported = crate::custom_formats::SUPPORTED
            .iter()
            .map(|v| v.to_string())
            .collect::<BTreeSet<_>>();
        let score_set = profile
            .get("trash_score_set")
            .and_then(Value::as_str)
            .unwrap_or("default");
        crate::trash_import::preview(
            actor,
            &application,
            revision,
            &profile,
            &formats,
            &supported,
            score_set,
            max_size_gb,
            true,
            scores,
        )
        .map_err(Into::into)
    }
}

pub fn guide_definition(
    actor: &User,
    plan: &ImportPreview,
    approved_digest: &str,
) -> Result<Value, OnboardingError> {
    let mut result = crate::trash_import::reviewed_payload(actor, plan, approved_digest)?;
    crate::custom_formats::validate_formats(
        result.get("formats").unwrap_or(&json!([])),
        result
            .get("application")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )
    .map_err(invalid)?;
    result["acquisitionReady"] = json!(true);
    result["implementationStatus"] = json!("custom-formats-v1");
    Ok(result)
}

pub struct FirstRunState {
    data: PathBuf,
    settings: PathBuf,
    code: String,
}
impl FirstRunState {
    pub fn open(data: impl AsRef<Path>) -> Result<Self, OnboardingError> {
        let data = data.as_ref().to_path_buf();
        fs::create_dir_all(&data).map_err(internal)?;
        for name in ["gather.sqlite3", "connections.enc", "instance.enc"] {
            if data.join(name).exists() && !data.join("settings.json").is_file() {
                return Err(internal(
                    "Existing application data has no configuration. Restore its configuration; first-run setup will not replace it.",
                ));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).map_err(internal)?;
        }
        let code_path = data.join("setup-code.txt");
        if !code_path.exists() {
            let mut bytes = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let code = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&code_path).map_err(internal)?;
            writeln!(file, "{code}").map_err(internal)?;
            file.sync_all().map_err(internal)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&code_path, fs::Permissions::from_mode(0o600))
                    .map_err(internal)?;
            }
        }
        let metadata = fs::symlink_metadata(&code_path).map_err(internal)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !metadata.file_type().is_file()
                || metadata.len() > 128
                || metadata.permissions().mode() & 0o077 != 0
            {
                return Err(internal(
                    "The private setup-code file needs owner-only permissions.",
                ));
            }
        }
        let code = fs::read_to_string(&code_path)
            .map_err(internal)?
            .trim()
            .to_string();
        if !Regex::new(r"^[A-Za-z0-9_-]{32,100}$")
            .unwrap()
            .is_match(&code)
        {
            return Err(internal(
                "The private setup-code file is invalid. Nothing was overwritten.",
            ));
        }
        Ok(Self {
            settings: data.join("settings.json"),
            data,
            code,
        })
    }
    pub fn required(&self) -> bool {
        !self.settings.is_file()
    }
    pub fn code(&self) -> &str {
        &self.code
    }
    pub fn claim(&mut self, supplied: &str, config: &Value) -> Result<(), OnboardingError> {
        if self.settings.exists() {
            return Err(OnboardingError::Conflict(
                "This installation is already configured.".into(),
            ));
        }
        if supplied.as_bytes().ct_eq(self.code.as_bytes()).unwrap_u8() != 1 {
            return Err(OnboardingError::Forbidden(
                "Read the one-time code from your private data/setup-code.txt file.".into(),
            ));
        }
        let mut value = config.clone();
        let object = value
            .as_object_mut()
            .ok_or_else(|| invalid("Complete the setup fields."))?;
        object.insert("data_dir".into(), json!(self.data));
        object.insert("initial_setup_required".into(), json!(true));
        crate::config::Config::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
        let temp = self
            .data
            .join(format!(".setup-settings-{}", crate::auth::url_token(8)));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(internal)?;
        serde_json::to_writer(&mut file, &value).map_err(internal)?;
        file.sync_all().map_err(internal)?;
        match fs::hard_link(&temp, &self.settings) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temp);
                return Err(OnboardingError::Conflict(
                    "This installation is already configured.".into(),
                ));
            }
            Err(e) => {
                let _ = fs::remove_file(&temp);
                return Err(internal(e));
            }
        }
        fs::remove_file(&temp).map_err(internal)?;
        fs::remove_file(self.data.join("setup-code.txt")).map_err(internal)?;
        self.code.clear();
        Ok(())
    }
}

pub fn onboarding_required(
    db: &Connection,
    initial_setup_required: bool,
) -> Result<bool, OnboardingError> {
    let complete: Option<String> = db
        .query_row(
            "SELECT value FROM engine_setting WHERE key='onboarding-complete'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(initial_setup_required && complete.as_deref() != Some("1"))
}
pub fn save_onboarding_progress(db: &Connection, step: i64) -> Result<(), OnboardingError> {
    if !(0..=4).contains(&step) {
        return Err(invalid("Choose a setup step."));
    }
    db.execute("INSERT INTO engine_setting VALUES('onboarding-step',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[step.to_string()]).map_err(internal)?;
    Ok(())
}
pub fn onboarding_status(
    db: &Connection,
    initial: bool,
    visible_kinds: &[String],
    downloads: bool,
    import_mode: &str,
    connections: &Value,
) -> Result<Value, OnboardingError> {
    let setting = |key: &str, default: &str| -> Result<String, OnboardingError> {
        Ok(db
            .query_row("SELECT value FROM engine_setting WHERE key=?", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(internal)?
            .unwrap_or_else(|| default.into()))
    };
    let folders = if db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name='library_folder'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some()
    {
        let mut stmt = db
            .prepare("SELECT id,name,kind,path FROM library_folder WHERE kind IN ('movie','movies','tv','anime') ORDER BY id")
            .map_err(internal)?;
        stmt.query_map([],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"path":r.get::<_,String>(3)?}))).map_err(internal)?.collect::<Result<Vec<_>,_>>().map_err(internal)?
    } else {
        vec![]
    };
    Ok(
        json!({"step":setting("onboarding-step","0")?.parse::<i64>().unwrap_or(0),"required":onboarding_required(db,initial)?,"completed":!onboarding_required(db,initial)?,"videoCatalogSkipped":setting("onboarding-video-skipped","0")?=="1","visibleKinds":visible_kinds,"downloadsEnabled":downloads,"importMode":import_mode,"connections":connections,"folders":folders}),
    )
}
pub fn finish_onboarding(
    db: &Connection,
    initial: bool,
    tmdb: bool,
    visible_kinds: &[String],
    skip_video: bool,
) -> Result<Value, OnboardingError> {
    if !initial && !onboarding_required(db, initial)? {
        return Err(invalid("Review your setup before finishing."));
    }
    let needs_video = visible_kinds
        .iter()
        .any(|v| ["movie", "tv", "anime"].contains(&v.as_str()));
    let skipped = !tmdb;
    if skipped && needs_video && !skip_video {
        return Err(invalid(
            "Connect TMDB for movie, TV and anime search, or explicitly choose to continue without video search for now.",
        ));
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    for (key, value) in [
        ("onboarding-complete", "1"),
        ("onboarding-video-skipped", if skipped { "1" } else { "0" }),
    ] {
        tx.execute("INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]).map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    let message = if !needs_video {
        "Setup complete. Video browsing is hidden by your media-type settings. Downloads were not changed."
    } else if skipped {
        "Setup complete. Movie, TV and anime search stays unavailable until you connect TMDB. Downloads were not changed."
    } else {
        "Setup complete. Your acquisition setting was kept; review Connections before resuming downloads."
    };
    Ok(json!({"ok":true,"message":message}))
}

pub trait CutoverSource {
    fn connector_series(&self, url: &str) -> Result<Value, OnboardingError>;
    fn connector_chapters(&self, url: &str) -> Result<Vec<Value>, OnboardingError>;
    fn native_series(&self, url: &str) -> Result<Value, OnboardingError>;
    fn native_chapters(&self, item: &Value) -> Result<Vec<Value>, OnboardingError>;
}
pub fn initialize_onboarding_ext(db: &Connection) -> Result<(), OnboardingError> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS native_cutover_binding(catalog_id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE);CREATE TABLE IF NOT EXISTS native_cutover_chapter(catalog_id INTEGER,chapter_id TEXT NOT NULL,PRIMARY KEY(catalog_id,chapter_id));CREATE TABLE IF NOT EXISTS native_cutover_preview(actor INTEGER,catalog_id INTEGER,review TEXT,expires REAL,snapshot TEXT,plan TEXT,PRIMARY KEY(actor,catalog_id));").map_err(internal)
}
fn source_name(value: &str) -> Option<&'static str> {
    match value {
        "webtoon" => Some("WEBTOON"),
        "toonily" => Some("Toonily"),
        "mangadex" => Some("MangaDex"),
        _ => None,
    }
}
fn cutover_snapshot(
    db: &Connection,
    config: &Value,
    actor: i64,
    identity: i64,
) -> Result<(Value, String, HashSet<String>, f64, usize, String), OnboardingError> {
    let admin: Option<(i64, i64, Option<i64>)> = db
        .query_row(
            "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
            [actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    if !matches!(admin,Some((a,0,None)) if a!=0) {
        return Err(OnboardingError::Forbidden(
            "Administrator access is required.".into(),
        ));
    }
    let row: Option<(String, String, String, String)> = db
        .query_row(
            "SELECT provider,provider_id,metadata,kind FROM catalog WHERE id=?",
            [identity],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((provider, provider_id, raw, kind)) = row else {
        return Err(invalid("Choose an existing Suwayomi series."));
    };
    if provider != "suwayomi"
        || !Regex::new(r"^[1-9]\d{0,9}$")
            .unwrap()
            .is_match(&provider_id)
    {
        return Err(invalid("Choose an existing Suwayomi series."));
    }
    let item: Value = serde_json::from_str(&raw).map_err(internal)?;
    if item.get("kind").and_then(Value::as_str) != Some(&kind)
        || item.get("provider").and_then(Value::as_str) != Some(&provider)
        || item.get("providerId").and_then(Value::as_str) != Some(&provider_id)
        || item.get("ref").and_then(Value::as_str)
            != Some(format!("{provider}:{kind}:{provider_id}").as_str())
    {
        return Err(invalid(
            "The saved connector record has an inconsistent identity.",
        ));
    }
    if item.get("nativeMigration").is_some() {
        return Err(invalid("This series already uses a built-in source."));
    }
    let connector = config
        .pointer("/services/suwayomi")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("Connect the current Suwayomi source to verify this series."))?;
    let base = connector
        .get("url")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid("Connect the current Suwayomi source to verify this series."))?
        .trim_end_matches('/')
        .to_string();
    let mut sources: HashSet<String> = config
        .get("illustrated_sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .filter(|v| !v.is_empty())
        .collect();
    for v in connector
        .get("catalog_sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = v.get("id").and_then(Value::as_str) {
            sources.insert(id.into());
        }
    }
    if sources.is_empty() {
        return Err(invalid(
            "Connect the current Suwayomi source to verify this series.",
        ));
    }
    let mut stmt=db.prepare("SELECT id,unit_key,unit,state,detached FROM acquisition_job WHERE catalog_id=? ORDER BY id LIMIT 15001").map_err(internal)?;
    let jobs: Vec<(i64, String, String, String, i64)> = stmt
        .query_map([identity], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    if jobs.len() > 15000 {
        return Err(invalid("This title exceeds the migration review limit."));
    }
    let mut highest: f64 = 0.0;
    let mut retained = 0;
    for (_, key, unit, state, detached) in &jobs {
        if key == "title" {
            if [
                "expanding",
                "searching",
                "submitting",
                "uncertain",
                "downloading",
                "importing",
            ]
            .contains(&state.as_str())
            {
                return Err(invalid(
                    "A series check is running. Preview again after it finishes.",
                ));
            }
        } else {
            if ["submitting", "uncertain", "downloading", "importing"].contains(&state.as_str())
                || (*detached == 0 && !["available", "removed"].contains(&state.as_str()))
            {
                return Err(invalid(
                    "Finish or resolve outstanding connector chapter jobs before switching this series.",
                ));
            }
            let value: Value = serde_json::from_str(unit).map_err(internal)?;
            let n =
                crate::chapter_scope::chapter_number(value.get("number").unwrap_or(&Value::Null))
                    .map_err(invalid)?
                    .as_f64()
                    .unwrap();
            highest = highest.max(n);
            retained += 1;
        }
    }
    let state = json!([
        provider,
        provider_id,
        item.get("ref"),
        item.get("title"),
        item.get("nativeSource"),
        item.get("sourceBindings"),
        item.get("requiresMature"),
        base,
        sources.iter().collect::<BTreeSet<_>>(),
        config.get("native_reading_sources"),
        jobs
    ]);
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&state).map_err(internal)?)
    );
    Ok((item, base, sources, highest, retained, digest))
}
fn check_cutover_available(db: &Connection, key: &str) -> Result<(), OnboardingError> {
    if db
        .query_row(
            "SELECT 1 FROM native_cutover_binding WHERE source_key=?",
            [key],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some()
    {
        return Err(invalid(
            "This built-in series is already connected to another library record.",
        ));
    }
    if db
        .query_row(
            "SELECT 1 FROM catalog WHERE provider='native-reading' AND provider_id=?",
            [key],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some()
    {
        return Err(invalid(
            "This built-in series already has a separate catalog record. An automatic merge would be ambiguous.",
        ));
    }
    Ok(())
}
pub fn preview_native_cutover<S: CutoverSource>(
    db: &Connection,
    config: &Value,
    actor: i64,
    identity: i64,
    source: &S,
    now: i64,
) -> Result<Value, OnboardingError> {
    initialize_onboarding_ext(db)?;
    let (item, base, sources, mut highest, retained, digest) =
        cutover_snapshot(db, config, actor, identity)?;
    let resource = format!(
        "{base}/api/v1/manga/{}",
        item["providerId"].as_str().unwrap()
    );
    let old = source.connector_series(&resource)?;
    if old
        .get("id")
        .map(|v| v.to_string().trim_matches('"').to_string())
        .as_deref()
        != item.get("providerId").and_then(Value::as_str)
        || !old
            .get("sourceId")
            .map(|v| v.to_string().trim_matches('"').to_string())
            .is_some_and(|v| sources.contains(&v))
    {
        return Err(invalid(
            "The connector could not verify its publisher address and source identity.",
        ));
    }
    let real = old.get("realUrl").and_then(Value::as_str).ok_or_else(|| {
        invalid("The connector could not verify its publisher address and source identity.")
    })?;
    let (native_source, canonical) =
        crate::native_reading::series_url(real).map_err(|e| invalid(e.message()))?;
    if !config
        .get("native_reading_sources")
        .and_then(Value::as_array)
        .is_some_and(|v| v.iter().any(|x| x.as_str() == Some(native_source.id())))
    {
        return Err(invalid(
            "Enable this publisher under Built-in reading sources before checking the series.",
        ));
    }
    let native = source.native_series(&canonical)?;
    if native.get("kind") != item.get("kind")
        || native
            .pointer("/nativeSource/source")
            .and_then(Value::as_str)
            != Some(native_source.id())
        || native.pointer("/nativeSource/url").and_then(Value::as_str) != Some(canonical.as_str())
    {
        return Err(invalid(
            "The publisher could not verify the same series and format.",
        ));
    }
    let old_chapters = source.connector_chapters(&(resource + "/chapters"))?;
    if old_chapters.len() > 15000
        || old_chapters.iter().any(|v| {
            v.get("mangaId").and_then(Value::as_str)
                != item.get("providerId").and_then(Value::as_str)
        })
    {
        return Err(invalid("The connector chapter list could not be verified."));
    }
    for row in &old_chapters {
        highest = highest.max(
            crate::chapter_scope::chapter_number(row.get("chapterNumber").unwrap_or(&Value::Null))
                .map_err(invalid)?
                .as_f64()
                .unwrap(),
        );
    }
    let native_chapters = source.native_chapters(&native)?;
    if native_chapters.len() > 15000 {
        return Err(invalid("This catalog exceeds the migration page limit."));
    }
    let mut ids = BTreeSet::new();
    for chapter in &native_chapters {
        let id = chapter
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("The publisher chapter list could not be verified."))?;
        if !ids.insert(id.to_string()) {
            return Err(invalid(
                "The publisher chapter list is too large or repeated a page.",
            ));
        }
        highest = highest.max(
            crate::chapter_scope::chapter_number(chapter.get("number").unwrap_or(&Value::Null))
                .map_err(invalid)?
                .as_f64()
                .unwrap(),
        );
    }
    let summary = json!({"title":item["title"],"publisherTitle":native["title"],"publisherUrl":canonical,"source":source_name(native_source.id()).unwrap(),"through":highest,"nativeChapters":ids.len(),"connectorChapters":old_chapters.len(),"historicalJobs":retained});
    let binding = native
        .get("nativeSource")
        .cloned()
        .ok_or_else(|| invalid("The publisher could not verify the same series and format."))?;
    let key = binding
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("The publisher could not verify the same series and format."))?;
    check_cutover_available(db, key)?;
    let review = crate::auth::url_token(24);
    let plan = json!({"summary":summary,"binding":binding,"mature":native.get("requiresMature").and_then(Value::as_bool).unwrap_or(false)||native.get("isAdult").and_then(Value::as_bool).unwrap_or(false),"cover":native.get("cover"),"ids":ids});
    db.execute("DELETE FROM native_cutover_preview WHERE expires<=?", [now])
        .map_err(internal)?;
    db.execute(
        "INSERT OR REPLACE INTO native_cutover_preview VALUES(?,?,?,?,?,?)",
        params![actor, identity, review, now + 600, digest, plan.to_string()],
    )
    .map_err(internal)?;
    let mut out = summary;
    out["review"] = json!(review);
    Ok(out)
}
pub fn apply_native_cutover(
    db: &Connection,
    config: &Value,
    actor: i64,
    identity: i64,
    body: &Value,
    now: i64,
) -> Result<Value, OnboardingError> {
    let object = body
        .as_object()
        .filter(|v| v.len() == 2 && v.contains_key("review") && v.contains_key("confirmation"))
        .ok_or_else(|| invalid("Preview the series and confirm its title."))?;
    let review = object
        .get("review")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Preview the series and confirm its title."))?;
    let (mut item, _, _, _, _, digest) = cutover_snapshot(db, config, actor, identity)?;
    let row:Option<(String,String)>=db.query_row("SELECT plan,snapshot FROM native_cutover_preview WHERE actor=? AND catalog_id=? AND review=? AND expires>?",params![actor,identity,review,now],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
    let Some((raw, snapshot)) = row else {
        return Err(invalid(
            "Preview this series again and enter its exact title.",
        ));
    };
    if snapshot != digest
        || object.get("confirmation").and_then(Value::as_str)
            != item.get("title").and_then(Value::as_str)
    {
        return Err(invalid(
            "Preview this series again and enter its exact title.",
        ));
    }
    let plan: Value = serde_json::from_str(&raw).map_err(internal)?;
    let key = plan
        .pointer("/binding/key")
        .and_then(Value::as_str)
        .ok_or_else(|| internal("invalid cutover plan"))?;
    check_cutover_available(db, key)?;
    item["nativeSource"] = plan["binding"].clone();
    item["requiresMature"] = json!(
        item.get("requiresMature")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || plan["mature"].as_bool().unwrap_or(false)
    );
    item["nativeMigration"] = json!({"after":plan["summary"]["through"],"sourceKey":key});
    item["cover"] = plan["cover"].clone();
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute(
        "INSERT INTO native_cutover_binding VALUES(?,?)",
        params![identity, key],
    )
    .map_err(internal)?;
    for id in plan["ids"].as_array().into_iter().flatten() {
        tx.execute(
            "INSERT INTO native_cutover_chapter VALUES(?,?)",
            params![identity, id.as_str()],
        )
        .map_err(internal)?;
    }
    tx.execute(
        "UPDATE catalog SET metadata=? WHERE id=?",
        params![item.to_string(), identity],
    )
    .map_err(internal)?;
    let mut stmt=tx.prepare("SELECT id,unit FROM acquisition_job WHERE catalog_id=? AND unit_key='title' AND detached=0").map_err(internal)?;
    let parents: Vec<(i64, String)> = stmt
        .query_map([identity], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    drop(stmt);
    for (job, raw) in parents {
        let mut unit: Value = serde_json::from_str(&raw).map_err(internal)?;
        if let Some(o) = unit.as_object_mut() {
            o.remove("illustratedMangaId");
            o.remove("nativePage");
            o.insert("_nativeCutover".into(), json!(key));
        }
        tx.execute("UPDATE acquisition_job SET unit=?,state=CASE WHEN state='expanded' THEN 'monitoring' ELSE state END WHERE id=?",params![unit.to_string(),job]).map_err(internal)?;
    }
    tx.execute(
        "DELETE FROM native_cutover_preview WHERE catalog_id=?",
        [identity],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(plan["summary"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::Connection;
    use serde_json::json;
    use std::fs;

    fn admin() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }

    #[test]
    fn manual_match_validates_candidates_and_remaps_review() {
        let movie = json!({"id":4,"kind":"movie","state":"waiting","detached":false,"client_id":null,"message":"","unit":{}});
        assert!(manual_match_candidate(&movie, ".mkv").unwrap());
        assert!(!manual_match_candidate(&movie, ".epub").unwrap());
        let episode = json!({"id":5,"kind":"tv","state":"failed","detached":false,"client_id":null,"message":"","unit":{"season":1,"episode":2}});
        assert!(manual_match_candidate(&episode, ".mp4").unwrap());
        assert!(!manual_match_candidate(&json!({"id":5,"kind":"tv","state":"queued","detached":false,"client_id":null,"message":"","unit":{"season":1,"episode":2}}), ".mp4").unwrap());
        assert_eq!(
            manual_match_candidate(&json!([]), ".mkv")
                .unwrap_err()
                .status(),
            400
        );

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE bulk_import_batch(id TEXT PRIMARY KEY,actor_id INTEGER,state TEXT,message TEXT,expires_at REAL,imported_count INTEGER DEFAULT 0);CREATE TABLE bulk_import_item(batch_id TEXT,ordinal INTEGER,job_id INTEGER,match_state TEXT,detail TEXT,PRIMARY KEY(batch_id,ordinal));CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,state TEXT,message TEXT);INSERT INTO bulk_import_batch VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',1,'preview','',2000,0);INSERT INTO bulk_import_item VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',2,NULL,'unmatched','');INSERT INTO acquisition_job VALUES(7,'manual','');").unwrap();
        claim_manual_match(&db, 1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 2, 7, 1000).unwrap();
        complete_manual_match(&db, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 2).unwrap();
        assert_eq!(
            db.query_row("SELECT match_state FROM bulk_import_item", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "imported"
        );
    }

    #[test]
    fn guide_snapshot_exports_profiles_and_builds_reviewed_definition() {
        let snapshot = GuideSnapshot::from_value(json!({
            "license":"MIT", "revision":"a".repeat(40), "files": {
                "docs/json/radarr/quality-profiles/hd.json": {"trash_id":"0123456789abcdef0123456789abcdef","name":"HD","visible":true,"items":[{"name":"HD","allowed":true}],"cutoff":"HD","formatItems":{}},
                "docs/json/radarr/quality-profiles/hidden.json": {"visible":false}
            }
        })).unwrap();
        assert_eq!(snapshot.profiles().len(), 1);
        let plan = snapshot
            .plan(
                &admin(),
                "docs/json/radarr/quality-profiles/hd.json",
                &"a".repeat(40),
                None,
                None,
            )
            .unwrap();
        let definition = guide_definition(&admin(), &plan, &plan.digest).unwrap();
        assert_eq!(definition["application"], "radarr");
        assert_eq!(definition["acquisitionReady"], true);
        assert_eq!(definition["implementationStatus"], "custom-formats-v1");
    }

    #[test]
    fn first_run_code_and_claim_are_private_and_atomic() {
        let temp = tempfile::tempdir().unwrap();
        let mut setup = FirstRunState::open(temp.path()).unwrap();
        assert!(setup.required());
        assert!(setup.code().len() >= 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(temp.path().join("setup-code.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        assert_eq!(setup.claim("bad", &json!({})).unwrap_err().status(), 403);
        let code = setup.code().to_string();
        setup.claim(&code, &json!({"public_url":"http://localhost","session_secret":"0123456789abcdef","owner":{"username":"owner","password_hash":"scrypt$x"}})).unwrap();
        assert!(!setup.required());
        assert!(temp.path().join("settings.json").is_file());
        assert!(!temp.path().join("setup-code.txt").exists());
    }

    fn onboarding_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,kind TEXT,path TEXT);INSERT INTO library_folder VALUES(1,'Movies','movie','/library/movies');").unwrap();
        db
    }

    #[test]
    fn onboarding_progress_status_and_finish_are_resumable() {
        let db = onboarding_db();
        save_onboarding_progress(&db, 3).unwrap();
        let status = onboarding_status(
            &db,
            true,
            &["movie".into()],
            false,
            "isolated",
            &json!([{"configured":true}]),
        )
        .unwrap();
        assert_eq!(status["step"], 3);
        assert_eq!(status["required"], true);
        assert_eq!(
            finish_onboarding(&db, true, false, &["movie".into()], false)
                .unwrap_err()
                .status(),
            400
        );
        let done = finish_onboarding(&db, true, false, &["movie".into()], true).unwrap();
        assert_eq!(done["ok"], true);
        assert!(!onboarding_required(&db, true).unwrap());
    }

    struct Fixture;
    impl CutoverSource for Fixture {
        fn connector_series(&self, _: &str) -> Result<serde_json::Value, OnboardingError> {
            Ok(
                json!({"id":"12","sourceId":"src","realUrl":"https://www.webtoons.com/en/fantasy/story/list?title_no=99"}),
            )
        }
        fn connector_chapters(&self, _: &str) -> Result<Vec<serde_json::Value>, OnboardingError> {
            Ok(vec![json!({"mangaId":"12","chapterNumber":3})])
        }
        fn native_series(&self, _: &str) -> Result<serde_json::Value, OnboardingError> {
            Ok(
                json!({"provider":"native-reading","providerId":"webtoon-key","kind":"webtoon","title":"Story","ref":"native-reading:webtoon:webtoon-key","nativeSource":{"source":"webtoon","url":"https://www.webtoons.com/en/fantasy/story/list?title_no=99","key":"webtoon-key"},"cover":"https://example/cover.jpg"}),
            )
        }
        fn native_chapters(
            &self,
            _: &serde_json::Value,
        ) -> Result<Vec<serde_json::Value>, OnboardingError> {
            Ok(vec![
                json!({"id":"n1","number":4}),
                json!({"id":"n2","number":5}),
            ])
        }
    }

    fn cutover_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        initialize_onboarding_ext(&db).unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER);INSERT INTO gather_user VALUES(1,1,0,NULL);CREATE TABLE catalog(id INTEGER PRIMARY KEY,provider TEXT,provider_id TEXT,metadata TEXT,kind TEXT);CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,detached INTEGER);INSERT INTO catalog VALUES(8,'suwayomi','12','{\"provider\":\"suwayomi\",\"providerId\":\"12\",\"kind\":\"webtoon\",\"title\":\"Story\",\"ref\":\"suwayomi:webtoon:12\",\"sourceBindings\":[{\"sourceId\":\"src\",\"mangaId\":\"12\"}]}','webtoon');INSERT INTO acquisition_job VALUES(2,8,'chapter-2','{\"number\":2}','available',0),(3,8,'title','{}','expanded',0);").unwrap();
        db
    }

    #[test]
    fn native_cutover_uses_fixture_preview_and_verified_apply() {
        let db = cutover_db();
        let config = json!({"services":{"suwayomi":{"url":"http://connector","catalog_sources":[{"id":"src"}]}},"native_reading_sources":["webtoon"]});
        let preview = preview_native_cutover(&db, &config, 1, 8, &Fixture, 1000).unwrap();
        assert_eq!(preview["through"], 5.0);
        assert_eq!(preview["historicalJobs"], 1);
        let out = apply_native_cutover(
            &db,
            &config,
            1,
            8,
            &json!({"review":preview["review"],"confirmation":"Story"}),
            1001,
        )
        .unwrap();
        assert_eq!(out["source"], "WEBTOON");
        let metadata: String = db
            .query_row("SELECT metadata FROM catalog WHERE id=8", [], |r| r.get(0))
            .unwrap();
        let item: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(item["nativeMigration"]["after"], 5.0);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM native_cutover_chapter WHERE catalog_id=8",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }
}
