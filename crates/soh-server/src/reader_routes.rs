//! Managed reader-account routes and explicit member-audience handoffs.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use sha2::Sha256;
use soh_core::auth::User;
use soh_core::content_policy::ContentPolicies;
use soh_core::provider_integrations::{TypedError, audience_linked_policy_plan, digest};
use soh_core::reader_accounts::{
    ReaderAccounts, ReaderAccountsError, ReaderActor, ReaderIdentity, ReaderLibrary,
    ReaderTransport,
};

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx, now_unix};

const GENERIC: &str = "The requested page or operation is unavailable.";
const READER_REJECTED: &str =
    "The reader rejected account setup. Check its connection and permissions.";
const READER_UNAVAILABLE: &str =
    "The reader could not complete account setup. No existing password was changed.";

#[derive(Clone, Debug)]
pub struct AudienceRequest {
    pub provider: String,
    pub method: String,
    pub path: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
}

pub trait AudienceTransport: Send + Sync {
    fn request(&self, request: AudienceRequest) -> Result<Value, ReaderAccountsError>;
}

#[derive(Default)]
pub struct UreqAudienceTransport;
impl AudienceTransport for UreqAudienceTransport {
    fn request(&self, request: AudienceRequest) -> Result<Value, ReaderAccountsError> {
        let agent = http_agent();
        let mut call = match request.method.as_str() {
            "POST" => agent.post(&request.url),
            "PUT" => agent.put(&request.url),
            _ => agent.get(&request.url),
        }
        .set("Accept", "application/json");
        for (key, value) in request.headers {
            call = call.set(&key, &value);
        }
        let result = match request.body {
            Some(body) => call
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => call.call(),
        };
        read_response(
            result,
            "The media server rejected the operation. Check its connection and permissions.",
            "The media server did not return a usable response.",
            "The media server returned too much data.",
        )
    }
}

#[derive(Default)]
pub struct UreqReaderTransport;

struct NativeReader<'a> {
    provider: &'a str,
    settings: &'a Value,
    base: String,
    headers: BTreeMap<String, String>,
}

