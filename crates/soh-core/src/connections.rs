//! Admin-managed connections: write-only secrets, encrypted overrides, safe
//! probes. Ported from `storiesonhand_web/connections.py`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::crypto::{Store, StoreCipher};
use crate::error::{Error, Result};
use crate::paths::{self, valid_url};

/// External services that Stories on Hand connects to. Everything else
/// (metadata providers, subtitles, reading, playback and notifications) is
/// handled internally by the application.
pub const CONNECTIONS: [(&str, &str, &str, Option<&str>); 13] = [
    ("prowlarr", "Prowlarr", "Search", Some("api_key")),
    ("tmdb", "TMDB", "Metadata", Some("api_key")),
    ("hardcover", "Hardcover", "Metadata", Some("api_key")),
    ("sabnzbd", "SABnzbd", "Downloads", Some("api_key")),
    ("nzbget", "NZBGet", "Downloads", Some("password")),
    ("qbittorrent", "qBittorrent", "Downloads", Some("password")),
    ("transmission", "Transmission", "Downloads", Some("password")),
    ("deluge", "Deluge", "Downloads", Some("password")),
    ("rtorrent", "rTorrent", "Downloads", Some("password")),
    ("blackhole", "Blackhole", "Downloads", None),
    ("plex", "Plex", "Accounts & libraries", Some("api_key")),
    ("emby", "Emby", "Accounts & libraries", Some("api_key")),
    ("jellyfin", "Jellyfin", "Accounts & libraries", Some("api_key")),
];

pub const OVERRIDE_KEYS: [&str; 13] = [
    "indexer_connector",
    "native_indexers",
    "indexer_profiles",
    "indexer_apps",
    "download_clients",
    "tmdb_key",
    "hardcover_key",
    "tvdb_api_key",
    "services",
    "media_providers",
    "user_directory",
    "illustrated_sources",
    "subtitle_accounts",
];

/// Subtitle provider kinds that can be saved as multiple named accounts. The
/// embedded extractor needs no account and is toggled through
/// `save_subtitle_provider("embedded", …)`.
pub const SUBTITLE_ACCOUNT_KINDS: [&str; 2] = ["opensubtitles", "subdl"];

#[derive(Clone)]
pub struct ConnectionSettings {
    pub config: Value,
    overrides: Map<String, Value>,
    cipher: StoreCipher,
    path: PathBuf,
}

fn object<'a>(value: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    value.get(key).and_then(Value::as_object)
}

