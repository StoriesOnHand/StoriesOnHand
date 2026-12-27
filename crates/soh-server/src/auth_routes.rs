//! M1 authentication routes: `GET /api/session`, `POST /api/login`,
//! `POST /api/logout`, mirroring `storiesonhand_web/app.py`.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::extract::{ConnectInfo, Extension, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use soh_core::auth;

use crate::app::AppState;

const TOO_MANY: &str = "Too many sign-in attempts. Please try again in 15 minutes.";
const BAD_CREDENTIALS: &str = "The username or password was not recognized.";
const SIGN_IN_REQUIRED: &str = "Please sign in to Stories on Hand.";
const GENERIC: &str = "The requested page or operation is unavailable.";

const WINDOW_SECS: u64 = 900;
const USERNAME_LIMIT: usize = 10;
const CLIENT_LIMIT: usize = 30;

#[derive(Default)]
pub struct Attempts {
    entries: HashMap<String, VecDeque<Instant>>,
}

impl Attempts {
    /// Check and record an attempt for every key. Returns `false` when any key
    /// is already at its limit within the 15-minute sliding window.
    pub(crate) fn allow(&mut self, keys: &[(&str, usize)]) -> bool {
        let now = Instant::now();
        if self.entries.len() > 1000 {
            self.entries.retain(|_, history| {
                history
                    .back()
                    .is_some_and(|last| last.elapsed().as_secs() < WINDOW_SECS)
            });
        }
        for (key, limit) in keys {
            let history = self.entries.entry((*key).to_string()).or_default();
            while history
                .front()
                .is_some_and(|first| first.elapsed().as_secs() >= WINDOW_SECS)
            {
                history.pop_front();
            }
            if history.len() >= *limit {
                return false;
            }
        }
        for (key, _) in keys {
            self.entries
                .entry((*key).to_string())
                .or_default()
                .push_back(now);
        }
        true
    }

    pub(crate) fn clear(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn fold(value: &str) -> String {
    value.chars().flat_map(char::to_lowercase).collect()
}

pub(crate) fn client_address(state: &AppState, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
    let doc = auth::instance_document(&state.config);
    let hops = doc
        .get("proxyHops")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(2) as usize;
    let trusted = peer.is_some_and(|ip| {
        doc.get("trustedProxyCidrs")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .any(|cidr| ip_in_cidr(ip, cidr))
            })
    });
    if hops > 0 && trusted {
        if let Some(forwarded) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            let parts: Vec<&str> = forwarded
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(value) = parts.len().checked_sub(hops).and_then(|i| parts.get(i)) {
                if value.parse::<IpAddr>().is_ok() {
                    return (*value).to_string();
                }
            }
        }
    }
    peer.map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub(crate) fn ip_in_cidr(ip: IpAddr, cidr: &str) -> bool {
    let (addr, prefix) = match cidr.split_once('/') {
        Some((a, p)) => (a, p.parse::<u8>().ok()),
        None => (cidr, None),
    };
    match (ip, addr.parse::<IpAddr>()) {
        (IpAddr::V4(ip), Ok(IpAddr::V4(net))) => {
            let bits = prefix.unwrap_or(32);
            bits <= 32 && mask_v4(ip, bits) == mask_v4(net, bits)
        }
        (IpAddr::V6(ip), Ok(IpAddr::V6(net))) => {
            let bits = prefix.unwrap_or(128);
            bits <= 128 && mask_v6(ip, bits) == mask_v6(net, bits)
        }
        _ => false,
    }
}

fn mask_v4(ip: Ipv4Addr, bits: u8) -> u32 {
    let raw = u32::from(ip);
    if bits == 0 { 0 } else { raw & (u32::MAX << (32 - bits)) }
}

fn mask_v6(ip: Ipv6Addr, bits: u8) -> u128 {
    let raw = u128::from(ip);
    if bits == 0 { 0 } else { raw & (u128::MAX << (128 - bits)) }
}

