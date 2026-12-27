//! M2 administration services: media types, delegated privileges, user
//! preferences, instance settings, account access and the admin user directory.
//!
//! Mirrors `storiesonhand_core/{media_types,privileges,languages,accounts}.py`,
//! `storiesonhand_web/instance_settings.py` and the matching `/api/admin/*`
//! handlers in `storiesonhand_web/app.py`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use crate::config::hostname_only;

use crate::auth::{self, KINDS, User, has_table, now_secs};
use crate::config::Config;
use crate::crypto::{Store, StoreCipher};
use crate::db::Db;
use crate::error::{Error, Result};

pub const LANGUAGES: [(&str, &str); 31] = [
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("tr", "Turkish"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("ro", "Romanian"),
    ("hu", "Hungarian"),
    ("he", "Hebrew"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("id", "Indonesian"),
    ("el", "Greek"),
    ("fa", "Persian"),
    ("bn", "Bengali"),
    ("ta", "Tamil"),
];

const LANGUAGE_ALIASES: [(&str, &str); 48] = [
    ("eng", "en"), ("spa", "es"), ("fre", "fr"), ("fra", "fr"), ("ger", "de"), ("deu", "de"),
    ("ita", "it"), ("por", "pt"), ("dut", "nl"), ("nld", "nl"), ("pol", "pl"), ("rus", "ru"),
    ("ukr", "uk"), ("jpn", "ja"), ("jap", "ja"), ("kor", "ko"), ("chi", "zh"), ("zho", "zh"),
    ("cmn", "zh"), ("yue", "zh"), ("ara", "ar"), ("hin", "hi"), ("tur", "tr"), ("swe", "sv"),
    ("nor", "no"), ("nob", "no"), ("nb", "no"), ("nno", "no"), ("nn", "no"), ("dan", "da"),
    ("fin", "fi"), ("cze", "cs"), ("ces", "cs"), ("rum", "ro"), ("ron", "ro"), ("hun", "hu"),
    ("heb", "he"), ("tha", "th"), ("vie", "vi"), ("ind", "id"), ("gre", "el"), ("ell", "el"),
    ("per", "fa"), ("fas", "fa"), ("ben", "bn"), ("tam", "ta"), ("nb", "no"), ("nn", "no"),
];

const MODES: [&str; 3] = ["dual", "original", "dubbed"];

/// `languages.language(value)`: normalize a language name or tag to a code.
pub fn language_code(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim().to_lowercase().replace('_', "-");
    let head = text.split('-').next().unwrap_or("").to_string();
    if LANGUAGES.iter().any(|(code, _)| *code == head) {
        return Some(head);
    }
    if let Some((_, code)) = LANGUAGE_ALIASES.iter().find(|(alias, _)| *alias == head) {
        return Some((*code).to_string());
    }
    LANGUAGES
        .iter()
        .find(|(_, name)| name.to_lowercase() == head)
        .map(|(code, _)| (*code).to_string())
}

/// Language map in the JSON shape the browser expects (`{code: name}`).
pub fn languages_json() -> Value {
    let mut map = Map::new();
    for (code, name) in LANGUAGES {
        map.insert(code.to_string(), Value::String(name.to_string()));
    }
    Value::Object(map)
}

pub fn is_language_code(value: &Value) -> bool {
    value.as_str().is_some_and(|code| LANGUAGES.iter().any(|(c, _)| *c == code))
}

/// `LanguagePreferences.settings(user_id)`.
pub fn preferences_settings(conn: &Connection, user_id: i64) -> Result<Value> {
    let stored: Option<String> = if has_table(conn, "user_preferences")? {
        conn.query_row(
            "SELECT settings FROM user_preferences WHERE user_id=?",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    let mut map = Map::new();
    map.insert("interfaceMode".into(), json!("pro"));
    map.insert("recommendationsEnabled".into(), Value::Bool(true));
    map.insert("hideRequested".into(), Value::Bool(true));
    map.insert("discoveryRegion".into(), Value::String("US".into()));
    map.insert("discoveryLanguage".into(), Value::String(String::new()));
    if let Some(Value::Object(stored)) = stored.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        for (k, v) in stored {
            map.insert(k, v);
        }
    }
    Ok(Value::Object(map))
}

/// `LanguagePreferences.policy(user_id)` — language and foreign-audio mode.
pub fn preferences_policy(conn: &Connection, user_id: i64) -> Result<Value> {
    let settings = preferences_settings(conn, user_id)?;
    let preferred = settings
        .get("preferredLanguage")
        .and_then(language_code)
        .or_else(|| settings.get("detectedLanguage").and_then(language_code))
        .unwrap_or_else(|| "en".to_string());
    let foreign = settings
        .get("foreignAudio")
        .and_then(Value::as_str)
        .filter(|m| MODES.contains(m))
        .unwrap_or("dual")
        .to_string();
    Ok(json!({"language": preferred, "foreignAudio": foreign}))
}

fn create_preferences_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL)",
    )?;
    Ok(())
}

/// `LanguagePreferences.save`.
pub fn preferences_save(db: &Db, user_id: i64, settings: &Value) -> Result<()> {
    let text = serde_json::to_string(settings)?;
    db.write(|conn| {
        create_preferences_table(conn)?;
        conn.execute(
            "INSERT INTO user_preferences VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings",
            params![user_id, text],
        )?;
        Ok(())
    })
}

