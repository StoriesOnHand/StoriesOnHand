//! OpenID Connect login start and callback routes.
//!
//! The browser is redirected to the provider with PKCE (`S256`), a one-time
//! state and a nonce. The callback consumes the pending flow, exchanges the
//! code, verifies the ID token against the provider JWKS and then links or
//! provisions a regular account before setting the normal local session.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use crate::app::{AppState, now_unix};
use crate::auth_routes::{ClientPeer, with_cookie};

const GENERIC: &str = "The requested page or operation is unavailable.";
const FLOW_SECONDS: u64 = 600;

#[derive(Debug, Clone)]
pub struct OidcFlow {
    pub verifier: String,
    pub nonce: String,
    pub redirect_uri: String,
    pub expires: Instant,
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

fn redirect(location: &str) -> Response {
    no_store(
        Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, location)
            .body(axum::body::Body::empty())
            .unwrap(),
    )
}

fn url_base(state: &AppState) -> String {
    soh_core::admin::access_policy(&state.config).url_base
}

fn redirect_uri(state: &AppState) -> String {
    format!(
        "{}{}/api/auth/oidc/callback",
        state.config.public_url.trim_end_matches('/'),
        url_base(state)
    )
}

/// `GET /api/auth/oidc/start`
pub async fn start(
    State(state): State<Arc<AppState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
) -> Response {
    let config = soh_core::oidc::oidc_config(&state.config);
    if !config.enabled || config.discovery_url.is_empty() || config.client_id.is_empty() {
        return error_response(StatusCode::NOT_FOUND, GENERIC);
    }
    let address = crate::auth_routes::client_address(&state, &headers, peer);
    {
        let key = format!("oidc:{address}");
        let mut attempts = state.attempts.lock().await;
        if !attempts.allow(&[(&key, 30usize)]) {
            return error_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many sign-in attempts. Please try again in 15 minutes.",
            );
        }
    }
    let discovery_url = config.discovery_url.clone();
    let discovered = tokio::task::spawn_blocking(move || soh_core::oidc::discover(&discovery_url)).await;
    let meta = match discovered {
        Ok(Ok(meta)) => meta,
        _ => {
            return error_response(
                StatusCode::BAD_GATEWAY,
                "Single sign-on is not available right now. Please try again.",
            )
        }
    };
    let flow_state = soh_core::auth::url_token(32);
    let nonce = soh_core::auth::url_token(24);
    let verifier = soh_core::auth::url_token(32);
    let callback = redirect_uri(&state);
    let location = soh_core::oidc::authorization_url(
        &meta,
        &config,
        &callback,
        &flow_state,
        &nonce,
        &verifier,
    );
    {
        let mut flows = state.oidc_flows.lock().await;
        let now = Instant::now();
        flows.retain(|_, flow| flow.expires > now);
        if flows.len() >= 500 {
            return error_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Please try signing in again shortly.",
            );
        }
        flows.insert(
            flow_state,
            OidcFlow {
                verifier,
                nonce,
                redirect_uri: callback,
                expires: now + Duration::from_secs(FLOW_SECONDS),
            },
        );
    }
    redirect(&location)
}

fn flow_error(state: &AppState) -> Response {
    redirect(&format!("{}/login?error=oidc", url_base(state)))
}

/// `GET /api/auth/oidc/callback` — authorization code callback.
pub async fn callback(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let config = soh_core::oidc::oidc_config(&state.config);
    if !config.enabled || config.discovery_url.is_empty() || config.client_id.is_empty() {
        return error_response(StatusCode::NOT_FOUND, GENERIC);
    }
    let Some(flow_state) = query.get("state").filter(|value| !value.is_empty()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "The sign-in request expired. Please try again.",
        );
    };
    let flow = {
        let mut flows = state.oidc_flows.lock().await;
        flows.remove(flow_state)
    };
    let Some(flow) = flow.filter(|flow| flow.expires > Instant::now()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "The sign-in request expired. Please try again.",
        );
    };
    if query.get("error").is_some() {
        return flow_error(&state);
    }
    let Some(code) = query.get("code").filter(|code| !code.is_empty() && code.len() <= 4096) else {
        return error_response(StatusCode::BAD_REQUEST, "The sign-in response was incomplete.");
    };
    let code = code.clone();
    let config_for_task = config.clone();
    let verified = tokio::task::spawn_blocking(move || -> Result<soh_core::oidc::Claims, String> {
        let meta = soh_core::oidc::discover(&config_for_task.discovery_url)?;
        let id_token = soh_core::oidc::exchange_code(
            &meta,
            &config_for_task,
            &code,
            &flow.redirect_uri,
            &flow.verifier,
        )?;
        let jwks = soh_core::oidc::fetch_jwks(&meta.jwks_uri)?;
        soh_core::oidc::verify_id_token(
            &id_token,
            &jwks,
            &config_for_task,
            &meta.issuer,
            &flow.nonce,
            soh_core::auth::now_secs(),
        )
    })
    .await;
    let claims = match verified {
        Ok(Ok(claims)) => claims,
        _ => return flow_error(&state),
    };
    let db = state.db.clone();
    let config_for_task = config.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        soh_core::oidc::resolve_oidc_identity(&db, &config_for_task, &claims)
    })
    .await;
    let user_id = match resolved {
        Ok(Ok(user_id)) => user_id,
        _ => return flow_error(&state),
    };
    let db = state.db.clone();
    let session = tokio::task::spawn_blocking(move || -> soh_core::Result<Map<String, Value>> {
        let token = soh_core::auth::mint_local_session(&db, user_id)?;
        let mut session = Map::new();
        session.insert("user_id".into(), json!(user_id));
        session.insert("local_session".into(), json!(token));
        session.insert("csrf".into(), json!(soh_core::auth::url_token(24)));
        Ok(session)
    })
    .await;
    let session = match session {
        Ok(Ok(session)) => session,
        _ => return error_response(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    soh_core::oidc::audit_link(
        &state.db,
        Some(user_id),
        "oidc.login",
        json!({"at": now_unix()}),
    );
    let target = format!("{}/", url_base(&state));
    let response = redirect(&target);
    with_cookie(&state, response, &session)
}