impl<'a> NativeReader<'a> {
    fn new(provider: &'a str, settings: &'a Value) -> Result<Self, ReaderAccountsError> {
        if !matches!(provider, "kavita" | "grimmory") {
            return Err(ReaderAccountsError::Invalid(
                "Choose a supported reader.".into(),
            ));
        }
        let base = settings
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ReaderAccountsError::Invalid(
                    "An administrator must connect this reader first.".into(),
                )
            })?
            .trim_end_matches('/')
            .to_string();
        Ok(Self {
            provider,
            settings,
            base,
            headers: BTreeMap::new(),
        })
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ReaderAccountsError> {
        let agent = http_agent();
        let url = format!("{}{}", self.base, path);
        let mut call = match method {
            "POST" => agent.post(&url),
            "PUT" => agent.put(&url),
            _ => agent.get(&url),
        }
        .set("Accept", "application/json");
        for (key, value) in &self.headers {
            call = call.set(key, value);
        }
        let result = match body {
            Some(value) => call
                .set("Content-Type", "application/json")
                .send_string(&value.to_string()),
            None => call.call(),
        };
        read_response(
            result,
            READER_REJECTED,
            READER_UNAVAILABLE,
            "The reader account response is too large.",
        )
    }

    fn admin(&mut self) -> Result<(), ReaderAccountsError> {
        if self.provider == "kavita" {
            let key = self
                .settings
                .get("api_key")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    ReaderAccountsError::Service(
                        "Connect a reader administrator to manage reader accounts.".into(),
                    )
                })?;
            self.headers.insert("x-api-key".into(), key.into());
            return Ok(());
        }
        let username = self
            .settings
            .get("username")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty());
        let password = self
            .settings
            .get("password")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty());
        let (Some(username), Some(password)) = (username, password) else {
            return Err(ReaderAccountsError::Service(
                "Connect a reader administrator to manage reader accounts.".into(),
            ));
        };
        let value = self.call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"username":username,"password":password})),
        )?;
        let token = value
            .get("accessToken")
            .and_then(Value::as_str)
            .filter(|v| (16..=16000).contains(&v.len()))
            .ok_or_else(|| {
                ReaderAccountsError::Service(
                    "The reader did not supply a valid administrator session.".into(),
                )
            })?;
        self.headers
            .insert("Authorization".into(), format!("Bearer {token}"));
        let me = self.call("GET", "/api/v1/users/me", None)?;
        if !native_admin(&me)? {
            return Err(ReaderAccountsError::Service(
                "Connect a reader administrator to create member accounts.".into(),
            ));
        }
        Ok(())
    }

    fn member(
        &mut self,
        remote_id: &str,
        username: &str,
        allow_admin: bool,
    ) -> Result<(Value, Vec<i64>, bool), ReaderAccountsError> {
        self.admin()?;
        let me = if self.provider == "kavita" {
            let rows = self.call("GET", "/api/users", None)?;
            let matches: Vec<Value> = rows
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| {
                    row.get("id")
                        .map(|v| v.to_string().trim_matches('"').to_string())
                        .as_deref()
                        == Some(remote_id)
                        && row.get("username").and_then(Value::as_str) == Some(username)
                })
                .cloned()
                .collect();
            if matches.len() != 1 {
                return Err(ReaderAccountsError::Service(
                    "The native reader identity changed. Review the linked account.".into(),
                ));
            }
            matches.into_iter().next().unwrap()
        } else {
            self.call("GET", &format!("/api/v1/users/{remote_id}"), None)?
        };
        let admin = if self.provider == "kavita" {
            let roles = me.get("roles").and_then(Value::as_array).ok_or_else(|| {
                ReaderAccountsError::Service("Reader permissions could not be verified.".into())
            })?;
            if roles.iter().any(|v| !v.is_string()) {
                return Err(ReaderAccountsError::Service(
                    "Reader permissions could not be verified.".into(),
                ));
            }
            roles
                .iter()
                .filter_map(Value::as_str)
                .any(|v| matches!(v.to_ascii_lowercase().as_str(), "admin" | "administrator"))
        } else {
            if me
                .get("id")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .as_deref()
                != Some(remote_id)
                || me.get("username").and_then(Value::as_str) != Some(username)
            {
                return Err(ReaderAccountsError::Service(
                    "Reader member permissions did not match the requested account.".into(),
                ));
            }
            native_admin(&me)?
        };
        if admin && !allow_admin {
            return Err(ReaderAccountsError::Service(
                "Reader administrator accounts need separate permission management.".into(),
            ));
        }
        let field = if self.provider == "kavita" {
            "libraries"
        } else {
            "assignedLibraries"
        };
        let libraries = parse_library_ids(me.get(field), self.provider == "kavita")?;
        Ok((me, libraries, admin))
    }
}