/// `POST /api/preferences` validation and merge.
pub fn update_preferences(db: &Db, user_id: i64, body: &Value) -> Result<Value> {
    let Some(body) = body.as_object() else {
        return Err(Error::Invalid("Check your recommendation preferences.".into()));
    };
    for key in ["recommendationsEnabled", "hideRequested"] {
        if !body.get(key).is_some_and(Value::is_boolean) {
            return Err(Error::Invalid("Check your recommendation preferences.".into()));
        }
    }
    let preferred = body.get("preferredLanguage").cloned().unwrap_or(json!("auto"));
    if preferred.as_str() != Some("auto") && !is_language_code(&preferred) {
        return Err(Error::Invalid(
            "Choose a supported language and foreign audio preference.".into(),
        ));
    }
    let foreign = body.get("foreignAudio").cloned().unwrap_or(json!("dual"));
    if !foreign.as_str().is_some_and(|m| MODES.contains(&m)) {
        return Err(Error::Invalid(
            "Choose a supported language and foreign audio preference.".into(),
        ));
    }
    let mut region_value = None;
    if let Some(region) = body.get("discoveryRegion") {
        // `video_tools.region`: trim + uppercase, fall back to US.
        let Some(text) = region.as_str() else {
            return Err(Error::Invalid("Choose a two-letter country code.".into()));
        };
        let upper = text.trim().to_uppercase();
        region_value = Some(if valid_country(&json!(upper)) { upper } else { "US".to_string() });
    }
    if let Some(lang) = body.get("discoveryLanguage") {
        if !(lang.as_str() == Some("") || is_language_code(lang)) {
            return Err(Error::Invalid("Choose a supported discovery language.".into()));
        }
    }
    let settings = {
        let conn = db.read()?;
        preferences_settings(&conn, user_id)?
    };
    let mut map = settings.as_object().cloned().unwrap_or_default();
    if let Some(mode) = body.get("interfaceMode") {
        if !matches!(mode.as_str(), Some("pro" | "simple")) {
            return Err(Error::Invalid("Choose a supported interface mode.".into()));
        }
        map.insert("interfaceMode".into(), mode.clone());
    }
    map.insert("recommendationsEnabled".into(), body["recommendationsEnabled"].clone());
    map.insert("hideRequested".into(), body["hideRequested"].clone());
    for key in ["preferredLanguage", "foreignAudio", "discoveryLanguage"] {
        if let Some(value) = body.get(key) {
            map.insert(key.to_string(), value.clone());
        }
    }
    if let Some(region) = region_value {
        map.insert("discoveryRegion".into(), Value::String(region));
    }
    preferences_save(db, user_id, &Value::Object(map.clone()))?;
    Ok(Value::Object(map))
}

fn valid_country(value: &Value) -> bool {
    value.as_str().is_some_and(|c| {
        c.len() == 2 && c.chars().all(|ch| ch.is_ascii_uppercase())
    })
}

/// `MediaTypes.save(principal, body)`: only active administrators may change
/// the shared media-type list.
pub fn save_media_types(db: &Db, actor: &User, body: &Value) -> Result<Vec<String>> {
    let error = || Error::Invalid("Choose the media types to show.".into());
    let Some(map) = body.as_object() else { return Err(error()) };
    if map.len() != 1 || !map.contains_key("visibleKinds") {
        return Err(error());
    }
    let kinds = auth::normalize_kinds(&map["visibleKinds"]).ok_or_else(error)?;
    let text = serde_json::to_string(&kinds)?;
    db.write(|conn| {
        if !active_admin(conn, actor.id)? {
            return Err(Error::Invalid("Only active administrators can change media types.".into()));
        }
        conn.execute(
            "INSERT INTO engine_setting VALUES('visible-media-types',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![text],
        )?;
        Ok(())
    })?;
    Ok(kinds)
}