impl ConnectionSettings {
    pub fn load(config: &Value, data: &Path) -> Result<ConnectionSettings> {
        let secret = config
            .get("session_secret")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Config("session_secret is required".into()))?;
        let path = data.join("connections.enc");
        let cipher = StoreCipher::new(secret, Store::Connections);
        let base = config.clone();
        let mut config = config.clone();
        let mut overrides = Map::new();
        if path.exists() {
            let token = fs::read_to_string(&path)?;
            let value = cipher.decrypt_json(&token)?;
            let parsed = value
                .as_object()
                .cloned()
                .ok_or_else(|| invalid("Invalid saved connection settings"))?;
            if parsed
                .keys()
                .any(|key| !OVERRIDE_KEYS.contains(&key.as_str()))
            {
                return Err(invalid("Invalid saved connection settings"));
            }
            if let Some(target) = config.as_object_mut() {
                for (key, value) in &parsed {
                    // Never let an empty stored override mask a real value that
                    // is still present in the settings file. Older builds wrote
                    // blank connection entries, which made configured services
                    // (TMDB in particular) look unconfigured.
                    let stored_empty = match value {
                        Value::Null => true,
                        Value::String(text) => text.trim().is_empty(),
                        Value::Object(map) => map.is_empty(),
                        _ => false,
                    };
                    let base_present = base.get(key).is_some_and(|value| match value {
                        Value::Null => false,
                        Value::String(text) => !text.trim().is_empty(),
                        Value::Object(map) => !map.is_empty(),
                        _ => true,
                    });
                    if stored_empty && base_present {
                        continue;
                    }
                    target.insert(key.clone(), value.clone());
                }
            }
            overrides = parsed;
        }
        // One-time migration: a valid metadata key that only exists in the
        // settings file (or was stored blank by an older build) is written into
        // the encrypted connection store so Settings → Connections shows it and
        // the value survives later connection saves.
        let non_empty = |value: &Value| match value {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => true,
        };
        let mut migrated = false;
        for key in ["tmdb_key", "hardcover_key"] {
            let Some(base_value) = base.get(key).filter(|value| non_empty(value)).cloned() else {
                continue;
            };
            let stored_missing = overrides.get(key).is_none_or(|value| !non_empty(value));
            if stored_missing {
                overrides.insert(key.to_string(), base_value);
                migrated = true;
            }
        }
        if migrated {
            let encrypted = cipher.encrypt_json(&Value::Object(overrides.clone()));
            if fs::write(&path, encrypted.as_bytes()).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                }
            }
        }
        Ok(ConnectionSettings {
            config,
            overrides,
            cipher,
            path,
        })
    }

    /// The effective configuration after encrypted overrides are applied.
    pub fn raw_config(&self) -> Value {
        self.config.clone()
    }

    /// Borrowable copy for work moved onto a blocking thread.
    pub fn clone_for_blocking(&self) -> ConnectionSettings {
        self.clone()
    }

    /// Empty settings that keep the supplied configuration untouched.
    pub fn empty(config: &Value) -> ConnectionSettings {
        let secret = config
            .get("session_secret")
            .and_then(Value::as_str)
            .unwrap_or("");
        ConnectionSettings {
            config: config.clone(),
            overrides: Map::new(),
            cipher: StoreCipher::new(secret, Store::Connections),
            path: PathBuf::new(),
        }
    }

    pub fn current(&self, key: &str) -> Result<Map<String, Value>> {
        if !CONNECTIONS.iter().any(|c| c.0 == key)
            && !matches!(
                key,
                "opensubtitles" | "subdl" | "embedded" | "libretranslate" | "openai" | "gemini" | "google"
            )
        {
            return Err(invalid("Choose a supported connection."));
        }
        let clone_map = |value: Option<&Value>| value.and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(match key {
            "prowlarr" => clone_map(self.config.get("indexer_connector")),
            "sabnzbd" | "nzbget" | "qbittorrent" | "transmission" | "deluge" | "rtorrent" | "blackhole" => clone_map(
                object(&self.config, "download_clients").and_then(|clients| clients.get(key)),
            ),
            "tmdb" => {
                let mut map = Map::new();
                map.insert("url".into(), json!("https://api.themoviedb.org"));
                map.insert(
                    "api_key".into(),
                    self.config.get("tmdb_key").cloned().unwrap_or(json!("")),
                );
                map
            }
            "hardcover" => {
                let mut map = Map::new();
                map.insert("url".into(), json!("https://api.hardcover.app"));
                map.insert(
                    "api_key".into(),
                    self.config.get("hardcover_key").cloned().unwrap_or(json!("")),
                );
                map
            }
            "opensubtitles" | "subdl" => {
                let base = if key == "opensubtitles" {
                    "https://api.opensubtitles.com"
                } else {
                    "https://api.subdl.com"
                };
                let mut map = Map::new();
                map.insert("url".into(), json!(base));
                if let Some(value) =
                    object(&self.config, "services").and_then(|services| services.get(key))
                {
                    if let Some(value) = value.as_object() {
                        for (k, v) in value {
                            map.insert(k.clone(), v.clone());
                        }
                    }
                }
                map
            }
            _ => {
                let mut value = clone_map(
                    object(&self.config, "services").and_then(|services| services.get(key)),
                );
                if matches!(key, "plex" | "emby" | "jellyfin") {
                    let token_key = if key == "plex" { "token" } else { "api_key" };
                    let stored = object(&self.config, "user_directory")
                        .and_then(|directory| directory.get(key))
                        .and_then(|entry| entry.get(token_key))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    value.insert("api_key".into(), json!(stored));
                }
                value
            }
        })
    }

    pub fn describe(&self) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        for (key, name, group, secret) in CONNECTIONS {
            let current = self.current(key)?;
            let get = |field: &str| current.get(field).cloned().unwrap_or(json!(""));
            let text = |field: &str| {
                current
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let mut fields = Map::new();
            fields.insert("url".into(), get("url"));
            if matches!(key, "kavita" | "grimmory" | "audiobookshelf") {
                fields.insert(
                    "public_url".into(),
                    current
                        .get("public_url")
                        .cloned()
                        .unwrap_or_else(|| get("url")),
                );
            }
            if key == "speech" {
                fields.insert(
                    "model".into(),
                    current.get("model").cloned().unwrap_or(json!("whisper-1")),
                );
                fields.insert("command".into(), get("command"));
            }
            if key == "blackhole" {
                fields.insert("watch_dir".into(), get("watch_dir"));
                fields.insert("save_path".into(), get("save_path"));
            }
            if key == "grimmory" {
                fields.insert("username".into(), get("username"));
            }
            if matches!(key, "qbittorrent" | "transmission" | "deluge" | "rtorrent") {
                fields.insert("username".into(), get("username"));
                let client_root = self
                    .config
                    .get("engine")
                    .and_then(|engine| engine.get("client_media_root"))
                    .and_then(Value::as_str)
                    .unwrap_or("/data");
                fields.insert(
                    "save_path".into(),
                    current
                        .get("save_path")
                        .cloned()
                        .unwrap_or_else(|| json!(format!("{client_root}/downloads/gather"))),
                );
            }
            if key == "nzbget" {
                fields.insert("username".into(), get("username"));
            }
            if matches!(key, "sabnzbd" | "nzbget" | "qbittorrent" | "transmission" | "deluge" | "rtorrent") {
                let (remote, local) = paths::defaults(&self.config);
                fields.insert(
                    "remote_download_root".into(),
                    current
                        .get("remote_download_root")
                        .cloned()
                        .unwrap_or_else(|| json!(remote)),
                );
                fields.insert(
                    "local_download_root".into(),
                    current
                        .get("local_download_root")
                        .cloned()
                        .unwrap_or_else(|| json!(local)),
                );
            }
            let credential_configured = secret.is_some_and(|field| {
                current
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty())
            });
            let invitation_logging_safe = if key == "kavita" {
                json!(current.get("invitation_logging_safe") == Some(&json!(true)))
            } else {
                Value::Null
            };
            let configured = !text("url").is_empty()
                && (secret.is_none()
                    || matches!(key, "libretranslate" | "speech")
                    || credential_configured);
            items.push(json!({
                "id": key,
                "name": name,
                "group": group,
                "fields": Value::Object(fields),
                "credentialField": secret,
                "credentialConfigured": credential_configured,
                "invitationLoggingSafe": invitation_logging_safe,
                "configured": configured,
            }));
        }
        Ok(items)
    }

    pub fn candidate(&self, key: &str, body: &Value) -> Result<Map<String, Value>> {
        let current = self.current(key)?;
        let secret = CONNECTIONS
            .iter()
            .find(|c| c.0 == key)
            .ok_or_else(|| invalid("Choose a supported connection."))?
            .3;
        let body = body
            .as_object()
            .ok_or_else(|| invalid("Check the connection fields."))?;
        let mut allowed: Vec<&str> = vec!["url", "username", "credential", "save_path"];
        if matches!(key, "kavita" | "grimmory" | "audiobookshelf") {
            allowed.push("public_url");
        }
        if key == "kavita" {
            allowed.push("invitation_logging_safe");
        }
        if key == "speech" {
            allowed.push("model");
            allowed.push("command");
        }
        if key == "blackhole" {
            allowed = vec!["watch_dir", "save_path"];
        }
        if matches!(key, "sabnzbd" | "nzbget" | "qbittorrent" | "transmission" | "deluge" | "rtorrent") {
            allowed.extend(["remote_download_root", "local_download_root"]);
        }
        if body.keys().any(|k| !allowed.contains(&k.as_str())) {
            return Err(invalid("Check the connection fields."));
        }
        let body_str = |field: &str| body.get(field).and_then(Value::as_str);
        let current_str = |field: &str| current.get(field).and_then(Value::as_str);
        if key == "blackhole" {
            let watch = body_str("watch_dir")
                .or_else(|| current_str("watch_dir"))
                .unwrap_or("")
                .trim()
                .to_string();
            let save = body_str("save_path")
                .or_else(|| current_str("save_path"))
                .unwrap_or("")
                .trim()
                .to_string();
            if watch.is_empty()
                || watch.chars().count() > 1024
                || watch.contains(['\n', '\r', '\0'])
            {
                return Err(invalid("Enter a Blackhole watch folder path."));
            }
            if save.chars().count() > 1024 || save.contains(['\n', '\r', '\0']) {
                return Err(invalid("Check the Blackhole completed folder path."));
            }
            let mut candidate = current.clone();
            candidate.insert("watch_dir".into(), json!(watch));
            candidate.insert("save_path".into(), json!(save));
            candidate.insert("name".into(), json!("Blackhole"));
            return Ok(candidate);
        }
        let speech_command = if key == "speech" {
            body_str("command")
                .or_else(|| current_str("command"))
                .unwrap_or("")
                .trim()
                .to_string()
        } else {
            String::new()
        };
        let raw_url = body_str("url")
            .or_else(|| current_str("url"))
            .unwrap_or("");
        let url = if key == "speech" && raw_url.trim().is_empty() && !speech_command.is_empty() {
            String::new()
        } else {
            valid_url(raw_url)?
        };
        let official = match key {
            "opensubtitles" => Some(("https://api.opensubtitles.com", "OpenSubtitles uses its official API address.")),
            "subdl" => Some(("https://api.subdl.com", "SubDL uses its official API address.")),
            "tmdb" => Some(("https://api.themoviedb.org", "TMDB uses its official server address.")),
            "hardcover" => Some(("https://api.hardcover.app", "Hardcover uses its official server address.")),
            _ => None,
        };
        if let Some((expected, message)) = official {
            if url != expected {
                return Err(invalid(message));
            }
        }
        let credential = body.get("credential").and_then(Value::as_str).unwrap_or("");
        if body
            .get("credential")
            .is_some_and(|v| !v.is_string())
            || credential.chars().count() > 4096
            || credential.contains(['\n', '\r', '\0'])
        {
            return Err(invalid("The connection credential is invalid."));
        }
        let explicit_secret = secret.is_some()
            && !matches!(key, "libretranslate" | "speech");
        let current_url_trimmed = current_str("url").unwrap_or("").trim_end_matches('/');
        if explicit_secret && url != current_url_trimmed && credential.is_empty() {
            return Err(invalid(
                "Enter the credential again when changing the server address.",
            ));
        }
        let mut candidate = current.clone();
        candidate.insert("url".into(), json!(url));
        if let Some(field) = secret {
            let existing = if url == current_url_trimmed {
                current_str(field).unwrap_or("")
            } else {
                ""
            };
            let value = if credential.is_empty() {
                existing
            } else {
                credential
            };
            candidate.insert(field.into(), json!(value));
        }
        if let Some(field) = secret {
            if explicit_secret
                && candidate
                    .get(field)
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
            {
                return Err(invalid("Enter the API key or password for this service."));
            }
        }
        if key == "speech" {
            let model = body_str("model")
                .or_else(|| current_str("model"))
                .unwrap_or("whisper-1");
            let valid = (1..=120).contains(&model.len())
                && model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b));
            if !valid {
                return Err(invalid("Enter a supported speech model ID."));
            }
            candidate.insert("model".into(), json!(model));
            if !speech_command.is_empty() {
                if speech_command.chars().count() > 500
                    || speech_command.chars().any(char::is_control)
                {
                    return Err(invalid("Check the Whisper command."));
                }
                candidate.insert("command".into(), json!(speech_command));
            } else {
                candidate.remove("command");
            }
        }
        if key == "hardcover" {
            let cleaned = candidate
                .get("api_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .strip_prefix("Bearer ")
                .unwrap_or_else(|| candidate.get("api_key").and_then(Value::as_str).unwrap_or(""))
                .trim()
                .to_string();
            candidate.insert("api_key".into(), json!(cleaned));
        }
        if matches!(key, "kavita" | "grimmory" | "audiobookshelf") {
            let public_raw = body_str("public_url")
                .or_else(|| current_str("public_url"))
                .unwrap_or(url.as_str());
            candidate.insert("public_url".into(), json!(valid_url(public_raw)?));
        }
        if key == "kavita" {
            let safe = body
                .get("invitation_logging_safe")
                .or_else(|| current.get("invitation_logging_safe"))
                .cloned()
                .unwrap_or(json!(false));
            if !safe.is_boolean() {
                return Err(invalid("Confirm the reader invitation privacy setting."));
            }
            candidate.insert("invitation_logging_safe".into(), safe);
        }
        if matches!(key, "qbittorrent" | "transmission" | "grimmory") {
            let username = body_str("username")
                .or_else(|| current_str("username"))
                .unwrap_or("");
            let trimmed = username.trim();
            if !(1..=128).contains(&trimmed.chars().count()) {
                return Err(invalid("Enter the download-client username."));
            }
            candidate.insert("username".into(), json!(trimmed));
        }
        if matches!(key, "nzbget" | "deluge" | "rtorrent") {
            let username = body_str("username")
                .or_else(|| current_str("username"))
                .unwrap_or("")
                .trim();
            if username.chars().count() > 128 || username.contains(['\n', '\r', '\0']) {
                return Err(invalid("Check the download-client username."));
            }
            candidate.insert("username".into(), json!(username));
        }
        let mut validated_remote = String::new();
        if matches!(key, "sabnzbd" | "nzbget" | "qbittorrent" | "transmission") {
            let (remote, local) = paths::defaults(&self.config);
            let remote_input = body_str("remote_download_root")
                .or_else(|| current_str("remote_download_root"))
                .unwrap_or(&remote);
            let local_input = body_str("local_download_root")
                .or_else(|| current_str("local_download_root"))
                .unwrap_or(&local);
            let (remote, local) = paths::validate_mapping(&self.config, remote_input, local_input)?;
            validated_remote = remote.clone();
            candidate.insert("remote_download_root".into(), json!(remote));
            candidate.insert("local_download_root".into(), json!(local));
        }
        if matches!(key, "qbittorrent" | "transmission" | "deluge" | "rtorrent") {
            let (remote_base, windows) = paths::remote_path(&validated_remote)?;
            let separator = if windows { '\\' } else { '/' };
            let default_save = format!(
                "{}{separator}gather",
                remote_base.trim_end_matches(['/', '\\'])
            );
            let location = body_str("save_path")
                .or_else(|| current_str("save_path"))
                .map(str::to_string)
                .unwrap_or(default_save);
            paths::relative_remote(&location, &validated_remote)?;
            candidate.insert("save_path".into(), json!(location));
        }
        Ok(candidate)
    }

    pub fn test(&self, key: &str, body: &Value) -> Result<()> {
        let candidate = self.candidate(key, body)?;
        probe(key, &candidate, &self.config)?;
        Ok(())
    }

    /// `save()` — probe, create the download category, persist encrypted overrides.
    pub fn save(&mut self, key: &str, body: &Value) -> Result<()> {
        let candidate = self.candidate(key, body)?;
        let verified = probe(key, &candidate, &self.config)?;
        if key == "sabnzbd" {
            ensure_sabnzbd_category(&candidate)?;
        } else if key == "qbittorrent" {
            ensure_qbittorrent_category(&candidate)?;
        }
        self.store(key, candidate, verified)
    }

    /// Sanitized subtitle-provider configuration for the Subtitles settings
    /// screen. Credentials are never returned; only whether one is saved.
    pub fn subtitle_providers(&self) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        for (key, name, default_url) in [
            ("opensubtitles", "OpenSubtitles", "https://api.opensubtitles.com"),
            ("subdl", "SubDL", "https://api.subdl.com"),
        ] {
            let current = self.current(key)?;
            let configured = current
                .get("api_key")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty());
            rows.push(json!({
                "id": key,
                "name": name,
                "configured": configured,
                "url": current.get("url").and_then(Value::as_str).unwrap_or(default_url),
                "accounts": self.subtitle_accounts()?.iter().filter(|row| row["kind"] == json!(key)).count(),
            }));
        }
        let embedded = self.current("embedded")?;
        rows.push(json!({
            "id": "embedded",
            "name": "Embedded subtitles",
            "configured": embedded
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            "url": Value::Null,
            "accounts": 0,
        }));
        Ok(rows)
    }

    /// Sanitized list of saved subtitle provider accounts. Several accounts
    /// may exist per provider kind; credentials are never returned.
    pub fn subtitle_accounts(&self) -> Result<Vec<Value>> {
        let accounts = object(&self.config, "subtitle_accounts")
            .cloned()
            .unwrap_or_default();
        let mut rows: Vec<Value> = accounts
            .into_iter()
            .map(|(id, value)| {
                let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
                let configured = value
                    .get("api_key")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty());
                json!({
                    "id": id,
                    "kind": kind,
                    "name": value.get("name").cloned().unwrap_or(json!(kind)),
                    "configured": configured,
                    "enabled": value.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    "url": value.get("url").cloned().unwrap_or(Value::Null),
                    "username": value.get("username").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Ok(rows)
    }

    /// Save one named subtitle provider account. `id` empty or `new` creates an
    /// account under a generated id; otherwise the existing account is updated.
    /// A blank credential keeps the saved key and `clear: true` removes it.
    pub fn save_subtitle_account(&mut self, id: &str, body: &Value) -> Result<String> {
        let object = body
            .as_object()
            .ok_or_else(|| invalid("Check the subtitle provider account fields."))?;
        if object.keys().any(|name| {
            !matches!(
                name.as_str(),
                "kind" | "name" | "url" | "api_key" | "credential" | "enabled" | "clear"
            )
        }) {
            return Err(invalid("Check the subtitle provider account fields."));
        }
        let mut updated = Map::new();
        for name in OVERRIDE_KEYS {
            if let Some(value) = self.config.get(name) {
                updated.insert(name.to_string(), value.clone());
            }
        }
        let entry = updated
            .entry("subtitle_accounts".to_string())
            .or_insert_with(|| json!({}));
        if !entry.is_object() {
            *entry = json!({});
        }
        let accounts = entry.as_object_mut().expect("subtitle accounts object");
        let id = id.trim();
        let existing_id = if id.is_empty() || id == "new" {
            None
        } else if accounts.contains_key(id) {
            Some(id.to_string())
        } else {
            return Err(invalid("Choose an existing subtitle provider account."));
        };
        let mut candidate = existing_id
            .as_deref()
            .and_then(|key| accounts.get(key))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let cleared = object.get("clear").and_then(Value::as_bool) == Some(true);
        if cleared {
            candidate.remove("api_key");
        }
        if let Some(kind) = object.get("kind").and_then(Value::as_str).map(str::trim) {
            if !SUBTITLE_ACCOUNT_KINDS.contains(&kind) {
                return Err(invalid("Choose OpenSubtitles or SubDL for the account."));
            }
            candidate.insert("kind".into(), json!(kind));
        }
        let kind = candidate
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Choose OpenSubtitles or SubDL for the account."))?
            .to_string();
        if let Some(name) = object.get("name").and_then(Value::as_str).map(str::trim) {
            if name.chars().count() > 80 || name.chars().any(char::is_control) {
                return Err(invalid("Check the account name."));
            }
            if !name.is_empty() {
                candidate.insert("name".into(), json!(name));
            }
        }
        if !candidate.contains_key("name") {
            candidate.insert(
                "name".into(),
                json!(if kind == "opensubtitles" { "OpenSubtitles" } else { "SubDL" }),
            );
        }
        if let Some(enabled) = object.get("enabled") {
            let enabled = enabled
                .as_bool()
                .ok_or_else(|| invalid("Check the account fields."))?;
            candidate.insert("enabled".into(), json!(enabled));
        }
        if let Some(secret) = object
            .get("api_key")
            .or_else(|| object.get("credential"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if secret.chars().count() > 500 || secret.chars().any(char::is_control) {
                return Err(invalid("Check the subtitle provider API key."));
            }
            candidate.insert("api_key".into(), json!(secret));
        }
        if let Some(url) = object
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            candidate.insert("url".into(), json!(valid_url(url)?));
        }
        if !cleared
            && !candidate
                .get("api_key")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        {
            return Err(invalid("Enter a subtitle provider API key."));
        }
        let account_id = existing_id.clone().unwrap_or_else(|| {
            let mut index = accounts.len() + 1;
            loop {
                let candidate_id = format!("{kind}-{index}");
                if !accounts.contains_key(&candidate_id) {
                    break candidate_id;
                }
                index += 1;
            }
        });
        accounts.insert(account_id.clone(), Value::Object(candidate));
        self.persist(updated)?;
        Ok(account_id)
    }

    /// Remove a named subtitle provider account.
    pub fn delete_subtitle_account(&mut self, id: &str) -> Result<()> {
        let mut updated = Map::new();
        for name in OVERRIDE_KEYS {
            if let Some(value) = self.config.get(name) {
                updated.insert(name.to_string(), value.clone());
            }
        }
        let Some(accounts) = updated
            .get_mut("subtitle_accounts")
            .and_then(Value::as_object_mut)
        else {
            return Err(invalid("Choose an existing subtitle provider account."));
        };
        if accounts.remove(id).is_none() {
            return Err(invalid("Choose an existing subtitle provider account."));
        }
        self.persist(updated)
    }

    /// Save a LibreTranslate, OpenAI-compatible, Gemini or Google Cloud
    /// translation provider. A blank credential keeps the saved key;
    /// `clear: true` removes it.
    pub fn save_translation_provider(&mut self, key: &str, body: &Value) -> Result<()> {
        if !matches!(key, "libretranslate" | "openai" | "gemini" | "google") {
            return Err(invalid(
                "Choose LibreTranslate, an OpenAI-compatible translator, Gemini or Google Translate.",
            ));
        }
        let label = match key {
            "openai" => "OpenAI-compatible",
            "gemini" => "Gemini",
            "google" => "Google Translate",
            _ => "LibreTranslate",
        };
        let object = body
            .as_object()
            .ok_or_else(|| invalid("Check the translation provider fields."))?;
        if object.keys().any(|name| {
            !matches!(
                name.as_str(),
                "url" | "api_key" | "credential" | "model" | "clear"
            )
        }) {
            return Err(invalid("Check the translation provider fields."));
        }
        let cleared = object.get("clear").and_then(Value::as_bool) == Some(true);
        let mut candidate = self.current(key)?;
        let text = |field: &str| {
            object
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        if cleared {
            candidate.remove("api_key");
            candidate.remove("model");
            candidate.remove("url");
            candidate.insert("name".into(), json!(label));
            return self.store(key, candidate, json!({}));
        }
        let raw_url = text("url")
            .map(str::to_string)
            .or_else(|| {
                candidate
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let url = valid_url(&raw_url)?;
        candidate.insert("url".into(), json!(url));
        if let Some(secret) = text("api_key").or_else(|| text("credential")) {
            if secret.chars().count() > 4096 || secret.contains(['\n', '\r', '\0']) {
                return Err(invalid("The translation provider API key is invalid."));
            }
            candidate.insert("api_key".into(), json!(secret));
        } else if let Some(existing) = text("credential") {
            candidate.insert("api_key".into(), json!(existing));
        }
        if matches!(key, "openai" | "gemini") {
            let default_model = if key == "gemini" {
                "gemini-2.5-flash"
            } else {
                "gpt-4o-mini"
            };
            let model = text("model")
                .map(str::to_string)
                .or_else(|| {
                    candidate
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| default_model.to_string());
            if model.len() > 120
                || !model.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/')
                })
            {
                return Err(invalid("Choose a supported translation model."));
            }
            candidate.insert("model".into(), json!(model));
            if candidate
                .get("api_key")
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
            {
                return Err(invalid(if key == "gemini" {
                    "Enter the Gemini API key."
                } else {
                    "Enter the OpenAI-compatible API key."
                }));
            }
        } else if key == "google" {
            if candidate
                .get("api_key")
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
            {
                return Err(invalid("Enter the Google Translate API key."));
            }
            if let Some(model) = text("model") {
                candidate.insert("model".into(), json!(model));
            }
        } else if let Some(model) = text("model") {
            candidate.insert("model".into(), json!(model));
        }
        candidate.insert("name".into(), json!(label));
        let verified = probe(key, &candidate, &self.config)?;
        self.store(key, candidate, verified)
    }

    /// Save an OpenSubtitles or SubDL API key in the encrypted connection
    /// store without adding either provider as a Connections card. Blank input
    /// keeps the saved key; `clear: true` removes it.
    pub fn save_subtitle_provider(&mut self, key: &str, body: &Value) -> Result<()> {
        if key == "embedded" {
            let object = body
                .as_object()
                .ok_or_else(|| invalid("Check the embedded subtitle settings."))?;
            if object.keys().any(|name| name != "enabled" && name != "clear") {
                return Err(invalid("Check the embedded subtitle settings."));
            }
            let mut candidate = self.current("embedded")?;
            let enabled = object.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                && object.get("clear").and_then(Value::as_bool) != Some(true);
            candidate.insert("enabled".into(), json!(enabled));
            candidate.insert("name".into(), json!("Embedded subtitles"));
            return self.store("embedded", candidate, json!({}));
        }
        if !matches!(key, "opensubtitles" | "subdl") {
            return Err(invalid("Choose OpenSubtitles, SubDL or embedded subtitles."));
        }
        let object = body
            .as_object()
            .ok_or_else(|| invalid("Check the subtitle provider fields."))?;
        if object
            .keys()
            .any(|name| !matches!(name.as_str(), "api_key" | "credential" | "url" | "clear"))
        {
            return Err(invalid("Check the subtitle provider fields."));
        }
        let mut candidate = self.current(key)?;
        let cleared = object.get("clear").and_then(Value::as_bool) == Some(true);
        if cleared {
            candidate.remove("api_key");
        }
        if let Some(secret) = object
            .get("api_key")
            .or_else(|| object.get("credential"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if secret.chars().count() > 500 || secret.chars().any(char::is_control) {
                return Err(invalid("Check the subtitle provider API key."));
            }
            candidate.insert("api_key".into(), json!(secret));
        }
        if let Some(url) = object
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            candidate.insert("url".into(), json!(valid_url(url)?));
        }
        if !cleared
            && !candidate
                .get("api_key")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        {
            return Err(invalid("Enter a subtitle provider API key."));
        }
        candidate.insert(
            "name".into(),
            json!(if key == "opensubtitles" { "OpenSubtitles" } else { "SubDL" }),
        );
        self.store(key, candidate, json!({}))
    }

    fn store(&mut self, key: &str, candidate: Map<String, Value>, verified: Value) -> Result<()> {
        let mut updated = Map::new();
        for name in OVERRIDE_KEYS {
            if let Some(value) = self.config.get(name) {
                updated.insert(name.to_string(), value.clone());
            }
        }
        if key == "prowlarr" {
            updated.insert("indexer_connector".into(), Value::Object(candidate));
        } else if matches!(key, "sabnzbd" | "nzbget" | "qbittorrent" | "transmission" | "deluge" | "rtorrent" | "blackhole") {
            let entry = updated
                .entry("download_clients".to_string())
                .or_insert_with(|| json!({}));
            if let Some(map) = entry.as_object_mut() {
                map.insert(key.to_string(), Value::Object(candidate));
            }
        } else if key == "tmdb" {
            updated.insert(
                "tmdb_key".into(),
                candidate.get("api_key").cloned().unwrap_or(json!("")),
            );
        } else if key == "hardcover" {
            updated.insert(
                "hardcover_key".into(),
                candidate.get("api_key").cloned().unwrap_or(json!("")),
            );
        } else {
            let keep_key = matches!(
                key,
                "kavita" | "opensubtitles" | "subdl" | "audiobookshelf" | "libretranslate" | "openai" | "gemini" | "google" | "speech"
            );
            let mut public = Map::new();
            for (field, value) in &candidate {
                if field != "api_key" || keep_key {
                    public.insert(field.clone(), value.clone());
                }
            }
            public.entry("name".to_string()).or_insert_with(|| {
                json!(CONNECTIONS
                    .iter()
                    .find(|c| c.0 == key)
                    .map(|c| c.1)
                    .unwrap_or(key))
            });
            if key == "suwayomi" {
                updated.insert(
                    "illustrated_sources".into(),
                    verified
                        .get("illustrated_sources")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                );
                public.insert(
                    "catalog_sources".into(),
                    verified
                        .get("catalog_sources")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                );
            }
            let entry = updated
                .entry("services".to_string())
                .or_insert_with(|| json!({}));
            if let Some(map) = entry.as_object_mut() {
                map.insert(key.to_string(), Value::Object(public));
            }
            if matches!(key, "plex" | "emby" | "jellyfin") {
                let server_id = verified.get("server_id").cloned().unwrap_or(json!(""));
                let providers = updated
                    .entry("media_providers".to_string())
                    .or_insert_with(|| json!({}));
                if let Some(map) = providers.as_object_mut() {
                    let entry = map.entry(key.to_string()).or_insert_with(|| json!({}));
                    if let Some(provider) = entry.as_object_mut() {
                        provider.insert("server_id".into(), server_id);
                        if key != "plex" {
                            provider.insert(
                                "url".into(),
                                candidate.get("url").cloned().unwrap_or(json!("")),
                            );
                        }
                    }
                }
                let directory = updated
                    .entry("user_directory".to_string())
                    .or_insert_with(|| json!({}));
                if let Some(map) = directory.as_object_mut() {
                    let entry = map.entry(key.to_string()).or_insert_with(|| json!({}));
                    if let Some(folder) = entry.as_object_mut() {
                        let token_key = if key == "plex" { "token" } else { "api_key" };
                        folder.insert(
                            token_key.into(),
                            candidate.get("api_key").cloned().unwrap_or(json!("")),
                        );
                    }
                }
            }
        }
        self.persist(updated)
    }

    /// Sanitized native indexer list (API keys are never returned).
    pub fn native_indexer_rows(&self) -> Result<Vec<Value>> {
        let rows = self
            .config
            .get("native_indexers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(rows.iter().map(crate::native_indexers::public_row).collect())
    }

    fn raw_native_indexers(&self) -> Vec<Value> {
        self.config
            .get("native_indexers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// Create or update a native Newznab/Torznab indexer.
    pub fn save_native_indexer(&mut self, payload: &Value) -> Result<Value> {
        let id = payload.get("id").and_then(Value::as_i64).filter(|value| *value > 0);
        let mut rows = self.raw_native_indexers();
        let existing = id.and_then(|id| {
            rows.iter()
                .find(|row| row.get("id").and_then(Value::as_i64) == Some(id))
                .cloned()
        });
        if id.is_some() && existing.is_none() {
            return Err(invalid("Choose an existing indexer."));
        }
        let checked = crate::native_indexers::validate(payload, existing.as_ref())
            .map_err(invalid)?;
        let mut next = checked;
        if let Some(object) = next.as_object_mut() {
            object.insert("id".into(), json!(id.unwrap_or_else(|| {
                rows.iter().filter_map(|row| row.get("id").and_then(Value::as_i64)).max().unwrap_or(0) + 1
            })));
        }
        if let Some(id) = id {
            rows = rows
                .into_iter()
                .map(|row| if row.get("id").and_then(Value::as_i64) == Some(id) { next.clone() } else { row })
                .collect();
        } else {
            rows.push(next.clone());
        }
        let mut updated = self.overrides.clone();
        updated.insert("native_indexers".into(), Value::Array(rows));
        self.persist(updated)?;
        Ok(crate::native_indexers::public_row(&next))
    }

    /// Delete a native indexer by id.
    pub fn delete_native_indexer(&mut self, id: i64) -> Result<()> {
        let mut rows = self.raw_native_indexers();
        let before = rows.len();
        rows.retain(|row| row.get("id").and_then(Value::as_i64) != Some(id));
        if rows.len() == before {
            return Err(invalid("Choose an existing indexer."));
        }
        let mut updated = self.overrides.clone();
        updated.insert("native_indexers".into(), Value::Array(rows));
        self.persist(updated)
    }

    /// Raw (secret-bearing) indexer row for a connection test.
    pub fn native_indexer_for_test(&self, payload: &Value) -> Result<Value> {
        if let Some(id) = payload.get("id").and_then(Value::as_i64) {
            let rows = self.raw_native_indexers();
            let existing = rows
                .iter()
                .find(|row| row.get("id").and_then(Value::as_i64) == Some(id))
                .ok_or_else(|| invalid("Choose an existing indexer."))?;
            let mut merged = existing.clone();
            if let (Some(base), Some(object)) = (payload.as_object(), merged.as_object_mut()) {
                for (key, value) in base {
                    if key == "apiKey"
                        && value.as_str().is_some_and(|text| text.trim().is_empty())
                    {
                        continue;
                    }
                    object.insert(key.clone(), value.clone());
                }
            }
            let checked = crate::native_indexers::validate(&merged, Some(existing)).map_err(invalid)?;
            let mut result = checked;
            if let Some(object) = result.as_object_mut() {
                object.insert("id".into(), json!(id));
            }
            return Ok(result);
        }
        let toggled = json!({"enabled": true, "kind": "newznab", "url": payload.get("url").cloned().unwrap_or(Value::Null), "name": payload.get("name").cloned().unwrap_or(json!("Indexer")), "apiKey": payload.get("apiKey").cloned().unwrap_or(Value::Null), "categories": payload.get("categories").cloned().unwrap_or(json!(""))});
        let mut merged = toggled;
        if let (Some(base), Some(object)) = (payload.as_object(), merged.as_object_mut()) {
            for (key, value) in base {
                object.insert(key.clone(), value.clone());
            }
        }
        crate::native_indexers::validate(&merged, None).map_err(invalid)
    }

    /// Raw indexer rows including secrets, for engine search and app sync.
    pub fn raw_native_indexer_list(&self) -> Vec<Value> {
        self.raw_native_indexers()
    }

    /// Saved sync profiles (non-secret behaviour presets).
    pub fn indexer_profiles(&self) -> Result<Vec<Value>> {
        Ok(self
            .config
            .get("indexer_profiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn save_indexer_profile(&mut self, payload: &Value, replaces: Option<&str>) -> Result<Value> {
        let mut profiles = self.indexer_profiles()?;
        let checked = crate::indexer_ops::validate_profile(payload, &mut profiles, replaces).map_err(invalid)?;
        let mut updated = self.overrides.clone();
        updated.insert("indexer_profiles".into(), Value::Array(profiles));
        self.persist(updated)?;
        Ok(checked)
    }

    pub fn delete_indexer_profile(&mut self, name: &str) -> Result<()> {
        let mut profiles = self.indexer_profiles()?;
        let before = profiles.len();
        profiles.retain(|p| p.get("name").and_then(Value::as_str) != Some(name));
        if profiles.len() == before {
            return Err(invalid("Choose an existing sync profile."));
        }
        let mut updated = self.overrides.clone();
        updated.insert("indexer_profiles".into(), Value::Array(profiles));
        self.persist(updated)
    }

    fn raw_indexer_apps(&self) -> Vec<Value> {
        self.config
            .get("indexer_apps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// Sanitized app list (API keys are never returned).
    pub fn indexer_apps(&self) -> Result<Vec<Value>> {
        Ok(self.raw_indexer_apps().iter().map(crate::indexer_ops::public_app).collect())
    }

    /// Raw app rows including API keys, for connection tests and sync.
    pub fn raw_indexer_app_rows(&self) -> Vec<Value> {
        self.raw_indexer_apps()
    }

    pub fn save_indexer_app(&mut self, payload: &Value, id: Option<i64>) -> Result<Value> {
        let mut apps = self.raw_indexer_apps();
        if let Some(id) = id {
            if !apps.iter().any(|app| app.get("id").and_then(Value::as_i64) == Some(id)) {
                return Err(invalid("Choose an existing app."));
            }
        }
        let checked = crate::indexer_ops::validate_app(payload, &mut apps, id).map_err(invalid)?;
        let mut updated = self.overrides.clone();
        updated.insert("indexer_apps".into(), Value::Array(apps));
        self.persist(updated)?;
        Ok(crate::indexer_ops::public_app(&checked))
    }

    pub fn delete_indexer_app(&mut self, id: i64) -> Result<()> {
        let mut apps = self.raw_indexer_apps();
        let before = apps.len();
        apps.retain(|app| app.get("id").and_then(Value::as_i64) != Some(id));
        if apps.len() == before {
            return Err(invalid("Choose an existing app."));
        }
        let mut updated = self.overrides.clone();
        updated.insert("indexer_apps".into(), Value::Array(apps));
        self.persist(updated)
    }

    /// TVDB API key from settings or saved overrides.
    pub fn tvdb_key(&self) -> Option<String> {
        self.config
            .get("tvdb_api_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    pub fn save_tvdb_key(&mut self, key: &str) -> Result<()> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            let mut updated = self.overrides.clone();
            updated.remove("tvdb_api_key");
            return self.persist(updated);
        }
        if trimmed.len() > 512 || trimmed.chars().any(|c| c.is_control()) {
            return Err(invalid("Enter a valid TVDB API key."));
        }
        let mut updated = self.overrides.clone();
        updated.insert("tvdb_api_key".into(), json!(trimmed));
        self.persist(updated)
    }

    /// Encrypt and write the full override map, then refresh the in-memory
    /// effective configuration.
    fn persist(&mut self, updated: Map<String, Value>) -> Result<()> {
        let encrypted = self.cipher.encrypt_json(&Value::Object(updated.clone()));
        let temporary = self.path.with_extension("pending");
        let write = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode_private()
                .open(&temporary)?;
            file.write_all(encrypted.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
            }
            fs::rename(&temporary, &self.path)
        })();
        if write.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write?;
        if let Some(target) = self.config.as_object_mut() {
            for removed in self.overrides.keys().filter(|name| !updated.contains_key(*name)) {
                target.remove(removed);
            }
            for (name, value) in &updated {
                target.insert(name.clone(), value.clone());
            }
        }
        self.overrides = updated;
        Ok(())
    }
}

trait PrivateMode {
    fn mode_private(&mut self) -> &mut Self;
}

impl PrivateMode for fs::OpenOptions {
    fn mode_private(&mut self) -> &mut Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            self.mode(0o600);
        }
        self
    }
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

const VERIFY_FAILED: &str =
    "Could not verify the connection. Check the address, credential and service status.";

fn basic_auth_header(username: &str, password: &str) -> Option<String> {
    if username.is_empty() && password.is_empty() {
        return None;
    }
    use base64::Engine as _;
    Some(format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
    ))
}
const TMDB_REJECTED: &str = "TMDB rejected the saved credential. Use its API key or API Read Access Token from your TMDB account settings.";
const TMDB_UNVERIFIED: &str =
    "TMDB could not be verified. Check the credential and the server\u{2019}s connection to TMDB.";

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

fn service() -> Error {
    Error::Service(VERIFY_FAILED.to_string())
}

struct Reply {
    status: u16,
    body: String,
    set_cookie: Vec<String>,
    headers: Vec<(String, String)>,
}

impl Reply {
    fn json(&self) -> Result<Value> {
        serde_json::from_str(&self.body).map_err(|_| service())
    }

    fn header(&self, wanted: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    }
}

fn agent() -> ureq::Agent {
    crate::outbound::agent_or_closed(0, None)
}

struct Request<'a> {
    method: &'a str,
    url: &'a str,
    headers: Vec<(String, String)>,
    query: Vec<(String, String)>,
    json: Option<Value>,
    form: Option<Vec<(String, String)>>,
    cookie: Option<&'a str>,
}

impl<'a> Request<'a> {
    fn new(method: &'a str, url: &'a str) -> Self {
        Request {
            method,
            url,
            headers: Vec::new(),
            query: Vec::new(),
            json: None,
            form: None,
            cookie: None,
        }
    }

    fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    fn query(mut self, name: &str, value: impl Into<String>) -> Self {
        self.query.push((name.to_string(), value.into()));
        self
    }

    fn json(mut self, value: Value) -> Self {
        self.json = Some(value);
        self
    }

    fn form(mut self, values: Vec<(String, String)>) -> Self {
        self.form = Some(values);
        self
    }

    fn cookie(mut self, cookie: &'a str) -> Self {
        self.cookie = Some(cookie);
        self
    }

    fn send(&self) -> std::result::Result<Reply, ureq::Error> {
        let mut request = agent().request(self.method, self.url);
        for (name, value) in &self.headers {
            request = request.set(name, value);
        }
        for (name, value) in &self.query {
            request = request.query(name, value);
        }
        if let Some(cookie) = self.cookie {
            request = request.set("Cookie", cookie);
        }
        let response = if let Some(body) = &self.json {
            request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string())
        } else if let Some(form) = &self.form {
            let encoded: Vec<(&str, &str)> = form
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            request.send_form(&encoded)
        } else {
            request.call()
        };
        let reply = match response {
            Ok(reply) => reply,
            Err(ureq::Error::Status(code, reply)) => {
                let headers = reply
                    .headers_names()
                    .into_iter()
                    .filter(|name| name.eq_ignore_ascii_case("x-transmission-session-id"))
                    .filter_map(|name| reply.header(&name).map(|v| (name.clone(), v.to_string())))
                    .collect();
                return Ok(Reply {
                    status: code,
                    body: reply.into_string().unwrap_or_default(),
                    set_cookie: Vec::new(),
                    headers,
                });
            }
            Err(error) => return Err(error),
        };
        let mut set_cookie = Vec::new();
        let mut headers = Vec::new();
        for name in reply.headers_names() {
            if let Some(value) = reply.header(&name) {
                if name.eq_ignore_ascii_case("set-cookie") {
                    set_cookie.push(value.to_string());
                }
                if name.eq_ignore_ascii_case("x-transmission-session-id") {
                    headers.push((name.clone(), value.to_string()));
                }
            }
        }
        Ok(Reply {
            status: reply.status(),
            body: reply.into_string().unwrap_or_default(),
            set_cookie,
            headers,
        })
    }
}

pub fn media_auth_headers(device_id: &str, token: Option<&str>) -> Vec<(String, String)> {
    let mut auth = format!(
        "MediaBrowser Client=\"Stories on Hand\", Device=\"Stories on Hand Web\", DeviceId=\"{device_id}\", Version=\"0.1\""
    );
    if let Some(token) = token {
        auth.push_str(&format!(", Token=\"{token}\""));
    }
    let mut headers = vec![
        ("Authorization".to_string(), auth.clone()),
        ("X-Emby-Authorization".to_string(), auth),
    ];
    if let Some(token) = token {
        headers.push(("X-Emby-Token".to_string(), token.to_string()));
    }
    headers
}

fn apply_headers<'a>(mut request: Request<'a>, headers: &[(String, String)]) -> Request<'a> {
    for (name, value) in headers {
        request = request.header(name, value.clone());
    }
    request
}

// ---------------------------------------------------------------------------
// Client-specific probe helpers
// ---------------------------------------------------------------------------

fn kavita_libraries(url: &str, key: &str) -> Result<()> {
    let reply = Request::new("GET", &format!("{url}/api/library/libraries"))
        .header("x-api-key", key)
        .send()
        .map_err(|_| service())?;
    if reply.status != 200 {
        return Err(invalid(
            "Connect a reader administrator to manage reader accounts.",
        ));
    }
    let data = reply.json()?;
    if !data.is_array() {
        return Err(invalid("The reader library list is unavailable."));
    }
    Ok(())
}

fn grimmory_libraries(url: &str, username: &str, password: &str) -> Result<()> {
    let reply = Request::new("POST", &format!("{url}/api/v1/auth/login"))
        .json(json!({"username": username, "password": password}))
        .send()
        .map_err(|_| invalid("Connect a reader administrator to manage reader accounts."))?;
    if reply.status != 200 {
        return Err(invalid(
            "Connect a reader administrator to manage reader accounts.",
        ));
    }
    let data = reply
        .json()
        .map_err(|_| invalid("Connect a reader administrator to manage reader accounts."))?;
    let token = data
        .get("accessToken")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid("The reader did not supply a valid administrator session.")
        })?;
    if !(16..=16000).contains(&token.len()) {
        return Err(invalid(
            "The reader did not supply a valid administrator session.",
        ));
    }
    let reply = Request::new("GET", &format!("{url}/api/v1/libraries"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .map_err(|_| service())?;
    if reply.status != 200 {
        return Err(invalid("The reader library list is unavailable."));
    }
    if !reply.json()?.is_array() {
        return Err(invalid("The reader library list is unavailable."));
    }
    Ok(())
}

fn sab_request(url: &str, key: &str, extra: Vec<(String, String)>) -> Result<Value> {
    let mut form = vec![
        ("apikey".to_string(), key.to_string()),
        ("output".to_string(), "json".to_string()),
    ];
    form.extend(extra);
    let reply = Request::new("POST", &format!("{url}/api"))
        .form(form)
        .send()
        .map_err(|_| service())?;
    if reply.status != 200 {
        return Err(service());
    }
    reply.json()
}

fn qb_login(url: &str, username: &str, password: &str) -> Result<(String, String)> {
    let reply = Request::new("POST", &format!("{url}/api/v2/auth/login"))
        .header("Origin", url)
        .header("Referer", format!("{url}/"))
        .form(vec![
            ("username".to_string(), username.to_string()),
            ("password".to_string(), password.to_string()),
        ])
        .send()
        .map_err(|_| service())?;
    let cookie = reply
        .set_cookie
        .iter()
        .filter_map(|line| line.split(';').next())
        .filter(|pair| pair.starts_with("SID=") || pair.starts_with("QBT_SID"))
        .collect::<Vec<_>>()
        .join("; ");
    // qBittorrent 5.x answers a successful login with `204 No Content` and a
    // session cookie; older releases answer `200 Ok.`. Accept both.
    let authenticated = (reply.status == 200 && reply.body.trim() == "Ok.")
        || (reply.status == 204 && !cookie.is_empty());
    if !authenticated {
        return Err(service());
    }
    if cookie.is_empty() {
        return Err(service());
    }
    Ok((cookie, url.to_string()))
}

fn ensure_sabnzbd_category(candidate: &Map<String, Value>) -> Result<()> {
    let url = candidate.get("url").and_then(Value::as_str).unwrap_or("");
    let key = candidate.get("api_key").and_then(Value::as_str).unwrap_or("");
    let config = sab_request(
        url,
        key,
        vec![("mode".into(), "get_config".into()), ("section".into(), "categories".into())],
    )?;
    let categories = config
        .get("config")
        .and_then(|c| c.get("categories"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if categories
        .iter()
        .any(|row| row.get("name").and_then(Value::as_str) == Some("gather"))
    {
        return Ok(());
    }
    let reply = sab_request(
        url,
        key,
        vec![
            ("mode".into(), "set_config".into()),
            ("section".into(), "categories".into()),
            ("name".into(), "gather".into()),
            ("dir".into(), "gather".into()),
            ("script".into(), "None".into()),
            ("pp".into(), "3".into()),
        ],
    )?;
    if reply
        .get("error")
        .is_some_and(|e| !e.is_null() && e != &json!("") && e != &json!(false))
    {
        return Err(invalid(
            "Could not create Stories on Hand\u{2019}s download category. Existing categories were kept.",
        ));
    }
    Ok(())
}

fn ensure_qbittorrent_category(candidate: &Map<String, Value>) -> Result<()> {
    let url = candidate.get("url").and_then(Value::as_str).unwrap_or("");
    let username = candidate.get("username").and_then(Value::as_str).unwrap_or("");
    let password = candidate.get("password").and_then(Value::as_str).unwrap_or("");
    let save_path = candidate.get("save_path").and_then(Value::as_str).unwrap_or("");
    let (cookie, _) = qb_login(url, username, password)?;
    let reply = Request::new("GET", &format!("{url}/api/v2/torrents/categories"))
        .cookie(&cookie)
        .send()
        .map_err(|_| invalid("Could not read download categories."))?;
    if reply.status != 200 {
        return Err(invalid("Could not read download categories."));
    }
    let categories = reply
        .json()
        .map_err(|_| invalid("Could not read download categories."))?;
    if categories.get("gather").is_some() {
        return Ok(());
    }
    let reply = Request::new("POST", &format!("{url}/api/v2/torrents/createCategory"))
        .cookie(&cookie)
        .form(vec![
            ("category".to_string(), "gather".to_string()),
            ("savePath".to_string(), save_path.to_string()),
        ])
        .send()
        .map_err(|_| invalid("Could not create Stories on Hand\u{2019}s download category."))?;
    if reply.status != 200 {
        return Err(invalid(
            "Could not create Stories on Hand\u{2019}s download category.",
        ));
    }
    Ok(())
}

fn tmdb_probe(credential: &str) -> Result<()> {
    let value = credential.trim();
    if value.is_empty() || value.contains(['\r', '\n', '\0']) {
        return Err(invalid("Enter a TMDB API key or API Read Access Token."));
    }
    let (bearer, token) = if value.len() >= 7 && value[..7].eq_ignore_ascii_case("bearer ") {
        (true, value[7..].trim())
    } else {
        (false, value)
    };
    if token.is_empty() {
        return Err(invalid("Enter a TMDB API key or API Read Access Token."));
    }
    let mut request = Request::new("GET", "https://api.themoviedb.org/3/configuration");
    if bearer || token.matches('.').count() == 2 {
        request = request.header("Authorization", format!("Bearer {token}"));
    } else {
        request = request.query("api_key", token);
    }
    let reply = request.send().map_err(|_| invalid(TMDB_UNVERIFIED))?;
    if matches!(reply.status, 401 | 403) {
        return Err(invalid(TMDB_REJECTED));
    }
    if reply.status != 200 {
        return Err(invalid(TMDB_UNVERIFIED));
    }
    let data = serde_json::from_str::<Value>(&reply.body)
        .map_err(|_| invalid(TMDB_UNVERIFIED))?;
    if data.get("images").is_none() {
        return Err(invalid(TMDB_UNVERIFIED));
    }
    Ok(())
}

fn suwayomi_sources(url: &str) -> Result<Value> {
    let reply = Request::new("GET", &format!("{url}/api/v1/source/list"))
        .send()
        .map_err(|_| service())?;
    if reply.status != 200 {
        return Err(service());
    }
    let sources = reply.json()?;
    let rows = sources.as_array().ok_or_else(service)?;
    let mut catalog = Vec::new();
    let mut identifiers: Vec<String> = Vec::new();
    for row in rows {
        if row.get("lang").and_then(Value::as_str) != Some("en") {
            continue;
        }
        let id = row.get("id").map(|v| v.to_string().trim_matches('"').to_string()).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let nsfw = row.get("isNsfw").and_then(Value::as_bool) == Some(true);
        if !nsfw {
            identifiers.push(id.clone());
        }
        if name == "Webtoons.com" && !nsfw {
            catalog.push(json!({"id": id, "name": "WEBTOON", "kind": "webtoon", "familyOnly": false}));
        }
        if name == "Toonily" {
            let prefs = Request::new("GET", &format!("{url}/api/v1/source/{id}/preferences"))
                .send()
                .map_err(|_| service())?;
            if prefs.status != 200 {
                continue;
            }
            let list = prefs.json()?;
            let mature = list.as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.get("props")
                        .and_then(|props| props.get("key"))
                        .and_then(Value::as_str)
                        == Some("pref_show_mature")
                })
            });
            if mature {
                catalog.push(json!({"id": id, "name": "Toonily", "kind": "manhwa", "familyOnly": true}));
            }
        }
    }
    let mut all = identifiers.clone();
    for row in &catalog {
        if let Some(id) = row.get("id").and_then(Value::as_str) {
            if !all.iter().any(|x| x == id) {
                all.push(id.to_string());
            }
        }
    }
    Ok(json!({"illustrated_sources": all, "catalog_sources": catalog}))
}

fn media_server_probe(
    key: &str,
    value: &Map<String, Value>,
    config: &Value,
) -> Result<Value> {
    let url = value.get("url").and_then(Value::as_str).unwrap_or("");
    let api_key = value.get("api_key").and_then(Value::as_str).unwrap_or("");
    let server = if key == "plex" {
        let reply = Request::new("GET", &format!("{url}/identity"))
            .send()
            .map_err(|_| service())?;
        if reply.status != 200 {
            return Err(service());
        }
        let attribute = reply
            .body
            .split("machineIdentifier=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .map(str::to_string)
            .ok_or_else(service)?;
        Some(attribute)
    } else {
        let reply = Request::new("GET", &format!("{url}/System/Info/Public"))
            .send()
            .map_err(|_| service())?;
        if reply.status != 200 {
            return Err(service());
        }
        let data = serde_json::from_str::<Value>(&reply.body).map_err(|_| service())?;
        data.get("Id").and_then(Value::as_str).map(str::to_string)
    };
    let server = server.filter(|s| !s.is_empty()).ok_or_else(service)?;
    let expected = config
        .get("media_providers")
        .and_then(|providers| providers.get(key))
        .and_then(|provider| provider.get("server_id"))
        .and_then(Value::as_str);
    if let Some(expected) = expected {
        if expected != server {
            return Err(invalid(
                "This is a different media server. Existing accounts must be reviewed before replacing it.",
            ));
        }
    }
    let endpoint = if key == "plex" {
        format!("{url}/library/sections")
    } else {
        format!("{url}/Library/VirtualFolders")
    };
    let request = if key == "plex" {
        Request::new("GET", &endpoint)
            .header("Accept", "application/json")
            .header("X-Plex-Token", api_key)
    } else {
        let headers = media_auth_headers("storiesonhand-connection-test", Some(api_key));
        apply_headers(Request::new("GET", &endpoint), &headers)
    };
    let reply = request.send().map_err(|_| service())?;
    if reply.status != 200 {
        return Err(service());
    }
    let data = reply.json()?;
    let valid = if key == "plex" {
        data.pointer("/MediaContainer/Directory").is_some_and(Value::is_array)
            || data.pointer("/MediaContainer/size").and_then(Value::as_u64) == Some(0)
    } else {
        data.is_array()
    };
    if !valid {
        return Err(service());
    }
    Ok(json!({"server_id": server}))
}

// ---------------------------------------------------------------------------
// Probe dispatch
// ---------------------------------------------------------------------------

fn deluge_probe(url: &str, password: &str) -> Result<()> {
    let reply = Request::new("POST", &format!("{url}/json"))
        .json(json!({"method": "auth.login", "params": [password], "id": 1}))
        .send()
        .map_err(|_| service())?;
    if reply.status != 200 {
        return Err(service());
    }
    let data = reply.json()?;
    if data.get("result").and_then(Value::as_bool) != Some(true) {
        return Err(service());
    }
    Ok(())
}

fn rtorrent_probe(url: &str, username: &str, password: &str) -> Result<()> {
    let endpoint = if url.ends_with("/RPC2") || url.ends_with("/rpc") {
        url.to_string()
    } else {
        format!("{url}/RPC2")
    };
    let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><methodCall><methodName>system.client_version</methodName><params></params></methodCall>";
    let mut request = agent()
        .post(&endpoint)
        .set("Content-Type", "text/xml")
        .set("Accept", "text/xml");
    if let Some(auth) = basic_auth_header(username, password) {
        request = request.set("Authorization", &auth);
    }
    let reply = request.send_string(body).map_err(|_| service())?;
    if reply.status() != 200 {
        return Err(service());
    }
    let text = reply.into_string().map_err(|_| service())?;
    let doc = roxmltree::Document::parse(&text).map_err(|_| service())?;
    if doc
        .descendants()
        .any(|node| node.is_element() && node.tag_name().name() == "fault")
    {
        return Err(service());
    }
    let version = doc
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "string")
        .and_then(|node| node.text())
        .unwrap_or("");
    if version.is_empty() {
        return Err(service());
    }
    Ok(())
}

fn probe(key: &str, value: &Map<String, Value>, config: &Value) -> Result<Value> {
    let text = |field: &str| value.get(field).and_then(Value::as_str).unwrap_or("");
    let url = text("url");
    if key == "kavita" {
        if !text("api_key").is_empty() {
            kavita_libraries(url, text("api_key"))?;
        } else {
            let reply = Request::new("GET", &format!("{url}/api/settings/opds-enabled"))
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 || !reply.json()?.is_boolean() {
                return Err(service());
            }
        }
        return Ok(json!({}));
    }
    if key == "grimmory" && !text("password").is_empty() {
        grimmory_libraries(url, text("username"), text("password"))?;
        return Ok(json!({}));
    }
    if key == "speech" && url.trim().is_empty() {
        let command = text("command").trim();
        let program = command.split_whitespace().next().unwrap_or("");
        if program.is_empty() {
            return Err(service());
        }
        let exists = if program.contains('/') {
            Path::new(program).is_file()
        } else {
            std::env::var_os("PATH")
                .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
                .unwrap_or(false)
        };
        if !exists {
            return Err(invalid("The configured Whisper command was not found."));
        }
        return Ok(json!({}));
    }
    match key {
        "blackhole" => {
            let watch = text("watch_dir").trim();
            if watch.is_empty() {
                return Err(invalid("Enter a Blackhole watch folder path."));
            }
            std::fs::create_dir_all(watch).map_err(|_| invalid("The Blackhole watch folder could not be created."))?;
            if !Path::new(watch).is_dir() {
                return Err(invalid("The Blackhole watch folder is not a directory."));
            }
            let save = text("save_path").trim();
            if !save.is_empty() && !Path::new(save).exists() {
                std::fs::create_dir_all(save).map_err(|_| invalid("The Blackhole completed folder could not be created."))?;
            }
            Ok(json!({}))
        }
        "prowlarr" => {
            let reply = Request::new("GET", &format!("{url}/api/v1/indexer/categories"))
                .header("X-Api-Key", text("api_key"))
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            if !reply.json()?.as_array().is_some_and(|rows| {
                rows.iter().any(|row| row["id"].as_u64().is_some())
            }) {
                return Err(service());
            }
            Ok(json!({}))
        }
        "sabnzbd" => {
            let data = sab_request(url, text("api_key"), vec![
                ("mode".into(), "queue".into()), ("limit".into(), "1".into()),
            ])?;
            if !data.pointer("/queue/slots").is_some_and(Value::is_array) {
                return Err(service());
            }
            Ok(json!({}))
        }
        "qbittorrent" => {
            let (cookie, _) = qb_login(url, text("username"), text("password"))?;
            let reply = Request::new("GET", &format!("{url}/api/v2/torrents/info"))
                .query("limit", "1")
                .cookie(&cookie)
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 || !reply.json()?.is_array() {
                return Err(service());
            }
            Ok(json!({}))
        }
        "nzbget" => {
            let endpoint = format!("{url}/jsonrpc");
            let mut request = Request::new("POST", &endpoint)
                .json(json!({"version": "1.1", "method": "version", "params": []}));
            if let Some(auth) = basic_auth_header(text("username"), text("password")) {
                request = request.header("Authorization", auth);
            }
            let reply = request.send().map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            if data.get("result").is_none_or(Value::is_null) {
                return Err(service());
            }
            Ok(json!({}))
        }
        "deluge" => {
            deluge_probe(url, text("password"))?;
            Ok(json!({}))
        }
        "rtorrent" => {
            rtorrent_probe(url, text("username"), text("password"))?;
            Ok(json!({}))
        }
        "transmission" => {
            let auth = basic_auth_header(text("username"), text("password"));
            let mut session: Option<String> = None;
            let mut verified = false;
            for attempt in 0..2 {
                let endpoint = format!("{url}/transmission/rpc");
                let mut request = Request::new("POST", &endpoint)
                    .json(json!({"method": "session-get", "arguments": {}}));
                if let Some(auth) = &auth {
                    request = request.header("Authorization", auth.clone());
                }
                if let Some(session) = &session {
                    request = request.header("X-Transmission-Session-Id", session.clone());
                }
                let reply = request.send().map_err(|_| service())?;
                if reply.status == 409 && attempt == 0 {
                    session = reply.header("x-transmission-session-id").map(str::to_string);
                    if session.is_none() {
                        return Err(service());
                    }
                    continue;
                }
                if reply.status == 200
                    && reply
                        .json()
                        .ok()
                        .and_then(|data| data.get("result").and_then(Value::as_str).map(str::to_string))
                        .as_deref()
                        == Some("success")
                {
                    verified = true;
                }
                break;
            }
            if !verified {
                return Err(service());
            }
            Ok(json!({}))
        }
        "tmdb" => {
            tmdb_probe(text("api_key"))?;
            Ok(json!({}))
        }
        "audiobookshelf" => {
            let reply = Request::new("GET", &format!("{url}/api/libraries"))
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .header("Accept", "application/json")
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            if !data.get("libraries").is_some_and(Value::is_array) {
                return Err(service());
            }
            Ok(json!({}))
        }
        "opensubtitles" => {
            let reply = Request::new("GET", "https://api.opensubtitles.com/api/v1/subtitles")
                .header("Api-Key", text("api_key"))
                .header("User-Agent", "StoriesOnHand/0.3")
                .header("Accept", "application/json")
                .query("imdb_id", "1")
                .query("languages", "en")
                .query("type", "movie")
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            if !data.is_object() {
                return Err(service());
            }
            Ok(json!({}))
        }
        "speech" => {
            let reply = Request::new("GET", &format!("{url}/models"))
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .send()
                .map_err(|_| invalid("The speech server did not list its models."))?;
            if reply.status != 200 {
                return Err(invalid("The speech server did not list its models."));
            }
            let data = serde_json::from_str::<Value>(&reply.body)
                .map_err(|_| invalid("The speech server did not list its models."))?;
            let model = value
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("whisper-1");
            let listed = data.get("data").and_then(Value::as_array).is_some_and(|rows| {
                rows.iter()
                    .any(|row| row.get("id").and_then(Value::as_str) == Some(model))
            });
            if !listed {
                return Err(invalid(
                    "The selected speech model is not installed on this server.",
                ));
            }
            Ok(json!({}))
        }
        "openai" => {
            let base = url.trim_end_matches('/');
            let reply = Request::new("GET", &format!("{base}/models"))
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .header("Accept", "application/json")
                .send()
                .map_err(|_| invalid("The translation server did not list its models."))?;
            if reply.status != 200 {
                return Err(invalid("The translation server did not list its models."));
            }
            let data = reply
                .json()
                .map_err(|_| invalid("The translation server did not list its models."))?;
            let rows = data
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("The translation server did not list its models."))?;
            let model = text("model");
            if !rows.is_empty()
                && !rows
                    .iter()
                    .any(|row| row.get("id").and_then(Value::as_str) == Some(model))
            {
                return Err(invalid(
                    "The selected translation model is not installed on this server.",
                ));
            }
            Ok(json!({}))
        }
        "gemini" => {
            let base = url.trim_end_matches('/');
            let reply = Request::new("GET", &format!("{base}/models"))
                .header("x-goog-api-key", text("api_key"))
                .header("Accept", "application/json")
                .send()
                .map_err(|_| invalid("Gemini did not list its models."))?;
            if reply.status != 200 {
                return Err(invalid("Gemini did not list its models."));
            }
            let data = reply
                .json()
                .map_err(|_| invalid("Gemini did not list its models."))?;
            let rows = data
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("Gemini did not list its models."))?;
            let model = text("model");
            let prefixed = format!("models/{model}");
            if !rows.is_empty()
                && !rows.iter().any(|row| {
                    row.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id == model || id == prefixed)
                })
            {
                return Err(invalid(
                    "The selected Gemini model is not available for this API key.",
                ));
            }
            Ok(json!({}))
        }
        "google" => {
            let base = url.trim_end_matches('/');
            let endpoint = if base.ends_with("/language/translate/v2/languages") {
                base.to_string()
            } else {
                format!("{base}/language/translate/v2/languages")
            };
            let reply = Request::new("GET", &endpoint)
                .header("x-goog-api-key", text("api_key"))
                .header("Accept", "application/json")
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            let rows = data
                .pointer("/data/languages")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("The translator language list is invalid."))?;
            if rows.is_empty() {
                return Err(invalid("No supported translation languages were returned."));
            }
            Ok(json!({}))
        }
        "libretranslate" => {
            let reply = Request::new("GET", &format!("{url}/languages"))
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            let rows = data
                .as_array()
                .ok_or_else(|| invalid("The translator language list is invalid."))?;
            if !(1..=250).contains(&rows.len()) {
                return Err(invalid("The translator language list is invalid."));
            }
            let is_lang = |code: &str| {
                (1..=20).contains(&code.len())
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_alphabetic() || b == b'-' || b == b'_')
            };
            let mut valid = false;
            for row in rows {
                let (Some(code), Some(name)) = (
                    row.get("code").and_then(Value::as_str),
                    row.get("name").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if !is_lang(code)
                    || !(1..=80).contains(&name.chars().count())
                    || !name.chars().all(|c| !c.is_control())
                {
                    continue;
                }
                valid = true;
            }
            if !valid {
                return Err(invalid("No supported translation languages were returned."));
            }
            Ok(json!({}))
        }
        "subdl" => {
            let reply = Request::new("GET", "https://api.subdl.com/api/v2/subtitles/search")
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .header("Accept", "application/json")
                .query("imdb_id", "tt0000001")
                .query("type", "movie")
                .query("languages", "en")
                .query("unpack", "1")
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            if data.get("status") != Some(&json!(true)) {
                return Err(service());
            }
            Ok(json!({}))
        }
        "hardcover" => {
            let reply = Request::new("POST", "https://api.hardcover.app/v1/graphql")
                .header("Authorization", format!("Bearer {}", text("api_key")))
                .json(json!({"query": "query { me { id } }"}))
                .send()
                .map_err(|_| service())?;
            if reply.status != 200 {
                return Err(service());
            }
            let data = reply.json()?;
            let errors = data.get("errors").is_some_and(|errors| match errors {
                Value::Null => false,
                Value::Array(rows) => !rows.is_empty(),
                _ => true,
            });
            let me = data
                .get("data")
                .and_then(|d| d.get("me"))
                .is_some_and(|me| match me {
                    Value::Null => false,
                    Value::Array(rows) => !rows.is_empty(),
                    Value::Object(map) => !map.is_empty(),
                    _ => true,
                });
            if errors || !me {
                return Err(service());
            }
            Ok(json!({}))
        }
        "plex" | "emby" | "jellyfin" => media_server_probe(key, value, config),
        "suwayomi" => {
            let reply = Request::new("GET", &format!("{url}/api/v1/settings/about"))
                .send()
                .map_err(|_| service())?;
            if !matches!(reply.status, 200 | 301 | 302 | 303 | 307 | 308 | 401) {
                return Err(service());
            }
            suwayomi_sources(url)
        }
        _ => {
            let path = if key == "audiobookshelf" { "/ping" } else { "/" };
            let reply = Request::new("GET", &format!("{url}{path}"))
                .send()
                .map_err(|_| service())?;
            if !matches!(reply.status, 200 | 301 | 302 | 303 | 307 | 308 | 401) {
                return Err(service());
            }
            Ok(json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_python_fernet_connection_store() {
        let dir = tempfile::tempdir().unwrap();
        let token = "gAAAAABrKA6Jama3QaXUjjqSRGraYR4vkyh53dXEamwIsm05NIFmgVcRcb75ata2uu3u8IXpDRakpYZ6wMK8GdbuuCLk9udu-ZXu4yvjfas3cGC2ktgCph0xkjf8ZprDE4VT75pp07w9XCnPM_agRIC9B3ZOPvU9Z2fFZzGtA4cactEGffdcuWP5NK_OOIIksf0WbCGUcTDG";
        fs::write(dir.path().join("connections.enc"), token).unwrap();
        let config = json!({
            "session_secret": "test-session-secret-for-parity",
            "public_url": "https://example.test"
        });
        let settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(settings.config["tmdb_key"], json!("py-key"));
        assert_eq!(settings.config["services"]["kavita"]["url"], json!("http://k.local"));
        let describe = settings.describe().unwrap();
        let tmdb = describe.iter().find(|row| row["id"] == "tmdb").unwrap();
        assert_eq!(tmdb["name"], "TMDB");
        assert_eq!(tmdb["credentialConfigured"], true);
        assert_eq!(tmdb["configured"], true);
        let ids: Vec<&str> = describe.iter().filter_map(|row| row["id"].as_str()).collect();
        assert_eq!(ids, ["prowlarr", "tmdb", "hardcover", "sabnzbd", "nzbget", "qbittorrent", "transmission", "deluge", "rtorrent", "blackhole", "plex", "emby", "jellyfin"]);
    }

    #[test]
    fn describe_matches_python_shape() {
        let config = json!({
            "session_secret": "s",
            "public_url": "https://example.test",
            "indexer_connector": {"url": "http://p", "api_key": "secret"}
        });
        let dir = tempfile::tempdir().unwrap();
        let settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        let rows = settings.describe().unwrap();
        assert_eq!(rows.len(), CONNECTIONS.len());
        let prowlarr = rows.iter().find(|r| r["id"] == "prowlarr").unwrap();
        assert_eq!(prowlarr["name"], "Prowlarr");
        assert_eq!(prowlarr["group"], "Search");
        assert_eq!(prowlarr["credentialField"], "api_key");
        assert_eq!(prowlarr["credentialConfigured"], true);
        assert_eq!(prowlarr["configured"], true);
    }

    #[test]
    fn empty_stored_override_does_not_mask_configured_settings_file_key() {
        let dir = tempfile::tempdir().unwrap();
        let config = json!({
            "session_secret": "test-session-secret-for-parity",
            "public_url": "https://example.test",
            "tmdb_key": "settings-file-key"
        });
        let mut settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(
            settings.current("tmdb").unwrap()["api_key"],
            json!("settings-file-key")
        );
        let mut blank = Map::new();
        blank.insert("api_key".into(), json!(""));
        settings.store("tmdb", blank, json!({})).unwrap();
        let reloaded = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(
            reloaded.current("tmdb").unwrap()["api_key"],
            json!("settings-file-key")
        );
    }

    #[test]
    fn subtitle_provider_keys_stay_encrypted_and_off_the_connections_cards() {
        let config = json!({
            "session_secret": "s",
            "public_url": "https://example.test"
        });
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        settings
            .save_subtitle_provider("opensubtitles", &json!({"api_key": "test-sub-key-placeholder"}))
            .unwrap();
        let stored = fs::read_to_string(dir.path().join("connections.enc")).unwrap();
        assert!(!stored.contains("test-sub-key-placeholder"));
        assert!(stored.starts_with("gAAAA"));
        let rows = settings.subtitle_providers().unwrap();
        let opensubtitles = rows.iter().find(|row| row["id"] == "opensubtitles").unwrap();
        assert_eq!(opensubtitles["configured"], true);
        assert!(opensubtitles.get("api_key").is_none());
        let ids: Vec<String> = settings
            .describe()
            .unwrap()
            .iter()
            .filter_map(|row| row["id"].as_str())
            .map(str::to_owned)
            .collect();
        assert!(!ids.iter().any(|id| id == "opensubtitles"));
        assert!(!ids.iter().any(|id| id == "subdl"));

        settings
            .save_subtitle_provider("opensubtitles", &json!({}))
            .unwrap();
        let reloaded = ConnectionSettings::load(&config, dir.path()).unwrap();
        let rows = reloaded.subtitle_providers().unwrap();
        assert_eq!(
            rows.iter().find(|row| row["id"] == "opensubtitles").unwrap()["configured"],
            true
        );

        let mut reloaded = reloaded;
        reloaded
            .save_subtitle_provider("opensubtitles", &json!({"clear": true}))
            .unwrap();
        let cleared = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(
            cleared.subtitle_providers().unwrap().iter().find(|row| row["id"] == "opensubtitles").unwrap()["configured"],
            false
        );
    }

    #[test]
    fn subtitle_accounts_allow_multiple_per_provider_and_stay_encrypted() {
        let config = json!({
            "session_secret": "s",
            "public_url": "https://example.test"
        });
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        let first = settings
            .save_subtitle_account(
                "new",
                &json!({"kind": "opensubtitles", "name": "Primary", "api_key": "test-account-key-1"}),
            )
            .unwrap();
        let second = settings
            .save_subtitle_account(
                "new",
                &json!({"kind": "opensubtitles", "name": "Backup", "api_key": "test-account-key-2"}),
            )
            .unwrap();
        let third = settings
            .save_subtitle_account(
                "new",
                &json!({"kind": "subdl", "api_key": "test-subdl-key"}),
            )
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(second, "opensubtitles-2");
        assert_eq!(third, "subdl-3");
        let stored = fs::read_to_string(dir.path().join("connections.enc")).unwrap();
        assert!(!stored.contains("test-account-key-1"));
        assert!(!stored.contains("test-subdl-key"));

        let reloaded = ConnectionSettings::load(&config, dir.path()).unwrap();
        let accounts = reloaded.subtitle_accounts().unwrap();
        assert_eq!(accounts.len(), 3);
        assert_eq!(
            accounts.iter().find(|row| row["id"] == second).unwrap()["name"],
            json!("Backup")
        );
        assert!(accounts.iter().all(|row| row.get("api_key").is_none()));
        assert_eq!(
            accounts.iter().filter(|row| row["kind"] == "opensubtitles").count(),
            2
        );
        let providers = reloaded.subtitle_providers().unwrap();
        assert_eq!(
            providers.iter().find(|row| row["id"] == "opensubtitles").unwrap()["accounts"],
            json!(2)
        );
        assert_eq!(
            providers.iter().find(|row| row["id"] == "embedded").unwrap()["configured"],
            json!(false)
        );

        let mut reloaded = reloaded;
        reloaded
            .save_subtitle_account(&second, &json!({"enabled": false}))
            .unwrap();
        let disabled = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(
            disabled
                .subtitle_accounts()
                .unwrap()
                .iter()
                .find(|row| row["id"] == second)
                .unwrap()["enabled"],
            json!(false)
        );
        let mut disabled = disabled;
        assert!(disabled.save_subtitle_account("missing", &json!({"enabled": false})).is_err());
        assert!(disabled
            .save_subtitle_account("new", &json!({"kind": "bogus", "api_key": "x"}))
            .is_err());
        assert!(disabled
            .save_subtitle_account("new", &json!({"kind": "opensubtitles"}))
            .is_err());
        disabled.delete_subtitle_account(&second).unwrap();
        assert_eq!(
            ConnectionSettings::load(&config, dir.path())
                .unwrap()
                .subtitle_accounts()
                .unwrap()
                .len(),
            2
        );

        let mut embedded = disabled;
        embedded
            .save_subtitle_provider("embedded", &json!({"enabled": true}))
            .unwrap();
        let rows = embedded.subtitle_providers().unwrap();
        assert_eq!(
            rows.iter().find(|row| row["id"] == "embedded").unwrap()["configured"],
            json!(true)
        );
        assert_eq!(embedded.current("embedded").unwrap()["enabled"], json!(true));
    }

    #[test]
    fn qbittorrent_5_login_204_with_session_cookie_is_accepted() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let (head, body) = if request.starts_with("POST /api/v2/auth/login") {
                    (
                        "HTTP/1.1 204 No Content\r\nSet-Cookie: QBT_SID_1234=session-value; HttpOnly; path=/\r\nConnection: close\r\n\r\n",
                        "",
                    )
                } else if request.starts_with("GET /api/v2/app/version") {
                    (
                        "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n",
                        "v5.2.4",
                    )
                } else {
                    ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", "")
                };
                let _ = stream.write_all(format!("{head}{body}").as_bytes());
            }
        });
        let (cookie, _) = qb_login(&base, "admin", "secret").unwrap();
        assert!(cookie.contains("QBT_SID_1234=session-value"));
    }
}


#[cfg(test)]
mod roundtrip_probe {
    use super::*;

    #[test]
    fn rust_encrypted_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let config = json!({
            "session_secret": "test-session-secret-for-parity",
            "public_url": "https://example.test"
        });
        let settings = ConnectionSettings::load(&config, dir.path()).unwrap();
        let key = settings
            .cipher
            .encrypt_json(&json!({"tmdb_key": "rust-key", "services": {"kavita": {"url": "http://r.local"}}}));
        fs::write(dir.path().join("connections.enc"), &key).unwrap();
        let reloaded = ConnectionSettings::load(&config, dir.path()).unwrap();
        assert_eq!(reloaded.config["tmdb_key"], json!("rust-key"));
        assert_eq!(reloaded.config["services"]["kavita"]["url"], json!("http://r.local"));
    }
}