impl ReaderTransport for UreqReaderTransport {
    fn libraries(
        &self,
        provider: &str,
        settings: &Value,
    ) -> Result<Vec<ReaderLibrary>, ReaderAccountsError> {
        let mut reader = NativeReader::new(provider, settings)?;
        reader.admin()?;
        let path = if provider == "kavita" {
            "/api/library/libraries"
        } else {
            "/api/v1/libraries"
        };
        let rows = reader.call("GET", path, None)?;
        let rows = rows
            .as_array()
            .filter(|rows| rows.len() <= 1000)
            .ok_or_else(|| {
                ReaderAccountsError::Service("The reader library list is unavailable.".into())
            })?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_i64().filter(|id| *id > 0)?;
                let name: String = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Library")
                    .chars()
                    .take(200)
                    .collect();
                Some(ReaderLibrary { id, name })
            })
            .collect())
    }

    fn identify(
        &self,
        provider: &str,
        settings: &Value,
        username: &str,
        password: &str,
        allow_admin: bool,
    ) -> Result<ReaderIdentity, ReaderAccountsError> {
        let mut reader = NativeReader::new(provider, settings)?;
        if provider == "kavita" {
            let login = reader.call(
                "POST",
                "/api/account/login",
                Some(json!({"username":username,"password":password})),
            )?;
            if login
                .get("username")
                .and_then(Value::as_str)
                .is_none_or(|v| !v.eq_ignore_ascii_case(username))
            {
                return Err(ReaderAccountsError::Service(
                    "Reader identity verification failed.".into(),
                ));
            }
            reader.admin()?;
            let rows = reader.call("GET", "/api/users", None)?;
            let matches: Vec<&Value> = rows
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| {
                    row.get("username")
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.eq_ignore_ascii_case(username))
                })
                .collect();
            if matches.len() != 1 {
                return Err(ReaderAccountsError::Service(
                    "Reader account ownership could not be verified.".into(),
                ));
            }
            let me = matches[0];
            let remote_id = positive_id(me.get("id"))?;
            let roles = me.get("roles").and_then(Value::as_array).ok_or_else(|| {
                ReaderAccountsError::Service("Reader permissions could not be verified.".into())
            })?;
            if roles.iter().any(|v| !v.is_string()) {
                return Err(ReaderAccountsError::Service(
                    "Reader permissions could not be verified.".into(),
                ));
            }
            let native_admin = roles
                .iter()
                .filter_map(Value::as_str)
                .any(|v| matches!(v.to_ascii_lowercase().as_str(), "admin" | "administrator"));
            if native_admin && !allow_admin {
                return Err(ReaderAccountsError::Service(
                    "A managed member must not have reader administrator privileges.".into(),
                ));
            }
            let libraries = parse_library_ids(me.get("libraries"), true)?;
            return Ok(ReaderIdentity {
                remote_id,
                libraries,
                native_admin,
            });
        }
        let login = reader.call(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"username":username,"password":password})),
        )?;
        let token = login
            .get("accessToken")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                ReaderAccountsError::Service("Reader identity verification failed.".into())
            })?;
        reader
            .headers
            .insert("Authorization".into(), format!("Bearer {token}"));
        let me = reader.call("GET", "/api/v1/users/me", None)?;
        let native_admin = native_admin(&me)?;
        if me.get("username").and_then(Value::as_str) != Some(username)
            || (native_admin && !allow_admin)
        {
            return Err(ReaderAccountsError::Service(
                "Reader member permissions did not match the requested account.".into(),
            ));
        }
        Ok(ReaderIdentity {
            remote_id: positive_id(me.get("id"))?,
            libraries: parse_library_ids(me.get("assignedLibraries"), false)?,
            native_admin,
        })
    }

    fn verify_admin(
        &self,
        provider: &str,
        settings: &Value,
        remote_id: &str,
        username: &str,
    ) -> Result<(), ReaderAccountsError> {
        let mut reader = NativeReader::new(provider, settings)?;
        if !reader.member(remote_id, username, true)?.2 {
            return Err(ReaderAccountsError::Service("Reader permissions changed. Verify its saved sign-in before changing content settings.".into()));
        }
        Ok(())
    }

    fn assign_libraries(
        &self,
        provider: &str,
        settings: &Value,
        remote_id: &str,
        username: &str,
        libraries: &[i64],
    ) -> Result<(), ReaderAccountsError> {
        let mut reader = NativeReader::new(provider, settings)?;
        let (me, _, _) = reader.member(remote_id, username, false)?;
        if provider == "kavita" {
            let roster = reader.call("GET", "/api/library/libraries", None)?;
            let chosen: Vec<Value> = roster
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| {
                    row.get("id")
                        .and_then(Value::as_i64)
                        .is_some_and(|id| libraries.contains(&id))
                })
                .cloned()
                .collect();
            let mut ids: Vec<i64> = chosen
                .iter()
                .filter_map(|v| v.get("id").and_then(Value::as_i64))
                .collect();
            ids.sort_unstable();
            if ids != libraries {
                return Err(ReaderAccountsError::Service(
                    "Reader libraries changed. Refresh the library list.".into(),
                ));
            }
            reader.call(
                "POST",
                "/api/library/grant-access",
                Some(json!({"username":username,"selectedLibraries":chosen})),
            )?;
        } else {
            reader.call("PUT", &format!("/api/v1/users/{remote_id}"), Some(json!({"name":me.get("name"),"email":me.get("email"),"assignedLibraries":libraries})))?;
        }
        if reader.member(remote_id, username, false)?.1 != libraries {
            return Err(ReaderAccountsError::Service(
                "The reader did not confirm the requested library permissions.".into(),
            ));
        }
        Ok(())
    }

    fn create(
        &self,
        provider: &str,
        settings: &Value,
        username: &str,
        secret: &mut Value,
        libraries: &[i64],
    ) -> Result<ReaderIdentity, ReaderAccountsError> {
        let password = secret
            .get("password")
            .and_then(Value::as_str)
            .ok_or_else(|| ReaderAccountsError::Internal("generated password missing".into()))?
            .to_string();
        let mut reader = NativeReader::new(provider, settings)?;
        reader.admin()?;
        if provider == "grimmory" {
            reader.call("POST", "/api/v1/auth/register", Some(json!({"username":username,"name":username,"email":format!("{username}@accounts.invalid"),"password":password,"selectedLibraries":libraries,"permissionAdmin":false,"permissionDownload":true,"permissionAccessOpds":true})))?;
        } else {
            if settings
                .get("invitation_logging_safe")
                .and_then(Value::as_bool)
                != Some(true)
            {
                return Err(ReaderAccountsError::Service(
                    "Reader invitations require a version that omits setup links from logs.".into(),
                ));
            }
            if secret.get("confirmation").is_none() {
                let value = reader.call("POST", "/api/account/invite", Some(json!({"email":username,"roles":["Login","Download","Bookmark","Change Password"],"libraries":libraries,"ageRestriction":{"ageRating":-1,"includeUnknowns":true}})))?;
                let link = value
                    .get("emailLink")
                    .and_then(Value::as_str)
                    .filter(|v| v.len() <= 16000)
                    .ok_or_else(|| {
                        ReaderAccountsError::Service(
                            "The reader invitation could not be verified.".into(),
                        )
                    })?;
                let parsed = url::Url::parse(link).map_err(|_| {
                    ReaderAccountsError::Service(
                        "The reader invitation could not be verified.".into(),
                    )
                })?;
                let query: BTreeMap<String, String> = parsed
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let token = query.get("token").filter(|v| !v.is_empty());
                if query.get("email").map(String::as_str) != Some(username) || token.is_none() {
                    return Err(ReaderAccountsError::Service(
                        "The reader invitation did not match the new account.".into(),
                    ));
                }
                secret["confirmation"] = json!(token.unwrap());
            }
            reader.call("POST", "/api/account/confirm-email", Some(json!({"email":username,"username":username,"password":password,"token":secret["confirmation"]})))?;
        }
        self.identify(provider, settings, username, &password, false)
    }
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(12))
        .build()
}