fn active_admin(conn: &Connection, user_id: i64) -> Result<bool> {
    if !has_table(conn, "gather_user")? {
        return Ok(false);
    }
    let row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT is_admin, disabled, merged_into FROM gather_user WHERE id=?",
            params![user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(matches!(row, Some((admin, 0, None)) if admin != 0))
}

/// Capabilities for a user id (same shape as `auth::capabilities`).
pub fn capabilities_for(conn: &Connection, user_id: i64) -> Result<Value> {
    let Some(user) = auth::get_user(conn, user_id)? else {
        return Ok(Value::Object(Map::new()));
    };
    auth::capabilities(conn, &user)
}

/// `privileges.save_many(db, actor, users, changes)`.
pub fn save_privileges(
    db: &Db,
    actor: &User,
    users: &Value,
    changes: &Value,
) -> Result<Value> {
    let ids: Vec<i64> = match users.as_array() {
        Some(list)
            if !list.is_empty()
                && list.len() <= 50
                && list.iter().all(|v| {
                    v.as_i64().is_some_and(|id| id > 0) && v.is_i64()
                })
                && {
                    let mut seen = std::collections::HashSet::new();
                    list.iter().all(|v| seen.insert(v.as_i64()))
                } =>
        {
            list.iter().filter_map(Value::as_i64).collect()
        }
        _ => return Err(Error::Invalid("Choose up to 50 distinct members.".into())),
    };
    let Some(changes) = changes.as_object().filter(|m| !m.is_empty()) else {
        return Err(Error::Invalid("Choose a valid change for at least one permission.".into()));
    };
    let names: Vec<&str> = auth::CAPABILITIES.iter().map(|(name, _)| *name).collect();
    let mut updates: Vec<(String, bool)> = Vec::new();
    for (key, value) in changes {
        if !names.contains(&key.as_str()) || !value.is_boolean() {
            return Err(Error::Invalid("Choose a valid change for at least one permission.".into()));
        }
        updates.push((key.clone(), value.as_bool().unwrap_or(false)));
    }
    let mut result = Map::new();
    db.write(|conn| {
        if !active_admin(conn, actor.id)? {
            return Err(Error::Invalid("Only active administrators can delegate access.".into()));
        }
        for id in &ids {
            let user: Option<(i64, i64, Option<i64>)> = conn
                .query_row(
                    "SELECT is_admin, disabled, merged_into FROM gather_user WHERE id=?",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if !matches!(user, Some((admin, 0, None)) if admin == 0) {
                return Err(Error::Invalid(
                    "Choose active members. Administrators retain their own access.".into(),
                ));
            }
            let mut chosen: std::collections::BTreeSet<String> = conn
                .prepare("SELECT capability FROM user_privilege WHERE user_id=?")?
                .query_map(params![id], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .collect();
            for (key, value) in &updates {
                if *value {
                    chosen.insert(key.clone());
                } else {
                    chosen.remove(key);
                }
            }
            for (view, dependent) in [
                ("requests.view", ["requests.approve", "requests.manage"]),
                ("issues.view", ["issues.reply", "issues.resolve"]),
            ] {
                let view_off = updates.iter().any(|(k, v)| k == view && !v);
                let dependent_on = dependent.iter().any(|d| {
                    updates.iter().any(|(k, v)| k == d && *v)
                });
                if view_off && !dependent_on {
                    for dep in dependent {
                        chosen.remove(dep);
                    }
                }
                if dependent.iter().any(|d| chosen.contains(*d)) {
                    chosen.insert(view.to_string());
                }
            }
            conn.execute("DELETE FROM user_privilege WHERE user_id=?", params![id])?;
            for capability in &chosen {
                conn.execute(
                    "INSERT INTO user_privilege VALUES(?,?)",
                    params![id, capability],
                )?;
            }
            audit(
                conn,
                actor.id,
                "delegated-access-updated",
                json!({"userId": id, "capabilities": chosen.iter().collect::<Vec<_>>()}),
            )?;
        }
        Ok(())
    })?;
    for id in ids {
        let conn = db.read()?;
        result.insert(id.to_string(), capabilities_for(&conn, id)?);
    }
    Ok(Value::Object(result))
}

/// `GatherAccounts.update_display_name` / `Accounts.audit`.
pub fn audit(conn: &Connection, actor_id: i64, event: &str, details: Value) -> Result<()> {
    if !has_table(conn, "account_audit")? {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
        params![actor_id, event, serde_json::to_string(&details)?],
    )?;
    Ok(())
}

/// `POST /api/admin/users/<id>/access`.
pub fn update_access(db: &Db, actor: &User, target: i64, body: &Value) -> Result<()> {
    let invalid = || Error::Invalid("Choose valid access settings.".into());
    let Some(body) = body.as_object().filter(|m| !m.is_empty()) else {
        return Err(invalid());
    };
    let columns = [
        ("isAdmin", "is_admin"),
        ("canRequest", "can_request"),
        ("disabled", "disabled"),
    ];
    for (key, value) in body {
        if !columns.iter().any(|(k, _)| k == key) || !value.is_boolean() {
            return Err(invalid());
        }
    }
    let exists = {
        let conn = db.read()?;
        auth::get_user(&conn, target)?.is_some()
    };
    if !exists {
        return Err(Error::Invalid("Account not found.".into()));
    }
    if target == 1 || target == actor.id {
        return Err(Error::Invalid(
            "Your current administrator and the owner must retain access.".into(),
        ));
    }
    let fields: Vec<&str> = body.keys().map(String::as_str).collect();
    let mut sorted = fields.clone();
    sorted.sort_unstable();
    db.write(|conn| {
        for (key, column) in columns {
            if let Some(value) = body.get(key) {
                conn.execute(
                    &format!("UPDATE gather_user SET {column}=? WHERE id=?"),
                    params![i64::from(value.as_bool().unwrap_or(false)), target],
                )?;
            }
        }
        if body.get("disabled").and_then(Value::as_bool) == Some(true) {
            if has_table(conn, "media_auth_session")? {
                conn.execute("DELETE FROM media_auth_session WHERE user_id=?", params![target])?;
            }
            if has_table(conn, "local_session")? {
                conn.execute("DELETE FROM local_session WHERE user_id=?", params![target])?;
            }
        }
        audit(
            conn,
            actor.id,
            "account-access-updated",
            json!({"userId": target, "fields": sorted}),
        )
    })
}

/// `Accounts.directory()`.
pub fn directory(conn: &Connection) -> Result<Vec<Value>> {
    if !has_table(conn, "gather_user")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, username, display_name, is_admin, can_request, disabled FROM gather_user \
         WHERE merged_into IS NULL ORDER BY is_admin DESC, lower(display_name), id",
    )?;
    let rows: Vec<(i64, String, String, i64, i64, i64)> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let mut items = Vec::new();
    for (id, username, display_name, is_admin, can_request, disabled) in rows {
        let accounts: Vec<Value> = if has_table(conn, "media_identity")? {
            conn.prepare(
                "SELECT i.provider, i.server_id, i.remote_id, \
                 coalesce(m.display_name,'') AS name, coalesce(m.email,'') AS email, \
                 coalesce(m.active,1) AS active, m.last_seen \
                 FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) \
                 WHERE i.user_id=? ORDER BY i.provider",
            )?
            .query_map(params![id], |r| {
                Ok(json!({
                    "provider": r.get::<_, String>(0)?,
                    "server_id": r.get::<_, String>(1)?,
                    "remote_id": r.get::<_, String>(2)?,
                    "name": r.get::<_, String>(3)?,
                    "email": r.get::<_, String>(4)?,
                    "active": r.get::<_, i64>(5)?,
                    "last_seen": r.get::<_, Option<String>>(6)?,
                }))
            })?
            .collect::<std::result::Result<_, _>>()?
        } else {
            Vec::new()
        };
        items.push(json!({
            "id": id,
            "username": username,
            "display_name": display_name,
            "is_admin": is_admin != 0,
            "can_request": can_request != 0,
            "disabled": disabled != 0,
            "accounts": accounts,
        }));
    }
    Ok(items)
}

/// `GET /api/admin/users` (directory, content policies, email-based merge
/// suggestions, sync source state).
pub fn admin_users(db: &Db, config: &Config) -> Result<Value> {
    let conn = db.read()?;
    let mut items = directory(&conn)?;
    let mut matches: std::collections::BTreeMap<String, Vec<(i64, String)>> = Default::default();
    for user in &mut items {
        let id = user["id"].as_i64().unwrap_or(0);
        if let Some(obj) = user.as_object_mut() {
            obj.insert("contentPolicy".into(), auth::content_policy(&conn, id)?);
        }
        if let Some(accounts) = user["accounts"].as_array() {
            for identity in accounts {
                let email = identity["email"].as_str().unwrap_or("").trim().to_lowercase();
                if !email.is_empty() {
                    matches
                        .entry(email)
                        .or_default()
                        .push((id, user["display_name"].as_str().unwrap_or("").to_string()));
                }
            }
        }
    }
    let mut suggestions = Vec::new();
    for group in matches.values() {
        if group.len() > 1 {
            let users: Vec<Value> = group
                .iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect();
            suggestions.push(json!({
                "users": users,
                "reason": "Matching account email. Confirm these belong to the same person.",
            }));
        }
    }
    let sources: Vec<Value> = if has_table(&conn, "directory_status")? {
        conn.prepare("SELECT * FROM directory_status ORDER BY provider")?
            .query_map([], |r| {
                let cols = r.as_ref().column_count();
                let mut map = Map::new();
                for i in 0..cols {
                    let name = r.as_ref().column_name(i).unwrap_or("").to_string();
                    let value: Value = match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(v) => json!(v),
                        rusqlite::types::ValueRef::Real(v) => json!(v),
                        rusqlite::types::ValueRef::Text(v) => {
                            json!(String::from_utf8_lossy(v).to_string())
                        }
                        rusqlite::types::ValueRef::Blob(_) => Value::Null,
                    };
                    map.insert(name, value);
                }
                Ok(Value::Object(map))
            })?
            .collect::<std::result::Result<_, _>>()?
    } else {
        Vec::new()
    };
    let sync_available = config
        .raw
        .get("user_directory")
        .map(|v| !(v.is_null() || v == &Value::Bool(false) || v.as_object().is_some_and(|o| o.is_empty())))
        .unwrap_or(false);
    Ok(json!({
        "items": items,
        "suggestions": suggestions,
        "sources": sources,
        "syncAvailable": sync_available,
        "syncRunning": false,
    }))
}

// ---------------------------------------------------------------------------
// Instance settings (encrypted `instance.enc`)
// ---------------------------------------------------------------------------

fn defaults() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("name".into(), json!("Stories on Hand"));
    map.insert("welcome".into(), json!("Your next story starts here."));
    map.insert("metadataLanguage".into(), json!("en-US"));
    map.insert("metadataRegion".into(), json!("US"));
    map.insert("cacheSeconds".into(), json!(600));
    map.insert("connectTimeout".into(), json!(3));
    map.insert("readTimeout".into(), json!(8));
    map.insert("proxyHops".into(), json!(0));
    map.insert("trustedProxyCidrs".into(), json!([]));
    map.insert("urlBase".into(), json!(""));
    map.insert("allowedHosts".into(), json!([]));
    map.insert("localAddressAuth".into(), json!(false));
    map.insert(
        "oidc".into(),
        json!({
            "enabled": false,
            "discoveryUrl": "",
            "clientId": "",
            "clientSecret": "",
            "scopes": "openid profile email",
            "autoCreate": false,
            "allowedEmails": [],
            "allowedDomains": []
        }),
    );
    map.insert(
        "proxyAuth".into(),
        json!({
            "enabled": false,
            "header": "Remote-User",
            "autoCreate": false,
            "trustedProxies": []
        }),
    );
    map.insert("theme".into(), json!("system"));
    map.insert("pageSize".into(), json!(25));
    map.insert("advancedMode".into(), json!(false));
    map.insert(
        "outboundProxy".into(),
        json!({"url": "", "username": "", "password": ""}),
    );
    map
}

