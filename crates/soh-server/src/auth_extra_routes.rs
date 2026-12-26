//! Media sign-in, first-run gates, and migration preview/start routes.

use std::{
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use soh_core::{
    accounts::Accounts,
    onboarding_ext::{CutoverSource, OnboardingError},
    web_core_misc::{MediaAuth, MediaAuthError, MediaSessions},
};

use crate::{
    admin_routes::{administrator, parse_body},
    app::{AppState, SessionCtx, json_error},
    auth_routes::{ClientPeer, with_cookie},
};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}
fn media_error(error: MediaAuthError) -> Response {
    json_error(status(error.status()), error.message())
}
fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}
async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| internal())
}

fn media_auth(state: &AppState) -> Result<MediaAuth, MediaAuthError> {
    MediaAuth::new(&state.config.raw)
}

async fn media_rate(
    state: &AppState,
    address: &str,
    username: Option<&str>,
    scope: &str,
) -> Result<(), Response> {
    let mut keys = vec![(format!("{scope}:{address}"), 10usize)];
    if let Some(name) = username {
        keys = vec![
            (format!("{scope}-client:{address}"), 30),
            (
                format!("{scope}:{address}:{}", name.trim().to_lowercase()),
                10,
            ),
        ];
    }
    let borrowed = keys
        .iter()
        .map(|(k, n)| (k.as_str(), *n))
        .collect::<Vec<_>>();
    if state.attempts.lock().await.allow(&borrowed) {
        Ok(())
    } else {
        Err(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many sign-in attempts. Please try again in 15 minutes.",
        ))
    }
}

fn complete_media(
    state: &AppState,
    identity: Value,
) -> Result<(Map<String, Value>, Value), String> {
    let provider = identity
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let server = identity
        .get("server_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let remote = identity
        .get("remote_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let name = identity.get("name").and_then(Value::as_str).unwrap_or("");
    let bindings = state
        .config
        .raw
        .get("owner_bindings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let secret = state.config.session_secret.clone();
    let owner = state
        .config
        .raw
        .get("owner")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let (user, proof) = state
        .db
        .write(|conn| {
            let user = Accounts::new(conn, &owner)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))?
                .external(provider, server, remote, name, &bindings)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))?;
            let user_id = user
                .get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| soh_core::Error::Invalid("Invalid media account identity".into()))?;
            let proof = MediaSessions::new(conn, &secret)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))?
                .create(user_id, &identity)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))?;
            Ok((user_id, proof))
        })
        .map_err(|e| e.to_string())?;
    let csrf = soh_core::auth::url_token(24);
    let mut session = Map::new();
    session.insert("user_id".into(), json!(user));
    session.insert("media_session".into(), json!(proof));
    session.insert("csrf".into(), json!(csrf));
    Ok((session, json!({"ok":true,"csrf":csrf})))
}

pub async fn media_login(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    ClientPeer(peer): ClientPeer,
    headers: axum::http::HeaderMap,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    if ctx.data.contains_key("user_id") {
        return json_error(StatusCode::CONFLICT, "Sign out before switching accounts.");
    }
    let body = parse_body(&body);
    let username = body
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Err(r) = media_rate(
        &state,
        &crate::auth_routes::client_address(&state, &headers, peer),
        Some(&username),
        "media",
    )
    .await
    {
        return r;
    }
    let password = body
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let auth = match media_auth(&state) {
        Ok(v) => v,
        Err(e) => return media_error(e),
    };
    let state2 = state.clone();
    blocking(
        move || match auth.authenticate(&provider, &username, &password) {
            Ok(identity) => match complete_media(&state2, identity) {
                Ok((session, value)) => with_cookie(&state2, Json(value).into_response(), &session),
                Err(_) => internal(),
            },
            Err(e) => media_error(e),
        },
    )
    .await
}

