//! Read-only library browsing and stored catalog detail routes.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use soh_core::content_policy::ContentPolicies;

use crate::admin_routes::{json_error, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [table],
        |row| row.get(0),
    )
}

fn downloads_enabled(conn: &Connection) -> rusqlite::Result<bool> {
    if !table_exists(conn, "engine_setting")? {
        return Ok(false);
    }
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='enabled'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.as_deref() == Some("true"))
}

pub(crate) fn request_summary(conn: &Connection, request_id: i64) -> rusqlite::Result<Value> {
    if table_exists(conn, "request_approval")? {
        let approval: Option<String> = conn
            .query_row(
                "SELECT state FROM request_approval WHERE request_id=?",
                [request_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(state @ ("pending" | "declined")) = approval.as_deref() {
            let message = if state == "pending" {
                "Waiting for administrator approval."
            } else {
                "This request was declined by an administrator."
            };
            return Ok(json!({"state":state,"progress":0,"message":message,"total":0,"ready":0}));
        }
    }
    if !table_exists(conn, "acquisition_job")? || !table_exists(conn, "job_subscription")? {
        return Ok(saved_summary(conn));
    }
    let summary = soh_core::acquisition_jobs::summary(conn, request_id)?;
    Ok(summary)
}

fn saved_summary(conn: &Connection) -> Value {
    let message = if soh_core::auth::jobs_enabled(conn).unwrap_or(false) {
        "Not started yet. Use Start request to begin."
    } else {
        "Saved before downloads were enabled. Use Start request to begin."
    };
    json!({"state":"saved","progress":0,"message":message,"total":0,"ready":0})
}

fn series_availability(detail: Option<&Value>) -> Option<(&'static str, bool)> {
    let detail = detail?;
    if detail["breakdownType"] != "seasons" { return None; }
    let ready = detail["summary"]["available"].as_i64()?;
    let Some(total) = detail["summary"]["total"].as_i64() else {
        return (ready > 0).then_some(("partial", true));
    };
    if total == 0 { return None; }
    Some(if ready == 0 { ("missing", false) } else if ready < total { ("partial", true) } else { ("available", true) })
}

fn availability(summary: &Value) -> (&'static str, bool) {
    let ready = summary.get("ready").and_then(Value::as_i64).unwrap_or(0);
    let total = summary.get("total").and_then(Value::as_i64).unwrap_or(0);
    let current = ready > 0
        && (summary.get("state").and_then(Value::as_str) == Some("available")
            || (total > 0 && ready >= total));
    if current {
        ("available", true)
    } else if ready > 0 {
        ("partial", true)
    } else {
        ("missing", false)
    }
}

fn permitted(conn: &Connection, user_id: i64, item: &Value) -> Result<bool, ()> {
    let policies = ContentPolicies::new(conn).map_err(|_| ())?;
    let policy = policies.get(user_id).map_err(|_| ())?;
    policies.permits(&policy, item).map_err(|_| ())
}

fn inventory_size(
    inventory: Option<&soh_core::inventory::Inventory>,
    entries: &[Value],
    sizes: &mut HashMap<String, u64>,
    item: &Value,
) -> u64 {
    let Some(inventory) = inventory else {
        return 0;
    };
    let matched = inventory.entries_from(entries, item, None);
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for entry in matched {
        if let Some(paths) = entry.get("paths").and_then(Value::as_array) {
            for path in paths.iter().filter_map(Value::as_str) {
                if path.replace('\\', "/").split('/').any(|part| part == ".storiesonhand-recycle") {
                    continue;
                }
                if !seen.insert(path.to_string()) {
                    continue;
                }
                let size = if let Some(cached) = sizes.get(path) {
                    *cached
                } else {
                    let value = std::fs::metadata(path)
                        .ok()
                        .filter(|metadata| metadata.is_file())
                        .map(|metadata| metadata.len())
                        .unwrap_or(0);
                    sizes.insert(path.to_string(), value);
                    value
                };
                total = total.saturating_add(size);
            }
        }
    }
    total
}

fn wanted_flag(conn: &Connection, catalog_id: i64) -> bool {
    if !table_exists(conn, "acquisition_job").unwrap_or(false) {
        return false;
    }
    let marks = std::iter::repeat_n("?", soh_core::operations::MISSING.len())
        .collect::<Vec<_>>()
        .join(",");
    let mut values: Vec<rusqlite::types::Value> = vec![catalog_id.into()];
    values.extend(
        soh_core::operations::MISSING
            .iter()
            .map(|state| (*state).to_string().into()),
    );
    conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE catalog_id=? AND detached=0 AND state IN ({marks}) AND unit_key NOT LIKE 'season-pack:%')"
        ),
        rusqlite::params_from_iter(values),
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

struct InventoryCache<'a> {
    inventory: Option<soh_core::inventory::Inventory<'a>>,
    entries: Vec<Value>,
    ref_index: HashMap<String, Vec<usize>>,
    sizes: HashMap<String, u64>,
}

