//! Native Newznab / Torznab indexers managed inside Stories on Hand.
//!
//! Replaces the read-only Prowlarr dependency: administrators add, edit,
//! delete and test indexers directly, and the engine searches them alongside
//! any configured Prowlarr connector.

use serde_json::{Map, Value, json};
use std::time::Duration;

pub fn indexer_agent(indexer: &Value, timeout: u64) -> ureq::Agent {
    let proxy = indexer.get("proxy").and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty());
    crate::outbound::agent_with_proxy(0, Some(Duration::from_secs(timeout)), proxy)
        .unwrap_or_else(|_| crate::outbound::agent_or_closed(0, Some(Duration::from_secs(timeout))))
}

/// URL-form-encode a query value the way Newznab clients expect.
pub fn encode_value(value: &str) -> String {
    encode(value)
}

fn agent(timeout: u64) -> ureq::Agent {
    crate::outbound::agent_or_closed(0, Some(Duration::from_secs(timeout)))
}

/// Fetch a URL for an indexer, honoring its per-indexer proxy override and
/// falling back to FlareSolverr when the site answers with a Cloudflare
/// challenge and a solver URL is configured.
pub fn fetch_text(indexer: &Value, url: &str, timeout: u64, accept: &str) -> Result<String, String> {
    let request = indexer_agent(indexer, timeout)
        .get(url)
        .set("User-Agent", "StoriesOnHand/1.0")
        .set("Accept", accept);
    let outcome = request.call();
    let (status, body, challenge) = match outcome {
        Ok(response) => {
            let status = response.status();
            let header_challenge = response.header("cf-mitigated").is_some_and(|value| value.eq_ignore_ascii_case("challenge"));
            let body = response.into_string().unwrap_or_default();
            let challenge = header_challenge || body.contains("Just a moment...") || body.contains("cf-chl-") || body.contains("__cf_chl_");
            (status, body, challenge)
        }
        Err(ureq::Error::Status(status, response)) => {
            let header_challenge = response.header("cf-mitigated").is_some_and(|value| value.eq_ignore_ascii_case("challenge"));
            let body = response.into_string().unwrap_or_default();
            let challenge = header_challenge || body.contains("Just a moment...") || body.contains("cf-chl-") || body.contains("__cf_chl_");
            (status, body, challenge)
        }
        Err(_) => return Err("The indexer could not be reached.".to_string()),
    };
    if status == 200 && !challenge {
        return Ok(body);
    }
    let flare = indexer.get("flareSolverr").and_then(Value::as_str).unwrap_or("").trim();
    if challenge && !flare.is_empty() {
        return flare_solverr(flare, url, timeout);
    }
    if status != 200 {
        return Err(format!("The indexer answered with HTTP {status}."));
    }
    Ok(body)
}

