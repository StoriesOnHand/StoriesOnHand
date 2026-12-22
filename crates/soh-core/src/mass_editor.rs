//! Bulk (mass) editing of library titles with preview, validation and an
//! audit journal. Selection is over catalog ids; choices apply to every
//! request/variant of the selected titles so the library stays consistent.
use std::collections::{BTreeMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::auth::User;
use crate::request_add_options::{self, AddOptionsError};

pub const MAX_SELECTION: usize = 500;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS mass_edit_journal(
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 actor_id INTEGER NOT NULL,
 action TEXT NOT NULL CHECK(action IN ('preview','apply')),
 operation TEXT NOT NULL,
 selection TEXT NOT NULL,
 changes TEXT NOT NULL,
 affected INTEGER NOT NULL DEFAULT 0,
 requests INTEGER NOT NULL DEFAULT 0,
 detail TEXT NOT NULL DEFAULT '{}',
 created REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS mass_edit_journal_created ON mass_edit_journal(created DESC,id DESC);";

#[derive(Debug, Clone, PartialEq)]
pub enum MassEditError {
    Invalid(String),
    Internal(String),
}

impl MassEditError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message) | Self::Internal(message) => message,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}

fn internal(error: impl std::fmt::Display) -> MassEditError {
    MassEditError::Internal(error.to_string())
}

fn invalid(message: impl Into<String>) -> MassEditError {
    MassEditError::Invalid(message.into())
}

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ensure(conn: &Connection) -> Result<(), MassEditError> {
    conn.execute_batch(SCHEMA).map_err(internal)?;
    crate::request_add_options::ensure(conn).map_err(|e| invalid(e.message()))?;
    crate::monitor::ensure(conn).map_err(internal)?;
    crate::user_tags::ensure(conn).map_err(internal)?;
    crate::saved_filters::ensure(conn).map_err(internal)?;
    Ok(())
}

fn positive_id(value: Option<&Value>, field: &str) -> Result<Option<i64>, MassEditError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| invalid(format!("Choose a valid {field}."))),
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| invalid(format!("Choose a valid {field}."))),
        Some(_) => Err(invalid(format!("Choose a valid {field}."))),
    }
}

fn selection(input: &Value) -> Result<Vec<i64>, MassEditError> {
    let raw = input
        .get("catalogIds")
        .or_else(|| input.get("ids"))
        .or_else(|| input.get("items"));
    let values: Vec<Value> = match raw {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Number(_)) | Some(Value::String(_)) => vec![raw.cloned().unwrap_or(Value::Null)],
        _ => Vec::new(),
    };
    if values.is_empty() {
        return Err(invalid("Choose at least one library item."));
    }
    if values.len() > MAX_SELECTION {
        return Err(invalid(format!(
            "Choose at most {MAX_SELECTION} items for one mass edit."
        )));
    }
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        let id = positive_id(Some(&value), "library item")?
            .ok_or_else(|| invalid("Choose at least one library item."))?;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn tag_values(value: Option<&Value>, field: &str) -> Result<Vec<String>, MassEditError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > crate::user_tags::MAX_TAGS_PER_REQUEST {
                return Err(invalid(format!(
                    "Choose up to {} tags for one title.",
                    crate::user_tags::MAX_TAGS_PER_REQUEST
                )));
            }
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid(format!("{field} must be a list of tag names.")));
                };
                let text: String = text.trim().chars().filter(|c| !c.is_control()).collect();
                if text.is_empty()
                    || text.chars().count() > crate::user_tags::MAX_NAME
                    || text.contains(',')
                {
                    return Err(invalid("Choose a valid tag name."));
                }
                if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&text)) {
                    out.push(text);
                }
            }
            Ok(out)
        }
        Some(_) => Err(invalid(format!("{field} must be a list of tag names."))),
    }
}

#[derive(Debug, Clone)]
struct Changes {
    delete: bool,
    monitor_policy: Option<String>,
    monitor_new: Option<String>,
    profile_id: Option<i64>,
    folder_id: Option<i64>,
    metadata_profile_id: Option<i64>,
    tags_replace: Option<Vec<String>>,
    tag_add: Vec<String>,
    tag_remove: Vec<String>,
    option_change: bool,
    has_any: bool,
}