fn invalid_instance(message: &str) -> Error {
    Error::Invalid(message.to_string())
}

/// `InstanceSettings.validate(body)`.
pub fn validate_instance(body: &Value) -> Result<Value> {
    let Some(body) = body.as_object() else {
        return Err(invalid_instance("Check the instance settings fields."));
    };
    let allowed = defaults();
    if body.keys().any(|k| !allowed.contains_key(k)) {
        return Err(invalid_instance("Check the instance settings fields."));
    }
    let mut value = allowed;
    for (k, v) in body {
        value.insert(k.clone(), v.clone());
    }
    for (field, limit) in [("name", 60usize), ("welcome", 240usize)] {
        let Some(text) = value.get(field).and_then(Value::as_str) else {
            return Err(invalid_instance(
                "Use a short plain-text instance name and welcome message.",
            ));
        };
        let trimmed = text.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > limit
            || text.chars().any(|c| (c as u32) < 32)
        {
            return Err(invalid_instance(
                "Use a short plain-text instance name and welcome message.",
            ));
        }
        value.insert(field.into(), json!(trimmed));
    }
    let metadata_language = value.get("metadataLanguage").and_then(Value::as_str);
    if !metadata_language.is_some_and(valid_metadata_language) {
        return Err(invalid_instance("Use a catalog language such as en-US."));
    }
    let metadata_region = value.get("metadataRegion").and_then(Value::as_str);
    if !metadata_region.is_some_and(|r| {
        r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase())
    }) {
        return Err(invalid_instance("Use a two-letter catalog region."));
    }
    for (key, low, high) in [
        ("cacheSeconds", 60i64, 86400i64),
        ("connectTimeout", 1, 5),
        ("readTimeout", 3, 20),
        ("proxyHops", 0, 2),
    ] {
        let Some(v) = value.get(key) else { return Err(invalid_instance("Choose a bounded value for ".into())) };
        let ok = v.as_i64().filter(|n| *n >= low && *n <= high).is_some();
        if !ok {
            return Err(invalid_instance(&format!("Choose a bounded value for {key}.")));
        }
    }
    let cidrs = value.get("trustedProxyCidrs").and_then(Value::as_array);
    let Some(cidrs) = cidrs.filter(|list| list.len() <= 12) else {
        return Err(invalid_instance("Choose up to twelve trusted proxy networks."));
    };
    let mut networks = Vec::new();
    for entry in cidrs {
        let Some(text) = entry.as_str().filter(|c| c.chars().count() <= 60) else {
            return Err(invalid_instance("Choose up to twelve trusted proxy networks."));
        };
        let canonical = canonical_cidr(text)
            .ok_or_else(|| invalid_instance("Use explicit IP network ranges for trusted proxies."))?;
        if canonical.ends_with("/0") {
            return Err(invalid_instance("Do not trust the entire Internet as a proxy."));
        }
        networks.push(Value::String(canonical));
    }
    let hops = value["proxyHops"].as_i64().unwrap_or(0);
    if hops != 0 && networks.is_empty() {
        return Err(invalid_instance(
            "List the trusted proxy networks before enabling forwarded headers.",
        ));
    }
    value.insert("trustedProxyCidrs".into(), Value::Array(networks));

    // URL base must be an absolute path prefix such as `/soh` (or empty).
    let Some(url_base) = value.get("urlBase").and_then(Value::as_str) else {
        return Err(invalid_instance("Use a URL base path such as /soh, or leave it empty."));
    };
    let url_base = url_base.trim();
    let url_base = url_base.trim_end_matches('/');
    if url_base.chars().count() > 64
        || !url_base.is_empty()
        && (!url_base.starts_with('/')
            || url_base.contains("//")
            || url_base
                .strip_prefix('/')
                .unwrap_or("")
                .split('/')
                .any(|segment| {
                    segment.is_empty()
                        || segment == "."
                        || segment == ".."
                        || !segment
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                }))
    {
        return Err(invalid_instance("Use a URL base path such as /soh, or leave it empty."));
    }
    value.insert("urlBase".into(), json!(url_base));

    let Some(allowed_hosts) = value.get("allowedHosts").and_then(Value::as_array) else {
        return Err(invalid_instance("List allowed hostnames, one per entry."));
    };
    if allowed_hosts.len() > 20 {
        return Err(invalid_instance("List up to twenty allowed hostnames."));
    }
    let mut hosts = Vec::new();
    for entry in allowed_hosts {
        let Some(text) = entry.as_str() else {
            return Err(invalid_instance("List allowed hostnames, one per entry."));
        };
        let host = hostname_only(text.trim());
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            || host.starts_with('.')
            || host.ends_with('.')
        {
            return Err(invalid_instance(&format!("Use a valid hostname: {text}")));
        }
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    value.insert(
        "allowedHosts".into(),
        Value::Array(hosts.into_iter().map(Value::String).collect()),
    );

    match value.get("localAddressAuth") {
        Some(Value::Bool(_)) => {}
        _ => {
            return Err(invalid_instance(
                "Choose whether local addresses skip sign-in.",
            ));
        }
    }
    let oidc = validate_oidc_settings(value.get("oidc"))?;
    value.insert("oidc".into(), oidc);
    let proxy_auth = validate_proxy_auth_settings(value.get("proxyAuth"))?;
    value.insert("proxyAuth".into(), proxy_auth);
    // UI preferences: theme, library page size and the advanced-settings toggle.
    match value.get("theme").and_then(Value::as_str) {
        Some("system" | "light" | "dark") => {}
        _ => return Err(invalid_instance("Choose a theme: system, light or dark.")),
    }
    if !value
        .get("pageSize")
        .and_then(Value::as_i64)
        .is_some_and(|size| (10..=100).contains(&size))
    {
        return Err(invalid_instance("Choose a page size between 10 and 100."));
    }
    if !matches!(value.get("advancedMode"), Some(Value::Bool(_))) {
        return Err(invalid_instance("Choose whether advanced settings are shown."));
    }

    let Some(proxy) = value.get("outboundProxy").and_then(Value::as_object) else {
        return Err(invalid_instance("Check the catalog proxy fields."));
    };
    if proxy.keys().any(|k| !["url", "username", "password"].contains(&k.as_str())) {
        return Err(invalid_instance("Check the catalog proxy fields."));
    }
    let mut cleaned = Map::new();
    for key in ["url", "username", "password"] {
        let v = match proxy.get(key) {
            None => "",
            Some(Value::String(text)) => text.as_str(),
            Some(_) => return Err(invalid_instance("The catalog proxy fields are invalid.")),
        };
        if v.chars().count() > 1000 || v.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
            return Err(invalid_instance("The catalog proxy fields are invalid."));
        }
        cleaned.insert(key.to_string(), json!(v));
    }
    let url = cleaned["url"].as_str().unwrap_or("").to_string();
    if !url.is_empty() {
        if !valid_proxy_url(&url) {
            return Err(invalid_instance(
                "Use an HTTP(S) proxy server without embedded credentials.",
            ));
        }
        let trimmed = url.trim_end_matches('/').to_string();
        cleaned.insert("url".into(), json!(trimmed));
    } else if !cleaned["username"].as_str().unwrap_or("").is_empty()
        || !cleaned["password"].as_str().unwrap_or("").is_empty()
    {
        return Err(invalid_instance(
            "Configure the proxy server before its credentials.",
        ));
    }
    value.insert("outboundProxy".into(), Value::Object(cleaned));
    Ok(Value::Object(value))
}

