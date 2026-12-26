use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::error::{Error, Redacted, Result};

fn env_text(get: &impl Fn(&str) -> Option<String>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = get(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn env_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "enabled" => Some(true),
        "0" | "false" | "no" | "off" | "disabled" => Some(false),
        _ => None,
    }
}

fn env_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

fn object_entry<'a>(root: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let value = root.entry(key.to_string()).or_insert_with(|| json!({}));
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().expect("object entry")
}

fn nested_entry<'a>(
    root: &'a mut Map<String, Value>,
    section: &str,
    key: &str,
) -> &'a mut Map<String, Value> {
    let parent = object_entry(root, section);
    let value = parent.entry(key.to_string()).or_insert_with(|| json!({}));
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().expect("nested object entry")
}

/// Apply environment overrides to a raw settings document. Kept pure so the
/// precedence rules can be tested without mutating process environment.
pub fn apply_config_env_with(raw: &mut Value, get: impl Fn(&str) -> Option<String>) {
    let Some(root) = raw.as_object_mut() else {
        return;
    };
    if let Some(value) = env_text(&get, &["SOH_PUBLIC_URL", "STORIESONHAND_PUBLIC_URL"]) {
        root.insert("public_url".into(), json!(value.trim_end_matches('/')));
    }
    if let Some(value) = env_text(&get, &["SOH_PUBLIC_URL_ALIASES", "STORIESONHAND_PUBLIC_URL_ALIASES"]) {
        root.insert("public_url_aliases".into(), json!(env_list(&value)));
    }
    if let Some(value) = env_text(&get, &["SOH_TRUSTED_HOSTS", "STORIESONHAND_TRUSTED_HOSTS"]) {
        root.insert("trusted_hosts".into(), json!(env_list(&value)));
    }
    if let Some(value) = env_text(&get, &["SOH_DATA_DIR", "STORIESONHAND_DATA_DIR"]) {
        root.insert("data_dir".into(), json!(value));
    }
    if let Some(value) = env_text(&get, &["SOH_DATABASE_URL"]) {
        root.insert("database_url".into(), json!(value));
    }
    if let Some(value) = env_text(&get, &["SOH_UPDATE_CHANNEL"]) {
        let updates = object_entry(root, "updates");
        updates.insert("channel".into(), json!(value));
    }
    if let Some(value) = env_text(&get, &["SOH_TMDB_KEY"]) {
        root.insert("tmdb_key".into(), json!(value));
    }
    if let Some(value) = env_text(&get, &["SOH_HARDCOVER_KEY"]) {
        root.insert("hardcover_key".into(), json!(value));
    }
    let engine_keys = [
        ("SOH_LIBRARY_ROOT", "library_root"),
        ("SOH_EXISTING_ROOT", "existing_root"),
        ("SOH_TEST_LIBRARY", "test_library"),
        ("SOH_DOWNLOADS_ROOT", "downloads_root"),
        ("SOH_CLIENT_MEDIA_ROOT", "client_media_root"),
        ("SOH_IMPORT_MODE", "import_mode"),
    ];
    for (env_key, field) in engine_keys {
        if let Some(value) = env_text(&get, &[env_key]) {
            object_entry(root, "engine").insert(field.into(), json!(value));
        }
    }
    if let Some(value) = env_text(&get, &["SOH_LIBRARY_WRITE_ROOTS"]) {
        object_entry(root, "engine").insert("library_write_roots".into(), json!(env_list(&value)));
    }
    if let Some(value) = env_text(&get, &["SOH_PROWLARR_URL"]) {
        let entry = object_entry(root, "indexer_connector");
        entry.insert("url".into(), json!(value.trim_end_matches('/')));
    }
    if let Some(value) = env_text(&get, &["SOH_PROWLARR_API_KEY"]) {
        object_entry(root, "indexer_connector").insert("api_key".into(), json!(value));
    }
    for (prefix, client, fields) in [
        (
            "SOH_SABNZBD",
            "sabnzbd",
            &[
                ("SOH_SABNZBD_URL", "url"),
                ("SOH_SABNZBD_API_KEY", "api_key"),
                ("SOH_SABNZBD_SAVE_PATH", "save_path"),
            ][..],
        ),
        (
            "SOH_NZBGET",
            "nzbget",
            &[
                ("SOH_NZBGET_URL", "url"),
                ("SOH_NZBGET_USERNAME", "username"),
                ("SOH_NZBGET_PASSWORD", "password"),
                ("SOH_NZBGET_SAVE_PATH", "save_path"),
            ][..],
        ),
        (
            "SOH_QBITTORRENT",
            "qbittorrent",
            &[
                ("SOH_QBITTORRENT_URL", "url"),
                ("SOH_QBITTORRENT_USERNAME", "username"),
                ("SOH_QBITTORRENT_PASSWORD", "password"),
                ("SOH_QBITTORRENT_SAVE_PATH", "save_path"),
            ][..],
        ),
        (
            "SOH_TRANSMISSION",
            "transmission",
            &[
                ("SOH_TRANSMISSION_URL", "url"),
                ("SOH_TRANSMISSION_USERNAME", "username"),
                ("SOH_TRANSMISSION_PASSWORD", "password"),
                ("SOH_TRANSMISSION_SAVE_PATH", "save_path"),
            ][..],
        ),
    ] {
        let _ = prefix;
        let mut changed = false;
        for (env_key, field) in fields {
            if let Some(value) = env_text(&get, &[env_key]) {
                let entry = nested_entry(root, "download_clients", client);
                entry.insert((*field).into(), json!(value));
                changed = true;
            }
        }
        let _ = changed;
    }
    for provider in [
        "nzbget",
        "transmission",
        "sabnzbd",
        "qbittorrent",
        "libretranslate",
        "openai",
        "gemini",
        "google",
        "speech",
        "kavita",
        "audiobookshelf",
        "grimmory",
        "suwayomi",
    ] {
        let prefix = format!("SOH_{}", provider.to_ascii_uppercase());
        for field in ["URL", "API_KEY", "USERNAME", "PASSWORD", "MODEL", "SAVE_PATH", "TOKEN"] {
            let env_key = format!("{prefix}_{field}");
            if let Some(value) = env_text(&get, &[env_key.as_str()]) {
                let key = field.to_ascii_lowercase();
                let section = if matches!(provider, "nzbget" | "transmission" | "sabnzbd" | "qbittorrent") {
                    "download_clients"
                } else {
                    "services"
                };
                nested_entry(root, section, provider).insert(key, json!(value));
            }
        }
    }
    if let Some(value) = env_text(&get, &["SOH_SUBTITLES_OPENSUBTITLES_API_KEY"]) {
        nested_entry(root, "services", "opensubtitles").insert("api_key".into(), json!(value));
    }
    if let Some(value) = env_text(&get, &["SOH_SUBTITLES_SUBDL_API_KEY"]) {
        nested_entry(root, "services", "subdl").insert("api_key".into(), json!(value));
    }
}