fn read_response(
    result: Result<ureq::Response, ureq::Error>,
    rejected: &str,
    unavailable: &str,
    too_large: &str,
) -> Result<Value, ReaderAccountsError> {
    let response = match result {
        Ok(response) if matches!(response.status(), 200 | 201 | 204) => response,
        Err(ureq::Error::Status(_, _)) | Ok(_) => {
            return Err(ReaderAccountsError::Service(rejected.into()));
        }
        Err(ureq::Error::Transport(_)) => {
            return Err(ReaderAccountsError::Service(unavailable.into()));
        }
    };
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(2_000_001)
        .read_to_end(&mut bytes)
        .map_err(|_| ReaderAccountsError::Service(unavailable.into()))?;
    if bytes.len() > 2_000_000 {
        return Err(ReaderAccountsError::Service(too_large.into()));
    }
    if bytes.is_empty() {
        Ok(Value::Null)
    } else {
        serde_json::from_slice(&bytes).map_err(|_| ReaderAccountsError::Service(unavailable.into()))
    }
}

fn native_admin(value: &Value) -> Result<bool, ReaderAccountsError> {
    let permissions = value
        .get("permissions")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ReaderAccountsError::Service("Reader permissions could not be verified.".into())
        })?;
    let flags: Vec<bool> = ["admin", "isAdmin", "permissionAdmin"]
        .iter()
        .filter_map(|key| permissions.get(*key))
        .map(|v| {
            v.as_bool().ok_or_else(|| {
                ReaderAccountsError::Service("Reader permissions could not be verified.".into())
            })
        })
        .collect::<Result<_, _>>()?;
    if flags.is_empty() {
        return Err(ReaderAccountsError::Service(
            "Reader permissions could not be verified.".into(),
        ));
    }
    Ok(flags.into_iter().any(|v| v))
}

