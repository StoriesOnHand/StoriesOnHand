//! Administrator-confirmed update installation and restart actions.
//!
//! Stories on Hand never modifies its own container files. Installation runs
//! an explicitly configured helper (no shell, no PATH lookup) and a restart
//! only stops the process when an external supervisor can bring it back.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::config::Config;
use soh_core::db::Db;

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn env_get(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

pub fn is_container() -> bool {
    soh_core::updates::running_in_container()
}

pub fn restart_allowed(config: &Config) -> bool {
    soh_core::updates::restart_allowed(
        &config.raw,
        config.config_path.as_deref(),
        is_container(),
        env_get,
    )
}

pub fn helper_available(config: &Config) -> bool {
    soh_core::updates::helper_path(&config.raw, env_get).is_some()
}

/// Capabilities included with `/api/updates` so the UI can offer only actions
/// this deployment can safely perform.
pub fn capabilities(config: &Config) -> Value {
    let container = is_container();
    json!({
        "container": container,
        "installSupported": helper_available(config),
        "restartSupported": restart_allowed(config),
        "channel": soh_core::updates::channel(&config.raw),
        "availableChannels": soh_core::updates::CHANNELS
    })
}

pub fn decorate(mut snapshot: Value, config: &Config) -> Value {
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("capabilities".into(), capabilities(config));
    }
    snapshot
}

fn stored(db: &Db, key: &str) -> Option<Value> {
    let conn = db.read().ok()?;
    let raw: Option<String> = conn
        .query_row("SELECT value FROM engine_setting WHERE key=?", [key], |row| {
            row.get(0)
        })
        .optional()
        .ok()
        .flatten();
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

fn store(db: &Db, key: &str, value: &Value) -> Result<(), String> {
    db.write(|conn| {
        conn.execute(
            "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![key, value.to_string()],
        )?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

/// Check for a release now, throttled so repeated clicks do not fetch in a loop.
/// The timestamp is claimed before the fetch so concurrent requests do not
/// all hit the update service.
pub fn refresh_now(config: &Config, db: &Db) -> Result<String, String> {
    let now = now_epoch();
    if let Some(previous) = stored(db, "update-manual-check-at")
        .and_then(|value| value.as_i64())
    {
        if now.saturating_sub(previous) < 30 {
            return Ok("update check throttled".into());
        }
    }
    let _ = store(db, "update-manual-check-at", &json!(now));
    crate::workers::tick_once("updates", config, db)
}

fn run_helper(helper: &PathBuf, args: &[&str], envs: &[(&str, String)], timeout: Duration) -> Result<(), String> {
    let mut command = Command::new(helper);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("The update helper could not start: {error}"))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!(
                    "The update helper exited with status {}.",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("The update helper timed out and was stopped.".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(format!("The update helper could not be observed: {error}")),
        }
    }
}

/// `POST /api/admin/updates/install` with `{"confirm": true, "version": "..."}`.
pub async fn install(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    if body.get("confirm").and_then(Value::as_bool) != Some(true) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm the update before installing it.",
        );
    }
    let requested = match body.get("version") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.trim().to_string()),
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose a release version to install."),
    };
    let config = (*state.config).clone();
    let db = state.db.clone();
    let container = is_container();
    let helper = soh_core::updates::helper_path(&config.raw, env_get);
    let Some(helper) = helper else {
        let message = if container {
            "Stories on Hand is running in a container and will not modify container files. Pull the updated image and recreate the stack, or configure updates.command for an approved host-side helper."
        } else {
            "No in-app update helper is configured. Set updates.command to an absolute helper executable that installs the requested release, then try again."
        };
        return json_error(StatusCode::CONFLICT, message);
    };
    let installed = soh_core::updates::installed_version(&config.raw);
    let manifest = stored(&db, "update-manifest").or_else(|| {
        stored(&db, "update-state").and_then(|state| state.get("manifest").cloned())
    });
    let Some(manifest) = manifest else {
        return json_error(
            StatusCode::CONFLICT,
            "Check for updates before installing. No release manifest is saved yet.",
        );
    };
    let target = match soh_core::updates::plan_install(&installed, &manifest, requested.as_deref()) {
        Ok(version) => version,
        Err(message) => return json_error(StatusCode::CONFLICT, &message),
    };
    let helper_for_work = helper.clone();
    let target_for_work = target.clone();
    let installed_for_work = installed.clone();
    let result = tokio::task::spawn_blocking(move || {
        let envs = [
            ("SOH_UPDATE_VERSION", target_for_work.clone()),
            ("SOH_UPDATE_INSTALLED", installed_for_work.clone()),
            ("SOH_UPDATE_CONTAINER", if container { "1" } else { "0" }.to_string()),
        ];
        run_helper(
            &helper_for_work,
            &["install", &target_for_work],
            &envs,
            Duration::from_secs(60),
        )
    })
    .await;
    match result {
        Ok(Ok(())) => {
            let record = json!({
                "installedVersion": target,
                "previousVersion": installed,
                "installedAt": now_epoch(),
                "restartRequired": true
            });
            if let Err(message) = store(&db, "update-install-state", &record) {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, &message);
            }
            let _ = db.write(|conn| {
                soh_core::notifications::automation_event(
                    conn,
                    "update",
                    "Application update installed",
                    &format!("Stories on Hand {target} was installed; restart to use it."),
                    None,
                    &format!("update:{target}:{}", now_epoch()),
                )
                .map_err(soh_core::Error::Invalid)
            });
            Json(json!({
                "ok": true,
                "installed": target,
                "previous": installed,
                "restartRequired": true,
                "message": "The update was installed. Restart Stories on Hand to use it."
            }))
            .into_response()
        }
        Ok(Err(message)) => json_error(StatusCode::CONFLICT, &message),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/updates/restart` with `{"confirm": true}`.
pub async fn restart(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    if body.get("confirm").and_then(Value::as_bool) != Some(true) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm the restart before continuing.",
        );
    }
    if !restart_allowed(&state.config) {
        return json_error(
            StatusCode::CONFLICT,
            "Restart is only available when an external supervisor can start Stories on Hand again. Restart it with your service manager.",
        );
    }
    let record = json!({"requestedAt": now_epoch(), "state": "restarting"});
    if let Err(message) = store(&state.db, "update-restart-requested", &record) {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, &message);
    }
    state.restart_notify.notify_one();
    Json(json!({
        "ok": true,
        "restarting": true,
        "message": "Stories on Hand is restarting. This page will reconnect automatically."
    }))
    .into_response()
}

/// Save update-related settings, used by tests and administration UI.
pub fn update_settings(db: &Db, config: &Config) -> Value {
    json!({
        "capabilities": capabilities(config),
        "channel": soh_core::updates::channel(&config.raw),
        "availableChannels": soh_core::updates::CHANNELS,
        "installState": stored(db, "update-install-state"),
        "restartRequested": stored(db, "update-restart-requested")
    })
}