pub async fn plex_start(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    ClientPeer(peer): ClientPeer,
    headers: axum::http::HeaderMap,
) -> Response {
    if ctx.data.contains_key("user_id") {
        return json_error(StatusCode::CONFLICT, "Sign out before switching accounts.");
    }
    if let Err(r) = media_rate(
        &state,
        &crate::auth_routes::client_address(&state, &headers, peer),
        None,
        "media",
    )
    .await
    {
        return r;
    }
    let auth = match media_auth(&state) {
        Ok(v) => v,
        Err(e) => return media_error(e),
    };
    let state2 = state.clone();
    let mut session = ctx.data.clone();
    blocking(move || match auth.start_plex() {
        Ok(pin) => {
            let flow = soh_core::auth::url_token(24);
            let pin_id = pin["pin_id"].as_i64().unwrap_or(0);
            let mut pins = state2.plex_pins.blocking_lock();
            pins.retain(|_, (_, expiry)| *expiry > Instant::now());
            if pins.len() >= 500 {
                return json_error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Please try signing in again shortly.",
                );
            }
            pins.insert(
                flow.clone(),
                (pin_id, Instant::now() + Duration::from_secs(300)),
            );
            session.insert("plex_flow".into(), json!(flow));
            with_cookie(
                &state2,
                Json(json!({"authorizationUrl":pin["authorization_url"]})).into_response(),
                &session,
            )
        }
        Err(e) => media_error(e),
    })
    .await
}

pub async fn plex_complete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let flow = ctx.str_value("plex_flow").unwrap_or("").to_string();
    let record = {
        let pins = state.plex_pins.lock().await;
        pins.get(&flow).copied()
    };
    let Some((pin, _expiry)) = record.filter(|(_, expiry)| *expiry > Instant::now()) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "Plex sign-in expired. Please try again.",
        );
    };
    let auth = match media_auth(&state) {
        Ok(v) => v,
        Err(e) => return media_error(e),
    };
    let state2 = state.clone();
    blocking(move || match auth.finish_plex(pin) {
        Ok(None) => Json(json!({"pending":true})).into_response(),
        Ok(Some(identity)) => {
            state2.plex_pins.blocking_lock().remove(&flow);
            match complete_media(&state2, identity) {
                Ok((session, value)) => with_cookie(&state2, Json(value).into_response(), &session),
                Err(_) => internal(),
            }
        }
        Err(e) => media_error(e),
    })
    .await
}

pub async fn setup_session(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if !state.setup_required() {
        return json_error(
            StatusCode::CONFLICT,
            "This server is not in pre-configuration mode.",
        );
    }
    let mut session = ctx.data.clone();
    let csrf = session
        .entry("csrf")
        .or_insert_with(|| json!(soh_core::auth::url_token(24)))
        .as_str()
        .unwrap_or("")
        .to_string();
    with_cookie(
        &state,
        Json(json!({"csrf":csrf,"setupRequired":true})).into_response(),
        &session,
    )
}