fn positive_id(value: Option<&Value>) -> Result<String, ReaderAccountsError> {
    value
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .map(|id| id.to_string())
        .ok_or_else(|| {
            ReaderAccountsError::Service(
                "The reader did not supply a stable account identity.".into(),
            )
        })
}

fn parse_library_ids(value: Option<&Value>, direct: bool) -> Result<Vec<i64>, ReaderAccountsError> {
    let rows = value.and_then(Value::as_array).ok_or_else(|| {
        ReaderAccountsError::Service("Reader libraries could not be verified.".into())
    })?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        let id = if direct {
            row.get("id")
                .and_then(Value::as_i64)
                .or_else(|| row.as_i64())
        } else {
            row.get("id").and_then(Value::as_i64)
        };
        ids.push(id.filter(|id| *id > 0).ok_or_else(|| {
            ReaderAccountsError::Service("Reader libraries could not be verified.".into())
        })?);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

fn reader_response(error: ReaderAccountsError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, error.message())
    }
}
fn typed_response(error: TypedError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, error.message())
    }
}
fn actor(user: &User) -> ReaderActor {
    ReaderActor {
        id: user.id,
        is_admin: user.is_admin,
    }
}
fn account_id(body: &Value) -> Result<Option<i64>, Response> {
    match body.get("accountId") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| {
                json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose one of your reader accounts.",
                )
            }),
    }
}