/// Apply environment overrides to a stored instance-settings document. The
/// overlay is applied to the effective document only; saving through the admin
/// UI still writes ordinary encrypted settings.
pub fn apply_instance_env_with(doc: &mut Value, get: impl Fn(&str) -> Option<String>) {
    if !doc.is_object() {
        *doc = json!({});
    }
    let Some(root) = doc.as_object_mut() else {
        return;
    };
    for (env_key, field) in [
        ("SOH_INSTANCE_NAME", "name"),
        ("SOH_WELCOME", "welcome"),
        ("SOH_URL_BASE", "urlBase"),
        ("SOH_METADATA_LANGUAGE", "metadataLanguage"),
        ("SOH_METADATA_REGION", "metadataRegion"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]) {
            root.insert(field.into(), json!(value));
        }
    }
    for (env_key, field) in [
        ("SOH_TRUSTED_PROXY_CIDRS", "trustedProxyCidrs"),
        ("SOH_ALLOWED_HOSTS", "allowedHosts"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]) {
            root.insert(field.into(), json!(env_list(&value)));
        }
    }
    if let Some(value) = env_text(&get, &["SOH_THEME"]) {
        let value = value.to_ascii_lowercase();
        if matches!(value.as_str(), "system" | "light" | "dark") {
            root.insert("theme".into(), json!(value));
        }
    }
    if let Some(value) = env_text(&get, &["SOH_PAGE_SIZE"]).and_then(|v| v.parse::<u16>().ok()) {
        if (10..=200).contains(&value) {
            root.insert("pageSize".into(), json!(value));
        }
    }
    if let Some(value) = env_text(&get, &["SOH_PROXY_HOPS"]).and_then(|v| v.parse::<u8>().ok()) {
        if value <= 20 {
            root.insert("proxyHops".into(), json!(value));
        }
    }
    for (env_key, field) in [
        ("SOH_ADVANCED_MODE", "advancedMode"),
        ("SOH_LOCAL_ADDRESS_AUTH", "localAddressAuth"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]).and_then(|v| env_bool(&v)) {
            root.insert(field.into(), json!(value));
        }
    }
    let policy = env_text(&get, &["SOH_AUTH_POLICY"]).map(|value| value.to_ascii_lowercase());
    let mut proxy = root
        .get("proxyAuth")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| {
            json!({"enabled": false, "header": "Remote-User", "autoCreate": false, "trustedProxies": []})
                .as_object()
                .cloned()
                .unwrap()
        });
    let mut oidc = root
        .get("oidc")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "enabled": false, "discoveryUrl": "", "clientId": "", "clientSecret": "",
                "scopes": "openid profile email", "autoCreate": false,
                "allowedEmails": [], "allowedDomains": []
            })
            .as_object()
            .cloned()
            .unwrap()
        });
    let mut proxy_changed = false;
    let mut oidc_changed = false;
    if let Some(policy) = policy.as_deref() {
        match policy {
            "local" => {
                proxy.insert("enabled".into(), json!(false));
                oidc.insert("enabled".into(), json!(false));
                root.insert("localAddressAuth".into(), json!(false));
                proxy_changed = true;
                oidc_changed = true;
            }
            "proxy" => {
                proxy.insert("enabled".into(), json!(true));
                oidc.insert("enabled".into(), json!(false));
                root.insert("localAddressAuth".into(), json!(false));
                proxy_changed = true;
                oidc_changed = true;
            }
            "local-skip" | "local-address" => {
                root.insert("localAddressAuth".into(), json!(true));
                proxy.insert("enabled".into(), json!(false));
                oidc.insert("enabled".into(), json!(false));
                proxy_changed = true;
                oidc_changed = true;
            }
            "oidc" => {
                oidc.insert("enabled".into(), json!(true));
                proxy.insert("enabled".into(), json!(false));
                root.insert("localAddressAuth".into(), json!(false));
                proxy_changed = true;
                oidc_changed = true;
            }
            _ => {}
        }
    }
    if let Some(value) = env_text(&get, &["SOH_PROXY_AUTH_ENABLED"]).and_then(|v| env_bool(&v)) {
        proxy.insert("enabled".into(), json!(value));
        proxy_changed = true;
    }
    if let Some(value) = env_text(&get, &["SOH_PROXY_AUTH_HEADER"]) {
        proxy.insert("header".into(), json!(value));
        proxy_changed = true;
    }
    if let Some(value) = env_text(&get, &["SOH_PROXY_AUTH_AUTO_CREATE"]).and_then(|v| env_bool(&v)) {
        proxy.insert("autoCreate".into(), json!(value));
        proxy_changed = true;
    }
    if let Some(value) = env_text(&get, &["SOH_PROXY_AUTH_TRUSTED_PROXIES"]) {
        proxy.insert("trustedProxies".into(), json!(env_list(&value)));
        proxy_changed = true;
    }
    if let Some(value) = env_text(&get, &["SOH_OIDC_ENABLED"]).and_then(|v| env_bool(&v)) {
        oidc.insert("enabled".into(), json!(value));
        oidc_changed = true;
    }
    for (env_key, field) in [
        ("SOH_OIDC_DISCOVERY_URL", "discoveryUrl"),
        ("SOH_OIDC_CLIENT_ID", "clientId"),
        ("SOH_OIDC_CLIENT_SECRET", "clientSecret"),
        ("SOH_OIDC_SCOPES", "scopes"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]) {
            oidc.insert(field.into(), json!(value));
            oidc_changed = true;
        }
    }
    if let Some(value) = env_text(&get, &["SOH_OIDC_AUTO_CREATE"]).and_then(|v| env_bool(&v)) {
        oidc.insert("autoCreate".into(), json!(value));
        oidc_changed = true;
    }
    for (env_key, field) in [
        ("SOH_OIDC_ALLOWED_EMAILS", "allowedEmails"),
        ("SOH_OIDC_ALLOWED_DOMAINS", "allowedDomains"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]) {
            oidc.insert(field.into(), json!(env_list(&value)));
            oidc_changed = true;
        }
    }
    if proxy_changed {
        root.insert("proxyAuth".into(), Value::Object(proxy));
    }
    if oidc_changed {
        root.insert("oidc".into(), Value::Object(oidc));
    }
    let mut outbound = root
        .get("outboundProxy")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut outbound_changed = false;
    for (env_key, field) in [
        ("SOH_OUTBOUND_PROXY_URL", "url"),
        ("SOH_OUTBOUND_PROXY_USERNAME", "username"),
        ("SOH_OUTBOUND_PROXY_PASSWORD", "password"),
    ] {
        if let Some(value) = env_text(&get, &[env_key]) {
            outbound.insert(field.into(), json!(value));
            outbound_changed = true;
        }
    }
    if outbound_changed {
        root.insert("outboundProxy".into(), Value::Object(outbound));
    }
}

