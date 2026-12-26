//! Remaining guide, migration and miscellaneous administrator HTTP routes.

use std::{io::Read, sync::Arc, time::Duration};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use soh_core::{
    arr_migration::{ArrMigrationError, ArrSnapshot, ArrSnapshotSource},
    onboarding_ext::GuideSnapshot,
};

use crate::{
    admin_routes::{administrator, json_error, parse_body},
    app::{AppState, SessionCtx},
};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}
fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}
async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| internal())
}

fn guide_snapshot(
    config: &Value,
    data_dir: &std::path::Path,
    assets_dir: &std::path::Path,
) -> Result<GuideSnapshot, String> {
    let value = if let Some(value) = config.get("guide_snapshot") {
        value.clone()
    } else {
        let installed = data_dir.join("guide-snapshot.json");
        let packaged = assets_dir.join("data").join("trash-guides.json");
        let path = if installed.is_file() { installed } else { packaged };
        let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&raw).map_err(|e| e.to_string())?
    };
    GuideSnapshot::from_value(value).map_err(|e| e.message().to_string())
}

pub async fn guides(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let raw = state.config.raw.clone();
    let data = state.config.data_dir.clone();
    let assets = state.assets_dir.clone();
    blocking(move || match guide_snapshot(&raw, &data, &assets) {
        Ok(snapshot) => {
            let profiles = snapshot.profiles().into_iter().map(|(path, profile)| {
                let application = path.split('/').nth(2).unwrap_or("");
                let qualities = profile.get("items").and_then(Value::as_array).into_iter().flatten()
                    .filter(|row| row.get("allowed") == Some(&Value::Bool(true)))
                    .filter_map(|row| row.get("name").and_then(Value::as_str)).collect::<Vec<_>>();
                json!({"path":path,"application":application,"name":profile.get("name").and_then(Value::as_str).unwrap_or("Imported profile"),
                    "description":profile.get("trash_description").and_then(Value::as_str).unwrap_or("Official guide quality profile."),
                    "qualities":qualities,"cutoff":profile.get("cutoff"),"sizeEstimate":soh_core::profile_sizes::size_estimate(&profile,application),
                    "formatCount":profile.get("formatItems").and_then(Value::as_object).map_or(0,|v|v.len()),"available":true,"ready":true})
            }).collect::<Vec<_>>();
            Json(json!({"revision":snapshot.revision(),"snapshotDate":Value::Null,"profiles":profiles})).into_response()
        }
        Err(_) => internal(),
    }).await
}

fn guide_plan(
    snapshot: &GuideSnapshot,
    actor: &soh_core::auth::User,
    body: &Value,
) -> Result<soh_core::trash_import::ImportPreview, Response> {
    let object = body
        .as_object()
        .filter(|o| {
            o.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "path" | "revision" | "maxSizeGB" | "scores" | "digest"
                )
            })
        })
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Check the guide review fields."))?;
    snapshot
        .plan(
            actor,
            object.get("path").and_then(Value::as_str).unwrap_or(""),
            object.get("revision").and_then(Value::as_str).unwrap_or(""),
            object.get("maxSizeGB").and_then(Value::as_f64),
            object.get("scores"),
        )
        .map_err(|e| json_error(status(e.status()), e.message()))
}

pub async fn guide_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let raw = state.config.raw.clone();
    let data = state.config.data_dir.clone();
    blocking(move || {
        let snapshot=match guide_snapshot(&raw,&data,&state.assets_dir){Ok(v)=>v,Err(_)=>return internal()};
        let plan=match guide_plan(&snapshot,&actor,&body){Ok(v)=>v,Err(r)=>return r};
        let resolved:Value=match serde_json::from_str(&plan.payload_json){Ok(v)=>v,Err(_)=>return internal()};
        let profile=&resolved["profile"];
        Json(json!({"name":profile["name"],"qualities":profile["items"],"cutoff":profile["cutoff"],"sizeEstimate":soh_core::profile_sizes::size_estimate(profile,resolved["application"].as_str().unwrap_or("")),
            "upgradeAllowed":profile.get("upgradeAllowed"),"minFormatScore":profile.get("minFormatScore"),"customFormats":resolved["formats"],"defaultGroups":profile.get("storiesAppliedGroups").cloned().unwrap_or_else(||json!([])),
            "maxSizeGB":resolved["maxSizeGB"],"scores":resolved["scoreOverrides"],"blockers":plan.blockers,"revision":resolved["revision"],"digest":plan.digest,"ready":plan.ready(),"previewOnly":true,
            "message":"Review quality, scores and the file limit before activating. Existing files and in-progress downloads are kept."})).into_response()
    }).await
}

