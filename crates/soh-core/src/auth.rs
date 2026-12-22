//! Authentication, session lifecycle and the read-only state shown by
//! `GET /api/session`, mirroring `storiesonhand_web/app.py` and
//! `storiesonhand_core/{local_accounts,privileges,content_policy,media_types}.py`.
//!
//! Compatibility contract:
//! * owner sessions live in `owner_session` keyed by
//!   `sha256("storiesonhand-owner-session\0" + token)` and expire after 7 days
//!   (`OWNER_SESSION_SECONDS`);
//! * local sessions live in `local_session` keyed by `sha256(token)` with a
//!   REAL expiry and a 43-character URL-safe token;
//! * passwords are verified against Werkzeug hashes (`crate::password`).

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::db::Db;
use crate::error::Result;
use crate::password::verify_password;

pub const OWNER_SESSION_SECONDS: i64 = 7 * 24 * 3600;
/// Local account sessions share the owner lifetime (`OWNER_SESSION_SECONDS`
/// is passed to `LocalAccounts` in `app.py`).
pub const LOCAL_SESSION_SECONDS: i64 = OWNER_SESSION_SECONDS;
/// Media-server sign-in proofs are revalidated against the provider every
/// 300 seconds by the Python application.
pub const MEDIA_SESSION_RECHECK_SECONDS: i64 = 300;

pub const KINDS: [&str; 9] = [
    "movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon",
];
const MOVIE_RATINGS: [&str; 5] = ["G", "PG", "PG-13", "R", "NC-17"];
const TV_RATINGS: [&str; 7] = ["TV-Y", "TV-G", "TV-Y7", "TV-Y7-FV", "TV-PG", "TV-14", "TV-MA"];
pub const CAPABILITIES: [(&str, &str); 6] = [
    ("requests.view", "View the request queue"),
    ("requests.approve", "Approve or decline requests"),
    ("requests.manage", "Retry requests and choose versions"),
    ("issues.view", "View reported issues"),
    ("issues.reply", "Reply to reported issues"),
    ("issues.resolve", "Resolve or reopen issues"),
];

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub can_request: bool,
}

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `sha256("storiesonhand-owner-session\0" + token)` (hex).
pub fn owner_token_hash(token: &str) -> String {
    let mut data = Vec::with_capacity(28 + token.len());
    data.extend_from_slice(b"storiesonhand-owner-session\0");
    data.extend_from_slice(token.as_bytes());
    sha256_hex(&data)
}