impl<'a> InventoryCache<'a> {
    fn load(conn: &'a Connection) -> Self {
        if !table_exists(conn, "inventory_item").unwrap_or(false) {
            return Self { inventory: None, entries: Vec::new(), ref_index: HashMap::new(), sizes: HashMap::new() };
        }
        let Ok(inventory) = soh_core::inventory::Inventory::new(conn) else {
            return Self { inventory: None, entries: Vec::new(), ref_index: HashMap::new(), sizes: HashMap::new() };
        };
        let entries = inventory.all_entries().unwrap_or_default();
        let mut ref_index: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if let Some(refs) = entry.get("refs").and_then(Value::as_array) {
                for reference in refs.iter().filter_map(Value::as_str) {
                    ref_index.entry(reference.to_string()).or_default().push(index);
                }
            }
        }
        Self { inventory: Some(inventory), entries, ref_index, sizes: HashMap::new() }
    }

    fn size(&mut self, item: &Value) -> u64 {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
        if kind == "movie" && !reference.is_empty() {
            // Movies match inventory strictly by reference; resolve through the
            // index instead of scanning every inventory row for each title.
            let subset: Vec<Value> = self
                .ref_index
                .get(reference)
                .map(|ids| ids.iter().map(|index| self.entries[*index].clone()).collect())
                .unwrap_or_default();
            if !subset.is_empty() {
                return inventory_size(self.inventory.as_ref(), &subset, &mut self.sizes, item);
            }
            return 0;
        }
        inventory_size(self.inventory.as_ref(), &self.entries, &mut self.sizes, item)
    }
}

/// Quality profile names and per-kind defaults, resolved once per library page.
struct QualityProfiles {
    names: HashMap<i64, String>,
    defaults: std::collections::BTreeMap<String, i64>,
}

impl QualityProfiles {
    fn load(conn: &Connection) -> Self {
        let mut names = HashMap::new();
        let mut defaults = std::collections::BTreeMap::new();
        if let Ok(profiles) = soh_core::profiles::Profiles::new(conn) {
            if let Ok(all) = profiles.all() {
                for profile in all {
                    if let (Some(id), Some(name)) = (
                        profile.get("id").and_then(Value::as_i64),
                        profile.get("name").and_then(Value::as_str),
                    ) {
                        names.insert(id, name.to_string());
                    }
                }
            }
            if let Ok(rows) = profiles.defaults() {
                defaults = rows;
            }
        }
        Self { names, defaults }
    }

    fn effective(&self, kind: &str, explicit: Option<i64>) -> Option<i64> {
        explicit.or_else(|| self.defaults.get(kind).copied())
    }
}

// Older catalog metadata can omit or contradict the indexed kind. Use the
// same projection before policy, inventory, filtering, and detail rendering.
fn video_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let index = row.as_ref().column_index("metadata")?;
    let raw: String = row.get(index)?;
    let mut item: Map<String, Value> = serde_json::from_str(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })?;
    item.insert("kind".into(), Value::String(row.get("kind")?));
    if item
        .get("title")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty())
    {
        item.insert("title".into(), Value::String(row.get("title")?));
    }
    Ok(Value::Object(item))
}

