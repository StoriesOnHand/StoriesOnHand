//! Integration, administrator utility, and account-device HTTP adapters.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Query, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use rand::RngCore;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use soh_core::reading_identity::ReadingProfiles;

use crate::{
    admin_routes::{administrator, json_error, parse_body, principal},
    app::{AppState, SessionCtx},
};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

fn core_error(code: u16, message: &str) -> Response {
    json_error(status(code), message)
}

fn query_value(query: HashMap<String, String>) -> Value {
    Value::Object(
        query
            .into_iter()
            .map(|(key, raw)| {
                let value = raw
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or(Value::String(raw));
                (key, value)
            })
            .collect(),
    )
}

/// `GET /api/admin/audiobookshelf`.
pub async fn audiobookshelf_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| (500, GENERIC.to_string()))?;
        soh_core::audiobookshelf::status(&conn, &actor, json!({}))
            .map_err(|error| (error.status(), error.message().to_string()))
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err((code, message))) => core_error(code, &message),
        Err(_) => internal(),
    }
}

/// `GET /api/admin/audiobookshelf/books`.
pub async fn audiobookshelf_books(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let params = query_value(query);
    match tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| (500, GENERIC.to_string()))?;
        soh_core::audiobookshelf::books(&conn, &actor, params)
            .map_err(|error| (error.status(), error.message().to_string()))
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err((code, message))) => core_error(code, &message),
        Err(_) => internal(),
    }
}

/// `POST /api/admin/release-feed`.
pub async fn release_feed(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the release monitoring setting.",
        );
    };
    if object.len() != 1 || !object.get("enabled").is_some_and(Value::is_boolean) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the release monitoring setting.",
        );
    }
    let enabled = body["enabled"].as_bool().unwrap();
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            conn.execute(
                "INSERT INTO engine_setting VALUES('release-feed-enabled',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [if enabled { "true" } else { "false" }],
            )?;
            Ok(())
        })
    })
    .await
    {
        Ok(Ok(())) => Json(json!({
            "ok": true,
            "enabled": enabled,
            "message": if enabled { "New-release monitoring enabled." } else { "New-release monitoring paused. Scheduled searches continue." }
        }))
        .into_response(),
        _ => internal(),
    }
}

/// `POST /api/admin/profiles/reading`.
pub async fn save_reading_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let definition = body.get("definition").cloned().unwrap_or(Value::Null);
    let path = state.db.path().to_path_buf();
    match tokio::task::spawn_blocking(move || {
        let conn = Connection::open(path).map_err(|error| error.to_string())?;
        let mut profiles = ReadingProfiles::new(conn)?;
        profiles.save(&kind, &definition)?;
        profiles.all()
    })
    .await
    {
        Ok(Ok(reading)) => Json(json!({"ok":true,"reading":reading,"message":"Reading preferences saved. Existing library files are kept."})).into_response(),
        Ok(Err(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => internal(),
    }
}

/// `GET`, `POST`, and `DELETE /api/account/reading-devices`.
pub async fn reading_devices(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    method: Method,
    body: Bytes,
) -> Response {
    let actor = match principal(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let public_url = state.config.public_url.trim_end_matches('/').to_string();
    let enabled = public_url.starts_with("https://");
    let opds_url = format!("{public_url}/api/opds");
    if method == Method::GET {
        return match tokio::task::spawn_blocking(move || {
            let conn = db.read()?;
            let now = soh_core::auth::now_secs() as i64;
            let mut statement = conn.prepare("SELECT id,label,expires FROM reader_device WHERE owner_id=? AND expires>? ORDER BY expires DESC")?;
            let items = statement
                .query_map(params![actor.id, now], |row| Ok(json!({"id":row.get::<_,String>(0)?,"label":row.get::<_,String>(1)?,"expires":row.get::<_,i64>(2)?})))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, soh_core::Error>(items)
        })
        .await
        {
            Ok(Ok(items)) => Json(json!({"enabled":enabled,"url":opds_url,"items":items})).into_response(),
            _ => internal(),
        };
    }

    let body = parse_body(&body);
    if method == Method::DELETE {
        let identity = body
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let valid = identity.len() == 28
            && identity.starts_with("soh-")
            && identity[4..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
        if body.as_object().is_none_or(|object| object.len() != 1) || !valid {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose one of your reading devices.",
            );
        }
        return match tokio::task::spawn_blocking(move || {
            db.write(|conn| {
                conn.execute(
                    "DELETE FROM reader_device WHERE owner_id=? AND id=?",
                    params![actor.id, identity],
                )?;
                Ok(())
            })
        })
        .await
        {
            Ok(Ok(())) => Json(json!({"ok":true})).into_response(),
            _ => internal(),
        };
    }

    if !enabled {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Use your HTTPS address to connect a reading app.",
        );
    }
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if body.as_object().is_none_or(|object| object.len() != 1)
        || label.is_empty()
        || label.chars().count() > 64
        || label.chars().any(|character| character < ' ')
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter a device name of up to 64 characters.",
        );
    }
    let mut id_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut id_bytes);
    let identity = format!(
        "soh-{}",
        id_bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let password = soh_core::auth::url_token(32);
    let digest = soh_core::auth::session_digest(&password);
    let expires = soh_core::auth::now_secs() as i64 + 90 * 86400;
    let response_identity = identity.clone();
    match tokio::task::spawn_blocking(move || db.write(|conn| {
        let now = soh_core::auth::now_secs() as i64;
        conn.execute("DELETE FROM reader_device WHERE owner_id=? AND expires<=?", params![actor.id, now])?;
        let count: i64 = conn.query_row("SELECT count(*) FROM reader_device WHERE owner_id=?", [actor.id], |row| row.get(0))?;
        if count >= 12 {
            return Err(soh_core::Error::Invalid("Remove a reading device before adding another.".into()));
        }
        conn.execute("INSERT INTO reader_device VALUES(?,?,?,?,?)", params![identity, actor.id, label, digest, expires])?;
        Ok(())
    })).await {
        Ok(Ok(())) => (StatusCode::CREATED, Json(json!({"username":response_identity,"password":password,"url":opds_url,"expires":expires}))).into_response(),
        Ok(Err(soh_core::Error::Invalid(message))) => json_error(StatusCode::CONFLICT, &message),
        _ => internal(),
    }
}

/// Compatibility alias for `POST /api/webpush/remove`.
pub async fn webpush_remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match principal(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let identity = parse_body(&body)
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if identity.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Choose a browser subscription.");
    }
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    match tokio::task::spawn_blocking(move || {
        let mut push = soh_core::webpush::BrowserPush::load(&dir, &secret)?;
        push.remove(actor.id, &identity)
    })
    .await
    {
        Ok(Ok(())) => {
            Json(json!({"ok":true,"message":"Browser notifications removed."})).into_response()
        }
        Ok(Err(error)) => core_error(error.status(), &error.to_string()),
        Err(_) => internal(),
    }
}
