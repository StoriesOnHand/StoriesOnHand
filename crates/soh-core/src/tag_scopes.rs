//! Tag-scoped behaviour selectors.
//!
//! Tags are plain labels until an administrator binds a scope to a tag name.
//! Scoped behaviour is evaluated on each decision from the item's *current*
//! tags, so removing a tag drops the scoped behaviour on the next evaluation.
use regex::Regex;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub const RELEASE_PROFILES_KEY: &str = "tag-release-profiles";
pub const DOWNLOAD_ROUTES_KEY: &str = "tag-download-routes";
pub const FEED_TAGS_KEY: &str = "release-feed-tags";

fn clean_tag(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 40 || name.contains(',') {
        return Err("Choose a tag name of 1–40 characters without commas.".to_string());
    }
    Ok(name)
}

fn string_list(value: Option<&Value>, field: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| format!("{field} must be a list of text terms."))?;
                let term: String = text.trim().chars().take(200).collect();
                if !term.is_empty() {
                    out.push(term);
                }
            }
            if out.len() > 50 {
                return Err(format!("{field} can hold at most 50 terms."));
            }
            Ok(out)
        }
        Some(_) => Err(format!("{field} must be a list of text terms.")),
    }
}

/// Validate and normalise `tag-release-profiles` rules.
pub fn validate_release_profiles(value: &Value) -> Result<Value, String> {
    let rows = value
        .as_array()
        .ok_or_else(|| "Choose a list of tag release-profile rules.".to_string())?;
    if rows.len() > 100 {
        return Err("Use at most 100 tag release-profile rules.".to_string());
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "Choose a valid tag release-profile rule.".to_string())?;
        if object
            .keys()
            .any(|k| !matches!(k.as_str(), "tag" | "mustContain" | "mustNotContain"))
        {
            return Err("Choose a valid tag release-profile rule.".to_string());
        }
        let tag = clean_tag(
            object
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        if !seen.insert(tag.to_ascii_lowercase()) {
            return Err("Each tag can have one release-profile rule.".to_string());
        }
        let must_contain = string_list(object.get("mustContain"), "mustContain")?;
        let must_not_contain = string_list(object.get("mustNotContain"), "mustNotContain")?;
        for term in must_contain.iter().chain(must_not_contain.iter()) {
            Regex::new(&format!("(?i){}", regex::escape(term)))
                .map_err(|_| "A release-profile term is invalid.".to_string())?;
        }
        out.push(json!({"tag": tag, "mustContain": must_contain, "mustNotContain": must_not_contain}));
    }
    Ok(Value::Array(out))
}

pub fn release_profiles(conn: &Connection) -> Value {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [RELEASE_PROFILES_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    .and_then(|value| validate_release_profiles(&value).ok())
    .unwrap_or_else(|| json!([]))
}

/// Merge every release-profile rule whose tag is on the item.
pub fn release_rules_for_tags(conn: &Connection, tags: &[String]) -> Value {
    let mut must_contain: Vec<String> = Vec::new();
    let mut must_not_contain: Vec<String> = Vec::new();
    for rule in release_profiles(conn).as_array().into_iter().flatten() {
        let tag = rule.get("tag").and_then(Value::as_str).unwrap_or("");
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            continue;
        }
        for term in rule.get("mustContain").and_then(Value::as_array).into_iter().flatten() {
            if let Some(term) = term.as_str() {
                must_contain.push(term.to_string());
            }
        }
        for term in rule.get("mustNotContain").and_then(Value::as_array).into_iter().flatten() {
            if let Some(term) = term.as_str() {
                must_not_contain.push(term.to_string());
            }
        }
    }
    json!({"mustContain": must_contain, "mustNotContain": must_not_contain})
}