fn stored_video(conn: &Connection, id: i64) -> rusqlite::Result<Option<Value>> {
    conn.query_row(
        "SELECT kind,title,metadata FROM catalog WHERE id=? AND kind IN ('movie','tv','anime')",
        [id],
        video_row,
    )
    .optional()
}

fn library_item(
    conn: &Connection,
    policies: &ContentPolicies,
    policy: &Value,
    inventory: &mut InventoryCache,
    quality: &QualityProfiles,
    request_id: i64,
    catalog_id: i64,
    mut item: Value,
) -> Result<Option<Value>, ()> {
    if !policies.permits(policy, &item).map_err(|_| ())? {
        return Ok(None);
    }
    let summary = request_summary(conn, request_id).map_err(|_| ())?;
    let (status, in_library) = if matches!(item["kind"].as_str(), Some("tv" | "anime")) {
        series_availability(soh_core::library_breakdown::breakdown(conn, catalog_id).ok().as_ref())
    } else { None }.unwrap_or_else(|| availability(&summary));
    let tags = soh_core::user_tags::effective_request_tags(conn, request_id);
    let mut profile = None;
    let mut folder = None;
    if let Some(saved) = soh_core::request_add_options::get(conn, request_id) {
        profile = saved.get("qualityProfileId").and_then(Value::as_i64);
        folder = saved.get("folderId").and_then(Value::as_i64);
    }
    if let Ok(options) = soh_core::request_options::RequestOptions::new(conn) {
        if let Ok(saved) = options.get(request_id) {
            if profile.is_none() {
                profile = saved.get("profileId").and_then(Value::as_i64);
            }
            if folder.is_none() {
                folder = saved.get("folderId").and_then(Value::as_i64);
            }
        }
    }
    let monitored = soh_core::monitor::get(conn, catalog_id)
        .ok()
        .flatten()
        .map(|(policy, _)| policy != "none")
        .unwrap_or(true);
    let added_at = conn
        .query_row("SELECT created_at FROM request WHERE id=?", [request_id], |row| {
            row.get::<_, Option<String>>(0)
        })
        .optional()
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_default();
    let size = inventory.size(&item);
    let wanted = wanted_flag(conn, catalog_id);
    let effective_profile = quality.effective(
        item.get("kind").and_then(Value::as_str).unwrap_or(""),
        profile,
    );
    let quality_name = effective_profile.and_then(|id| quality.names.get(&id).cloned());
    let object = item.as_object_mut().ok_or(())?;
    object.insert("catalogId".into(), json!(catalog_id));
    object.insert("requestId".into(), json!(request_id));
    for key in ["state", "ready", "total", "message"] {
        object.insert(key.into(), summary.get(key).cloned().unwrap_or(Value::Null));
    }
    object.entry("cover").or_insert(Value::Null);
    object.insert("inLibrary".into(), json!(in_library));
    object.insert("availability".into(), json!(status));
    object.insert("requestedGlobally".into(), json!(true));
    object.insert("tags".into(), json!(tags));
    object.insert("profileId".into(), json!(effective_profile));
    object.insert("quality".into(), json!(quality_name));
    object.insert("folderId".into(), json!(folder));
    object.insert("monitored".into(), json!(monitored));
    object.insert("addedAt".into(), json!(added_at));
    object.insert("size".into(), json!(size));
    object.insert("wanted".into(), json!(wanted));
    object.insert("cutoffUnmet".into(), json!(false));
    Ok(Some(item))
}

fn filter_mentions_state(filter: &Value, state: &str) -> bool {
    match filter.get("state") {
        Some(Value::String(text)) => text.eq_ignore_ascii_case(state),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .any(|text| text.eq_ignore_ascii_case(state)),
        _ => false,
    }
}