pub async fn setup_claim(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    if !state.setup_required() {
        return json_error(
            StatusCode::CONFLICT,
            "This server is not in pre-configuration mode.",
        );
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object().filter(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "code" | "username" | "password" | "publicUrl"))
    }) else {
        return json_error(StatusCode::BAD_REQUEST, "Complete the setup fields.");
    };
    let (code, username, password, public_url) = (
        object.get("code").and_then(Value::as_str).unwrap_or(""),
        object
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
        object.get("password").and_then(Value::as_str).unwrap_or(""),
        object
            .get("publicUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .trim_end_matches('/'),
    );
    let url_ok = url::Url::parse(public_url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    });
    if username.is_empty() || username.len() > 128 || password.len() < 8 || password.len() > 1024
        || !url_ok
    {
        return json_error(StatusCode::BAD_REQUEST, "Complete the setup fields.");
    }
    let code_path = state.config.data_dir.join("setup-code.txt");
    let expected = match std::fs::read_to_string(&code_path) {
        Ok(v) => v.trim().to_string(),
        Err(_) => {
            return json_error(
                StatusCode::CONFLICT,
                "This installation is already configured.",
            );
        }
    };
    if !code.is_ascii() || !soh_core::password::constant_time_eq(code, &expected) {
        return json_error(
            StatusCode::FORBIDDEN,
            "Read the one-time code from your private data/setup-code.txt file.",
        );
    }
    let password_hash = match soh_core::password::hash_password(password) {
        Ok(v) => v,
        Err(_) => return internal(),
    };
    let original_settings = state.config.raw.clone();
    let mut settings = state.config.raw.clone();
    settings["owner"] = json!({"username":username,"password_hash":password_hash});
    settings["public_url"] = json!(public_url);
    settings["initial_setup_required"] = json!(true);
    settings.as_object_mut().unwrap().remove("setup_required");
    let encoded = match serde_json::to_vec_pretty(&settings) {
        Ok(v) => v,
        Err(_) => return internal(),
    };
    let path = state
        .config
        .config_path
        .clone()
        .unwrap_or_else(|| state.config.data_dir.join("settings.json"));
    if state.config.config_path.is_none() && path.exists() {
        return json_error(
            StatusCode::CONFLICT,
            "This installation is already configured.",
        );
    }
    let Some(parent) = path.parent() else {
        return internal();
    };
    if std::fs::create_dir_all(parent).is_err() {
        return internal();
    }
    let tmp = path.with_file_name(format!(".settings-{}.tmp", soh_core::auth::url_token(8)));
    if std::fs::write(&tmp, &encoded).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return internal();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return internal();
    }
    let owner = settings["owner"].clone();
    if state
        .db
        .write(|conn| soh_core::schema::seed_owner(conn, &owner).map_err(soh_core::Error::from))
        .is_err()
    {
        if let Ok(raw) = serde_json::to_vec_pretty(&original_settings) {
            let _ = std::fs::write(&path, raw);
        }
        return internal();
    }
    let _ = std::fs::remove_file(code_path);
    let new_owner = match serde_json::from_value(owner) {
        Ok(owner) => owner,
        Err(_) => return internal(),
    };
    state.complete_setup(new_owner);
    let should_restart = state.config.config_path.as_deref() == Some(std::path::Path::new("/config/settings.json"))
        || std::env::var("SOH_SETUP_RESTART").is_ok_and(|v| v == "1");
    if should_restart {
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            std::process::exit(0);
        });
    }
    Json(json!({"ok":true,"restarting":should_restart})).into_response()
}

struct SeerrHttp {
    base: String,
    key: String,
}
impl SeerrHttp {
    fn new(url: &str, key: &str) -> Result<Self, &'static str> {
        let base = url.trim().trim_end_matches('/');
        let parsed = url::Url::parse(base).map_err(|_| "Check the old Seerr connection fields.")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !(12..=4096).contains(&key.len())
            || key.contains(['\r', '\n', '\0'])
        {
            return Err("Check the old Seerr connection fields.");
        }
        Ok(Self {
            base: base.into(),
            key: key.into(),
        })
    }
    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
        let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(15)))
            .map_err(|error| format!("The old app could not be reached: {error}"))?;
        let mut req = agent
            .get(&format!("{}/api/v1/{path}", self.base))
            .set("X-Api-Key", &self.key)
            .set("Accept", "application/json");
        for (k, v) in params {
            req = req.query(k, v);
        }
        let response = req.call().map_err(|_| "Could not read old Seerr. Check its address, administrator API key and network access.".to_string())?;
        let mut raw = Vec::new();
        response.into_reader().take(8_000_001).read_to_end(&mut raw).map_err(|_| "Could not read old Seerr. Check its address, administrator API key and network access.".to_string())?;
        if raw.len() > 8_000_000 {
            return Err("Could not read old Seerr. Check its address, administrator API key and network access.".into());
        }
        serde_json::from_slice(&raw)
            .map_err(|_| "The old server returned an unsupported Seerr response.".into())
    }
    fn pages(&self, path: &str) -> Result<Vec<Value>, String> {
        let mut rows = Vec::new();
        let mut offset = 0usize;
        while offset < 20000 {
            let data = self.get(
                path,
                &[("take", "100".into()), ("skip", offset.to_string())],
            )?;
            let page = data
                .get("results")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    "The old server returned an unsupported Seerr response.".to_string()
                })?;
            rows.extend(page.iter().cloned());
            offset += page.len();
            let total = data
                .pointer("/pageInfo/results")
                .and_then(Value::as_u64)
                .unwrap_or(rows.len() as u64) as usize;
            if page.is_empty() || offset >= total {
                break;
            }
        }
        Ok(rows)
    }
    fn snapshot(&self) -> Result<Value, String> {
        self.get("status", &[])?;
        let me = self.get("auth/me", &[])?;
        if me.get("permissions").and_then(Value::as_i64).unwrap_or(0) & 2 == 0 {
            return Err("Use an administrator API key so all request owners are included.".into());
        }
        let users=self.pages("user")?.into_iter().filter_map(|r| Some(json!({"id":r.get("id")?.as_i64()?,"name":r.get("displayName").or_else(||r.get("username")).and_then(Value::as_str).unwrap_or("Seerr member"),"identities":[]}))).collect::<Vec<_>>();
        let rows=self.pages("request")?.into_iter().map(|r| { let media=r.get("media").cloned().unwrap_or(Value::Null); let owner=r.get("requestedBy").cloned().unwrap_or(Value::Null); json!({"id":r.get("id"),"userId":owner.get("id"),"type":r.get("type"),"tmdbId":media.get("tmdbId").map(|v|v.to_string().trim_matches('"').to_string()).unwrap_or_default(),"status":r.get("status"),"mediaStatus":media.get("status"),"createdAt":r.get("createdAt"),"updatedAt":r.get("updatedAt").or_else(||r.get("createdAt")),"is4k":r.get("is4k").and_then(Value::as_bool).unwrap_or(false),"seasons":r.get("seasons").cloned().unwrap_or_else(||json!([]))}) }).collect::<Vec<_>>();
        let source = format!("seerr:{:x}", Sha256::digest(self.key.as_bytes()));
        Ok(
            json!({"source":source,"users":users,"rows":rows,"watchlist":[],"blocklist":[],"warnings":["Optional Seerr lists and account identities were not available from this connector preview."]}),
        )
    }
}

