//! Indexer operations added for parity with Prowlarr/Sonarr/Radarr indexer
//! management: sync profiles, app sync, per-indexer daily query/grab limits,
//! and Newznab/Torznab per-indexer and aggregate feeds.

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS indexer_usage (
    indexer_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    day TEXT NOT NULL,
    queries INTEGER NOT NULL DEFAULT 0,
    grabs INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (indexer_id, day)
);
CREATE TABLE IF NOT EXISTS indexer_sync_state (
    app_id INTEGER NOT NULL,
    indexer_name TEXT NOT NULL,
    remote_id INTEGER NOT NULL,
    PRIMARY KEY (app_id, indexer_name)
);
CREATE TABLE IF NOT EXISTS indexer_sync_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    app_id INTEGER,
    app_name TEXT NOT NULL,
    at TEXT NOT NULL,
    added INTEGER NOT NULL DEFAULT 0,
    updated INTEGER NOT NULL DEFAULT 0,
    removed INTEGER NOT NULL DEFAULT 0,
    errors TEXT NOT NULL DEFAULT ''
);
";

pub fn ensure_schema(conn: &Connection) {
    let _ = conn.execute_batch(SCHEMA);
}

pub fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// Read-only check used when ranking eligible releases before a grab.
pub fn usage_allows(conn: &Connection, indexer_id: i64, metric: &str, limit: i64, day: &str) -> bool {
    if limit <= 0 {
        return true;
    }
    ensure_schema(conn);
    let column = if metric == "grabs" { "grabs" } else { "queries" };
    let current: i64 = conn
        .query_row(
            &format!("SELECT {column} FROM indexer_usage WHERE indexer_id=? AND day=?"),
            params![indexer_id, day],
            |row| row.get(0),
        )
        .unwrap_or(0);
    current < limit
}

/// Atomically check and consume one unit of a daily per-indexer budget.
/// `limit == 0` means unlimited, but usage is still counted for reporting.
pub fn consume_usage(
    conn: &Connection,
    indexer_id: i64,
    name: &str,
    metric: &str,
    limit: i64,
    day: &str,
) -> bool {
    ensure_schema(conn);
    let column = if metric == "grabs" { "grabs" } else { "queries" };
    let current: i64 = conn
        .query_row(
            &format!("SELECT {column} FROM indexer_usage WHERE indexer_id=? AND day=?"),
            params![indexer_id, day],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if limit > 0 && current >= limit {
        return false;
    }
    let other = if column == "grabs" { "queries" } else { "grabs" };
    let _ = conn.execute(
        &format!(
            "INSERT INTO indexer_usage(indexer_id,name,day,{column},{other}) VALUES(?,?,?,1,0)
             ON CONFLICT(indexer_id,day) DO UPDATE SET name=excluded.name, {column}={column}+1"
        ),
        params![indexer_id, name, day],
    );
    true
}

pub fn usage_for_day(conn: &Connection, day: &str) -> Value {
    ensure_schema(conn);
    let mut statement = conn
        .prepare("SELECT indexer_id, name, queries, grabs FROM indexer_usage WHERE day=? ORDER BY name")
        .unwrap();
    let rows: Vec<Value> = statement
        .query_map(params![day], |row| {
            Ok(json!({
                "indexerId": row.get::<_, i64>(0)?,
                "name": row.get::<_, String>(1)?,
                "queries": row.get::<_, i64>(2)?,
                "grabs": row.get::<_, i64>(3)?,
            }))
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    json!({"day": day, "usage": rows})
}

pub fn reset_usage(conn: &Connection, indexer_id: Option<i64>, day: &str) -> usize {
    ensure_schema(conn);
    match indexer_id {
        Some(id) => conn
            .execute("DELETE FROM indexer_usage WHERE indexer_id=? AND day=?", params![id, day])
            .unwrap_or(0),
        None => conn.execute("DELETE FROM indexer_usage WHERE day=?", params![day]).unwrap_or(0),
    }
}

const PROFILE_NAME_CHARS: &str = "Indexer name must be 1–60 letters, numbers, spaces, dashes or underscores.";

pub fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 60
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
}

pub fn validate_profile(payload: &Value, profiles: &mut Vec<Value>, replaces: Option<&str>) -> Result<Value, String> {
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| valid_profile_name(name))
        .ok_or_else(|| PROFILE_NAME_CHARS.to_string())?
        .to_string();
    if profiles.iter().any(|p| p.get("name").and_then(Value::as_str) == Some(name.as_str()) && replaces != Some(name.as_str())) {
        return Err("A sync profile with that name already exists.".into());
    }
    let search_enabled = payload.get("searchEnabled").and_then(Value::as_bool).unwrap_or(true);
    let rss_enabled = payload.get("rssEnabled").and_then(Value::as_bool).unwrap_or(true);
    let min_seeders = match payload.get("minSeeders") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64().ok_or_else(|| "Use minimum seeders from 0 to 100000.".to_string())?,
        Some(_) => return Err("Use minimum seeders from 0 to 100000.".into()),
    };
    if !(0..=100_000).contains(&min_seeders) {
        return Err("Use minimum seeders from 0 to 100000.".into());
    }
    let this = json!({
        "name": name,
        "searchEnabled": search_enabled,
        "rssEnabled": rss_enabled,
        "minSeeders": min_seeders
    });
    profiles.retain(|p| p.get("name").and_then(Value::as_str) != Some(name.as_str()) && replaces != p.get("name").and_then(Value::as_str));
    profiles.push(this.clone());
    profiles.sort_by(|a, b| a.get("name").and_then(Value::as_str).cmp(&b.get("name").and_then(Value::as_str)));
    Ok(this)
}