/// Resolve `filterId`, `preset`, a JSON `filter` parameter or direct filter
/// query fields into one validated query object.
pub(crate) fn resolve_filter(
    conn: &Connection,
    user_id: i64,
    query: &HashMap<String, String>,
) -> Result<Value, String> {
    if let Some(raw) = query.get("filterId").filter(|value| !value.is_empty()) {
        let id: i64 = raw
            .trim()
            .parse()
            .map_err(|_| "Choose a saved filter.".to_string())?;
        let saved = soh_core::saved_filters::get(conn, user_id, id)?;
        return soh_core::saved_filters::validate_query(saved.get("query").unwrap_or(&json!({})));
    }
    if let Some(raw) = query.get("preset").filter(|value| !value.is_empty()) {
        let presets = soh_core::saved_filters::presets();
        let Some(preset) = presets
            .iter()
            .find(|preset| preset.get("id").and_then(Value::as_str) == Some(raw.as_str()))
        else {
            return Err("Choose a library preset.".to_string());
        };
        return soh_core::saved_filters::validate_query(preset.get("query").unwrap_or(&json!({})));
    }
    if let Some(raw) = query.get("filter").filter(|value| !value.is_empty()) {
        let parsed: Value =
            serde_json::from_str(raw).map_err(|_| "Choose valid filter fields.".to_string())?;
        return soh_core::saved_filters::validate_query(&parsed);
    }
    let mut direct = Map::new();
    for key in [
        "kind",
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
        "genre",
        "decade",
        "runtimeMin",
        "runtimeMax",
    ] {
        if let Some(raw) = query.get(key) {
            if raw.is_empty() {
                continue;
            }
            let value = match key {
                "profile" | "folder" => {
                    let id: i64 = raw
                        .parse()
                        .map_err(|_| "Choose valid filter fields.".to_string())?;
                    json!(id)
                }
                "minSize" | "maxSize" => {
                    let number: f64 = raw
                        .parse()
                        .map_err(|_| "Filter sizes must be non-negative numbers.".to_string())?;
                    json!(number)
                }
                "runtimeMin" | "runtimeMax" => {
                    let number: f64 = raw
                        .parse()
                        .map_err(|_| "Filter runtime must be non-negative numbers.".to_string())?;
                    json!(number)
                }
                "monitored" => match raw.as_str() {
                    "true" | "1" | "yes" => json!(true),
                    "false" | "0" | "no" => json!(false),
                    _ => return Err("Filter monitored must be yes or no.".to_string()),
                },
                "state" if raw.contains(',') => json!(raw
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()),
                _ => json!(raw),
            };
            if key == "kind" && raw == "all" {
                continue;
            }
            direct.insert(key.into(), value);
        }
    }
    if let Some(raw) = query.get("tags").filter(|value| !value.is_empty()) {
        let tags: Vec<&str> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
        direct.insert("tags".into(), json!(tags));
    }
    soh_core::saved_filters::validate_query(&Value::Object(direct))
}