/// Owner credentials as stored in `settings.json`.
#[derive(Clone, Deserialize)]
pub struct Owner {
    pub username: String,
    pub password_hash: String,
}

impl fmt::Debug for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Owner")
            .field("username", &self.username)
            .field("password_hash", &Redacted(&self.password_hash))
            .finish()
    }
}

/// The full application configuration. Unknown keys are preserved in `raw`
/// so feature modules can read their own sections without schema churn.
#[derive(Clone)]
pub struct Config {
    pub raw: Value,
    pub public_url: String,
    pub public_url_aliases: Vec<String>,
    pub trusted_hosts: Vec<String>,
    pub data_dir: PathBuf,
    pub session_secret: String,
    pub owner: Owner,
    pub import_mode: Option<String>,
    /// Path this configuration was loaded from, when read from disk.
    pub config_path: Option<PathBuf>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("public_url", &self.public_url)
            .field("public_url_aliases", &self.public_url_aliases)
            .field("trusted_hosts", &self.trusted_hosts)
            .field("data_dir", &self.data_dir)
            .field("session_secret", &Redacted(&self.session_secret))
            .field("owner", &self.owner)
            .field("import_mode", &self.import_mode)
            .finish()
    }
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Config> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("cannot read {}: {e}", path.display())))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| Error::Config(format!("{} is not valid JSON: {e}", path.display())))?;
        let mut config = Config::from_value(value)?;
        config.config_path = Some(path.to_path_buf());
        Ok(config)
    }

    pub fn from_value(mut raw: Value) -> Result<Config> {
        if !raw.is_object() {
            return Err(Error::Config("settings must be a JSON object".into()));
        }
        apply_config_env_with(&mut raw, |key| std::env::var(key).ok());
        // Storage is SQLite only. Refuse a PostgreSQL (or any non-SQLite) URL
        // explicitly instead of silently ignoring it.
        if let Some(url) = raw
            .get("database_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if url.contains("://") && !url.starts_with("sqlite:") {
                return Err(Error::Config(
                    "PostgreSQL is not supported: Stories on Hand stores data in SQLite only. Remove database_url / SOH_DATABASE_URL or point it at a SQLite file.".into(),
                ));
            }
        }
        if let Some(value) = raw.pointer("/updates/channel").cloned() {
            if !value.is_null() {
                let raw_channel = value.as_str().ok_or_else(|| {
                    Error::Config("updates.channel must be stable or prerelease".into())
                })?;
                let normalized = crate::updates::validate_channel(raw_channel)
                    .map_err(|message| Error::Config(message))?;
                if let Some(root) = raw.as_object_mut() {
                    object_entry(root, "updates").insert("channel".into(), json!(normalized));
                }
            }
        }
        let public_url = raw
            .get("public_url")
            .and_then(Value::as_str)
            .map(|s| s.trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Config("public_url is required".into()))?;
        let session_secret = raw
            .get("session_secret")
            .and_then(Value::as_str)
            .filter(|s| s.len() >= 16)
            .map(str::to_string)
            .ok_or_else(|| Error::Config("session_secret must be at least 16 characters".into()))?;
        let owner: Owner = serde_json::from_value(
            raw.get("owner")
                .cloned()
                .ok_or_else(|| Error::Config("owner is required".into()))?,
        )
        .map_err(|e| Error::Config(format!("owner section is invalid: {e}")))?;
        let setup_required = raw
            .get("setup_required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !setup_required
            && (owner.username.trim().is_empty() || !owner.password_hash.contains('$'))
        {
            return Err(Error::Config(
                "owner.username and owner.password_hash are required".into(),
            ));
        }
        let string_list = |key: &str| -> Vec<String> {
            raw.get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim_end_matches('/').to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let data_dir = raw
            .get("data_dir")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("SOH_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/data"));
        let import_mode = raw
            .get("engine")
            .and_then(|e| e.get("import_mode"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(Config {
            public_url,
            public_url_aliases: string_list("public_url_aliases"),
            trusted_hosts: string_list("trusted_hosts"),
            data_dir,
            session_secret,
            owner,
            import_mode,
            raw,
            config_path: None,
        })
    }

    /// Scheme/host of `public_url`, e.g. `("https", "app.example.com")`.
    pub fn public_origin_parts(&self) -> (String, String) {
        split_origin(&self.public_url)
    }

    /// Whether cookies must be marked `Secure` (Flask: on unless plain-http localhost).
    pub fn cookie_secure(&self) -> bool {
        let (scheme, host) = self.public_origin_parts();
        !(scheme == "http" && (host == "localhost" || host == "127.0.0.1"))
    }

    /// Origins allowed as `Origin` on mutating requests and for alias redirects.
    pub fn public_origins(&self) -> Vec<String> {
        let mut origins = vec![self.public_url.clone()];
        origins.extend(self.public_url_aliases.iter().cloned());
        origins
    }

    /// Hostnames allowed in the `Host` header.
    pub fn trusted_hostnames(&self) -> Vec<String> {
        let mut hosts: Vec<String> = self
            .public_origins()
            .iter()
            .map(|o| split_origin(o).1)
            .collect();
        hosts.extend(["localhost".to_string(), "127.0.0.1".to_string()]);
        hosts.extend(self.trusted_hosts.iter().map(|h| hostname_only(h)));
        hosts.sort();
        hosts.dedup();
        hosts
    }

    /// Hostnames that redirect to the canonical public URL.
    pub fn alias_hostnames(&self) -> Vec<String> {
        let canonical = self.public_origin_parts().1;
        self.public_url_aliases
            .iter()
            .map(|o| split_origin(o).1)
            .filter(|h| h != &canonical)
            .collect()
    }

    pub fn database_path(&self) -> PathBuf {
        match self
            .raw
            .get("database_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(url) if url.starts_with("sqlite://") => PathBuf::from(&url["sqlite://".len()..]),
            Some(url) if url.starts_with("sqlite:") => PathBuf::from(&url["sqlite:".len()..]),
            Some(path) if !path.contains("://") => PathBuf::from(path),
            _ => self.data_dir.join("gather.sqlite3"),
        }
    }

    /// Health endpoint mode value.
    pub fn health_mode(&self) -> &'static str {
        if self.import_mode.as_deref() == Some("shared-library") {
            "shared-library-test"
        } else {
            "isolated-test"
        }
    }

    /// Section lookup helper used by feature modules.
    pub fn section(&self, key: &str) -> Option<&Value> {
        self.raw.get(key)
    }
}

