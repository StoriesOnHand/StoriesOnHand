//! OpenID Connect sign-in and trusted reverse-proxy authentication.
//!
//! OIDC is implemented as a confidential/public client authorization-code
//! flow with PKCE (`S256`), a one-time `state`, a `nonce` bound into the
//! verified ID token, and RS256/ES256 signature verification against the
//! provider's JWKS. Accounts are linked by `(issuer, subject)` only; new
//! accounts are always plain members (never administrators), and existing
//! accounts keep their own roles.
//!
//! Reverse-proxy delegation trusts a single configured header only when the
//! immediate peer belongs to the configured proxy allowlist. Unknown
//! identities never sign in (and are only created as members when the
//! administrator explicitly enables auto-creation).

use std::collections::BTreeSet;
use std::io::Read;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::auth::{self, now_secs};
use crate::config::Config;
use crate::db::Db;

const MAX_PROVIDER_BYTES: u64 = 1_048_576;
const CLOCK_SKEW_SECONDS: f64 = 60.0;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS oidc_identity(
  issuer TEXT NOT NULL,
  subject TEXT NOT NULL,
  user_id INTEGER NOT NULL REFERENCES gather_user(id),
  email TEXT NOT NULL DEFAULT '',
  created_at REAL NOT NULL,
  PRIMARY KEY(issuer, subject)
);
CREATE INDEX IF NOT EXISTS oidc_identity_user ON oidc_identity(user_id);
CREATE TABLE IF NOT EXISTS proxy_identity(
  identity TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES gather_user(id),
  created_at REAL NOT NULL
);
"#;

/// Create the OIDC/proxy identity tables if absent. Idempotent and safe to
/// run at startup and before each resolution.
pub fn ensure_schema(conn: &Connection) -> crate::Result<()> {
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub enabled: bool,
    pub discovery_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: String,
    pub auto_create: bool,
    pub allowed_emails: Vec<String>,
    pub allowed_domains: Vec<String>,
}

impl Default for OidcConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            discovery_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            scopes: "openid profile email".into(),
            auto_create: false,
            allowed_emails: Vec::new(),
            allowed_domains: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyAuthConfig {
    pub enabled: bool,
    pub header: String,
    pub auto_create: bool,
    pub trusted_proxies: Vec<String>,
}