fn collect_library_items(
    conn: &Connection,
    user_id: i64,
    kind: Option<&str>,
    tab: &str,
    filter: &Value,
) -> Result<Vec<Value>, String> {
    if filter
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|value| {
            !matches!(value, "" | "all") && !soh_core::catalog::VIDEO_KINDS.contains(&value)
        })
    {
        return Err("Choose a media type.".to_string());
    }
    let has_watchlist = table_exists(conn, "watchlist").unwrap_or(false);
    let mut stmt = conn
        .prepare(
            "SELECT r.id,c.id,c.kind,c.title,c.metadata FROM request r JOIN catalog c ON c.id=r.catalog_id
             WHERE r.owner_id=? AND c.kind IN ('movie','tv','anime') AND (? IS NULL OR c.kind=?)
             ORDER BY r.created_at DESC,r.id DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![user_id, kind, kind], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                video_row(row)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let cutoff_ids: HashSet<i64> = if filter_mentions_state(filter, "cutoff-unmet")
        || filter_mentions_state(filter, "cutoff")
    {
        let user = soh_core::auth::User {
            id: user_id,
            username: String::new(),
            display_name: String::new(),
            is_admin: false,
            can_request: true,
        };
        soh_core::operations::Operations::new(conn)
            .cutoff(&user, 1, 2000, kind)
            .ok()
            .and_then(|value| {
                value.get("items").and_then(Value::as_array).map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("catalogId").and_then(Value::as_i64))
                        .collect::<HashSet<_>>()
                })
            })
            .unwrap_or_default()
    } else {
        HashSet::new()
    };
    let policies = ContentPolicies::new(conn).map_err(|e| e.to_string())?;
    let policy = policies.get(user_id).map_err(|e| e.to_string())?;
    let mut inventory = InventoryCache::load(conn);
    let quality = QualityProfiles::load(conn);
    let mut items = Vec::new();
    for row in rows {
        let (request_id, catalog_id, video) = row.map_err(|_| GENERIC.to_string())?;
        let Some(mut item) = library_item(
            conn,
            &policies,
            &policy,
            &mut inventory,
            &quality,
            request_id,
            catalog_id,
            video,
        )
        .map_err(|_| "The requested page or operation is unavailable.".to_string())?
        else {
            continue;
        };
        // The release gate parks a requested movie until a confirmed in-region
        // physical or streaming release. Expose the same evaluated state the
        // queue and request detail use so the Library row shows waiting
        // instead of "Requested" (t_d89bdc4d).
        if item.get("kind").and_then(Value::as_str) == Some("movie") {
            let today = soh_core::calendar::today_utc();
            let release = soh_core::release_dates::detail(conn, catalog_id, &item, "movie", &today);
            item["release"] = release;
        }
        item["cutoffUnmet"] = json!(cutoff_ids.contains(&catalog_id));
        let status = item
            .get("availability")
            .and_then(Value::as_str)
            .unwrap_or("missing");
        let selected = match tab {
            "all" => true,
            "watchlist" if has_watchlist => conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM watchlist WHERE user_id=? AND catalog_id=?)",
                    params![user_id, catalog_id],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|e| e.to_string())?,
            "watchlist" => false,
            other => status == other,
        };
        if selected && soh_core::saved_filters::matches(filter, &item) {
            items.push(item);
        }
    }
    Ok(items)
}

/// Catalog ids in this user's library that match a validated filter query.
/// Used by scoped rescans so filter and browse semantics stay identical.
pub(crate) fn matching_catalog_ids(
    conn: &Connection,
    user_id: i64,
    filter: &Value,
) -> Result<Vec<i64>, String> {
    let kind = filter
        .get("kind")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && *value != "all");
    let items = collect_library_items(conn, user_id, kind, "all", filter)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = item.get("catalogId").and_then(Value::as_i64) {
            if seen.insert(id) {
                out.push(id);
            }
        }
    }
    Ok(out)
}

