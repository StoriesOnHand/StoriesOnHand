//! Notification settings, browser push, reading access and reading-shelf HTTP routes.
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::error::Error;
use soh_core::notification_settings::{
    NotificationSettings, NotificationSettingsError, Principal as NotificationPrincipal,
};
use soh_core::reading_shelves::{ReadingShelfError, ReadingShelves};
use soh_core::webpush::{BrowserPush, PushSubscription, WebPushError};

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn typed_error(code: u16, message: &str) -> Response {
    if code >= 500 {
        json_error(status(code), GENERIC)
    } else {
        json_error(status(code), message)
    }
}

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn notification_error(error: NotificationSettingsError) -> Response {
    typed_error(error.status(), &error.to_string())
}

fn webpush_error(error: WebPushError) -> Response {
    typed_error(error.status(), &error.to_string())
}

fn shelf_error(error: ReadingShelfError) -> Response {
    typed_error(error.status(), error.message())
}

fn notification_principal(user: &soh_core::auth::User) -> NotificationPrincipal {
    NotificationPrincipal {
        id: user.id,
        is_admin: user.is_admin,
    }
}

async fn notification_settings(state: Arc<AppState>, ctx: SessionCtx, admin: bool) -> Response {
    let user = if admin {
        match administrator(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    } else {
        match principal(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    };
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match NotificationSettings::load(&directory, &secret)
            .and_then(|settings| settings.describe(&notification_principal(&user), admin))
        {
            Ok(value) => Json(value).into_response(),
            Err(error) => notification_error(error),
        }
    })
    .await
}

pub async fn user_notification_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    notification_settings(state, ctx, false).await
}

pub async fn admin_notification_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    notification_settings(state, ctx, true).await
}

async fn save_notification_channel(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Bytes,
    admin: bool,
) -> Response {
    let user = if admin {
        match administrator(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    } else {
        match principal(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    };
    let value = parse_body(&body);
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        let result = NotificationSettings::load(&directory, &secret).and_then(|mut settings| {
            settings.save_channel(&notification_principal(&user), &value, admin)
        });
        match result {
            Ok(identity) => {
                Json(json!({"id":identity,"message":"Notification channel saved."})).into_response()
            }
            Err(error) => notification_error(error),
        }
    })
    .await
}

pub async fn save_user_notification_channel(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    save_notification_channel(state, ctx, body, false).await
}
pub async fn save_admin_notification_channel(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    save_notification_channel(state, ctx, body, true).await
}

async fn delete_notification_channel(
    state: Arc<AppState>,
    ctx: SessionCtx,
    identity: String,
    admin: bool,
) -> Response {
    let user = if admin {
        match administrator(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    } else {
        match principal(&state, &ctx).await {
            Ok(user) => user,
            Err(response) => return response,
        }
    };
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        let result = NotificationSettings::load(&directory, &secret).and_then(|mut settings| {
            settings.delete(&notification_principal(&user), &identity, admin)
        });
        match result {
            Ok(()) => {
                Json(json!({"ok":true,"message":"Notification channel removed."})).into_response()
            }
            Err(error) => notification_error(error),
        }
    })
    .await
}

pub async fn delete_user_notification_channel(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    delete_notification_channel(state, ctx, identity, false).await
}
pub async fn delete_admin_notification_channel(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    delete_notification_channel(state, ctx, identity, true).await
}

pub async fn save_notification_server(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let url = body
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if body.as_object().is_none_or(|object| object.len() != 3) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose ntfy or Gotify and name the server.",
        );
    }
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        let result = NotificationSettings::load(&directory, &secret).and_then(|mut settings| {
            settings.save_server(&notification_principal(&user), &kind, &name, &url)
        });
        match result {
            Ok(identity) => {
                Json(json!({"id":identity,"message":"Notification server added."})).into_response()
            }
            Err(error) => notification_error(error),
        }
    })
    .await
}

pub async fn webpush_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match BrowserPush::load(&directory, &secret).and_then(|mut push| push.describe(user.id)) {
            Ok(value) => Json(value).into_response(),
            Err(error) => webpush_error(error),
        }
    })
    .await
}

pub async fn save_webpush(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(name) = body.get("name").and_then(Value::as_str).map(str::to_string) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Use a short name for this browser.",
        );
    };
    let subscription: PushSubscription = match body
        .get("subscription")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
    {
        Some(value) => value,
        None => return json_error(StatusCode::BAD_REQUEST, "The push endpoint is invalid."),
    };
    if body.as_object().is_none_or(|object| object.len() != 2) {
        return json_error(StatusCode::BAD_REQUEST, "The push endpoint is invalid.");
    }
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || match BrowserPush::load(&directory, &secret).and_then(|mut push| push.save(user.id, &name, subscription)) {
        Ok(identity) => Json(json!({"id":identity,"message":"Browser notifications enabled. Private details stay in your signed-in inbox."})).into_response(),
        Err(error) => webpush_error(error),
    }).await
}

pub async fn delete_webpush(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let directory = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match BrowserPush::load(&directory, &secret)
            .and_then(|mut push| push.remove(user.id, &identity))
        {
            Ok(()) => Json(json!({"ok":true})).into_response(),
            Err(error) => webpush_error(error),
        }
    })
    .await
}

