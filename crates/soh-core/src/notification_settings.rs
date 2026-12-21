//! Encrypted notification preferences and delivery request routing.
//! Network I/O is injected through [`Transport`], combining the Python
//! `notification_settings.py` and `notification_delivery.py` responsibilities.

use crate::{
    crypto::{Store, StoreCipher},
    notifications::CATEGORIES,
};
use rand::{RngCore, rngs::OsRng};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Clone, Copy, Debug)]
pub struct Principal {
    pub id: i64,
    pub is_admin: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeliveryRequest {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub json: Option<Value>,
    pub form: Option<BTreeMap<String, String>>,
}
pub trait Transport {
    fn send(&self, request: &DeliveryRequest) -> Result<u16, String>;
}
#[derive(Debug, thiserror::Error)]
pub enum NotificationSettingsError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("delivery uncertain: {0}")]
    Uncertain(String),
    #[error("delivery rejected (retry={retry})")]
    Rejected { retry: bool },
}
impl NotificationSettingsError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Storage(_) => 500,
            Self::Uncertain(_) | Self::Rejected { .. } => 502,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct State {
    channels: BTreeMap<String, Value>,
    servers: BTreeMap<String, Value>,
    smtp: Value,
}
type Field = (&'static str, &'static str, bool, bool);
fn fields(kind: &str) -> Option<&'static [Field]> {
    Some(match kind {
        "email" => &[("address", "Email address", false, false)],
        "discord" => &[("url", "Discord webhook URL", true, false)],
        "slack" => &[("url", "Slack webhook URL", true, false)],
        "telegram" => &[
            ("token", "Bot token", true, false),
            ("chat_id", "Chat ID", true, false),
        ],
        "pushover" => &[
            ("token", "Application token", true, false),
            ("recipient", "User key", true, false),
        ],
        "pushbullet" => &[("token", "Access token", true, false)],
        "ntfy" => &[
            ("serverId", "Server", false, false),
            ("topic", "Topic", true, false),
            ("token", "Access token", true, true),
        ],
        "gotify" => &[
            ("serverId", "Server", false, false),
            ("token", "Application token", true, false),
        ],
        "webhook" => &[
            ("url", "HTTPS webhook URL", true, false),
            ("token", "Bearer token", true, true),
        ],
        _ => return None,
    })
}
fn label(k: &str) -> &str {
    match k {
        "email" => "Email",
        "discord" => "Discord",
        "slack" => "Slack",
        "telegram" => "Telegram",
        "pushover" => "Pushover",
        "pushbullet" => "Pushbullet",
        "ntfy" => "ntfy",
        "gotify" => "Gotify",
        "webhook" => "Webhook",
        _ => "Notification",
    }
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
fn https(value: &str) -> Result<String, NotificationSettingsError> {
    if !(8..=2000).contains(&value.len()) || value.chars().any(|c| c < '!' || c == '\u{7f}') {
        return Err(NotificationSettingsError::Invalid(
            "Enter a complete HTTPS address.".into(),
        ));
    }
    let u = Url::parse(value).map_err(|_| {
        NotificationSettingsError::Invalid(
            "Use HTTPS without embedded credentials or fragments.".into(),
        )
    })?;
    if u.scheme() != "https"
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        return Err(NotificationSettingsError::Invalid(
            "Use HTTPS without embedded credentials or fragments.".into(),
        ));
    }
    Ok(value.trim_end_matches('/').into())
}
pub struct NotificationSettings {
    path: PathBuf,
    cipher: StoreCipher,
    state: State,
}
impl NotificationSettings {
    pub fn load(dir: &Path, secret: &str) -> Result<Self, NotificationSettingsError> {
        let path = dir.join("notifications.enc");
        let cipher = StoreCipher::new(secret, Store::Notifications);
        let state = if path.exists() {
            let token = fs::read_to_string(&path)
                .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?;
            let bytes = cipher
                .decrypt(&token)
                .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?;
            serde_json::from_slice(&bytes)
                .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?
        } else {
            State {
                smtp: json!({}),
                ..Default::default()
            }
        };
        Ok(Self {
            path,
            cipher,
            state,
        })
    }
    fn persist(&self) -> Result<(), NotificationSettingsError> {
        if let Some(p) = self.path.parent() {
            fs::create_dir_all(p).map_err(|e| NotificationSettingsError::Storage(e.to_string()))?
        }
        let pending = self.path.with_extension("pending");
        let data = serde_json::to_vec(&self.state)
            .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?;
        fs::write(&pending, self.cipher.encrypt(&data))
            .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&pending, fs::Permissions::from_mode(0o600))
                .map_err(|e| NotificationSettingsError::Storage(e.to_string()))?
        }
        fs::rename(pending, &self.path)
            .map_err(|e| NotificationSettingsError::Storage(e.to_string()))
    }
    pub fn describe(&self, p: &Principal, admin: bool) -> Result<Value, NotificationSettingsError> {
        if admin && !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage notification servers.".into(),
            ));
        }
        let owner = if admin { 0 } else { p.id };
        let mut channels = vec![];
        for (identity, v) in &self.state.channels {
            if v["owner"].as_i64() != Some(owner) {
                continue;
            }
            let kind = v["kind"].as_str().unwrap();
            let fs=fields(kind).unwrap().iter().map(|(key,label,secret,optional)|json!({"key":key,"label":label,"secret":secret,"optional":optional,"value":if *secret{""}else{v[*key].as_str().unwrap_or("")},"configured":v[*key].as_str().is_some_and(|x|!x.is_empty())})).collect::<Vec<_>>();
            channels.push(json!({"id":identity,"kind":kind,"name":v["name"],"enabled":v["enabled"],"events":v["events"],"verified":if kind=="email"{v["verified"].clone()}else{json!(true)},"fields":fs}))
        }
        let mut servers = vec![json!({"id":"ntfy-public","kind":"ntfy","name":"ntfy.sh"})];
        for (identity, v) in &self.state.servers {
            let mut row = json!({"id":identity,"kind":v["kind"],"name":v["name"]});
            if admin {
                row["url"] = v["url"].clone()
            }
            servers.push(row)
        }
        let mut kinds = serde_json::Map::new();
        for kind in [
            "email",
            "discord",
            "slack",
            "telegram",
            "pushover",
            "pushbullet",
            "ntfy",
            "gotify",
            "webhook",
        ] {
            if kind == "webhook" && !p.is_admin {
                continue;
            }
            kinds.insert(kind.into(),json!({"name":label(kind),"fields":fields(kind).unwrap().iter().map(|(k,l,s,o)|json!({"key":k,"label":l,"secret":s,"optional":o})).collect::<Vec<_>>() }));
        }
        let mut result = json!({"channels":channels,"servers":servers,"kinds":kinds,"categories":CATEGORIES,"emailAvailable":self.state.smtp["host"].as_str().is_some_and(|x|!x.is_empty())});
        if admin {
            let mut smtp = self.state.smtp.clone();
            if let Some(o) = smtp.as_object_mut() {
                let configured = o
                    .get("password")
                    .and_then(Value::as_str)
                    .is_some_and(|x| !x.is_empty());
                o.insert("password".into(), json!(""));
                o.insert("passwordConfigured".into(), json!(configured));
            }
            result["smtp"] = smtp
        }
        Ok(result)
    }
    pub fn save_channel(
        &mut self,
        p: &Principal,
        body: &Value,
        admin: bool,
    ) -> Result<String, NotificationSettingsError> {
        if admin && !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage notification channels.".into(),
            ));
        }
        let obj = body.as_object().ok_or_else(|| {
            NotificationSettingsError::Invalid("Check the notification channel fields.".into())
        })?;
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "id" | "kind" | "name" | "enabled" | "events" | "fields"
            )
        }) {
            return Err(NotificationSettingsError::Invalid(
                "Check the notification channel fields.".into(),
            ));
        }
        let owner = if admin { 0 } else { p.id };
        let identity = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(id);
        if identity.len() != 32
            || !identity
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(NotificationSettingsError::Invalid(
                "Choose a channel identifier.".into(),
            ));
        }
        let kind = obj.get("kind").and_then(Value::as_str).ok_or_else(|| {
            NotificationSettingsError::Invalid("Choose a supported notification channel.".into())
        })?;
        let definitions = fields(kind).ok_or_else(|| {
            NotificationSettingsError::Invalid("Choose a supported notification channel.".into())
        })?;
        if kind == "webhook" && !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Custom webhooks require administrator access.".into(),
            ));
        }
        let input = obj
            .get("fields")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                NotificationSettingsError::Invalid(
                    "Choose a supported notification channel.".into(),
                )
            })?;
        if input.keys().any(|k| !definitions.iter().any(|x| x.0 == k)) {
            return Err(NotificationSettingsError::Invalid(
                "Choose a supported notification channel.".into(),
            ));
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_else(|| label(kind));
        let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let events = obj.get("events").and_then(Value::as_array).ok_or_else(|| {
            NotificationSettingsError::Invalid(
                "Choose a channel name, events and enabled state.".into(),
            )
        })?;
        if name.trim().is_empty()
            || name.trim().chars().count() > 80
            || events
                .iter()
                .any(|e| !CATEGORIES.contains(&e.as_str().unwrap_or("")))
        {
            return Err(NotificationSettingsError::Invalid(
                "Choose a channel name, events and enabled state.".into(),
            ));
        }
        let old = self.state.channels.get(&identity).cloned();
        if let Some(v) = &old {
            if v["owner"] != owner || v["kind"] != kind {
                return Err(NotificationSettingsError::Forbidden(
                    "This channel belongs to a different scope.".into(),
                ));
            }
        } else if self
            .state
            .channels
            .values()
            .filter(|v| v["owner"] == owner)
            .count()
            >= 12
        {
            return Err(NotificationSettingsError::Invalid(
                "Use at most twelve channels.".into(),
            ));
        }
        let mut value = json!({"owner":owner,"kind":kind,"name":name.trim(),"enabled":enabled,"events":events,"revision":id(),"created":now()});
        for (key, _, secret, optional) in definitions {
            let mut text = input
                .get(*key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if text.is_empty() && (*secret || !input.contains_key(*key)) {
                if let Some(v) = &old {
                    text = v[*key].as_str().unwrap_or("").into()
                }
            }
            if text.len() > 2000
                || text.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
                || (!*optional && text.is_empty())
            {
                return Err(NotificationSettingsError::Invalid(
                    "Complete the required channel fields.".into(),
                ));
            }
            value[*key] = json!(text.trim())
        }
        if matches!(kind, "discord" | "slack" | "webhook") {
            let clean = https(value["url"].as_str().unwrap())?;
            let u = Url::parse(&clean).unwrap();
            if kind == "discord"
                && (!matches!(u.host_str(), Some("discord.com" | "discordapp.com"))
                    || !u.path().contains("/webhooks/"))
            {
                return Err(NotificationSettingsError::Invalid(
                    "Use a Discord incoming webhook URL.".into(),
                ));
            }
            if kind == "slack"
                && (u.host_str() != Some("hooks.slack.com") || !u.path().starts_with("/services/"))
            {
                return Err(NotificationSettingsError::Invalid(
                    "Use a Slack incoming webhook URL.".into(),
                ));
            }
            value["url"] = json!(clean)
        }
        if kind == "email" {
            let address = value["address"].as_str().unwrap();
            if !Regex::new(r"^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$")
                .unwrap()
                .is_match(address)
                || address.len() > 254
            {
                return Err(NotificationSettingsError::Invalid(
                    "Enter a valid email address.".into(),
                ));
            }
            let verified = old
                .as_ref()
                .is_some_and(|v| v["verified"] == true && v["address"] == address);
            value["verified"] = json!(verified);
            if enabled && !verified {
                return Err(NotificationSettingsError::Invalid(
                    "Verify this email address before enabling delivery.".into(),
                ));
            }
        }
        if matches!(kind, "ntfy" | "gotify") {
            self.server(&value)?;
        }
        if kind == "ntfy"
            && !Regex::new(r"^[A-Za-z0-9_-]{1,128}$")
                .unwrap()
                .is_match(value["topic"].as_str().unwrap())
        {
            return Err(NotificationSettingsError::Invalid(
                "Use a topic made of letters, numbers, underscores or hyphens.".into(),
            ));
        }
        self.state.channels.insert(identity.clone(), value);
        self.persist()?;
        Ok(identity)
    }
    fn server(&self, ch: &Value) -> Result<Value, NotificationSettingsError> {
        let sid = ch["serverId"].as_str().unwrap_or("");
        if sid == "ntfy-public" && ch["kind"] == "ntfy" {
            return Ok(json!({"kind":"ntfy","url":"https://ntfy.sh"}));
        }
        self.state
            .servers
            .get(sid)
            .filter(|s| s["kind"] == ch["kind"])
            .cloned()
            .ok_or_else(|| {
                NotificationSettingsError::Invalid(
                    "Choose an administrator-approved notification server.".into(),
                )
            })
    }
    pub fn save_server(
        &mut self,
        p: &Principal,
        kind: &str,
        name: &str,
        url: &str,
    ) -> Result<String, NotificationSettingsError> {
        if !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage notification servers.".into(),
            ));
        }
        if !matches!(kind, "ntfy" | "gotify")
            || name.trim().is_empty()
            || name.len() > 80
            || self.state.servers.len() >= 12
        {
            return Err(NotificationSettingsError::Invalid(
                "Choose ntfy or Gotify and name the server.".into(),
            ));
        }
        let clean = https(url)?;
        if Url::parse(&clean).unwrap().query().is_some() {
            return Err(NotificationSettingsError::Invalid(
                "Use a server address without query credentials.".into(),
            ));
        }
        let identity = id();
        self.state.servers.insert(
            identity.clone(),
            json!({"kind":kind,"name":name.trim(),"url":clean}),
        );
        self.persist()?;
        Ok(identity)
    }
    pub fn save_smtp(
        &mut self,
        p: &Principal,
        body: &Value,
    ) -> Result<(), NotificationSettingsError> {
        if !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage the email server.".into(),
            ));
        }
        let value = body.as_object().ok_or_else(|| {
            NotificationSettingsError::Invalid("Check the email server fields.".into())
        })?;
        if value.keys().any(|key| {
            !matches!(
                key.as_str(),
                "host" | "port" | "mode" | "username" | "password" | "from_address"
            )
        }) {
            return Err(NotificationSettingsError::Invalid(
                "Check the email server fields.".into(),
            ));
        }
        let host = value.get("host").and_then(Value::as_str).unwrap_or("");
        let port = value.get("port").and_then(Value::as_i64).unwrap_or(0);
        let mode = value.get("mode").and_then(Value::as_str).unwrap_or("");
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            || !(1..=65535).contains(&port)
            || !matches!(mode, "starttls" | "tls")
        {
            return Err(NotificationSettingsError::Invalid(
                "Enter a mail host, port and encrypted connection type.".into(),
            ));
        }
        let field = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
        if ["username", "password", "from_address"].iter().any(|key| {
            let text = field(key);
            text.len() > 2000 || text.contains(['\r', '\n', '\0'])
        }) {
            return Err(NotificationSettingsError::Invalid(
                "An email field is invalid.".into(),
            ));
        }
        let from = field("from_address");
        if !Regex::new(r"^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$")
            .unwrap()
            .is_match(from)
        {
            return Err(NotificationSettingsError::Invalid(
                "Enter the From email address.".into(),
            ));
        }
        let mut saved = body.clone();
        let same = ["host", "port", "mode", "username"]
            .iter()
            .all(|key| saved.get(key) == self.state.smtp.get(key));
        if field("password").is_empty()
            && self
                .state
                .smtp
                .get("password")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
        {
            if !same {
                return Err(NotificationSettingsError::Invalid(
                    "Enter the password again when changing the mail connection.".into(),
                ));
            }
            saved["password"] = self.state.smtp["password"].clone();
        }
        if field("username").is_empty() == false
            && saved
                .get("password")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            return Err(NotificationSettingsError::Invalid(
                "Enter the mail account password.".into(),
            ));
        }
        self.state.smtp = saved;
        self.persist()
    }

    pub fn smtp(&self) -> Value {
        self.state.smtp.clone()
    }

    /// Return delivery-ready channels. This is intentionally not exposed by
    /// HTTP; background dispatch needs the encrypted fields and revisions.
    pub fn delivery_channels(&self) -> Vec<(String, Value)> {
        self.state
            .channels
            .iter()
            .map(|(id, channel)| (id.clone(), channel.clone()))
            .collect()
    }

    pub fn channel(&self, identity: &str, owner: i64) -> Result<Value, NotificationSettingsError> {
        self.state
            .channels
            .get(identity)
            .filter(|v| v["owner"] == owner)
            .cloned()
            .ok_or_else(|| {
                NotificationSettingsError::Forbidden("Choose your own notification channel.".into())
            })
    }

    pub fn verify_email_channel(
        &mut self,
        identity: &str,
        owner: i64,
        address: &str,
    ) -> Result<(), NotificationSettingsError> {
        let channel = self
            .state
            .channels
            .get_mut(identity)
            .filter(|v| v["owner"] == owner && v["kind"] == "email" && v["address"] == address)
            .ok_or_else(|| {
                NotificationSettingsError::Forbidden("Choose your own email channel.".into())
            })?;
        channel["verified"] = json!(true);
        self.persist()
    }

    pub fn delete_server(
        &mut self,
        p: &Principal,
        identity: &str,
    ) -> Result<(), NotificationSettingsError> {
        if !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage notification servers.".into(),
            ));
        }
        if !self.state.servers.contains_key(identity) {
            return Err(NotificationSettingsError::Invalid(
                "Choose a saved server.".into(),
            ));
        }
        if self
            .state
            .channels
            .values()
            .any(|channel| channel["serverId"] == identity)
        {
            return Err(NotificationSettingsError::Invalid(
                "Remove the channels using this server first.".into(),
            ));
        }
        self.state.servers.remove(identity);
        self.persist()
    }

    pub fn delete(
        &mut self,
        p: &Principal,
        identity: &str,
        admin: bool,
    ) -> Result<(), NotificationSettingsError> {
        let owner = if admin { 0 } else { p.id };
        if admin && !p.is_admin {
            return Err(NotificationSettingsError::Forbidden(
                "Only administrators manage notification channels.".into(),
            ));
        }
        if !self
            .state
            .channels
            .get(identity)
            .is_some_and(|v| v["owner"] == owner)
        {
            return Err(NotificationSettingsError::Forbidden(
                "This channel belongs to another account.".into(),
            ));
        }
        self.state.channels.remove(identity);
        self.persist()
    }
    pub fn deliver<T: Transport>(
        &self,
        identity: &str,
        event: &Value,
        base: &str,
        transport: &T,
    ) -> Result<Option<u16>, NotificationSettingsError> {
        self.deliver_inner(identity, event, base, transport, false)
    }
    pub fn test_delivery<T: Transport>(
        &self,
        identity: &str,
        base: &str,
        transport: &T,
    ) -> Result<Option<u16>, NotificationSettingsError> {
        self.deliver_inner(identity, &json!({"id":0,"category":"test","title":"Notifications connected","message":"Your Stories on Hand test message."}), base, transport, true)
    }
    fn deliver_inner<T: Transport>(
        &self,
        identity: &str,
        event: &Value,
        base: &str,
        transport: &T,
        force: bool,
    ) -> Result<Option<u16>, NotificationSettingsError> {
        let ch = self.state.channels.get(identity).ok_or_else(|| {
            NotificationSettingsError::Invalid("Choose a notification channel.".into())
        })?;
        if !force
            && (ch["enabled"] != true
                || !ch["events"]
                    .as_array()
                    .is_some_and(|a| a.contains(&event["category"])))
        {
            return Ok(None);
        }
        let title = format!(
            "Stories on Hand · {}",
            event["title"].as_str().unwrap_or("")
        );
        let text = format!(
            "{}\n{}/requests",
            event["message"].as_str().unwrap_or(""),
            base.trim_end_matches('/')
        );
        let kind = ch["kind"].as_str().unwrap();
        if kind == "email" {
            return Err(NotificationSettingsError::Rejected { retry: false });
        }
        let mut headers = BTreeMap::new();
        #[allow(unused_assignments)]
        let (mut url, mut payload, mut form) = (String::new(), None, None);
        match kind {
            "discord" => {
                url = ch["url"].as_str().unwrap().into();
                payload = Some(
                    json!({"content":format!("{title}\n{text}"),"allowed_mentions":{"parse":[]}}),
                )
            }
            "slack" => {
                url = ch["url"].as_str().unwrap().into();
                payload = Some(
                    json!({"text":format!("{title}\n{text}"),"mrkdwn":false,"link_names":false,"unfurl_links":false,"unfurl_media":false}),
                )
            }
            "webhook" => {
                url = ch["url"].as_str().unwrap().into();
                payload = Some(
                    json!({"eventId":event["id"],"type":event["category"],"title":event["title"],"message":event["message"],"url":format!("{}/requests",base.trim_end_matches('/'))}),
                );
                if let Some(t) = ch["token"].as_str().filter(|x| !x.is_empty()) {
                    headers.insert("Authorization".into(), format!("Bearer {t}"));
                }
            }
            "ntfy" => {
                url = format!("{}/", self.server(ch)?["url"].as_str().unwrap());
                payload = Some(json!({"topic":ch["topic"],"title":title,"message":text}));
                if let Some(t) = ch["token"].as_str().filter(|x| !x.is_empty()) {
                    headers.insert("Authorization".into(), format!("Bearer {t}"));
                }
            }
            "gotify" => {
                url = format!("{}/message", self.server(ch)?["url"].as_str().unwrap());
                headers.insert("X-Gotify-Key".into(), ch["token"].as_str().unwrap().into());
                payload = Some(json!({"title":title,"message":text,"priority":5}))
            }
            "telegram" => {
                url = format!(
                    "https://api.telegram.org/bot{}/sendMessage",
                    ch["token"].as_str().unwrap()
                );
                payload = Some(
                    json!({"chat_id":ch["chat_id"],"text":format!("{title}\n{text}"),"link_preview_options":{"is_disabled":true}}),
                )
            }
            "pushover" => {
                url = "https://api.pushover.net/1/messages.json".into();
                form = Some(BTreeMap::from([
                    ("token".into(), ch["token"].as_str().unwrap().into()),
                    ("user".into(), ch["recipient"].as_str().unwrap().into()),
                    ("title".into(), title.chars().take(250).collect()),
                    ("message".into(), text.chars().take(1000).collect()),
                ]))
            }
            "pushbullet" => {
                url = "https://api.pushbullet.com/v2/pushes".into();
                headers.insert("Access-Token".into(), ch["token"].as_str().unwrap().into());
                payload = Some(json!({"type":"note","title":title,"body":text}))
            }
            _ => return Err(NotificationSettingsError::Rejected { retry: false }),
        }
        let request = DeliveryRequest {
            url,
            headers,
            json: payload,
            form,
        };
        let status = transport
            .send(&request)
            .map_err(NotificationSettingsError::Uncertain)?;
        if matches!(status, 200 | 201 | 202 | 204) {
            Ok(Some(status))
        } else {
            Err(NotificationSettingsError::Rejected {
                retry: status == 429 || status >= 500,
            })
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[derive(Default)]
    struct F(Mutex<Vec<DeliveryRequest>>);
    impl Transport for F {
        fn send(&self, r: &DeliveryRequest) -> Result<u16, String> {
            self.0.lock().unwrap().push(r.clone());
            Ok(202)
        }
    }
    #[test]
    fn secret_is_redacted_and_delivery_filtered() {
        let d = tempfile::tempdir().unwrap();
        let mut s = NotificationSettings::load(d.path(), "secret").unwrap();
        let p = Principal {
            id: 1,
            is_admin: false,
        };
        let id=s.save_channel(&p,&json!({"kind":"pushbullet","name":"phone","enabled":true,"events":["ready"],"fields":{"token":"secret"}}),false).unwrap();
        assert_eq!(
            s.describe(&p, false).unwrap()["channels"][0]["fields"][0]["value"],
            ""
        );
        let f = F::default();
        assert_eq!(
            s.deliver(&id, &json!({"id":1,"category":"problem"}), "https://x", &f)
                .unwrap(),
            None
        );
        assert!(
            fs::read_to_string(d.path().join("notifications.enc"))
                .unwrap()
                .find("secret")
                .is_none()
        )
    }
}
