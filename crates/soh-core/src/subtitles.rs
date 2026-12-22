//! Subtitle policy, matching, provider selection, and SQLite state.
//! Filesystem and transport side effects are intentionally supplied by callers.

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS subtitle_job(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
 media TEXT NOT NULL,identity TEXT NOT NULL,policy TEXT NOT NULL,signature TEXT NOT NULL,
 state TEXT NOT NULL,message TEXT NOT NULL,candidates TEXT NOT NULL DEFAULT '[]',
 selected TEXT,attempts INTEGER NOT NULL DEFAULT 0,due REAL NOT NULL,updated REAL NOT NULL,
 UNIQUE(catalog_id,media,policy));
CREATE TABLE IF NOT EXISTS subtitle_title_policy(catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE, policy TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS subtitle_exclusion(
 job_id TEXT NOT NULL REFERENCES subtitle_job(id) ON DELETE CASCADE,provider TEXT NOT NULL,file_id TEXT NOT NULL,
 PRIMARY KEY(job_id,provider,file_id));
CREATE INDEX IF NOT EXISTS subtitle_due ON subtitle_job(state,due);
CREATE TABLE IF NOT EXISTS subtitle_preview(job_id TEXT PRIMARY KEY,identity TEXT NOT NULL,signature TEXT NOT NULL,
 content BLOB NOT NULL,before_sample TEXT NOT NULL,after_sample TEXT NOT NULL,expires REAL NOT NULL);
CREATE TABLE IF NOT EXISTS subtitle_tag_profile(tag_id INTEGER PRIMARY KEY,languages TEXT NOT NULL,updated REAL NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS subtitle_provider_backoff(provider TEXT NOT NULL,language TEXT NOT NULL,
 misses INTEGER NOT NULL DEFAULT 0,retry_at REAL NOT NULL DEFAULT 0,updated REAL NOT NULL DEFAULT 0,
 PRIMARY KEY(provider,language));
CREATE TABLE IF NOT EXISTS subtitle_hook_attempt(id INTEGER PRIMARY KEY AUTOINCREMENT,job_id TEXT NOT NULL,
 subtitle_path TEXT NOT NULL,language TEXT NOT NULL,command TEXT NOT NULL,exit_code INTEGER,
 timed_out INTEGER NOT NULL DEFAULT 0,output TEXT NOT NULL DEFAULT '',created REAL NOT NULL);
"#;

/// Setting key holding the optional post-download hook command document.
pub const HOOK_SETTING: &str = "subtitle-post-download-hook";
/// Default minimum match score (0 keeps every provider candidate).
pub const DEFAULT_MIN_SCORE: i32 = 0;
/// First backoff delay after repeated provider misses (30 minutes).
pub const BACKOFF_BASE_SECONDS: f64 = 1800.0;
/// Upper bound for provider backoff (6 hours).
pub const BACKOFF_MAX_SECONDS: f64 = 6.0 * 3600.0;
/// Consecutive misses before a provider is backed off.
pub const BACKOFF_MISS_THRESHOLD: i64 = 2;

pub const VIDEO_SUFFIXES: &[&str] = &[".mkv", ".mp4", ".m4v", ".avi", ".mov", ".webm"];
pub const SIDECAR_EXTENSIONS: &[&str] = &[".srt", ".vtt", ".ass", ".ssa", ".sub"];
pub const EMBEDDED_AVAILABLE: &str = "A matching embedded subtitle is already in the video.";
pub const SIDECAR_AVAILABLE: &str = "An existing subtitle was kept.";
pub const MAX_CANDIDATES: usize = 100;
pub const MAX_EXCLUSIONS: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum SubtitleError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Hearing {
    #[default]
    Any,
    Prefer,
    Exclude,
}

fn default_languages() -> Vec<String> {
    vec!["en".to_string()]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SubtitlePreferences {
    pub enabled: bool,
    #[serde(default = "default_languages")]
    pub languages: Vec<String>,
    pub hearing: Hearing,
    pub forced: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_matching_audio: bool,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub upgrade_days: u8,
    pub min_score: i32,
}
fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}
impl Default for SubtitlePreferences {
    fn default() -> Self {
        Self {
            enabled: false,
            languages: default_languages(),
            hearing: Hearing::Any,
            forced: false,
            skip_matching_audio: false,
            upgrade_days: 0,
            min_score: DEFAULT_MIN_SCORE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitlePolicy {
    pub language: String,
    pub hearing: Hearing,
    pub forced: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upgrade: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic_upgrade: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SubtitleIdentity {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub release: Option<String>,
    #[serde(rename = "hash")]
    pub hash: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub provider: String,
    pub file_id: Value,
    pub release: String,
    pub language: String,
    pub hearing_impaired: bool,
    pub forced: bool,
    pub exact: bool,
    pub hash_match: bool,
    pub downloads: u64,
    #[serde(default, flatten)]
    pub extra: Value,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ProviderError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Invalid(String),
}

/// Provider transport boundary. Implementations own network I/O; core tests use fixtures.
pub trait SubtitleProvider: Send + Sync {
    fn id(&self) -> &str;
    fn search(
        &self,
        identity: &SubtitleIdentity,
        policy: &SubtitlePolicy,
    ) -> Result<Vec<Candidate>, ProviderError>;
    fn download(&self, candidate: &Candidate) -> Result<Vec<u8>, ProviderError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResults {
    pub candidates: Vec<Candidate>,
    pub partial: bool,
}

pub fn search_providers(
    providers: &[Box<dyn SubtitleProvider>],
    identity: &SubtitleIdentity,
    policy: &SubtitlePolicy,
) -> Result<SearchResults, ProviderError> {
    validate_policy(policy).map_err(|e| ProviderError::Invalid(e.to_string()))?;
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let mut responded = false;
    for provider in providers {
        match provider.search(identity, policy) {
            Ok(mut found) => {
                responded = true;
                rows.append(&mut found);
            }
            Err(error) => errors.push(error),
        }
    }
    if !responded {
        return Err(errors.into_iter().next().unwrap_or_else(|| {
            ProviderError::Unavailable(
                "Connect a subtitle provider for this title identity.".into(),
            )
        }));
    }
    rows.sort_by(|a, b| candidate_cmp(a, b, policy.hearing));
    let mut seen = HashSet::new();
    rows.retain(|row| seen.insert(release_key(row)));
    rows.truncate(MAX_CANDIDATES);
    Ok(SearchResults {
        candidates: rows,
        partial: !errors.is_empty(),
    })
}

fn candidate_cmp(a: &Candidate, b: &Candidate, hearing: Hearing) -> Ordering {
    let preferred_hi = hearing == Hearing::Prefer;
    (
        !a.exact,
        !a.hash_match,
        a.hearing_impaired != preferred_hi,
        std::cmp::Reverse(a.downloads),
    )
        .cmp(&(
            !b.exact,
            !b.hash_match,
            b.hearing_impaired != preferred_hi,
            std::cmp::Reverse(b.downloads),
        ))
}

/// Converts provider-shaped JSON rows into typed candidates.
/// Rows missing required provider fields are ignored rather than failing the search.
pub fn candidates_from_rows(rows: &[Value]) -> Vec<Candidate> {
    rows.iter()
        .take(MAX_CANDIDATES)
        .filter_map(|row| serde_json::from_value::<Candidate>(row.clone()).ok())
        .collect()
}

/// Applies the same deterministic ordering, de-duplication and cap used by
/// provider searches to candidates gathered outside the provider trait.
pub fn rank_candidates(
    candidates: Vec<Candidate>,
    policy: &SubtitlePolicy,
) -> Result<Vec<Candidate>, SubtitleError> {
    validate_policy(policy)?;
    let mut rows = candidates;
    rows.sort_by(|a, b| candidate_cmp(a, b, policy.hearing));
    let mut seen = HashSet::new();
    rows.retain(|row| seen.insert(release_key(row)));
    rows.truncate(MAX_CANDIDATES);
    Ok(rows)
}

pub fn select_automatic(candidates: &[Candidate]) -> Option<&Candidate> {
    candidates.iter().find(|candidate| candidate.exact)
}

pub fn select_verified_upgrade<'a>(
    candidates: &'a [Candidate],
    baseline: &ManagedSubtitle,
) -> Option<&'a Candidate> {
    candidates
        .iter()
        .find(|candidate| is_verified_upgrade(candidate, baseline))
}

// --- Candidate scoring ------------------------------------------------------

/// Lowercase alphanumeric tokens used for release-name matching.
fn score_tokens(name: &str) -> BTreeSet<String> {
    let lower = name.trim().to_ascii_lowercase();
    let stem = VIDEO_SUFFIXES
        .iter()
        .chain(SIDECAR_EXTENSIONS.iter())
        .find_map(|suffix| lower.strip_suffix(suffix))
        .unwrap_or(&lower);
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Scores a provider release name against the local video/probe filename.
/// Returns 0..=100: half recall (how much of the local name is covered) and
/// half precision (how much of the candidate name is relevant).
pub fn release_score(video_name: &str, candidate_release: &str) -> i32 {
    let local = score_tokens(video_name);
    let other = score_tokens(candidate_release);
    if local.is_empty() || other.is_empty() {
        return 0;
    }
    let shared = local.intersection(&other).count() as i32;
    if shared == 0 {
        return 0;
    }
    let recall = shared * 100 / local.len() as i32;
    let precision = shared * 100 / other.len() as i32;
    ((recall + precision) / 2).clamp(0, 100)
}

/// Candidate score including a small hash-match bonus.
pub fn score_candidate(video_name: &str, candidate: &Candidate) -> i32 {
    let base = release_score(video_name, &candidate.release);
    if candidate.hash_match && base > 0 {
        (base + 10).min(100)
    } else {
        base
    }
}

/// Drops candidates below the configured minimum score. A minimum of zero or
/// a missing filename leaves the candidate list unchanged.
pub fn filter_by_score(
    candidates: Vec<Candidate>,
    video_name: Option<&str>,
    min_score: i32,
) -> Vec<Candidate> {
    let Some(video_name) = video_name.filter(|_| min_score > 0) else {
        return candidates;
    };
    candidates
        .into_iter()
        .filter(|candidate| score_candidate(video_name, candidate) >= min_score)
        .collect()
}

/// Orders candidates by score (descending) before the deterministic provider
/// ordering. Used by the admin UI to show the best filename match first.
pub fn rank_by_score(candidates: Vec<Candidate>, video_name: &str) -> Vec<Candidate> {
    let mut rows = candidates;
    rows.sort_by(|a, b| {
        score_candidate(video_name, b)
            .cmp(&score_candidate(video_name, a))
            .then_with(|| release_key(a).cmp(&release_key(b)))
    });
    rows
}

// --- Tag-assigned language profiles ----------------------------------------

/// Stores a subtitle language profile for a tag. Existing profiles are
/// replaced; languages are validated and de-duplicated.
pub fn save_tag_profile(
    db: &Connection,
    tag_id: i64,
    languages: &[String],
) -> Result<Vec<String>, SubtitleError> {
    initialize(db)?;
    let exists = db
        .query_row("SELECT 1 FROM user_tag WHERE id=?", [tag_id], |_| Ok(()))
        .optional()?
        .is_some();
    if !exists {
        return Err(SubtitleError::Invalid("Choose an existing tag.".into()));
    }
    let mut seen = HashSet::new();
    let mut clean = Vec::new();
    for language in languages {
        let Some(code) = subtitle_language(language) else {
            return Err(SubtitleError::Invalid(
                "Choose a supported subtitle language.".into(),
            ));
        };
        if seen.insert(code.clone()) {
            clean.push(code);
        }
    }
    if clean.is_empty() || clean.len() > 5 {
        return Err(SubtitleError::Invalid(
            "Choose between one and five subtitle languages.".into(),
        ));
    }
    let raw = serde_json::to_string(&clean)?;
    db.execute(
        "INSERT INTO subtitle_tag_profile(tag_id,languages,updated) VALUES(?,?,strftime('%s','now'))
         ON CONFLICT(tag_id) DO UPDATE SET languages=excluded.languages,updated=excluded.updated",
        params![tag_id, raw],
    )?;
    Ok(clean)
}

/// Returns the languages assigned to a tag, if any.
pub fn tag_profile(db: &Connection, tag_id: i64) -> Result<Option<Vec<String>>, SubtitleError> {
    initialize(db)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT languages FROM subtitle_tag_profile WHERE tag_id=?",
            [tag_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match raw {
        Some(raw) => Some(serde_json::from_str(&raw)?),
        None => None,
    })
}

pub fn delete_tag_profile(db: &Connection, tag_id: i64) -> Result<(), SubtitleError> {
    initialize(db)?;
    db.execute("DELETE FROM subtitle_tag_profile WHERE tag_id=?", [tag_id])?;
    Ok(())
}

/// Every stored tag profile with the tag name, for the admin UI and API.
pub fn tag_profiles(db: &Connection) -> Result<Vec<Value>, SubtitleError> {
    initialize(db)?;
    if !table_exists(db, "user_tag")? {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT p.tag_id,t.name,p.languages FROM subtitle_tag_profile p
         LEFT JOIN user_tag t ON t.id=p.tag_id ORDER BY p.tag_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (tag_id, name, raw) = row?;
        let languages: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
        out.push(serde_json::json!({
            "tagId": tag_id,
            "tag": name,
            "languages": languages,
        }));
    }
    Ok(out)
}

/// Languages from tag profiles bound to a catalog title. The first tagged
/// profile (lowest tag id) wins so a title has one effective profile.
pub fn tag_languages_for_title(
    db: &Connection,
    catalog_id: i64,
) -> Result<Option<Vec<String>>, SubtitleError> {
    initialize(db)?;
    if !table_exists(db, "catalog_tag")? {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT p.languages FROM catalog_tag ct JOIN subtitle_tag_profile p ON p.tag_id=ct.tag_id
         WHERE ct.catalog_id=? ORDER BY ct.tag_id LIMIT 1",
    )?;
    let raw: Option<String> = stmt
        .query_row([catalog_id], |row| row.get(0))
        .optional()?;
    Ok(match raw {
        Some(raw) => Some(serde_json::from_str(&raw)?),
        None => None,
    })
}

/// Effective scan languages for a title: explicit title override, then a
/// tag-assigned profile, then server preferences.
pub fn effective_languages(
    db: &Connection,
    catalog_id: i64,
) -> Result<(SubtitlePreferences, Vec<String>), SubtitleError> {
    let preferences = settings(db, Some(catalog_id))?;
    let overridden = db
        .query_row(
            "SELECT 1 FROM subtitle_title_policy WHERE catalog_id=?",
            [catalog_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let languages = if overridden {
        preferences.languages.clone()
    } else if let Some(tagged) = tag_languages_for_title(db, catalog_id)? {
        tagged
    } else {
        preferences.languages.clone()
    };
    let languages = if languages.is_empty() {
        vec!["en".to_string()]
    } else {
        languages
    };
    Ok((preferences, languages))
}

// --- Adaptive provider search (backoff) ------------------------------------

/// Whether a provider may be called for a language at the given time.
pub fn provider_ready(
    db: &Connection,
    provider: &str,
    language: &str,
    now: f64,
) -> Result<bool, SubtitleError> {
    if !table_exists(db, "subtitle_provider_backoff")? {
        return Ok(true);
    }
    let retry_at: Option<f64> = db
        .query_row(
            "SELECT retry_at FROM subtitle_provider_backoff WHERE provider=? AND language=?",
            params![provider, language],
            |row| row.get(0),
        )
        .optional()?;
    Ok(retry_at.is_none_or(|retry| retry <= now))
}

/// Records a provider search outcome. Consecutive misses (empty results or
/// errors) back off exponentially; any hit clears the backoff state.
pub fn record_provider_outcome(
    db: &Connection,
    provider: &str,
    language: &str,
    found: bool,
    now: f64,
) -> Result<(), SubtitleError> {
    initialize(db)?;
    if found {
        db.execute(
            "INSERT INTO subtitle_provider_backoff(provider,language,misses,retry_at,updated)
             VALUES(?,?,0,0,?)
             ON CONFLICT(provider,language) DO UPDATE SET misses=0,retry_at=0,updated=excluded.updated",
            params![provider, language, now],
        )?;
        return Ok(());
    }
    let misses: i64 = db
        .query_row(
            "SELECT misses FROM subtitle_provider_backoff WHERE provider=? AND language=?",
            params![provider, language],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0)
        + 1;
    let retry_at = if misses >= BACKOFF_MISS_THRESHOLD {
        let exponent = (misses - BACKOFF_MISS_THRESHOLD).min(10) as i32;
        let delay = (BACKOFF_BASE_SECONDS * 2f64.powi(exponent)).min(BACKOFF_MAX_SECONDS);
        now + delay
    } else {
        0.0
    };
    db.execute(
        "INSERT INTO subtitle_provider_backoff(provider,language,misses,retry_at,updated)
         VALUES(?,?,?,?,?)
         ON CONFLICT(provider,language) DO UPDATE SET misses=excluded.misses,retry_at=excluded.retry_at,updated=excluded.updated",
        params![provider, language, misses, retry_at, now],
    )?;
    Ok(())
}

/// Current backoff rows, for diagnostics in the admin UI.
pub fn backoff_rows(db: &Connection) -> Result<Vec<Value>, SubtitleError> {
    initialize(db)?;
    let mut stmt = db.prepare(
        "SELECT provider,language,misses,retry_at,updated FROM subtitle_provider_backoff
         WHERE misses>0 ORDER BY retry_at DESC,provider,language LIMIT 100",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(serde_json::json!({
            "provider": row.get::<_, String>(0)?,
            "language": row.get::<_, String>(1)?,
            "misses": row.get::<_, i64>(2)?,
            "retryAt": row.get::<_, f64>(3)?,
        }))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

// --- Post-download hook -----------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookAttempt {
    pub id: i64,
    pub job_id: String,
    pub subtitle_path: String,
    pub language: String,
    pub command: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output: String,
    pub created: f64,
}

/// Reads the configured post-download hook command and timeout.
/// Stored as JSON `{"command":"...", "timeoutSeconds":10}` in engine_setting.
pub fn hook_settings(db: &Connection) -> Result<Option<(String, u64)>, SubtitleError> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM engine_setting WHERE key=?",
            [HOOK_SETTING],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(None) };
    let value: Value = serde_json::from_str(&raw)?;
    let command = value
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let timeout = value
        .get("timeoutSeconds")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 60);
    Ok(command.map(|command| (command, timeout)))
}

/// Persists the hook command. An empty command removes the hook.
pub fn save_hook_settings(
    db: &Connection,
    command: &str,
    timeout_seconds: Option<u64>,
) -> Result<(), SubtitleError> {
    initialize(db)?;
    let command = command.trim();
    if command.chars().count() > 1000 || command.chars().any(|c| c.is_control()) {
        return Err(SubtitleError::Invalid(
            "Use a single-line hook command under 1000 characters.".into(),
        ));
    }
    if command.is_empty() {
        db.execute("DELETE FROM engine_setting WHERE key=?", [HOOK_SETTING])?;
        return Ok(());
    }
    let timeout = timeout_seconds.unwrap_or(10).clamp(1, 60);
    let raw = serde_json::to_string(&serde_json::json!({
        "command": command,
        "timeoutSeconds": timeout,
    }))?;
    db.execute(
        "INSERT INTO engine_setting(key,value) VALUES(?,?)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![HOOK_SETTING, raw],
    )?;
    Ok(())
}

/// Runs the configured post-download hook for a saved subtitle and records an
/// audit attempt row. Returns `Ok(None)` when no hook is configured.
pub fn run_post_download_hook(
    db: &Connection,
    job_id: &str,
    subtitle_path: &str,
    language: &str,
    now: f64,
) -> Result<Option<HookAttempt>, SubtitleError> {
    initialize(db)?;
    let Some((command, timeout)) = hook_settings(db)? else {
        return Ok(None);
    };
    let path = Path::new(subtitle_path);
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(subtitle_path);
    let mut process = std::process::Command::new("sh");
    process
        .arg("-c")
        .arg(&command)
        .env("SOH_SUBTITLE_PATH", subtitle_path)
        .env("SOH_SUBTITLE_FILENAME", filename)
        .env("SOH_LANGUAGE", language)
        .env("SOH_JOB_ID", job_id)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(parent) = path.parent() {
        process.current_dir(parent);
    }
    let mut child = process
        .spawn()
        .map_err(|error| SubtitleError::Invalid(format!("The subtitle hook could not start: {error}")))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };
    let mut output = String::new();
    if let Some(stdout) = child.stdout.take() {
        use std::io::Read;
        let _ = stdout.take(4000).read_to_string(&mut output);
    }
    if let Some(stderr) = child.stderr.take() {
        use std::io::Read;
        let mut error = String::new();
        let _ = stderr.take(4000).read_to_string(&mut error);
        if !error.is_empty() {
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&error);
        }
    }
    if output.chars().count() > 4000 {
        output = output.chars().take(4000).collect();
    }
    let exit_code = status.and_then(|value| value.code());
    db.execute(
        "INSERT INTO subtitle_hook_attempt(job_id,subtitle_path,language,command,exit_code,timed_out,output,created)
         VALUES(?,?,?,?,?,?,?,?)",
        params![
            job_id,
            subtitle_path,
            language,
            command,
            exit_code,
            timed_out as i64,
            output,
            now
        ],
    )?;
    let id = db.last_insert_rowid();
    Ok(Some(HookAttempt {
        id,
        job_id: job_id.to_string(),
        subtitle_path: subtitle_path.to_string(),
        language: language.to_string(),
        command,
        exit_code,
        timed_out,
        output,
        created: now,
    }))
}

/// Recent hook attempts, newest first.
pub fn hook_attempts(db: &Connection, limit: usize) -> Result<Vec<HookAttempt>, SubtitleError> {
    initialize(db)?;
    let mut stmt = db.prepare(
        "SELECT id,job_id,subtitle_path,language,command,exit_code,timed_out,output,created
         FROM subtitle_hook_attempt ORDER BY created DESC,id DESC LIMIT ?",
    )?;
    let rows = stmt.query_map([limit.clamp(1, 100) as i64], |row| {
        Ok(HookAttempt {
            id: row.get(0)?,
            job_id: row.get(1)?,
            subtitle_path: row.get(2)?,
            language: row.get(3)?,
            command: row.get(4)?,
            exit_code: row.get(5)?,
            timed_out: row.get::<_, i64>(6)? != 0,
            output: row.get(7)?,
            created: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

// --- Tag-assigned language profiles end ------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSubtitle {
    pub sha256: String,
    pub hearing_impaired: bool,
    pub saved: i64,
    pub release: (String, String),
}

pub fn release_key(candidate: &Candidate) -> (String, String) {
    let file_id = candidate
        .file_id
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| candidate.file_id.to_string());
    (candidate.provider.clone(), file_id)
}

pub fn is_verified_upgrade(candidate: &Candidate, baseline: &ManagedSubtitle) -> bool {
    candidate.exact
        && candidate.hash_match
        && candidate.hearing_impaired == baseline.hearing_impaired
        && release_key(candidate) != baseline.release
}

const CODES: &[&str] = &[
    "ab", "af", "sq", "am", "ar", "an", "hy", "as", "at", "az-az", "az-zb", "eu", "be", "bn", "bs",
    "br", "bg", "my", "ca", "zh-ca", "zh-cn", "zh-tw", "ze", "hr", "cs", "da", "pr", "nl", "en",
    "eo", "et", "ex", "fi", "fr", "gd", "gl", "ka", "de", "el", "he", "hi", "hu", "is", "ig", "id",
    "ia", "ga", "it", "ja", "kn", "kk", "km", "ko", "ku", "lv", "lt", "lb", "mk", "ms", "ml", "ma",
    "mr", "mn", "me", "nv", "ne", "se", "no", "oc", "or", "fa", "pl", "pt", "pt-pt", "pt-br", "pm",
    "ps", "ro", "ru", "sx", "sr", "sd", "si", "sk", "sl", "so", "es", "sp", "ea", "sw", "sv", "sy",
    "tl", "ta", "tt", "te", "tm-td", "th", "tp", "tr", "tk", "uk", "ur", "uz", "vi", "cy",
];
const ISO3: &[(&str, &str)] = &[
    ("abk", "ab"),
    ("afr", "af"),
    ("alb", "sq"),
    ("amh", "am"),
    ("ara", "ar"),
    ("arg", "an"),
    ("arm", "hy"),
    ("asm", "as"),
    ("ast", "at"),
    ("az", "az-az"),
    ("azb", "az-zb"),
    ("aze", "az-az"),
    ("baq", "eu"),
    ("bel", "be"),
    ("ben", "bn"),
    ("bos", "bs"),
    ("bre", "br"),
    ("bul", "bg"),
    ("bur", "my"),
    ("cat", "ca"),
    ("ces", "cs"),
    ("chi", "zh"),
    ("cnr", "me"),
    ("cym", "cy"),
    ("cze", "cs"),
    ("dan", "da"),
    ("deu", "de"),
    ("dut", "nl"),
    ("ell", "el"),
    ("eng", "en"),
    ("epo", "eo"),
    ("est", "et"),
    ("eus", "eu"),
    ("fas", "fa"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("fre", "fr"),
    ("geo", "ka"),
    ("ger", "de"),
    ("gla", "gd"),
    ("gle", "ga"),
    ("glg", "gl"),
    ("gre", "el"),
    ("heb", "he"),
    ("hin", "hi"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("hye", "hy"),
    ("ibo", "ig"),
    ("ice", "is"),
    ("ina", "ia"),
    ("ind", "id"),
    ("isl", "is"),
    ("ita", "it"),
    ("jpn", "ja"),
    ("kan", "kn"),
    ("kat", "ka"),
    ("kaz", "kk"),
    ("khm", "km"),
    ("kor", "ko"),
    ("kur", "ku"),
    ("lav", "lv"),
    ("lit", "lt"),
    ("ltz", "lb"),
    ("mac", "mk"),
    ("mal", "ml"),
    ("mar", "mr"),
    ("may", "ms"),
    ("mkd", "mk"),
    ("mni", "ma"),
    ("mon", "mn"),
    ("msa", "ms"),
    ("mya", "my"),
    ("nav", "nv"),
    ("nep", "ne"),
    ("nld", "nl"),
    ("nor", "no"),
    ("oci", "oc"),
    ("ori", "or"),
    ("per", "fa"),
    ("pol", "pl"),
    ("por", "pt"),
    ("pus", "ps"),
    ("ron", "ro"),
    ("rum", "ro"),
    ("rus", "ru"),
    ("sat", "sx"),
    ("sin", "si"),
    ("slk", "sk"),
    ("slo", "sk"),
    ("slv", "sl"),
    ("sme", "se"),
    ("snd", "sd"),
    ("som", "so"),
    ("spa", "es"),
    ("sqi", "sq"),
    ("srp", "sr"),
    ("swa", "sw"),
    ("swe", "sv"),
    ("syr", "sy"),
    ("tam", "ta"),
    ("tat", "tt"),
    ("tel", "te"),
    ("tet", "tm-td"),
    ("tgl", "tl"),
    ("tha", "th"),
    ("tok", "tp"),
    ("tuk", "tk"),
    ("tur", "tr"),
    ("ukr", "uk"),
    ("urd", "ur"),
    ("uzb", "uz"),
    ("vie", "vi"),
    ("wel", "cy"),
    ("yue", "zh-ca"),
    ("zho", "zh"),
];

pub fn subtitle_language(raw: &str) -> Option<String> {
    let mut value = raw.trim().to_lowercase().replace('_', "-");
    value = match value.as_str() {
        "zh-hans" => "zh-cn".into(),
        "zh-hant" => "zh-tw".into(),
        _ => value,
    };
    if CODES.contains(&value.as_str()) {
        return Some(value);
    }
    if let Some((_, code)) = ISO3.iter().find(|(alias, _)| *alias == value) {
        return Some((*code).into());
    }
    if let Some((base, region)) = value.split_once('-') {
        let base = ISO3
            .iter()
            .find(|(alias, _)| *alias == base)
            .map(|(_, code)| *code)
            .unwrap_or(base);
        let exact = format!("{base}-{region}");
        if CODES.contains(&exact.as_str()) {
            return Some(exact);
        }
        if CODES.contains(&base) {
            return Some(base.into());
        }
    }
    None
}

pub fn sidecar_codes(code: &str) -> Vec<String> {
    let mut out = BTreeSet::from([code.to_string()]);
    for (alias, target) in ISO3 {
        if *target == code {
            out.insert((*alias).into());
        }
    }
    if let Some((base, region)) = code.split_once('-') {
        let prefixes = std::iter::once(base).chain(
            ISO3.iter()
                .filter_map(|(alias, target)| (*target == base).then_some(*alias)),
        );
        for prefix in prefixes {
            out.insert(format!("{prefix}-{}", region.to_lowercase()));
            out.insert(format!("{prefix}-{}", region.to_uppercase()));
            out.insert(format!("{prefix}_{}", region.to_lowercase()));
            out.insert(format!("{prefix}_{}", region.to_uppercase()));
        }
    }
    out.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSidecar {
    pub language: String,
    pub forced: bool,
    pub hearing_impaired: bool,
}

pub fn parse_sidecar_name(video_name: &str, sidecar_name: &str) -> Option<ParsedSidecar> {
    let video_stem = Path::new(video_name).file_stem()?.to_str()?;
    let prefix = format!("{video_stem}.");
    let rest = sidecar_name.strip_prefix(&prefix)?;
    let path = Path::new(rest);
    let extension = format!(".{}", path.extension()?.to_str()?.to_lowercase());
    if !SIDECAR_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?.to_lowercase();
    let mut pieces = stem.split('.');
    let language = subtitle_language(pieces.next()?)?;
    let mut forced = false;
    let mut hearing = false;
    static ALTERNATE: OnceLock<Regex> = OnceLock::new();
    let alternate = ALTERNATE.get_or_init(|| Regex::new(r"^alternate-[a-f0-9]{12}$").unwrap());
    for marker in pieces {
        match marker {
            "forced" => forced = true,
            "sdh" | "hi" | "cc" => hearing = true,
            "default" | "verified" => {}
            other if alternate.is_match(other) => {}
            _ => return None,
        }
    }
    Some(ParsedSidecar {
        language,
        forced,
        hearing_impaired: hearing,
    })
}

pub fn sidecar_matches(video_name: &str, sidecar_name: &str, policy: &SubtitlePolicy) -> bool {
    let Some(parsed) = parse_sidecar_name(video_name, sidecar_name) else {
        return false;
    };
    sidecar_codes(&policy.language)
        .iter()
        .any(|code| subtitle_language(code).as_deref() == Some(parsed.language.as_str()))
        && parsed.forced == policy.forced
        && !(policy.hearing == Hearing::Exclude && parsed.hearing_impaired)
}

pub fn has_matching_sidecar<'a>(
    video_name: &str,
    entries: impl IntoIterator<Item = &'a str>,
    policy: &SubtitlePolicy,
) -> bool {
    entries
        .into_iter()
        .take(4096)
        .any(|name| sidecar_matches(video_name, name, policy))
}

pub fn target_filename(
    video_name: &str,
    policy: &SubtitlePolicy,
    hearing_impaired: bool,
) -> String {
    let stem = Path::new(video_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(video_name);
    format!(
        "{stem}.{}{}{}.srt",
        policy.language,
        if policy.forced { ".forced" } else { "" },
        if hearing_impaired { ".sdh" } else { "" }
    )
}

/// Keeps actual writes outside core while preserving deterministic target naming.
pub fn publish_with<T, F>(
    video_name: &str,
    policy: &SubtitlePolicy,
    candidate: &Candidate,
    content: &[u8],
    writer: F,
) -> Result<T, SubtitleError>
where
    F: FnOnce(&str, &[u8]) -> Result<T, SubtitleError>,
{
    writer(
        &target_filename(video_name, policy, candidate.hearing_impaired),
        content,
    )
}

pub fn validate_preferences(value: &SubtitlePreferences) -> Result<(), SubtitleError> {
    if value.languages.is_empty()
        || value.languages.len() > 5
        || value.upgrade_days > 30
        || !(0..=100).contains(&value.min_score)
        || value
            .languages
            .iter()
            .any(|language| subtitle_language(language).as_deref() != Some(language.as_str()))
    {
        return Err(SubtitleError::Invalid(
            "Check the subtitle preferences.".into(),
        ));
    }
    Ok(())
}
pub fn validate_policy(value: &SubtitlePolicy) -> Result<(), SubtitleError> {
    if subtitle_language(&value.language).as_deref() != Some(value.language.as_str()) {
        return Err(SubtitleError::Invalid(
            "Choose a supported subtitle language.".into(),
        ));
    }
    Ok(())
}

pub fn initialize(db: &Connection) -> Result<(), SubtitleError> {
    db.execute_batch(SCHEMA)?;
    Ok(())
}
pub fn table_exists(db: &Connection, name: &str) -> Result<bool, SubtitleError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn settings(
    db: &Connection,
    catalog_id: Option<i64>,
) -> Result<SubtitlePreferences, SubtitleError> {
    if let Some(id) = catalog_id {
        if let Some(raw) = db
            .query_row(
                "SELECT policy FROM subtitle_title_policy WHERE catalog_id=?",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(serde_json::from_str(&raw)?);
        }
    }
    let raw = db
        .query_row(
            "SELECT value FROM engine_setting WHERE key='subtitle-policy'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(match raw {
        Some(value) => serde_json::from_str(&value)?,
        None => SubtitlePreferences::default(),
    })
}

pub fn save_preferences(
    db: &Connection,
    catalog_id: Option<i64>,
    value: &SubtitlePreferences,
) -> Result<(), SubtitleError> {
    validate_preferences(value)?;
    let mut value = value.clone();
    if catalog_id.is_some() {
        value.upgrade_days = 0;
    }
    let mut seen = HashSet::new();
    value.languages.retain(|code| seen.insert(code.clone()));
    let raw = serde_json::to_string(&value)?;
    if let Some(id) = catalog_id {
        db.execute("INSERT INTO subtitle_title_policy VALUES(?,?) ON CONFLICT(catalog_id) DO UPDATE SET policy=excluded.policy", params![id, raw])?;
    } else {
        db.execute("INSERT INTO engine_setting VALUES('subtitle-policy',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [raw])?;
    }
    Ok(())
}

pub fn inherit_preferences(db: &Connection, catalog_id: i64) -> Result<(), SubtitleError> {
    db.execute(
        "DELETE FROM subtitle_title_policy WHERE catalog_id=?",
        [catalog_id],
    )?;
    Ok(())
}

pub fn folder_languages(db: &Connection, folder_id: i64) -> Result<Vec<String>, SubtitleError> {
    if !table_exists(db, "subtitle_folder_language")? {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT language FROM subtitle_folder_language WHERE folder_id=? ORDER BY ordinal",
    )?;
    Ok(stmt
        .query_map([folder_id], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?)
}

pub fn save_folder_languages(
    db: &Connection,
    folder_id: i64,
    languages: &[String],
) -> Result<(), SubtitleError> {
    if languages.len() > 5
        || languages
            .iter()
            .any(|v| subtitle_language(v).as_deref() != Some(v.as_str()))
    {
        return Err(SubtitleError::Invalid(
            "Choose up to five supported subtitle languages.".into(),
        ));
    }
    db.execute(
        "DELETE FROM subtitle_folder_language WHERE folder_id=?",
        [folder_id],
    )?;
    let mut seen = HashSet::new();
    for (ordinal, language) in languages
        .iter()
        .filter(|v| seen.insert((*v).clone()))
        .enumerate()
    {
        db.execute(
            "INSERT INTO subtitle_folder_language VALUES(?,?,?)",
            params![folder_id, language, ordinal as i64],
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct NewSubtitleJob {
    pub id: String,
    pub actor_id: i64,
    pub catalog_id: i64,
    pub media: String,
    pub identity: Value,
    pub policy: SubtitlePolicy,
    pub signature: String,
    pub due: f64,
    pub updated: f64,
}
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleJob {
    pub id: String,
    pub actor_id: i64,
    pub catalog_id: i64,
    pub media: String,
    pub identity: Value,
    pub policy: SubtitlePolicy,
    pub signature: String,
    pub state: String,
    pub message: String,
    pub candidates: Vec<Candidate>,
    pub selected: Option<String>,
    pub attempts: i64,
    pub due: f64,
    pub updated: f64,
}

pub fn upsert_job(db: &Connection, job: &NewSubtitleJob) -> Result<(), SubtitleError> {
    let identity = serde_json::to_string(&job.identity)?;
    let policy = serde_json::to_string(&job.policy)?;
    db.execute(r#"INSERT INTO subtitle_job(id,actor_id,catalog_id,media,identity,policy,signature,state,message,due,updated)
VALUES(?,?,?,?,?,?,?,'queued','Waiting to search for subtitles.',?,?)
ON CONFLICT(catalog_id,media,policy) DO UPDATE SET actor_id=excluded.actor_id,identity=excluded.identity,signature=excluded.signature,state='queued',message=excluded.message,candidates='[]',selected=NULL,attempts=0,due=excluded.due,updated=excluded.updated"#,
        params![job.id, job.actor_id, job.catalog_id, job.media, identity, policy, job.signature, job.due, job.updated])?;
    Ok(())
}

pub fn load_job(db: &Connection, id: &str) -> Result<Option<SubtitleJob>, SubtitleError> {
    let raw = db.query_row("SELECT id,actor_id,catalog_id,media,identity,policy,signature,state,message,candidates,selected,attempts,due,updated FROM subtitle_job WHERE id=?", [id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?, row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?, row.get::<_, String>(9)?, row.get::<_, Option<String>>(10)?, row.get::<_, i64>(11)?, row.get::<_, f64>(12)?, row.get::<_, f64>(13)?))
    }).optional()?;
    raw.map(|r| {
        Ok(SubtitleJob {
            id: r.0,
            actor_id: r.1,
            catalog_id: r.2,
            media: r.3,
            identity: serde_json::from_str(&r.4)?,
            policy: serde_json::from_str(&r.5)?,
            signature: r.6,
            state: r.7,
            message: r.8,
            candidates: serde_json::from_str(&r.9)?,
            selected: r.10,
            attempts: r.11,
            due: r.12,
            updated: r.13,
        })
    })
    .transpose()
}

pub fn update_job_state(
    db: &Connection,
    id: &str,
    state: &str,
    message: &str,
    due: f64,
    updated: f64,
) -> Result<bool, SubtitleError> {
    Ok(db.execute(
        "UPDATE subtitle_job SET state=?,message=?,due=?,updated=? WHERE id=?",
        params![
            state,
            &message.chars().take(500).collect::<String>(),
            due,
            updated,
            id
        ],
    )? == 1)
}
pub fn save_candidates(
    db: &Connection,
    id: &str,
    candidates: &[Candidate],
    updated: f64,
) -> Result<bool, SubtitleError> {
    Ok(db.execute(
        "UPDATE subtitle_job SET candidates=?,updated=? WHERE id=?",
        params![serde_json::to_string(candidates)?, updated, id],
    )? == 1)
}
pub fn add_exclusion(
    db: &Connection,
    job_id: &str,
    provider: &str,
    file_id: &str,
) -> Result<(), SubtitleError> {
    if exclusions(db, job_id)?.len() >= MAX_EXCLUSIONS {
        return Err(SubtitleError::Invalid(
            "This search already skips 100 releases. Restore the skipped releases to start over."
                .into(),
        ));
    }
    db.execute(
        "INSERT OR IGNORE INTO subtitle_exclusion VALUES(?,?,?)",
        params![job_id, provider, file_id],
    )?;
    Ok(())
}
pub fn exclusions(
    db: &Connection,
    job_id: &str,
) -> Result<BTreeSet<(String, String)>, SubtitleError> {
    let mut stmt = db.prepare("SELECT provider,file_id FROM subtitle_exclusion WHERE job_id=?")?;
    Ok(stmt
        .query_map([job_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<BTreeSet<_>, _>>()?)
}
pub fn clear_exclusions(db: &Connection, job_id: &str) -> Result<(), SubtitleError> {
    db.execute("DELETE FROM subtitle_exclusion WHERE job_id=?", [job_id])?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitlePreview {
    pub job_id: String,
    pub identity: String,
    pub signature: String,
    pub content: Vec<u8>,
    pub before_sample: String,
    pub after_sample: String,
    pub expires: f64,
}
pub fn save_preview(db: &Connection, preview: &SubtitlePreview) -> Result<(), SubtitleError> {
    db.execute(
        "INSERT OR REPLACE INTO subtitle_preview VALUES(?,?,?,?,?,?,?)",
        params![
            preview.job_id,
            preview.identity,
            preview.signature,
            preview.content,
            preview.before_sample,
            preview.after_sample,
            preview.expires
        ],
    )?;
    Ok(())
}
pub fn load_preview(
    db: &Connection,
    job_id: &str,
) -> Result<Option<SubtitlePreview>, SubtitleError> {
    Ok(db.query_row("SELECT job_id,identity,signature,content,before_sample,after_sample,expires FROM subtitle_preview WHERE job_id=?",[job_id],|r|Ok(SubtitlePreview{job_id:r.get(0)?,identity:r.get(1)?,signature:r.get(2)?,content:r.get(3)?,before_sample:r.get(4)?,after_sample:r.get(5)?,expires:r.get(6)?})).optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    #[test]
    fn language_matching_normalizes_iso_and_regions_without_inventing_regions() {
        assert_eq!(subtitle_language(" afr "), Some("af".into()));
        assert_eq!(subtitle_language("por-BR"), Some("pt-br".into()));
        assert_eq!(subtitle_language("zh_Hant"), Some("zh-tw".into()));
        assert_eq!(subtitle_language("chi"), Some("zh".into()));
        assert_ne!(subtitle_language("chi"), Some("zh-cn".into()));
        assert_eq!(subtitle_language("unknown"), None);
        assert!(sidecar_codes("af").contains(&"afr".to_string()));
        assert!(sidecar_codes("pt-br").contains(&"por-BR".to_string()));
        assert!(!sidecar_codes("pt-br").contains(&"por".to_string()));
    }

    #[test]
    fn filename_parser_keeps_video_stem_exact_and_understands_markers() {
        let parsed = parse_sidecar_name("Movie.Name.mkv", "Movie.Name.ENG.forced.SDH.srt").unwrap();
        assert_eq!(parsed.language, "en");
        assert!(parsed.forced);
        assert!(parsed.hearing_impaired);
        assert!(parse_sidecar_name("Movie.Name.mkv", "movie.name.en.srt").is_none());
        assert!(parse_sidecar_name("Movie.Name.mkv", "Movie.Name.en.bad.srt").is_none());
        assert!(sidecar_matches(
            "Movie.Name.mkv",
            "Movie.Name.en.default.srt",
            &policy("en", false, Hearing::Any)
        ));
        assert!(!sidecar_matches(
            "Movie.Name.mkv",
            "Movie.Name.en.sdh.srt",
            &policy("en", false, Hearing::Exclude)
        ));
        assert_eq!(
            target_filename("Movie.Name.mkv", &policy("en", true, Hearing::Any), true),
            "Movie.Name.en.forced.sdh.srt"
        );
    }

    fn candidate(
        provider: &str,
        file_id: &str,
        exact: bool,
        hash_match: bool,
        hi: bool,
        downloads: u64,
    ) -> Candidate {
        Candidate {
            provider: provider.into(),
            file_id: json!(file_id),
            release: file_id.into(),
            language: "en".into(),
            hearing_impaired: hi,
            forced: false,
            exact,
            hash_match,
            downloads,
            extra: json!({}),
        }
    }

    struct FixtureProvider {
        name: &'static str,
        rows: Vec<Candidate>,
        fail: bool,
    }
    impl SubtitleProvider for FixtureProvider {
        fn id(&self) -> &str {
            self.name
        }
        fn search(
            &self,
            _: &SubtitleIdentity,
            _: &SubtitlePolicy,
        ) -> Result<Vec<Candidate>, ProviderError> {
            if self.fail {
                Err(ProviderError::Unavailable("offline".into()))
            } else {
                Ok(self.rows.clone())
            }
        }
        fn download(&self, _: &Candidate) -> Result<Vec<u8>, ProviderError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn provider_results_are_scored_deduplicated_and_selected() {
        let providers: Vec<Box<dyn SubtitleProvider>> = vec![
            Box::new(FixtureProvider {
                name: "one",
                fail: false,
                rows: vec![
                    candidate("one", "popular", false, false, false, 500),
                    candidate("one", "hash", true, true, false, 1),
                    candidate("one", "hash", true, true, false, 1),
                ],
            }),
            Box::new(FixtureProvider {
                name: "two",
                fail: true,
                rows: vec![],
            }),
        ];
        let result = search_providers(
            &providers,
            &SubtitleIdentity::default(),
            &policy("en", false, Hearing::Prefer),
        )
        .unwrap();
        assert!(result.partial);
        assert_eq!(result.candidates.len(), 2);
        assert_eq!(result.candidates[0].file_id, json!("hash"));
        assert_eq!(
            select_automatic(&result.candidates).unwrap().file_id,
            json!("hash")
        );
    }

    #[test]
    fn sqlite_state_uses_python_tables_and_round_trips_policy_jobs_and_exclusions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE catalog(id INTEGER PRIMARY KEY); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); INSERT INTO catalog VALUES(7);").unwrap();
        initialize(&db).unwrap();
        let saved = SubtitlePreferences {
            enabled: true,
            languages: vec!["en".into(), "pt-br".into()],
            hearing: Hearing::Prefer,
            forced: false,
            skip_matching_audio: true,
            upgrade_days: 5,
            min_score: 20,
        };
        save_preferences(&db, None, &saved).unwrap();
        assert_eq!(settings(&db, None).unwrap(), saved);
        let title = SubtitlePreferences {
            enabled: false,
            languages: vec!["fr".into()],
            ..SubtitlePreferences::default()
        };
        save_preferences(&db, Some(7), &title).unwrap();
        assert_eq!(settings(&db, Some(7)).unwrap(), title);

        let job = NewSubtitleJob {
            id: "0123456789abcdef0123456789abcdef".into(),
            actor_id: 3,
            catalog_id: 7,
            media: "Movie/Movie.mkv".into(),
            identity: json!({"scan":"x"}),
            policy: policy("fr", false, Hearing::Any),
            signature: "sig".into(),
            due: 10.0,
            updated: 11.0,
        };
        upsert_job(&db, &job).unwrap();
        let loaded = load_job(&db, &job.id).unwrap().unwrap();
        assert_eq!(loaded.state, "queued");
        assert_eq!(loaded.media, job.media);
        let numeric = Candidate {
            provider: "opensubtitles".into(),
            file_id: json!(42),
            release: "Movie.Release".into(),
            language: "fr".into(),
            hearing_impaired: false,
            forced: false,
            exact: true,
            hash_match: true,
            downloads: 9,
            extra: json!({}),
        };
        save_candidates(&db, &job.id, std::slice::from_ref(&numeric), 12.0).unwrap();
        update_job_state(&db, &job.id, "review", "Choose a release.", 13.0, 12.0).unwrap();
        let loaded = load_job(&db, &job.id).unwrap().unwrap();
        assert_eq!(loaded.candidates, vec![numeric]);
        assert_eq!(loaded.state, "review");
        assert_eq!(
            serde_json::to_value(&loaded.candidates[0]).unwrap()["fileId"],
            json!(42)
        );
        let preview = SubtitlePreview {
            job_id: job.id.clone(),
            identity: "identity".into(),
            signature: "sig".into(),
            content: b"subtitle".to_vec(),
            before_sample: "[]".into(),
            after_sample: "[]".into(),
            expires: 99.0,
        };
        save_preview(&db, &preview).unwrap();
        assert_eq!(load_preview(&db, &job.id).unwrap(), Some(preview));
        add_exclusion(&db, &job.id, "fixture", "42").unwrap();
        assert!(
            exclusions(&db, &job.id)
                .unwrap()
                .contains(&("fixture".into(), "42".into()))
        );
        assert!(table_exists(&db, "subtitle_preview").unwrap());
    }

    #[test]
    fn candidate_score_prefers_matching_release_and_rejects_mismatch() {
        let video = "Example.Film.2020.1080p.BluRay.x264-GROUP.mkv";
        let good = Candidate {
            provider: "opensubtitles".into(),
            file_id: json!(1),
            release: "Example.Film.2020.1080p.BluRay.x264-GROUP".into(),
            language: "en".into(),
            hearing_impaired: false,
            forced: false,
            exact: true,
            hash_match: false,
            downloads: 0,
            extra: json!({}),
        };
        let bad = Candidate {
            release: "Completely.Other.Movie.1999.DVDRip".into(),
            file_id: json!(2),
            ..good.clone()
        };
        assert!(release_score(video, &good.release) >= 90);
        assert!(release_score(video, &bad.release) <= 20);
        assert!(score_candidate(video, &good) > score_candidate(video, &bad));
        let kept = filter_by_score(vec![good.clone(), bad.clone()], Some(video), 50);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].file_id, json!(1));
        // Zero minimum keeps everything.
        assert_eq!(filter_by_score(vec![good, bad], Some(video), 0).len(), 2);
        let ranked = rank_by_score(
            vec![
                Candidate {
                    provider: "opensubtitles".into(),
                    file_id: json!(2),
                    release: "Completely.Other.Movie.1999.DVDRip".into(),
                    language: "en".into(),
                    hearing_impaired: false,
                    forced: false,
                    exact: false,
                    hash_match: false,
                    downloads: 0,
                    extra: json!({}),
                },
                Candidate {
                    provider: "opensubtitles".into(),
                    file_id: json!(1),
                    release: "Example.Film.2020.1080p.BluRay.x264-GROUP".into(),
                    language: "en".into(),
                    hearing_impaired: false,
                    forced: false,
                    exact: false,
                    hash_match: false,
                    downloads: 0,
                    extra: json!({}),
                },
            ],
            video,
        );
        assert_eq!(ranked[0].file_id, json!(1));
    }

    #[test]
    fn tag_assigned_language_profile_applies_unless_title_overrides() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE user_tag(id INTEGER PRIMARY KEY,name TEXT NOT NULL,color TEXT NOT NULL DEFAULT '',created REAL NOT NULL DEFAULT 0);
             CREATE TABLE catalog_tag(tag_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,PRIMARY KEY(tag_id,catalog_id));
             INSERT INTO catalog VALUES(7); INSERT INTO user_tag(id,name) VALUES(3,'spanish');
             INSERT INTO catalog_tag VALUES(3,7);",
        )
        .unwrap();
        initialize(&db).unwrap();
        assert_eq!(tag_profile(&db, 3).unwrap(), None);
        let saved = save_tag_profile(&db, 3, &["es".into(), "spa".into()]).unwrap();
        assert_eq!(saved, vec!["es".to_string()]);
        assert_eq!(tag_profile(&db, 3).unwrap(), Some(vec!["es".to_string()]));
        assert!(save_tag_profile(&db, 99, &["es".into()]).is_err());
        assert!(save_tag_profile(&db, 3, &["xx".into()]).is_err());
        assert_eq!(
            tag_languages_for_title(&db, 7).unwrap(),
            Some(vec!["es".to_string()])
        );
        let (_, languages) = effective_languages(&db, 7).unwrap();
        assert_eq!(languages, vec!["es".to_string()]);
        // An explicit title policy still wins over the tag profile.
        let title = SubtitlePreferences {
            languages: vec!["fr".into()],
            ..SubtitlePreferences::default()
        };
        save_preferences(&db, Some(7), &title).unwrap();
        let (_, languages) = effective_languages(&db, 7).unwrap();
        assert_eq!(languages, vec!["fr".to_string()]);
        delete_tag_profile(&db, 3).unwrap();
        assert!(tag_profiles(&db).unwrap().is_empty());
    }

    #[test]
    fn provider_backoff_skips_calls_after_repeated_misses_and_clears_on_hit() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);")
            .unwrap();
        initialize(&db).unwrap();
        let now = 1_000.0;
        assert!(provider_ready(&db, "opensubtitles", "en", now).unwrap());
        record_provider_outcome(&db, "opensubtitles", "en", false, now).unwrap();
        // First miss does not back off yet.
        assert!(provider_ready(&db, "opensubtitles", "en", now).unwrap());
        record_provider_outcome(&db, "opensubtitles", "en", false, now).unwrap();
        assert!(!provider_ready(&db, "opensubtitles", "en", now + 10.0).unwrap());
        assert!(provider_ready(&db, "opensubtitles", "en", now + BACKOFF_BASE_SECONDS + 1.0).unwrap());
        // Other languages are unaffected.
        assert!(provider_ready(&db, "opensubtitles", "fr", now).unwrap());
        let rows = backoff_rows(&db).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["misses"], json!(2));
        record_provider_outcome(&db, "opensubtitles", "en", true, now + 5.0).unwrap();
        assert!(provider_ready(&db, "opensubtitles", "en", now + 5.0).unwrap());
        assert!(backoff_rows(&db).unwrap().is_empty());
    }

    #[test]
    fn post_download_hook_receives_path_and_language_and_records_attempt() {
        let dir = std::env::temp_dir().join(format!("soh-sub-hook-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("hook.log");
        let subtitle = dir.join("Movie.en.srt");
        std::fs::write(&subtitle, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);")
            .unwrap();
        initialize(&db).unwrap();
        // No hook configured -> no attempt.
        assert!(run_post_download_hook(&db, "job1", subtitle.to_str().unwrap(), "en", 5.0)
            .unwrap()
            .is_none());
        let command = format!(
            "printf '%s|%s' \"$SOH_SUBTITLE_PATH\" \"$SOH_LANGUAGE\" > {}",
            marker.display()
        );
        save_hook_settings(&db, &command, Some(5)).unwrap();
        let attempt = run_post_download_hook(&db, "job1", subtitle.to_str().unwrap(), "en", 6.0)
            .unwrap()
            .unwrap();
        assert_eq!(attempt.exit_code, Some(0));
        assert!(!attempt.timed_out);
        assert_eq!(attempt.job_id, "job1");
        let recorded = std::fs::read_to_string(&marker).unwrap();
        assert!(recorded.contains(subtitle.to_str().unwrap()));
        assert!(recorded.ends_with("|en"));
        let rows = hook_attempts(&db, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].language, "en");
        // Clearing the hook removes it.
        save_hook_settings(&db, "  ", None).unwrap();
        assert!(hook_settings(&db).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn policy(language: &str, forced: bool, hearing: Hearing) -> SubtitlePolicy {
        SubtitlePolicy {
            language: language.into(),
            hearing,
            forced,
            upgrade: false,
            automatic_upgrade: false,
        }
    }
}