pub async fn seerr_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let Some(obj) = body
        .as_object()
        .filter(|o| o.len() == 2 && o.contains_key("url") && o.contains_key("apiKey"))
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the old Seerr connection fields.",
        );
    };
    let (url, key) = (
        obj["url"].as_str().unwrap_or("").to_string(),
        obj["apiKey"].as_str().unwrap_or("").to_string(),
    );
    let source = match SeerrHttp::new(&url, &key) {
        Ok(v) => v,
        Err(m) => return json_error(StatusCode::BAD_REQUEST, m),
    };
    let db = state.db.clone();
    blocking(move || {
        let snap = match source.snapshot() {
            Ok(v) => v,
            Err(m) => return json_error(StatusCode::BAD_GATEWAY, &m),
        };
        match db.write(|c| {
            soh_core::migration::preview_snapshot(
                c,
                actor.id,
                &snap,
                soh_core::auth::now_secs() as i64,
            )
            .map_err(|e| soh_core::Error::Invalid(e.message().into()))
        }) {
            Ok(v) => Json(v).into_response(),
            Err(soh_core::Error::Invalid(m)) => json_error(StatusCode::BAD_REQUEST, &m),
            Err(_) => internal(),
        }
    })
    .await
}

fn tmdb_item(config: &Value, key: &(String, String)) -> Option<Value> {
    let api = config.get("tmdb_key").and_then(Value::as_str)?;
    if api.is_empty() {
        return None;
    }
    let endpoint = if key.0 == "movie" { "movie" } else { "tv" };
    let response = ureq::get(&format!(
        "https://api.themoviedb.org/3/{endpoint}/{}",
        key.1
    ))
    .query("api_key", api)
    .call()
    .ok()?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(1_000_001)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 1_000_000 {
        return None;
    }
    let raw: Value = serde_json::from_slice(&bytes).ok()?;
    Some(
        json!({"provider":"tmdb","providerId":key.1,"kind":key.0,"title":raw.get("title").or_else(||raw.get("name")).and_then(Value::as_str).unwrap_or("Imported title"),"ref":format!("tmdb:{}:{}",key.0,key.1)}),
    )
}

pub async fn seerr_start(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(plan): Path<String>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let review = parse_body(&body);
    let db = state.db.clone();
    let config = state.config.raw.clone();
    blocking(move || {
        match db.write(|c| {
            soh_core::migration::apply_plan(
                c,
                actor.id,
                &plan,
                &review,
                &|k| tmdb_item(&config, k),
                soh_core::auth::now_secs() as i64,
            )
            .map_err(|e| soh_core::Error::Invalid(e.message().into()))
        }) {
            Ok(v) => Response::builder()
                .status(StatusCode::ACCEPTED)
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(v.to_string()))
                .unwrap(),
            Err(soh_core::Error::Invalid(m)) => json_error(StatusCode::BAD_REQUEST, &m),
            Err(_) => internal(),
        }
    })
    .await
}