impl Default for ProxyAuthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            header: "Remote-User".into(),
            auto_create: false,
            trusted_proxies: Vec::new(),
        }
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(|text| text.trim().to_ascii_lowercase())
                .filter(|text| !text.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Parse OIDC settings from the decrypted instance document, falling back to
/// disabled safe defaults for missing or malformed fields.
pub fn oidc_config_from_document(doc: &Value) -> OidcConfig {
    let defaults = OidcConfig::default();
    let Some(oidc) = doc.get("oidc").and_then(Value::as_object) else {
        return defaults;
    };
    let text = |key: &str, fallback: &str| {
        oidc.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    let scopes = text("scopes", &defaults.scopes);
    OidcConfig {
        enabled: oidc.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        discovery_url: text("discoveryUrl", ""),
        client_id: text("clientId", ""),
        client_secret: text("clientSecret", ""),
        scopes: if scopes.split_whitespace().any(|s| s == "openid") {
            scopes
        } else {
            format!("openid {scopes}")
        },
        auto_create: oidc.get("autoCreate").and_then(Value::as_bool).unwrap_or(false),
        allowed_emails: string_list(oidc.get("allowedEmails")),
        allowed_domains: string_list(oidc.get("allowedDomains")),
    }
}

pub fn oidc_config(config: &Config) -> OidcConfig {
    oidc_config_from_document(&auth::instance_document(config))
}

/// Parse reverse-proxy delegation settings from the decrypted instance
/// document. Disabled unless explicitly enabled with a non-empty allowlist.
pub fn proxy_auth_from_document(doc: &Value) -> ProxyAuthConfig {
    let defaults = ProxyAuthConfig::default();
    let Some(proxy) = doc.get("proxyAuth").and_then(Value::as_object) else {
        return defaults;
    };
    let header = proxy
        .get("header")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&defaults.header)
        .to_string();
    ProxyAuthConfig {
        enabled: proxy.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        header,
        auto_create: proxy.get("autoCreate").and_then(Value::as_bool).unwrap_or(false),
        trusted_proxies: string_list(proxy.get("trustedProxies")),
    }
}

/// Whether a proxy-authenticated request may be trusted: delegation must be
/// enabled, carry a non-empty allowlist, and the immediate peer must match it.
pub fn proxy_peer_allowed(config: &ProxyAuthConfig, peer: Option<std::net::IpAddr>) -> bool {
    if !config.enabled || config.header.is_empty() || config.trusted_proxies.is_empty() {
        return false;
    }
    let Some(peer) = peer else { return false };
    config
        .trusted_proxies
        .iter()
        .any(|cidr| peer_in_cidr(peer, cidr))
}

fn peer_in_cidr(ip: std::net::IpAddr, cidr: &str) -> bool {
    use std::net::IpAddr;
    let (addr, prefix) = match cidr.split_once('/') {
        Some((a, p)) => (a, p.parse::<u8>().ok()),
        None => (cidr, None),
    };
    match (ip, addr.parse::<IpAddr>()) {
        (IpAddr::V4(ip), Ok(IpAddr::V4(net))) => {
            let bits = prefix.unwrap_or(32);
            if bits > 32 {
                return false;
            }
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            u32::from(ip) & mask == u32::from(net) & mask
        }
        (IpAddr::V6(ip), Ok(IpAddr::V6(net))) => {
            let bits = prefix.unwrap_or(128);
            if bits > 128 {
                return false;
            }
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            u128::from(ip) & mask == u128::from(net) & mask
        }
        _ => false,
    }
}

fn valid_http_url(value: &str) -> bool {
    if value.is_empty() || value.len() > 1000 || value.chars().any(|c| (c as u32) < 33) {
        return false;
    }
    let Ok(url) = url::Url::parse(value) else { return false };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

fn fetch_json(url: &str) -> Result<Value, String> {
    if !valid_http_url(url) {
        return Err("The identity provider address is not a valid HTTP(S) URL.".into());
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(10))
        .build();
    let response = agent
        .get(url)
        .set("Accept", "application/json")
        .call()
        .map_err(|_| "The identity provider could not be reached.".to_string())?;
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(MAX_PROVIDER_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "The identity provider response could not be read.".to_string())?;
    if raw.len() as u64 > MAX_PROVIDER_BYTES {
        return Err("The identity provider response is too large.".into());
    }
    serde_json::from_slice(&raw).map_err(|_| "The identity provider returned an unexpected response.".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

fn require_endpoint(doc: &Value, key: &str) -> Result<String, String> {
    let value = doc
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "The identity provider discovery document is incomplete.".to_string())?;
    if !valid_http_url(&value) {
        return Err("The identity provider discovery document is incomplete.".into());
    }
    Ok(value)
}

/// Fetch and validate an OpenID Connect discovery document.
pub fn discover(discovery_url: &str) -> Result<ProviderMetadata, String> {
    let doc = fetch_json(discovery_url)?;
    let issuer = doc
        .get("issuer")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|value| valid_http_url(value))
        .ok_or_else(|| "The identity provider discovery document is incomplete.".to_string())?;
    Ok(ProviderMetadata {
        issuer,
        authorization_endpoint: require_endpoint(&doc, "authorization_endpoint")?,
        token_endpoint: require_endpoint(&doc, "token_endpoint")?,
        jwks_uri: require_endpoint(&doc, "jwks_uri")?,
    })
}

pub fn fetch_jwks(jwks_uri: &str) -> Result<Value, String> {
    let doc = fetch_json(jwks_uri)?;
    if !doc.get("keys").and_then(Value::as_array).is_some_and(|keys| !keys.is_empty()) {
        return Err("The identity provider published no signing keys.".into());
    }
    Ok(doc)
}

/// PKCE `S256` code challenge for a verifier.
pub fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Build the authorization redirect URL for a login attempt.
#[allow(clippy::too_many_arguments)]
pub fn authorization_url(
    meta: &ProviderMetadata,
    config: &OidcConfig,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    verifier: &str,
) -> String {
    let mut url = url::Url::parse(&meta.authorization_endpoint).expect("discovery endpoint validated");
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &config.scopes)
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", &code_challenge(verifier))
            .append_pair("code_challenge_method", "S256");
    }
    url.to_string()
}