pub(crate) async fn effective_config(state: &Arc<AppState>) -> Value {
    state.connections.lock().await.raw_config()
}
async fn run_reader(
    state: &Arc<AppState>,
    work: impl FnOnce(
        &rusqlite::Connection,
        &Value,
        &dyn ReaderTransport,
    ) -> Result<Value, ReaderAccountsError>
    + Send
    + 'static,
) -> Response {
    let db = state.db.clone();
    let config = effective_config(state).await;
    let transport = state.reader_transport.clone();
    match tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            work(conn, &config, transport.as_ref())
                .map_err(|e| soh_core::Error::Invalid(format!("{}\0{}", e.status(), e.message())))
        })
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(soh_core::Error::Invalid(encoded))) => {
            let (status, message) = encoded.split_once('\0').unwrap_or(("500", GENERIC));
            let status = status
                .parse()
                .ok()
                .and_then(|v| StatusCode::from_u16(v).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            if status == StatusCode::INTERNAL_SERVER_ERROR {
                json_error(status, GENERIC)
            } else {
                json_error(status, message)
            }
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn admin_readers(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    run_reader(&state, move |conn, config, transport| Ok(json!({"items":ReaderAccounts::new(config, conn, transport)?.configuration(&actor(&user))?}))).await
}
pub async fn reader_defaults(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    if body
        .as_object()
        .is_none_or(|m| m.len() != 1 || !m.contains_key("libraries"))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose the default reader libraries.",
        );
    }
    run_reader(&state, move |conn, config, transport| { let accounts=ReaderAccounts::new(config,conn,transport)?; if body["libraries"].as_array().is_some_and(Vec::is_empty) { accounts.disable_default(&actor(&user),&provider)? } else { accounts.set_default(&actor(&user),&provider,&body["libraries"])? }; Ok(json!({"ok":true,"message":"Default libraries saved. Existing reader permissions were kept."})) }).await
}
pub async fn user_readers(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    };
    run_reader(&state, move |conn,config,transport| { let accounts=ReaderAccounts::new(config,conn,transport)?; let active:Option<i64>=conn.query_row("SELECT is_admin FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",[identity],|r|r.get(0)).optional().map_err(|e|ReaderAccountsError::Internal(e.to_string()))?; let Some(admin)=active else{return Err(ReaderAccountsError::Forbidden("This account is not active.".into()))}; Ok(json!({"items":accounts.summaries(identity)?,"userIsAdmin":admin!=0})) }).await
}
pub async fn user_reader_grant(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    if body
        .as_object()
        .is_none_or(|m| m.len() != 1 || !m.contains_key("libraries"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose the reader libraries.");
    };
    run_reader(&state, move |conn, config, transport| {
        ReaderAccounts::new(config, conn, transport)?.grant(
            &actor(&user),
            identity,
            &provider,
            &body["libraries"],
        )?;
        Ok(json!({"ok":true,"message":"Reader libraries approved for this account."}))
    })
    .await
}
pub async fn own_readers(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    run_reader(&state, move |conn, config, transport| {
        Ok(json!({"items":ReaderAccounts::new(config,conn,transport)?.own(&actor(&user))?}))
    })
    .await
}
pub async fn create_reader(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(provider): Path<String>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    run_reader(&state,move|conn,config,transport|Ok(json!({"item":ReaderAccounts::new(config,conn,transport)?.provision(user.id,&provider)?,"message":"Your reader account is ready."}))).await
}
pub async fn reader_credentials(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    if body
        .as_object()
        .is_none_or(|m| m.keys().any(|k| k != "accountId"))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose one of your reader accounts.",
        );
    };
    let account_id = match account_id(&body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    run_reader(&state, move |conn, config, transport| {
        ReaderAccounts::new(config, conn, transport)?.credentials(
            &actor(&user),
            &provider,
            account_id,
        )
    })
    .await
}
pub async fn link_reader(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let valid = body.as_object().is_some_and(|m| {
        m.contains_key("username")
            && m.contains_key("password")
            && m.keys()
                .all(|k| matches!(k.as_str(), "username" | "password" | "accountId"))
    });
    if !valid {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter only your reader username and password.",
        );
    };
    let username = body["username"].as_str().unwrap_or("").to_string();
    let password = body["password"].as_str().unwrap_or("").to_string();
    let account_id = match account_id(&body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    run_reader(&state,move|conn,config,transport|Ok(json!({"item":ReaderAccounts::new(config,conn,transport)?.link(&actor(&user),&provider,&username,&password,account_id)?,"message":"Reader account linked. Its password was kept."}))).await
}

