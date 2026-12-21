//! Network-independent web-core helpers ported from media_auth.py,
//! administration.py, public_site.py and bootstrap.py. HTTP is injected for
//! media authentication so unit tests and core callers do not require egress.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use url::Url;

use crate::auth::{now_secs, url_token};
use crate::crypto::{media_session_key, StoreCipher};
use crate::password::hash_password;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaAuthError {
    #[error("{message}")]
    Failed { message: String, status: u16 },
    #[error("{0}")]
    Internal(String),
}
impl MediaAuthError {
    fn new(message: impl Into<String>, status: u16) -> Self {
        Self::Failed {
            message: message.into(),
            status,
        }
    }
    fn unavailable() -> Self {
        Self::new("The media server is temporarily unavailable.", 503)
    }
    fn unauthorized() -> Self {
        Self::new(
            "Unable to sign in. Check your account and server access.",
            401,
        )
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Failed { status, .. } => *status,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Failed { message, .. } | Self::Internal(message) => message,
        }
    }
}
fn media_internal(error: impl std::fmt::Display) -> MediaAuthError {
    MediaAuthError::Internal(error.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaRequest {
    pub method: String,
    pub url: String,
    pub body: Option<Value>,
    pub headers: BTreeMap<String, String>,
    pub params: Vec<(String, String)>,
}
pub trait MediaTransport: Send + Sync {
    fn request(&self, request: MediaRequest) -> Result<Value, MediaAuthError>;
}
#[derive(Default)]
pub struct UreqMediaTransport;
impl MediaTransport for UreqMediaTransport {
    fn request(&self, request: MediaRequest) -> Result<Value, MediaAuthError> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build();
        let mut call = match request.method.as_str() {
            "POST" => agent.post(&request.url),
            _ => agent.get(&request.url),
        };
        call = call.set("Accept", "application/json");
        for (key, value) in &request.headers {
            call = call.set(key, value);
        }
        for (key, value) in &request.params {
            call = call.query(key, value);
        }
        let result = match request.body {
            Some(body) => call
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => call.call(),
        };
        let response = match result {
            Ok(v) => v,
            Err(ureq::Error::Status(401 | 403, _)) => return Err(MediaAuthError::unauthorized()),
            Err(ureq::Error::Status(_, _)) | Err(ureq::Error::Transport(_)) => {
                return Err(MediaAuthError::unavailable());
            }
        };
        if !matches!(response.status(), 200 | 201) {
            return Err(MediaAuthError::unavailable());
        }
        let mut reader = response.into_reader().take(2_000_001);
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut body)
            .map_err(|_| MediaAuthError::unavailable())?;
        if body.len() > 2_000_000 {
            return Err(MediaAuthError::unavailable());
        }
        serde_json::from_slice(&body).map_err(|_| MediaAuthError::unavailable())
    }
}