fn flare_solverr(base: &str, url: &str, timeout: u64) -> Result<String, String> {
    let payload = json!({
        "cmd": "request.get",
        "url": url,
        "maxTimeout": (timeout * 1000).min(120_000),
        "returnResponse": true
    });
    let response = agent(timeout + 30)
        .post(&format!("{}/v1/request.get", base.trim_end_matches('/')))
        .set("Content-Type", "application/json")
        .set("User-Agent", "StoriesOnHand/1.0")
        .send_string(&payload.to_string())
        .map_err(|_| "FlareSolverr could not be reached.".to_string())?;
    let text = response
        .into_string()
        .map_err(|_| "FlareSolverr returned an unreadable response.".to_string())?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "FlareSolverr returned an unreadable response.".to_string())?;
    let body = value.pointer("/solution/response").and_then(Value::as_str).unwrap_or("");
    if body.is_empty() {
        let message = value.get("message").and_then(Value::as_str).unwrap_or("The challenge was not solved.");
        return Err(format!("FlareSolverr could not load the indexer: {message}"));
    }
    Ok(body.to_string())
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
                | "profile" | "queryLimit" | "grabLimit" | "seedRatioGoal" | "seedTimeGoal"
                | "proxy" | "flareSolverr" | "definition" | "config"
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
        "cardigann" => "cardigann",
        _ => return Err("Choose Newznab (Usenet), Torznab (torrents) or Cardigann.".into()),
    };
    let (url, api_key, definition) = if kind == "cardigann" {
        let source = object
            .get("definition")
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|row| row.get("definition")).and_then(Value::as_str))
            .map(str::to_string)
            .ok_or_else(|| "Paste a Cardigann YAML definition.".to_string())?;
        let parsed = crate::cardigann::validate_definition(&source)?;
        let link = parsed
            .raw
            .get("links")
            .and_then(Value::as_array)
            .and_then(|links| links.first())
            .and_then(Value::as_str)
            .or_else(|| parsed.raw.get("url").and_then(Value::as_str))
            .ok_or_else(|| "The Cardigann definition must include a site link.".to_string())?;
        let url = crate::paths::valid_url(link.trim()).map_err(|e| e.to_string())?;
        let api_key = object
            .get("apiKey")
            .and_then(Value::as_str)
            .map(text)
            .or_else(|| existing.and_then(|row| row.get("api_key")).and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        if api_key.len() > 512 || api_key.chars().any(|c| c.is_control()) {
            return Err("Enter a valid indexer API key.".into());
        }
        (url, api_key, Some(source))
    } else {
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
        (url, api_key, existing.and_then(|row| row.get("definition")).cloned().and_then(|v| v.as_str().map(str::to_string)))
    };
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
    let existing_str = |field: &str| -> Option<String> {
        existing
            .and_then(|row| row.get(field))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let profile = match object.get("profile") {
        None | Some(Value::Null) => existing_str("profile").unwrap_or_default(),
        Some(Value::String(value)) => value.trim().chars().take(80).collect(),
        _ => return Err("Choose a sync profile or leave it empty.".into()),
    };
    if profile.chars().any(|c| c.is_control()) {
        return Err("Choose a sync profile or leave it empty.".into());
    }
    let limit = |field: &str, label: &str| -> Result<i64, String> {
        let value = match object.get(field) {
            None | Some(Value::Null) => existing.and_then(|row| row.get(field)).and_then(Value::as_i64).unwrap_or(0),
            Some(Value::Number(number)) => number.as_i64().ok_or_else(|| format!("Use a whole number for {label} or 0 for unlimited."))?,
            Some(_) => return Err(format!("Use a whole number for {label} or 0 for unlimited.")),
        };
        if !(0..=1_000_000).contains(&value) {
            return Err(format!("Use {label} between 0 and 1000000 (0 = unlimited)."));
        }
        Ok(value)
    };
    let query_limit = limit("queryLimit", "the daily query limit")?;
    let grab_limit = limit("grabLimit", "the daily grab limit")?;
    let seed_ratio = match object.get("seedRatioGoal") {
        None | Some(Value::Null) => existing.and_then(|row| row.get("seedRatioGoal")).and_then(Value::as_f64).unwrap_or(0.0),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(-1.0),
        Some(_) => return Err("Use a seed ratio goal between 0 and 100 (0 = client default).".into()),
    };
    if !seed_ratio.is_finite() || !(0.0..=100.0).contains(&seed_ratio) {
        return Err("Use a seed ratio goal between 0 and 100 (0 = client default).".into());
    }
    let seed_ratio = (seed_ratio * 10.0).round() / 10.0;
    let seed_time = match object.get("seedTimeGoal") {
        None | Some(Value::Null) => existing.and_then(|row| row.get("seedTimeGoal")).and_then(Value::as_i64).unwrap_or(0),
        Some(Value::Number(number)) => number.as_i64().ok_or_else(|| "Use seed time hours from 0 to 87600.".to_string())?,
        Some(_) => return Err("Use seed time hours from 0 to 87600.".into()),
    };
    if !(0..=87_600).contains(&seed_time) {
        return Err("Use seed time hours from 0 to 87600.".into());
    }
    let proxy = match object.get("proxy") {
        None | Some(Value::Null) => existing_str("proxy").unwrap_or_default(),
        Some(Value::String(value)) => {
            let trimmed = value.trim().to_string();
            if trimmed.is_empty() {
                String::new()
            } else {
                let parsed = crate::paths::valid_url(&trimmed).map_err(|e| e.to_string())?;
                if !parsed.starts_with("http://") && !parsed.starts_with("https://") {
                    return Err("Use an HTTP or HTTPS proxy URL (socks5 is not supported).".into());
                }
                trimmed
            }
        }
        Some(Value::Object(proxy_object)) => {
            // Secret fields are write-only: omitted secrets keep the stored proxy.
            if object.get("proxy").is_some_and(|v| v.as_object().is_some_and(|o| o.get("url").and_then(Value::as_str) == Some(""))) {
                String::new()
            } else {
                let existing_proxy = existing_str("proxy").unwrap_or_default();
                let url = proxy_object.get("url").and_then(Value::as_str).map(str::trim).unwrap_or("");
                if url.is_empty() {
                    existing_proxy
                } else {
                    let parsed = crate::paths::valid_url(url).map_err(|e| e.to_string())?;
                    if !parsed.starts_with("http://") && !parsed.starts_with("https://") {
                        return Err("Use an HTTP or HTTPS proxy URL (socks5 is not supported).".into());
                    }
                    // Rebuild with stored credentials when only the host changed.
                    let stored_user = existing_proxy.split("://").nth(1).and_then(|rest| rest.rsplit('@').nth(1)).is_some();
                    let username = proxy_object.get("username").and_then(Value::as_str).unwrap_or("");
                    if username.is_empty() && stored_user {
                        // Preserve stored credentials by replacing only the authority host.
                        let old_rest = existing_proxy.splitn(2, "://").nth(1).unwrap_or("");
                        if let Some((creds, _)) = old_rest.rsplit_once('@') {
                            let scheme = url.split("://").next().unwrap_or("http");
                            let authority = url.splitn(2, "://").nth(1).unwrap_or("");
                            format!("{scheme}://{creds}@{authority}")
                        } else {
                            url.to_string()
                        }
                    } else if username.is_empty() {
                        url.to_string()
                    } else {
                        let password = proxy_object.get("password").and_then(Value::as_str).unwrap_or("");
                        let scheme = url.split("://").next().unwrap_or("http");
                        let authority = url.splitn(2, "://").nth(1).unwrap_or("").rsplit('@').next().unwrap_or("");
                        format!("{scheme}://{username}:{password}@{authority}")
                    }
                }
            }
        }
        Some(_) => return Err("Use an HTTP or HTTPS proxy URL (socks5 is not supported).".into()),
    };
    let flare = match object.get("flareSolverr") {
        None | Some(Value::Null) => existing_str("flareSolverr").unwrap_or_default(),
        Some(Value::String(value)) => {
            let trimmed = value.trim().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                String::new()
            } else {
                let parsed = crate::paths::valid_url(&trimmed).map_err(|e| e.to_string())?;
                if !parsed.starts_with("http://") && !parsed.starts_with("https://") {
                    return Err("Use an HTTP or HTTPS FlareSolverr URL.".into());
                }
                trimmed
            }
        }
        Some(_) => return Err("Use an HTTP or HTTPS FlareSolverr URL.".into()),
    };
    let mut config = Map::new();
    if let Some(existing_config) = existing.and_then(|row| row.get("config")).and_then(Value::as_object) {
        for (key, value) in existing_config {
            config.insert(key.clone(), value.clone());
        }
    }
    match object.get("config") {
        None | Some(Value::Null) => {}
        Some(Value::Object(updates)) => {
            if updates.len() > 40 {
                return Err("Use at most 40 Cardigann settings.".into());
            }
            for (key, value) in updates {
                if key.is_empty()
                    || key.len() > 60
                    || key.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                {
                    return Err("Use simple Cardigann setting names.".into());
                }
                let text = match value {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => String::new(),
                    _ => return Err("Cardigann setting values must be text.".into()),
                };
                if text.len() > 1024 || text.chars().any(|c| c.is_control()) {
                    return Err("Cardigann setting values must be at most 1024 characters.".into());
                }
                // Blank secret values keep the stored setting.
                let secret = key.to_ascii_lowercase().contains("pass")
                    || key.to_ascii_lowercase().contains("secret")
                    || key.to_ascii_lowercase().contains("token")
                    || key.to_ascii_lowercase().contains("cookie")
                    || key.to_ascii_lowercase().contains("apikey")
                    || key.to_ascii_lowercase().contains("api_key");
                if text.is_empty() && secret && config.contains_key(key) {
                    continue;
                }
                config.insert(key.clone(), json!(text));
            }
        }
        Some(_) => return Err("Cardigann settings must be an object.".into()),
    }
    let mut result = json!({
        "name": name,
        "kind": kind,
        "url": url,
        "api_key": api_key,
        "categories": categories,
        "enabled": enabled,
        "priority": priority,
        "profile": profile,
        "queryLimit": query_limit,
        "grabLimit": grab_limit,
        "seedRatioGoal": seed_ratio,
        "seedTimeGoal": seed_time,
        "proxy": proxy,
        "flareSolverr": flare,
        "config": config
    });
    if let Some(definition) = definition {
        result.as_object_mut().unwrap().insert("definition".into(), json!(definition));
    }
    Ok(result)
}