/// Evaluate tag-scoped release rules against a release name. Returns a reason
/// when the release is rejected.
pub fn release_rule_reason(rules: &Value, release_name: &str) -> Option<String> {
    let name = release_name.to_ascii_lowercase();
    for term in rules.get("mustNotContain").and_then(Value::as_array).into_iter().flatten() {
        let term = term.as_str().unwrap_or("").trim();
        if !term.is_empty() && name.contains(&term.to_ascii_lowercase()) {
            return Some(format!("release-profile: must not contain \"{term}\""));
        }
    }
    let must = rules.get("mustContain").and_then(Value::as_array)?;
    if must.is_empty() {
        return None;
    }
    let missing: Vec<String> = must
        .iter()
        .filter_map(Value::as_str)
        .filter(|term| !term.trim().is_empty() && !name.contains(&term.trim().to_ascii_lowercase()))
        .map(str::to_string)
        .collect();
    if missing.is_empty() {
        None
    } else {
        Some(format!("release-profile: missing \"{}\"", missing.join("\", \"")))
    }
}

/// Validate and normalise `tag-download-routes`.
pub fn validate_download_routes(value: &Value) -> Result<Value, String> {
    let rows = value
        .as_array()
        .ok_or_else(|| "Choose a list of tag downloader routes.".to_string())?;
    if rows.len() > 100 {
        return Err("Use at most 100 tag downloader routes.".to_string());
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "Choose a valid tag downloader route.".to_string())?;
        if object.keys().any(|k| !matches!(k.as_str(), "tag" | "client" | "category")) {
            return Err("Choose a valid tag downloader route.".to_string());
        }
        let tag = clean_tag(object.get("tag").and_then(Value::as_str).unwrap_or(""))?;
        if !seen.insert(tag.to_ascii_lowercase()) {
            return Err("Each tag can have one downloader route.".to_string());
        }
        let client = match object.get("client").and_then(Value::as_str).unwrap_or("") {
            "sabnzbd" => "sabnzbd",
            "qbittorrent" => "qbittorrent",
            _ => return Err("Choose a download client: SABnzbd or qBittorrent.".to_string()),
        };
        let mut rule = json!({"tag": tag, "client": client});
        if let Some(category) = object.get("category").and_then(Value::as_str).map(str::trim) {
            if !category.is_empty() {
                if category.chars().count() > 64
                    || !category.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
                {
                    return Err("Use a download category of 1–64 characters.".to_string());
                }
                rule["category"] = json!(category);
            }
        }
        out.push(rule);
    }
    Ok(Value::Array(out))
}

pub fn download_routes(conn: &Connection) -> Value {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [DOWNLOAD_ROUTES_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    .and_then(|value| validate_download_routes(&value).ok())
    .unwrap_or_else(|| json!([]))
}

/// The preferred protocol ("usenet" or "torrent") and optional category from
/// the first tag route matching the item's tags.
pub fn download_route_for_tags(conn: &Connection, tags: &[String]) -> Option<(String, Option<String>)> {
    for rule in download_routes(conn).as_array().into_iter().flatten() {
        let tag = rule.get("tag").and_then(Value::as_str).unwrap_or("");
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            continue;
        }
        let protocol = match rule.get("client").and_then(Value::as_str).unwrap_or("") {
            "qbittorrent" => "torrent",
            "sabnzbd" => "usenet",
            _ => continue,
        };
        return Some((
            protocol.to_string(),
            rule.get("category").and_then(Value::as_str).map(str::to_string),
        ));
    }
    None
}

/// Validate the global release-feed tag selector (empty = all titles).
pub fn validate_feed_tags(value: &Value) -> Result<Value, String> {
    let list = string_list(Some(value), "feedTags")?;
    let mut out = Vec::new();
    for tag in list {
        let clean = clean_tag(&tag)?;
        if !out.iter().any(|t: &String| t.eq_ignore_ascii_case(&clean)) {
            out.push(clean);
        }
    }
    Ok(json!(out))
}