fn mask_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("pass") || lower.contains("secret") || lower.contains("token") || lower.contains("apikey") || lower.contains("api_key") || lower.contains("cookie")
}

pub fn validate_app(payload: &Value, apps: &mut Vec<Value>, existing_id: Option<i64>) -> Result<Value, String> {
    let existing = existing_id.and_then(|id| apps.iter().find(|a| a.get("id").and_then(Value::as_i64) == Some(id)).cloned());
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| valid_profile_name(name))
        .ok_or_else(|| "App name must be 1–60 letters, numbers, spaces, dashes or underscores.".to_string())?
        .to_string();
    if apps.iter().any(|a| {
        a.get("name").and_then(Value::as_str) == Some(name.as_str()) && a.get("id").and_then(Value::as_i64) != existing_id
    }) {
        return Err("An app with that name already exists.".into());
    }
    let kind = match payload.get("kind").and_then(Value::as_str).unwrap_or("") {
        "sonarr" => "sonarr",
        "radarr" => "radarr",
        "prowlarr" => "prowlarr",
        _ => return Err("Choose Sonarr, Radarr or Prowlarr as the app type.".into()),
    };
    let url = payload
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "Enter the app URL.".to_string())
        .and_then(|url| crate::paths::valid_url(url).map_err(|e| e.to_string()))?;
    let key_input = payload.get("apiKey").and_then(Value::as_str).map(str::trim).unwrap_or("");
    let api_key = if key_input.is_empty() {
        existing
            .as_ref()
            .and_then(|app| app.get("apiKey").and_then(Value::as_str))
            .map(str::to_string)
            .ok_or_else(|| "Enter the app API key.".to_string())?
    } else {
        key_input.to_string()
    };
    if api_key.len() > 512 || api_key.chars().any(|c| c.is_control()) {
        return Err("Enter a valid app API key.".into());
    }
    let sync_level = match payload.get("syncLevel").and_then(Value::as_str).unwrap_or("full") {
        "full" => "full",
        "addOnly" => "addOnly",
        "removeOnly" => "removeOnly",
        _ => return Err("Choose sync level full, addOnly or removeOnly.".into()),
    };
    let enabled = payload.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let mut tags = Vec::new();
    if let Some(values) = payload.get("tags").and_then(Value::as_array) {
        if values.len() > 20 {
            return Err("Use at most 20 app tags.".into());
        }
        for value in values {
            let tag = value.as_str().map(str::trim).unwrap_or("");
            if tag.is_empty() || tag.len() > 40 || tag.chars().any(|c| c.is_control()) {
                return Err("Tags must be 1–40 characters.".into());
            }
            if !tags.contains(&json!(tag)) {
                tags.push(json!(tag));
            }
        }
    }
    let id = existing_id.or_else(|| apps.iter().filter_map(|a| a.get("id").and_then(Value::as_i64)).max().map(|m| m + 1)).unwrap_or(1);
    let app = json!({
        "id": id,
        "name": name,
        "kind": kind,
        "url": url,
        "apiKey": api_key,
        "enabled": enabled,
        "syncLevel": sync_level,
        "tags": tags
    });
    apps.retain(|a| a.get("id").and_then(Value::as_i64) != Some(id));
    apps.push(app.clone());
    apps.sort_by_key(|a| a.get("id").and_then(Value::as_i64).unwrap_or(0));
    Ok(app)
}