fn valid_metadata_language(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    match parts.as_slice() {
        [lang] => lang.len() == 2 && lang.chars().all(|c| c.is_ascii_lowercase()),
        [lang, region] => {
            lang.len() == 2
                && lang.chars().all(|c| c.is_ascii_lowercase())
                && region.len() == 2
                && region.chars().all(|c| c.is_ascii_uppercase())
        }
        _ => false,
    }
}

fn canonical_cidr(text: &str) -> Option<String> {
    let (addr_part, prefix_part) = match text.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (text, None),
    };
    let addr: IpAddr = addr_part.parse().ok()?;
    match addr {
        IpAddr::V4(ip) => {
            let bits: u8 = match prefix_part {
                Some(p) => p.parse().ok()?,
                None => 32,
            };
            if bits > 32 {
                return None;
            }
            let raw = u32::from(ip);
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            Some(format!("{}/{}", Ipv4Addr::from(raw & mask), bits))
        }
        IpAddr::V6(ip) => {
            let bits: u8 = match prefix_part {
                Some(p) => p.parse().ok()?,
                None => 128,
            };
            if bits > 128 {
                return None;
            }
            let raw = u128::from(ip);
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            Some(format!("{}/{}", Ipv6Addr::from(raw & mask), bits))
        }
    }
}

fn validate_network_list(value: Option<&Value>, message: &str) -> Result<Vec<String>> {
    let Some(list) = value.and_then(Value::as_array).filter(|list| list.len() <= 12) else {
        return Err(invalid_instance(message));
    };
    let mut networks = Vec::new();
    for entry in list {
        let Some(text) = entry.as_str().filter(|c| c.chars().count() <= 60) else {
            return Err(invalid_instance(message));
        };
        let canonical =
            canonical_cidr(text).ok_or_else(|| invalid_instance("Use explicit IP network ranges for trusted proxies."))?;
        if canonical.ends_with("/0") {
            return Err(invalid_instance("Do not trust the entire Internet as a proxy."));
        }
        if !networks.contains(&canonical) {
            networks.push(canonical);
        }
    }
    Ok(networks)
}

fn checked_text(value: Option<&Value>, max: usize, message: &str) -> Result<String> {
    match value {
        None => Ok(String::new()),
        Some(Value::String(text)) => {
            if text.chars().count() > max || text.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
                Err(invalid_instance(message))
            } else {
                Ok(text.trim().to_string())
            }
        }
        _ => Err(invalid_instance(message)),
    }
}