impl Changes {
    fn parse(input: &Value) -> Result<Self, MassEditError> {
        let source = input.get("changes").cloned().unwrap_or_else(|| {
            let mut map = Map::new();
            for key in [
                "delete",
                "monitorPolicy",
                "monitorNew",
                "qualityProfileId",
                "profileId",
                "rootFolderId",
                "folderId",
                "metadataProfileId",
                "tags",
                "tagAdd",
                "tagRemove",
            ] {
                if let Some(value) = input.get(key) {
                    map.insert(key.into(), value.clone());
                }
            }
            Value::Object(map)
        });
        let Some(body) = source.as_object() else {
            return Err(invalid("Choose valid mass edit changes."));
        };
        let delete = match body.get("delete") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            _ => return Err(invalid("Choose whether to delete the selected items.")),
        };
        let monitor_policy = match body.get("monitorPolicy") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.trim().is_empty() => None,
            Some(Value::String(text)) => Some(
                crate::monitor::normalize_policy(text)
                    .ok_or_else(|| {
                        invalid("Choose a monitor policy: All, Future, Missing, Existing, Recent, Pilot, First, Last or None.")
                    })?
                    .to_string(),
            ),
            Some(_) => {
                return Err(invalid(
                    "Choose a monitor policy: All, Future, Missing, Existing, Recent, Pilot, First, Last or None.",
                ))
            }
        };
        let monitor_new = match body.get("monitorNew") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.trim().is_empty() => None,
            Some(Value::String(text)) => Some(
                crate::monitor::normalize_new(text)
                    .ok_or_else(|| invalid("Choose a monitor-new rule: All, New or None."))?
                    .to_string(),
            ),
            Some(_) => return Err(invalid("Choose a monitor-new rule: All, New or None.")),
        };
        let profile_id = positive_id(
            body.get("qualityProfileId")
                .filter(|v| !v.is_null())
                .or_else(|| body.get("profileId")),
            "quality profile",
        )?;
        let folder_id = positive_id(
            body.get("rootFolderId")
                .filter(|v| !v.is_null())
                .or_else(|| body.get("folderId")),
            "library folder",
        )?;
        let metadata_profile_id =
            positive_id(body.get("metadataProfileId"), "metadata profile")?;
        let tags_replace = match body.get("tags") {
            None | Some(Value::Null) => None,
            Some(_) => Some(tag_values(body.get("tags"), "Tags")?),
        };
        let tag_add = tag_values(body.get("tagAdd"), "Added tags")?;
        let tag_remove = tag_values(body.get("tagRemove"), "Removed tags")?;
        let option_change = profile_id.is_some()
            || folder_id.is_some()
            || metadata_profile_id.is_some();
        let tag_change = tags_replace.is_some() || !tag_add.is_empty() || !tag_remove.is_empty();
        let monitor_change = monitor_policy.is_some() || monitor_new.is_some();
        let has_any = delete || option_change || tag_change || monitor_change;
        if !has_any {
            return Err(invalid(
                "Choose at least one change: monitor, profile, folder, tags or delete.",
            ));
        }
        if delete && (option_change || tag_change || monitor_change) {
            return Err(invalid("Delete cannot be combined with other mass edit changes."));
        }
        Ok(Self {
            delete,
            monitor_policy,
            monitor_new,
            profile_id,
            folder_id,
            metadata_profile_id,
            tags_replace,
            tag_add,
            tag_remove,
            option_change,
            has_any,
        })
    }

    fn operation(&self) -> String {
        if self.delete {
            return "delete".into();
        }
        let mut parts: Vec<&str> = Vec::new();
        if self.monitor_policy.is_some() || self.monitor_new.is_some() {
            parts.push("monitor");
        }
        if self.profile_id.is_some() {
            parts.push("profile");
        }
        if self.folder_id.is_some() {
            parts.push("folder");
        }
        if self.metadata_profile_id.is_some() {
            parts.push("metadataProfile");
        }
        if self.tags_replace.is_some() || !self.tag_add.is_empty() || !self.tag_remove.is_empty() {
            parts.push("tags");
        }
        parts.join(",")
    }

    fn canonical(&self) -> Value {
        json!({
            "delete": self.delete,
            "monitorPolicy": self.monitor_policy,
            "monitorNew": self.monitor_new,
            "qualityProfileId": self.profile_id,
            "rootFolderId": self.folder_id,
            "metadataProfileId": self.metadata_profile_id,
            "tags": self.tags_replace,
            "tagAdd": self.tag_add,
            "tagRemove": self.tag_remove,
        })
    }
}

