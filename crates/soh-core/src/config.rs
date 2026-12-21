use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::error::{Error, Redacted, Result};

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

    pub fn from_value(raw: Value) -> Result<Config> {
        if !raw.is_object() {
            return Err(Error::Config("settings must be a JSON object".into()));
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
        self.data_dir.join("gather.sqlite3")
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
}