fn validate_oidc_settings(input: Option<&Value>) -> Result<Value> {
    let message = "Check the single sign-on fields.";
    let Some(input) = input.and_then(Value::as_object) else {
        return Err(invalid_instance(message));
    };
    let allowed = [
        "enabled",
        "discoveryUrl",
        "clientId",
        "clientSecret",
        "scopes",
        "autoCreate",
        "allowedEmails",
        "allowedDomains",
    ];
    if input.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid_instance(message));
    }
    let enabled = match input.get("enabled") {
        Some(Value::Bool(value)) => *value,
        _ => return Err(invalid_instance(message)),
    };
    let auto_create = match input.get("autoCreate") {
        Some(Value::Bool(value)) => *value,
        _ => return Err(invalid_instance(message)),
    };
    let discovery_url = checked_text(input.get("discoveryUrl"), 500, message)?;
    if !discovery_url.is_empty()
        && !(url::Url::parse(&discovery_url).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        }))
    {
        return Err(invalid_instance(
            "Use an HTTPS discovery URL, such as https://id.example.com/.well-known/openid-configuration.",
        ));
    }
    let client_id = checked_text(input.get("clientId"), 200, message)?;
    let client_secret = checked_text(input.get("clientSecret"), 1000, message)?;
    let scopes_raw = checked_text(input.get("scopes"), 500, message)?;
    let scopes: Vec<&str> = if scopes_raw.is_empty() {
        vec!["openid", "profile", "email"]
    } else {
        scopes_raw.split_whitespace().collect()
    };
    if scopes.iter().any(|scope| {
        scope.is_empty()
            || scope.len() > 64
            || !scope
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'))
    }) {
        return Err(invalid_instance("Use space-separated OpenID Connect scopes."));
    }
    let mut scopes: Vec<String> = scopes.into_iter().map(str::to_string).collect();
    if !scopes.iter().any(|scope| scope == "openid") {
        scopes.insert(0, "openid".into());
    }
    let mut allowed_emails = Vec::new();
    let Some(email_rows) = input.get("allowedEmails").and_then(Value::as_array).filter(|rows| rows.len() <= 50) else {
        return Err(invalid_instance("List up to fifty allowed email addresses."));
    };
    for row in email_rows {
        let Some(text) = row.as_str() else {
            return Err(invalid_instance("List allowed email addresses, one per entry."));
        };
        let email = text.trim().to_ascii_lowercase();
        let valid = email.len() <= 320
            && !email.chars().any(|c| c.is_whitespace() || (c as u32) < 32 || c as u32 == 127)
            && email
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty() && !domain.contains('@'));
        if !valid {
            return Err(invalid_instance(&format!("Use a valid email address: {text}")));
        }
        if !allowed_emails.contains(&email) {
            allowed_emails.push(email);
        }
    }
    let mut allowed_domains = Vec::new();
    let Some(domain_rows) = input.get("allowedDomains").and_then(Value::as_array).filter(|rows| rows.len() <= 20) else {
        return Err(invalid_instance("List up to twenty allowed email domains."));
    };
    for row in domain_rows {
        let Some(text) = row.as_str() else {
            return Err(invalid_instance("List allowed email domains, one per entry."));
        };
        let domain = text.trim().trim_start_matches('.').to_ascii_lowercase();
        let valid = !domain.is_empty()
            && domain.len() <= 253
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !domain.contains("..")
            && domain
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'));
        if !valid {
            return Err(invalid_instance(&format!("Use a valid email domain: {text}")));
        }
        if !allowed_domains.contains(&domain) {
            allowed_domains.push(domain);
        }
    }
    if enabled && (discovery_url.is_empty() || client_id.is_empty()) {
        return Err(invalid_instance(
            "Enter the discovery URL and client ID before enabling single sign-on.",
        ));
    }
    Ok(json!({
        "enabled": enabled,
        "discoveryUrl": discovery_url,
        "clientId": client_id,
        "clientSecret": client_secret,
        "scopes": scopes.join(" "),
        "autoCreate": auto_create,
        "allowedEmails": allowed_emails,
        "allowedDomains": allowed_domains
    }))
}

fn validate_proxy_auth_settings(input: Option<&Value>) -> Result<Value> {
    let message = "Check the reverse-proxy sign-in fields.";
    let Some(input) = input.and_then(Value::as_object) else {
        return Err(invalid_instance(message));
    };
    let allowed = ["enabled", "header", "autoCreate", "trustedProxies"];
    if input.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid_instance(message));
    }
    let enabled = match input.get("enabled") {
        Some(Value::Bool(value)) => *value,
        _ => return Err(invalid_instance(message)),
    };
    let auto_create = match input.get("autoCreate") {
        Some(Value::Bool(value)) => *value,
        _ => return Err(invalid_instance(message)),
    };
    let header = checked_text(input.get("header"), 64, message)?;
    let header = if header.is_empty() {
        "Remote-User".to_string()
    } else {
        header
    };
    let header_lower = header.to_ascii_lowercase();
    const RESERVED: &[&str] = &[
        "host",
        "authorization",
        "proxy-authorization",
        "cookie",
        "x-api-key",
        "x-csrf-token",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
        "forwarded",
        "content-type",
        "content-length",
        "origin",
        "referer",
        "transfer-encoding",
        "connection",
        "upgrade",
        "accept",
        "user-agent",
    ];
    if !(3..=64).contains(&header.len())
        || !header
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        || !header
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || RESERVED.contains(&header_lower.as_str())
    {
        return Err(invalid_instance(
            "Choose a dedicated identity header such as Remote-User.",
        ));
    }
    let trusted_proxies = validate_network_list(
        input.get("trustedProxies"),
        "List up to twelve trusted proxy networks.",
    )?;
    if enabled && trusted_proxies.is_empty() {
        return Err(invalid_instance(
            "List the trusted proxy networks before trusting proxy headers.",
        ));
    }
    Ok(json!({
        "enabled": enabled,
        "header": header,
        "autoCreate": auto_create,
        "trustedProxies": trusted_proxies
    }))
}

fn valid_proxy_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    if rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return false;
    }
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (rest, None),
    };
    if let Some(p) = path {
        if !p.is_empty() {
            return false;
        }
    }
    if authority.is_empty() || authority.starts_with(':') {
        return false;
    }
    if let Some((_, port)) = authority.rsplit_once(':') {
        if port.is_empty() || port.parse::<u16>().is_err() {
            // An IPv6 literal without brackets is also rejected by urlsplit.
            return false;
        }
    }
    true
}

/// Effective reverse-proxy delegation policy derived from instance settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyAuthPolicy {
    pub header: String,
    pub auto_create: bool,
    pub trusted_proxies: Vec<String>,
}

/// Effective guard-facing policy from decrypted instance settings.
/// Missing or invalid stored settings fall back to safe defaults:
/// no URL base, no extra allowed hosts, local-address sign-in skip disabled,
/// and no reverse-proxy header trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPolicy {
    pub url_base: String,
    pub allowed_hosts: Vec<String>,
    pub local_address_auth: bool,
    pub proxy_auth: Option<ProxyAuthPolicy>,
}