struct SelectedTitle {
    id: i64,
    kind: String,
    title: String,
    metadata: Value,
    requests: Vec<i64>,
    monitor: Option<(String, String)>,
    tags: Vec<String>,
    profile: Option<i64>,
    folder: Option<i64>,
}

fn selected_titles(
    conn: &Connection,
    ids: &[i64],
) -> Result<Vec<SelectedTitle>, MassEditError> {
    let mut out = Vec::new();
    for id in ids {
        let row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT kind,title,metadata FROM catalog WHERE id=?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((kind, title, raw)) = row else { continue };
        let metadata: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let mut stmt = conn
            .prepare("SELECT id FROM request WHERE catalog_id=? ORDER BY id")
            .map_err(internal)?;
        let requests: Vec<i64> = stmt
            .query_map([id], |row| row.get::<_, i64>(0))
            .map_err(internal)?
            .filter_map(Result::ok)
            .collect();
        let monitor = crate::monitor::get(conn, *id).map_err(internal)?;
        let tags = crate::user_tags::catalog_tags(conn, *id);
        let mut profile = None;
        let mut folder = None;
        if let Some(request_id) = requests.first() {
            if let Some(saved) = request_add_options::get(conn, *request_id) {
                profile = saved.get("qualityProfileId").and_then(Value::as_i64);
                folder = saved.get("folderId").and_then(Value::as_i64);
            }
        }
        out.push(SelectedTitle {
            id: *id,
            kind,
            title,
            metadata,
            requests,
            monitor,
            tags,
            profile,
            folder,
        });
    }
    if out.is_empty() {
        return Err(invalid("One or more selected items are no longer in the library."));
    }
    Ok(out)
}

fn proposed_tags(current: &[String], changes: &Changes) -> Vec<String> {
    let mut tags: Vec<String> = match changes.tags_replace {
        Some(ref values) => values.clone(),
        None => current.to_vec(),
    };
    for add in &changes.tag_add {
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(add)) {
            tags.push(add.clone());
        }
    }
    tags.retain(|tag| {
        !changes
            .tag_remove
            .iter()
            .any(|remove| remove.eq_ignore_ascii_case(tag) || remove.eq_ignore_ascii_case(tag))
    });
    tags.sort_by_key(|tag| tag.to_ascii_lowercase());
    tags
}

fn request_body(conn: &Connection, title: &SelectedTitle, changes: &Changes) -> Value {
    let existing = title
        .requests
        .first()
        .and_then(|rid| request_add_options::get(conn, *rid))
        .unwrap_or_else(|| json!({}));
    let policy = changes
        .monitor_policy
        .clone()
        .or_else(|| title.monitor.as_ref().map(|(policy, _)| policy.clone()));
    let monitor_new = changes
        .monitor_new
        .clone()
        .or_else(|| title.monitor.as_ref().map(|(_, new)| new.clone()))
        .unwrap_or_else(|| "none".into());
    let mut body = existing.as_object().cloned().unwrap_or_default();
    if changes.option_change || changes.monitor_policy.is_some() {
        if let Some(policy) = policy {
            body.insert("monitorPolicy".into(), json!(policy));
            body.insert("monitorNew".into(), json!(monitor_new));
        }
    }
    if let Some(value) = changes.profile_id {
        body.insert("qualityProfileId".into(), json!(value));
    }
    if let Some(value) = changes.folder_id {
        body.insert("rootFolderId".into(), json!(value));
    }
    if let Some(value) = changes.metadata_profile_id {
        body.insert("metadataProfileId".into(), json!(value));
    }
    Value::Object(body)
}

struct PlanItem {
    catalog_id: i64,
    kind: String,
    title: String,
    request_ids: Vec<i64>,
    before: Value,
    after: Value,
    prepared: Vec<(i64, Value)>,
}