struct HttpCutover;
impl HttpCutover {
    fn bytes(url: &str) -> Result<Vec<u8>, OnboardingError> {
        let response=soh_core::outbound::agent(0, Some(Duration::from_secs(15))).map_err(|_|OnboardingError::Invalid("The connector or publisher could not verify this series. Check its connection and try again.".into()))?.get(url).set("Accept","application/json,text/html").call().map_err(|_|OnboardingError::Invalid("The connector or publisher could not verify this series. Check its connection and try again.".into()))?;
        let mut raw = Vec::new();
        response
            .into_reader()
            .take(4_194_305)
            .read_to_end(&mut raw)
            .map_err(|e| OnboardingError::Internal(e.to_string()))?;
        if raw.len() > 4_194_304 {
            return Err(OnboardingError::Invalid("The connector or publisher could not verify this series. Check its connection and try again.".into()));
        }
        Ok(raw)
    }
}
impl CutoverSource for HttpCutover {
    fn connector_series(&self, url: &str) -> Result<Value, OnboardingError> {
        serde_json::from_slice(&Self::bytes(url)?)
            .map_err(|e| OnboardingError::Internal(e.to_string()))
    }
    fn connector_chapters(&self, url: &str) -> Result<Vec<Value>, OnboardingError> {
        let v: Value = serde_json::from_slice(&Self::bytes(url)?)
            .map_err(|e| OnboardingError::Internal(e.to_string()))?;
        Ok(v.as_array()
            .cloned()
            .or_else(|| v.get("content").and_then(Value::as_array).cloned())
            .unwrap_or_default())
    }
    fn native_series(&self, url: &str) -> Result<Value, OnboardingError> {
        let (source, canonical) = soh_core::native_reading::series_url(url)
            .map_err(|e| OnboardingError::Invalid(e.message().into()))?;
        let html = String::from_utf8(Self::bytes(&canonical)?)
            .map_err(|e| OnboardingError::Internal(e.to_string()))?;
        let item = soh_core::native_reading::extract_series(source, &html)
            .map_err(|e| OnboardingError::Invalid(e.message().into()))?;
        let key = soh_core::native_reading::series_key(source, &item.canonical);
        Ok(
            json!({"provider":"native-reading","providerId":key,"kind":source.kind(),"title":item.title,"description":item.description,"ref":format!("native-reading:{}:{}",source.kind(),key),"nativeSource":{"source":source.id(),"url":item.canonical,"key":key},"cover":item.cover}),
        )
    }
    fn native_chapters(&self, item: &Value) -> Result<Vec<Value>, OnboardingError> {
        let url = item
            .pointer("/nativeSource/url")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (source, canonical) = soh_core::native_reading::series_url(url)
            .map_err(|e| OnboardingError::Invalid(e.message().into()))?;
        let html = String::from_utf8(Self::bytes(&canonical)?)
            .map_err(|e| OnboardingError::Internal(e.to_string()))?;
        let rows = soh_core::native_reading::extract_chapter_list(source, &canonical, &html)
            .map_err(|e| OnboardingError::Invalid(e.message().into()))?;
        Ok(rows.into_iter().map(|r|json!({"id":r.identity.id,"number":r.identity.number,"url":r.identity.url,"name":r.name})).collect())
    }
}

pub async fn native_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    let config = state.config.raw.clone();
    blocking(move || {
        match db.write(|c| {
            soh_core::onboarding_ext::preview_native_cutover(
                c,
                &config,
                actor.id,
                identity,
                &HttpCutover,
                soh_core::auth::now_secs() as i64,
            )
            .map_err(|e| soh_core::Error::Invalid(e.message().into()))
        }) {
            Ok(v) => Json(v).into_response(),
            Err(soh_core::Error::Invalid(m)) => json_error(StatusCode::BAD_REQUEST, &m),
            Err(_) => internal(),
        }
    })
    .await
}