pub(crate) fn with_cookie(state: &AppState, mut response: Response, session: &Map<String, Value>) -> Response {
    let cookie = state.session_cookie(session);
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

/// `GET /api/session`
pub async fn get_session(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<crate::app::SessionCtx>,
) -> Response {
    if crate::app::demo_enabled(&state) {
        return (StatusCode::OK, Json(crate::app::demo_session(&state))).into_response();
    }
    let mut session = ctx.data.clone();
    let mut changed = false;
    let csrf_ok = session
        .get("csrf")
        .and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty());
    if !csrf_ok {
        session.insert("csrf".into(), Value::String(auth::url_token(24)));
        changed = true;
    }
    let mut csrf = session
        .get("csrf")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let had_identity = session.contains_key("user_id");
    let config = state.config.clone();
    let db = state.db.clone();
    let lookup = session.clone();
    let loaded = tokio::task::spawn_blocking(
        move || -> soh_core::Result<Option<Value>> {
            let Some(user) = auth::load_user_with_config(&db, &lookup, &config.raw, &config.session_secret)? else {
                return Ok(None);
            };
            let conn = db.read()?;
            let caps = auth::capabilities(&conn, &user)?;
            let policy = auth::content_policy(&conn, user.id)?;
            let kinds = auth::visible_media_kinds(&conn)?;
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
            let downloads = configured && auth::jobs_enabled(&conn)?;
            let setup = user.is_admin && auth::onboarding_required(&conn, &config)?;
            let shared = config.import_mode.as_deref() == Some("shared-library");
            let reading = auth::public_readers(&config);
            let native = config
                .raw
                .get("native_reading_sources")
                .cloned()
                .unwrap_or_else(|| json!([]));
            Ok(Some(json!({
                "user": {
                    "id": user.id,
                    "name": user.display_name,
                    "username": user.username,
                    "admin": user.is_admin,
                    "canRequest": user.is_admin || user.can_request,
                    "capabilities": caps,
                },
                "downloadsEnabled": downloads,
                "setupRequired": setup,
                "sharedLibrary": shared,
                "readingLibraries": reading,
                "nativeReadingSources": native,
                "contentPolicy": policy,
                "visibleMediaKinds": kinds,
            })))
        },
    )
    .await;

    let response = match loaded {
        Ok(Ok(account)) => {
            if account.is_none() && had_identity {
                // `load_user()` calls `session.clear()` when the account or
                // session no longer validates; `/api/session` then mints a
                // fresh CSRF token for the cleared session.
                session.clear();
                csrf = auth::url_token(24);
                session.insert("csrf".into(), Value::String(csrf.clone()));
                changed = true;
            }
            let providers = json!(auth::media_providers(&state.config));
            let instance = auth::instance_public(&state.config);
            let auth_methods = json!({
                "singleSignOn": soh_core::oidc::oidc_config(&state.config).enabled,
                "reverseProxy": soh_core::admin::access_policy(&state.config).proxy_auth.is_some(),
            });
            let body = match account {
                Some(fields) => json!({
                    "user": fields["user"],
                    "providers": providers,
                    "csrf": csrf,
                    "testing": false,
                    "downloadsEnabled": fields["downloadsEnabled"],
                    "setupRequired": fields["setupRequired"],
                    "sharedLibrary": fields["sharedLibrary"],
                    "readingLibraries": fields["readingLibraries"],
                    "nativeReadingSources": fields["nativeReadingSources"],
                    "contentPolicy": fields["contentPolicy"],
                    "visibleMediaKinds": fields["visibleMediaKinds"],
                    "instance": instance,
                    "authMethods": auth_methods,
                }),
                None => json!({
                    "user": Value::Null,
                    "providers": providers,
                    "csrf": csrf,
                    "testing": false,
                    "downloadsEnabled": false,
                    "setupRequired": false,
                    "sharedLibrary": false,
                    "readingLibraries": [],
                    "nativeReadingSources": [],
                    "contentPolicy": Value::Null,
                    "visibleMediaKinds": Value::Null,
                    "instance": instance,
                    "authMethods": auth_methods,
                }),
            };
            (StatusCode::OK, Json(body)).into_response()
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    if changed {
        // Proxy delegation is re-verified from the header on every request;
        // never persist the in-memory bypass flag into the signed cookie.
        let cookie_session = if session.get("proxy_bypass").and_then(Value::as_bool) == Some(true) {
            let mut clean = session.clone();
            clean.remove("proxy_bypass");
            clean.remove("user_id");
            clean
        } else {
            session.clone()
        };
        with_cookie(&state, response, &cookie_session)
    } else {
        response
    }
}

/// Client socket address, when the server was started with connect info.
pub struct ClientPeer(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(ClientPeer(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0.ip()),
        ))
    }
}