fn build_plan(
    conn: &Connection,
    actor: &User,
    ids: &[i64],
    changes: &Changes,
) -> Result<(Vec<PlanItem>, usize), MassEditError> {
    if changes.option_change
        && !actor.is_admin
    {
        return Err(invalid("Only administrators can change profiles or folders."));
    }
    let titles = selected_titles(conn, ids)?;
    let mut plan = Vec::new();
    let mut request_count = 0usize;
    for title in &titles {
        let request_ids: Vec<i64> = title.requests.clone();
        let proposed = proposed_tags(&title.tags, changes);
        let new_monitor = if changes.monitor_policy.is_some() || changes.monitor_new.is_some() {
            Some(json!({
                "policy": changes.monitor_policy.clone().or_else(|| title.monitor.as_ref().map(|(p,_)| p.clone())),
                "monitorNew": changes.monitor_new.clone().or_else(|| title.monitor.as_ref().map(|(_,n)| n.clone())).unwrap_or_else(|| "none".into())
            }))
        } else {
            None
        };
        let before = json!({
            "monitorPolicy": title.monitor.as_ref().map(|(p,_)| p),
            "monitorNew": title.monitor.as_ref().map(|(_,n)| n),
            "qualityProfileId": title.profile,
            "rootFolderId": title.folder,
            "metadataProfileId": title.requests.first().and_then(|rid| request_add_options::get(conn,*rid)).and_then(|v| v.get("metadataProfileId").cloned()).unwrap_or(Value::Null),
            "tags": title.tags,
        });
        let after = json!({
            "monitorPolicy": new_monitor.as_ref().and_then(|v| v.get("policy").cloned()).unwrap_or_else(|| json!(title.monitor.as_ref().map(|(p,_)| p))),
            "monitorNew": new_monitor.as_ref().and_then(|v| v.get("monitorNew").cloned()).unwrap_or_else(|| json!(title.monitor.as_ref().map(|(_,n)| n))),
            "qualityProfileId": changes.profile_id.or(title.profile),
            "rootFolderId": changes.folder_id.or(title.folder),
            "metadataProfileId": changes.metadata_profile_id.or_else(|| title.requests.first().and_then(|rid| request_add_options::get(conn,*rid)).and_then(|v| v.get("metadataProfileId").and_then(Value::as_i64))),
            "tags": proposed,
        });
        let mut prepared = Vec::new();
        if !changes.delete && (changes.option_change || changes.monitor_policy.is_some()) {
            let body = request_body(conn, title, changes);
            for request_id in &request_ids {
                let value = request_add_options::prepare(conn, actor, &title.kind, &title.metadata, &body)
                    .map_err(|error| match error {
                        AddOptionsError::Forbidden(message) | AddOptionsError::Invalid(message) => invalid(message),
                        AddOptionsError::Internal(message) => MassEditError::Internal(message),
                    })?;
                prepared.push((*request_id, value));
            }
        }
        request_count += request_ids.len();
        plan.push(PlanItem {
            catalog_id: title.id,
            kind: title.kind.clone(),
            title: title.title.clone(),
            request_ids,
            before,
            after,
            prepared,
        });
    }
    Ok((plan, request_count))
}

fn record_journal(
    conn: &Connection,
    actor: &User,
    action: &str,
    changes: &Changes,
    ids: &[i64],
    affected: usize,
    requests: usize,
    detail: Value,
    now: f64,
) -> Result<i64, MassEditError> {
    conn.execute(
        "INSERT INTO mass_edit_journal(actor_id,action,operation,selection,changes,affected,requests,detail,created) VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            actor.id,
            action,
            changes.operation(),
            json!(ids).to_string(),
            changes.canonical().to_string(),
            affected as i64,
            requests as i64,
            detail.to_string(),
            now
        ],
    )
    .map_err(internal)?;
    Ok(conn.last_insert_rowid())
}

/// Preview a mass edit. Writes an audit journal row (`action = preview`) but
/// never changes library state.
pub fn preview(conn: &Connection, actor: &User, input: &Value) -> Result<Value, MassEditError> {
    ensure(conn)?;
    let ids = selection(input)?;
    let changes = Changes::parse(input)?;
    let (plan, request_count) = build_plan(conn, actor, &ids, &changes)?;
    let now = now_epoch();
    let items: Vec<Value> = plan
        .iter()
        .map(|item| {
            json!({
                "catalogId": item.catalog_id,
                "title": item.title,
                "kind": item.kind,
                "requestIds": item.request_ids,
                "before": item.before,
                "after": item.after,
            })
        })
        .collect();
    let detail = json!({"items": items, "operation": changes.operation()});
    let journal_id = record_journal(
        conn,
        actor,
        "preview",
        &changes,
        &ids,
        plan.len(),
        request_count,
        detail.clone(),
        now,
    )?;
    Ok(json!({
        "preview": true,
        "operation": changes.operation(),
        "selected": ids.len(),
        "affected": plan.len(),
        "requests": request_count,
        "items": items,
        "changes": changes.canonical(),
        "warnings": if changes.delete { json!(["Library files and catalog metadata are kept; only library entries and queued jobs are removed."]) } else { json!([]) },
        "journalId": journal_id,
    }))
}