fn encoded_error(code: u16, message: &str) -> Error {
    Error::Invalid(format!("__HTTP:{code}:{message}"))
}
fn db_result(result: soh_core::Result<Value>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(Error::Invalid(message)) if message.starts_with("__HTTP:") => {
            let (code, text) = message[7..].split_once(':').unwrap_or(("500", GENERIC));
            typed_error(code.parse().unwrap_or(500), text)
        }
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

async fn reading_access_operation(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Value,
    operation: fn(
        &rusqlite::Connection,
        &soh_core::auth::User,
        &Value,
    ) -> Result<Value, soh_core::provider_integrations::TypedError>,
    created: bool,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let response = blocking(move || {
        let result = db.write(|conn| {
            operation(conn, &user, &body)
                .map_err(|error| encoded_error(error.status(), error.message()))
        });
        db_result(result)
    })
    .await;
    if created && response.status() == StatusCode::OK {
        let (mut parts, body) = response.into_parts();
        parts.status = StatusCode::CREATED;
        Response::from_parts(parts, body)
    } else {
        response
    }
}

pub async fn reading_access_overview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    reading_access_operation(
        state,
        ctx,
        json!({}),
        soh_core::provider_integrations::reading_access_overview,
        false,
    )
    .await
}
pub async fn grant_reading_access(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    reading_access_operation(
        state,
        ctx,
        parse_body(&body),
        soh_core::provider_integrations::grant_reading_folder,
        true,
    )
    .await
}
pub async fn revoke_reading_access(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    reading_access_operation(
        state,
        ctx,
        json!({"grantId":identity}),
        soh_core::provider_integrations::revoke_reading_folder,
        false,
    )
    .await
}
pub async fn save_reading_exception(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    reading_access_operation(
        state,
        ctx,
        parse_body(&body),
        soh_core::provider_integrations::save_reading_exception,
        false,
    )
    .await
}
pub async fn revoke_reading_exception(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    reading_access_operation(
        state,
        ctx,
        json!({"exceptionId":identity}),
        soh_core::provider_integrations::revoke_reading_exception,
        false,
    )
    .await
}

async fn shelf_read(
    state: Arc<AppState>,
    ctx: SessionCtx,
    shelf: Option<i64>,
    export: bool,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let shelves = match ReadingShelves::new(&conn) {
            Ok(value) => value,
            Err(error) => return shelf_error(error),
        };
        let value = match shelf {
            None => shelves.list(user.id).map(|items| json!({"shelves":items})),
            Some(identity) if export => shelves.export(user.id, identity),
            Some(identity) => shelves
                .items(user.id, identity)
                .map(|items| json!({"items":items})),
        };
        match value {
            Ok(value) => {
                let mut response = Json(value).into_response();
                if export {
                    response.headers_mut().insert(
                        header::CONTENT_DISPOSITION,
                        header::HeaderValue::from_static(
                            "attachment; filename=\"reading-shelf.json\"",
                        ),
                    );
                }
                response
            }
            Err(error) => shelf_error(error),
        }
    })
    .await
}

pub async fn list_shelves(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    shelf_read(state, ctx, None, false).await
}
pub async fn shelf_items(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    shelf_read(state, ctx, Some(identity), false).await
}
pub async fn export_shelf(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    shelf_read(state, ctx, Some(identity), true).await
}

async fn shelf_write(
    state: Arc<AppState>,
    ctx: SessionCtx,
    operation: impl FnOnce(&ReadingShelves<'_>, i64) -> Result<Value, ReadingShelfError>
    + Send
    + 'static,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let shelves = ReadingShelves::new(conn)
                .map_err(|error| encoded_error(error.status(), error.message()))?;
            operation(&shelves, user.id)
                .map_err(|error| encoded_error(error.status(), error.message()))
        });
        db_result(result)
    })
    .await
}

pub async fn create_shelf(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let body = parse_body(&body);
    if body.as_object().is_none_or(|object| object.len() != 1) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter a shelf name of up to 64 characters.",
        );
    }
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    shelf_write(state, ctx, move |shelves, user| shelves.create(user, &name)).await
}
pub async fn remove_shelf(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let body = parse_body(&body);
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if body.as_object().is_none_or(|object| object.len() != 1) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter the shelf name to remove this list.",
        );
    }
    shelf_write(state, ctx, move |shelves, user| {
        shelves
            .remove(user, identity, &name)
            .map(|_| json!({"ok":true}))
    })
    .await
}
pub async fn set_shelf_title(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let body = parse_body(&body);
    let catalog = body.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
    let enabled = body.get("enabled").and_then(Value::as_bool);
    if body.as_object().is_none_or(|object| object.len() != 2) || enabled.is_none() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a readable title and shelf state.",
        );
    }
    shelf_write(state, ctx, move |shelves, user| {
        shelves
            .set_title(user, identity, catalog, enabled.unwrap())
            .map(|_| json!({"ok":true}))
    })
    .await
}
pub async fn import_shelf(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let body = parse_body(&body);
    let manifest = body.get("manifest").cloned().unwrap_or(Value::Null);
    let apply = body.get("apply").and_then(Value::as_bool);
    if body.as_object().is_none_or(|object| object.len() != 2) || apply.is_none() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a Stories on Hand reading-shelf file containing up to 500 public catalog IDs.",
        );
    }
    shelf_write(state, ctx, move |shelves, user| {
        shelves.import(user, identity, &manifest, apply.unwrap())
    })
    .await
}