struct AudienceProfile {
    base: String,
    identity: String,
    headers: BTreeMap<String, String>,
}
fn audience_profile(
    config: &Value,
    provider: &str,
) -> Result<AudienceProfile, ReaderAccountsError> {
    if !matches!(provider, "jellyfin" | "emby") {
        return Err(ReaderAccountsError::Invalid(
            "Automatic handoff is not available for this server and operation.".into(),
        ));
    }
    let profile = &config["media_providers"][provider];
    let identity = profile
        .get("server_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ReaderAccountsError::Invalid(
                "Connect the media server and configure its administrator credential first.".into(),
            )
        })?;
    let token = config["user_directory"][provider]
        .get("api_key")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ReaderAccountsError::Invalid(
                "Connect the media server and configure its administrator credential first.".into(),
            )
        })?;
    let base = profile
        .get("url")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ReaderAccountsError::Invalid("The media-server address is not configured.".into())
        })?
        .trim_end_matches('/')
        .to_string();
    Ok(AudienceProfile {
        base,
        identity: identity.into(),
        headers: BTreeMap::from([
            ("X-Emby-Token".into(), token.into()),
            (
                "Authorization".into(),
                format!(
                    "MediaBrowser Client=\"Stories on Hand\", Device=\"Stories on Hand Web\", DeviceId=\"storiesonhand-ratings\", Version=\"0.1\", Token=\"{token}\""
                ),
            ),
        ]),
    })
}
fn audience_call(
    transport: &dyn AudienceTransport,
    provider: &str,
    profile: &AudienceProfile,
    method: &str,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
) -> Result<Value, ReaderAccountsError> {
    transport.request(AudienceRequest {
        provider: provider.into(),
        method: method.into(),
        path: path.into(),
        url: format!("{}{}", profile.base, path),
        headers: if authenticated {
            profile.headers.clone()
        } else {
            BTreeMap::new()
        },
        body,
    })
}
fn proof(secret: &str, actor: i64, identity: i64, provider: &str, plan: &str) -> String {
    let payload = json!(["member", identity, provider, actor, plan, now_unix()]).to_string();
    let encoded = URL_SAFE_NO_PAD.encode(payload);
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(encoded.as_bytes());
    format!(
        "{encoded}.{}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    )
}
fn verify_proof(
    secret: &str,
    token: &str,
    actor: i64,
    identity: i64,
    provider: &str,
) -> Result<String, ReaderAccountsError> {
    let (payload, signature) = token.split_once('.').ok_or_else(|| {
        ReaderAccountsError::Invalid("This preview has expired. Preview the handoff again.".into())
    })?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload.as_bytes());
    let expected = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    if !soh_core::password::constant_time_eq(&expected, signature) {
        return Err(ReaderAccountsError::Invalid(
            "This preview has expired. Preview the handoff again.".into(),
        ));
    }
    let bytes = URL_SAFE_NO_PAD.decode(payload).map_err(|_| {
        ReaderAccountsError::Invalid("This preview has expired. Preview the handoff again.".into())
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        ReaderAccountsError::Invalid("This preview has expired. Preview the handoff again.".into())
    })?;
    let row = value.as_array().ok_or_else(|| {
        ReaderAccountsError::Invalid("This preview has expired. Preview the handoff again.".into())
    })?;
    if row.len() != 6
        || row[0] != "member"
        || row[1] != identity
        || row[2] != provider
        || row[3] != actor
        || row[5]
            .as_i64()
            .is_none_or(|ts| now_unix() - ts > 180 || ts > now_unix() + 5)
    {
        return Err(ReaderAccountsError::Invalid(
            "This preview does not match the selected handoff.".into(),
        ));
    }
    row[4].as_str().map(str::to_string).ok_or_else(|| {
        ReaderAccountsError::Invalid("This preview has expired. Preview the handoff again.".into())
    })
}