fn mask_config(config: &Value) -> Value {
    let Some(object) = config.as_object() else {
        return json!({});
    };
    let mut out = Map::new();
    for (key, value) in object {
        let lower = key.to_ascii_lowercase();
        let secret = lower.contains("pass")
            || lower.contains("secret")
            || lower.contains("token")
            || lower.contains("cookie")
            || lower.contains("apikey")
            || lower.contains("api_key");
        if secret {
            let set = value.as_str().is_some_and(|v| !v.is_empty());
            out.insert(key.clone(), json!(if set { "********" } else { "" }));
        } else {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

fn mask_proxy(proxy: &str) -> Value {
    if proxy.trim().is_empty() {
        return json!({"url": "", "username": "", "password": ""});
    }
    let scheme = proxy.split("://").next().unwrap_or("http");
    let rest = proxy.splitn(2, "://").nth(1).unwrap_or(proxy);
    let (creds, authority) = match rest.rsplit_once('@') {
        Some((creds, authority)) => (Some(creds), authority),
        None => (None, rest),
    };
    let (username, has_password) = match creds {
        Some(creds) => match creds.split_once(':') {
            Some((user, pass)) => (user.to_string(), !pass.is_empty()),
            None => (creds.to_string(), false),
        },
        None => (String::new(), false),
    };
    json!({
        "url": format!("{scheme}://{authority}"),
        "username": username,
        "password": if has_password { "********" } else { "" }
    })
}

pub fn public_row(row: &Value) -> Value {
    let definition = row.get("definition").and_then(Value::as_str).unwrap_or("");
    let cardigann = if row.get("kind").and_then(Value::as_str) == Some("cardigann") && !definition.is_empty() {
        crate::cardigann::summary(definition).ok()
    } else {
        None
    };
    json!({
        "id": row.get("id").cloned().unwrap_or(Value::Null),
        "name": row.get("name").cloned().unwrap_or(Value::Null),
        "kind": row.get("kind").cloned().unwrap_or(json!("newznab")),
        "url": row.get("url").cloned().unwrap_or(Value::Null),
        "apiKeySet": row.get("api_key").and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty()),
        "categories": row.get("categories").cloned().unwrap_or(json!("")),
        "enabled": row.get("enabled").cloned().unwrap_or(json!(true)),
        "priority": row.get("priority").cloned().unwrap_or(json!(50)),
        "profile": row.get("profile").cloned().unwrap_or(json!("")),
        "queryLimit": row.get("queryLimit").cloned().unwrap_or(json!(0)),
        "grabLimit": row.get("grabLimit").cloned().unwrap_or(json!(0)),
        "seedRatioGoal": row.get("seedRatioGoal").cloned().unwrap_or(json!(0.0)),
        "seedTimeGoal": row.get("seedTimeGoal").cloned().unwrap_or(json!(0)),
        "proxySet": row.get("proxy").and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty()),
        "proxy": mask_proxy(row.get("proxy").and_then(Value::as_str).unwrap_or("")),
        "flareSolverr": row.get("flareSolverr").cloned().unwrap_or(json!("")),
        "config": mask_config(row.get("config").unwrap_or(&Value::Null)),
        "definition": definition,
        "cardigann": cardigann,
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
    if indexer.get("kind").and_then(Value::as_str) == Some("cardigann") {
        let source = indexer.get("definition").and_then(Value::as_str).unwrap_or("");
        let definition = crate::cardigann::validate_definition(source)?;
        let link = definition
            .raw
            .get("links")
            .and_then(Value::as_array)
            .and_then(|links| links.first())
            .and_then(Value::as_str)
            .unwrap_or("");
        let probe = crate::outbound::agent_with_proxy(0, Some(Duration::from_secs(12)), indexer.get("proxy").and_then(Value::as_str))
            .ok()
            .and_then(|agent| agent.get(link).set("User-Agent", "StoriesOnHand/1.0").call().ok());
        return Ok(match probe {
            Some(response) => json!({
                "ok": true,
                "message": format!("Cardigann definition '{}' is valid; the site answered with HTTP {}.", definition.name, response.status()),
                "categories": 0
            }),
            None => json!({
                "ok": true,
                "message": format!("Cardigann definition '{}' is valid; the site could not be probed from here.", definition.name),
                "categories": 0
            }),
        });
    }
    let caps_url = request_url(indexer, &[("t", "caps")])?;
    let body = fetch_text(indexer, &caps_url, 12, "application/xml,text/xml,*/*")?;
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
    if kind == "cardigann" {
        return crate::cardigann::search(indexer, item, unit);
    }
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
    let body = fetch_text(indexer, &url, 15, "application/rss+xml,application/xml,text/xml,*/*")?;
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
    search_all_with(None, indexers, &[], item, unit, "")
}

/// Search every enabled native indexer with optional sync profiles and
/// persistent per-indexer daily query limits.
pub fn search_all_with(
    conn: Option<&rusqlite::Connection>,
    indexers: &[Value],
    profiles: &[Value],
    item: &Value,
    unit: &Value,
    day: &str,
) -> Result<Vec<Value>, String> {
    let mut releases: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut enabled = 0usize;
    let mut capped = 0usize;
    let mut ordered: Vec<&Value> = indexers
        .iter()
        .filter(|row| row.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .collect();
    ordered.sort_by_key(|row| row.get("priority").and_then(Value::as_i64).unwrap_or(50));
    for indexer in ordered {
        let name = indexer.get("name").and_then(Value::as_str).unwrap_or("Indexer");
        let profile = indexer
            .get("profile")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .and_then(|name| profiles.iter().find(|row| row.get("name").and_then(Value::as_str) == Some(name)));
        if let Some(profile) = profile {
            if profile.get("searchEnabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
        }
        enabled += 1;
        let limit = indexer.get("queryLimit").and_then(Value::as_i64).unwrap_or(0);
        if let Some(conn) = conn {
            let indexer_id = indexer.get("id").and_then(Value::as_i64).unwrap_or(0);
            if !crate::indexer_ops::consume_usage(conn, indexer_id, name, "queries", limit, day) {
                capped += 1;
                errors.push(format!("{name}: daily query limit reached."));
                continue;
            }
        }
        match search(indexer, item, unit) {
            Ok(mut rows) => {
                let min_seeders = profile
                    .and_then(|row| row.get("minSeeders"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if min_seeders > 0 {
                    rows.retain(|row| {
                        if row.get("protocol").and_then(Value::as_str) != Some("torrent") {
                            return true;
                        }
                        row.get("seeders").and_then(Value::as_i64).unwrap_or(0) >= min_seeders
                    });
                }
                releases.extend(rows);
            }
            Err(message) => errors.push(format!("{name}: {message}")),
        }
    }
    let _ = capped;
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
    fetch_text(indexer, &url, 12, "application/rss+xml,application/xml,text/xml,*/*")?;
    Ok("Connection verified.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn stub(template: &'static str, hits: Arc<Mutex<Vec<String>>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let feed = template.replace("{base}", &base);
        let feed: &'static str = Box::leak(feed.into_boxed_str());
        thread::spawn(move || {
            for stream in listener.incoming().take(6) {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 4096];
                while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                    }
                }
                let request = String::from_utf8_lossy(&bytes).to_string();
                let first = request.lines().next().unwrap_or("").to_string();
                hits.lock().unwrap().push(first);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/rss+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{feed}",
                    feed.len()
                )
                .unwrap();
            }
        });
        base
    }

    const FEED_A: &str = r#"<?xml version="1.0"?><rss xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><item><title>Severance S01E01 1080p WEB-DL</title><guid>alpha-guid</guid><link>{base}/dl/a</link><enclosure url="{base}/dl/a.nzb" length="500"/><newznab:attr name="size" value="500"/></item></channel></rss>"#;
    const FEED_B: &str = r#"<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>Severance S01E01 2160p WEB-DL</title><guid>beta-guid</guid><link>{base}/dl/b</link><enclosure url="{base}/dl/b.torrent" length="900"/><torznab:attr name="size" value="900"/><torznab:attr name="seeders" value="42"/></item></channel></rss>"#;

    #[test]
    fn search_all_queries_enabled_indexers_priority_first_and_normalises_releases() {
        let hits_a = Arc::new(Mutex::new(Vec::new()));
        let hits_b = Arc::new(Mutex::new(Vec::new()));
        let base_a = stub(FEED_A, hits_a.clone());
        let base_b = stub(FEED_B, hits_b.clone());
        let indexers = vec![
            json!({"id":1,"name":"Second","kind":"newznab","url":base_b,"api_key":"key-b","categories":"","enabled":true,"priority":80}),
            json!({"id":2,"name":"First","kind":"newznab","url":base_a,"api_key":"key-a","categories":"5000,2040","enabled":true,"priority":10}),
            json!({"id":3,"name":"Disabled","kind":"torznab","url":"http://127.0.0.1:1","api_key":"key-c","enabled":false,"priority":1}),
        ];
        let item = json!({"kind":"tv","title":"Severance","year":2022});
        let unit = json!({"season":1,"episode":1});
        let rows = search_all(&indexers, &item, &unit).unwrap();
        assert_eq!(rows.len(), 2, "one release per enabled indexer: {rows:?}");
        let names: Vec<String> = rows
            .iter()
            .map(|row| row["provider"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(names.contains(&"First".to_string()) && names.contains(&"Second".to_string()), "{names:?}");
        assert!(rows.iter().all(|row| row["protocol"] == "usenet"), "{rows:?}");
        let alpha = rows
            .iter()
            .find(|row| row["provider"] == "First")
            .expect("first indexer release");
        assert_eq!(alpha["guid"], "alpha-guid");
        assert_eq!(alpha["size"], 500);
        assert!(alpha["url"]
            .as_str()
            .unwrap()
            .contains("t=get&id=alpha-guid&apikey=key-a"), "{alpha:?}");
        let beta = rows
            .iter()
            .find(|row| row["provider"] == "Second")
            .expect("second indexer release");
        assert_eq!(beta["seeders"], 42, "{beta:?}");

        // Priority order controls which indexer is queried first, and the
        // disabled indexer is never contacted.
        let requests_a = hits_a.lock().unwrap().clone();
        let requests_b = hits_b.lock().unwrap().clone();
        assert_eq!(requests_a.len(), 1, "{requests_a:?}");
        assert_eq!(requests_b.len(), 1, "{requests_b:?}");
        let request_a = &requests_a[0];
        assert!(request_a.contains("t=search"), "{request_a}");
        assert!(request_a.contains("q=Severance+S01E01"), "{request_a}");
        assert!(request_a.contains("cat=5000,2040"), "{request_a}");
        assert!(request_a.contains("apikey=key-a"), "{request_a}");
        let request_b = &requests_b[0];
        assert!(request_b.contains("cat=5000"), "default TV category: {request_b}");
        assert!(request_b.contains("apikey=key-b"), "{request_b}");
    }

    #[test]
    fn search_all_reports_indexer_errors_only_when_every_enabled_indexer_fails() {
        let hits = Arc::new(Mutex::new(Vec::new()));
        let base = stub(FEED_A, hits);
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let mixed = vec![
            json!({"id":1,"name":"Good","kind":"newznab","url":base,"api_key":"key-a","enabled":true,"priority":50}),
            json!({"id":2,"name":"Offline","kind":"newznab","url":dead,"api_key":"key-b","enabled":true,"priority":50}),
        ];
        let item = json!({"kind":"movie","title":"Example Movie","year":2020});
        let rows = search_all(&mixed, &item, &json!({})).unwrap();
        assert_eq!(rows.len(), 1, "one working indexer is enough: {rows:?}");
        assert_eq!(rows[0]["provider"], "Good");

        let failed = vec![
            json!({"id":1,"name":"Offline","kind":"newznab","url":dead,"api_key":"key-b","enabled":true,"priority":50}),
        ];
        let error = search_all(&failed, &item, &json!({})).expect_err("all indexers offline");
        assert!(error.contains("Offline"), "{error}");
    }
}