pub async fn import_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let raw = state.config.raw.clone();
    let data = state.config.data_dir.clone();
    let db = state.db.clone();
    blocking(move||{
        let snapshot=match guide_snapshot(&raw,&data,&state.assets_dir){Ok(v)=>v,Err(_)=>return internal()};
        let plan=match guide_plan(&snapshot,&actor,&body){Ok(v)=>v,Err(r)=>return r};
        let digest=body.get("digest").and_then(Value::as_str).unwrap_or("");
        let definition=match soh_core::onboarding_ext::guide_definition(&actor,&plan,digest){Ok(v)=>v,Err(e)=>return json_error(status(e.status()),e.message())};
        let path=body.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        match db.write(|conn| soh_core::profiles::Profiles::new(conn).and_then(|p|p.save_reviewed_guide(&actor,&path,&definition)).map_err(|e|soh_core::Error::Invalid(e.message().into()))){
            Ok(id)=>Response::builder().status(StatusCode::CREATED).header("content-type","application/json").body(axum::body::Body::from(json!({"id":id,"message":"Guide profile activated. Choose it as a default or folder override. Existing files are kept."}).to_string())).unwrap(),
            Err(soh_core::Error::Invalid(m))=>json_error(StatusCode::BAD_REQUEST,&m),Err(_)=>internal()}
    }).await
}

struct HttpArrSource {
    base: String,
    key: String,
}
impl HttpArrSource {
    fn get(&self, path: &str) -> Result<Value, ArrMigrationError> {
        let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(6))).map_err(|_| ArrMigrationError::Invalid("Could not read those settings from the old app. Check its address, key and network access.".into()))?;
        let response=agent
            .get(&format!("{}/api/v3/{path}",self.base)).set("X-Api-Key",&self.key).set("Accept","application/json").call()
            .map_err(|_|ArrMigrationError::Invalid("Could not read those settings from the old app. Check its address, key and network access.".into()))?;
        let mut bytes = Vec::new();
        response.into_reader().take(512001).read_to_end(&mut bytes).map_err(|_|ArrMigrationError::Invalid("Could not read those settings from the old app. Check its address, key and network access.".into()))?;
        if bytes.len() > 512000 {
            return Err(ArrMigrationError::Invalid("Could not read those settings from the old app. Check its address, key and network access.".into()));
        }
        serde_json::from_slice(&bytes).map_err(|_|ArrMigrationError::Invalid("Could not read those settings from the old app. Check its address, key and network access.".into()))
    }
}
impl ArrSnapshotSource for HttpArrSource {
    fn snapshot(&self, kind: &str) -> Result<ArrSnapshot, ArrMigrationError> {
        let status = self.get("system/status")?;
        if status
            .get("appName")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
            != Some(kind)
        {
            return Err(ArrMigrationError::Invalid(
                "The address did not identify itself as the selected app.".into(),
            ));
        }
        let naming = self.get("config/naming")?;
        if !naming.is_object() {
            return Err(ArrMigrationError::Invalid(
                "The old app did not return supported naming settings.".into(),
            ));
        }
        let optional = |path: &str| self.get(path).ok().and_then(|v| v.as_array().cloned());
        let profiles = optional("qualityprofile");
        let formats = profiles
            .as_ref()
            .is_some_and(|p| p.iter().any(|x| x.get("formatItems").is_some()))
            .then(|| optional("customformat"))
            .flatten();
        Ok(ArrSnapshot {
            naming,
            profiles,
            exclusions: optional(if kind == "radarr" {
                "exclusions"
            } else {
                "importlistexclusion"
            }),
            formats,
        })
    }
}

pub async fn arr_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let base = body
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/')
        .to_string();
    let key = body
        .get("apiKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    blocking(move || {
        let source = HttpArrSource { base, key };
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return internal(),
        };
        match soh_core::arr_migration::preview_with_source(
            &conn,
            actor.id,
            &body,
            &source,
            soh_core::auth::now_secs() as i64,
        ) {
            Ok(v) => Json(v).into_response(),
            Err(e) => json_error(StatusCode::BAD_REQUEST, e.message()),
        }
    })
    .await
}

pub async fn apply_native_migration(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let raw = state.config.raw.clone();
    blocking(move||{match db.write(|conn|soh_core::onboarding_ext::apply_native_cutover(conn,&raw,actor.id,identity,&body,soh_core::auth::now_secs() as i64).map_err(|e|soh_core::Error::Invalid(e.message().into()))){Ok(v)=>Json(json!({"ok":true,"summary":v,"message":"This series now uses the built-in source. Existing files and reading history were kept."})).into_response(),Err(soh_core::Error::Invalid(m))=>json_error(StatusCode::BAD_REQUEST,&m),Err(_)=>internal()}}).await
}

pub async fn block_release(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let _actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move||{let source=body.get("source").unwrap_or(&Value::Null);let expected=body.get("fingerprint").and_then(Value::as_str);let conn=match db.read(){Ok(v)=>v,Err(_)=>return internal()};
        match soh_core::release_management::review_block(&conn,source,expected,&|catalog_id|conn.query_row("SELECT 1 FROM catalog WHERE id=?",[catalog_id],|_|Ok(())).is_ok()){
            Ok(review) if expected.is_none()=>Json(json!({"review":review})).into_response(),Ok(review)=>Json(json!({"ok":true,"release":review,"message":"Release blocked. Existing downloads and imported files were not changed."})).into_response(),Err(e)=>json_error(StatusCode::BAD_REQUEST,&e)}}).await
}