/// Split `scheme://host[:port]/...` into `(scheme, host_without_port)`.
pub fn split_origin(url: &str) -> (String, String) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = hostname_only(authority);
    (scheme.to_ascii_lowercase(), host)
}

/// Lowercase hostname from `host[:port]` or a full URL.
pub fn hostname_only(value: &str) -> String {
    let authority = match value.split_once("://") {
        Some((_, rest)) => rest,
        None => value,
    };
    let authority = authority.split('/').next().unwrap_or(authority);
    // IPv6 literals: [::1]:8080
    if let Some(stripped) = authority.strip_prefix('[') {
        let host = stripped.split(']').next().unwrap_or(stripped);
        return host.to_ascii_lowercase();
    }
    authority
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(authority)
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({
            "public_url": "https://app.example.com/",
            "public_url_aliases": ["https://old.example.com", "http://192.0.2.96:18187"],
            "trusted_hosts": ["nas.local:1234"],
            "session_secret": "x".repeat(32),
            "owner": {"username": "eric", "password_hash": "scrypt:32768:8:1$salt$hash"},
            "engine": {"import_mode": "shared-library"}
        })
    }

    #[test]
    fn loads_required_fields() {
        let config = Config::from_value(sample()).unwrap();
        assert_eq!(config.public_url, "https://app.example.com");
        assert_eq!(config.health_mode(), "shared-library-test");
        assert_eq!(
            config.database_path(),
            PathBuf::from("/data/gather.sqlite3")
        );
        assert!(config.cookie_secure());
    }

    #[test]
    fn database_url_is_sqlite_only_and_postgres_is_rejected() {
        let mut raw = sample();
        raw["database_url"] = json!("postgres://soh:secret@db:5432/soh");
        let error = Config::from_value(raw).unwrap_err().to_string();
        assert!(error.contains("PostgreSQL is not supported"), "{error}");

        let mut raw = sample();
        raw["database_url"] = json!("sqlite:///data/custom.sqlite3");
        assert_eq!(
            Config::from_value(raw).unwrap().database_path(),
            PathBuf::from("/data/custom.sqlite3")
        );

        let mut raw = sample();
        apply_config_env_with(&mut raw, |key| {
            (key == "SOH_DATABASE_URL").then(|| "postgresql://db/soh".to_string())
        });
        let error = Config::from_value(raw).unwrap_err().to_string();
        assert!(error.contains("PostgreSQL is not supported"), "{error}");

        let mut raw = sample();
        apply_config_env_with(&mut raw, |key| {
            (key == "SOH_DATABASE_URL").then(|| "sqlite:///data/from-env.sqlite3".to_string())
        });
        assert_eq!(
            Config::from_value(raw).unwrap().database_path(),
            PathBuf::from("/data/from-env.sqlite3")
        );
    }

    #[test]
    fn derives_origins_and_hosts() {
        let config = Config::from_value(sample()).unwrap();
        assert_eq!(
            config.public_origins(),
            vec![
                "https://app.example.com",
                "https://old.example.com",
                "http://192.0.2.96:18187"
            ]
        );
        let hosts = config.trusted_hostnames();
        for h in [
            "app.example.com",
            "old.example.com",
            "192.0.2.96",
            "localhost",
            "127.0.0.1",
            "nas.local",
        ] {
            assert!(hosts.contains(&h.to_string()), "missing {h}");
        }
        assert_eq!(
            config.alias_hostnames(),
            vec!["old.example.com", "192.0.2.96"]
        );
    }

    #[test]
    fn plain_http_localhost_is_not_secure_cookie() {
        let mut raw = sample();
        raw["public_url"] = json!("http://localhost:8080");
        let config = Config::from_value(raw).unwrap();
        assert!(!config.cookie_secure());
    }

    #[test]
    fn debug_output_never_contains_secrets() {
        let config = Config::from_value(sample()).unwrap();
        let text = format!("{config:?}");
        assert!(!text.contains("xxxxxxxx"));
        assert!(!text.contains("scrypt:32768"));
    }

    #[test]
    fn rejects_missing_owner() {
        let mut raw = sample();
        raw.as_object_mut().unwrap().remove("owner");
        assert!(Config::from_value(raw).is_err());
    }

    #[test]
    fn environment_overrides_replace_file_settings() {
        let mut raw = sample();
        raw["engine"] = json!({"library_root": "/old/library"});
        raw["download_clients"] = json!({"sabnzbd": {"url": "http://old", "api_key": "old"}});
        let vars = [
            ("SOH_PUBLIC_URL", "https://env.example.com/"),
            ("SOH_TRUSTED_HOSTS", "a.example.com, b.example.com"),
            ("SOH_LIBRARY_ROOT", "/library"),
            ("SOH_NZBGET_URL", "http://nzbget:6789"),
            ("SOH_NZBGET_USERNAME", "nzb"),
            ("SOH_NZBGET_PASSWORD", "secret"),
            ("SOH_TRANSMISSION_URL", "http://transmission:9091"),
            ("SOH_TRANSMISSION_SAVE_PATH", "/downloads/gather"),
            ("SOH_OPENAI_URL", "https://llm.example.com/v1"),
            ("SOH_OPENAI_API_KEY", "sk-env"),
            ("SOH_OPENAI_MODEL", "gpt-4o-mini"),
            ("SOH_GEMINI_API_KEY", "gem-env"),
            ("SOH_GOOGLE_API_KEY", "google-env"),
            ("SOH_TMDB_KEY", "tmdb-env"),
        ];
        apply_config_env_with(&mut raw, |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        });
        assert_eq!(raw["public_url"], json!("https://env.example.com"));
        assert_eq!(raw["trusted_hosts"], json!(["a.example.com", "b.example.com"]));
        assert_eq!(raw["engine"]["library_root"], json!("/library"));
        assert_eq!(raw["tmdb_key"], json!("tmdb-env"));
        assert_eq!(raw["download_clients"]["nzbget"]["url"], json!("http://nzbget:6789"));
        assert_eq!(raw["download_clients"]["nzbget"]["password"], json!("secret"));
        // Existing values not mentioned by the environment remain intact.
        assert_eq!(raw["download_clients"]["sabnzbd"]["api_key"], json!("old"));
        assert_eq!(raw["download_clients"]["transmission"]["save_path"], json!("/downloads/gather"));
        assert_eq!(raw["services"]["openai"]["model"], json!("gpt-4o-mini"));
        assert_eq!(raw["services"]["gemini"]["api_key"], json!("gem-env"));
        assert_eq!(raw["services"]["google"]["api_key"], json!("google-env"));
        let config = Config::from_value(raw).unwrap();
        assert_eq!(config.public_url, "https://env.example.com");
    }

    #[test]
    fn auth_policy_environment_overrides_stored_instance_settings() {
        let mut doc = json!({
            "name": "Stored Name",
            "localAddressAuth": false,
            "proxyAuth": {
                "enabled": true,
                "header": "Remote-User",
                "autoCreate": false,
                "trustedProxies": ["192.168.1.0/24"]
            },
            "oidc": {
                "enabled": true,
                "discoveryUrl": "https://id.example.com/.well-known/openid-configuration",
                "clientId": "stored",
                "clientSecret": "secret",
                "scopes": "openid profile email",
                "autoCreate": false,
                "allowedEmails": [],
                "allowedDomains": []
            }
        });
        apply_instance_env_with(&mut doc, |key| match key {
            "SOH_AUTH_POLICY" => Some("local-address".to_string()),
            "SOH_INSTANCE_NAME" => Some("Env Name".to_string()),
            "SOH_URL_BASE" => Some("/stories".to_string()),
            "SOH_PAGE_SIZE" => Some("50".to_string()),
            "SOH_THEME" => Some("dark".to_string()),
            _ => None,
        });
        assert_eq!(doc["name"], json!("Env Name"));
        assert_eq!(doc["urlBase"], json!("/stories"));
        assert_eq!(doc["pageSize"], json!(50));
        assert_eq!(doc["theme"], json!("dark"));
        assert_eq!(doc["localAddressAuth"], json!(true));
        assert_eq!(doc["proxyAuth"]["enabled"], json!(false));
        assert_eq!(doc["oidc"]["enabled"], json!(false));
        // The stored document still validates with the environment overlay.
        let validated = crate::admin::validate_instance(&doc).unwrap();
        assert_eq!(validated["localAddressAuth"], json!(true));
        assert_eq!(validated["proxyAuth"]["enabled"], json!(false));

        // Explicit proxy policy plus a trusted proxy enables proxy auth.
        let mut proxy_doc = json!({});
        apply_instance_env_with(&mut proxy_doc, |key| match key {
            "SOH_AUTH_POLICY" => Some("proxy".to_string()),
            "SOH_PROXY_AUTH_TRUSTED_PROXIES" => Some("10.0.0.0/8".to_string()),
            _ => None,
        });
        let validated = crate::admin::validate_instance(&proxy_doc).unwrap();
        assert_eq!(validated["proxyAuth"]["enabled"], json!(true));
        assert_eq!(validated["proxyAuth"]["trustedProxies"], json!(["10.0.0.0/8"]));
        assert_eq!(validated["proxyAuth"]["header"], json!("Remote-User"));
    }
}