pub fn access_policy(config: &Config) -> AccessPolicy {
    let doc = auth::instance_document(config);
    let mut value = defaults();
    if let Some(object) = doc.as_object() {
        for (key, item) in object {
            if value.contains_key(key) {
                value.insert(key.clone(), item.clone());
            }
        }
    }
    let validated = validate_instance(&Value::Object(value)).unwrap_or_else(|_| Value::Object(defaults()));
    let proxy_auth = validated
        .get("proxyAuth")
        .and_then(Value::as_object)
        .filter(|proxy| proxy.get("enabled").and_then(Value::as_bool) == Some(true))
        .and_then(|proxy| {
            let trusted_proxies: Vec<String> = proxy
                .get("trustedProxies")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let header = proxy
                .get("header")
                .and_then(Value::as_str)
                .filter(|header| !header.is_empty())
                .map(str::to_string)?;
            if trusted_proxies.is_empty() {
                return None;
            }
            Some(ProxyAuthPolicy {
                header,
                auto_create: proxy.get("autoCreate").and_then(Value::as_bool).unwrap_or(false),
                trusted_proxies,
            })
        });
    AccessPolicy {
        url_base: validated
            .get("urlBase")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        allowed_hosts: validated
            .get("allowedHosts")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        local_address_auth: validated
            .get("localAddressAuth")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        proxy_auth,
    }
}

/// `InstanceSettings.describe()`: decrypted settings with proxy password
/// redacted, falling back to defaults when the file is absent.
pub fn instance_describe(config: &Config) -> Value {
    let stored = auth::instance_document(config);
    let validated = validate_instance(&stored).unwrap_or_else(|_| {
        if stored.as_object().is_some_and(|o| o.is_empty()) {
            Value::Object(defaults())
        } else {
            // Invalid stored settings make the Python service refuse to start;
            // return defaults here so the admin UI can repair the file.
            Value::Object(defaults())
        }
    });
    let mut value = validated;
    if let Some(proxy) = value.get_mut("outboundProxy").and_then(Value::as_object_mut) {
        let configured = proxy
            .get("password")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.is_empty());
        proxy.insert("passwordConfigured".into(), Value::Bool(configured));
        proxy.insert("password".into(), json!(""));
    }
    if let Some(oidc) = value.get_mut("oidc").and_then(Value::as_object_mut) {
        let configured = oidc
            .get("clientSecret")
            .and_then(Value::as_str)
            .is_some_and(|secret| !secret.is_empty());
        oidc.insert("clientSecretConfigured".into(), Value::Bool(configured));
        oidc.insert("clientSecret".into(), json!(""));
    }
    value
}

/// `InstanceSettings.save(principal, body)`.
pub fn save_instance(config: &Config, actor: &User, body: &Value) -> Result<Value> {
    if !actor.is_admin {
        return Err(Error::Forbidden(
            "Only administrators can change instance settings.".into(),
        ));
    }
    let mut body = body.clone();
    let old = validate_instance(&auth::instance_document(config))
        .unwrap_or_else(|_| Value::Object(defaults()));
    // Older clients that only send the original instance fields keep the
    // newer authentication sections instead of silently resetting them.
    if body.get("oidc").is_none() {
        if let Some(previous) = old.get("oidc") {
            body["oidc"] = previous.clone();
        }
    }
    if body.get("proxyAuth").is_none() {
        if let Some(previous) = old.get("proxyAuth") {
            body["proxyAuth"] = previous.clone();
        }
    }
    if let (Some(oidc), Some(old_oidc)) = (
        body.get_mut("oidc").and_then(Value::as_object_mut),
        old.get("oidc").and_then(Value::as_object),
    ) {
        let url = oidc.get("discoveryUrl").and_then(Value::as_str).unwrap_or("").to_string();
        let client = oidc.get("clientId").and_then(Value::as_str).unwrap_or("").to_string();
        let secret_empty = oidc
            .get("clientSecret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty();
        let old_secret = old_oidc
            .get("clientSecret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if secret_empty
            && !old_secret.is_empty()
            && url == old_oidc.get("discoveryUrl").and_then(Value::as_str).unwrap_or("")
            && client == old_oidc.get("clientId").and_then(Value::as_str).unwrap_or("")
        {
            oidc.insert("clientSecret".into(), json!(old_secret));
        }
    }
    if let (Some(proxy), Some(old_proxy)) = (
        body.get_mut("outboundProxy").and_then(Value::as_object_mut),
        old.get("outboundProxy").and_then(Value::as_object),
    ) {
        let url = proxy.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let password_empty = proxy
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty();
        let old_password = old_proxy
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !url.is_empty() && password_empty && !old_password.is_empty() {
            let old_url = old_proxy.get("url").and_then(Value::as_str).unwrap_or("");
            let old_username = old_proxy.get("username").and_then(Value::as_str).unwrap_or("");
            let username = proxy.get("username").and_then(Value::as_str).unwrap_or("");
            if url.trim_end_matches('/') != old_url || username != old_username {
                return Err(Error::Invalid(
                    "Enter the proxy password again when changing the server or username.".into(),
                ));
            }
            proxy.insert("password".into(), json!(old_password));
        }
    }
    let value = validate_instance(&body)?;
    let cipher = StoreCipher::new(&config.session_secret, Store::InstanceSettings);
    let token = cipher.encrypt_json(&value);
    let path = config.data_dir.join("instance.enc");
    let pending = config.data_dir.join("instance.pending");
    write_private_atomic(&pending, &path, token.as_bytes())?;
    // Verify the persisted settings decrypt back to what was validated.
    let read_back = std::fs::read_to_string(&path)?;
    let decoded = cipher.decrypt_json(read_back.trim())?;
    if decoded != value {
        return Err(Error::Crypto("instance settings verification failed".into()));
    }
    Ok(instance_describe(config))
}

fn write_private_atomic(pending: &std::path::Path, path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(pending)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::set_permissions(pending, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::fs::rename(pending, path)?;
    let _ = std::fs::remove_file(pending);
    Ok(())
}

/// Engine pause/resume: `POST /api/admin/engine`. Returns `Ok(enabled)`.
pub fn set_engine_enabled(db: &Db, config: &Config, enabled: bool) -> Result<()> {
    if enabled {
        let configured = config
            .raw
            .get("engine")
            .and_then(|e| e.get("configured"))
            .map(|v| match v {
                Value::Bool(b) => *b,
                Value::Null => false,
                _ => true,
            })
            .unwrap_or(false);
        if !configured {
            return Err(Error::Invalid("Connections must be configured first.".into()));
        }
    }
    db.write(|conn| {
        conn.execute(
            "INSERT INTO engine_setting VALUES('enabled',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![if enabled { "true" } else { "false" }],
        )?;
        if enabled && has_table(conn, "acquisition_job")? {
            conn.execute(
                "UPDATE acquisition_job SET state='queued' WHERE state='paused' AND detached=0",
                [],
            )?;
            crate::release_dates::reclassify(conn,&crate::calendar::today_utc()).map_err(Error::Invalid)?;
        }
        if has_table(conn, "engine_event")? {
            conn.execute(
                "INSERT INTO engine_event(code,component,message,reference,created) VALUES(?,?,?,?,?)",
                params![
                    if enabled { "engine.resumed" } else { "engine.paused" },
                    "engine",
                    if enabled { "Downloads resumed" } else { "Downloads paused" },
                    Option::<String>::None,
                    now_secs()
                ],
            )
            .ok();
        }
        Ok(())
    })
}

/// Names of the kinds, for the `media-types` endpoint when needed.
pub fn all_kinds() -> Vec<&'static str> {
    KINDS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_validation_accepts_defaults_and_canonicalizes_cidrs() {
        let body = json!({"name": "  Home Library  ", "trustedProxyCidrs": ["10.0.0.9/24", "192.168.1.5"]});
        let value = validate_instance(&body).unwrap();
        assert_eq!(value["name"], "Home Library");
        assert_eq!(value["trustedProxyCidrs"], json!(["10.0.0.0/24", "192.168.1.5/32"]));
        assert_eq!(value["cacheSeconds"], 600);
    }

    #[test]
    fn instance_validation_rejects_unsafe_values() {
        assert!(validate_instance(&json!({"name": "x", "extra": 1})).is_err());
        assert!(validate_instance(&json!({"name": ""})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "trustedProxyCidrs": ["0.0.0.0/0"]})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "proxyHops": 1})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "cacheSeconds": 5})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "metadataLanguage": "english"})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "outboundProxy": {"url": "http://u:p@proxy:8080"}})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "outboundProxy": {"username": "u"}})).is_err());
        assert!(validate_instance(&json!({"name": "ok", "outboundProxy": {"url": "https://proxy.example:8443/"}})).is_ok());
    }

    #[test]
    fn language_normalization_matches_python_aliases() {
        assert_eq!(language_code(&json!("eng")).as_deref(), Some("en"));
        assert_eq!(language_code(&json!("pt_BR")).as_deref(), Some("pt"));
        assert_eq!(language_code(&json!("Spanish")).as_deref(), Some("es"));
        assert_eq!(language_code(&json!("xx")), None);
        assert!(is_language_code(&json!("ja")));
        assert!(!is_language_code(&json!("auto")));
    }
}