/// Exchange an authorization code for tokens and return the raw ID token.
pub fn exchange_code(
    meta: &ProviderMetadata,
    config: &OidcConfig,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(10))
        .build();
    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", &config.client_id),
        ("code_verifier", verifier),
    ];
    if !config.client_secret.is_empty() {
        form.push(("client_secret", &config.client_secret));
    }
    let response = agent
        .post(&meta.token_endpoint)
        .set("Accept", "application/json")
        .send_form(&form)
        .map_err(|_| "The identity provider rejected the sign-in.".to_string())?;
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(MAX_PROVIDER_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "The identity provider response could not be read.".to_string())?;
    if raw.len() as u64 > MAX_PROVIDER_BYTES {
        return Err("The identity provider response is too large.".into());
    }
    let token: Value = serde_json::from_slice(&raw)
        .map_err(|_| "The identity provider returned an unexpected token response.".to_string())?;
    token
        .get("id_token")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 16_384)
        .map(str::to_string)
        .ok_or_else(|| "The identity provider did not return an ID token.".to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub issuer: String,
    pub subject: String,
    pub email: String,
    pub email_verified: bool,
    pub preferred_username: String,
    pub name: String,
}

fn b64_decode(value: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(value)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(value))
        .ok()
}

struct JwtParts<'a> {
    header: Value,
    payload: Value,
    signing_input: &'a str,
    signature: Vec<u8>,
}

fn split_jwt(token: &str) -> Option<JwtParts<'_>> {
    if token.len() > 16_384 {
        return None;
    }
    let first = token.find('.')?;
    let second = token[first + 1..].find('.').map(|i| first + 1 + i)?;
    let signing_input = &token[..second];
    let signature = b64_decode(&token[second + 1..])?;
    let header: Value = serde_json::from_slice(&b64_decode(&token[..first])?).ok()?;
    let payload: Value = serde_json::from_slice(&b64_decode(&token[first + 1..second])?).ok()?;
    if !header.is_object() || !payload.is_object() {
        return None;
    }
    Some(JwtParts {
        header,
        payload,
        signing_input,
        signature,
    })
}

fn der_length(len: usize) -> Vec<u8> {
    if len < 128 {
        vec![len as u8]
    } else if len < 256 {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, len as u8]
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(der_length(content.len()));
    out.extend_from_slice(content);
    out
}

fn der_positive_integer(bytes: &[u8]) -> Option<Vec<u8>> {
    let first = bytes.iter().position(|byte| *byte != 0)?;
    let mut trimmed = bytes[first..].to_vec();
    if trimmed[0] & 0x80 != 0 {
        trimmed.insert(0, 0);
    }
    Some(der_tlv(0x02, &trimmed))
}

fn rsa_spki_from_jwk(jwk: &Value) -> Option<Vec<u8>> {
    let n = b64_decode(jwk.get("n")?.as_str()?)?;
    let e = b64_decode(jwk.get("e")?.as_str()?)?;
    if n.len() < 256 || n.len() > 1024 || e.is_empty() || e.len() > 8 {
        return None;
    }
    let mut rsa_key = der_positive_integer(&n)?;
    rsa_key.extend(der_positive_integer(&e)?);
    // ring's RSA_PKCS1_* verifier expects a DER-encoded PKCS#1 RSAPublicKey.
    Some(der_tlv(0x30, &rsa_key))
}