/// `GET /api/library`.
pub async fn browse(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let kind = query
        .get("kind")
        .filter(|value| !value.is_empty() && value.as_str() != "all")
        .cloned();
    if kind
        .as_deref()
        .is_some_and(|value| !soh_core::catalog::VIDEO_KINDS.contains(&value))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let tab = query.get("tab").cloned().unwrap_or_else(|| "all".into());
    if !matches!(
        tab.as_str(),
        "all" | "available" | "partial" | "missing" | "watchlist"
    ) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a library view.");
    }
    let page = match query
        .get("page")
        .map(String::as_str)
        .unwrap_or("1")
        .parse::<usize>()
    {
        Ok(value) if (1..=10_000).contains(&value) => value,
        _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid request page."),
    };
    let per_page = match query
        .get("per_page")
        .map(String::as_str)
        .unwrap_or("40")
        .parse::<usize>()
    {
        Ok(value) if (1..=100).contains(&value) => value,
        _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid request page."),
    };
    let db = state.db.clone();
    let lookup = query.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, String)> {
        let conn = db
            .read()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, GENERIC.to_string()))?;
        let filter = resolve_filter(&conn, user.id, &lookup)
            .map_err(|message| (StatusCode::BAD_REQUEST, message))?;
        let items = collect_library_items(&conn, user.id, kind.as_deref(), &tab, &filter)
            .map_err(|message| {
                if message == GENERIC {
                    (StatusCode::INTERNAL_SERVER_ERROR, message)
                } else {
                    (StatusCode::BAD_REQUEST, message)
                }
            })?;
        let total = items.len();
        let total_pages = std::cmp::max(1, total.div_ceil(per_page));
        let page = page.min(total_pages);
        let offset = (page - 1) * per_page;
        let page_items: Vec<Value> = items.into_iter().skip(offset).take(per_page).collect();
        Ok(json!({
            "items":page_items,"collections":[],"downloadsEnabled":downloads_enabled(&conn).unwrap_or(false),
            "page":page,"perPage":per_page,"hasMore":offset + per_page < total,"total":total,"totalPages":total_pages,
            "filter": filter
        }))
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err((status, message))) => json_error(status, &message),
        _ => internal(),
    }
}

/// `GET /api/catalog/{identity}/breakdown` — per-season or per-volume status.
pub async fn catalog_breakdown(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, String)> {
        let conn = db
            .read()
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, GENERIC.to_string()))?;
        let Some(item) = stored_video(&conn, identity)
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, GENERIC.to_string()))?
        else {
            return Err((StatusCode::NOT_FOUND, "Search for this title again.".to_string()));
        };
        if !permitted(&conn, user.id, &item).unwrap_or(false) {
            return Err((
                StatusCode::FORBIDDEN,
                "Content is unavailable for this account".to_string(),
            ));
        }
        soh_core::library_breakdown::breakdown(&conn, identity).map_err(|message| {
            let status = if message == "Title not found." {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (
                status,
                if status == StatusCode::INTERNAL_SERVER_ERROR {
                    GENERIC.to_string()
                } else {
                    message
                },
            )
        })
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err((status, message))) => json_error(status, &message),
        _ => internal(),
    }
}