/// Live check used by guards: the principal must still be an active admin.
pub fn is_active_admin(db: &Db, user_id: i64) -> Result<bool> {
    let conn = db.read()?;
    active_admin(&conn, user_id)
}

/// Capability labels for the admin UI.
pub fn capability_map() -> Value {
    let mut map = Map::new();
    for (key, label) in auth::CAPABILITIES {
        map.insert(key.to_string(), Value::String(label.to_string()));
    }
    Value::Object(map)
}

/// `GET /api/admin/privileges`.
pub fn privilege_directory(db: &Db) -> Result<Vec<Value>> {
    let conn = db.read()?;
    if !has_table(&conn, "gather_user")? {
        return Ok(Vec::new());
    }
    let rows: Vec<(i64, String, i64)> = conn
        .prepare(
            "SELECT id, display_name, is_admin FROM gather_user \
             WHERE disabled=0 AND merged_into IS NULL ORDER BY id LIMIT 10000",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let mut users = Vec::new();
    for (id, name, is_admin) in rows {
        let caps = match auth::get_user(&conn, id)? {
            Some(user) => auth::capabilities(&conn, &user)?,
            None => Value::Object(Map::new()),
        };
        users.push(json!({
            "id": id,
            "name": name,
            "admin": is_admin != 0,
            "capabilities": caps,
        }));
    }
    Ok(users)
}

/// `privileges.save(db, actor, identity, body)`: every permission must be
/// present as a boolean.
pub fn save_privileges_one(
    db: &Db,
    actor: &User,
    identity: i64,
    body: &Value,
) -> Result<Value> {
    let complete = body.as_object().is_some_and(|map| {
        map.len() == auth::CAPABILITIES.len()
            && auth::CAPABILITIES.iter().all(|(key, _)| map.contains_key(*key))
    });
    if !complete {
        return Err(Error::Invalid(
            "Choose on or off for each delegated permission.".into(),
        ));
    }
    let mut updated = save_privileges(db, actor, &json!([identity]), body)?;
    Ok(updated
        .as_object_mut()
        .and_then(|map| map.remove(&identity.to_string()))
        .unwrap_or(Value::Null))
}

/// `GET /api/admin/diagnostics`: aggregate counts and build versions only.
pub fn diagnostics(db: &Db) -> Result<Value> {
    let conn = db.read()?;
    let mut tables = std::collections::HashSet::new();
    for name in conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        tables.insert(name?);
    }
    let mut counts = Map::new();
    for (table, label) in [
        ("request", "requests"),
        ("acquisition_job", "jobs"),
        ("media_issue", "issues"),
        ("notification_event", "notices"),
    ] {
        let count: i64 = if tables.contains(table) {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?
        } else {
            0
        };
        counts.insert(label.into(), json!(count));
    }
    let mut states = Map::new();
    if tables.contains("acquisition_job") {
        for label in [
            "queued", "waiting", "manual", "blocked", "uncertain", "downloading",
            "importing", "available",
        ] {
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM acquisition_job WHERE state=? AND detached=0",
                params![label],
                |r| r.get(0),
            )?;
            states.insert(label.into(), json!(count));
        }
    }
    let enabled = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='enabled'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|v| v == "true")
        .unwrap_or(false);
    Ok(json!({
        "release": {
            "version": std::env::var("STORIESONHAND_VERSION").unwrap_or_else(|_| "development".into()),
            "revision": std::env::var("STORIESONHAND_REVISION").unwrap_or_else(|_| "unknown".into()),
        },
        "runtime": {"rust": env!("CARGO_PKG_VERSION"), "architecture": std::env::consts::ARCH},
        "packages": {},
        "counts": Value::Object(counts),
        "jobStates": Value::Object(states),
        "acquisitionEnabled": enabled,
        "redacted": true,
        "scope": "Aggregate counts and build versions. No records, service addresses, credentials or logs.",
    }))
}
