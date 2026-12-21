//! Encrypted owner-bound Web Push subscription storage.
//!
//! This module validates subscriptions, creates/stores the VAPID P-256 key and
//! builds the privacy-preserving payload. RFC 8291 payload encryption and HTTP
//! delivery intentionally remain behind [`PushTransport`]; the core does not
//! implement the Web Push record encryption protocol.

use crate::crypto::{Store, StoreCipher};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::{PublicKey, SecretKey};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Debug, thiserror::Error)]
pub enum WebPushError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("transport error: {0}")]
    Transport(String),
}
impl WebPushError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Storage(_) => 500,
            Self::Transport(_) => 502,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PushSubscription {
    pub endpoint: String,
    pub keys: PushKeys,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row {
    owner: i64,
    name: String,
    subscription: PushSubscription,
    enabled: bool,
    created: f64,
    revision: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct State {
    #[serde(rename = "privateKey", skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    #[serde(rename = "publicKey", skip_serializing_if = "Option::is_none")]
    public_key: Option<String>,
    subscriptions: std::collections::BTreeMap<String, Row>,
}
fn id() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b.iter().map(|v| format!("{v:02x}")).collect()
}
fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn decode(value: &str, size: usize) -> Result<Vec<u8>, WebPushError> {
    if value.is_empty()
        || value.len() > 200
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(WebPushError::Invalid(
            "The browser supplied an invalid push key.".into(),
        ));
    }
    let raw = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| WebPushError::Invalid("The browser supplied an invalid push key.".into()))?;
    if raw.len() != size {
        return Err(WebPushError::Invalid(
            "The browser supplied an invalid push key.".into(),
        ));
    }
    Ok(raw)
}
fn validate(s: &PushSubscription) -> Result<(), WebPushError> {
    if !(20..=4096).contains(&s.endpoint.len())
        || s.endpoint.chars().any(|c| c < '!' || c == '\u{7f}')
    {
        return Err(WebPushError::Invalid(
            "The push endpoint is invalid.".into(),
        ));
    }
    let u = Url::parse(&s.endpoint).map_err(|_| {
        WebPushError::Invalid("Use a supported browser push service over HTTPS.".into())
    })?;
    let host = u.host_str().unwrap_or("");
    let allowed = matches!(
        host,
        "fcm.googleapis.com" | "updates.push.services.mozilla.com" | "web.push.apple.com"
    ) || host.ends_with(".push.services.mozilla.com")
        || host.ends_with(".notify.windows.com")
        || host.ends_with(".wns.windows.com");
    if u.scheme() != "https"
        || !allowed
        || u.port_or_known_default() != Some(443)
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        return Err(WebPushError::Invalid(
            "Use a supported browser push service over HTTPS.".into(),
        ));
    }
    let public = decode(&s.keys.p256dh, 65)?;
    PublicKey::from_sec1_bytes(&public)
        .map_err(|_| WebPushError::Invalid("The browser supplied an invalid public key.".into()))?;
    decode(&s.keys.auth, 16)?;
    Ok(())
}
pub trait PushTransport {
    fn send(
        &self,
        subscription: &PushSubscription,
        vapid_private_key: &str,
        payload: &Value,
    ) -> Result<u16, String>;
}
pub struct BrowserPush {
    path: PathBuf,
    cipher: StoreCipher,
    state: State,
}
impl BrowserPush {
    pub fn load(dir: &Path, secret: &str) -> Result<Self, WebPushError> {
        let path = dir.join("browser-push.enc");
        let cipher = StoreCipher::new(secret, Store::WebPush);
        let state = if path.exists() {
            let token =
                fs::read_to_string(&path).map_err(|e| WebPushError::Storage(e.to_string()))?;
            let bytes = cipher
                .decrypt(&token)
                .map_err(|e| WebPushError::Storage(e.to_string()))?;
            serde_json::from_slice(&bytes).map_err(|e| WebPushError::Storage(e.to_string()))?
        } else {
            State::default()
        };
        Ok(Self {
            path,
            cipher,
            state,
        })
    }
    fn persist(&self) -> Result<(), WebPushError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| WebPushError::Storage(e.to_string()))?
        }
        let pending = self.path.with_extension("pending");
        let token = self.cipher.encrypt(
            &serde_json::to_vec(&self.state).map_err(|e| WebPushError::Storage(e.to_string()))?,
        );
        fs::write(&pending, token).map_err(|e| WebPushError::Storage(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&pending, fs::Permissions::from_mode(0o600))
                .map_err(|e| WebPushError::Storage(e.to_string()))?;
        }
        fs::rename(pending, &self.path).map_err(|e| WebPushError::Storage(e.to_string()))
    }
    pub fn public_key(&mut self) -> Result<String, WebPushError> {
        if self.state.private_key.is_none() {
            let key = SecretKey::random(&mut OsRng);
            self.state.private_key = Some(URL_SAFE_NO_PAD.encode(key.to_bytes()));
            self.state.public_key = Some(URL_SAFE_NO_PAD.encode(key.public_key().to_sec1_bytes()));
            self.persist()?
        }
        Ok(self.state.public_key.clone().unwrap())
    }
    pub fn describe(&mut self, owner: i64) -> Result<Value, WebPushError> {
        let public = self.public_key()?;
        let subscriptions = self
            .state
            .subscriptions
            .iter()
            .filter(|(_, r)| r.owner == owner)
            .map(|(id, r)| json!({"id":id,"name":r.name,"enabled":r.enabled}))
            .collect::<Vec<_>>();
        Ok(
            json!({"publicKey":public,"subscriptions":subscriptions,"privateTitles":false,"message":"Browser notifications contain a generic update. Open the signed-in inbox for private details."}),
        )
    }
    pub fn save(
        &mut self,
        owner: i64,
        name: &str,
        subscription: PushSubscription,
    ) -> Result<String, WebPushError> {
        validate(&subscription)?;
        if name.trim().is_empty()
            || name.trim().chars().count() > 80
            || name.chars().any(|c| c < ' ')
        {
            return Err(WebPushError::Invalid(
                "Use a short name for this browser.".into(),
            ));
        }
        self.public_key()?;
        let existing = self
            .state
            .subscriptions
            .iter()
            .find(|(_, r)| r.subscription.endpoint == subscription.endpoint)
            .map(|(k, r)| (k.clone(), r.owner));
        if let Some((_, other)) = &existing {
            if *other != owner {
                return Err(WebPushError::Forbidden("This browser is linked to another account. Disable its subscription before linking another account.".into()));
            }
        }
        if existing.is_none()
            && (self
                .state
                .subscriptions
                .values()
                .filter(|r| r.owner == owner)
                .count()
                >= 5
                || self.state.subscriptions.len() >= 2000)
        {
            return Err(WebPushError::Invalid(
                "Remove an old browser before adding another.".into(),
            ));
        }
        let identity = existing.map(|x| x.0).unwrap_or_else(id);
        self.state.subscriptions.insert(
            identity.clone(),
            Row {
                owner,
                name: name.trim().into(),
                subscription,
                enabled: true,
                created: now(),
                revision: id(),
            },
        );
        self.persist()?;
        Ok(identity)
    }
    pub fn remove(&mut self, owner: i64, identity: &str) -> Result<(), WebPushError> {
        if let Some(row) = self.state.subscriptions.get(identity) {
            if row.owner != owner {
                return Err(WebPushError::Forbidden(
                    "This browser subscription belongs to another account.".into(),
                ));
            }
        }
        self.state.subscriptions.remove(identity);
        self.persist()
    }
    pub fn enabled(&self) -> bool {
        self.state.subscriptions.values().any(|r| r.enabled)
    }
    /// Enabled subscriptions for the background delivery worker. Secret key
    /// material and endpoint details remain encapsulated in `deliver`.
    pub fn delivery_subscriptions(&self) -> Vec<(String, i64, String)> {
        self.state
            .subscriptions
            .iter()
            .filter(|(_, row)| row.enabled)
            .map(|(identity, row)| (identity.clone(), row.owner, row.revision.clone()))
            .collect()
    }
    pub fn payload(&self) -> Value {
        json!({"title":"Stories on Hand","body":"You have a new private update.","url":"/notifications"})
    }
    pub fn deliver<T: PushTransport>(
        &self,
        identity: &str,
        transport: &T,
    ) -> Result<(), WebPushError> {
        let row = self
            .state
            .subscriptions
            .get(identity)
            .ok_or_else(|| WebPushError::Invalid("Choose a browser subscription.".into()))?;
        validate(&row.subscription)?;
        let status = transport
            .send(
                &row.subscription,
                self.state.private_key.as_deref().unwrap_or(""),
                &self.payload(),
            )
            .map_err(WebPushError::Transport)?;
        if !matches!(status, 200 | 201 | 202 | 204) {
            return Err(WebPushError::Transport(
                "Push delivery was not accepted.".into(),
            ));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unapproved_endpoint() {
        let s = PushSubscription {
            endpoint: "https://example.com/push/capability".into(),
            keys: PushKeys { p256dh: "x".into(), auth: "x".into() },
        };
        assert_eq!(validate(&s).unwrap_err().status(), 400)
    }
    #[test]
    fn key_persists_encrypted() {
        let d = tempfile::tempdir().unwrap();
        let mut p = BrowserPush::load(d.path(), "s").unwrap();
        let k = p.public_key().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(k).unwrap().len(), 65);
        assert!(
            !fs::read_to_string(d.path().join("browser-push.enc"))
                .unwrap()
                .contains("privateKey")
        );
    }
}