pub fn feed_tags(conn: &Connection) -> Vec<String> {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [FEED_TAGS_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    .and_then(|value| validate_feed_tags(&value).ok())
    .and_then(|value| value.as_array().cloned())
    .map(|rows| rows.into_iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
    .unwrap_or_default()
}

/// True when the release feed is allowed to match an item with these tags.
pub fn feed_allows_tags(conn: &Connection, tags: &[String]) -> bool {
    let selected = feed_tags(conn);
    selected.is_empty() || selected.iter().any(|wanted| tags.iter().any(|t| t.eq_ignore_ascii_case(wanted)))
}

/// Save one or more scope collections in one transaction.
pub fn save(conn: &Connection, body: &Value) -> Result<Value, String> {
    let object = body
        .as_object()
        .ok_or_else(|| "Choose tag-scoped behaviour settings.".to_string())?;
    if object
        .keys()
        .any(|k| !matches!(k.as_str(), "releaseProfiles" | "downloadRoutes" | "feedTags" | "releaseDelays"))
    {
        return Err("Choose tag-scoped behaviour settings.".to_string());
    }
    let mut updates: Vec<(&str, Value)> = Vec::new();
    if let Some(value) = object.get("releaseProfiles") {
        updates.push((RELEASE_PROFILES_KEY, validate_release_profiles(value)?));
    }
    if let Some(value) = object.get("downloadRoutes") {
        updates.push((DOWNLOAD_ROUTES_KEY, validate_download_routes(value)?));
    }
    if let Some(value) = object.get("feedTags") {
        updates.push((FEED_TAGS_KEY, validate_feed_tags(value)?));
    }
    if let Some(value) = object.get("releaseDelays") {
        updates.push((
            crate::release_timing::TAG_DELAYS_KEY,
            crate::release_timing::validate_tag_delays(value)?,
        ));
    }
    for (key, value) in &updates {
        conn.execute(
            "INSERT INTO engine_setting VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value.to_string()],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(json!({
        "releaseProfiles": release_profiles(conn),
        "downloadRoutes": download_routes(conn),
        "feedTags": feed_tags(conn),
        "releaseDelays": crate::release_timing::tag_delays(conn),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);").unwrap();
        conn
    }

    #[test]
    fn tag_scoped_rules_apply_and_removal_drops_them() {
        let conn = db();
        let saved = save(
            &conn,
            &json!({
                "releaseProfiles": [{"tag":"hold","mustNotContain":["sample"],"mustContain":["1080p"]}],
                "downloadRoutes": [{"tag":"usenet-only","client":"sabnzbd","category":"books"}],
                "feedTags": ["vip"]
            }),
        )
        .unwrap();
        assert_eq!(saved["releaseProfiles"].as_array().unwrap().len(), 1);

        let rules = release_rules_for_tags(&conn, &["Hold".to_string()]);
        assert_eq!(rules["mustNotContain"], json!(["sample"]));
        assert!(release_rule_reason(&rules, "Movie.1080p.sample-GRP").is_some());
        assert!(release_rule_reason(&rules, "Movie.720p-GRP").is_some());
        assert!(release_rule_reason(&rules, "Movie.1080p-GRP").is_none());
        // Untagged item gets no rules.
        let none = release_rules_for_tags(&conn, &[]);
        assert!(release_rule_reason(&none, "Anything.sample").is_none());

        assert_eq!(
            download_route_for_tags(&conn, &["usenet-only".to_string()]),
            Some(("usenet".to_string(), Some("books".to_string())))
        );
        assert_eq!(download_route_for_tags(&conn, &[]), None);
        assert!(feed_allows_tags(&conn, &["vip".to_string()]));
        assert!(!feed_allows_tags(&conn, &["other".to_string()]));
        // Invalid rules are rejected.
        assert!(save(&conn, &json!({"downloadRoutes":[{"tag":"x","client":"blackhole"}]})).is_err());
        assert!(save(&conn, &json!({"releaseProfiles":[{"tag":""}]})).is_err());
    }
}