/// Apply a mass edit atomically. The caller should run this inside a write
/// transaction (`Db::write`); any validation error leaves the database intact.
pub fn apply(conn: &Connection, actor: &User, input: &Value) -> Result<Value, MassEditError> {
    ensure(conn)?;
    let ids = selection(input)?;
    let changes = Changes::parse(input)?;
    let (plan, request_count) = build_plan(conn, actor, &ids, &changes)?;
    let now = now_epoch();
    let mut affected = 0usize;
    for item in &plan {
        if changes.delete {
            for request_id in &item.request_ids {
                for table in [
                    "request_options",
                    "catalog_request_options",
                    "request_tv_scope",
                    "request_tag",
                    "request_state",
                    "request_approval",
                    "job_subscription",
                    "saved_request_start",
                ] {
                    let exists: bool = conn
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
                            [table],
                            |row| row.get(0),
                        )
                        .map_err(internal)?;
                    if !exists {
                        continue;
                    }
                    let column = if table == "job_subscription" || table == "saved_request_start" {
                        "request_id"
                    } else if table == "catalog_request_options" || table == "request_options" {
                        "request_id"
                    } else {
                        "request_id"
                    };
                    conn.execute(
                        &format!("DELETE FROM {table} WHERE {column}=?"),
                        [request_id],
                    )
                    .map_err(internal)?;
                }
            }
            conn.execute("DELETE FROM request WHERE catalog_id=?", [item.catalog_id])
                .map_err(internal)?;
            if conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false)
            {
                conn.execute(
                    "DELETE FROM acquisition_job WHERE catalog_id=?",
                    [item.catalog_id],
                )
                .map_err(internal)?;
            }
            conn.execute("DELETE FROM title_monitor WHERE catalog_id=?", [item.catalog_id])
                .map_err(internal)?;
            affected += 1;
            continue;
        }
        if changes.monitor_policy.is_some() || changes.monitor_new.is_some() {
            let existing = crate::monitor::get(conn, item.catalog_id).map_err(internal)?;
            let policy = changes
                .monitor_policy
                .clone()
                .or_else(|| existing.as_ref().map(|(p, _)| p.clone()))
                .unwrap_or_else(|| "all".into());
            let monitor_new = changes
                .monitor_new
                .clone()
                .or_else(|| existing.as_ref().map(|(_, n)| n.clone()))
                .unwrap_or_else(|| "none".into());
            crate::monitor::set(
                conn,
                item.catalog_id,
                item.request_ids.first().copied(),
                &policy,
                &monitor_new,
            )
            .map_err(invalid)?;
        }
        if changes.tags_replace.is_some() || !changes.tag_add.is_empty() || !changes.tag_remove.is_empty() {
            let current = crate::user_tags::catalog_tags(conn, item.catalog_id);
            let proposed = proposed_tags(&current, &changes);
            crate::user_tags::set_catalog_tags(conn, item.catalog_id, &proposed)
                .map_err(invalid)?;
            for request_id in &item.request_ids {
                crate::user_tags::set_request_tags(conn, *request_id, &proposed)
                    .map_err(invalid)?;
            }
        }
        for (request_id, prepared) in &item.prepared {
            request_add_options::apply(conn, *request_id, item.catalog_id, prepared)
                .map_err(|e| invalid(e.message()))?;
        }
        affected += 1;
    }
    let detail = json!({
        "operation": changes.operation(),
        "items": plan.iter().map(|item| json!({"catalogId": item.catalog_id, "title": item.title, "requestIds": item.request_ids})).collect::<Vec<_>>(),
    });
    let journal_id = record_journal(
        conn,
        actor,
        "apply",
        &changes,
        &ids,
        affected,
        request_count,
        detail.clone(),
        now,
    )?;
    let _ = crate::ops_log::write(
        conn,
        "info",
        "library",
        &format!(
            "Mass edit applied: {} for {} title{} ({} request{}).",
            changes.operation(),
            affected,
            if affected == 1 { "" } else { "s" },
            request_count,
            if request_count == 1 { "" } else { "s" }
        ),
        json!({"journalId": journal_id, "actorId": actor.id, "changes": changes.canonical(), "catalogIds": ids}),
        now,
    );
    Ok(json!({
        "applied": true,
        "operation": changes.operation(),
        "affected": affected,
        "requests": request_count,
        "items": plan.iter().map(|item| json!({"catalogId": item.catalog_id, "title": item.title, "kind": item.kind, "requestIds": item.request_ids, "before": item.before, "after": item.after})).collect::<Vec<_>>(),
        "journalId": journal_id,
        "message": if changes.delete {
            format!("Removed {affected} library entr{}; files and catalog metadata were kept.", if affected == 1 { "y" } else { "ies" })
        } else {
            format!("Updated {affected} library item{}.", if affected == 1 { "" } else { "s" })
        },
    }))
}