pub fn public_app(app: &Value) -> Value {
    let mut out = Map::new();
    for (key, value) in app.as_object().into_iter().flatten() {
        if mask_key(key) {
            let set = value.as_str().is_some_and(|v| !v.is_empty());
            out.insert("apiKeySet".into(), json!(set));
        } else {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

fn app_api_base(app: &Value) -> String {
    let base = app.get("url").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
    let version = if app.get("kind").and_then(Value::as_str) == Some("prowlarr") { "v1" } else { "v3" };
    format!("{base}/api/{version}")
}

fn app_request(app: &Value, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let url = format!("{}{}", app_api_base(app), path);
    let key = app.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let agent = crate::outbound::agent(0, Some(std::time::Duration::from_secs(20)))
        .map_err(|_| "The app could not be reached.".to_string())?;
    let request = match method {
        "get" => agent.get(&url),
        "post" => agent.post(&url),
        "put" => agent.put(&url),
        "delete" => agent.delete(&url),
        _ => agent.get(&url),
    }
    .set("X-Api-Key", key)
    .set("User-Agent", "StoriesOnHand/1.0")
    .set("Accept", "application/json");
    let outcome = match (method, body) {
        (_, Some(body)) => request
            .set("Content-Type", "application/json")
            .send_string(&body.to_string()),
        _ => request.call(),
    };
    match outcome {
        Ok(response) => {
            let status = response.status();
            let text = response.into_string().unwrap_or_default();
            if !(200..300).contains(&status) {
                return Err(format!("HTTP {status} from the app"));
            }
            if text.trim().is_empty() {
                Ok(Value::Null)
            } else {
                serde_json::from_str(&text).map_err(|_| "The app returned an unreadable response.".to_string())
            }
        }
        Err(ureq::Error::Status(status, _)) => Err(format!("HTTP {status} from the app")),
        Err(_) => Err("The app could not be reached.".to_string()),
    }
}

pub fn app_kind_label(app: &Value) -> &'static str {
    match app.get("kind").and_then(Value::as_str) {
        Some("radarr") => "Radarr",
        Some("prowlarr") => "Prowlarr",
        _ => "Sonarr",
    }
}

fn categories_for(indexer: &Value) -> Vec<i64> {
    indexer
        .get("categories")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split(',')
        .filter_map(|part| part.trim().parse::<i64>().ok())
        .collect()
}

fn remote_payload(app: &Value, indexer: &Value) -> Value {
    let kind = indexer.get("kind").and_then(Value::as_str).unwrap_or("newznab");
    let protocol = if kind == "newznab" { "usenet" } else { "torrent" };
    let implementation = match kind {
        "torznab" => "Torznab",
        "cardigann" => "Cardigann",
        _ => "Newznab",
    };
    let contract = format!("{implementation}Settings");
    let mut fields = vec![
        json!({"name": "baseUrl", "value": indexer.get("url").cloned().unwrap_or(json!(""))}),
        json!({"name": "apiKey", "value": indexer.get("api_key").cloned().unwrap_or(json!(""))}),
    ];
    if kind == "cardigann" {
        let definition = indexer.get("definition").and_then(Value::as_str).unwrap_or("");
        let definition_id = crate::cardigann::summary(definition).map(|s| s.get("id").cloned().unwrap_or(json!("cardigann"))).unwrap_or(json!("cardigann"));
        fields = vec![
            json!({"name": "baseUrl", "value": indexer.get("url").cloned().unwrap_or(json!(""))}),
            json!({"name": "definitionFile", "value": definition_id}),
        ];
    } else {
        let cats = categories_for(indexer);
        fields.push(json!({"name": "categories", "value": cats}));
        if kind == "newznab" {
            fields.push(json!({"name": "downloadClientId", "value": 0}));
        }
    }
    json!({
        "name": indexer.get("name").cloned().unwrap_or(json!("Indexer")),
        "implementation": implementation,
        "implementationName": indexer.get("name").cloned().unwrap_or(json!("Indexer")),
        "configContract": contract,
        "protocol": protocol,
        "priority": indexer.get("priority").cloned().unwrap_or(json!(25)),
        "enable": true,
        "enableRss": true,
        "enableAutomaticSearch": true,
        "enableInteractiveSearch": true,
        "fields": fields,
        "tags": app.get("tags").cloned().unwrap_or(json!([]))
    })
}

fn remote_id(item: &Value) -> i64 {
    item.get("id").and_then(Value::as_i64).unwrap_or(0)
}

fn remote_name(item: &Value) -> String {
    item.get("name").and_then(Value::as_str).unwrap_or("").to_string()
}

/// Push SOH indexers to every enabled app. Only indexers written by SOH are
/// ever deleted (`indexer_sync_state`), so manually managed app indexers are
/// never removed.
pub fn run_sync(conn: &Connection, indexers: &[Value], apps: &[Value]) -> Value {
    ensure_schema(conn);
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut results = Vec::new();
    for app in apps.iter().filter(|app| app.get("enabled").and_then(Value::as_bool).unwrap_or(true)) {
        let app_id = app.get("id").and_then(Value::as_i64).unwrap_or(0);
        let app_name = app.get("name").and_then(Value::as_str).unwrap_or("App");
        let level = app.get("syncLevel").and_then(Value::as_str).unwrap_or("full");
        let mut added = 0i64;
        let mut updated = 0i64;
        let mut removed = 0i64;
        let mut errors: Vec<String> = Vec::new();
        let remote = match app_request(app, "get", "/indexer", None) {
            Ok(Value::Array(list)) => list,
            Ok(_) => {
                errors.push("The app did not return an indexer list.".into());
                Vec::new()
            }
            Err(error) => {
                errors.push(error);
                Vec::new()
            }
        };
        let reachable = errors.is_empty();
        let desired: Vec<&Value> = indexers
            .iter()
            .filter(|indexer| indexer.get("enabled").and_then(Value::as_bool).unwrap_or(true))
            .collect();
        let mut state: Vec<(String, i64)> = conn
            .prepare("SELECT indexer_name, remote_id FROM indexer_sync_state WHERE app_id=?")
            .and_then(|mut stmt| {
                stmt.query_map(params![app_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap_or_default();
        if reachable && level != "removeOnly" {
            for indexer in &desired {
                let name = indexer.get("name").and_then(Value::as_str).unwrap_or("Indexer");
                let kind = indexer.get("kind").and_then(Value::as_str).unwrap_or("newznab");
                if kind == "cardigann" && app.get("kind").and_then(Value::as_str) != Some("prowlarr") {
                    errors.push(format!("{name}: Cardigann indexers can only sync to Prowlarr."));
                    continue;
                }
                let payload = remote_payload(app, indexer);
                let existing = remote.iter().find(|item| remote_name(item) == name && remote_id(item) > 0);
                if let Some(existing) = existing {
                    if level == "full" {
                        match app_request(app, "put", &format!("/indexer/{}", remote_id(existing)), Some(&payload)) {
                            Ok(_) => {
                                updated += 1;
                                if let Some(entry) = state.iter_mut().find(|(state_name, _)| state_name == name) {
                                    entry.1 = remote_id(existing);
                                } else {
                                    state.push((name.to_string(), remote_id(existing)));
                                }
                            }
                            Err(error) => errors.push(format!("{name}: {error}")),
                        }
                    } else if !state.iter().any(|(state_name, _)| state_name == name) {
                        state.push((name.to_string(), remote_id(existing)));
                    }
                } else if level == "full" || level == "addOnly" {
                    match app_request(app, "post", "/indexer", Some(&payload)) {
                        Ok(created) => {
                            added += 1;
                            let id = remote_id(&created);
                            if id > 0 {
                                state.retain(|(state_name, _)| state_name != name);
                                state.push((name.to_string(), id));
                            }
                        }
                        Err(error) => errors.push(format!("{name}: {error}")),
                    }
                }
            }
        }
        if reachable && (level == "full" || level == "removeOnly") {
            // Delete only indexers SOH previously created that are no longer desired.
            let desired_names: Vec<&str> = desired
                .iter()
                .filter_map(|indexer| indexer.get("name").and_then(Value::as_str))
                .collect();
            let stale: Vec<(String, i64)> = state
                .iter()
                .filter(|(name, remote_ident)| !desired_names.contains(&name.as_str()) && remote.iter().any(|item| remote_id(item) == *remote_ident))
                .cloned()
                .collect();
            for (name, id) in stale {
                match app_request(app, "delete", &format!("/indexer/{id}"), None) {
                    Ok(_) => {
                        removed += 1;
                        state.retain(|(state_name, _)| state_name != &name);
                    }
                    Err(error) => errors.push(format!("{name}: {error}")),
                }
            }
        }
        if reachable {
            let _ = conn.execute("DELETE FROM indexer_sync_state WHERE app_id=?", params![app_id]);
            for (name, id) in &state {
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO indexer_sync_state(app_id,indexer_name,remote_id) VALUES(?,?,?)",
                    params![app_id, name, id],
                );
            }
        }
        let status = if errors.is_empty() { "ok" } else if added + updated + removed > 0 { "partial" } else { "error" };
        let _ = conn.execute(
            "INSERT INTO indexer_sync_runs(app_id,app_name,at,added,updated,removed,errors) VALUES(?,?,?,?,?,?,?)",
            params![app_id, app_name, now, added, updated, removed, errors.join("; ")],
        );
        results.push(json!({
            "appId": app_id,
            "appName": app_name,
            "appKind": app_kind_label(app),
            "status": status,
            "added": added,
            "updated": updated,
            "removed": removed,
            "errors": errors
        }));
    }
    json!({"at": now, "results": results})
}

/// Verify an app connection by listing its indexers.
pub fn test_app(app: &Value) -> Value {
    match app_request(app, "get", "/indexer", None) {
        Ok(Value::Array(rows)) => json!({
            "ok": true,
            "message": format!("{} answered with {} indexer(s).", app_kind_label(app), rows.len()),
            "indexers": rows.len()
        }),
        Ok(_) => json!({"ok": false, "message": "The app did not return an indexer list."}),
        Err(error) => json!({"ok": false, "message": error}),
    }
}

pub fn recent_runs(conn: &Connection, limit: i64) -> Vec<Value> {
    ensure_schema(conn);
    let mut statement = conn
        .prepare("SELECT app_name, at, added, updated, removed, errors FROM indexer_sync_runs ORDER BY id DESC LIMIT ?")
        .unwrap();
    statement
        .query_map(params![limit.min(200)], |row| {
            Ok(json!({
                "appName": row.get::<_, String>(0)?,
                "at": row.get::<_, String>(1)?,
                "added": row.get::<_, i64>(2)?,
                "updated": row.get::<_, i64>(3)?,
                "removed": row.get::<_, i64>(4)?,
                "errors": row.get::<_, String>(5)?,
            }))
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect()
}

// ---------------------------------------------------------------------------
// Newznab / Torznab feeds
// ---------------------------------------------------------------------------

pub fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn rfc2822_now() -> String {
    chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S +0000").to_string()
}

fn item_category(kind: &str) -> &'static str {
    match kind {
        "movie" => "2000",
        "tv" | "anime" => "5000",
        "audiobook" => "3030",
        "book" => "7020",
        _ => "7000",
    }
}

pub fn caps_xml(indexer: Option<&Value>) -> String {
    let configured = indexer.and_then(|row| row.get("categories")).and_then(Value::as_str).unwrap_or("");
    let mut cats: Vec<String> = configured
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect();
    if cats.is_empty() {
        cats = vec!["2000".into(), "3000".into(), "5000".into(), "7000".into()];
    }
    let mut category_xml = String::new();
    for (cat, name) in [
        ("2000", "Movies"),
        ("3000", "Audio"),
        ("5000", "TV"),
        ("7000", "Books"),
        ("3030", "Audiobooks"),
        ("7020", "Ebooks"),
    ] {
        if cats.iter().any(|c| c == cat || c.starts_with(cat) || cat.starts_with(c.as_str())) {
            category_xml.push_str(&format!(
                "    <category id=\"{cat}\" name=\"{name}\"><subcat id=\"{cat}\" name=\"{name}\"/></category>\n"
            ));
        }
    }
    let protocol = indexer
        .and_then(|row| row.get("kind"))
        .and_then(Value::as_str)
        .map(|kind| if kind == "newznab" { "usenet" } else { "torrent" })
        .unwrap_or("torrent");
    let title = xml_escape(indexer.and_then(|row| row.get("name")).and_then(Value::as_str).unwrap_or("Stories on Hand"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<caps>\n  <server title=\"{title}\" version=\"1.0\"/>\n  <limits max=\"100\" default=\"100\"/>\n  <searching>\n    <search available=\"yes\" supportedParams=\"q,cat,limit,offset,extended\"/>\n    <tv-search available=\"yes\" supportedParams=\"q,cat,limit,offset,season,ep\"/>\n    <movie-search available=\"yes\" supportedParams=\"q,cat,limit,offset,imdbid\"/>\n    <audio-search available=\"yes\" supportedParams=\"q,cat,limit,offset\"/>\n    <book-search available=\"yes\" supportedParams=\"q,cat,limit,offset\"/>\n  </searching>\n  <categories>\n{category_xml}  </categories>\n</caps>\n<!-- protocol: {protocol} -->\n"
    )
}

pub fn feed_xml(indexer: Option<&Value>, results: &[Value], _query: &str, offset: usize) -> String {
    let title = xml_escape(indexer.and_then(|row| row.get("name")).and_then(Value::as_str).unwrap_or("Stories on Hand"));
    let protocol = indexer
        .and_then(|row| row.get("kind"))
        .and_then(Value::as_str)
        .map(|kind| if kind == "newznab" { "usenet" } else { "torrent" })
        .unwrap_or("torrent");
    let mut items = String::new();
    for release in results.iter().skip(offset) {
        let release_title = release.get("title").and_then(Value::as_str).unwrap_or("");
        let guid = release.get("guid").and_then(Value::as_str).unwrap_or(release_title);
        let link = release.get("downloadUrl").and_then(Value::as_str).unwrap_or("");
        let magnet = release.get("magnetUrl").and_then(Value::as_str).unwrap_or("");
        let download = if link.is_empty() { magnet } else { link };
        let size = release.get("size").and_then(Value::as_i64).unwrap_or(0);
        let seeders = release.get("seeders").and_then(Value::as_i64).unwrap_or(0);
        let peers = release.get("peers").and_then(Value::as_i64).unwrap_or(seeders);
        let category = item_category(release.get("kind").and_then(Value::as_str).unwrap_or(""));
        let indexer_name = release
            .get("indexer")
            .and_then(Value::as_str)
            .unwrap_or(indexer.and_then(|row| row.get("name")).and_then(Value::as_str).unwrap_or(""));
        let date = release.get("publishDate").and_then(Value::as_str).unwrap_or("");
        let date = if date.is_empty() { rfc2822_now() } else { date.to_string() };
        let enclosure_type = if protocol == "usenet" { "application/x-nzb" } else { "application/x-bittorrent" };
        items.push_str(&format!(
            "    <item>\n      <title>{title}</title>\n      <guid isPermaLink=\"false\">{guid}</guid>\n      <link>{link}</link>\n      <comments>{link}</comments>\n      <pubDate>{date}</pubDate>\n      <category>{category}</category>\n      <enclosure url=\"{link}\" length=\"{size}\" type=\"{enclosure_type}\"/>\n      <newznab:attr name=\"category\" value=\"{category}\"/>\n      <newznab:attr name=\"size\" value=\"{size}\"/>\n      <newznab:attr name=\"seeders\" value=\"{seeders}\"/>\n      <newznab:attr name=\"peers\" value=\"{peers}\"/>\n      <newznab:attr name=\"indexer\" value=\"{indexer}\"/>\n    </item>\n",
            title = xml_escape(release_title),
            guid = xml_escape(guid),
            link = xml_escape(download),
            date = xml_escape(&date),
            category = category,
            size = size,
            seeders = seeders,
            peers = peers,
            indexer = xml_escape(indexer_name),
            enclosure_type = enclosure_type,
        ));
    }
    let total = results.len();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\" xmlns:torznab=\"http://torznab.com/schemas/2015/feed\">\n  <channel>\n    <title>{title}</title>\n    <link>https://storiesonhand.local/</link>\n    <description>Stories on Hand indexer feed</description>\n    <language>en-us</language>\n    <newznab:response offset=\"{offset}\" total=\"{total}\"/>\n{items}  </channel>\n</rss>\n",
        title = title,
        offset = offset,
        total = total,
        items = items
    )
}

/// Run a feed query against one indexer (or all given indexers for the
/// aggregate endpoint) and render the Newznab/Torznab XML response.
pub fn feed_response(conn: Option<&Connection>, indexer: Option<&Value>, indexers: &[Value], profiles: &[Value], params: &std::collections::HashMap<String, String>) -> Result<String, String> {
    let t = params.get("t").map(String::as_str).unwrap_or("search");
    if t == "caps" {
        return Ok(caps_xml(indexer));
    }
    if !matches!(t, "search" | "tvsearch" | "moviesearch" | "music" | "book") {
        return Err("Unsupported Newznab function.".into());
    }
    if let Some(indexer) = indexer {
        if let Some(profile_name) = indexer.get("profile").and_then(Value::as_str).filter(|name| !name.is_empty()) {
            if let Some(profile) = profiles.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(profile_name)) {
                if profile.get("rssEnabled").and_then(Value::as_bool) == Some(false) && profile.get("searchEnabled").and_then(Value::as_bool) == Some(false) {
                    return Err("This indexer's sync profile has disabled feeds.".into());
                }
            }
        }
    }
    let query = params.get("q").cloned().unwrap_or_default();
    if query.trim().is_empty() {
        return Ok(feed_xml(indexer, &[], "", 0));
    }
    let cat = params.get("cat").map(String::as_str).unwrap_or("");
    let kind = if t == "tvsearch" || cat.starts_with("5000") { "tv" } else if cat.starts_with("3") { "audiobook" } else if cat.starts_with("7") { "book" } else { "movie" };
    let item = json!({"kind": kind, "title": query.trim(), "aliases": []});
    let unit = json!({});
    let day = today();
    let results = if let Some(indexer) = indexer {
        let limit = indexer.get("queryLimit").and_then(Value::as_i64).unwrap_or(0);
        let indexer_id = indexer.get("id").and_then(Value::as_i64).unwrap_or(0);
        if let Some(conn) = conn {
            let name = indexer.get("name").and_then(Value::as_str).unwrap_or("Indexer");
            if !consume_usage(conn, indexer_id, name, "queries", limit, &day) {
                return Err("This indexer reached its daily query limit.".into());
            }
        }
        crate::native_indexers::search(indexer, &item, &unit)?
    } else {
        crate::native_indexers::search_all_with(conn, indexers, profiles, &item, &unit, &day)?
    };
    let offset = params.get("offset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    let limit = params.get("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(100).min(100);
    let limited: Vec<Value> = results.into_iter().skip(offset).take(limit).collect();
    Ok(feed_xml(indexer, &limited, &query, offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_budget_is_enforced_and_resettable() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn);
        assert!(consume_usage(&conn, 1, "A", "queries", 2, "2026-12-25"));
        assert!(consume_usage(&conn, 1, "A", "queries", 2, "2026-12-25"));
        assert!(!consume_usage(&conn, 1, "A", "queries", 2, "2026-12-25"));
        assert!(consume_usage(&conn, 1, "A", "grabs", 1, "2026-12-25"));
        assert!(!consume_usage(&conn, 1, "A", "grabs", 1, "2026-12-25"));
        // Next day gets a fresh budget.
        assert!(consume_usage(&conn, 1, "A", "queries", 2, "2026-12-26"));
        let usage = usage_for_day(&conn, "2026-12-25");
        assert_eq!(usage["usage"][0]["queries"], json!(2));
        assert_eq!(usage["usage"][0]["grabs"], json!(1));
        assert_eq!(reset_usage(&conn, Some(1), "2026-12-25"), 1);
        assert_eq!(usage_for_day(&conn, "2026-12-25")["usage"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn profile_and_app_validation_keep_secrets_write_only() {
        let mut profiles = Vec::new();
        validate_profile(&json!({"name": "Fast", "searchEnabled": false, "rssEnabled": true, "minSeeders": 25}), &mut profiles, None).unwrap();
        let renamed = validate_profile(&json!({"name": "Fast", "minSeeders": 10}), &mut profiles, Some("Fast")).unwrap();
        assert_eq!(renamed["minSeeders"], json!(10));
        assert_eq!(profiles.len(), 1);
        assert!(validate_profile(&json!({"name": "bad\nname"}), &mut profiles, None).is_err());

        let mut apps = Vec::new();
        let app = validate_app(
            &json!({"name": "Radarr", "kind": "radarr", "url": "http://radarr:7878/", "apiKey": "secret-key", "syncLevel": "full", "tags": ["soh"]}),
            &mut apps,
            None,
        )
        .unwrap();
        let public = public_app(&app);
        assert_eq!(public["apiKeySet"], json!(true));
        assert!(public.get("apiKey").is_none());
        assert!(!public.to_string().contains("secret-key"));
        // Updating with a blank key keeps the stored key.
        let updated = validate_app(&json!({"name": "Radarr", "kind": "radarr", "url": "http://radarr:7878", "apiKey": "", "syncLevel": "addOnly"}), &mut apps, Some(app["id"].as_i64().unwrap())).unwrap();
        assert_eq!(updated["apiKey"], json!("secret-key"));
        assert_eq!(updated["syncLevel"], json!("addOnly"));
    }

    #[test]
    fn feed_xml_escapes_and_caps_reports_categories() {
        let indexer = json!({"id": 1, "name": "Example & Co", "kind": "newznab", "categories": "2000,5000"});
        let caps = caps_xml(Some(&indexer));
        assert!(caps.contains("category id=\"2000\"") && caps.contains("category id=\"5000\""));
        assert!(!caps.contains("category id=\"3030\""));
        let feed = feed_xml(Some(&indexer), &[json!({"title": "A <B> & C", "guid": "g-1", "downloadUrl": "https://x.test/dl?a=1&b=2", "size": 10, "seeders": 5, "kind": "movie"})], "x", 0);
        assert!(feed.contains("A &lt;B&gt; &amp; C"));
        assert!(feed.contains("<newznab:attr name=\"seeders\" value=\"5\"/>"));
        assert!(feed.contains("<newznab:response offset=\"0\" total=\"1\"/>"));
    }
}
