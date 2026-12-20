//! Connection health checks ported from `storiesonhand_web/services.py`
//! (`Services.health`). Credential values are only used to probe the
//! configured services and never returned in results.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

fn client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
}

fn trim_end(url: &str) -> &str {
    url.trim_end_matches('/')
}

fn sab_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("sabnzbd"))
        .ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let response = client()
        .post(&format!("{}/api", trim_end(url)))
        .send_form(&[("apikey", key), ("output", "json"), ("mode", "version")])
        .map_err(|_| ())?;
    if response.status() != 200 {
        return Err(());
    }
    let text = response.into_string().map_err(|_| ())?;
    let data: Value = serde_json::from_str(&text).map_err(|_| ())?;
    data.get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(|_| ())
        .ok_or(())
}

fn qb_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("qbittorrent"))
        .ok_or(())?;
    let base = trim_end(cfg.get("url").and_then(Value::as_str).ok_or(())?);
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let agent = client();
    let response = agent
        .post(&format!("{base}/api/v2/auth/login"))
        .set("Origin", base)
        .set("Referer", &format!("{base}/"))
        .send_form(&[("username", username), ("password", password)])
        .map_err(|_| ())?;
    let status = response.status();
    let cookie: Vec<String> = response
        .headers_names()
        .into_iter()
        .filter(|name| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|name| response.header(&name).map(str::to_string))
        .flat_map(|value| {
            value
                .split(';')
                .next()
                .map(|pair| pair.trim().to_string())
                .into_iter()
                .collect::<Vec<_>>()
        })
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or("");
            let value = pair.split_once('=').map(|(_, v)| v).unwrap_or("");
            !value.is_empty()
                && (name == "SID"
                    || (name.starts_with("QBT_SID_") && name[8..].bytes().all(|b| b.is_ascii_digit())))
        })
        .collect();
    let text = response.into_string().map_err(|_| ())?;
    let authenticated = (status == 200 && text == "Ok.") || (status == 204 && !cookie.is_empty());
    if !authenticated {
        return Err(());
    }
    let response = agent
        .get(&format!("{base}/api/v2/app/version"))
        .set("Cookie", &cookie.join("; "))
        .call()
        .map_err(|_| ())?;
    if response.status() == 200 {
        Ok(())
    } else {
        Err(())
    }
}

fn prowlarr_status(config: &Value) -> Result<(), ()> {
    let cfg = config.get("indexer_connector").ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let response = client()
        .get(&format!("{}/api/v1/system/status", trim_end(url)))
        .set("X-Api-Key", key)
        .call()
        .map_err(|_| ())?;
    if response.status() == 200 {
        Ok(())
    } else {
        Err(())
    }
}

fn service_reachable(config: &Value, key: &str) -> Result<String, ()> {
    let cfg = config
        .get("services")
        .and_then(|s| s.get(key))
        .ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let path = cfg.get("health_path").and_then(Value::as_str).unwrap_or("/");
    let mut request = client().get(&format!("{}{}", trim_end(url), path));
    if let Some(headers) = cfg.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                request = request.set(name, value);
            }
        }
    }
    let response = request.call().map_err(|_| ())?;
    if !matches!(response.status(), 200 | 301 | 302 | 303 | 307 | 308 | 401) {
        return Err(());
    }
    Ok(cfg
        .get("health_description")
        .and_then(Value::as_str)
        .unwrap_or("Service reachable; sign in there to use your library.")
        .to_string())
}

struct Target {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    description: String,
}

fn targets(config: &Value) -> Vec<Target> {
    let mut rows = Vec::new();
    if let Some(clients) = config.get("download_clients").and_then(Value::as_object) {
        if clients.contains_key("sabnzbd") {
            rows.push(Target {
                id: "sabnzbd",
                name: "SABnzbd",
                group: "Downloads",
                description: "Preferred downloads over Usenet.".into(),
            });
        }
        if clients.contains_key("qbittorrent") {
            rows.push(Target {
                id: "qbittorrent",
                name: "qBittorrent",
                group: "Downloads",
                description: "Torrent fallback; existing seeding is preserved.".into(),
            });
        }
    }
    if config.get("indexer_connector").is_some_and(|v| !v.is_null()) {
        rows.push(Target {
            id: "prowlarr",
            name: "Prowlarr",
            group: "Search connector",
            description: "One connection for all your search providers. Manage indexers in Prowlarr.".into(),
        });
    }
    for (key, title) in [
        ("plex", "Plex"),
        ("emby", "Emby"),
        ("jellyfin", "Jellyfin"),
        ("grimmory", "Grimmory"),
        ("audiobookshelf", "Audiobookshelf"),
        ("suwayomi", "Suwayomi"),
        ("bazarr", "Bazarr"),
    ] {
        let Some(services) = config.get("services").and_then(Value::as_object) else {
            break;
        };
        let Some(entry) = services.get(key) else {
            continue;
        };
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Your existing library service.");
        rows.push(Target {
            id: key,
            name: title,
            group: "Libraries & playback",
            description: description.to_string(),
        });
    }
    rows
}

fn check(config: &Value, target: &Target) -> Value {
    let probe = match target.id {
        "sabnzbd" => sab_version(config).map(|_| "Connection verified.".to_string()),
        "qbittorrent" => qb_version(config).map(|_| "Connection verified.".to_string()),
        "prowlarr" => prowlarr_status(config).map(|_| "Connection verified.".to_string()),
        key => service_reachable(config, key),
    };
    match probe {
        Ok(message) => json!({
            "id": target.id,
            "name": target.name,
            "group": target.group,
            "description": target.description,
            "status": "connected",
            "message": message,
        }),
        Err(()) => json!({
            "id": target.id,
            "name": target.name,
            "group": target.group,
            "description": target.description,
            "status": "error",
            "message": "Connection unavailable. Your other services are unaffected.",
        }),
    }
}

/// `Services.health()` — one row per configured connection, order preserved.
pub fn health(config: &Value) -> Vec<Value> {
    let rows = Arc::new(targets(config));
    let config = Arc::new(config.clone());
    let mut handles = Vec::new();
    for index in 0..rows.len() {
        let rows = rows.clone();
        let config = config.clone();
        handles.push(std::thread::spawn(move || check(&config, &rows[index])));
    }
    handles
        .into_iter()
        .map(|handle| {
            handle.join().unwrap_or_else(|_| {
                json!({"status": "error", "message": "Connection unavailable. Your other services are unaffected."})
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_match_python_order_and_defaults() {
        let config = json!({
            "download_clients": {"sabnzbd": {"url": "http://s"}, "qbittorrent": {"url": "http://q"}},
            "indexer_connector": {"url": "http://p"},
            "services": {
                "plex": {"url": "http://x"},
                "bazarr": {"url": "http://b", "description": "Subtitles"}
            }
        });
        let rows = targets(&config);
        let ids: Vec<&str> = rows.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec!["sabnzbd", "qbittorrent", "prowlarr", "plex", "bazarr"]);
        assert_eq!(rows[3].description, "Your existing library service.");
        assert_eq!(rows[4].description, "Subtitles");
    }
}