#[derive(Clone, Debug)]
struct Provider {
    url: Option<String>,
    server_id: String,
}
pub struct MediaAuth {
    providers: BTreeMap<String, Provider>,
    client_id: String,
    public_url: String,
    transport: Arc<dyn MediaTransport>,
}
impl MediaAuth {
    pub fn new(config: &Value) -> Result<Self, MediaAuthError> {
        Self::with_transport(config, Arc::new(UreqMediaTransport))
    }
    pub fn with_transport(
        config: &Value,
        transport: Arc<dyn MediaTransport>,
    ) -> Result<Self, MediaAuthError> {
        let mut providers = BTreeMap::new();
        for key in ["plex", "emby", "jellyfin"] {
            let Some(value) = config.get("media_providers").and_then(|v| v.get(key)) else {
                continue;
            };
            let server_id = value
                .get("server_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let url = value
                .get("url")
                .and_then(Value::as_str)
                .map(|s| s.trim_end_matches('/').to_string());
            if matches!(key, "emby" | "jellyfin") {
                let parsed = Url::parse(url.as_deref().unwrap_or("")).map_err(|_| {
                    MediaAuthError::new("Invalid fixed media server configuration", 500)
                })?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || parsed.query().is_some()
                    || parsed.fragment().is_some()
                {
                    return Err(MediaAuthError::new(
                        "Invalid fixed media server configuration",
                        500,
                    ));
                }
            }
            providers.insert(key.into(), Provider { url, server_id });
        }
        let public_url = config
            .get("public_url")
            .and_then(Value::as_str)
            .ok_or_else(|| media_internal("public_url is required"))?
            .trim_end_matches('/')
            .to_string();
        let client_id = config
            .get("plex_client_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(Self {
            providers,
            client_id,
            public_url,
            transport,
        })
    }
    pub fn enabled(&self) -> Vec<String> {
        ["plex", "emby", "jellyfin"]
            .into_iter()
            .filter(|k| {
                self.providers
                    .get(*k)
                    .is_some_and(|p| !p.server_id.is_empty())
            })
            .map(str::to_string)
            .collect()
    }
    fn request(
        &self,
        method: &str,
        url: String,
        body: Option<Value>,
        headers: BTreeMap<String, String>,
        params: Vec<(String, String)>,
    ) -> Result<Value, MediaAuthError> {
        self.transport.request(MediaRequest {
            method: method.into(),
            url,
            body,
            headers,
            params,
        })
    }
    pub fn media_headers(device: &str, token: Option<&str>) -> BTreeMap<String, String> {
        let mut auth = format!(
            "MediaBrowser Client=\"Stories on Hand\", Device=\"Stories on Hand Web\", DeviceId=\"{device}\", Version=\"0.1\""
        );
        if let Some(token) = token {
            auth.push_str(&format!(", Token=\"{token}\""));
        }
        let mut out = BTreeMap::from([
            ("Authorization".into(), auth.clone()),
            ("X-Emby-Authorization".into(), auth),
        ]);
        if let Some(token) = token {
            out.insert("X-Emby-Token".into(), token.into());
        }
        out
    }
    fn plex_headers(&self, token: Option<&str>) -> BTreeMap<String, String> {
        let mut out = BTreeMap::from([
            ("X-Plex-Client-Identifier".into(), self.client_id.clone()),
            ("X-Plex-Product".into(), "Stories on Hand".into()),
            ("X-Plex-Version".into(), "0.1".into()),
        ]);
        if let Some(token) = token {
            out.insert("X-Plex-Token".into(), token.into());
        }
        out
    }
    pub fn authenticate(
        &self,
        provider: &str,
        username: &str,
        password: &str,
    ) -> Result<Value, MediaAuthError> {
        if !matches!(provider, "emby" | "jellyfin") || !self.enabled().iter().any(|v| v == provider)
        {
            return Err(MediaAuthError::new(
                "This sign-in option is unavailable.",
                404,
            ));
        }
        let username = username.trim();
        if !(1..=128).contains(&username.chars().count())
            || !(1..=1024).contains(&password.chars().count())
        {
            return Err(MediaAuthError::new(
                "Enter your media-server username and password.",
                400,
            ));
        }
        let server = &self.providers[provider];
        let base = server.url.as_ref().unwrap();
        let device = url_token(16);
        let public = self.request(
            "GET",
            format!("{base}/System/Info/Public"),
            None,
            Self::media_headers(&device, None),
            vec![],
        )?;
        if public.get("Id").and_then(Value::as_str) != Some(&server.server_id) {
            return Err(MediaAuthError::new(
                "The media server identity has changed. Administrator review is required.",
                503,
            ));
        }
        let result = self.request(
            "POST",
            format!("{base}/Users/AuthenticateByName"),
            Some(json!({"Username":username,"Pw":password})),
            Self::media_headers(&device, None),
            vec![],
        )?;
        let user = result.get("User").unwrap_or(&Value::Null);
        let policy = user.get("Policy").unwrap_or(&Value::Null);
        let token = result
            .get("AccessToken")
            .and_then(Value::as_str)
            .unwrap_or("");
        let valid_token = Regex::new(r"^[A-Za-z0-9._~-]{16,4096}$")
            .unwrap()
            .is_match(token);
        if result.get("ServerId").and_then(Value::as_str) != Some(&server.server_id)
            || user.get("Id").and_then(Value::as_str).is_none()
            || policy.get("IsDisabled") != Some(&Value::Bool(false))
            || policy.get("EnableRemoteAccess") == Some(&Value::Bool(false))
            || !valid_token
        {
            return Err(MediaAuthError::unauthorized());
        }
        let remote = user["Id"].as_str().unwrap();
        let name = user
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or(username)
            .chars()
            .take(150)
            .collect::<String>();
        Ok(
            json!({"provider":provider,"server_id":server.server_id,"remote_id":remote,"name":name,"token":token,"device_id":device}),
        )
    }
    pub fn start_plex(&self) -> Result<Value, MediaAuthError> {
        if !self.enabled().iter().any(|v| v == "plex") {
            return Err(MediaAuthError::new("Plex sign-in is unavailable.", 404));
        }
        let pin = self.request(
            "POST",
            "https://plex.tv/api/v2/pins".into(),
            None,
            self.plex_headers(None),
            vec![("strong".into(), "true".into())],
        )?;
        let id = pin
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(MediaAuthError::unavailable)?;
        let code = pin
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(MediaAuthError::unavailable)?;
        let mut url = Url::parse("https://app.plex.tv/auth").unwrap();
        url.set_fragment(Some(&format!(
            "?clientID={}&code={}&context%5Bdevice%5D%5Bproduct%5D=Stories+on+Hand&forwardUrl={}",
            url::form_urlencoded::byte_serialize(self.client_id.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(code.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(
                format!("{}/?auth=plex", self.public_url).as_bytes()
            )
            .collect::<String>()
        )));
        Ok(json!({"pin_id":id,"authorization_url":url.as_str()}))
    }
    pub fn finish_plex(&self, pin_id: i64) -> Result<Option<Value>, MediaAuthError> {
        let pin = self.request(
            "GET",
            format!("https://plex.tv/api/v2/pins/{pin_id}"),
            None,
            self.plex_headers(None),
            vec![],
        )?;
        let Some(token) = pin
            .get("authToken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let resources = self.request(
            "GET",
            "https://plex.tv/api/v2/resources".into(),
            None,
            self.plex_headers(Some(token)),
            vec![
                ("includeHttps".into(), "1".into()),
                ("includeRelay".into(), "0".into()),
            ],
        )?;
        let server = &self
            .providers
            .get("plex")
            .ok_or_else(|| MediaAuthError::new("Plex sign-in is unavailable.", 404))?
            .server_id;
        let access = resources.as_array().is_some_and(|rows| {
            rows.iter().any(|r| {
                r.get("clientIdentifier").and_then(Value::as_str) == Some(server)
                    && r.get("provides")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .contains("server")
            })
        });
        if !access {
            return Err(MediaAuthError::new(
                "This Plex account does not have access to this media server.",
                403,
            ));
        }
        let raw = self.request(
            "GET",
            "https://plex.tv/api/v2/user".into(),
            None,
            self.plex_headers(Some(token)),
            vec![],
        )?;
        let user = raw.get("user").unwrap_or(&raw);
        let id = user
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .ok_or_else(MediaAuthError::unauthorized)?;
        let name = user
            .get("username")
            .or_else(|| user.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("Plex user")
            .chars()
            .take(150)
            .collect::<String>();
        Ok(Some(
            json!({"provider":"plex","server_id":server,"remote_id":id,"name":name,"token":token,"device_id":self.client_id}),
        ))
    }
    pub fn validate(&self, identity: &Value) -> Result<bool, MediaAuthError> {
        let provider = identity
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        let token = identity.get("token").and_then(Value::as_str).unwrap_or("");
        if provider == "plex" {
            let rows = self.request(
                "GET",
                "https://plex.tv/api/v2/resources".into(),
                None,
                self.plex_headers(Some(token)),
                vec![],
            )?;
            return Ok(rows.as_array().is_some_and(|a| {
                a.iter()
                    .any(|v| v.get("clientIdentifier") == identity.get("server_id"))
            }));
        }
        let Some(server) = self.providers.get(provider) else {
            return Ok(false);
        };
        if identity.get("server_id").and_then(Value::as_str) != Some(&server.server_id) {
            return Ok(false);
        }
        let user = self.request(
            "GET",
            format!("{}/Users/Me", server.url.as_deref().unwrap_or("")),
            None,
            Self::media_headers(
                identity
                    .get("device_id")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                Some(token),
            ),
            vec![],
        )?;
        let policy = user.get("Policy").unwrap_or(&Value::Null);
        let remote = identity
            .get("remote_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        Ok(user.get("Id").and_then(Value::as_str) == Some(remote)
            && policy.get("IsDisabled") == Some(&Value::Bool(false))
            && policy.get("EnableRemoteAccess") != Some(&Value::Bool(false)))
    }
}

pub struct MediaSession {
    pub identity: Value,
    pub checked: f64,
}
pub struct MediaSessions<'a> {
    conn: &'a Connection,
    cipher: StoreCipher,
}
impl<'a> MediaSessions<'a> {
    pub fn new(conn: &'a Connection, secret: &str) -> Result<Self, MediaAuthError> {
        conn.execute_batch("CREATE TABLE IF NOT EXISTS media_auth_session(id TEXT PRIMARY KEY,user_id INTEGER NOT NULL,payload BLOB NOT NULL,checked REAL NOT NULL,expires REAL NOT NULL)").map_err(media_internal)?;
        Ok(Self {
            conn,
            cipher: StoreCipher::from_key(&media_session_key(secret)),
        })
    }
    pub fn create(&self, user_id: i64, identity: &Value) -> Result<String, MediaAuthError> {
        self.create_at(user_id, identity, now_secs())
    }
    pub fn create_at(
        &self,
        user_id: i64,
        identity: &Value,
        now: f64,
    ) -> Result<String, MediaAuthError> {
        let id = url_token(32);
        self.conn
            .execute(
                "DELETE FROM media_auth_session WHERE expires<?",
                params![now],
            )
            .map_err(media_internal)?;
        let payload = self.cipher.encrypt_json(identity).into_bytes();
        self.conn
            .execute(
                "INSERT INTO media_auth_session VALUES(?,?,?,?,?)",
                params![id, user_id, payload, now, now + 7.0 * 86400.0],
            )
            .map_err(media_internal)?;
        Ok(id)
    }
    pub fn get(&self, id: &str, user_id: i64) -> Result<Option<MediaSession>, MediaAuthError> {
        self.get_at(id, user_id, now_secs())
    }
    pub fn get_at(
        &self,
        id: &str,
        user_id: i64,
        now: f64,
    ) -> Result<Option<MediaSession>, MediaAuthError> {
        let row:Option<(Vec<u8>,f64)>=self.conn.query_row("SELECT payload,checked FROM media_auth_session WHERE id=? AND user_id=? AND expires>?",params![id,user_id,now],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(media_internal)?;
        let Some((raw, checked)) = row else {
            return Ok(None);
        };
        let Ok(token) = String::from_utf8(raw) else {
            return Ok(None);
        };
        let Ok(identity) = self.cipher.decrypt_json(&token) else {
            return Ok(None);
        };
        Ok(Some(MediaSession { identity, checked }))
    }
    pub fn mark_checked(&self, id: &str) -> Result<(), MediaAuthError> {
        self.mark_checked_at(id, now_secs())
    }
    pub fn mark_checked_at(&self, id: &str, now: f64) -> Result<(), MediaAuthError> {
        self.conn
            .execute(
                "UPDATE media_auth_session SET checked=? WHERE id=?",
                params![now, id],
            )
            .map_err(media_internal)?;
        Ok(())
    }
    pub fn delete(&self, id: &str) -> Result<(), MediaAuthError> {
        self.conn
            .execute("DELETE FROM media_auth_session WHERE id=?", params![id])
            .map_err(media_internal)?;
        Ok(())
    }
}

/// Resolve a media proof for authenticated reader/media endpoints. Fresh
/// proofs avoid provider traffic; stale proofs are rechecked after 300 seconds.
/// Provider rejection revokes the proof while temporary outages propagate.
pub fn validate_media_session_at(
    sessions: &MediaSessions<'_>,
    auth: &MediaAuth,
    proof: &str,
    user_id: i64,
    now: f64,
) -> Result<Option<Value>, MediaAuthError> {
    let Some(record) = sessions.get_at(proof, user_id, now)? else {
        return Ok(None);
    };
    if now - record.checked < 300.0 {
        return Ok(Some(record.identity));
    }
    match auth.validate(&record.identity) {
        Ok(true) => {
            sessions.mark_checked_at(proof, now)?;
            Ok(Some(record.identity))
        }
        Ok(false) => {
            sessions.delete(proof)?;
            Ok(None)
        }
        Err(error) if matches!(error.status(), 401 | 403) => {
            sessions.delete(proof)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub fn validate_media_session(
    sessions: &MediaSessions<'_>,
    auth: &MediaAuth,
    proof: &str,
    user_id: i64,
) -> Result<Option<Value>, MediaAuthError> {
    validate_media_session_at(sessions, auth, proof, user_id, now_secs())
}

#[derive(Debug, thiserror::Error)]
pub enum WebCoreMiscError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
}
impl WebCoreMiscError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }
}
fn misc_internal(error: impl std::fmt::Display) -> WebCoreMiscError {
    WebCoreMiscError::Internal(error.to_string())
}

pub fn release_info(version: Option<&str>, revision: Option<&str>) -> Value {
    let valid_version = Regex::new(r"^[A-Za-z0-9.+_-]{1,80}$").unwrap();
    let valid_revision = Regex::new(r"^[a-fA-F0-9]{7,64}$").unwrap();
    json!({"version":version.filter(|v|valid_version.is_match(v)).unwrap_or("development"),"revision":revision.filter(|v|valid_revision.is_match(v)).unwrap_or("unknown"),"stage":"beta","source":"/api/source","license":"/license"})
}
pub fn release_from_env() -> Value {
    release_info(
        std::env::var("STORIESONHAND_VERSION").ok().as_deref(),
        std::env::var("STORIESONHAND_REVISION").ok().as_deref(),
    )
}
pub fn administration_diagnostics(
    conn: &Connection,
    release: &Value,
) -> Result<Value, WebCoreMiscError> {
    let mut tables = std::collections::HashSet::new();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")
        .map_err(misc_internal)?;
    for row in stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(misc_internal)?
    {
        tables.insert(row.map_err(misc_internal)?);
    }
    let count = |table: &str| -> Result<i64, WebCoreMiscError> {
        if !tables.contains(table) {
            Ok(0)
        } else {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .map_err(misc_internal)
        }
    };
    let mut states = Map::new();
    if tables.contains("acquisition_job") {
        for label in [
            "queued",
            "waiting",
            "manual",
            "blocked",
            "uncertain",
            "downloading",
            "importing",
            "available",
        ] {
            let n = conn
                .query_row(
                    "SELECT count(*) FROM acquisition_job WHERE state=? AND detached=0",
                    [label],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(misc_internal)?;
            states.insert(label.into(), json!(n));
        }
    }
    let enabled = if tables.contains("engine_setting") {
        conn.query_row(
            "SELECT value FROM engine_setting WHERE key='enabled'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(misc_internal)?
        .as_deref()
            == Some("true")
    } else {
        false
    };
    Ok(
        json!({"release":release,"runtime":{"rust":env!("CARGO_PKG_VERSION"),"architecture":std::env::consts::ARCH},"packages":{},"counts":{"requests":count("request")?,"jobs":count("acquisition_job")?,"issues":count("media_issue")?,"notices":count("notification_event")?},"jobStates":states,"acquisitionEnabled":enabled,"redacted":true,"scope":"Aggregate counts and build versions. No records, service addresses, credentials or logs."}),
    )
}
pub fn active_administrator(conn: &Connection, user_id: i64) -> Result<(), WebCoreMiscError> {
    let row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(misc_internal)?;
    if !matches!(row, Some((1, 0, None))) {
        return Err(WebCoreMiscError::Invalid(
            "Only active administrators can change instance settings.".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicSiteConfig {
    pub repository: Option<String>,
}
impl PublicSiteConfig {
    pub fn new(raw: &str) -> Result<Self, WebCoreMiscError> {
        if raw.is_empty() {
            return Ok(Self { repository: None });
        }
        if raw.len() > 2000 || raw.chars().any(|c| c < '!' || c == '\u{7f}') {
            return Err(WebCoreMiscError::Invalid(
                "Configure a public HTTPS repository URL without credentials.".into(),
            ));
        }
        let u = Url::parse(raw).map_err(|_| {
            WebCoreMiscError::Invalid(
                "Configure a public HTTPS repository URL without credentials.".into(),
            )
        })?;
        if u.scheme() != "https"
            || u.host_str().is_none()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            return Err(WebCoreMiscError::Invalid(
                "Configure a public HTTPS repository URL without credentials.".into(),
            ));
        }
        Ok(Self {
            repository: Some(raw.into()),
        })
    }
}
pub fn public_headers(path: &str) -> Value {
    json!({"X-Content-Type-Options":"nosniff","X-Frame-Options":"DENY","Referrer-Policy":"no-referrer","Permissions-Policy":"camera=(), microphone=(), geolocation=()","Content-Security-Policy":"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'","Cache-Control":if path=="/"{"no-cache"}else{"public, max-age=300"}})
}
pub fn public_site_data(
    repository: &str,
    compose_starter: &str,
    asset_revisions: Value,
) -> Result<Value, WebCoreMiscError> {
    let c = PublicSiteConfig::new(repository)?;
    Ok(
        json!({"repository":c.repository,"readme":"/help","compose":compose_starter,"assetRevisions":asset_revisions,"health":{"ok":true,"mode":"public-project-site"},"contact":c.repository}),
    )
}
pub struct LegalDocument {
    pub key: String,
    pub heading: String,
    pub text: String,
    pub raw_url: String,
}
pub fn legal_document(root: &Path, key: &str) -> Result<LegalDocument, WebCoreMiscError> {
    let (name, heading) = match key {
        "license" => ("LICENSE", "Software license"),
        "disclaimer" => ("DISCLAIMER.md", "Legal & responsible use"),
        "ai-disclosure" => ("AI_DISCLOSURE.md", "AI assistance disclosure"),
        _ => return Err(WebCoreMiscError::Invalid("Unknown legal document.".into())),
    };
    let nested = root.join("legal").join(name);
    let path = if nested.is_file() {
        nested
    } else {
        root.join(name)
    };
    let text = std::fs::read_to_string(path).map_err(misc_internal)?;
    Ok(LegalDocument {
        key: key.into(),
        heading: heading.into(),
        text,
        raw_url: format!("/{key}?format=text"),
    })
}

pub fn bootstrap_config_path(value: Option<&str>) -> PathBuf {
    PathBuf::from(
        value
            .filter(|v| !v.is_empty())
            .unwrap_or("/config/settings.json"),
    )
}

/// Resolve `STORIESONHAND_CONFIG`, retaining the Python default when it is
/// absent or empty.
pub fn bootstrap_config_path_from_env() -> PathBuf {
    let configured = std::env::var("STORIESONHAND_CONFIG").ok();
    bootstrap_config_path(configured.as_deref())
}

/// `--prepare` is a no-op once either the configured file or the legacy
/// `/data/settings.json` marker exists.
pub fn bootstrap_prepare_required(config_path: &Path, legacy_data_settings: &Path) -> bool {
    !config_path.exists() && !legacy_data_settings.exists()
}
pub fn bootstrap_settings(
    username: &str,
    password: &str,
    public_url: &str,
) -> Result<Value, WebCoreMiscError> {
    let username = username.trim();
    if username.is_empty() || username.chars().count() > 80 {
        return Err(WebCoreMiscError::Invalid("Choose a username.".into()));
    }
    if !(12..=256).contains(&password.chars().count()) {
        return Err(WebCoreMiscError::Invalid(
            "Choose a password of 12–256 characters.".into(),
        ));
    }
    let url = Url::parse(public_url)
        .map_err(|_| WebCoreMiscError::Invalid("Use a valid application URL.".into()))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return Err(WebCoreMiscError::Invalid(
            "Use a plain application URL.".into(),
        ));
    }
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    if url.scheme() != "https" && !local {
        return Err(WebCoreMiscError::Invalid(
            "Use HTTPS, or HTTP on localhost only.".into(),
        ));
    }
    let hash = hash_password(password).map_err(misc_internal)?;
    Ok(
        json!({"public_url":public_url.trim_end_matches('/'),"data_dir":"/data","session_secret":url_token(48),"owner":{"username":username,"password_hash":hash},"media_providers":{},"user_directory":{},"services":{},"download_clients":{},"planned_folders":[],"engine":{"configured":true,"test_library":"/testing","existing_root":"/library","downloads_root":"/downloads","library_root":"/library","import_mode":"isolated"},"library_inventory":{"enabled":true,"path_mappings":{},"reading_roots":[],"interval_seconds":600}}),
    )
}
pub fn write_bootstrap_config(path: &Path, value: &Value) -> Result<(), WebCoreMiscError> {
    if path.exists() {
        return Err(WebCoreMiscError::Conflict(
            "Configuration already exists. Nothing was overwritten.".into(),
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| WebCoreMiscError::Invalid("Configuration path has no parent.".into()))?;
    std::fs::create_dir_all(parent).map_err(misc_internal)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(misc_internal)?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(misc_internal)?;
        serde_json::to_writer_pretty(&mut f, value).map_err(misc_internal)?;
        f.write_all(b"\n").map_err(misc_internal)?;
    }
    #[cfg(not(unix))]
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(misc_internal)?;
        serde_json::to_writer_pretty(&mut f, value).map_err(misc_internal)?;
        f.write_all(b"\n").map_err(misc_internal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct Fixture(Mutex<VecDeque<(String, Value)>>);
    impl MediaTransport for Fixture {
        fn request(&self, request: MediaRequest) -> Result<Value, MediaAuthError> {
            let (suffix, value) = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected request");
            assert!(
                request.url.ends_with(&suffix),
                "{} does not end with {suffix}",
                request.url
            );
            Ok(value)
        }
    }
    fn fixture(rows: Vec<(&str, Value)>) -> Arc<Fixture> {
        Arc::new(Fixture(Mutex::new(
            rows.into_iter().map(|(a, b)| (a.into(), b)).collect(),
        )))
    }
    fn config() -> Value {
        json!({"public_url":"https://gather.test/","plex_client_id":"client",
          "media_providers":{"emby":{"url":"https://emby.test","server_id":"expected"},
          "jellyfin":{"url":"https://jellyfin.test","server_id":"expected"},"plex":{"server_id":"expected"}}})
    }

    #[test]
    fn media_auth_rejects_changed_server_before_password_and_validates_identity() {
        let transport = fixture(vec![("/System/Info/Public", json!({"Id":"wrong"}))]);
        let auth = MediaAuth::with_transport(&config(), transport.clone()).unwrap();
        let error = auth
            .authenticate("emby", "Reader", "long-enough-password")
            .unwrap_err();
        assert_eq!(error.status(), 503);
        assert!(transport.0.lock().unwrap().is_empty());

        let transport = fixture(vec![
            ("/System/Info/Public", json!({"Id":"expected"})),
            (
                "/Users/AuthenticateByName",
                json!({"ServerId":"expected","AccessToken":"abcdefghijklmnop","User":{"Id":"reader","Name":"Reader","Policy":{"IsDisabled":false,"EnableRemoteAccess":true}}}),
            ),
            (
                "/Users/Me",
                json!({"Id":"reader","Policy":{"IsDisabled":false,"EnableRemoteAccess":true}}),
            ),
        ]);
        let auth = MediaAuth::with_transport(&config(), transport).unwrap();
        let identity = auth
            .authenticate("emby", " Reader ", "long-enough-password")
            .unwrap();
        assert_eq!(identity["remote_id"], "reader");
        assert!(auth.validate(&identity).unwrap());
    }

    #[test]
    fn media_sessions_are_encrypted_scoped_expiring_and_checkable() {
        let conn = Connection::open_in_memory().unwrap();
        let sessions = MediaSessions::new(&conn, "secret-secret-secret-secret").unwrap();
        let identity = json!({"provider":"emby","server_id":"expected","remote_id":"reader","device_id":"device","token":"private-token"});
        let proof = sessions.create_at(7, &identity, 1000.0).unwrap();
        let raw: Vec<u8> = conn
            .query_row("SELECT payload FROM media_auth_session", [], |r| r.get(0))
            .unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("private-token"));
        assert!(sessions.get_at(&proof, 8, 1001.0).unwrap().is_none());
        assert_eq!(
            sessions
                .get_at(&proof, 7, 1001.0)
                .unwrap()
                .unwrap()
                .identity["token"],
            "private-token"
        );
        sessions.mark_checked_at(&proof, 1100.0).unwrap();
        assert_eq!(
            sessions.get_at(&proof, 7, 1101.0).unwrap().unwrap().checked,
            1100.0
        );
        let proof2 = sessions.create_at(7, &identity, 2000.0).unwrap();
        let auth = MediaAuth::with_transport(
            &config(),
            fixture(vec![(
                "/Users/Me",
                json!({"Id":"reader","Policy":{"IsDisabled":false,"EnableRemoteAccess":true}}),
            )]),
        )
        .unwrap();
        assert!(
            validate_media_session_at(&sessions, &auth, &proof2, 7, 2301.0)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            sessions
                .get_at(&proof2, 7, 2302.0)
                .unwrap()
                .unwrap()
                .checked,
            2301.0
        );
        assert!(sessions
            .get_at(&proof, 7, 1000.0 + 7.0 * 86400.0 + 1.0)
            .unwrap()
            .is_none());
    }

    #[test]
    fn administration_release_and_redacted_diagnostics_match_contract() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE request(id);CREATE TABLE acquisition_job(id,state TEXT,detached INTEGER);CREATE TABLE media_issue(id);CREATE TABLE engine_setting(key TEXT,value TEXT);INSERT INTO request VALUES(1);INSERT INTO acquisition_job VALUES(1,'queued',0);INSERT INTO engine_setting VALUES('enabled','true');").unwrap();
        let release = release_info(Some("1.2.3"), Some("abcdef123"));
        assert_eq!(release["stage"], "beta");
        assert_eq!(
            release_info(Some("bad value"), Some("oops"))["version"],
            "development"
        );
        let data = administration_diagnostics(&conn, &release).unwrap();
        assert_eq!(data["counts"]["requests"], 1);
        assert_eq!(data["counts"]["issues"], 0);
        assert_eq!(data["jobStates"]["queued"], 1);
        assert_eq!(data["acquisitionEnabled"], true);
        assert_eq!(data["redacted"], true);
    }

    #[test]
    fn public_site_data_validates_repository_and_loads_legal_text() {
        assert!(PublicSiteConfig::new("https://forge.example/repo").is_ok());
        for bad in [
            "http://forge.example/repo",
            "https://user:pass@forge.example/repo",
            "https://forge.example/repo?q=x",
            "https://forge.example:bad/repo",
        ] {
            assert_eq!(PublicSiteConfig::new(bad).unwrap_err().status(), 400);
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("LICENSE"), "license text").unwrap();
        let legal = legal_document(dir.path(), "license").unwrap();
        assert_eq!(legal.heading, "Software license");
        assert_eq!(legal.text, "license text");
        assert_eq!(public_headers("/")["Cache-Control"], "no-cache");
        assert_eq!(
            public_headers("/site-assets/site.css")["Cache-Control"],
            "public, max-age=300"
        );
    }

    #[test]
    fn bootstrap_settings_and_environment_rules_are_safe() {
        let value =
            bootstrap_settings(" owner ", "123456789012", "http://localhost:18187").unwrap();
        assert_eq!(value["owner"]["username"], "owner");
        assert!(value["owner"]["password_hash"]
            .as_str()
            .unwrap()
            .starts_with("scrypt:"));
        assert_eq!(value["engine"]["configured"], true);
        assert!(bootstrap_settings("owner", "short", "https://example.test").is_err());
        assert!(bootstrap_settings("owner", "123456789012", "http://example.test").is_err());
        assert!(bootstrap_settings("owner", "123456789012", "https://u:p@example.test").is_err());
        assert_eq!(
            bootstrap_config_path(None),
            std::path::PathBuf::from("/config/settings.json")
        );
        assert_eq!(
            bootstrap_config_path(Some("/private/config.json")),
            std::path::PathBuf::from("/private/config.json")
        );
        assert!(bootstrap_prepare_required(
            &std::path::PathBuf::from("/missing/config.json"),
            &std::path::PathBuf::from("/missing/data-settings.json")
        ));
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        write_bootstrap_config(&target, &value).unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap().lines().last(),
            Some("}")
        );
        assert_eq!(
            write_bootstrap_config(&target, &value)
                .unwrap_err()
                .status(),
            409
        );
    }
}