/// Recent audit journal entries, newest first.
pub fn journal(conn: &Connection, limit: usize) -> Result<Vec<Value>, MassEditError> {
    ensure(conn)?;
    let limit = limit.clamp(1, 200) as i64;
    let mut stmt = conn
        .prepare("SELECT id,actor_id,action,operation,selection,changes,affected,requests,detail,created FROM mass_edit_journal ORDER BY id DESC LIMIT ?")
        .map_err(internal)?;
    let rows = stmt
        .query_map([limit], |row| {
            let selection: String = row.get(4)?;
            let changes: String = row.get(5)?;
            let detail: String = row.get(8)?;
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "actorId": row.get::<_, i64>(1)?,
                "action": row.get::<_, String>(2)?,
                "operation": row.get::<_, String>(3)?,
                "selection": serde_json::from_str::<Value>(&selection).unwrap_or(Value::Null),
                "changes": serde_json::from_str::<Value>(&changes).unwrap_or(Value::Null),
                "affected": row.get::<_, i64>(6)?,
                "requests": row.get::<_, i64>(7)?,
                "detail": serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null),
                "created": row.get::<_, f64>(9)?,
            }))
        })
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    Ok(rows)
}

/// Map a catalog id to the library request ids owned by a user (for callers
/// that need to report what a mass edit touched).
pub fn request_ids_for(conn: &Connection, catalog_id: i64) -> Vec<i64> {
    let Ok(mut stmt) = conn.prepare("SELECT id FROM request WHERE catalog_id=? ORDER BY id") else {
        return Vec::new();
    };
    stmt.query_map([catalog_id], |row| row.get::<_, i64>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Group request counts by catalog id.
pub fn request_counts(conn: &Connection, ids: &[i64]) -> BTreeMap<i64, usize> {
    let mut out = BTreeMap::new();
    for id in ids {
        out.insert(*id, request_ids_for(conn, *id).len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn user(admin: bool) -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: admin,
            can_request: true,
        }
    }

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT);
             CREATE TABLE user_tag(id INTEGER PRIMARY KEY,name TEXT NOT NULL,color TEXT NOT NULL DEFAULT '',created REAL NOT NULL DEFAULT 0);
             CREATE TABLE catalog_tag(tag_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,PRIMARY KEY(tag_id,catalog_id));
             CREATE TABLE request_tag(tag_id INTEGER NOT NULL,request_id INTEGER NOT NULL,PRIMARY KEY(tag_id,request_id));
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,state TEXT,detached INTEGER DEFAULT 0);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,kind TEXT NOT NULL,profile_id INTEGER,routing_tags TEXT NOT NULL DEFAULT '[]');
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,name TEXT NOT NULL,description TEXT NOT NULL,media_types TEXT NOT NULL,definition TEXT NOT NULL);
             INSERT INTO catalog VALUES(1,'movie','One','{}'),(2,'tv','Two','{\"seasonList\":[{\"number\":1,\"episodeCount\":2}]}'),(3,'book','Three','{}');
             INSERT INTO request VALUES(10,1,1,'standard','any'),(11,1,2,'standard','any'),(12,1,3,'standard','any');
             INSERT INTO acquisition_job VALUES(1,1,'waiting',0),(2,2,'available',0);
             INSERT INTO library_folder VALUES(1,'Movies','/media/movies','movie',NULL,'[]');
             INSERT INTO quality_profile VALUES(1,'test:movie','HD','HD profile','[\"movie\"]','{}');",
        )
        .unwrap();
        soh_core_ensure(&conn);
        conn
    }

    fn soh_core_ensure(conn: &Connection) {
        ensure(conn).unwrap();
        crate::profiles::Profiles::new(conn).unwrap();
        crate::ops_log::initialize(conn).unwrap();
    }

    #[test]
    fn preview_and_apply_bulk_monitor_tags_and_options() {
        let conn = conn();
        let owner = user(true);
        let preview = preview(
            &conn,
            &owner,
            &json!({"catalogIds":[1,2],"changes":{"monitorPolicy":"first","monitorNew":"new","tags":["vip"]}}),
        )
        .unwrap();
        assert_eq!(preview["affected"], 2);
        assert_eq!(preview["items"].as_array().unwrap().len(), 2);
        // Preview did not mutate.
        assert!(crate::monitor::get(&conn, 1).unwrap().is_none());
        assert!(crate::user_tags::catalog_tags(&conn, 1).is_empty());

        let applied = apply(
            &conn,
            &owner,
            &json!({"catalogIds":[1,2],"changes":{"monitorPolicy":"first","monitorNew":"new","tags":["vip"]}}),
        )
        .unwrap();
        assert_eq!(applied["affected"], 2);
        assert_eq!(applied["requests"], 2);
        assert_eq!(crate::monitor::get(&conn, 1).unwrap().unwrap().0, "first");
        assert_eq!(crate::user_tags::catalog_tags(&conn, 2), vec!["vip".to_string()]);
        assert_eq!(crate::user_tags::request_tags(&conn, 11), vec!["vip".to_string()]);

        // Admin routing options validate each item's media kind.
        let routed = apply(
            &conn,
            &owner,
            &json!({"catalogIds":[1],"changes":{"qualityProfileId":1,"rootFolderId":1}}),
        )
        .unwrap();
        assert_eq!(routed["affected"], 1);
        let saved = request_add_options::get(&conn, 10).unwrap();
        assert_eq!(saved["qualityProfileId"], json!(1));
        assert_eq!(saved["folderId"], json!(1));
        assert_eq!(crate::user_tags::catalog_tags(&conn, 1), vec!["vip".to_string()]);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM mass_edit_journal WHERE action='apply'", [], |r| r.get::<_, i64>(0)).unwrap(),
            2
        );
        let log: i64 = conn
            .query_row("SELECT count(*) FROM app_log WHERE component='library'", [], |r| r.get::<_, i64>(0))
            .unwrap();
        assert_eq!(log, 2);
    }

    #[test]
    fn tag_delta_and_delete_are_isolated() {
        let conn = conn();
        let owner = user(true);
        crate::user_tags::set_catalog_tags(&conn, 1, &["keep".into(), "drop".into()]).unwrap();
        let applied = apply(
            &conn,
            &owner,
            &json!({"catalogIds":[1],"changes":{"tagAdd":["new"],"tagRemove":["drop"]}}),
        )
        .unwrap();
        assert_eq!(applied["affected"], 1);
        assert_eq!(
            crate::user_tags::catalog_tags(&conn, 1),
            vec!["keep".to_string(), "new".to_string()]
        );

        let preview_delete = preview(
            &conn,
            &owner,
            &json!({"catalogIds":[1],"changes":{"delete":true}}),
        )
        .unwrap();
        assert_eq!(preview_delete["operation"], "delete");
        assert_eq!(
            conn.query_row("SELECT count(*) FROM request WHERE catalog_id=1", [], |r| r.get::<_, i64>(0)).unwrap(),
            1
        );
        let removed = apply(
            &conn,
            &owner,
            &json!({"catalogIds":[1],"changes":{"delete":true}}),
        )
        .unwrap();
        assert_eq!(removed["requests"], 1);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM request WHERE catalog_id=1", [], |r| r.get::<_, i64>(0)).unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM catalog WHERE id=1", [], |r| r.get::<_, i64>(0)).unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM acquisition_job WHERE catalog_id=1", [], |r| r.get::<_, i64>(0)).unwrap(),
            0
        );
        assert_eq!(journal(&conn, 10).unwrap().len(), 3);
    }

    #[test]
    fn rejects_empty_selection_and_unknown_policy() {
        let conn = conn();
        let owner = user(true);
        assert!(preview(&conn, &owner, &json!({"catalogIds":[]})).is_err());
        assert!(preview(&conn, &owner, &json!({"catalogIds":[1],"changes":{"monitorPolicy":"sometimes"}})).is_err());
        assert!(preview(&conn, &owner, &json!({"catalogIds":[1],"changes":{}})).is_err());
        assert!(preview(&conn, &owner, &json!({"catalogIds":[999],"changes":{"monitorPolicy":"all"}})).is_err());
    }
}
