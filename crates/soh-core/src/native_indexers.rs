//! Native Newznab / Torznab indexers managed inside Stories on Hand.
//!
//! Replaces the read-only Prowlarr dependency: administrators add, edit,
//! delete and test indexers directly, and the engine searches them alongside
//! any configured Prowlarr connector.

use serde_json::{Map, Value, json};
use std::time::Duration;

fn agent(timeout: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(timeout))
        .build()
}

fn text(value: &str) -> String {
    value.trim().to_string()
}

pub fn validate(payload: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let Some(object) = payload.as_object() else {
        return Err("Check the indexer fields.".into());
    };
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "id" | "name" | "kind" | "url" | "apiKey" | "api_key" | "categories" | "enabled" | "priority"
        )
    }) {
        return Err("Check the indexer fields.".into());
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(text)
        .filter(|value| !value.is_empty() && value.chars().count() <= 80)
        .ok_or_else(|| "Use an indexer name of 1–80 characters.".to_string())?;
    let kind = match object.get("kind").and_then(Value::as_str).unwrap_or("newznab") {
        "newznab" => "newznab",
        "torznab" => "torznab",
        _ => return Err("Choose Newznab (Usenet) or Torznab (torrents).".into()),
    };
    let raw_url = object
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Enter the indexer URL.".to_string())?;
    let url = crate::paths::valid_url(raw_url).map_err(|e| e.to_string())?;
    let api_key = object
        .get("apiKey")
        .and_then(Value::as_str)
        .map(text)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            existing
                .and_then(|row| row.get("api_key"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .ok_or_else(|| "Enter the indexer API key.".to_string())?;
    if api_key.len() > 512 || api_key.chars().any(|c| c.is_control()) {
        return Err("Enter a valid indexer API key.".into());
    }
    let categories = match object.get("categories") {
        None | Some(Value::Null) => existing
            .and_then(|row| row.get("categories"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Some(Value::String(value)) => value.trim().to_string(),
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(|value| value.as_str().or_else(|| value.as_i64().map(|_| "")))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Number(number)) => number.to_string(),
        _ => return Err("Enter categories such as 2000,5000 or leave blank.".into()),
    };
    if categories.len() > 200 || categories.chars().any(|c| !(c.is_ascii_digit() || c == ',' || c == ' ')) {
        return Err("Enter categories such as 2000,5000 or leave blank.".into());
    }
    let enabled = object
        .get("enabled")
        .and_then(Value::as_bool)
        .or_else(|| existing.and_then(|row| row.get("enabled")).and_then(Value::as_bool))
        .unwrap_or(true);
    let priority = object
        .get("priority")
        .and_then(Value::as_i64)
        .or_else(|| existing.and_then(|row| row.get("priority")).and_then(Value::as_i64))
        .unwrap_or(50);
    if !(0..=100).contains(&priority) {
        return Err("Use an indexer priority between 0 and 100.".into());
    }
    Ok(json!({
        "name": name,
        "kind": kind,
        "url": url,
        "api_key": api_key,
        "categories": categories,
        "enabled": enabled,
        "priority": priority
    }))
}

pub fn public_row(row: &Value) -> Value {
    json!({
        "id": row.get("id").cloned().unwrap_or(Value::Null),
        "name": row.get("name").cloned().unwrap_or(Value::Null),
        "kind": row.get("kind").cloned().unwrap_or(json!("newznab")),
        "url": row.get("url").cloned().unwrap_or(Value::Null),
        "apiKeySet": row.get("api_key").and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty()),
        "categories": row.get("categories").cloned().unwrap_or(json!("")),
        "enabled": row.get("enabled").cloned().unwrap_or(json!(true)),
        "priority": row.get("priority").cloned().unwrap_or(json!(50)),
    })
}

fn endpoint(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    if trimmed.ends_with("/api") || trimmed.contains("/api?") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/api")
    }
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b',' | b':' => out.push(byte as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn request_url(indexer: &Value, params: &[(&str, &str)]) -> Result<String, String> {
    let base = endpoint(indexer.get("url").and_then(Value::as_str).unwrap_or(""));
    let key = indexer.get("api_key").and_then(Value::as_str).unwrap_or("");
    let mut query = String::new();
    for (name, value) in params {
        if value.is_empty() {
            continue;
        }
        if !query.is_empty() {
            query.push('&');
        }
        query.push_str(name);
        query.push('=');
        query.push_str(&encode(value));
    }
    if !query.is_empty() {
        query.push('&');
    }
    query.push_str("apikey=");
    query.push_str(key);
    Ok(format!("{base}?{query}"))
}

/// Probe an indexer with `t=caps`, falling back to a tiny search when the
/// indexer does not expose capabilities.
pub fn test(indexer: &Value) -> Result<Value, String> {
    let caps_url = request_url(indexer, &[("t", "caps")])?;
    let response = agent(12)
        .get(&caps_url)
        .set("User-Agent", "StoriesOnHand/1.0")
        .set("Accept", "application/xml,text/xml,*/*")
        .call()
        .map_err(|_| "The indexer could not be reached. Check the URL and network.".to_string())?;
    if response.status() != 200 {
        return Err(format!("The indexer answered with HTTP {}.", response.status()));
    }
    let body = response.into_string().map_err(|_| "The indexer returned an unreadable response.".to_string())?;
    if body.contains("<caps") || body.contains("<searching") {
        let categories = body.matches("<category ").count();
        let message = if categories > 0 {
            format!("Connection verified. {categories} categories reported.")
        } else {
            "Connection verified.".to_string()
        };
        return Ok(json!({"ok": true, "message": message, "categories": categories}));
    }
    if body.contains("<rss") || body.contains("<channel") {
        return Ok(json!({"ok": true, "message": "Connection verified.", "categories": 0}));
    }
    if body.to_ascii_lowercase().contains("api key") || body.to_ascii_lowercase().contains("apikey") {
        return Err("The indexer rejected the API key.".into());
    }
    Err("The indexer did not return a Newznab/Torznab response.".into())
}

fn node_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name().eq_ignore_ascii_case(name))
        .and_then(|child| child.text())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn attr_value(node: roxmltree::Node<'_, '_>, wanted: &str) -> Option<String> {
    for child in node.children().filter(|child| child.is_element()) {
        let tag = child.tag_name().name();
        if tag.eq_ignore_ascii_case("attr")
            || tag.eq_ignore_ascii_case("torznab:attr")
            || tag.eq_ignore_ascii_case("newznab:attr")
        {
            let name = child.attribute("name").unwrap_or("");
            if name.eq_ignore_ascii_case(wanted) {
                if let Some(value) = child.attribute("value") {
                    return Some(value.trim().to_string());
                }
            }
        }
    }
    None
}

/// Query one indexer and normalize its items through the shared Prowlarr
/// result parser so assessment, dedupe and sorting behave identically.
pub fn search(indexer: &Value, item: &Value, unit: &Value) -> Result<Vec<Value>, String> {
    let kind = indexer.get("kind").and_then(Value::as_str).unwrap_or("newznab");
    let protocol = if kind == "torznab" { "torrent" } else { "usenet" };
    let queries = crate::services::search_queries(item, unit).unwrap_or_default();
    let Some(query) = queries.first().cloned() else {
        return Ok(Vec::new());
    };
    let item_kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let default_category = match item_kind {
        "movie" => "2000",
        "tv" | "anime" => "5000",
        "audiobook" => "3030",
        "book" => "7020",
        _ => "7030",
    };
    let configured = indexer.get("categories").and_then(Value::as_str).unwrap_or("").trim();
    let category = if configured.is_empty() {
        default_category.to_string()
    } else {
        configured
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(",")
    };
    let url = request_url(
        indexer,
        &[("t", "search"), ("q", &query), ("cat", &category), ("limit", "100"), ("extended", "1")],
    )?;
    let response = agent(15)
        .get(&url)
        .set("User-Agent", "StoriesOnHand/1.0")
        .set("Accept", "application/rss+xml,application/xml,text/xml,*/*")
        .call()
        .map_err(|_| "The indexer could not be reached.".to_string())?;
    if response.status() != 200 {
        return Err(format!("The indexer answered with HTTP {}.", response.status()));
    }
    let body = response.into_string().map_err(|_| "The indexer returned an unreadable response.".to_string())?;
    if let Ok(document) = roxmltree::Document::parse(&body) {
        let mut rows: Vec<Value> = Vec::new();
        let base = endpoint(indexer.get("url").and_then(Value::as_str).unwrap_or(""));
        let key = indexer.get("api_key").and_then(Value::as_str).unwrap_or("");
        for entry in document
            .descendants()
            .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("item"))
        {
            let title = node_text(entry, "title").unwrap_or_default();
            let guid = node_text(entry, "guid").unwrap_or_default();
            if title.is_empty() && guid.is_empty() {
                continue;
            }
            let link = node_text(entry, "link")
                .or_else(|| node_text(entry, "comments"))
                .unwrap_or_default();
            let enclosure = entry
                .children()
                .find(|child| child.is_element() && child.tag_name().name().eq_ignore_ascii_case("enclosure"));
            let enclosure_url = enclosure.and_then(|node| node.attribute("url")).unwrap_or("").to_string();
            let enclosure_len = enclosure
                .and_then(|node| node.attribute("length"))
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let size = attr_value(entry, "size")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(enclosure_len);
            let seeders = attr_value(entry, "seeders")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let magnet = attr_value(entry, "magneturl").filter(|value| value.starts_with("magnet:"));
            let mut download = if !enclosure_url.is_empty() { enclosure_url } else { link.clone() };
            if protocol == "usenet" && (download.is_empty() || !download.contains("apikey=")) {
                if !guid.is_empty() {
                    download = format!("{base}?t=get&id={}&apikey={key}", guid);
                } else if download.is_empty() {
                    download = format!("{base}?t=get&id={}&apikey={key}", title);
                } else if !download.contains("apikey=") {
                    let separator = if download.contains('?') { '&' } else { '?' };
                    download = format!("{download}{separator}apikey={key}");
                }
            }
            let mut map = Map::new();
            map.insert("protocol".into(), json!(protocol));
            map.insert("title".into(), json!(title));
            map.insert("guid".into(), json!(if guid.is_empty() { title.clone() } else { guid }));
            map.insert("downloadUrl".into(), json!(download));
            if let Some(magnet) = magnet {
                map.insert("magnetUrl".into(), json!(magnet));
            }
            map.insert("size".into(), json!(size));
            map.insert("seeders".into(), json!(seeders));
            map.insert("indexer".into(), indexer.get("name").cloned().unwrap_or(json!("Indexer")));
            map.insert("indexerId".into(), indexer.get("id").cloned().unwrap_or(json!(0)));
            if let Some(date) = node_text(entry, "pubDate") {
                map.insert("publishDate".into(), json!(date));
            }
            rows.push(Value::Object(map));
        }
        let connector = json!({
            "url": base,
            "api_key": key,
            "protocol": protocol
        });
        let fetched = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        return Ok(crate::services::parse_prowlarr_results(
            &connector, item, unit, &Value::Array(rows), fetched,
        ));
    }
    Err("The indexer did not return a Newznab/Torznab feed.".to_string())
}

/// Search every enabled native indexer. Errors from one indexer are reported
/// only when no indexer produced results.
pub fn search_all(indexers: &[Value], item: &Value, unit: &Value) -> Result<Vec<Value>, String> {
    let mut releases: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut enabled = 0usize;
    let mut ordered: Vec<&Value> = indexers
        .iter()
        .filter(|row| row.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .collect();
    ordered.sort_by_key(|row| row.get("priority").and_then(Value::as_i64).unwrap_or(50));
    for indexer in ordered {
        enabled += 1;
        match search(indexer, item, unit) {
            Ok(rows) => releases.extend(rows),
            Err(message) => errors.push(format!(
                "{}: {message}",
                indexer.get("name").and_then(Value::as_str).unwrap_or("Indexer")
            )),
        }
    }
    if releases.is_empty() && enabled > 0 && !errors.is_empty() {
        return Err(errors.join(" · "));
    }
    let mut seen = std::collections::HashSet::new();
    releases.retain(|row| {
        let key = (
            row.get("provider").cloned().unwrap_or(Value::Null).to_string(),
            row.get("guid").cloned().unwrap_or(Value::Null).to_string(),
        );
        seen.insert(key)
    });
    releases.sort_by_key(|row| {
        (
            !row.pointer("/assessment/eligible").and_then(Value::as_bool).unwrap_or(false),
            row.get("protocol").and_then(Value::as_str) != Some("usenet"),
            -row.pointer("/assessment/score").and_then(Value::as_i64).unwrap_or(0),
        )
    });
    Ok(releases)
}

/// Single query for the indexer test action when `t=caps` is unsupported.
pub fn quick_probe(indexer: &Value) -> Result<String, String> {
    let url = request_url(indexer, &[("t", "search"), ("q", "test"), ("limit", "1")])?;
    let response = agent(12)
        .get(&url)
        .set("User-Agent", "StoriesOnHand/1.0")
        .call()
        .map_err(|_| "The indexer could not be reached.".to_string())?;
    if response.status() == 200 {
        Ok("Connection verified.".into())
    } else {
        Err(format!("The indexer answered with HTTP {}.", response.status()))
    }
}