/// `POST /api/login` — owner password or local account credentials.
pub async fn login(
    State(state): State<Arc<AppState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let address = client_address(&state, &headers, peer);
    let name = body.get("username").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() || name.chars().count() > 256 {
        return json_error(StatusCode::UNAUTHORIZED, BAD_CREDENTIALS);
    }
    let password = match body.get("password").and_then(Value::as_str) {
        Some(p) if p.chars().count() <= 256 => p.to_string(),
        _ => return json_error(StatusCode::UNAUTHORIZED, BAD_CREDENTIALS),
    };
    let user_key = format!("login:{address}:{}", fold(name));
    let client_key = format!("login-client:{address}");
    {
        let mut attempts = state.attempts.lock().await;
        if !attempts.allow(&[(&user_key, USERNAME_LIMIT), (&client_key, CLIENT_LIMIT)]) {
            return json_error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
        }
    }

    let owner = state.owner();
    let owner_login = fold(name) == fold(&owner.username);
    let db = state.db.clone();
    let password_hash = owner.password_hash.clone();
    let username = name.to_string();
    let csrf = auth::url_token(24);
    let csrf_for_task = csrf.clone();
    let outcome = tokio::task::spawn_blocking(
        move || -> soh_core::Result<Option<Map<String, Value>>> {
            if !owner_login {
                let Some((user_id, token)) = auth::local_login(&db, &username, &password, &password_hash)?
                else {
                    return Ok(None);
                };
                let mut session = Map::new();
                session.insert("user_id".into(), json!(user_id));
                session.insert("local_session".into(), json!(token));
                session.insert("csrf".into(), json!(csrf_for_task));
                return Ok(Some(session));
            }
            if !soh_core::password::verify_password(&password_hash, &password) {
                return Ok(None);
            }
            let token = auth::owner_login(&db)?;
            let mut session = Map::new();
            session.insert("user_id".into(), json!(1));
            session.insert("owner_session".into(), json!(token));
            session.insert("csrf".into(), json!(csrf_for_task));
            Ok(Some(session))
        },
    )
    .await;

    match outcome {
        Ok(Ok(Some(session))) => {
            state.attempts.lock().await.clear(&user_key);
            let response = (StatusCode::OK, Json(json!({"ok": true, "csrf": csrf}))).into_response();
            with_cookie(&state, response, &session)
        }
        Ok(Ok(None)) => json_error(StatusCode::UNAUTHORIZED, BAD_CREDENTIALS),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/logout`
pub async fn logout(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<crate::app::SessionCtx>,
) -> Response {
    let db = state.db.clone();
    let config = state.config.clone();
    let session = ctx.data.clone();
    let result = tokio::task::spawn_blocking(move || -> soh_core::Result<bool> {
        if auth::load_user_with_config(&db, &session, &config.raw, &config.session_secret)?.is_none() {
            return Ok(false);
        }
        if let Some(token) = session.get("local_session").and_then(Value::as_str) {
            auth::local_logout(&db, token)?;
        }
        if let Some(proof) = session.get("media_session").and_then(Value::as_str) {
            auth::delete_media_session(&db, proof)?;
        }
        if let Some(token) = session.get("owner_session").and_then(Value::as_str) {
            auth::owner_logout(&db, token)?;
        }
        Ok(true)
    })
    .await;
    match result {
        Ok(Ok(true)) => {
            let mut response = (StatusCode::OK, Json(json!({"ok": true}))).into_response();
            response
                .headers_mut()
                .append(header::SET_COOKIE, crate::app::clear_cookie_header(&state));
            response
        }
        Ok(Ok(false)) => json_error(StatusCode::UNAUTHORIZED, SIGN_IN_REQUIRED),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
