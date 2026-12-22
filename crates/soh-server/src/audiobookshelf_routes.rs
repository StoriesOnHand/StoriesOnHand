//! Audiobookshelf administrator HTTP adapters backed by `soh-core`.

use std::{io::Read, sync::Arc};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Path, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use crate::{
    admin_routes::{administrator, json_error, parse_body},
    app::{AppState, SessionCtx},
};
use soh_core::audiobookshelf::{AudiobookshelfError, AudiobookshelfTransport};

const GENERIC: &str = "The requested page or operation is unavailable.";

struct HttpTransport {
    base: String,
    key: String,
}

impl AudiobookshelfTransport for HttpTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        params: &Value,
        body: &Value,
    ) -> Result<Value, AudiobookshelfError> {
        if self.base.is_empty() || self.key.is_empty() {
            return Err(AudiobookshelfError::Conflict(
                "Configure Audiobookshelf before using this feature.".into(),
            ));
        }
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(std::time::Duration::from_secs(15))
            .build();
        let url = format!("{}{}", self.base.trim_end_matches('/'), path);
        let mut request = match method {
            "GET" => agent.get(&url),
            "POST" => agent.post(&url),
            "PATCH" => agent.request("PATCH", &url),
            _ => {
                return Err(AudiobookshelfError::Invalid(
                    "Choose a supported Audiobookshelf action.".into(),
                ));
            }
        }
        .set("Authorization", &format!("Bearer {}", self.key))
        .set("Accept", "application/json");
        if let Some(values) = params.as_object() {
            for (key, value) in values {
                request = request.query(key, value.to_string().trim_matches('"'));
            }
        }
        let result = if method == "GET" {
            request.call()
        } else {
            request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string())
        }
        .map_err(|_| {
            AudiobookshelfError::Service(
                "Audiobookshelf is unavailable. Check its connection and try again.".into(),
            )
        })?;
        let mut raw = Vec::new();
        result
            .into_reader()
            .take(4_000_001)
            .read_to_end(&mut raw)
            .map_err(|error| AudiobookshelfError::Internal(error.to_string()))?;
        if raw.len() > 4_000_000 {
            return Err(AudiobookshelfError::Service(
                "Audiobookshelf returned too much data.".into(),
            ));
        }
        serde_json::from_slice(&raw).map_err(|_| {
            AudiobookshelfError::Service("Audiobookshelf returned unreadable data.".into())
        })
    }
}

fn transport(conn: &rusqlite::Connection) -> Result<HttpTransport, AudiobookshelfError> {
    let settings = soh_core::audiobookshelf::service_settings(conn)?;
    Ok(HttpTransport {
        base: settings["url"].as_str().unwrap_or("").to_string(),
        key: settings["api_key"].as_str().unwrap_or("").to_string(),
    })
}

fn error_response(error: AudiobookshelfError) -> Response {
    json_error(
        StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        error.message(),
    )
}

pub async fn settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            let remote = transport(conn).map_err(|error| {
                soh_core::Error::Invalid(format!("{}:{}", error.status(), error.message()))
            })?;
            soh_core::audiobookshelf::save_settings(conn, &actor, body, &remote).map_err(|error| {
                soh_core::Error::Invalid(format!("{}:{}", error.status(), error.message()))
            })
        })
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(soh_core::Error::Invalid(message))) => {
            let (code, message) = message.split_once(':').unwrap_or(("500", GENERIC));
            json_error(
                StatusCode::from_u16(code.parse().unwrap_or(500))
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                message,
            )
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(action): Path<String>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let Some(object) = parsed.as_object() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a supported audiobook action.",
        );
    };
    if !matches!(action.as_str(), "refresh" | "rescan")
        || object.keys().any(|key| key != "libraryId")
        || (action == "refresh" && !object.is_empty())
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a supported audiobook action.",
        );
    }
    let mut payload = parsed;
    payload["action"] = json!(action);
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db
            .lock_writer()
            .map_err(|_| AudiobookshelfError::Internal(GENERIC.into()))?;
        let remote = transport(&conn)?;
        soh_core::audiobookshelf::action(&conn, &actor, payload, &remote)
    })
    .await
    {
        Ok(Ok(value)) => (StatusCode::ACCEPTED, Json(value)).into_response(),
        Ok(Err(error)) => error_response(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn metadata(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    method: Method,
    Path(identity): Path<String>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let mut payload = if method == Method::POST {
        parse_body(&body)
    } else {
        json!({})
    };
    let Some(object) = payload.as_object_mut() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the audiobook metadata edit.",
        );
    };
    if method == Method::POST
        && object
            .keys()
            .any(|key| !matches!(key.as_str(), "changes" | "confirm" | "preview"))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the audiobook metadata edit.",
        );
    }
    object.insert("identity".into(), json!(identity));
    if object.remove("preview").is_some() {
        object.insert("confirm".into(), json!(true));
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db
            .read()
            .map_err(|_| AudiobookshelfError::Internal(GENERIC.into()))?;
        let remote = transport(&conn)?;
        soh_core::audiobookshelf::metadata(&conn, &actor, payload, &remote)
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => error_response(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