/// `GET /api/catalog/{identity}` using stored metadata and SQLite state.
pub async fn detail(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let variant = query
        .get("variant")
        .cloned()
        .unwrap_or_else(|| "standard".into());
    if !matches!(variant.as_str(), "standard" | "4k") {
        return json_error(StatusCode::BAD_REQUEST, "Choose HD or 4K.");
    }
    let db = state.db.clone();
    let tmdb_key = crate::discover_routes::key(&state).await;
    match tokio::task::spawn_blocking(move || -> Result<Option<Value>, ()> {
        let mut conn = db.read().map_err(|_| ())?;
        let Some(mut item) = stored_video(&conn, identity).map_err(|_| ())? else {
            return Ok(None);
        };
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
        let seasons_missing = matches!(kind.as_str(), "tv" | "anime")
            && item.get("seasonList").and_then(Value::as_array).is_none_or(|rows| rows.is_empty());
        let release_missing = kind == "movie"
            && item.get("releaseDatesCheckedAt").and_then(Value::as_f64).is_none();
        let needs_details = item.get("detailsHydrated").and_then(Value::as_bool) != Some(true)
            || seasons_missing
            || release_missing;
        if needs_details && !tmdb_key.is_empty() {
            let catalog = soh_core::catalog::Catalog::new(tmdb_key.clone());
            let hydrated = db.write(|c| Ok(soh_core::catalog_store::hydrate_video(c, identity, &catalog)));
            match hydrated {
                Ok(Ok(value)) => item = value,
                Ok(Err(error)) => eprintln!("catalog metadata hydration failed id={identity} reason={error:?}"),
                Err(_) => eprintln!("catalog metadata hydration write failed id={identity}"),
            }
            // A movie that already has full details may still lack release
            // dates (older hydration); fetch just the dates once.
            if release_missing && item.get("releaseDatesCheckedAt").and_then(Value::as_f64).is_none() {
                let catalog = soh_core::catalog::Catalog::new(tmdb_key);
                let dated = db.write(|c| Ok(soh_core::catalog_store::hydrate_release_dates(c, identity, &catalog)));
                if let Ok(Ok(Some(_))) = dated {
                    let _ = db.write(|c| Ok(soh_core::release_dates::refresh_catalog(c, identity)));
                }
            }
            conn = db.read().map_err(|_| ())?;
            // Hydration may return provider metadata instead of a stored row.
            let Some(updated) = stored_video(&conn, identity).map_err(|_| ())? else {
                return Ok(None);
            };
            item = updated;
        }
        if !permitted(&conn, user.id, &item)? { return Ok(Some(json!({"__forbidden":true}))); }
        let existing: Option<i64> = conn.query_row(
            "SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? ORDER BY (edition='any') DESC,id LIMIT 1",
            params![user.id, identity, variant], |row| row.get(0),
        ).optional().map_err(|_| ())?;
        let summary = existing.map(|id| request_summary(&conn, id)).transpose().map_err(|_| ())?;
        let breakdown = soh_core::library_breakdown::breakdown(&conn, identity).ok();
        let (status, in_library) = series_availability(breakdown.as_ref())
            .or_else(|| summary.as_ref().map(availability)).unwrap_or(("missing", false));
        let object = item.as_object_mut().ok_or(())?;
        object.insert("catalogId".into(), json!(identity));
        object.insert("inLibrary".into(), json!(in_library));
        object.insert("availability".into(), json!(status));
        object.insert("requestedGlobally".into(), json!(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM request WHERE catalog_id=?)", [identity], |row| row.get::<_, bool>(0),
        ).map_err(|_| ())?));
        let policies = ContentPolicies::new(&conn).map_err(|_| ())?;
        let audience = policies.rating_details(&item).map_err(|_| ())?;
        let watchlisted = table_exists(&conn, "watchlist").map_err(|_| ())? && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM watchlist WHERE user_id=? AND catalog_id=?)",
            params![user.id, identity], |row| row.get::<_, bool>(0),
        ).map_err(|_| ())?;
        let request_language = soh_core::admin::preferences_policy(&conn, user.id).map_err(|_| ())?;
        let language_names: Map<String, Value> = soh_core::languages::LANGUAGES.iter()
            .map(|(code, name)| ((*code).to_string(), json!(name))).collect();
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let collection_available = kind == "movie" && item.get("movieCollection").is_some_and(|value| !value.is_null());
        let season_selection: Value = existing.and_then(|rid| {
            conn.query_row("SELECT policy FROM request_tv_scope WHERE request_id=?", [rid], |row| row.get::<_, String>(0))
                .optional().ok().flatten().and_then(|raw| serde_json::from_str(&raw).ok())
        }).unwrap_or(Value::Null);
        let today = soh_core::calendar::today_utc();
        let release = soh_core::release_dates::detail(&conn, identity, &item, kind, &today);
        Ok(Some(json!({
            "item":item,"audience":audience,"acquisitionPaused":false,
            "metadataUnavailable":false,"watchlisted":watchlisted,"requested":existing.is_some(),"requestId":existing,
            "requestSummary":summary,"requestLanguage":request_language,"languageNames":language_names,
            "seasonSelection":season_selection,"collectionAvailable":collection_available,
            "breakdown":breakdown,"release":release
        })))
    }).await {
        Ok(Ok(Some(value))) if value.get("__forbidden") == Some(&Value::Bool(true)) => {
            json_error(StatusCode::FORBIDDEN, "Content is unavailable for this account")
        }
        Ok(Ok(Some(value))) => Json(value).into_response(),
        Ok(Ok(None)) => json_error(StatusCode::NOT_FOUND, "Search for this title again."),
        _ => internal(),
    }
}
