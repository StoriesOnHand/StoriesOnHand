//! Managed per-reader accounts, encrypted credentials and explicit library grants.
//! Network operations are injected through [`ReaderTransport`].

use std::collections::{BTreeMap, BTreeSet};

use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::{now_secs, url_token};
use crate::content_policy::ContentPolicies;
use crate::crypto::{Store, StoreCipher};

pub const PROVIDERS: [&str; 2] = ["kavita", "grimmory"];
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS reader_grant(user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,libraries TEXT NOT NULL,policy_key TEXT NOT NULL,PRIMARY KEY(user_id,provider,server_key));
CREATE TABLE IF NOT EXISTS reader_account(user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,username TEXT NOT NULL,remote_id TEXT,state TEXT NOT NULL,secret BLOB NOT NULL,message TEXT NOT NULL DEFAULT '',updated REAL NOT NULL,PRIMARY KEY(user_id,provider,server_key));
CREATE UNIQUE INDEX IF NOT EXISTS reader_native_identity ON reader_account(provider,server_key,remote_id) WHERE remote_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS reader_default(provider TEXT NOT NULL,server_key TEXT NOT NULL,libraries TEXT NOT NULL,PRIMARY KEY(provider,server_key));
CREATE TABLE IF NOT EXISTS reader_work(user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,owner TEXT NOT NULL,expires REAL NOT NULL,PRIMARY KEY(user_id,provider,server_key));
CREATE TABLE IF NOT EXISTS reader_alternative(id INTEGER PRIMARY KEY,user_id INTEGER NOT NULL,provider TEXT NOT NULL,server_key TEXT NOT NULL,username TEXT NOT NULL,remote_id TEXT NOT NULL,state TEXT NOT NULL,secret BLOB NOT NULL,message TEXT NOT NULL DEFAULT '',updated REAL NOT NULL,libraries TEXT NOT NULL,policy_key TEXT NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS reader_alternative_identity ON reader_alternative(provider,server_key,remote_id);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderAccountsError {
    Invalid(String),
    Forbidden(String),
    Conflict(String),
    Service(String),
    Internal(String),
}
impl ReaderAccountsError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) => 409,
            Self::Service(_) => 502,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::Conflict(v)
            | Self::Service(v)
            | Self::Internal(v) => v,
        }
    }
}
fn internal(e: impl std::fmt::Display) -> ReaderAccountsError {
    ReaderAccountsError::Internal(e.to_string())
}
fn invalid(message: &str) -> ReaderAccountsError {
    ReaderAccountsError::Invalid(message.into())
}
fn forbidden(message: &str) -> ReaderAccountsError {
    ReaderAccountsError::Forbidden(message.into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderLibrary {
    pub id: i64,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderIdentity {
    pub remote_id: String,
    pub libraries: Vec<i64>,
    pub native_admin: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderActor {
    pub id: i64,
    pub is_admin: bool,
}

/// Provider boundary. Implementations may use HTTP; core tests use fixtures.
pub trait ReaderTransport: Send + Sync {
    fn libraries(
        &self,
        provider: &str,
        settings: &Value,
    ) -> Result<Vec<ReaderLibrary>, ReaderAccountsError>;
    fn identify(
        &self,
        provider: &str,
        settings: &Value,
        username: &str,
        password: &str,
        allow_admin: bool,
    ) -> Result<ReaderIdentity, ReaderAccountsError>;
    fn verify_admin(
        &self,
        provider: &str,
        settings: &Value,
        remote_id: &str,
        username: &str,
    ) -> Result<(), ReaderAccountsError>;
    fn assign_libraries(
        &self,
        provider: &str,
        settings: &Value,
        remote_id: &str,
        username: &str,
        libraries: &[i64],
    ) -> Result<(), ReaderAccountsError>;
    fn create(
        &self,
        provider: &str,
        settings: &Value,
        username: &str,
        secret: &mut Value,
        libraries: &[i64],
    ) -> Result<ReaderIdentity, ReaderAccountsError>;
}

pub fn library_ids(value: &Value) -> Result<Vec<i64>, ReaderAccountsError> {
    let Some(values) = value.as_array() else {
        return Err(invalid("Choose one or more reader libraries."));
    };
    if values.is_empty() || values.len() > 100 {
        return Err(invalid("Choose one or more reader libraries."));
    }
    let mut ids = BTreeSet::new();
    for value in values {
        let Some(id) = value.as_i64() else {
            return Err(invalid("Choose one or more reader libraries."));
        };
        if id < 1 {
            return Err(invalid("Choose one or more reader libraries."));
        }
        ids.insert(id);
    }
    Ok(ids.into_iter().collect())
}
pub fn restricted(policy: &Value) -> bool {
    if policy.get("age").is_some_and(|v| !v.is_null())
        || policy.get("movieRating").is_some_and(|v| !v.is_null())
        || policy.get("tvRating").is_some_and(|v| !v.is_null())
    {
        return true;
    }
    let kinds: BTreeSet<&str> = policy
        .get("allowedKinds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let all: BTreeSet<&str> = crate::auth::KINDS.into_iter().collect();
    kinds != all
}
pub fn policy_key(policy: &Value) -> String {
    ContentPolicies::fingerprint(policy)
}

pub struct ReaderAccounts<'a, T: ReaderTransport + ?Sized> {
    config: &'a Value,
    conn: &'a Connection,
    transport: &'a T,
    cipher: StoreCipher,
}
impl<'a, T: ReaderTransport + ?Sized> ReaderAccounts<'a, T> {
    pub fn new(
        config: &'a Value,
        conn: &'a Connection,
        transport: &'a T,
    ) -> Result<Self, ReaderAccountsError> {
        conn.execute_batch(SCHEMA).map_err(internal)?;
        let secret = config
            .get("session_secret")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("session_secret is required"))?;
        Ok(Self {
            config,
            conn,
            transport,
            cipher: StoreCipher::new(secret, Store::ReaderAccounts),
        })
    }
    pub fn setting(&self, provider: &str) -> Result<&Value, ReaderAccountsError> {
        if !PROVIDERS.contains(&provider) {
            return Err(invalid("Choose a supported reader."));
        }
        let value = self
            .config
            .get("services")
            .and_then(|v| v.get(provider))
            .unwrap_or(&Value::Null);
        for key in ["url", "public_url"] {
            let Some(raw) = value
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err(invalid("An administrator must connect this reader first."));
            };
            let parsed = url::Url::parse(raw)
                .map_err(|_| invalid("An administrator must connect this reader first."))?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(invalid("An administrator must connect this reader first."));
            }
        }
        Ok(value)
    }
    pub fn server_key(&self, provider: &str) -> Result<String, ReaderAccountsError> {
        let url = self.setting(provider)?["url"]
            .as_str()
            .unwrap()
            .trim_end_matches('/');
        let digest = Sha256::digest(url.as_bytes());
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }
    pub fn connected(&self) -> Vec<String> {
        PROVIDERS
            .into_iter()
            .filter(|p| self.setting(p).is_ok())
            .map(str::to_string)
            .collect()
    }
    fn active(&self, user_id: i64) -> Result<(bool, bool), ReaderAccountsError> {
        let row: Option<(i64, i64, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                [user_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        match row {
            Some((admin, 0, None)) => Ok((true, admin != 0)),
            _ => Err(forbidden("This account is not active.")),
        }
    }
    fn policy(&self, user_id: i64) -> Result<Value, ReaderAccountsError> {
        ContentPolicies::new(self.conn)
            .map_err(internal)?
            .get(user_id)
            .map_err(internal)
    }
    fn encode(&self, value: &Value) -> Vec<u8> {
        self.cipher.encrypt_json(value).into_bytes()
    }
    fn decode(&self, value: &[u8]) -> Result<Value, ReaderAccountsError> {
        let token = std::str::from_utf8(value).map_err(internal)?;
        self.cipher.decrypt_json(token).map_err(internal)
    }
    fn validate_libraries(
        &self,
        provider: &str,
        value: &Value,
        message: &str,
    ) -> Result<Vec<i64>, ReaderAccountsError> {
        let ids = library_ids(value)?;
        let actual = self
            .transport
            .libraries(provider, self.setting(provider)?)?;
        let available: BTreeSet<i64> = actual.into_iter().map(|x| x.id).collect();
        if ids.iter().any(|id| !available.contains(id)) {
            Err(invalid(message))
        } else {
            Ok(ids)
        }
    }
    pub fn set_default(
        &self,
        actor: &ReaderActor,
        provider: &str,
        libraries: &Value,
    ) -> Result<(), ReaderAccountsError> {
        if !actor.is_admin {
            return Err(forbidden(
                "Only administrators can configure reader libraries.",
            ));
        }
        let ids =
            self.validate_libraries(provider, libraries, "Choose existing reader libraries.")?;
        let server = self.server_key(provider)?;
        self.conn.execute("INSERT INTO reader_default VALUES(?,?,?) ON CONFLICT(provider,server_key) DO UPDATE SET libraries=excluded.libraries",params![provider,server,json!(ids).to_string()]).map_err(internal)?;
        Ok(())
    }
    pub fn disable_default(
        &self,
        actor: &ReaderActor,
        provider: &str,
    ) -> Result<(), ReaderAccountsError> {
        if !actor.is_admin {
            return Err(forbidden(
                "Only administrators can configure reader accounts.",
            ));
        }
        self.conn
            .execute(
                "DELETE FROM reader_default WHERE provider=? AND server_key=?",
                params![provider, self.server_key(provider)?],
            )
            .map_err(internal)?;
        Ok(())
    }
    pub fn link(
        &self,
        actor: &ReaderActor,
        provider: &str,
        username: &str,
        password: &str,
        account_id: Option<i64>,
    ) -> Result<Value, ReaderAccountsError> {
        self.active(actor.id)?;
        if username.is_empty()
            || username.chars().count() > 150
            || password.is_empty()
            || password.chars().count() > 1024
        {
            return Err(invalid("Enter your existing reader sign-in."));
        }
        let _lease = self.lease(actor.id, provider)?;
        let settings = self.setting(provider)?;
        let server = self.server_key(provider)?;
        let table = if account_id.is_some() {
            "reader_alternative"
        } else {
            "reader_account"
        };
        let existing: Option<(String, Option<String>, String, Vec<u8>)> = if let Some(id) =
            account_id
        {
            if id < 1 {
                return Err(invalid("Choose one of your reader accounts."));
            }
            self.conn.query_row("SELECT username,remote_id,state,secret FROM reader_alternative WHERE user_id=? AND provider=? AND server_key=? AND id=?",params![actor.id,provider,server,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(internal)?
        } else {
            self.conn.query_row("SELECT username,remote_id,state,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=?",params![actor.id,provider,server],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(internal)?
        };
        if account_id.is_some() && existing.is_none() {
            return Err(invalid("Choose one of your reader accounts."));
        }
        if existing
            .as_ref()
            .is_some_and(|e| e.2 != "ready" && e.0 != username)
        {
            return Err(invalid(
                "Review pending reader setup before linking a different sign-in.",
            ));
        }
        let identity =
            self.transport
                .identify(provider, settings, username, password, actor.is_admin)?;
        if identity.remote_id.is_empty() {
            return Err(ReaderAccountsError::Service(
                "The reader did not supply a stable account identity.".into(),
            ));
        }
        let policy = self.policy(actor.id)?;
        let fingerprint = policy_key(&policy);
        let grant: Option<(String, String)> = if account_id.is_some() {
            existing
                .as_ref()
                .map(|_| {
                    self.conn
                        .query_row(
                            "SELECT libraries,policy_key FROM reader_alternative WHERE id=?",
                            [account_id.unwrap()],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .map_err(internal)
                })
                .transpose()?
        } else {
            self.conn.query_row("SELECT libraries,policy_key FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?",params![actor.id,provider,server],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?
        };
        if restricted(&policy) && !(identity.native_admin && actor.is_admin) {
            let valid = grant.as_ref().is_some_and(|(libs, key)| {
                key == &fingerprint
                    && serde_json::from_str::<Vec<i64>>(libs).ok().as_ref()
                        == Some(&identity.libraries)
            });
            if !valid {
                return Err(forbidden(
                    "Restricted accounts need administrator-reviewed reader libraries.",
                ));
            }
        }
        let duplicate:Option<i64>=self.conn.query_row("SELECT 1 FROM reader_account WHERE provider=? AND server_key=? AND remote_id=? AND user_id<>? UNION ALL SELECT 1 FROM reader_alternative WHERE provider=? AND server_key=? AND remote_id=? AND (? IS NULL OR id<>?) LIMIT 1",params![provider,server,identity.remote_id,actor.id,provider,server,identity.remote_id,account_id,account_id],|r|r.get(0)).optional().map_err(internal)?;
        if duplicate.is_some() {
            return Err(invalid(
                "This native reader identity is already linked to another account.",
            ));
        }
        let mut secret = existing
            .as_ref()
            .map(|x| self.decode(&x.3))
            .transpose()?
            .unwrap_or_else(|| json!({"existing":true}));
        secret["password"] = json!(password);
        secret["native_admin"] = json!(identity.native_admin);
        if let Some(map) = secret.as_object_mut() {
            map.remove("confirmation");
        }
        if let Some((_, remote, state, _)) = &existing {
            if remote.as_deref().is_some_and(|r| r != identity.remote_id) {
                return Err(invalid(
                    "This reader is already linked to a different native identity.",
                ));
            }
            if (restricted(&policy) && !(identity.native_admin && actor.is_admin))
                || state != "ready"
            {
                let valid = grant.as_ref().is_some_and(|(libs, key)| {
                    key == &fingerprint
                        && serde_json::from_str::<Vec<i64>>(libs).ok().as_ref()
                            == Some(&identity.libraries)
                });
                if !valid {
                    return Err(forbidden(
                        "An administrator must review the reader library permissions.",
                    ));
                }
            }
            if let Some(id) = account_id {
                self.conn
                    .execute(
                        "UPDATE reader_alternative SET secret=?,updated=?,message='' WHERE id=?",
                        params![self.encode(&secret), now_secs(), id],
                    )
                    .map_err(internal)?;
            } else {
                self.conn.execute("UPDATE reader_account SET username=?,secret=?,updated=?,remote_id=?,state='ready',message='' WHERE user_id=? AND provider=? AND server_key=?",params![username,self.encode(&secret),now_secs(),identity.remote_id,actor.id,provider,server]).map_err(internal)?;
            }
        } else {
            self.conn
                .execute(
                    "INSERT INTO reader_account VALUES(?,?,?,?,?,'ready',?,'',?)",
                    params![
                        actor.id,
                        provider,
                        server,
                        username,
                        identity.remote_id,
                        self.encode(&secret),
                        now_secs()
                    ],
                )
                .map_err(internal)?;
            self.conn.execute("INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key",params![actor.id,provider,server,json!(identity.libraries).to_string(),fingerprint]).map_err(internal)?;
        }
        let _ = table;
        if let Some(id) = account_id {
            self.summaries(actor.id)?
                .into_iter()
                .find(|x| x["accountId"] == id)
                .ok_or_else(|| internal("linked alternative disappeared"))
        } else {
            self.summary(actor.id, provider)
        }
    }
    pub fn grant(
        &self,
        actor: &ReaderActor,
        user_id: i64,
        provider: &str,
        libraries: &Value,
    ) -> Result<(), ReaderAccountsError> {
        if !actor.is_admin {
            return Err(forbidden(
                "Only administrators can choose reader library access.",
            ));
        }
        self.active(user_id)
            .map_err(|_| invalid("Choose an active account."))?;
        let _lease = self.lease(user_id, provider)?;
        let ids = self.validate_libraries(
            provider,
            libraries,
            "Choose existing libraries from this reader.",
        )?;
        let server = self.server_key(provider)?;
        let rows = self.bindings(user_id, Some(provider))?;
        for row in rows {
            self.transport.assign_libraries(
                provider,
                self.setting(provider)?,
                row["remote_id"].as_str().unwrap(),
                row["username"].as_str().unwrap(),
                &ids,
            )?;
        }
        let key = policy_key(&self.policy(user_id)?);
        self.conn.execute("INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key",params![user_id,provider,server,json!(ids).to_string(),key]).map_err(internal)?;
        self.conn.execute("UPDATE reader_alternative SET libraries=?,policy_key=? WHERE user_id=? AND provider=? AND server_key=?",params![json!(ids).to_string(),key,user_id,provider,server]).map_err(internal)?;
        Ok(())
    }
    pub fn update_policy(
        &self,
        actor: &ReaderActor,
        user_id: i64,
        body: &Value,
        grants: Option<&Value>,
    ) -> Result<Value, ReaderAccountsError> {
        if !actor.is_admin {
            return Err(forbidden(
                "Only administrators can change content settings.",
            ));
        }
        let (_, user_admin) = self.active(user_id)?;
        let policy = ContentPolicies::normalize(body).map_err(|e| invalid(&e))?;
        let current = self.policy(user_id)?;
        if policy_key(&current) == policy_key(&policy) && grants.is_none() {
            self.conn.execute("INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings",params![user_id,policy.to_string()]).map_err(internal)?;
            return Ok(policy);
        }
        let rows = self.bindings(user_id, None)?;
        let mut members = Vec::new();
        for row in rows {
            let secret = self.decode(
                &serde_json::from_value::<Vec<u8>>(row["secret"].clone()).map_err(internal)?,
            )?;
            if secret["native_admin"] == true && user_admin {
                self.transport.verify_admin(
                    row["provider"].as_str().unwrap(),
                    self.setting(row["provider"].as_str().unwrap())?,
                    row["remote_id"].as_str().unwrap(),
                    row["username"].as_str().unwrap(),
                )?;
            } else {
                members.push(row)
            }
        }
        let grant_map = grants.and_then(Value::as_object);
        let required: BTreeSet<&str> = members
            .iter()
            .filter_map(|r| r["provider"].as_str())
            .collect();
        if !required.is_empty()
            && grant_map.is_none_or(|m| required.iter().any(|p| !m.contains_key(*p)))
        {
            return Err(invalid(
                "Review the libraries for every linked reader before changing content settings.",
            ));
        }
        let mut selected = BTreeMap::new();
        for (provider, value) in grant_map.into_iter().flatten() {
            if !self.connected().contains(provider) {
                return Err(invalid("Choose connected reader libraries."));
            }
            selected.insert(
                provider.clone(),
                self.validate_libraries(provider, value, "Choose existing reader libraries.")?,
            );
        }
        for row in &members {
            let p = row["provider"].as_str().unwrap();
            self.transport.assign_libraries(
                p,
                self.setting(p)?,
                row["remote_id"].as_str().unwrap(),
                row["username"].as_str().unwrap(),
                &selected[p],
            )?;
        }
        self.conn.execute("INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings",params![user_id,policy.to_string()]).map_err(internal)?;
        let key = policy_key(&policy);
        for (p, ids) in selected {
            let server = self.server_key(&p)?;
            self.conn.execute("INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET libraries=excluded.libraries,policy_key=excluded.policy_key",params![user_id,p,server,json!(ids).to_string(),key]).map_err(internal)?;
            self.conn.execute("UPDATE reader_alternative SET libraries=?,policy_key=? WHERE user_id=? AND provider=? AND server_key=?",params![json!(ids).to_string(),key,user_id,p,server]).map_err(internal)?;
        }
        Ok(policy)
    }
    pub fn provision(&self, user_id: i64, provider: &str) -> Result<Value, ReaderAccountsError> {
        self.active(user_id)?;
        let _lease = self.lease(user_id, provider)?;
        let settings = self.setting(provider)?;
        let server = self.server_key(provider)?;
        if user_id != 1 {
            let connected:Option<i64>=self.conn.query_row("SELECT 1 FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=? AND coalesce(m.active,1)=1",[user_id],|r|r.get(0)).optional().map_err(internal)?;
            if connected.is_none() {
                return Err(forbidden(
                    "An active connected-server account is required for automatic reader setup.",
                ));
            }
        }
        let policy = self.policy(user_id)?;
        let key = policy_key(&policy);
        let mut grant:Option<String>=self.conn.query_row("SELECT libraries FROM reader_grant WHERE user_id=? AND provider=? AND server_key=? AND policy_key=?",params![user_id,provider,server,key],|r|r.get(0)).optional().map_err(internal)?;
        if grant.is_none() && !restricted(&policy) && user_id != 1 {
            grant = self
                .conn
                .query_row(
                    "SELECT libraries FROM reader_default WHERE provider=? AND server_key=?",
                    params![provider, server],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            if let Some(libs) = &grant {
                self.conn
                    .execute(
                        "INSERT INTO reader_grant VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING",
                        params![user_id, provider, server, libs, key],
                    )
                    .map_err(internal)?;
            }
        }
        let Some(libraries) = grant.and_then(|s| serde_json::from_str::<Vec<i64>>(&s).ok()) else {
            return Err(invalid(
                "An administrator must approve reader libraries for this account and content policy.",
            ));
        };
        let row:Option<(String,String,Vec<u8>)>=self.conn.query_row("SELECT username,state,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=?",params![user_id,provider,server],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(internal)?;
        if row.as_ref().is_some_and(|r| r.1 == "ready") {
            return self.summary(user_id, provider);
        }
        let (username, mut secret) = if let Some((u, _, s)) = &row {
            (u.clone(), self.decode(s)?)
        } else {
            let raw = self.config["session_secret"].as_str().unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(raw.as_bytes())
                .expect("HMAC accepts arbitrary key lengths");
            mac.update(format!("{provider}:{user_id}").as_bytes());
            let tag: String = mac
                .finalize()
                .into_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()[..20]
                .into();
            let u = format!("soh-{tag}");
            let s = json!({"password":format!("{}Aa1!",url_token(27))});
            self.conn
                .execute(
                    "INSERT INTO reader_account VALUES(?,?,?,?,NULL,'prepared',?,'',?)",
                    params![user_id, provider, server, u, self.encode(&s), now_secs()],
                )
                .map_err(internal)?;
            (u, s)
        };
        self.conn.execute("UPDATE reader_account SET state='creating',updated=? WHERE user_id=? AND provider=? AND server_key=?",params![now_secs(),user_id,provider,server]).map_err(internal)?;
        match self
            .transport
            .create(provider, settings, &username, &mut secret, &libraries)
        {
            Ok(identity) if identity.libraries == libraries => {
                self.conn.execute("UPDATE reader_account SET remote_id=?,state='ready',secret=?,message='',updated=? WHERE user_id=? AND provider=? AND server_key=?",params![identity.remote_id,self.encode(&secret),now_secs(),user_id,provider,server]).map_err(internal)?;
                self.summary(user_id, provider)
            }
            Ok(_) => Err(ReaderAccountsError::Service(
                "Reader library permissions need administrator review.".into(),
            )),
            Err(e) => {
                self.conn.execute("UPDATE reader_account SET secret=?,message=?,updated=? WHERE user_id=? AND provider=? AND server_key=?",params![self.encode(&secret),"Reader setup needs review. Existing accounts and passwords were preserved.",now_secs(),user_id,provider,server]).map_err(internal)?;
                Err(e)
            }
        }
    }
    pub fn summary(&self, user_id: i64, provider: &str) -> Result<Value, ReaderAccountsError> {
        let server = self.server_key(provider)?;
        let row:Option<(String,String,String,Vec<u8>)>=self.conn.query_row("SELECT username,state,message,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=?",params![user_id,provider,server],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(internal)?;
        let libs:Option<String>=self.conn.query_row("SELECT libraries FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?",params![user_id,provider,server],|r|r.get(0)).optional().map_err(internal)?;
        let admin = row
            .as_ref()
            .map(|r| self.decode(&r.3))
            .transpose()?
            .is_some_and(|v| v["native_admin"] == true);
        Ok(
            json!({"provider":provider,"state":row.as_ref().map(|r|r.1.as_str()).unwrap_or("not-created"),"username":row.as_ref().map(|r|r.0.as_str()),"message":row.as_ref().map(|r|r.2.as_str()).unwrap_or(""),"libraries":libs.and_then(|x|serde_json::from_str::<Value>(&x).ok()).unwrap_or_else(||json!([])),"nativeAdministrator":admin,"url":self.setting(provider)?["public_url"]}),
        )
    }
    /// Revalidate a stored sign-in and synchronize its verified native identity,
    /// role, libraries, and encrypted password state.
    pub fn sync(
        &self,
        actor: &ReaderActor,
        provider: &str,
        account_id: Option<i64>,
    ) -> Result<Value, ReaderAccountsError> {
        let credentials = self.credentials(actor, provider, account_id)?;
        self.link(
            actor,
            provider,
            credentials["username"].as_str().unwrap_or(""),
            credentials["password"].as_str().unwrap_or(""),
            account_id,
        )
    }

    /// Remove only the local binding and encrypted credential. The native
    /// account is deliberately left untouched and no password is reset.
    pub fn unlink(
        &self,
        actor: &ReaderActor,
        provider: &str,
        account_id: Option<i64>,
    ) -> Result<(), ReaderAccountsError> {
        self.active(actor.id)?;
        let _lease = self.lease(actor.id, provider)?;
        let server = self.server_key(provider)?;
        let removed = if let Some(id) = account_id {
            if id < 1 {
                return Err(invalid("Choose one of your reader accounts."));
            }
            self.conn
                .execute(
                    "DELETE FROM reader_alternative WHERE user_id=? AND provider=? AND server_key=? AND id=?",
                    params![actor.id, provider, server, id],
                )
                .map_err(internal)?
        } else {
            let removed = self
                .conn
                .execute(
                    "DELETE FROM reader_account WHERE user_id=? AND provider=? AND server_key=?",
                    params![actor.id, provider, server],
                )
                .map_err(internal)?;
            if removed > 0 {
                self.conn
                    .execute(
                        "DELETE FROM reader_grant WHERE user_id=? AND provider=? AND server_key=?",
                        params![actor.id, provider, server],
                    )
                    .map_err(internal)?;
            }
            removed
        };
        if removed == 0 {
            return Err(invalid("Choose one of your reader accounts."));
        }
        Ok(())
    }

    pub fn credentials(
        &self,
        actor: &ReaderActor,
        provider: &str,
        account_id: Option<i64>,
    ) -> Result<Value, ReaderAccountsError> {
        self.active(actor.id)?;
        let server = self.server_key(provider)?;
        let row: Option<(String, Vec<u8>)> = if let Some(id) = account_id {
            if id < 1 {
                return Err(invalid("Choose one of your reader accounts."));
            }
            self.conn.query_row("SELECT username,secret FROM reader_alternative WHERE user_id=? AND provider=? AND server_key=? AND state='ready' AND id=?",params![actor.id,provider,server,id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?
        } else {
            self.conn.query_row("SELECT username,secret FROM reader_account WHERE user_id=? AND provider=? AND server_key=? AND state='ready'",params![actor.id,provider,server],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?
        };
        let Some((username, secret)) = row else {
            return Err(invalid("Your reader account is not ready."));
        };
        let value = self.decode(&secret)?;
        Ok(json!({"username":username,"password":value["password"]}))
    }
    pub fn bindings(
        &self,
        user_id: i64,
        provider: Option<&str>,
    ) -> Result<Vec<Value>, ReaderAccountsError> {
        let connected = self.connected();
        let mut out = Vec::new();
        let mut stmt=self.conn.prepare("SELECT provider,server_key,username,remote_id,secret FROM reader_account WHERE user_id=? AND state='ready' UNION ALL SELECT provider,server_key,username,remote_id,secret FROM reader_alternative WHERE user_id=? AND state='ready'").map_err(internal)?;
        let rows = stmt
            .query_map(params![user_id, user_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })
            .map_err(internal)?;
        for row in rows {
            let (p, s, u, r, secret) = row.map_err(internal)?;
            if connected.contains(&p)
                && provider.is_none_or(|x| x == p)
                && self.server_key(&p)? == s
            {
                out.push(
                    json!({"provider":p,"server_key":s,"username":u,"remote_id":r,"secret":secret}),
                );
            }
        }
        Ok(out)
    }
    pub fn summaries(&self, user_id: i64) -> Result<Vec<Value>, ReaderAccountsError> {
        let mut result = Vec::new();
        for p in self.connected() {
            let mut item = self.summary(user_id, &p)?;
            item["accountId"] = Value::Null;
            result.push(item);
        }
        let mut stmt=self.conn.prepare("SELECT id,provider,server_key,username,libraries,secret FROM reader_alternative WHERE user_id=?").map_err(internal)?;
        let rows = stmt
            .query_map([user_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Vec<u8>>(5)?,
                ))
            })
            .map_err(internal)?;
        for row in rows {
            let (id, p, s, u, l, secret) = row.map_err(internal)?;
            if self.connected().contains(&p) && self.server_key(&p)? == s {
                let admin = self.decode(&secret)?["native_admin"] == true;
                result.push(json!({"provider":p,"state":"ready","username":u,"message":"Additional linked reader account. Reading progress was preserved.","libraries":serde_json::from_str::<Value>(&l).map_err(internal)?,"nativeAdministrator":admin,"accountId":id,"url":self.setting(&p)?["public_url"]}));
            }
        }
        Ok(result)
    }
    pub fn own(&self, actor: &ReaderActor) -> Result<Vec<Value>, ReaderAccountsError> {
        self.active(actor.id)?;
        self.summaries(actor.id)
    }
    pub fn configuration(&self, actor: &ReaderActor) -> Result<Vec<Value>, ReaderAccountsError> {
        if !actor.is_admin {
            return Err(forbidden(
                "Only administrators can configure reader accounts.",
            ));
        }
        let mut result = Vec::new();
        for p in self.connected() {
            let server = self.server_key(&p)?;
            let defaults: Option<String> = self
                .conn
                .query_row(
                    "SELECT libraries FROM reader_default WHERE provider=? AND server_key=?",
                    params![p, server],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            match self.transport.libraries(&p,self.setting(&p)?){Ok(libs)=>result.push(json!({"provider":p,"libraries":libs.into_iter().map(|x|json!({"id":x.id,"name":x.name})).collect::<Vec<_>>(),"defaultLibraries":defaults.and_then(|x|serde_json::from_str::<Value>(&x).ok()).unwrap_or_else(||json!([])),"message":""})),Err(_)=>result.push(json!({"provider":p,"libraries":[],"defaultLibraries":defaults.and_then(|x|serde_json::from_str::<Value>(&x).ok()).unwrap_or_else(||json!([])),"message":"Connect a reader administrator to configure automatic accounts."}))}
        }
        Ok(result)
    }
    fn lease(&self, user_id: i64, provider: &str) -> Result<ReaderLease<'_>, ReaderAccountsError> {
        let server = self.server_key(provider)?;
        let owner = url_token(24);
        let now = now_secs();
        self.conn.execute("INSERT INTO reader_work VALUES(?,?,?,?,?) ON CONFLICT(user_id,provider,server_key) DO UPDATE SET owner=excluded.owner,expires=excluded.expires WHERE reader_work.expires<?",params![user_id,provider,server,owner,now+600.0,now]).map_err(internal)?;
        let held: String = self
            .conn
            .query_row(
                "SELECT owner FROM reader_work WHERE user_id=? AND provider=? AND server_key=?",
                params![user_id, provider, server],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if held != owner {
            return Err(ReaderAccountsError::Conflict(
                "Reader account setup is already running. Try again shortly.".into(),
            ));
        }
        Ok(ReaderLease {
            conn: self.conn,
            user_id,
            provider: provider.into(),
            server,
            owner,
        })
    }
}
struct ReaderLease<'a> {
    conn: &'a Connection,
    user_id: i64,
    provider: String,
    server: String,
    owner: String,
}
impl Drop for ReaderLease<'_> {
    fn drop(&mut self) {
        let _ = self.conn.execute(
            "DELETE FROM reader_work WHERE user_id=? AND provider=? AND server_key=? AND owner=?",
            params![self.user_id, self.provider, self.server, self.owner],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::sync::Mutex;
    const SECRET: &str = "unit-test-session-secret-0123456789abcdef";
    #[derive(Default)]
    struct Fixture {
        assigned: Mutex<Vec<(String, Vec<i64>)>>,
    }
    impl ReaderTransport for Fixture {
        fn libraries(&self, _: &str, _: &Value) -> Result<Vec<ReaderLibrary>, ReaderAccountsError> {
            Ok(vec![
                ReaderLibrary {
                    id: 2,
                    name: "Kids".into(),
                },
                ReaderLibrary {
                    id: 9,
                    name: "All".into(),
                },
            ])
        }
        fn identify(
            &self,
            _: &str,
            _: &Value,
            username: &str,
            password: &str,
            _: bool,
        ) -> Result<ReaderIdentity, ReaderAccountsError> {
            if password != "correct horse" {
                return Err(ReaderAccountsError::Service("bad login".into()));
            }
            Ok(ReaderIdentity {
                remote_id: if username == "alice" { "41" } else { "42" }.into(),
                libraries: vec![2],
                native_admin: false,
            })
        }
        fn verify_admin(
            &self,
            _: &str,
            _: &Value,
            _: &str,
            _: &str,
        ) -> Result<(), ReaderAccountsError> {
            Ok(())
        }
        fn assign_libraries(
            &self,
            _: &str,
            _: &Value,
            remote_id: &str,
            _: &str,
            libraries: &[i64],
        ) -> Result<(), ReaderAccountsError> {
            self.assigned
                .lock()
                .unwrap()
                .push((remote_id.into(), libraries.to_vec()));
            Ok(())
        }
        fn create(
            &self,
            _: &str,
            _: &Value,
            _: &str,
            _: &mut Value,
            libraries: &[i64],
        ) -> Result<ReaderIdentity, ReaderAccountsError> {
            Ok(ReaderIdentity {
                remote_id: "99".into(),
                libraries: libraries.to_vec(),
                native_admin: false,
            })
        }
    }
    fn config() -> Value {
        json!({"session_secret":SECRET,"services":{"kavita":{"url":"http://reader:5000/","public_url":"https://read.example","api_key":"key","invitation_logging_safe":true}}})
    }
    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,is_admin INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);CREATE TABLE media_identity(provider TEXT,server_id TEXT,remote_id TEXT,user_id INTEGER);CREATE TABLE media_membership(provider TEXT,server_id TEXT,remote_id TEXT,active INTEGER);INSERT INTO gather_user VALUES(1,'owner',1,0,NULL),(2,'member',0,0,NULL);INSERT INTO media_identity VALUES('plex','p','r',2);INSERT INTO media_membership VALUES('plex','p','r',1);").unwrap();
        db
    }
    #[test]
    fn links_with_encrypted_credentials_and_lists_without_password() {
        let db = db();
        let fixture = Fixture::default();
        let config = config();
        let accounts = ReaderAccounts::new(&config, &db, &fixture).unwrap();
        let actor = ReaderActor {
            id: 2,
            is_admin: false,
        };
        let row = accounts
            .link(&actor, "kavita", "alice", "correct horse", None)
            .unwrap();
        assert_eq!(row["state"], "ready");
        assert_eq!(row["libraries"], json!([2]));
        let stored: Vec<u8> = db
            .query_row("SELECT secret FROM reader_account", [], |r| r.get(0))
            .unwrap();
        assert!(!String::from_utf8_lossy(&stored).contains("correct horse"));
        assert!(accounts.own(&actor).unwrap()[0].get("password").is_none());
        assert_eq!(
            accounts.credentials(&actor, "kavita", None).unwrap(),
            json!({"username":"alice","password":"correct horse"})
        );
    }
    #[test]
    fn grants_provisions_and_maps_status() {
        let db = db();
        let fixture = Fixture::default();
        let config = config();
        let accounts = ReaderAccounts::new(&config, &db, &fixture).unwrap();
        let admin = ReaderActor {
            id: 1,
            is_admin: true,
        };
        accounts.set_default(&admin, "kavita", &json!([2])).unwrap();
        let created = accounts.provision(2, "kavita").unwrap();
        assert_eq!(created["state"], "ready");
        assert_eq!(created["username"], "soh-fc2e2bf5b65c1259941a");
        assert_eq!(
            crate::crypto::store_key(SECRET, Store::ReaderAccounts),
            "yLkbkjRv4wgTAuuTAc-0M2_eMGg09lPOqiSstkZyOn8="
        );
        accounts
            .grant(&admin, 2, "kavita", &json!([9, 2, 2]))
            .unwrap();
        assert_eq!(
            accounts.summary(2, "kavita").unwrap()["libraries"],
            json!([2, 9])
        );
        assert_eq!(
            accounts
                .link(
                    &ReaderActor {
                        id: 99,
                        is_admin: false
                    },
                    "kavita",
                    "x",
                    "y",
                    None
                )
                .unwrap_err()
                .status(),
            403
        );
    }
    #[test]
    fn syncs_and_unlinks_without_touching_native_account() {
        let db = db();
        let fixture = Fixture::default();
        let config = config();
        let accounts = ReaderAccounts::new(&config, &db, &fixture).unwrap();
        let actor = ReaderActor {
            id: 2,
            is_admin: false,
        };
        accounts
            .link(&actor, "kavita", "alice", "correct horse", None)
            .unwrap();
        let synced = accounts.sync(&actor, "kavita", None).unwrap();
        assert_eq!(synced["state"], "ready");
        accounts.unlink(&actor, "kavita", None).unwrap();
        assert_eq!(
            accounts.summary(2, "kavita").unwrap()["state"],
            "not-created"
        );
        assert!(accounts.credentials(&actor, "kavita", None).is_err());
    }

    #[test]
    fn duplicate_identity_and_lease_are_rejected() {
        let db = db();
        let fixture = Fixture::default();
        let config = config();
        let accounts = ReaderAccounts::new(&config, &db, &fixture).unwrap();
        accounts
            .link(
                &ReaderActor {
                    id: 2,
                    is_admin: false,
                },
                "kavita",
                "alice",
                "correct horse",
                None,
            )
            .unwrap();
        db.execute("INSERT INTO gather_user VALUES(3,'other',0,0,NULL)", [])
            .unwrap();
        let e = accounts
            .link(
                &ReaderActor {
                    id: 3,
                    is_admin: false,
                },
                "kavita",
                "alice",
                "correct horse",
                None,
            )
            .unwrap_err();
        assert_eq!(e.status(), 400);
        let server = accounts.server_key("kavita").unwrap();
        db.execute(
            "INSERT OR REPLACE INTO reader_work VALUES(2,'kavita',?,'other',?)",
            params![server, now_secs() + 100.0],
        )
        .unwrap();
        assert_eq!(
            accounts
                .link(
                    &ReaderActor {
                        id: 2,
                        is_admin: false
                    },
                    "kavita",
                    "alice",
                    "correct horse",
                    None
                )
                .unwrap_err()
                .status(),
            409
        );
    }
}