/// `hashlib.sha256(token.encode()).hexdigest()` used by `local_accounts.py`.
pub fn session_digest(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

/// `secrets.token_urlsafe(nbytes)` equivalent (unpadded base64url).
pub fn url_token(nbytes: usize) -> String {
    let mut bytes = vec![0u8; nbytes];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Local session tokens must be exactly 43 URL-safe characters.
pub fn valid_local_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            params![name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<(User, Option<i64>)> {
    Ok((
        User {
            id: row.get("id")?,
            username: row.get("username")?,
            display_name: row.get("display_name")?,
            is_admin: row.get::<_, i64>("is_admin")? != 0,
            can_request: row.get::<_, i64>("can_request")? != 0,
        },
        row.get::<_, Option<i64>>("merged_into")?,
    ))
}

/// Load the account row by id. Returns `None` for merged accounts, matching
/// `Accounts.get()`.
pub fn get_user(conn: &Connection, id: i64) -> Result<Option<User>> {
    if !has_table(conn, "gather_user")? {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT id, username, display_name, is_admin, can_request, disabled, merged_into \
             FROM gather_user WHERE id=?",
            params![id],
            |row| {
                let (user, merged) = row_to_user(row)?;
                Ok((user, row.get::<_, i64>("disabled")?, merged))
            },
        )
        .optional()?;
    Ok(match row {
        Some((user, 0, None)) => Some(user),
        _ => None,
    })
}

/// Whether a stored local session token is still valid for `user_id`.
pub fn local_session_valid(conn: &Connection, token: &str, user_id: i64) -> Result<bool> {
    if !valid_local_token(token) || !has_table(conn, "local_session")? {
        return Ok(false);
    }
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM local_session WHERE digest=? AND user_id=? AND expires>?",
            params![session_digest(token), user_id, now_secs()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Delete a local session digest (logout).
pub fn local_logout(db: &Db, token: &str) -> Result<()> {
    if !valid_local_token(token) {
        return Ok(());
    }
    db.write(|conn| {
        conn.execute("DELETE FROM local_session WHERE digest=?", params![session_digest(token)])?;
        Ok(())
    })
}

/// Verify a local account password and mint a session token.
///
/// Mirrors `LocalAccounts.login`: the stored row is read and the password
/// verified outside the write lock, then re-checked inside `BEGIN IMMEDIATE`
/// so a concurrent password reset or account disable cannot be raced.
pub fn local_login(
    db: &Db,
    username: &str,
    password: &str,
    dummy_hash: &str,
) -> Result<Option<(i64, String)>> {
    const QUERY: &str = "SELECT l.user_id, l.password_hash FROM local_identity l \
                         JOIN gather_user u ON u.id = l.user_id \
                         WHERE l.username=? AND u.disabled=0 AND u.merged_into IS NULL";
    let row = {
        let conn = db.read()?;
        if !has_table(&conn, "local_identity")? {
            None
        } else {
            conn.query_row(QUERY, params![username], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        }
    };
    let candidate = row.as_ref().map(|(_, hash)| hash.as_str()).unwrap_or(dummy_hash);
    let verified = verify_password(candidate, password);
    let Some(row) = row else { return Ok(None) };
    if !verified {
        return Ok(None);
    }
    db.write(|conn| {
        let live: Option<(i64, String)> = conn
            .query_row(QUERY, params![username], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?;
        if live.as_ref() != Some(&row) {
            return Ok(None);
        }
        let stamp = now_secs();
        conn.execute("DELETE FROM local_session WHERE expires<=?", params![stamp])?;
        let token = url_token(32);
        conn.execute(
            "INSERT INTO local_session VALUES(?,?,?)",
            params![session_digest(&token), row.0, stamp + LOCAL_SESSION_SECONDS as f64],
        )?;
        Ok(Some((row.0, token)))
    })
}

/// Mint a local session token for an already-verified account (used by OIDC
/// and proxy delegation after they resolve an identity to a member).
pub fn mint_local_session(db: &Db, user_id: i64) -> Result<String> {
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS local_session(
                digest TEXT PRIMARY KEY,
                user_id INTEGER NOT NULL REFERENCES gather_user(id),
                expires REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS local_session_user ON local_session(user_id);",
        )?;
        let stamp = now_secs();
        conn.execute("DELETE FROM local_session WHERE expires<=?", params![stamp])?;
        let token = url_token(32);
        conn.execute(
            "INSERT INTO local_session VALUES(?,?,?)",
            params![session_digest(&token), user_id, stamp + LOCAL_SESSION_SECONDS as f64],
        )?;
        Ok(token)
    })
}

/// Mint an owner session token and prune expired ones.
pub fn owner_login(db: &Db) -> Result<String> {
    db.write(|conn| {
        let stamp = now_secs();
        conn.execute(
            "DELETE FROM owner_session WHERE created<?",
            params![stamp - OWNER_SESSION_SECONDS as f64],
        )?;
        let token = url_token(32);
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            params![owner_token_hash(&token), stamp, stamp],
        )?;
        Ok(token)
    })
}

pub fn owner_logout(db: &Db, token: &str) -> Result<()> {
    db.write(|conn| {
        conn.execute(
            "DELETE FROM owner_session WHERE token_hash=?",
            params![owner_token_hash(token)],
        )?;
        Ok(())
    })
}

/// Remove a media-server sign-in proof (logout).
pub fn delete_media_session(db: &Db, proof: &str) -> Result<()> {
    let conn = db.read()?;
    if !has_table(&conn, "media_auth_session")? {
        return Ok(());
    }
    drop(conn);
    db.write(|conn| {
        conn.execute("DELETE FROM media_auth_session WHERE id=?", params![proof])?;
        Ok(())
    })
}

/// Resolve the signed-in user from a decoded session map, following
/// `load_user()` in `app.py`. Returns `None` when the session must be cleared.
pub fn load_user(db: &Db, session: &Map<String, Value>) -> Result<Option<User>> {
    load_user_inner(db, session, None)
}

/// Resolve the signed-in user with live media-provider revalidation. Stale
/// Plex/Emby/Jellyfin proofs (older than 300 s) are checked against the
/// configured provider; rejection revokes the proof, temporary outages return
/// an error without silently signing the user out.
pub fn load_user_with_config(
    db: &Db,
    session: &Map<String, Value>,
    config: &Value,
    secret: &str,
) -> Result<Option<User>> {
    load_user_inner(db, session, Some((config, secret)))
}

fn load_user_inner(
    db: &Db,
    session: &Map<String, Value>,
    media: Option<(&Value, &str)>,
) -> Result<Option<User>> {
    let Some(identity) = session.get("user_id").and_then(Value::as_i64) else {
        return Ok(None);
    };
    let user = {
        let conn = db.read()?;
        get_user(&conn, identity)?
    };
    let Some(user) = user else { return Ok(None) };

    // An API-key request has already been authenticated by the HTTP guard
    // (`api_key_id` is only ever set there from a verified key row); the key's
    // owning account acts without a cookie/session proof.
    if session.get("api_key_id").and_then(Value::as_i64).is_some() {
        return Ok(Some(user));
    }

    // Local-address bypass is only ever inserted by the HTTP guard after the
    // client address and the local-address policy were verified.
    if session.get("local_bypass").and_then(Value::as_bool) == Some(true) {
        return Ok(Some(user));
    }

    // Reverse-proxy header delegation is verified per request by the HTTP
    // guard (configured header, trusted peer allowlist) and never persisted
    // into the session cookie.
    if session.get("proxy_bypass").and_then(Value::as_bool) == Some(true) {
        return Ok(Some(user));
    }

    if let Some(proof) = session.get("media_session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let conn = db.read()?;
        if !has_table(&conn, "media_auth_session")? {
            return Ok(None);
        }
        if let Some((config, secret)) = media {
            let sessions = crate::web_core_misc::MediaSessions::new(&conn, secret)
                .map_err(|e| crate::Error::Invalid(e.to_string()))?;
            let auth = crate::web_core_misc::MediaAuth::new(config)
                .map_err(|e| crate::Error::Invalid(e.to_string()))?;
            return match crate::web_core_misc::validate_media_session(
                &sessions,
                &auth,
                proof,
                identity,
            ) {
                Ok(Some(_)) => Ok(Some(user)),
                Ok(None) => Ok(None),
                Err(error) => Err(crate::Error::Invalid(error.to_string())),
            };
        }
        // Without configuration (low-level callers), honour the cached check
        // timestamp rather than contacting a provider.
        let row: Option<(f64, f64)> = conn
            .query_row(
                "SELECT checked, expires FROM media_auth_session WHERE id=? AND user_id=? AND expires>?",
                params![proof, identity, now_secs()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        return Ok(match row {
            Some((checked, _)) if now_secs() - checked < MEDIA_SESSION_RECHECK_SECONDS as f64 => Some(user),
            _ => None,
        });
    }

    if let Some(token) = session.get("local_session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let conn = db.read()?;
        return Ok(if local_session_valid(&conn, token, identity)? { Some(user) } else { None });
    }

    if identity != 1 {
        return Ok(None);
    }
    let Some(token) = session.get("owner_session").and_then(Value::as_str) else {
        return Ok(None);
    };
    let hash = owner_token_hash(token);
    let now = now_secs();
    let row: Option<(f64, f64)> = {
        let conn = db.read()?;
        conn.query_row(
            "SELECT created, seen FROM owner_session WHERE token_hash=?",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    };
    let Some((created, seen)) = row else { return Ok(None) };
    if created < now - OWNER_SESSION_SECONDS as f64 {
        return Ok(None);
    }
    if now - seen >= 300.0 {
        db.write(|conn| {
            conn.execute("UPDATE owner_session SET seen=? WHERE token_hash=?", params![now, hash])?;
            Ok(())
        })?;
    }
    Ok(Some(user))
}

/// Capability map for a user, mirroring `privileges.capabilities()` + `allows()`.
pub fn capabilities(conn: &Connection, user: &User) -> Result<Value> {
    let live: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT is_admin, disabled, merged_into FROM gather_user WHERE id=?",
            params![user.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let active = matches!(live, Some((_, 0, None)));
    let admin = active && live.map(|row| row.0 != 0).unwrap_or(false);
    let mut map = Map::new();
    for (name, _) in CAPABILITIES {
        let allowed = if !active {
            false
        } else if admin {
            true
        } else if has_table(conn, "user_privilege")? {
            conn.query_row(
                "SELECT 1 FROM user_privilege p JOIN gather_user u ON u.id=p.user_id \
                 WHERE p.user_id=? AND p.capability=? AND u.disabled=0 AND u.merged_into IS NULL",
                params![user.id, name],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
        } else {
            false
        };
        map.insert(name.to_string(), Value::Bool(allowed));
    }
    Ok(Value::Object(map))
}

fn manhwa_allowed(policy: &Value) -> bool {
    let age = policy.get("age").and_then(Value::as_i64);
    if age.is_some_and(|a| a < 13) {
        return false;
    }
    let movie = policy.get("movieRating").and_then(Value::as_str);
    if let Some(rating) = movie {
        if MOVIE_RATINGS.iter().position(|r| *r == rating).is_some_and(|i| i < 2) {
            return false;
        }
    }
    let tv = policy.get("tvRating").and_then(Value::as_str);
    if age.is_none() && movie.is_none() && tv.is_some() {
        if tv.and_then(|r| TV_RATINGS.iter().position(|x| *x == r)).is_some_and(|i| i < 5) {
            return false;
        }
    }
    true
}

/// Content policy for a user, mirroring `ContentPolicies.get()`.
pub fn content_policy(conn: &Connection, user_id: i64) -> Result<Value> {
    let stored: Option<String> = if has_table(conn, "user_content_policy")? {
        conn.query_row(
            "SELECT settings FROM user_content_policy WHERE user_id=?",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    let mut policy = match stored.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(map)) => map,
        _ => {
            let mut map = Map::new();
            map.insert("age".into(), Value::Null);
            map.insert("allowedKinds".into(), json!(KINDS));
            map.insert("movieRating".into(), Value::Null);
            map.insert("tvRating".into(), Value::Null);
            map
        }
    };
    policy.entry("matureSources").or_insert(Value::Bool(false));
    let restricted_movie = policy
        .get("movieRating")
        .and_then(Value::as_str)
        .is_some_and(|r| matches!(r, "G" | "PG" | "PG-13"));
    let restricted_tv = policy
        .get("tvRating")
        .and_then(Value::as_str)
        .is_some_and(|r| matches!(r, "TV-Y" | "TV-G" | "TV-Y7" | "TV-Y7-FV" | "TV-PG" | "TV-14"));
    if restricted_movie || restricted_tv {
        policy.insert("matureSources".into(), Value::Bool(false));
    }
    let value = Value::Object(policy);
    let kinds: Vec<String> = value
        .get("allowedKinds")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter(|k| *k != "manhwa" || manhwa_allowed(&value))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut out = value.as_object().cloned().unwrap_or_default();
    out.insert("visibleKinds".into(), json!(kinds));
    Ok(Value::Object(out))
}

/// Normalize a media-type list the same way `MediaTypes.normalize()` does.
pub fn normalize_kinds(value: &Value) -> Option<Vec<String>> {
    let list = value.as_array()?;
    if list.is_empty() || list.len() > KINDS.len() {
        return None;
    }
    let mut chosen = Vec::new();
    for item in list {
        let kind = item.as_str()?;
        if !KINDS.contains(&kind) || chosen.iter().any(|k| k == kind) {
            return None;
        }
        chosen.push(kind.to_string());
    }
    Some(KINDS.iter().filter(|k| chosen.iter().any(|c| c == *k)).map(|k| k.to_string()).collect())
}

/// `MediaTypes.get()`: `engine_setting['visible-media-types']` or all kinds.
pub fn visible_media_kinds(conn: &Connection) -> Result<Vec<String>> {
    if !has_table(conn, "engine_setting")? {
        return Ok(KINDS.iter().map(|k| k.to_string()).collect());
    }
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='visible-media-types'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(text) = stored {
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(kinds) = normalize_kinds(&parsed) {
                return Ok(kinds);
            }
        }
    }
    Ok(KINDS.iter().map(|k| k.to_string()).collect())
}

fn engine_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    if !has_table(conn, "engine_setting")? {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT value FROM engine_setting WHERE key=?", params![key], |r| r.get(0))
        .optional()?)
}

/// `Jobs.enabled()`: literal `'true'` in `engine_setting['enabled']`.
pub fn jobs_enabled(conn: &Connection) -> Result<bool> {
    Ok(engine_setting(conn, "enabled")?.as_deref() == Some("true"))
}

/// `onboarding.required(db, config)`.
pub fn onboarding_required(conn: &Connection, config: &Config) -> Result<bool> {
    let flag = config
        .raw
        .get("initial_setup_required")
        .map(|v| match v {
            Value::Bool(b) => *b,
            Value::Null => false,
            _ => true,
        })
        .unwrap_or(false);
    Ok(flag && engine_setting(conn, "onboarding-complete")?.as_deref() != Some("1"))
}

/// `media.enabled()`: providers with a configured `server_id`.
pub fn media_providers(config: &Config) -> Vec<String> {
    let providers = config.raw.get("media_providers");
    ["plex", "emby", "jellyfin"]
        .iter()
        .filter(|key| {
            providers
                .and_then(|p| p.get(**key))
                .and_then(|p| p.get("server_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
        })
        .map(|k| k.to_string())
        .collect()
}

/// `public_readers(config)`: reader links that are safe to show as-is.
pub fn public_readers(config: &Config) -> Vec<Value> {
    let mut links = Vec::new();
    for (key, label) in [("kavita", "Kavita"), ("grimmory", "Grimmory"), ("audiobookshelf", "Audiobooks")] {
        let Some(service) = config
            .raw
            .get("services")
            .and_then(|s| s.get(key))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let has_url = service.get("url").and_then(Value::as_str).is_some_and(|u| !u.is_empty());
        if !has_url {
            continue;
        }
        let Some(url) = service.get("public_url").and_then(Value::as_str) else { continue };
        if !valid_public_reader_url(url) {
            continue;
        }
        links.push(json!({"provider": key, "name": label, "url": url.trim_end_matches('/')}));
    }
    links
}

fn valid_public_reader_url(url: &str) -> bool {
    if url.is_empty() || url.len() > 500 || url.chars().any(|c| (c as u32) < 33) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    if rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() {
        return false;
    }
    if let Some(port) = authority.split_once(':').map(|(_, p)| p) {
        if !port.is_empty() && port.parse::<u16>().is_err() {
            return false;
        }
    }
    true
}

/// Decrypted `instance.enc` document, or an empty object when absent or
/// unreadable. Never exposed to clients directly.
pub fn instance_document(config: &Config) -> Value {
    let path = config.data_dir.join("instance.enc");
    let mut doc = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let cipher = crate::crypto::StoreCipher::new(&config.session_secret, crate::crypto::Store::InstanceSettings);
            cipher.decrypt_json(text.trim()).unwrap_or_else(|_| json!({}))
        }
        Err(_) => json!({}),
    };
    crate::config::apply_instance_env_with(&mut doc, |key| std::env::var(key).ok());
    doc
}

/// Encrypted instance settings (`instance.enc`), returning only the public
/// fields (`InstanceSettings.public()`).
pub fn instance_public(config: &Config) -> Value {
    let doc = instance_document(config);
    let name = doc
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Stories on Hand")
        .to_string();
    let welcome = doc
        .get("welcome")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    json!({"name": name, "welcome": welcome})
}