pub async fn sync_member_audience(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let parsed = (!body.is_empty()).then(|| parse_body(&body));
    if let Some(value) = &parsed {
        if value.as_object().is_none_or(|m| {
            m.len() != 1
                || m.get("preview")
                    .and_then(Value::as_str)
                    .is_none_or(|v| v.len() > 1200)
        }) {
            return json_error(StatusCode::BAD_REQUEST, "Preview this handoff first.");
        }
    }
    let config = effective_config(&state).await;
    let db = state.db.clone();
    let transport = state.audience_transport.clone();
    let secret = state.config.session_secret.clone();
    let result=tokio::task::spawn_blocking(move||->Result<Value,Response>{let profile=audience_profile(&config,&provider).map_err(reader_response)?;let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let target:Option<(i64,i64)>=conn.query_row("SELECT is_admin,disabled FROM gather_user WHERE id=? AND merged_into IS NULL",[identity],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;if target.is_none_or(|(a,d)|a!=0||d!=0){return Err(json_error(StatusCode::BAD_REQUEST,"Choose an active non-administrator profile."))}let remote:Vec<String>={let mut stmt=conn.prepare("SELECT remote_id FROM media_identity WHERE user_id=? AND provider=? AND server_id=?").map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;stmt.query_map(rusqlite::params![identity,provider,profile.identity],|r|r.get(0)).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?.collect::<Result<_,_>>().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?};if remote.len()!=1{return Err(json_error(StatusCode::BAD_REQUEST,"Link exactly one account on this server before sending a policy."))}let remote=&remote[0];if remote.is_empty()||remote.len()>80||!remote.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'){return Err(json_error(StatusCode::BAD_REQUEST,"The linked account identifier is not supported."))}
        let public=audience_call(transport.as_ref(),&provider,&profile,"GET","/System/Info/Public",None,false).map_err(reader_response)?;if public.get("Id").and_then(Value::as_str)!=Some(profile.identity.as_str()){return Err(json_error(StatusCode::BAD_GATEWAY,"The configured media server no longer matches its saved identity."))}let path=format!("/Users/{remote}");let user=audience_call(transport.as_ref(),&provider,&profile,"GET",&path,None,true).map_err(reader_response)?;let current=user.get("Policy").cloned().filter(Value::is_object).ok_or_else(||json_error(StatusCode::BAD_GATEWAY,"The server did not verify the linked account."))?;if user.get("Id").and_then(Value::as_str)!=Some(remote.as_str())||user.get("ServerId").and_then(Value::as_str).is_some_and(|v|v!=profile.identity){return Err(json_error(StatusCode::BAD_GATEWAY,"The server did not verify the linked account."))}let configuration=audience_call(transport.as_ref(),&provider,&profile,"GET","/System/Configuration",None,true).map_err(reader_response)?;if configuration.get("MetadataCountryCode").and_then(Value::as_str).is_none_or(|v|!v.eq_ignore_ascii_case("US")){return Err(json_error(StatusCode::BAD_REQUEST,"This handoff requires a US rating scheme explicitly configured on the server."))}let ratings=audience_call(transport.as_ref(),&provider,&profile,"GET","/Localization/ParentalRatings",None,true).map_err(reader_response)?;let policy=ContentPolicies::new(&conn).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?.get(identity).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let plan=audience_linked_policy_plan(&policy,&current,&ratings).map_err(typed_response)?;let fingerprint=digest(&json!([profile.base,profile.identity,remote,current,plan["updated"]]));if parsed.is_none(){let mut changes=plan.clone();changes.as_object_mut().unwrap().remove("updated");return Ok(json!({"server":if provider=="emby"{"Emby"}else{"Jellyfin"},"changes":changes,"preview":proof(&secret,admin.id,identity,&provider,&fingerprint)}))}let supplied=verify_proof(&secret,parsed.as_ref().unwrap()["preview"].as_str().unwrap(),admin.id,identity,&provider).map_err(reader_response)?;if supplied!=fingerprint{return Err(json_error(StatusCode::CONFLICT,"The plan changed before it could be sent. Preview it again."))}if plan["alreadyApplied"]!=true{audience_call(transport.as_ref(),&provider,&profile,"POST",&format!("{path}/Policy"),Some(plan["updated"].clone()),true).map_err(reader_response)?;}let observed=audience_call(transport.as_ref(),&provider,&profile,"GET",&path,None,true).map_err(reader_response)?;if observed.get("Policy")!=Some(&plan["updated"]){return Err(json_error(StatusCode::BAD_GATEWAY,"The server did not confirm these settings. Review its parental controls before retrying."))}Ok(json!({"ok":true,"message":format!("{} confirmed the rating ceiling and unrated-item settings. Test playback on that account.",if provider=="emby"{"Emby"}else{"Jellyfin"})}))}).await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(r)) => r,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