fn verify_jwk(jwk: &Value, alg: &str, signing_input: &[u8], signature: &[u8]) -> bool {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
    let kty = jwk.get("kty").and_then(Value::as_str).unwrap_or("");
    match alg {
        "RS256" if kty == "RSA" => {
            let Some(spki) = rsa_spki_from_jwk(jwk) else { return false };
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &spki)
                .verify(signing_input, signature)
                .is_ok()
        }
        "ES256" if kty == "EC" && jwk.get("crv").and_then(Value::as_str) == Some("P-256") => {
            let (Some(x), Some(y)) = (
                jwk.get("x").and_then(Value::as_str).and_then(b64_decode),
                jwk.get("y").and_then(Value::as_str).and_then(b64_decode),
            ) else {
                return false;
            };
            if x.len() != 32 || y.len() != 32 || signature.len() != 64 {
                return false;
            }
            let mut point = Vec::with_capacity(65);
            point.push(0x04);
            point.extend(x);
            point.extend(y);
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point)
                .verify(signing_input, signature)
                .is_ok()
        }
        _ => false,
    }
}

fn verify_signature(header: &Value, jwks: &Value, signing_input: &[u8], signature: &[u8]) -> bool {
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    if !matches!(alg, "RS256" | "ES256") {
        return false;
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let Some(keys) = jwks.get("keys").and_then(Value::as_array) else {
        return false;
    };
    keys.iter()
        .filter(|key| key.get("use").and_then(Value::as_str).is_none_or(|u| u == "sig"))
        .filter(|key| key.get("alg").and_then(Value::as_str).is_none_or(|a| a == alg))
        .filter(|key| match kid {
            Some(kid) => key.get("kid").and_then(Value::as_str) == Some(kid),
            None => true,
        })
        .any(|key| verify_jwk(key, alg, signing_input, signature))
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// Verify an ID token's signature and claims.
pub fn verify_id_token(
    token: &str,
    jwks: &Value,
    config: &OidcConfig,
    expected_issuer: &str,
    expected_nonce: &str,
    now: f64,
) -> Result<Claims, String> {
    let parts = split_jwt(token).ok_or_else(|| "The identity token is malformed.".to_string())?;
    if !verify_signature(&parts.header, jwks, parts.signing_input.as_bytes(), &parts.signature) {
        return Err("The identity token signature could not be verified.".into());
    }
    let payload = &parts.payload;
    let issuer = payload.get("iss").and_then(Value::as_str).unwrap_or("");
    if issuer != expected_issuer {
        return Err("The identity token issuer did not match the identity provider.".into());
    }
    let audience_ok = match payload.get("aud") {
        Some(Value::String(aud)) => aud == &config.client_id,
        Some(Value::Array(auds)) => auds.iter().filter_map(Value::as_str).any(|aud| aud == config.client_id),
        _ => false,
    };
    if !audience_ok {
        return Err("The identity token audience did not match this application.".into());
    }
    if let Some(azp) = payload.get("azp").and_then(Value::as_str) {
        if azp != config.client_id {
            return Err("The identity token was issued for another application.".into());
        }
    }
    let expires = payload
        .get("exp")
        .and_then(Value::as_f64)
        .ok_or_else(|| "The identity token has no expiry.".to_string())?;
    if expires < now - CLOCK_SKEW_SECONDS {
        return Err("The identity token has expired.".into());
    }
    if let Some(not_before) = payload.get("nbf").and_then(Value::as_f64) {
        if not_before > now + CLOCK_SKEW_SECONDS {
            return Err("The identity token is not valid yet.".into());
        }
    }
    let nonce = payload.get("nonce").and_then(Value::as_str).unwrap_or("");
    if expected_nonce.is_empty() || nonce != expected_nonce {
        return Err("The identity token nonce did not match this sign-in.".into());
    }
    let subject = payload
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|sub| !sub.is_empty() && sub.chars().count() <= 255)
        .ok_or_else(|| "The identity token has no subject.".to_string())?;
    Ok(Claims {
        issuer: issuer.to_string(),
        subject: subject.to_string(),
        email: payload
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        email_verified: truthy(payload.get("email_verified")),
        preferred_username: payload
            .get("preferred_username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        name: payload
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    Denied(String),
    Internal(String),
}

impl LinkError {
    pub fn message(&self) -> &str {
        match self {
            Self::Denied(message) | Self::Internal(message) => message,
        }
    }
}

fn active_user(conn: &Connection, id: i64) -> rusqlite::Result<Option<(String, String)>> {
    conn.query_row(
        "SELECT username, display_name FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
        params![id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn sanitize_username(raw: &str) -> String {
    let trimmed = raw.trim().to_lowercase();
    let source = trimmed.split('@').next().unwrap_or(&trimmed);
    let mut out = String::new();
    for ch in source.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.chars().count() >= 48 {
            break;
        }
    }
    let out = out.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_string();
    if out.len() >= 3 {
        out
    } else if out.is_empty() {
        format!("oidc-{}", &auth::url_token(6).to_lowercase())
    } else {
        format!("oidc-{out}")
    }
}

fn username_exists(conn: &Connection, username: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM gather_user WHERE username=?1 COLLATE NOCASE \
             UNION SELECT 1 FROM local_identity WHERE username=?1 COLLATE NOCASE LIMIT 1",
            params![username],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn unique_username(conn: &Connection, raw: &str) -> rusqlite::Result<String> {
    let base = sanitize_username(raw);
    for attempt in 1..=100 {
        let candidate = if attempt == 1 {
            base.clone()
        } else {
            let suffix = format!("-{attempt}");
            let limit = 48usize.saturating_sub(suffix.len());
            let head: String = base.chars().take(limit).collect();
            format!("{head}{suffix}")
        };
        if !username_exists(conn, &candidate)? {
            return Ok(candidate);
        }
    }
    Ok(format!("oidc-{}", auth::url_token(8).to_lowercase()))
}

fn create_member(conn: &Connection, raw_username: &str, display: &str) -> rusqlite::Result<i64> {
    let username = unique_username(conn, raw_username)?;
    let name: String = if display.trim().is_empty() {
        username.clone()
    } else {
        display.trim().chars().take(120).collect()
    };
    // Provisioned accounts are always ordinary members; IdP claims never
    // change Stories on Hand roles.
    conn.execute(
        "INSERT INTO gather_user(username, display_name, is_admin, can_request) VALUES(?,?,0,1)",
        params![username, name],
    )?;
    Ok(conn.last_insert_rowid())
}

fn link_candidates(
    conn: &Connection,
    names: &[&str],
    identity_table: &'static str,
) -> rusqlite::Result<Vec<i64>> {
    debug_assert!(matches!(identity_table, "oidc_identity" | "proxy_identity"));
    let mut ids = BTreeSet::new();
    let has_local: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='local_identity')",
        [],
        |row| row.get(0),
    )?;
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let sql = if has_local {
            "SELECT user_id FROM local_identity WHERE username=?1 COLLATE NOCASE \
             UNION SELECT id FROM gather_user WHERE username=?1 COLLATE NOCASE \
             AND disabled=0 AND merged_into IS NULL"
        } else {
            "SELECT id FROM gather_user WHERE username=?1 COLLATE NOCASE \
             AND disabled=0 AND merged_into IS NULL"
        };
        let mut statement = conn.prepare(sql)?;
        let rows = statement.query_map(params![name], |row| row.get::<_, i64>(0))?;
        for id in rows {
            ids.insert(id?);
        }
    }
    let mut out = Vec::new();
    for id in ids {
        if active_user(conn, id)?.is_none() {
            continue;
        }
        let query = format!("SELECT 1 FROM {identity_table} WHERE user_id=? LIMIT 1");
        let already: Option<i64> = conn.query_row(&query, params![id], |row| row.get(0)).optional()?;
        if already.is_none() {
            out.push(id);
        }
    }
    Ok(out)
}

fn identity_allowed(config: &OidcConfig, claims: &Claims) -> bool {
    if config.allowed_emails.is_empty() && config.allowed_domains.is_empty() {
        return true;
    }
    let email = claims.email.trim().to_ascii_lowercase();
    let username = claims.preferred_username.trim().to_ascii_lowercase();
    if !config.allowed_emails.is_empty() {
        let email_ok = claims.email_verified && config.allowed_emails.contains(&email);
        let username_ok = config.allowed_emails.contains(&username);
        if email_ok || username_ok {
            return true;
        }
        if config.allowed_domains.is_empty() {
            return false;
        }
    }
    if !config.allowed_domains.is_empty() && claims.email_verified {
        if let Some((_, domain)) = email.split_once('@') {
            return config
                .allowed_domains
                .iter()
                .any(|allowed| domain == allowed || domain.ends_with(&format!(".{allowed}")));
        }
    }
    false
}

/// Resolve an OIDC identity to a Stories on Hand account, linking an existing
/// account or (only when configured) provisioning a new member.
pub fn resolve_oidc_identity(
    db: &Db,
    config: &OidcConfig,
    claims: &Claims,
) -> Result<i64, LinkError> {
    let result = db.write(|conn| {
        ensure_schema(conn)?;
        let linked: Option<i64> = conn
            .query_row(
                "SELECT user_id FROM oidc_identity WHERE issuer=? AND subject=?",
                params![claims.issuer, claims.subject],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = linked {
            if active_user(conn, id)?.is_some() {
                conn.execute(
                    "UPDATE oidc_identity SET email=? WHERE issuer=? AND subject=?",
                    params![claims.email, claims.issuer, claims.subject],
                )?;
                return Ok(Ok(id));
            }
            return Ok(Err(LinkError::Denied(
                "This Stories on Hand account is disabled.".into(),
            )));
        }
        if !identity_allowed(config, claims) {
            return Ok(Err(LinkError::Denied(
                "This identity is not allowed to sign in to this server.".into(),
            )));
        }
        let candidates = link_candidates(
            conn,
            &[&claims.preferred_username, &claims.email],
            "oidc_identity",
        )?;
        let user_id = if candidates.len() == 1 {
            let id = candidates[0];
            conn.execute(
                "INSERT INTO oidc_identity(issuer, subject, user_id, email, created_at) VALUES(?,?,?,?,?)",
                params![claims.issuer, claims.subject, id, claims.email, now_secs()],
            )?;
            id
        } else if candidates.len() > 1 {
            return Ok(Err(LinkError::Denied(
                "This identity matches more than one account. Ask an administrator to review it.".into(),
            )));
        } else if config.auto_create {
            let raw = if !claims.preferred_username.is_empty() {
                claims.preferred_username.as_str()
            } else if !claims.email.is_empty() {
                claims.email.as_str()
            } else {
                claims.subject.as_str()
            };
            let display = if !claims.name.is_empty() {
                claims.name.as_str()
            } else {
                raw
            };
            let id = create_member(conn, raw, display)?;
            conn.execute(
                "INSERT INTO oidc_identity(issuer, subject, user_id, email, created_at) VALUES(?,?,?,?,?)",
                params![claims.issuer, claims.subject, id, claims.email, now_secs()],
            )?;
            id
        } else {
            return Ok(Err(LinkError::Denied(
                "This sign-in is not linked to a Stories on Hand account.".into(),
            )));
        };
        Ok(Ok(user_id))
    });
    match result {
        Ok(Ok(id)) => Ok(id),
        Ok(Err(error)) => Err(error),
        Err(error) => Err(LinkError::Internal(error.to_string())),
    }
}

fn valid_proxy_identity(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '+' | '-'))
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Resolve a trusted reverse-proxy header identity to a member account.
/// Returns `None` for unknown identities unless auto-creation is enabled.
pub fn resolve_proxy_identity(
    db: &Db,
    value: &str,
    auto_create: bool,
) -> Result<Option<i64>, String> {
    let Some(identity) = valid_proxy_identity(value) else {
        return Ok(None);
    };
    let result = db.write(|conn| {
        ensure_schema(conn)?;
        let linked: Option<i64> = conn
            .query_row(
                "SELECT user_id FROM proxy_identity WHERE identity=?",
                params![identity],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = linked {
            return Ok(if active_user(conn, id)?.is_some() { Some(id) } else { None });
        }
        let candidates = link_candidates(conn, &[&identity], "proxy_identity")?;
        if candidates.len() == 1 {
            let id = candidates[0];
            conn.execute(
                "INSERT INTO proxy_identity(identity, user_id, created_at) VALUES(?,?,?)",
                params![identity, id, now_secs()],
            )?;
            return Ok(Some(id));
        }
        if candidates.is_empty() && auto_create {
            let id = create_member(conn, &identity, &identity)?;
            conn.execute(
                "INSERT INTO proxy_identity(identity, user_id, created_at) VALUES(?,?,?)",
                params![identity, id, now_secs()],
            )?;
            return Ok(Some(id));
        }
        Ok(None)
    });
    result.map_err(|error| error.to_string())
}

/// Record an audit event without failing the sign-in when the table is absent.
pub fn audit_link(db: &Db, actor: Option<i64>, event: &str, details: Value) {
    let _ = db.write(|conn| {
        if auth::has_table(conn, "account_audit")? {
            let _ = conn.execute(
                "INSERT INTO account_audit(actor_id,event,details,created_at) VALUES(?,?,?,datetime('now'))",
                params![actor, event, details.to_string()],
            );
        }
        Ok(())
    });
}


#[cfg(test)]
mod tests {
    use super::*;

    const RS256_JWKS: &str = r#"{"keys":[{"kty":"RSA","use":"sig","alg":"RS256","kid":"rsa-key","n":"nOTHmyY8BhtcpSw9NhfrtBABnD_cT5CrhwVExWeTEaxvW3xvu7mQIAx0Ybw9O5r66JmPIgmy6dmdiANSoLYuQyeggXIpkwfqE-Kr-uhi0eNGiJ300YxCHc7nrKfsklLpOEUCD0sPY-4HRVPvlBihDNf6Bg5NHZ7JUIveOz4ebAM_9QQXKJhIZKXJF9EFS5yZ6Is8w00P29Riz-adTxrdAWXp7fZA0oxSGIH2BMfay2R6Rkgi68CCriPO9kGkvcRZaxu4ygcPl2mhqOVwr_6SFnox1LPDt3r2VtMCEzfZnR0ves878VuXlJ5lefRnSlL0EFGKJEkr0P3Qy2RPaiGcYw","e":"AQAB"}]}"#;
    const RS256_TOKEN: &str = r#"eyJhbGciOiJSUzI1NiIsImtpZCI6InJzYS1rZXkiLCJ0eXAiOiJKV1QifQ.eyJpc3MiOiJodHRwczovL2lzc3Vlci5leGFtcGxlLnRlc3QiLCJhdWQiOiJyczI1Ni1jbGllbnQiLCJzdWIiOiJyczI1Ni1zdWIiLCJub25jZSI6InJzMjU2LW5vbmNlIiwiZXhwIjoyMDAwMDAwMDAwLCJpYXQiOjE2OTk5OTk5OTksImVtYWlsIjoicnNAZXhhbXBsZS50ZXN0IiwiZW1haWxfdmVyaWZpZWQiOnRydWUsInByZWZlcnJlZF91c2VybmFtZSI6InJzdXNlciIsIm5hbWUiOiJSUyBVc2VyIn0.fyaNf5yNQQQk_Eryi5GFQi0MIczwXNiHVYkh5k7ZqSuPMp1R5gkev1DZJd1VuGvJ1ZDx2gXX9TbsjnyYkhrsB78CDcHrABz1MB-EFmTIbXHvgPevitxf1c4rvjVzngxaDIduIkmpihMHhXZm5xjzSLnO8a8-Rhq3m_PLGq2IpZ0NYVTxCtFf5s7bNLi_Qe_foUgEM2Lk8i8iEQ53op5HkcdjNaDGapt6T91aLEVXpd9OQGrYtdHNalWMKZMWzNBoDUc8qbyQkyfBi7ANL20gnWqLj1D_yiEceEeHp0S_iHCNRzD23AAu7Lo2NxSpeaE951vu2zO3tl9jFO0g1LpMfQ"#;

    #[test]
    fn verifies_rs256_id_token_against_jwk() {
        let config = OidcConfig {
            enabled: true,
            client_id: "rs256-client".into(),
            ..OidcConfig::default()
        };
        let jwks: Value = serde_json::from_str(RS256_JWKS).unwrap();
        let claims = verify_id_token(
            RS256_TOKEN,
            &jwks,
            &config,
            "https://issuer.example.test",
            "rs256-nonce",
            1_700_000_000.0,
        )
        .expect("valid RS256 token");
        assert_eq!(claims.subject, "rs256-sub");
        assert_eq!(claims.email, "rs@example.test");
        assert!(claims.email_verified);
        assert_eq!(claims.preferred_username, "rsuser");
    }

    #[test]
    fn rejects_wrong_nonce_issuer_audience_and_tampering() {
        let config = OidcConfig {
            enabled: true,
            client_id: "rs256-client".into(),
            ..OidcConfig::default()
        };
        let jwks: Value = serde_json::from_str(RS256_JWKS).unwrap();
        assert!(verify_id_token(RS256_TOKEN, &jwks, &config, "https://issuer.example.test", "other", 1_700_000_000.0).is_err());
        assert!(verify_id_token(RS256_TOKEN, &jwks, &config, "https://other.example.test", "rs256-nonce", 1_700_000_000.0).is_err());
        let other_aud = OidcConfig { client_id: "other-client".into(), ..config.clone() };
        assert!(verify_id_token(RS256_TOKEN, &jwks, &other_aud, "https://issuer.example.test", "rs256-nonce", 1_700_000_000.0).is_err());
        assert!(verify_id_token(RS256_TOKEN, &jwks, &config, "https://issuer.example.test", "rs256-nonce", 2_100_000_000.0).is_err());
        let mut tampered = RS256_TOKEN.to_string();
        let index = tampered.len() - 5;
        let replacement = if tampered.as_bytes()[index] == b'A' { 'B' } else { 'A' };
        tampered.replace_range(index..index + 1, &replacement.to_string());
        assert!(verify_id_token(&tampered, &jwks, &config, "https://issuer.example.test", "rs256-nonce", 1_700_000_000.0).is_err());
    }

    #[test]
    fn pkce_challenge_matches_rfc_vector() {
        // RFC 7636 Appendix B test vector.
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn proxy_allowlist_requires_enabled_and_matching_peer() {
        let enabled = ProxyAuthConfig {
            enabled: true,
            header: "Remote-User".into(),
            auto_create: false,
            trusted_proxies: vec!["127.0.0.0/8".into()],
        };
        assert!(proxy_peer_allowed(&enabled, Some("127.0.0.1".parse().unwrap())));
        assert!(!proxy_peer_allowed(&enabled, Some("203.0.113.9".parse().unwrap())));
        assert!(!proxy_peer_allowed(&enabled, None));
        let disabled = ProxyAuthConfig { enabled: false, ..enabled.clone() };
        assert!(!proxy_peer_allowed(&disabled, Some("127.0.0.1".parse().unwrap())));
        let no_list = ProxyAuthConfig { trusted_proxies: vec![], ..enabled };
        assert!(!proxy_peer_allowed(&no_list, Some("127.0.0.1".parse().unwrap())));
    }
}
