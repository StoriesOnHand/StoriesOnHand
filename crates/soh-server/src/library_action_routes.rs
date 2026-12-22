//! Administrative library configuration and action HTTP adapters.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn typed_error(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, message)
    }
}

/// `POST /api/admin/library/inventory/refresh` with optional
/// `scope=item|filter|all`. The bare route keeps the scheduled response for
/// compatibility; scoped requests synchronously check only the selected
/// items and persist a per-item rescan record.
pub async fn inventory_refresh(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    if state
        .config
        .raw
        .pointer("/library_inventory/enabled")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Library matching is not enabled in this deployment.",
        );
    }
    let payload = parse_body(&body);
    let scope = payload
        .get("scope")
        .and_then(Value::as_str)
        .or_else(|| query.get("scope").map(String::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let Some(scope) = scope else {
        return (
            StatusCode::ACCEPTED,
            Json(json!({"ok":true,"message":"Library matching refresh scheduled."})),
        )
            .into_response();
    };
    if !matches!(scope.as_str(), "item" | "filter" | "all") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a rescan scope: item, filter or all.",
        );
    }
    let db = state.db.clone();
    let lookup = query.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            let mut filter = soh_core::saved_filters::validate_query(&json!({}))
                .map_err(soh_core::Error::Invalid)?;
            let ids: Vec<i64> = match scope.as_str() {
                "item" => {
                    let raw = payload
                        .get("catalogId")
                        .or_else(|| payload.get("itemId"))
                        .and_then(|value| {
                            value
                                .as_i64()
                                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
                        })
                        .or_else(|| {
                            lookup
                                .get("catalogId")
                                .or_else(|| lookup.get("itemId"))
                                .and_then(|text| text.trim().parse().ok())
                        });
                    let Some(catalog_id) = raw.filter(|value| *value > 0) else {
                        return Err(soh_core::Error::Invalid(
                            "Choose a library item to rescan.".into(),
                        ));
                    };
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM catalog WHERE id=?)",
                            [catalog_id],
                            |row| row.get(0),
                        )
                        .map_err(|_| soh_core::Error::Database(rusqlite::Error::InvalidQuery))?;
                    if !exists {
                        return Err(soh_core::Error::Invalid("Title not found.".into()));
                    }
                    vec![catalog_id]
                }
                "filter" => {
                    if let Some(raw) = payload
                        .get("filter")
                        .or_else(|| payload.get("query"))
                        .filter(|value| !value.is_null())
                    {
                        let parsed = if let Some(text) = raw.as_str() {
                            serde_json::from_str::<Value>(text).map_err(|_| {
                                soh_core::Error::Invalid("Choose valid filter fields.".into())
                            })?
                        } else {
                            raw.clone()
                        };
                        filter = soh_core::saved_filters::validate_query(&parsed)
                            .map_err(soh_core::Error::Invalid)?;
                    } else if let Some(id) = payload
                        .get("filterId")
                        .and_then(Value::as_i64)
                        .or_else(|| {
                            lookup
                                .get("filterId")
                                .and_then(|text| text.trim().parse::<i64>().ok())
                        })
                    {
                        let saved = soh_core::saved_filters::get(conn, actor.id, id)
                            .map_err(soh_core::Error::Invalid)?;
                        filter = soh_core::saved_filters::validate_query(
                            saved.get("query").unwrap_or(&json!({})),
                        )
                        .map_err(soh_core::Error::Invalid)?;
                    } else {
                        let mut q = lookup.clone();
                        if let Some(preset) = payload.get("preset").and_then(Value::as_str) {
                            q.insert("preset".into(), preset.to_string());
                        }
                        for key in [
                            "state",
                            "profile",
                            "folder",
                            "addedFrom",
                            "addedTo",
                            "minSize",
                            "maxSize",
                            "monitored",
                            "q",
                            "availability",
                            "kind",
                            "tags",
                        ] {
                            if let Some(value) = payload.get(key) {
                                let text = match value {
                                    Value::String(text) => text.clone(),
                                    Value::Bool(value) => value.to_string(),
                                    Value::Number(value) => value.to_string(),
                                    Value::Array(items) => items
                                        .iter()
                                        .filter_map(|item| {
                                            item.as_str().map(str::to_string).or_else(|| {
                                                item.as_i64().map(|n| n.to_string())
                                            })
                                        })
                                        .collect::<Vec<_>>()
                                        .join(","),
                                    _ => String::new(),
                                };
                                if !text.is_empty() {
                                    q.insert(key.into(), text);
                                }
                            }
                        }
                        filter = crate::library_routes::resolve_filter(conn, actor.id, &q)
                            .map_err(soh_core::Error::Invalid)?;
                    }
                    crate::library_routes::matching_catalog_ids(conn, actor.id, &filter)
                        .map_err(soh_core::Error::Invalid)?
                }
                _ => {
                    let mut stmt = conn
                        .prepare(
                            "SELECT DISTINCT catalog_id FROM request WHERE owner_id=? ORDER BY catalog_id",
                        )
                        .map_err(|_| soh_core::Error::Database(rusqlite::Error::InvalidQuery))?;
                    let rows = stmt
                        .query_map([actor.id], |row| row.get::<_, i64>(0))
                        .map_err(|_| soh_core::Error::Database(rusqlite::Error::InvalidQuery))?;
                    rows.filter_map(Result::ok).collect()
                }
            };
            soh_core::rescan::run(conn, &actor, &scope, &ids, &filter)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(value) => (StatusCode::ACCEPTED, Json(value)).into_response(),
            Err(soh_core::Error::Invalid(message)) => {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/library/mappings`.
pub async fn mappings_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let roots = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    blocking(move || {
        match db.write(|conn| {
            let value = soh_core::settings_ext::load_inventory_settings(conn, &roots)
                .map_err(|error| soh_core::Error::Invalid(error.message().into()))?;
            Ok(soh_core::settings_ext::describe_inventory_settings(
                value.as_ref(),
                &roots,
                false,
            ))
        }) {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/library/mappings`.
pub async fn mappings_save(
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
    let roots = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::settings_ext::save_inventory_settings(
            &conn,
            &body,
            &roots,
            true,
            Some(actor.id),
        ) {
            Ok(mut value) => {
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "message".into(),
                        json!("Library mappings saved. Existing files are unchanged."),
                    );
                }
                Json(value).into_response()
            }
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

async fn folder_profiles(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Bytes,
    apply: bool,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let profiles = match soh_core::web_settings::FolderProfiles::new(&conn) {
            Ok(profiles) => profiles,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let result = if apply {
            profiles.apply(actor.id, &body)
        } else {
            profiles.preview(actor.id, &body)
        };
        match result {
            Ok(value) => Json(value).into_response(),
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

/// `POST /api/admin/folders/profiles/preview`.
pub async fn folder_profiles_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    folder_profiles(state, ctx, body, false).await
}

/// `POST /api/admin/folders/profiles/apply`.
pub async fn folder_profiles_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    folder_profiles(state, ctx, body, true).await
}
