//! Blocking Prowlarr and download-client transports used by the engine worker.
//! API calls use bounded timeouts and never follow redirects.

use crate::services::{self, ServiceError, ServiceResult};
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;

fn agent(timeout: u64) -> ureq::Agent {
    crate::outbound::agent_or_closed(0, Some(Duration::from_secs(timeout)))
}
fn base(cfg: &Value) -> ServiceResult<&str> {
    cfg.get("url")
        .and_then(Value::as_str)
        .map(|v| v.trim_end_matches('/'))
        .ok_or_else(|| ServiceError::Rejected("The service connection is incomplete.".into()))
}
fn response_json(
    result: Result<ureq::Response, ureq::Error>,
    message: &str,
) -> ServiceResult<Value> {
    let response = result.map_err(|_| ServiceError::Rejected(message.into()))?;
    if response.status() != 200 {
        return Err(ServiceError::Rejected(message.into()));
    }
    let text = response
        .into_string()
        .map_err(|_| ServiceError::Rejected(message.into()))?;
    serde_json::from_str(&text).map_err(|_| ServiceError::Rejected(message.into()))
}

#[derive(Debug, Clone, Default)]
pub struct ProwlarrSearchOptions {
    /// Explicit Prowlarr category IDs (top-level includes children).
    pub categories: Vec<i64>,
    /// Typed ID parameters, e.g. `tmdbid=603`.
    pub typed: Vec<(String, String)>,
    /// Optional explicit query override (bounded to 200 chars).
    pub query: Option<String>,
}

/// Validate and normalize a typed ID query for Prowlarr. Returns `(param, value)`.
pub fn typed_query_param(provider: &str, id: &str) -> Result<Option<(String, String)>, String> {
    let Some(provider) = crate::external_ids::normalize_provider(provider) else {
        return Err("Choose a supported ID type: isbn, asin, goodreads, tmdb, imdb, tvdb, anilist or musicbrainz.".into());
    };
    let normalized = crate::external_ids::normalize_id(provider, id)?;
    let key = match provider {
        "tmdb" => "tmdbid",
        "imdb" => "imdbid",
        "tvdb" => "tvdbid",
        "isbn" => "isbn",
        "asin" => "asin",
        "anilist" => "anilistid",
        "goodreads" => "goodreadsid",
        "musicbrainz" => "musicbrainzid",
        _ => return Ok(None),
    };
    Ok(Some((key.to_string(), normalized)))
}

/// Parse a comma/space separated category list into bounded Prowlarr IDs.
pub fn parse_categories(raw: &str) -> Result<Vec<i64>, String> {
    let mut categories = Vec::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let value = part
            .parse::<i64>()
            .ok()
            .filter(|v| (1..=10_000_000).contains(v))
            .ok_or_else(|| "Choose valid Prowlarr category IDs such as 2000 or 5000.".to_string())?;
        if !categories.contains(&value) {
            categories.push(value);
        }
        if categories.len() > 20 {
            return Err("Choose up to twenty Prowlarr categories.".into());
        }
    }
    Ok(categories)
}

pub fn prowlarr_search(config: &Value, item: &Value, unit: &Value) -> ServiceResult<Vec<Value>> {
    prowlarr_search_with(config, item, unit, &ProwlarrSearchOptions::default())
}

pub fn prowlarr_search_with(
    config: &Value,
    item: &Value,
    unit: &Value,
    options: &ProwlarrSearchOptions,
) -> ServiceResult<Vec<Value>> {
    let cfg = config.get("indexer_connector").ok_or_else(|| {
        ServiceError::Rejected("Connect Prowlarr in your server configuration first.".into())
    })?;
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let default_category = match kind {
        "movie" => 2000,
        "tv" | "anime" => 5000,
        "audiobook" => 3030,
        "book" => 7020,
        _ => 7030,
    };
    let category = if options.categories.is_empty() {
        default_category.to_string()
    } else {
        options
            .categories
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut queries = services::search_queries(item, unit)?;
    if let Some(query) = options
        .query
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 200)
    {
        queries = vec![query.to_string()];
    }
    let mut all = Vec::new();
    let mut responded = false;
    for query in queries {
        let mut request = agent(12)
            .get(&format!("{url}/api/v1/search"))
            .set("X-Api-Key", key)
            .query("query", &query)
            .query("type", "search")
            .query("categories", &category);
        for (name, value) in &options.typed {
            request = request.query(name, value);
        }
        let result = request.call();
        let Ok(response) = result else { continue };
        if response.status() != 200 {
            continue;
        }
        let Ok(text) = response.into_string() else {
            continue;
        };
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if !payload.is_array() {
            continue;
        }
        responded = true;
        let fetched = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        all.extend(services::parse_prowlarr_results(
            cfg, item, unit, &payload, fetched,
        ));
        if all
            .iter()
            .any(|r| r.pointer("/assessment/eligible").and_then(Value::as_bool) == Some(true))
        {
            break;
        }
    }
    if !responded {
        return Err(ServiceError::Rejected(
            "Prowlarr search is unavailable. Check the connector and try again.".into(),
        ));
    }
    let mut unique = std::collections::HashMap::new();
    for row in all {
        let key = (
            row["providerId"].to_string(),
            row["protocol"].to_string(),
            row["guid"].to_string(),
        );
        unique.insert(key, row);
    }
    let mut rows: Vec<Value> = unique.into_values().collect();
    rows.sort_by_key(|r| {
        (
            !r.pointer("/assessment/eligible")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            r["protocol"] != "usenet",
            -r.pointer("/assessment/score")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        )
    });
    Ok(rows)
}

/// Search every configured indexer source: the optional Prowlarr connector
/// plus any in-app Newznab/Torznab indexers. Results keep the same release
/// shape so assessment, dedupe and grabbing are shared.
pub fn search_releases(config: &Value, item: &Value, unit: &Value) -> ServiceResult<Vec<Value>> {
    search_releases_with(None, config, item, unit)
}

/// Search releases with optional database access for persistent per-indexer
/// daily query limits (`queryLimit` on native indexers).
pub fn search_releases_with(
    conn: Option<&rusqlite::Connection>,
    config: &Value,
    item: &Value,
    unit: &Value,
) -> ServiceResult<Vec<Value>> {
    let mut releases: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut attempted = false;
    let mut answered = false;
    if let Some(connector) = config.get("indexer_connector") {
        let url_ok = connector
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty());
        let key_ok = connector
            .get("api_key")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty());
        if url_ok && key_ok {
            attempted = true;
            match prowlarr_search(config, item, unit) {
                Ok(rows) => { answered = true; releases.extend(rows); }
                Err(error) => errors.push(format!("Prowlarr: {error}")),
            }
        }
    }
    let native = config
        .get("native_indexers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if native.iter().any(|row| row.get("enabled").and_then(Value::as_bool).unwrap_or(true)) {
        attempted = true;
        let profiles = config
            .get("indexer_profiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let day = crate::indexer_ops::today();
        match crate::native_indexers::search_all_with(conn, &native, &profiles, item, unit, &day) {
            Ok(rows) => { answered = true; releases.extend(rows); }
            Err(message) => errors.push(message),
        }
    }
    // An indexer that successfully returns zero rows is a search miss, not
    // an outage. Only a genuine transport failure gets a short retry timer.
    if !answered || (releases.is_empty() && (item["kind"] != "movie" || !errors.is_empty())) {
        return if attempted {
            Err(ServiceError::Rejected(format!(
                "No indexer returned usable results. {}",
                errors.join(" · ")
            )))
        } else {
            Err(ServiceError::Rejected(
                "Connect Prowlarr or add a Newznab/Torznab indexer first.".into(),
            ))
        };
    }
    releases.sort_by_key(|row| {
        (
            !row.pointer("/assessment/eligible").and_then(Value::as_bool).unwrap_or(false),
            row.get("protocol").and_then(Value::as_str) != Some("usenet"),
            -row.pointer("/assessment/score").and_then(Value::as_i64).unwrap_or(0),
        )
    });
    Ok(releases)
}

fn qb_login(cfg: &Value) -> ServiceResult<(ureq::Agent, String, String)> {
    let base = base(cfg)?.to_string();
    let a = agent(15);
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let response = a
        .post(&format!("{base}/api/v2/auth/login"))
        .set("Origin", &base)
        .set("Referer", &format!("{base}/"))
        .send_form(&[("username", username), ("password", password)])
        .map_err(|_| {
            ServiceError::DownloadClientUnavailable("qBittorrent could not be reached.".into())
        })?;
    let cookie = response
        .headers_names()
        .into_iter()
        .filter(|n| n.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|n| response.header(&n))
        .filter_map(|v| v.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let status = response.status();
    let text = response.into_string().unwrap_or_default();
    // qBittorrent 5.x answers a successful login with 204 and a session
    // cookie; older releases answer 200 "Ok.".
    let authenticated = (status == 200 && text.trim() == "Ok.")
        || (status == 204 && !cookie.is_empty());
    if !authenticated || cookie.is_empty() {
        return Err(ServiceError::DownloadClientUnavailable(
            "qBittorrent rejected its saved sign-in.".into(),
        ));
    }
    Ok((a, base, cookie))
}

pub fn submit(config: &Value, release: &Value, job_id: i64) -> ServiceResult<String> {
    submit_with_controls(config, release, job_id, &default_controls())
}

/// Normalized download-routing controls saved by the administrator.
pub fn default_controls() -> Value {
    json!({
        "sabCategory": "gather",
        "sabPriority": -100,
        "qbCategory": "gather",
        "startPaused": false,
        "removeCompleted": false,
        "seedRatio": 0.0,
        "seedTime": 0,
        "preferredProtocol": "",
        "usenetClient": "",
        "torrentClient": "",
        "usenetClientOrder": ["sabnzbd", "nzbget"],
        "torrentClientOrder": ["qbittorrent", "transmission", "deluge", "rtorrent"]
    })
}

pub fn validate_controls(value: &Value) -> Result<Value, String> {
    let defaults = default_controls();
    let mut out = defaults.clone();
    let category = |key: &str| -> Result<String, String> {
        let raw = value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or(defaults[key].as_str().unwrap_or("gather"))
            .trim();
        if raw.is_empty() || raw.chars().count() > 64 {
            return Err("Use a download category of 1–64 characters.".to_string());
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
        {
            return Err("Download categories can use letters, numbers, spaces, dots, dashes and underscores.".to_string());
        }
        Ok(raw.to_string())
    };
    out["sabCategory"] = json!(category("sabCategory")?);
    out["qbCategory"] = json!(category("qbCategory")?);
    let priority = value
        .get("sabPriority")
        .and_then(Value::as_i64)
        .unwrap_or(-100);
    if ![-100, 0, 1, 2].contains(&priority) {
        return Err("Choose a Usenet priority: Default, Normal, High or Force.".to_string());
    }
    out["sabPriority"] = json!(priority);
    let boolean = |key: &str| -> bool {
        value
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(defaults[key].as_bool().unwrap_or(false))
    };
    out["startPaused"] = json!(boolean("startPaused"));
    out["removeCompleted"] = json!(boolean("removeCompleted"));
    let seed_ratio = match value.get("seedRatio") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(-1.0),
        Some(_) => return Err("Use a seed ratio between 0 and 100, or 0 for the client default.".into()),
    };
    if !seed_ratio.is_finite() || !(0.0..=100.0).contains(&seed_ratio) {
        return Err("Use a seed ratio between 0 and 100, or 0 for the client default.".to_string());
    }
    // Stored with one decimal so repeated validation is byte-stable.
    out["seedRatio"] = json!((seed_ratio * 10.0).round() / 10.0);
    let seed_time = match value.get("seedTime") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(number)) => number.as_i64().ok_or_else(|| "Use seed time hours from 0 to 87600, or 0 for the client default.".to_string())?,
        Some(_) => return Err("Use seed time hours from 0 to 87600, or 0 for the client default.".into()),
    };
    if !(0..=87_600).contains(&seed_time) {
        return Err("Use seed time hours from 0 to 87600, or 0 for the client default.".into());
    }
    out["seedTime"] = json!(seed_time);
    let protocol = value
        .get("preferredProtocol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !["", "usenet", "torrent"].contains(&protocol) {
        return Err("Choose Usenet-first, Torrent-first or no protocol preference.".to_string());
    }
    out["preferredProtocol"] = json!(protocol);
    let client = |key: &str, allowed: &[&str], message: &str| -> Result<String, String> {
        let raw = value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !allowed.contains(&raw) {
            return Err(message.to_string());
        }
        Ok(raw.to_string())
    };
    out["usenetClient"] = json!(client(
        "usenetClient",
        &["", "sabnzbd", "nzbget", "blackhole"],
        "Choose SABnzbd, NZBGet, Blackhole or automatic for Usenet downloads."
    )?);
    out["torrentClient"] = json!(client(
        "torrentClient",
        &["", "qbittorrent", "transmission", "deluge", "rtorrent", "blackhole"],
        "Choose qBittorrent, Transmission, Deluge, rTorrent, Blackhole or automatic for torrent downloads."
    )?);
    let order = |key: &str, allowed: &[&str], message: &str| -> Result<Value, String> {
        let Some(value) = value.get(key) else {
            return Ok(defaults[key].clone());
        };
        if value.is_null() {
            return Ok(defaults[key].clone());
        }
        let rows = value
            .as_array()
            .ok_or_else(|| message.to_string())?;
        let mut out: Vec<String> = Vec::new();
        for row in rows {
            let Some(raw) = row.as_str() else {
                return Err(message.to_string());
            };
            if !allowed.contains(&raw) || out.iter().any(|existing| existing == raw) {
                return Err(message.to_string());
            }
            out.push(raw.to_string());
        }
        Ok(json!(out))
    };
    out["usenetClientOrder"] = order(
        "usenetClientOrder",
        &["sabnzbd", "nzbget", "blackhole"],
        "Order the Usenet clients using SABnzbd, NZBGet and Blackhole once each.",
    )?;
    out["torrentClientOrder"] = order(
        "torrentClientOrder",
        &["qbittorrent", "transmission", "deluge", "rtorrent", "blackhole"],
        "Order the torrent clients using qBittorrent, Transmission, Deluge, rTorrent and Blackhole once each.",
    )?;
    Ok(out)
}

/// True when a download client section has a usable server URL.
pub fn client_configured_key(config: &Value, key: &str) -> bool {
    if key == "blackhole" {
        return config
            .pointer("/download_clients/blackhole/watch_dir")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty());
    }
    config
        .pointer(&format!("/download_clients/{key}/url"))
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

fn add_client(out: &mut Vec<&'static str>, config: &Value, name: &str) {
    let client = match name {
        "sabnzbd" => "sabnzbd",
        "nzbget" => "nzbget",
        "qbittorrent" => "qbittorrent",
        "transmission" => "transmission",
        "deluge" => "deluge",
        "rtorrent" => "rtorrent",
        "blackhole" => "blackhole",
        _ => return,
    };
    if !out.contains(&client) && client_configured_key(config, client) {
        out.push(client);
    }
}

/// Connected Usenet clients in priority order: the explicit client first,
/// then the administrator's `usenetClientOrder`, then the built-in defaults.
pub fn usenet_clients(config: &Value, controls: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    if let Some(explicit) = controls.get("usenetClient").and_then(Value::as_str) {
        add_client(&mut out, config, explicit);
    }
    if let Some(rows) = controls.get("usenetClientOrder").and_then(Value::as_array) {
        for row in rows {
            if let Some(name) = row.as_str() {
                add_client(&mut out, config, name);
            }
        }
    }
    for name in ["sabnzbd", "nzbget", "blackhole"] {
        add_client(&mut out, config, name);
    }
    out
}

/// Choose the Usenet client for a submission, honouring an explicit control
/// and the configured same-protocol priority order.
pub fn usenet_client(config: &Value, controls: &Value) -> Option<&'static str> {
    usenet_clients(config, controls).into_iter().next()
}

/// Connected torrent clients in priority order: the explicit client first,
/// then the administrator's `torrentClientOrder`, then built-in defaults.
pub fn torrent_clients(config: &Value, controls: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    if let Some(explicit) = controls.get("torrentClient").and_then(Value::as_str) {
        add_client(&mut out, config, explicit);
    }
    if let Some(rows) = controls.get("torrentClientOrder").and_then(Value::as_array) {
        for row in rows {
            if let Some(name) = row.as_str() {
                add_client(&mut out, config, name);
            }
        }
    }
    for name in ["qbittorrent", "transmission", "deluge", "rtorrent", "blackhole"] {
        add_client(&mut out, config, name);
    }
    out
}

/// Choose the torrent client for a submission, honouring an explicit control
/// and the configured same-protocol priority order.
pub fn torrent_client(config: &Value, controls: &Value) -> Option<&'static str> {
    torrent_clients(config, controls).into_iter().next()
}

fn basic_auth(cfg: &Value) -> Option<String> {
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    if username.is_empty() && password.is_empty() {
        return None;
    }
    Some(format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
    ))
}

fn nzbget_rpc(cfg: &Value, method: &str, params: Value) -> ServiceResult<Value> {
    let base = base(cfg)?.to_string();
    let mut request = agent(15)
        .post(&format!("{base}/jsonrpc"))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
    if let Some(auth) = basic_auth(cfg) {
        request = request.set("Authorization", &auth);
    }
    let payload = json!({"version": "1.1", "method": method, "params": params});
    let response = request
        .send_string(&payload.to_string())
        .map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "NZBGet could not be reached. The selected release will be retried.".into(),
            )
        })?;
    if response.status() != 200 {
        return Err(ServiceError::DownloadClientUnavailable(format!(
            "NZBGet returned HTTP {}. The selected release will be retried.",
            response.status()
        )));
    }
    let text = response.into_string().map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "NZBGet did not return a readable response. The selected release will be retried."
                .into(),
        )
    })?;
    let data: Value = serde_json::from_str(&text).map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "NZBGet returned an unexpected response. The selected release will be retried.".into(),
        )
    })?;
    if data
        .get("error")
        .is_some_and(|error| !error.is_null() && error != &json!(""))
    {
        return Err(ServiceError::Rejected(
            "NZBGet did not accept this request.".into(),
        ));
    }
    Ok(data.get("result").cloned().unwrap_or(Value::Null))
}

fn nzbget_editqueue(cfg: &Value, command: &str, ids: &[i64]) -> ServiceResult<Value> {
    nzbget_rpc(
        cfg,
        "editqueue",
        json!([command, 0, ids.iter().map(|id| id.to_string()).collect::<Vec<_>>()]),
    )
}

fn transmission_call(cfg: &Value, method: &str, arguments: Value) -> ServiceResult<Value> {
    let base = base(cfg)?.to_string();
    let auth = basic_auth(cfg);
    let mut session_id: Option<String> = None;
    for attempt in 0..2 {
        let mut request = agent(15)
            .post(&format!("{base}/transmission/rpc"))
            .set("Content-Type", "application/json")
            .set("Accept", "application/json");
        if let Some(auth) = &auth {
            request = request.set("Authorization", auth);
        }
        if let Some(session) = &session_id {
            request = request.set("X-Transmission-Session-Id", session);
        }
        let payload = json!({"method": method, "arguments": arguments});
        let result = request.send_string(&payload.to_string());
        let response = match result {
            Ok(response) => response,
            Err(ureq::Error::Status(409, response)) if attempt == 0 => {
                session_id = response
                    .header("X-Transmission-Session-Id")
                    .map(str::to_string);
                if session_id.is_none() {
                    return Err(ServiceError::DownloadClientUnavailable(
                        "Transmission did not provide its session id.".into(),
                    ));
                }
                continue;
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(ServiceError::DownloadClientUnavailable(format!(
                    "Transmission returned HTTP {code}."
                )));
            }
            Err(_) => {
                return Err(ServiceError::DownloadClientUnavailable(
                    "Transmission could not be reached. The selected release will be retried."
                        .into(),
                ));
            }
        };
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "Transmission returned HTTP {}.",
                response.status()
            )));
        }
        let text = response.into_string().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Transmission did not return a readable response.".into(),
            )
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Transmission returned an unexpected response.".into(),
            )
        })?;
        if data.get("result").and_then(Value::as_str) != Some("success") {
            return Err(ServiceError::Rejected(
                "Transmission did not accept this request.".into(),
            ));
        }
        return Ok(data.get("arguments").cloned().unwrap_or_else(|| json!({})));
    }
    Err(ServiceError::DownloadClientUnavailable(
        "Transmission did not accept its session handshake.".into(),
    ))
}

// ---------------------------------------------------------------------------
// Deluge Web UI (JSON-RPC) and rTorrent (XML-RPC) transports.
// ---------------------------------------------------------------------------

struct DelugeSession {
    base: String,
    cookie: String,
    next_id: u64,
}

fn deluge_login(cfg: &Value) -> ServiceResult<DelugeSession> {
    let base = base(cfg)?.to_string();
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let payload = json!({"method": "auth.login", "params": [password], "id": 1});
    let response = agent(15)
        .post(&format!("{base}/json"))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .send_string(&payload.to_string())
        .map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Deluge could not be reached. The selected release will be retried.".into(),
            )
        })?;
    if response.status() != 200 {
        return Err(ServiceError::DownloadClientUnavailable(format!(
            "Deluge returned HTTP {}.",
            response.status()
        )));
    }
    let cookie = response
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
        .find(|pair| pair.starts_with("_session_id="))
        .ok_or_else(|| {
            ServiceError::Rejected("Deluge did not return a Web UI session.".into())
        })?;
    let text = response.into_string().map_err(|_| {
        ServiceError::DownloadClientUnavailable("Deluge did not return a readable response.".into())
    })?;
    let data: Value = serde_json::from_str(&text).map_err(|_| {
        ServiceError::Rejected("Deluge returned an unexpected response.".into())
    })?;
    if data.get("result").and_then(Value::as_bool) != Some(true) {
        return Err(ServiceError::Rejected(
            "Deluge did not accept its saved sign-in.".into(),
        ));
    }
    Ok(DelugeSession {
        base,
        cookie,
        next_id: 2,
    })
}

impl DelugeSession {
    fn rpc(&mut self, method: &str, params: Value) -> ServiceResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({"method": method, "params": params, "id": id});
        let response = agent(15)
            .post(&format!("{}/json", self.base))
            .set("Cookie", &self.cookie)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(&payload.to_string())
            .map_err(|_| {
                ServiceError::DownloadClientUnavailable(
                    "Deluge could not be reached. The selected release will be retried.".into(),
                )
            })?;
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "Deluge returned HTTP {}.",
                response.status()
            )));
        }
        let text = response.into_string().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Deluge did not return a readable response.".into(),
            )
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            ServiceError::Rejected("Deluge returned an unexpected response.".into())
        })?;
        if let Some(error) = data.get("error").filter(|error| !error.is_null()) {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Deluge did not accept this request.");
            return Err(ServiceError::Rejected(message.to_string()));
        }
        Ok(data.get("result").cloned().unwrap_or(Value::Null))
    }

    fn connect(&mut self) -> ServiceResult<()> {
        let hosts = self.rpc("web.get_hosts", json!([]))?;
        let host_id = hosts
            .as_array()
            .and_then(|rows| rows.first())
            .and_then(|row| {
                row.as_array()
                    .and_then(|columns| columns.first())
                    .and_then(Value::as_str)
                    .or_else(|| row.get("id").and_then(Value::as_str))
            })
            .ok_or_else(|| {
                ServiceError::Rejected("Deluge Web UI has no configured daemon host.".into())
            })?;
        let connected = self.rpc("web.connected", json!([]))?;
        if connected.as_bool() != Some(true) {
            self.rpc("web.connect", json!([host_id]))?;
        }
        Ok(())
    }
}

fn hash_ok(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn magnet_info_hash(url: &str) -> Option<String> {
    for part in url.split(['?', '&']) {
        let Some(rest) = part.strip_prefix("xt=urn:btih:") else {
            continue;
        };
        let raw = rest.split('&').next().unwrap_or(rest);
        if raw.len() == 40 && raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Some(raw.to_ascii_lowercase());
        }
        if raw.len() == 32 {
            let mut bits: u32 = 0;
            let mut count = 0;
            let mut bytes = Vec::new();
            let mut valid = true;
            for ch in raw.to_ascii_uppercase().chars() {
                let value = match ch {
                    'A'..='Z' => ch as u32 - 'A' as u32,
                    '2'..='7' => 26 + (ch as u32 - '2' as u32),
                    _ => {
                        valid = false;
                        break;
                    }
                };
                bits = (bits << 5) | value;
                count += 5;
                if count >= 8 {
                    count -= 8;
                    bytes.push(((bits >> count) & 0xff) as u8);
                }
            }
            if valid && bytes.len() == 20 {
                return Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect());
            }
        }
    }
    None
}

fn rtorrent_command_arg(value: &str) -> String {
    format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

fn rtorrent_endpoint(cfg: &Value) -> ServiceResult<String> {
    let base = base(cfg)?;
    if base.ends_with("/RPC2") || base.ends_with("/rpc") {
        Ok(base.to_string())
    } else {
        Ok(format!("{base}/RPC2"))
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_value_inner(value: &Value) -> String {
    match value {
        Value::String(text) => format!("<string>{}</string>", xml_escape(text)),
        Value::Bool(flag) => format!(
            "<boolean>{}</boolean>",
            if *flag { 1 } else { 0 }
        ),
        Value::Number(number) => format!("<i8>{}</i8>", number.as_i64().unwrap_or(0)),
        Value::Null => "<nil/>".to_string(),
        Value::Array(rows) => {
            let encoded: String = rows
                .iter()
                .map(|row| format!("<value>{}</value>", xml_value_inner(row)))
                .collect();
            format!("<array><data>{encoded}</data></array>")
        }
        Value::Object(map) => {
            let mut members = String::new();
            for (key, item) in map {
                members.push_str(&format!(
                    "<member><name>{}</name><value>{}</value></member>",
                    xml_escape(key),
                    xml_value_inner(item)
                ));
            }
            format!("<struct>{members}</struct>")
        }
    }
}

fn xml_param(value: &Value) -> String {
    format!("<param><value>{}</value></param>", xml_value_inner(value))
}

fn xml_node_value(node: roxmltree::Node<'_, '_>) -> Value {
    let Some(child) = node.children().find(|child| child.is_element()) else {
        return Value::Null;
    };
    match child.tag_name().name() {
        "string" | "date" | "base64" => {
            Value::String(child.text().unwrap_or("").to_string())
        }
        "i4" | "i8" | "int" => child
            .text()
            .unwrap_or("0")
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or(Value::Null),
        "double" => child
            .text()
            .unwrap_or("0")
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        "boolean" => Value::Bool(matches!(child.text().unwrap_or(""), "1" | "true")),
        "nil" => Value::Null,
        "array" => {
            let rows = child
                .children()
                .find(|node| node.is_element() && node.tag_name().name() == "data")
                .map(|data| {
                    data.children()
                        .filter(|node| node.is_element() && node.tag_name().name() == "value")
                        .map(|value| xml_node_value(value))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Value::Array(rows)
        }
        "struct" => {
            let mut map = serde_json::Map::new();
            for member in child.children().filter(|node| node.is_element()) {
                let name = member
                    .children()
                    .find(|node| node.is_element() && node.tag_name().name() == "name")
                    .and_then(|node| node.text())
                    .unwrap_or("");
                if let Some(value) = member
                    .children()
                    .find(|node| node.is_element() && node.tag_name().name() == "value")
                {
                    map.insert(name.to_string(), xml_node_value(value));
                }
            }
            Value::Object(map)
        }
        _ => Value::String(child.text().unwrap_or("").to_string()),
    }
}

fn rtorrent_call(cfg: &Value, method: &str, params: &[Value]) -> ServiceResult<Value> {
    let url = rtorrent_endpoint(cfg)?;
    let params_xml: String = params.iter().map(xml_param).collect();
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><methodCall><methodName>{}</methodName><params>{params_xml}</params></methodCall>",
        xml_escape(method)
    );
    let mut request = agent(15)
        .post(&url)
        .set("Content-Type", "text/xml")
        .set("Accept", "text/xml");
    if let Some(auth) = basic_auth(cfg) {
        request = request.set("Authorization", &auth);
    }
    let response = request.send_string(&body).map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "rTorrent could not be reached. The selected release will be retried.".into(),
        )
    })?;
    if response.status() != 200 {
        return Err(ServiceError::DownloadClientUnavailable(format!(
            "rTorrent returned HTTP {}.",
            response.status()
        )));
    }
    let text = response.into_string().map_err(|_| {
        ServiceError::DownloadClientUnavailable("rTorrent did not return a readable response.".into())
    })?;
    let doc = roxmltree::Document::parse(&text).map_err(|_| {
        ServiceError::Rejected("rTorrent returned an unexpected response.".into())
    })?;
    if doc
        .descendants()
        .any(|node| node.is_element() && node.tag_name().name() == "fault")
    {
        let message = doc
            .descendants()
            .find(|node| node.is_element() && node.tag_name().name() == "faultString")
            .and_then(|node| node.text())
            .unwrap_or("rTorrent did not accept this request.");
        return Err(ServiceError::Rejected(message.to_string()));
    }
    let value = doc
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "value")
        .map(xml_node_value)
        .unwrap_or(Value::Null);
    Ok(value)
}

fn rtorrent_text(cfg: &Value, method: &str, hash: &str) -> ServiceResult<String> {
    rtorrent_call(cfg, method, &[json!(hash)]).map(|value| match value {
        Value::String(text) => text,
        other => other.to_string(),
    })
}

fn rtorrent_number(cfg: &Value, method: &str, hash: &str) -> ServiceResult<i64> {
    rtorrent_call(cfg, method, &[json!(hash)])
        .map(|value| value.as_i64().unwrap_or(0))
}

fn deluge_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let mut session = deluge_login(cfg)?;
    session.connect()?;
    let fields = json!([
        "hash", "name", "state", "progress", "total_size", "total_wanted", "eta",
        "download_location", "label", "message"
    ]);
    let result = session.rpc("web.update_ui", json!([fields, {}]))?;
    let torrents = result
        .get("torrents")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let save = cfg
        .get("save_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/');
    let mut out = Vec::new();
    for (key, row) in torrents {
        let hash = row
            .get("hash")
            .and_then(Value::as_str)
            .unwrap_or(key.as_str())
            .to_ascii_lowercase();
        if !hash_ok(&hash) {
            continue;
        }
        let label = row
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let dir = row
            .get("download_location")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/');
        let labeled = label
            .split(',')
            .map(str::trim)
            .any(|part| part.starts_with("gather-"));
        let owned = labeled || (!save.is_empty() && dir == save);
        if !owned {
            continue;
        }
        let progress = row
            .get("progress")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0)
            .round();
        let state_raw = row
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("Downloading")
            .to_ascii_lowercase();
        let status = if state_raw.contains("seed") || state_raw.contains("finish") {
            "seeding"
        } else if state_raw.contains("pause") || state_raw.contains("stop") {
            "stopped"
        } else if state_raw.contains("err") {
            "failed"
        } else if state_raw.contains("check") {
            "checking"
        } else {
            "downloading"
        };
        let total = row.get("total_size").and_then(Value::as_f64).unwrap_or(0.0);
        let wanted = row
            .get("total_wanted")
            .and_then(Value::as_f64)
            .unwrap_or(total);
        let remaining = (total - wanted).max(0.0);
        out.push(json!({
            "client": "deluge",
            "id": hash,
            "hash": hash,
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "status": status,
            "progress": progress,
            "sizeBytes": total.round() as i64,
            "remainingBytes": remaining.round() as i64,
            "eta": row.get("eta").and_then(Value::as_i64).filter(|v| *v > 0 && *v < 8_640_000).map(Value::from).unwrap_or(Value::Null),
            "category": row.get("download_location").cloned().unwrap_or(Value::Null),
            "labels": if label.is_empty() { json!([]) } else { json!([label]) }
        }));
    }
    Ok(out)
}

fn rtorrent_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let rows = rtorrent_call(
        cfg,
        "d.multicall2",
        &[
            json!(""),
            json!("main"),
            json!("d.hash="),
            json!("d.name="),
            json!("d.complete="),
            json!("d.size_bytes="),
            json!("d.left_bytes="),
            json!("d.down.rate="),
            json!("d.state="),
            json!("d.directory="),
            json!("d.custom1="),
        ],
    )?;
    let save = cfg
        .get("save_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/');
    let mut out = Vec::new();
    for row in rows.as_array().into_iter().flatten() {
        let Some(columns) = row.as_array() else {
            continue;
        };
        let text = |index: usize| -> String {
            columns
                .get(index)
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default()
        };
        let hash = text(0).to_ascii_lowercase();
        if !hash_ok(&hash) {
            continue;
        }
        let label = text(8);
        let dir = text(7);
        let owned = label.split(',').any(|part| part.trim().starts_with("gather-"))
            || (!save.is_empty() && dir.trim_end_matches('/') == save);
        if !owned {
            continue;
        }
        let complete = columns.get(2).and_then(Value::as_i64).unwrap_or(0) != 0;
        let size = columns.get(3).and_then(Value::as_i64).unwrap_or(0).max(0);
        let left = columns.get(4).and_then(Value::as_i64).unwrap_or(size).max(0);
        let running = columns.get(6).and_then(Value::as_i64).unwrap_or(0) != 0;
        let progress = if size > 0 {
            (((size - left) as f64 / size as f64) * 100.0).clamp(0.0, 100.0).round()
        } else if complete {
            100.0
        } else {
            0.0
        };
        let status = if complete {
            "seeding"
        } else if !running {
            "stopped"
        } else {
            "downloading"
        };
        out.push(json!({
            "client": "rtorrent",
            "id": hash,
            "hash": hash,
            "name": columns.get(1).cloned().unwrap_or(Value::Null),
            "status": status,
            "progress": progress,
            "sizeBytes": size,
            "remainingBytes": left,
            "eta": Value::Null,
            "category": columns.get(7).cloned().unwrap_or(Value::Null),
            "labels": if label.is_empty() { json!([]) } else { json!([label]) }
        }));
    }
    Ok(out)
}

pub fn download_controls(conn: &rusqlite::Connection) -> Value {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='download-controls'",
            [],
            |row| row.get(0),
        )
        .ok();
    raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| validate_controls(&value).ok())
        .unwrap_or_else(default_controls)
}

fn blackhole_watch_dir(cfg: &Value) -> ServiceResult<std::path::PathBuf> {
    let path = cfg
        .get("watch_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ServiceError::DownloadClientUnavailable(
                "Blackhole watch folder is not configured. The selected release will be retried."
                    .into(),
            )
        })?;
    let dir = std::path::PathBuf::from(path);
    std::fs::create_dir_all(&dir).map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "Blackhole watch folder could not be created. The selected release will be retried."
                .into(),
        )
    })?;
    if !dir.is_dir() {
        return Err(ServiceError::Rejected(
            "Blackhole watch folder is not a directory.".into(),
        ));
    }
    Ok(dir)
}

fn blackhole_drop(
    config: &Value,
    release: &Value,
    job_id: i64,
    protocol: &str,
) -> ServiceResult<String> {
    let cfg = &config["download_clients"]["blackhole"];
    let dir = blackhole_watch_dir(cfg)?;
    let url = release.get("url").and_then(Value::as_str).unwrap_or("");
    let (bytes, extension) = if url.starts_with("magnet:") && protocol == "torrent" {
        (url.as_bytes().to_vec(), "magnet")
    } else {
        let parsed = url::Url::parse(url).map_err(|_| {
            ServiceError::Rejected("Provider did not return a supported download link.".into())
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ServiceError::Rejected(
                "Provider did not return a supported download link.".into(),
            ));
        }
        let response = agent(30).get(url).call().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "The blackhole release file could not be downloaded. The selected release will be retried."
                    .into(),
            )
        })?;
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "The release link returned HTTP {} for the blackhole drop.",
                response.status()
            )));
        }
        let mut bytes = Vec::new();
        use std::io::Read;
        response
            .into_reader()
            .take(2_000_001)
            .read_to_end(&mut bytes)
            .map_err(|_| {
                ServiceError::DownloadClientUnavailable(
                    "The blackhole release file could not be read.".into(),
                )
            })?;
        if bytes.is_empty() || bytes.len() > 2_000_000 {
            return Err(ServiceError::Rejected(
                "The provider returned an invalid blackhole release file.".into(),
            ));
        }
        (
            bytes,
            if protocol == "torrent" { "torrent" } else { "nzb" },
        )
    };
    let filename = format!("Stories on Hand-{job_id}.{extension}");
    let target = dir.join(&filename);
    let pending = dir.join(format!(".{filename}.pending-{}", std::process::id()));
    std::fs::write(&pending, &bytes).map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "The blackhole release file could not be written to the watch folder.".into(),
        )
    })?;
    std::fs::rename(&pending, &target).map_err(|_| {
        let _ = std::fs::remove_file(&pending);
        ServiceError::DownloadClientUnavailable(
            "The blackhole release file could not be placed in the watch folder.".into(),
        )
    })?;
    Ok(format!("blackhole:{filename}"))
}

fn blackhole_progress(cfg: &Value, id: &str) -> ServiceResult<Value> {
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
        || id.starts_with('.')
    {
        return Err(ServiceError::Rejected(
            "Blackhole returned an invalid job identity.".into(),
        ));
    }
    let watch = cfg
        .get("watch_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            ServiceError::DownloadClientUnavailable("Blackhole watch folder is not configured.".into())
        })?;
    if watch.join(id).is_file() {
        return Ok(json!({
            "state": "downloading",
            "progress": 0,
            "message": "Waiting in the blackhole watch folder for a downloader"
        }));
    }
    let completed = cfg
        .get("save_path")
        .or_else(|| cfg.get("completed_dir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    if let Some(ref save) = completed {
        let direct = save.join(id);
        if direct.exists() {
            return Ok(json!({
                "state": "importing",
                "progress": 100,
                "path": direct.to_string_lossy(),
                "message": "Checking downloaded files"
            }));
        }
        let stem = id.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(id);
        if let Ok(entries) = std::fs::read_dir(&save) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == stem || name.starts_with(stem) {
                    return Ok(json!({
                        "state": "importing",
                        "progress": 100,
                        "path": entry.path().to_string_lossy(),
                        "message": "Checking downloaded files"
                    }));
                }
            }
        }
    }
    if !watch.join(id).exists() && completed.as_ref().is_none_or(|save| !save.exists()) {
        return Err(ServiceError::DownloadNotPresent(
            "Blackhole did not return the tracked release.".into(),
        ));
    }
    Ok(json!({
        "state": "downloading",
        "progress": 0,
        "message": "Picked up from the blackhole watch folder; waiting for completed files"
    }))
}

pub fn submit_with_controls(
    config: &Value,
    release: &Value,
    job_id: i64,
    controls: &Value,
) -> ServiceResult<String> {
    let qb_category = controls
        .get("qbCategory")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("gather");
    let sab_category = controls
        .get("sabCategory")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("gather");
    let sab_priority = controls
        .get("sabPriority")
        .and_then(Value::as_i64)
        .unwrap_or(-100);
    let start_paused = controls
        .get("startPaused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let seed_ratio = controls
        .get("seedRatio")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let protocol = release
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("");
    if protocol == "torrent" {
        let Some(client) = torrent_client(config, controls) else {
            return Err(ServiceError::DownloadClientUnavailable(
                "Torrent clients (qBittorrent, Transmission, Deluge, rTorrent) are not connected. The selected release will be retried.".into(),
            ));
        };
        let url = release.get("url").and_then(Value::as_str).unwrap_or("");
        if !url.starts_with("magnet:") {
            return Err(ServiceError::Rejected(
                "Provider did not return a supported torrent link.".into(),
            ));
        }
        if client == "transmission" {
            let cfg = &config["download_clients"]["transmission"];
            let mut arguments = json!({
                "filename": url,
                "paused": start_paused,
            });
            let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
            if !save.is_empty() {
                arguments["download-dir"] = json!(save);
            }
            arguments["labels"] = json!(["stories-on-hand", format!("gather-{job_id}")]);
            let result = match transmission_call(cfg, "torrent-add", arguments.clone()) {
                Ok(value) => value,
                // Older Transmission builds reject unknown arguments such as
                // labels; retry once without cosmetic labels.
                Err(ServiceError::Rejected(_)) => {
                    arguments.as_object_mut().map(|map| map.remove("labels"));
                    transmission_call(cfg, "torrent-add", arguments)?
                }
                Err(error) => return Err(error),
            };
            let added = result
                .get("torrent-added")
                .or_else(|| result.get("torrent-duplicate"));
            let id = added
                .and_then(|row| row.get("id"))
                .and_then(Value::as_i64)
                .filter(|id| *id >= 0);
            let Some(id) = id else {
                return Err(ServiceError::SubmissionUncertain(
                    "Transmission did not confirm one job identity.".into(),
                ));
            };
            return Ok(format!("transmission:{id}"));
        }
        if client == "deluge" {
            let cfg = &config["download_clients"]["deluge"];
            let mut session = deluge_login(cfg)?;
            session.connect()?;
            let mut options = json!({
                "add_paused": start_paused,
                "label": format!("gather-{job_id}")
            });
            let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
            if !save.is_empty() {
                options["download_location"] = json!(save);
            }
            let added = session.rpc("core.add_torrent_magnet", json!([url, options]))?;
            let hash = added
                .as_str()
                .map(str::to_ascii_lowercase)
                .filter(|hash| hash_ok(hash))
                .ok_or_else(|| {
                    ServiceError::SubmissionUncertain(
                        "Deluge did not confirm one job identity.".into(),
                    )
                })?;
            return Ok(format!("deluge:{hash}"));
        }
        if client == "rtorrent" {
            let cfg = &config["download_clients"]["rtorrent"];
            let hash = magnet_info_hash(url)
                .ok_or_else(|| {
                    ServiceError::Rejected(
                        "rTorrent requires a magnet link with a supported info hash.".into(),
                    )
                })?
                .to_ascii_uppercase();
            let mut params = vec![json!(""), json!(url)];
            let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
            if !save.is_empty() {
                params.push(json!(format!(
                    "d.directory.set={}",
                    rtorrent_command_arg(save)
                )));
            }
            params.push(json!(format!(
                "d.custom1.set={}",
                rtorrent_command_arg(&format!("gather-{job_id}"))
            )));
            let method = if start_paused { "load.normal" } else { "load.start" };
            rtorrent_call(cfg, method, &params)?;
            return Ok(format!("rtorrent:{hash}"));
        }
        if client == "blackhole" {
            return blackhole_drop(config, release, job_id, "torrent");
        }
        let cfg = &config["download_clients"]["qbittorrent"];
        if !cfg
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.trim().is_empty())
        {
            return Err(ServiceError::DownloadClientUnavailable(
                "qBittorrent is not connected. The selected release will be retried.".into(),
            ));
        }
        let (a, base, cookie) = qb_login(cfg)?;
        let tag = format!("gather-{job_id}");
        let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
        // qBittorrent 4.x reads `paused`, 5.x reads `stopped`; sending both
        // keeps paused-start behaviour consistent across versions.
        let paused = if start_paused { "true" } else { "false" };
        let mut form: Vec<(String, String)> = vec![
            ("urls".into(), url.to_string()),
            ("category".into(), qb_category.to_string()),
            ("tags".into(), tag.clone()),
            ("savepath".into(), save.to_string()),
            ("autoTMM".into(), "false".to_string()),
            ("paused".into(), paused.to_string()),
            ("stopped".into(), paused.to_string()),
        ];
        if seed_ratio > 0.0 {
            form.push(("ratioLimit".into(), format!("{seed_ratio:.1}")));
        }
        let seed_time = controls.get("seedTime").and_then(Value::as_i64).unwrap_or(0);
        if seed_time > 0 {
            // qBittorrent expects the seeding time limit in minutes.
            form.push(("seedingTimeLimit".into(), (seed_time * 60).to_string()));
        }
        let pairs: Vec<(&str, &str)> = form
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let response = a
            .post(&format!("{base}/api/v2/torrents/add"))
            .set("Cookie", &cookie)
            .send_form(&pairs)
            .map_err(|_| {
                ServiceError::SubmissionUncertain("qBittorrent did not confirm submission.".into())
            })?;
        let status = response.status();
        let text = response.into_string().unwrap_or_default();
        if status != 200 {
            return Err(ServiceError::SubmissionUncertain(
                "qBittorrent did not confirm submission.".into(),
            ));
        }
        if text.trim() == "Fails." {
            return Err(ServiceError::Rejected(
                "qBittorrent did not accept this release.".into(),
            ));
        }
        return Ok(format!("qbittorrent:{tag}"));
    }
    if protocol == "usenet" {
        let Some(client) = usenet_client(config, controls) else {
            return Err(ServiceError::DownloadClientUnavailable(
                "SABnzbd, NZBGet and Blackhole are not connected. The selected release will be retried.".into(),
            ));
        };
        if client == "blackhole" {
            return blackhole_drop(config, release, job_id, "usenet");
        }
        if client == "nzbget" {
            let cfg = &config["download_clients"]["nzbget"];
            let name = format!("Stories on Hand-{job_id}");
            let release_url = release.get("url").and_then(Value::as_str).unwrap_or("");
            let priority = match sab_priority {
                -100 => -100,
                0 => 0,
                1 => 50,
                2 => 900,
                _ => 0,
            };
            let result = nzbget_rpc(
                cfg,
                "append",
                json!([
                    name,
                    release_url,
                    sab_category,
                    priority,
                    false,
                    false,
                    start_paused,
                    "",
                    0,
                    "SCORE"
                ]),
            )?;
            let id = result
                .as_i64()
                .or_else(|| result.as_str().and_then(|text| text.parse::<i64>().ok()))
                .filter(|id| *id > 0);
            let Some(id) = id else {
                return Err(ServiceError::SubmissionUncertain(
                    "NZBGet did not confirm one job identity.".into(),
                ));
            };
            return Ok(format!("nzbget:{id}"));
        }
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = cfg
            .get("url")
            .and_then(Value::as_str)
            .map(|v| v.trim_end_matches('/'))
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable(
                    "SABnzbd is not connected. The selected release will be retried.".into(),
                )
            })?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let name = format!("Stories on Hand-{job_id}");
        let release_url = release.get("url").and_then(Value::as_str).unwrap_or("");
        let request = agent(15)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "addurl")
            .query("name", release_url)
            .query("cat", sab_category)
            .query("priority", &sab_priority.to_string())
            .query("nzbname", &name)
            .call();
        let response = request.map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd could not be reached. The selected release will be retried.".into(),
            )
        })?;
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "SABnzbd returned HTTP {}. The selected release will be retried.",
                response.status()
            )));
        }
        let text = response.into_string().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd did not return a readable response. The selected release will be retried.".into(),
            )
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd returned an unexpected response. The selected release will be retried.".into(),
            )
        })?;
        if data.get("status").and_then(Value::as_bool) != Some(true) {
            return Err(ServiceError::Rejected(
                "SABnzbd did not accept this release.".into(),
            ));
        }
        let ids = data
            .get("nzo_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ServiceError::SubmissionUncertain(
                    "SABnzbd did not confirm one job identity.".into(),
                )
            })?;
        if ids.len() != 1 {
            return Err(ServiceError::SubmissionUncertain(
                "SABnzbd did not confirm one job identity.".into(),
            ));
        }
        let id = ids[0].as_str().unwrap_or("");
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ServiceError::SubmissionUncertain(
                "SABnzbd returned an invalid job identity.".into(),
            ));
        }
        if start_paused {
            // SABnzbd has no per-add paused flag; pause the queued job right
            // after the identity is confirmed.
            let pause = agent(10)
                .get(&format!("{url}/api"))
                .query("apikey", key)
                .query("output", "json")
                .query("mode", "queue")
                .query("name", "pause")
                .query("value", id)
                .call();
            match response_json(pause, "SABnzbd did not confirm the paused start.") {
                Ok(data) if data.get("status").and_then(Value::as_bool) == Some(true) => {}
                _ => {
                    return Err(ServiceError::SubmissionUncertain(
                        "SABnzbd accepted the job but did not confirm the paused start.".into(),
                    ));
                }
            }
        }
        return Ok(format!("sabnzbd:{id}"));
    }
    Err(ServiceError::Rejected(
        "This release protocol is unsupported.".into(),
    ))
}

fn sab_call(cfg: &Value, mode: &str, id: &str) -> ServiceResult<Value> {
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let request = agent(10)
        .get(&format!("{url}/api"))
        .query("apikey", key)
        .query("output", "json")
        .query("mode", mode)
        .query("nzo_ids", id)
        .query("limit", "20")
        .call();
    response_json(request, "SABnzbd could not confirm the job status.")
}

/// Remove a failed job owned by Stories on Hand from its download client.
/// Cleanup is best-effort at the runtime boundary so a client outage cannot
/// prevent the release from being blocklisted and retried.
pub fn cleanup(config: &Value, identity: &str) -> ServiceResult<()> {
    let (client, id) = identity
        .split_once(':')
        .ok_or_else(|| ServiceError::Rejected("Unknown download client.".into()))?;
    if client == "blackhole" {
        let cfg = &config["download_clients"]["blackhole"];
        if let Some(watch) = cfg.get("watch_dir").and_then(Value::as_str).filter(|v| !v.trim().is_empty()) {
            if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains('\0') || id.starts_with('.') {
                return Err(ServiceError::Rejected("Blackhole returned an invalid job identity.".into()));
            }
            let _ = std::fs::remove_file(std::path::Path::new(watch).join(id));
        }
        return Ok(());
    }
    if client == "nzbget" {
        let cfg = &config["download_clients"]["nzbget"];
        let id = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("NZBGet returned an invalid job identity.".into())
        })?;
        // Active groups and completed history entries are separate stores in
        // NZBGet; try the active queue first, then history.
        for command in ["GroupDelete", "HistoryDelete"] {
            if nzbget_editqueue(cfg, command, &[id]).is_ok() {
                return Ok(());
            }
        }
        return Ok(());
    }
    if client == "transmission" {
        let cfg = &config["download_clients"]["transmission"];
        let id = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("Transmission returned an invalid job identity.".into())
        })?;
        transmission_call(
            cfg,
            "torrent-remove",
            json!({"ids": [id], "delete-local-data": true}),
        )?;
        return Ok(());
    }
    if client == "deluge" {
        let cfg = &config["download_clients"]["deluge"];
        let hash = id.to_ascii_lowercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected(
                "Deluge returned an invalid job identity.".into(),
            ));
        }
        let mut session = deluge_login(cfg)?;
        session.connect()?;
        session.rpc("core.remove_torrent", json!([hash, true]))?;
        return Ok(());
    }
    if client == "rtorrent" {
        let cfg = &config["download_clients"]["rtorrent"];
        let hash = id.to_ascii_uppercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected(
                "rTorrent returned an invalid job identity.".into(),
            ));
        }
        // d.erase removes the session entry without deleting the downloaded
        // files; library cleanup handles owned files itself.
        rtorrent_call(cfg, "d.erase", &[json!(hash)])?;
        return Ok(());
    }
    if client == "sabnzbd" {
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        // Completed jobs move from queue to history; try both so post-import
        // cleanup and failed-download cleanup remove the entry wherever it is.
        let mut last_error = None;
        for mode in ["queue", "history"] {
            let response = agent(10)
                .get(&format!("{url}/api"))
                .query("apikey", key)
                .query("output", "json")
                .query("mode", mode)
                .query("name", "delete")
                .query("value", id)
                .query("del_files", "1")
                .call();
            match response_json(response, "SABnzbd could not remove the failed job.") {
                Ok(value) if value.get("status").and_then(Value::as_bool) != Some(false) => {
                    return Ok(());
                }
                Ok(_) => {
                    last_error = Some(ServiceError::Rejected(
                        "SABnzbd did not remove the job.".into(),
                    ));
                }
                Err(error) => last_error = Some(error),
            }
        }
        if let Some(error) = last_error {
            return Err(error);
        }
        return Ok(());
    }
    if client == "qbittorrent" {
        let cfg = &config["download_clients"]["qbittorrent"];
        let (agent, base, cookie) = qb_login(cfg)?;
        let rows = response_json(
            agent
                .get(&format!("{base}/api/v2/torrents/info"))
                .set("Cookie", &cookie)
                .query("tag", id)
                .call(),
            "qBittorrent could not locate the failed torrent.",
        )?;
        let hashes = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row.get("tags")
                    .and_then(Value::as_str)
                    .is_some_and(|tags| tags.split(',').any(|tag| tag.trim() == id))
            })
            .filter_map(|row| row.get("hash").and_then(Value::as_str))
            .filter(|hash| hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .collect::<Vec<_>>();
        if hashes.is_empty() {
            return Ok(());
        }
        agent
            .post(&format!("{base}/api/v2/torrents/delete"))
            .set("Cookie", &cookie)
            .send_form(&[("hashes", &hashes.join("|")), ("deleteFiles", "true")])
            .map_err(|_| {
                ServiceError::DownloadClientUnavailable(
                    "qBittorrent could not remove the failed torrent.".into(),
                )
            })?;
        return Ok(());
    }
    Ok(())
}

pub fn progress(config: &Value, identity: &str) -> ServiceResult<Value> {
    let (client, id) = identity
        .split_once(':')
        .ok_or_else(|| ServiceError::Rejected("Unknown download client.".into()))?;
    if client == "blackhole" {
        let cfg = &config["download_clients"]["blackhole"];
        return blackhole_progress(cfg, id);
    }
    if client == "nzbget" {
        let cfg = &config["download_clients"]["nzbget"];
        let id_num = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("NZBGet returned an invalid job identity.".into())
        })?;
        let groups = nzbget_rpc(cfg, "listgroups", json!([]))?;
        let group = groups
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get("NZBID").and_then(Value::as_i64) == Some(id_num))
            })
            .cloned();
        if let Some(slot) = group {
            let remaining = slot
                .get("RemainingSizeMB")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(0.0);
            let total = slot
                .get("FileSizeMB")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(remaining);
            let percent = if total > 0.0 {
                ((total - remaining) / total * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let status = slot
                .get("Status")
                .and_then(Value::as_str)
                .unwrap_or("DOWNLOADING");
            let paused = status.eq_ignore_ascii_case("PAUSED");
            return Ok(json!({
                "state": if paused { "downloading" } else { "downloading" },
                "progress": percent,
                "paused": paused,
                "message": if paused { "Paused in NZBGet" } else { "Downloading in NZBGet" }
            }));
        }
        let history = nzbget_rpc(cfg, "history", json!([]))?;
        let slot = history
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get("NZBID").and_then(Value::as_i64) == Some(id_num))
            })
            .cloned()
            .ok_or_else(|| {
                ServiceError::DownloadNotPresent(
                    "NZBGet returned neither a queued nor historical job.".into(),
                )
            })?;
        let status = slot
            .get("Status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        return Ok(match status.as_str() {
            "SUCCESS" | "SUCCESS/ALL" => json!({
                "state": "importing",
                "progress": 100,
                "path": slot.get("DestDir").or_else(|| slot.get("FinalDir")).cloned().unwrap_or(Value::Null),
                "message": "Checking downloaded files"
            }),
            "FAILURE" | "FAILURE/PAR" | "DELETED" => json!({
                "state": "failed",
                "progress": 0,
                "message": "Download failed. An admin can choose another release."
            }),
            _ => json!({
                "state": "downloading",
                "progress": 100,
                "message": "NZBGet is still processing the download."
            }),
        });
    }
    if client == "transmission" {
        let cfg = &config["download_clients"]["transmission"];
        let id_num = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("Transmission returned an invalid job identity.".into())
        })?;
        let result = transmission_call(
            cfg,
            "torrent-get",
            json!({
                "ids": [id_num],
                "fields": ["id","name","status","percentDone","totalSize","leftUntilDone","eta","error","errorString","downloadDir","labels"]
            }),
        )?;
        let rows = result
            .get("torrents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let slot = rows
            .iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(id_num))
            .cloned()
            .ok_or_else(|| {
                ServiceError::DownloadNotPresent(
                    "Transmission did not return the tracked torrent.".into(),
                )
            })?;
        let error = slot.get("error").and_then(Value::as_i64).unwrap_or(0);
        if error != 0 {
            return Ok(json!({
                "state": "blocked",
                "progress": (slot.get("percentDone").and_then(Value::as_f64).unwrap_or(0.0) * 100.0).round(),
                "message": "Transmission reports an error. Fix it in the client, then retry import."
            }));
        }
        let progress = slot
            .get("percentDone")
            .and_then(Value::as_f64)
            .filter(|value| (0.0..=1.0).contains(value))
            .ok_or_else(|| {
                ServiceError::Rejected("Transmission returned an invalid progress value.".into())
            })?;
        let status = slot.get("status").and_then(Value::as_i64).unwrap_or(0);
        let done = progress >= 1.0 && matches!(status, 0 | 5 | 6);
        if done {
            let dir = slot
                .get("downloadDir")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('/');
            let name = slot.get("name").and_then(Value::as_str).unwrap_or("");
            let path = if dir.is_empty() || name.is_empty() {
                Value::Null
            } else {
                json!(format!("{dir}/{name}"))
            };
            return Ok(json!({
                "state": "importing",
                "progress": 100,
                "path": path,
                "message": "Checking downloaded files"
            }));
        }
        return Ok(json!({
            "state": "downloading",
            "progress": (progress * 100.0).round(),
            "eta_seconds": slot.get("eta").and_then(Value::as_i64).filter(|v| *v > 0 && *v < 8_640_000).map(Value::from).unwrap_or(Value::Null),
            "message": "Downloading in Transmission"
        }));
    }
    if client == "deluge" {
        let cfg = &config["download_clients"]["deluge"];
        let hash = id.to_ascii_lowercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected(
                "Deluge returned an invalid job identity.".into(),
            ));
        }
        let mut session = deluge_login(cfg)?;
        session.connect()?;
        let fields = json!([
            "hash", "name", "state", "progress", "total_size", "total_wanted", "eta",
            "download_location", "message"
        ]);
        let result = session.rpc("web.update_ui", json!([fields, {}]))?;
        let row = result
            .get("torrents")
            .and_then(Value::as_object)
            .and_then(|torrents| {
                torrents
                    .get(&hash)
                    .or_else(|| torrents.iter().find(|(key, _)| key.eq_ignore_ascii_case(&hash)).map(|(_, value)| value))
            })
            .cloned()
            .ok_or_else(|| {
                ServiceError::DownloadNotPresent(
                    "Deluge did not return the tracked torrent.".into(),
                )
            })?;
        let state_raw = row
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("Downloading")
            .to_ascii_lowercase();
        if state_raw.contains("err") {
            return Ok(json!({
                "state": "blocked",
                "progress": 0,
                "message": "Deluge reports an error. Fix it in the client, then retry import."
            }));
        }
        let progress = row
            .get("progress")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0)
            .round();
        if progress >= 100.0 && (state_raw.contains("seed") || state_raw.contains("finish")) {
            let dir = row
                .get("download_location")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('/');
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            let path = if dir.is_empty() || name.is_empty() {
                Value::Null
            } else {
                json!(format!("{dir}/{name}"))
            };
            return Ok(json!({
                "state": "importing",
                "progress": 100,
                "path": path,
                "message": "Checking downloaded files"
            }));
        }
        return Ok(json!({
            "state": "downloading",
            "progress": progress,
            "eta_seconds": row.get("eta").and_then(Value::as_i64).filter(|v| *v > 0 && *v < 8_640_000).map(Value::from).unwrap_or(Value::Null),
            "message": "Downloading in Deluge"
        }));
    }
    if client == "rtorrent" {
        let cfg = &config["download_clients"]["rtorrent"];
        let hash = id.to_ascii_uppercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected(
                "rTorrent returned an invalid job identity.".into(),
            ));
        }
        let name = rtorrent_text(cfg, "d.name", &hash).map_err(|error| match error {
            ServiceError::Rejected(_) => ServiceError::DownloadNotPresent(
                "rTorrent did not return the tracked torrent.".into(),
            ),
            other => other,
        })?;
        let complete = rtorrent_number(cfg, "d.complete", &hash)? != 0;
        let size = rtorrent_number(cfg, "d.size_bytes", &hash)?.max(0);
        let left = rtorrent_number(cfg, "d.left_bytes", &hash)?.max(0);
        let state = rtorrent_number(cfg, "d.state", &hash)?;
        let dir = rtorrent_text(cfg, "d.directory", &hash)?;
        if complete && left == 0 {
            let path = if dir.is_empty() || name.is_empty() {
                Value::Null
            } else {
                json!(format!("{}/{}", dir.trim_end_matches('/'), name))
            };
            return Ok(json!({
                "state": "importing",
                "progress": 100,
                "path": path,
                "message": "Checking downloaded files"
            }));
        }
        let progress = if size > 0 {
            (((size - left) as f64 / size as f64) * 100.0).clamp(0.0, 100.0).round()
        } else {
            0.0
        };
        return Ok(json!({
            "state": "downloading",
            "progress": progress,
            "eta_seconds": Value::Null,
            "message": if state == 0 { "Paused in rTorrent" } else { "Downloading in rTorrent" }
        }));
    }
    if client == "sabnzbd" {
        let cfg = &config["download_clients"]["sabnzbd"];
        let queue = sab_call(cfg, "queue", id)?;
        if let Some(slot) = services::sab_job(&queue, "queue", id)? {
            let value = slot
                .get("percentage")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str()?.trim_end_matches('%').parse().ok())
                })
                .filter(|v| (0.0..=100.0).contains(v))
                .ok_or_else(|| {
                    ServiceError::Rejected("SABnzbd returned an invalid progress value.".into())
                })?;
            return Ok(
                json!({"state":"downloading","progress":value,"message":"Downloading in SABnzbd"}),
            );
        }
        let history = sab_call(cfg, "history", id)?;
        let Some(slot) = services::sab_job(&history, "history", id)? else {
            return Err(ServiceError::DownloadNotPresent(
                "SABnzbd returned neither a queued nor historical job.".into(),
            ));
        };
        return Ok(match slot.get("status").and_then(Value::as_str) {
            Some("Completed") => {
                json!({"state":"importing","progress":100,"path":slot.get("storage").cloned().unwrap_or(Value::Null),"message":"Checking downloaded files"})
            }
            Some("Failed") => {
                json!({"state":"failed","progress":0,"message":"Download failed. An admin can choose another release."})
            }
            _ => {
                json!({"state":"downloading","progress":100,"message":"SABnzbd is still processing the download."})
            }
        });
    }
    if client == "qbittorrent" || client == "qbittorrent-shared" {
        let cfg = &config["download_clients"]["qbittorrent"];
        let (a, base, cookie) = qb_login(cfg)?;
        let key = if client == "qbittorrent-shared" {
            "hashes"
        } else {
            "tag"
        };
        let rows = response_json(
            a.get(&format!("{base}/api/v2/torrents/info"))
                .set("Cookie", &cookie)
                .query(key, id)
                .call(),
            "qBittorrent could not confirm the torrent status.",
        )?;
        return services::qb_progress(client, id, &rows);
    }
    Err(ServiceError::Rejected("Unknown download client.".into()))
}

fn sab_identity_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn client_configured(cfg: Option<&Value>) -> bool {
    cfg.and_then(|c| c.get("url"))
        .and_then(Value::as_str)
        .is_some_and(|v| !v.trim().is_empty())
}

fn sab_owned_queue(cfg: &Value, account: &[&str]) -> ServiceResult<Vec<Value>> {
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let data = response_json(
        agent(10)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "queue")
            .query("limit", "200")
            .call(),
        "SABnzbd queue could not be read.",
    )?;
    let slots = data
        .pointer("/queue/slots")
        .and_then(Value::as_array)
        .ok_or_else(|| ServiceError::Rejected("SABnzbd returned an invalid queue.".into()))?;
    let mut out = Vec::new();
    for slot in slots {
        let name = slot.get("filename").and_then(Value::as_str).unwrap_or("");
        let id = slot.get("nzo_id").and_then(Value::as_str).unwrap_or("");
        // Only the jobs this app submitted (names are prefixed at submission).
        if !account.iter().any(|prefix| name.starts_with(prefix)) || !sab_identity_ok(id) {
            continue;
        }
        let number = |key: &str| -> f64 {
            slot.get(key)
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<f64>().ok())
                .or_else(|| slot.get(key).and_then(Value::as_f64))
                .unwrap_or(0.0)
        };
        out.push(json!({
            "client": "sabnzbd",
            "id": id,
            "name": name,
            "status": slot.get("status").cloned().unwrap_or(Value::Null),
            "progress": number("percentage"),
            "sizeBytes": (number("mb").max(0.0) * 1_048_576.0).round() as i64,
            "remainingBytes": (number("mbleft").max(0.0) * 1_048_576.0).round() as i64,
            "eta": slot.get("timeleft").cloned().unwrap_or(Value::Null),
            "category": slot.get("category").cloned().unwrap_or(Value::Null),
            "priority": slot.get("priority").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn qb_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let (agent, base, cookie) = qb_login(cfg)?;
    let rows = response_json(
        agent
            .get(&format!("{base}/api/v2/torrents/info"))
            .set("Cookie", &cookie)
            .call(),
        "qBittorrent queue could not be read.",
    )?;
    let mut out = Vec::new();
    let torrents = rows.as_array().ok_or_else(|| {
        ServiceError::Rejected("qBittorrent returned an invalid queue.".into())
    })?;
    for row in torrents {
        let hash = row.get("hash").and_then(Value::as_str).unwrap_or("");
        let tags = row.get("tags").and_then(Value::as_str).unwrap_or("");
        let owned = hash.len() == 40
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && tags.split(',').any(|tag| {
                tag.trim()
                    .strip_prefix("gather-")
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            });
        if !owned {
            continue;
        }
        out.push(json!({
            "client": "qbittorrent",
            "id": hash.to_ascii_lowercase(),
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "status": row.get("state").cloned().unwrap_or(Value::Null),
            "progress": (row.get("progress").and_then(Value::as_f64).unwrap_or(0.0) * 100.0).round(),
            "sizeBytes": row.get("size").cloned().unwrap_or(json!(0)),
            "remainingBytes": row.get("amount_left").cloned().unwrap_or(json!(0)),
            "eta": row.get("eta").cloned().unwrap_or(Value::Null),
            "category": row.get("category").cloned().unwrap_or(Value::Null),
            "tags": row.get("tags").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn nzbget_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let groups = nzbget_rpc(cfg, "listgroups", json!([]))?;
    let rows = groups
        .as_array()
        .cloned()
        .ok_or_else(|| ServiceError::Rejected("NZBGet queue could not be read.".into()))?;
    let mut out = Vec::new();
    for slot in rows {
        let name = slot.get("NZBName").and_then(Value::as_str).unwrap_or("");
        let id = slot
            .get("NZBID")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0);
        if !name.starts_with("Stories on Hand-") {
            continue;
        }
        let Some(id) = id else { continue };
        let remaining = slot
            .get("RemainingSizeMB")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);
        let total = slot
            .get("FileSizeMB")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(remaining);
        let progress = if total > 0.0 {
            ((total - remaining) / total * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        out.push(json!({
            "client": "nzbget",
            "id": id.to_string(),
            "name": name,
            "status": slot.get("Status").cloned().unwrap_or(Value::Null),
            "progress": progress.round(),
            "sizeBytes": (total * 1_048_576.0).round() as i64,
            "remainingBytes": (remaining * 1_048_576.0).round() as i64,
            "eta": slot.get("RemainingTimeSec").or_else(|| slot.get("TimeLeftSec")).cloned().unwrap_or(Value::Null),
            "category": slot.get("Category").cloned().unwrap_or(Value::Null),
            "priority": slot.get("Priority").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn transmission_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
    let result = transmission_call(
        cfg,
        "torrent-get",
        json!({
            "fields": ["id","hashString","name","status","percentDone","totalSize","leftUntilDone","eta","downloadDir","labels"]
        }),
    )?;
    let rows = result
        .get("torrents")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| ServiceError::Rejected("Transmission queue could not be read.".into()))?;
    let mut out = Vec::new();
    for row in rows {
        let labels = row
            .get("labels")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let labeled = labels.iter().filter_map(Value::as_str).any(|label| {
            label
                .strip_prefix("gather-")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        });
        let dir = row.get("downloadDir").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
        let owned = labeled || (!save.is_empty() && dir == save);
        if !owned {
            continue;
        }
        let Some(id) = row.get("id").and_then(Value::as_i64).filter(|id| *id >= 0) else {
            continue;
        };
        let status = match row.get("status").and_then(Value::as_i64).unwrap_or(0) {
            0 => "stopped",
            1 | 2 => "checking",
            3 | 4 => "downloading",
            5 | 6 => "seeding",
            _ => "unknown",
        };
        out.push(json!({
            "client": "transmission",
            "id": id.to_string(),
            "hash": row.get("hashString").cloned().unwrap_or(Value::Null),
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "status": status,
            "progress": ((row.get("percentDone").and_then(Value::as_f64).unwrap_or(0.0)) * 100.0).round(),
            "sizeBytes": row.get("totalSize").cloned().unwrap_or(json!(0)),
            "remainingBytes": row.get("leftUntilDone").cloned().unwrap_or(json!(0)),
            "eta": row.get("eta").cloned().unwrap_or(Value::Null),
            "category": row.get("downloadDir").cloned().unwrap_or(Value::Null),
            "labels": json!(labels)
        }));
    }
    Ok(out)
}

/// List the jobs this app owns in the connected download clients. Each client
/// reports its own availability so one outage does not hide the other queue.
pub fn queue(config: &Value) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut clients = serde_json::Map::new();
    let sab = config.pointer("/download_clients/sabnzbd");
    if client_configured(sab) {
        match sab_owned_queue(sab.unwrap(), &["Stories on Hand-"]) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("sabnzbd".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("sabnzbd".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("sabnzbd".into(), json!({"ok": false, "message": "SABnzbd is not connected."}));
    }
    let qb = config.pointer("/download_clients/qbittorrent");
    if client_configured(qb) {
        match qb_owned_queue(qb.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("qbittorrent".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("qbittorrent".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("qbittorrent".into(), json!({"ok": false, "message": "qBittorrent is not connected."}));
    }
    let nzbget = config.pointer("/download_clients/nzbget");
    if client_configured(nzbget) {
        match nzbget_owned_queue(nzbget.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("nzbget".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("nzbget".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("nzbget".into(), json!({"ok": false, "message": "NZBGet is not connected."}));
    }
    let transmission = config.pointer("/download_clients/transmission");
    if client_configured(transmission) {
        match transmission_owned_queue(transmission.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("transmission".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("transmission".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("transmission".into(), json!({"ok": false, "message": "Transmission is not connected."}));
    }
    let deluge = config.pointer("/download_clients/deluge");
    if client_configured(deluge) {
        match deluge_owned_queue(deluge.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("deluge".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("deluge".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("deluge".into(), json!({"ok": false, "message": "Deluge is not connected."}));
    }
    let rtorrent = config.pointer("/download_clients/rtorrent");
    if client_configured(rtorrent) {
        match rtorrent_owned_queue(rtorrent.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("rtorrent".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("rtorrent".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("rtorrent".into(), json!({"ok": false, "message": "rTorrent is not connected."}));
    }
    let blackhole = config.pointer("/download_clients/blackhole");
    if client_configured_key(config, "blackhole") {
        let watch = blackhole.and_then(|cfg| cfg.get("watch_dir")).and_then(Value::as_str);
        let mut rows = Vec::new();
        if let Some(dir) = watch {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if entry.path().is_file() && name.starts_with("Stories on Hand-") {
                        rows.push(json!({
                            "client": "blackhole",
                            "id": name,
                            "name": name,
                            "status": "downloading",
                            "progress": 0,
                            "sizeBytes": 0,
                        }));
                    }
                }
            }
        }
        items.extend(rows);
        clients.insert("blackhole".into(), json!({"ok": true}));
    } else {
        clients.insert("blackhole".into(), json!({"ok": false, "message": "Blackhole is not connected."}));
    }
    json!({"items": items, "clients": clients})
}

/// Pause, resume or remove one owned queue item in its download client.
pub fn queue_action(
    config: &Value,
    client: &str,
    id: &str,
    action: &str,
) -> ServiceResult<()> {
    if !["pause", "resume", "remove"].contains(&action) {
        return Err(ServiceError::Rejected("Unknown queue action.".into()));
    }
    if client == "blackhole" {
        if action == "remove" {
            let cfg = config
                .pointer("/download_clients/blackhole")
                .ok_or_else(|| {
                    ServiceError::DownloadClientUnavailable("Blackhole is not connected.".into())
                })?;
            if let Some(watch) = cfg.get("watch_dir").and_then(Value::as_str).filter(|v| !v.trim().is_empty()) {
                if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains('\0') || id.starts_with('.') {
                    return Err(ServiceError::Rejected("Unknown download job.".into()));
                }
                let _ = std::fs::remove_file(std::path::Path::new(watch).join(id));
            }
            return Ok(());
        }
        return Err(ServiceError::Rejected(
            "Blackhole watch files cannot be paused or resumed.".into(),
        ));
    }
    if client == "nzbget" {
        let cfg = config
            .pointer("/download_clients/nzbget")
            .filter(|_| client_configured_key(config, "nzbget"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("NZBGet is not connected.".into())
            })?;
        let id_num = id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| ServiceError::Rejected("Unknown download job.".into()))?;
        let command = match action {
            "pause" => "GroupPause",
            "resume" => "GroupResume",
            _ => "GroupDelete",
        };
        if nzbget_editqueue(cfg, command, &[id_num]).is_ok() {
            return Ok(());
        }
        if action == "remove" {
            nzbget_editqueue(cfg, "HistoryDelete", &[id_num])?;
            return Ok(());
        }
        return Err(ServiceError::Rejected(
            "NZBGet did not accept the queue change.".into(),
        ));
    }
    if client == "transmission" {
        let cfg = config
            .pointer("/download_clients/transmission")
            .filter(|_| client_configured_key(config, "transmission"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("Transmission is not connected.".into())
            })?;
        let id_num = id
            .parse::<i64>()
            .ok()
            .filter(|id| *id >= 0)
            .ok_or_else(|| ServiceError::Rejected("Unknown download job.".into()))?;
        let (method, arguments) = match action {
            "pause" => ("torrent-stop", json!({"ids": [id_num]})),
            "resume" => ("torrent-start", json!({"ids": [id_num]})),
            _ => (
                "torrent-remove",
                json!({"ids": [id_num], "delete-local-data": true}),
            ),
        };
        transmission_call(cfg, method, arguments)?;
        return Ok(());
    }
    if client == "deluge" {
        let cfg = config
            .pointer("/download_clients/deluge")
            .filter(|_| client_configured_key(config, "deluge"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("Deluge is not connected.".into())
            })?;
        let hash = id.to_ascii_lowercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let mut session = deluge_login(cfg)?;
        session.connect()?;
        match action {
            "pause" => session.rpc("core.pause_torrent", json!([[hash]]))?,
            "resume" => session.rpc("core.resume_torrent", json!([[hash]]))?,
            _ => session.rpc("core.remove_torrent", json!([hash, true]))?,
        };
        return Ok(());
    }
    if client == "rtorrent" {
        let cfg = config
            .pointer("/download_clients/rtorrent")
            .filter(|_| client_configured_key(config, "rtorrent"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("rTorrent is not connected.".into())
            })?;
        let hash = id.to_ascii_uppercase();
        if !hash_ok(&hash) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let method = match action {
            "pause" => "d.stop",
            "resume" => "d.start",
            _ => "d.erase",
        };
        rtorrent_call(cfg, method, &[json!(hash)])?;
        return Ok(());
    }
    if client == "sabnzbd" {
        let cfg = config
            .pointer("/download_clients/sabnzbd")
            .filter(|_| client_configured(config.pointer("/download_clients/sabnzbd")))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("SABnzbd is not connected.".into())
            })?;
        if !sab_identity_ok(id) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let mode = match action {
            "pause" => "pause",
            "resume" => "resume",
            _ => "delete",
        };
        let mut request = agent(10)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "queue")
            .query("name", mode)
            .query("value", id);
        if action == "remove" {
            request = request.query("del_files", "1");
        }
        let data = response_json(
            request.call(),
            "SABnzbd did not accept the queue change.",
        )?;
        if data.get("status").and_then(Value::as_bool) != Some(true) {
            return Err(ServiceError::Rejected(
                "SABnzbd did not accept the queue change.".into(),
            ));
        }
        return Ok(());
    }
    if client == "qbittorrent" {
        let cfg = config
            .pointer("/download_clients/qbittorrent")
            .filter(|_| client_configured(config.pointer("/download_clients/qbittorrent")))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("qBittorrent is not connected.".into())
            })?;
        let hash = id.to_ascii_lowercase();
        if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let (agent, base, cookie) = qb_login(cfg)?;
        let post = |path: &str, form: &[(&str, &str)]| -> bool {
            agent
                .post(&format!("{base}/api/v2/torrents/{path}"))
                .set("Cookie", &cookie)
                .send_form(form)
                .map(|response| response.status() == 200)
                .unwrap_or(false)
        };
        let ok = match action {
            "pause" => {
                post("stop", &[("hashes", &hash)]) || post("pause", &[("hashes", &hash)])
            }
            "resume" => {
                post("start", &[("hashes", &hash)]) || post("resume", &[("hashes", &hash)])
            }
            _ => post("delete", &[("hashes", &hash), ("deleteFiles", "true")]),
        };
        if !ok {
            return Err(ServiceError::Rejected(
                "qBittorrent did not accept the queue change.".into(),
            ));
        }
        return Ok(());
    }
    Err(ServiceError::Rejected("Unknown download client.".into()))
}

#[cfg(test)]
mod control_tests {
    use super::*;

    #[test]
    fn download_controls_validate_and_default() {
        assert_eq!(
            validate_controls(&json!({"sabCategory": "Movies", "sabPriority": 1, "qbCategory": "torrents-4k"})).unwrap(),
            json!({
                "sabCategory": "Movies",
                "sabPriority": 1,
                "qbCategory": "torrents-4k",
                "startPaused": false,
                "removeCompleted": false,
                "seedRatio": 0.0,
                "seedTime": 0,
                "preferredProtocol": "",
                "usenetClient": "",
                "torrentClient": "",
                "usenetClientOrder": ["sabnzbd", "nzbget"],
                "torrentClientOrder": ["qbittorrent", "transmission", "deluge", "rtorrent"]
            })
        );
        assert_eq!(validate_controls(&json!({})).unwrap(), default_controls());
        assert!(validate_controls(&json!({"usenetClient": "transmission"})).is_err());
        assert!(validate_controls(&json!({"torrentClient": "nzbget"})).is_err());
        assert!(validate_controls(&json!({"torrentClientOrder": ["qbit"]})).is_err());
        assert!(validate_controls(&json!({"torrentClientOrder": ["deluge", "deluge"]})).is_err());
        assert!(validate_controls(&json!({"usenetClientOrder": "nzbget"})).is_err());
        assert_eq!(
            validate_controls(&json!({"usenetClientOrder": ["nzbget", "sabnzbd"]})).unwrap()
                ["usenetClientOrder"],
            json!(["nzbget", "sabnzbd"])
        );
        assert_eq!(
            validate_controls(&json!({"usenetClient": "nzbget", "torrentClient": "transmission"})).unwrap()
                ["torrentClient"],
            json!("transmission")
        );
        assert!(validate_controls(&json!({"sabCategory": ""})).is_err());
        assert!(validate_controls(&json!({"qbCategory": "a/b"})).is_err());
        assert!(validate_controls(&json!({"sabPriority": -1})).is_err());
        assert!(validate_controls(&json!({"sabPriority": 5})).is_err());
        assert!(validate_controls(&json!({"preferredProtocol": "ftp"})).is_err());
        assert!(validate_controls(&json!({"seedRatio": -1})).is_err());
        assert!(validate_controls(&json!({"seedRatio": 101})).is_err());
        assert!(validate_controls(&json!({"seedRatio": "x"})).is_err());
        let custom = validate_controls(&json!({
            "startPaused": true,
            "removeCompleted": true,
            "seedRatio": 1.56,
            "preferredProtocol": "torrent"
        }))
        .unwrap();
        assert_eq!(custom["startPaused"], json!(true));
        assert_eq!(custom["removeCompleted"], json!(true));
        assert_eq!(custom["seedRatio"], json!(1.6));
        assert_eq!(custom["preferredProtocol"], json!("torrent"));
    }

    #[test]
    fn download_controls_read_from_settings_with_fallback() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        assert_eq!(download_controls(&conn), default_controls());
        conn.execute(
            "INSERT INTO engine_setting VALUES('download-controls', ?)",
            [json!({"sabCategory": "shows", "sabPriority": 0, "qbCategory": "shows"}).to_string()],
        )
        .unwrap();
        assert_eq!(
            download_controls(&conn),
            json!({
                "sabCategory": "shows",
                "sabPriority": 0,
                "qbCategory": "shows",
                "startPaused": false,
                "removeCompleted": false,
                "seedRatio": 0.0,
                "seedTime": 0,
                "preferredProtocol": "",
                "usenetClient": "",
                "torrentClient": "",
                "usenetClientOrder": ["sabnzbd", "nzbget"],
                "torrentClientOrder": ["qbittorrent", "transmission", "deluge", "rtorrent"]
            })
        );
        conn.execute("UPDATE engine_setting SET value='{\"sabCategory\":\"bad/cat\"}' WHERE key='download-controls'", []).unwrap();
        // Corrupt or invalid stored settings fall back to safe defaults.
        assert_eq!(download_controls(&conn), default_controls());
    }

    #[test]
    fn same_protocol_client_priority_order_is_honoured() {
        let config = json!({
            "download_clients": {
                "sabnzbd": {"url": "http://sab.test"},
                "nzbget": {"url": "http://nzbget.test"},
                "qbittorrent": {"url": "http://qb.test"},
                "transmission": {"url": "http://tr.test"},
                "deluge": {"url": "http://deluge.test"}
            }
        });
        // Built-in order wins when no explicit client/order is configured.
        assert_eq!(
            usenet_clients(&config, &default_controls()),
            vec!["sabnzbd", "nzbget"]
        );
        assert_eq!(
            torrent_clients(&config, &default_controls()),
            vec!["qbittorrent", "transmission", "deluge"]
        );
        let ordered = validate_controls(&json!({
            "usenetClientOrder": ["nzbget", "sabnzbd"],
            "torrentClientOrder": ["deluge", "transmission", "qbittorrent"]
        }))
        .unwrap();
        assert_eq!(usenet_client(&config, &ordered), Some("nzbget"));
        assert_eq!(usenet_clients(&config, &ordered), vec!["nzbget", "sabnzbd"]);
        assert_eq!(torrent_client(&config, &ordered), Some("deluge"));
        assert_eq!(
            torrent_clients(&config, &ordered),
            vec!["deluge", "transmission", "qbittorrent"]
        );
        // An explicit single-client selection still outranks the order list,
        // and disconnected clients are skipped rather than chosen.
        let explicit = validate_controls(&json!({
            "torrentClient": "transmission",
            "torrentClientOrder": ["deluge", "qbittorrent"]
        }))
        .unwrap();
        assert_eq!(torrent_client(&config, &explicit), Some("transmission"));
        let missing = json!({"download_clients": {"deluge": {"url": "http://deluge.test"}}});
        assert_eq!(
            torrent_client(&missing, &ordered),
            Some("deluge")
        );
        assert_eq!(torrent_client(&missing, &explicit), Some("deluge"));
        let none = json!({"download_clients": {}});
        assert_eq!(usenet_client(&none, &ordered), None);
        assert_eq!(torrent_clients(&none, &ordered), Vec::<&str>::new());
    }

    #[test]
    fn qbittorrent_submission_honours_paused_and_seed_ratio() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut captured = String::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let head = &text[..pos];
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                if text.contains("/api/v2/auth/login") {
                    write!(stream, "HTTP/1.1 200 OK\r\nSet-Cookie: SID=abc; Path=/\r\nContent-Length: 3\r\nConnection: close\r\n\r\nOk.").unwrap();
                } else {
                    captured = text;
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nOk.").unwrap();
                }
            }
            captured
        });
        let config = json!({"download_clients":{"qbittorrent":{"url":format!("http://{address}"),"username":"u","password":"p"}}});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:abcdef","title":"Book"});
        let controls = validate_controls(&json!({"startPaused":true,"seedRatio":2.5})).unwrap();
        let identity = submit_with_controls(&config, &release, 9, &controls).unwrap();
        assert_eq!(identity, "qbittorrent:gather-9");
        let captured = server.join().unwrap();
        assert!(captured.contains("paused=true"), "{captured}");
        assert!(captured.contains("stopped=true"), "{captured}");
        assert!(captured.contains("ratioLimit=2.5"), "{captured}");
        assert!(captured.contains("category=gather"), "{captured}");
    }

    #[test]
    fn sabnzbd_submission_pauses_queued_job_when_requested() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                requests.push(text.clone());
                let body = if text.contains("mode=addurl") {
                    r#"{"status":true,"nzo_ids":["SAB123"]}"#
                } else {
                    r#"{"status":true}"#
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
            requests
        });
        let config = json!({"download_clients":{"sabnzbd":{"url":format!("http://{address}"),"api_key":"k"}}});
        let release = json!({"protocol":"usenet","url":"https://example.test/file.nzb","title":"Book"});
        let controls = validate_controls(&json!({"startPaused":true})).unwrap();
        let identity = submit_with_controls(&config, &release, 9, &controls).unwrap();
        assert_eq!(identity, "sabnzbd:SAB123");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("mode=addurl"));
        assert!(requests[1].contains("mode=queue"));
        assert!(requests[1].contains("name=pause"));
        assert!(requests[1].contains("value=SAB123"));
    }

    #[test]
    fn typed_id_and_category_parameters_are_validated() {
        assert_eq!(
            typed_query_param("tmdbId", "603").unwrap(),
            Some(("tmdbid".into(), "603".into()))
        );
        assert_eq!(
            typed_query_param("imdb", "tt0133093").unwrap(),
            Some(("imdbid".into(), "tt0133093".into()))
        );
        assert_eq!(
            typed_query_param("isbn", "978-0-441-01359-3").unwrap(),
            Some(("isbn".into(), "9780441013593".into()))
        );
        assert_eq!(
            typed_query_param("goodreads", "123").unwrap(),
            Some(("goodreadsid".into(), "123".into()))
        );
        assert!(typed_query_param("bogus", "1").is_err());
        assert!(typed_query_param("tmdb", "abc").is_err());
        assert_eq!(parse_categories("2000, 5030 2000").unwrap(), vec![2000, 5030]);
        assert!(parse_categories("0").is_err());
        assert!(parse_categories("abc").is_err());
    }

    #[test]
    fn nzbget_submission_uses_selected_client_and_priority() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(pos) = text.find("\r\n\r\n") {
                    let length = text[..pos]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            let body = r#"{"jsonrpc":"2.0","id":1,"result":42}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            text
        });
        let config = json!({"download_clients":{
            "sabnzbd":{"url":"http://127.0.0.1:9","api_key":"k"},
            "nzbget":{"url":format!("http://{address}"),"username":"nzb","password":"pw","save_path":"/data/downloads/gather"}
        }});
        let release = json!({"protocol":"usenet","url":"https://example.test/file.nzb","title":"Book"});
        let controls = validate_controls(&json!({
            "sabCategory":"books","sabPriority":2,"startPaused":true,"usenetClient":"nzbget"
        })).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, "nzbget:42");
        let captured = server.join().unwrap();
        assert!(captured.contains("\"method\":\"append\""), "{captured}");
        assert!(captured.contains("Stories on Hand-7"), "{captured}");
        assert!(captured.contains("\"books\""), "{captured}");
        assert!(captured.contains("900"), "{captured}");
        assert!(captured.contains("true"), "{captured}");
        assert!(captured.contains("Authorization: Basic"), "{captured}");
        assert_eq!(usenet_client(&config, &controls), Some("nzbget"));
        assert_eq!(usenet_client(&config, &validate_controls(&json!({})).unwrap()), Some("sabnzbd"));
    }

    #[test]
    fn transmission_submission_handles_session_handshake_and_labels() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let length = text[..pos]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                captured.push(text);
                if index == 0 {
                    write!(stream, "HTTP/1.1 409 Conflict\r\nX-Transmission-Session-Id: sess-1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    let body = r#"{"result":"success","arguments":{"torrent-added":{"id":5,"hashString":"abc","name":"Book"}}}"#;
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                }
            }
            captured
        });
        let config = json!({"download_clients":{
            "qbittorrent":{"url":"http://127.0.0.1:9","username":"u","password":"p"},
            "transmission":{"url":format!("http://{address}"),"username":"u","password":"p","save_path":"/data/downloads/gather"}
        }});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:abcdef","title":"Book"});
        let controls = validate_controls(&json!({
            "startPaused":true,"seedRatio":1.0,"torrentClient":"transmission"
        })).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, "transmission:5");
        let captured = server.join().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured[0].contains("\"method\":\"torrent-add\""), "{}", captured[0]);
        assert!(captured[1].contains("X-Transmission-Session-Id: sess-1"), "{}", captured[1]);
        assert!(captured[1].contains("\"paused\":true"), "{}", captured[1]);
        assert!(captured[1].contains("gather-7"), "{}", captured[1]);
        assert!(captured[1].contains("/data/downloads/gather"), "{}", captured[1]);
        assert_eq!(torrent_client(&config, &controls), Some("transmission"));
        assert_eq!(torrent_client(&config, &validate_controls(&json!({})).unwrap()), Some("qbittorrent"));
    }

    #[test]
    fn queue_reports_unconfigured_clients_without_network() {
        let result = queue(&json!({}));
        assert_eq!(result["items"], json!([]));
        assert_eq!(result["clients"]["sabnzbd"]["ok"], json!(false));
        assert_eq!(result["clients"]["nzbget"]["ok"], json!(false));
        assert_eq!(result["clients"]["qbittorrent"]["ok"], json!(false));
        assert_eq!(result["clients"]["transmission"]["ok"], json!(false));
        assert!(queue_action(&json!({}), "sabnzbd", "abc", "pause").is_err());
        let config = json!({"download_clients": {"sabnzbd": {"url": "http://127.0.0.1:9", "api_key": "k"}}});
        assert!(queue_action(&config, "sabnzbd", "bad id/with space", "pause").is_err());
        assert!(queue_action(&config, "sabnzbd", "abc", "explode").is_err());
        assert!(queue_action(&config, "nope", "abc", "pause").is_err());
    }

    #[test]
    fn magnet_info_hash_accepts_hex_and_base32() {
        assert_eq!(
            magnet_info_hash("magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&dn=Book"),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into())
        );
        // 32 base32 characters decoding to 20 bytes, all zero bits.
        assert_eq!(
            magnet_info_hash("magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            Some("0000000000000000000000000000000000000000".into())
        );
        assert!(magnet_info_hash("magnet:?xt=urn:btih:not-a-hash").is_none());
    }

    #[test]
    fn deluge_submission_logs_in_connects_and_adds_magnet() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let hash = "b".repeat(40);
        let server_hash = hash.clone();
        let server = std::thread::spawn(move || {
            let mut methods = Vec::new();
            let mut captured = Vec::new();
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let length = text[..pos].lines().find_map(|line| {
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        }).unwrap_or(0);
                        if buf.len() >= pos + 4 + length { break; }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let method = payload["method"].as_str().unwrap_or("").to_string();
                let result = match method.as_str() {
                    "auth.login" => json!(true),
                    "web.get_hosts" => json!([["host-id", "localhost", 58846, "Online"]]),
                    "web.connected" => json!(false),
                    "web.connect" => json!(null),
                    _ => json!(server_hash.clone()),
                };
                let (headers, body) = if method == "auth.login" {
                    ("Set-Cookie: _session_id=session-abc; Path=/\r\n", json!({"result": result, "error": null, "id": 1}).to_string())
                } else {
                    ("", json!({"result": result, "error": null, "id": 2}).to_string())
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                methods.push(method);
                captured.push(text);
            }
            (methods, captured)
        });
        let config = json!({"download_clients":{"deluge":{
            "url": format!("http://{address}"), "password": "secret", "username": "ignored",
            "save_path": "/data/downloads/gather"
        }}});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","title":"Book"});
        let controls = validate_controls(&json!({"torrentClient":"deluge"})).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, format!("deluge:{hash}"));
        assert_eq!(torrent_client(&config, &controls), Some("deluge"));
        let (methods, captured) = server.join().unwrap();
        assert_eq!(methods, ["auth.login", "web.get_hosts", "web.connected", "web.connect", "core.add_torrent_magnet"]);
        assert!(captured[1].contains("Cookie: _session_id=session-abc"), "{}", captured[1]);
        assert!(captured[4].contains("/data/downloads/gather"), "{}", captured[4]);
        assert!(captured[4].contains("gather-7"), "{}", captured[4]);
    }

    #[test]
    fn rtorrent_submission_uses_xml_rpc_and_magnet_hash_identity() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..1 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let length = text[..pos].lines().find_map(|line| {
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        }).unwrap_or(0);
                        if buf.len() >= pos + 4 + length { break; }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                requests.push(text);
                let body = "<?xml version=\"1.0\"?><methodResponse><params><param><value><i4>0</i4></value></param></params></methodResponse>";
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
            requests
        });
        let config = json!({"download_clients":{"rtorrent":{
            "url": format!("http://{address}"), "username": "user", "password": "secret",
            "save_path": "/data/downloads/gather"
        }}});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","title":"Book"});
        let controls = validate_controls(&json!({"torrentClient":"rtorrent","startPaused":true})).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, format!("rtorrent:{}", "B".repeat(40)));
        assert_eq!(torrent_client(&config, &controls), Some("rtorrent"));
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("POST /RPC2 HTTP/1.1"), "{}", requests[0]);
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains("<methodName>load.normal</methodName>"), "{}", requests[0]);
        assert!(requests[0].contains("<value><string></string></value>"), "{}", requests[0]);
        assert!(requests[0].contains("magnet:?xt=urn:btih:"), "{}", requests[0]);
        assert!(requests[0].contains("d.directory.set=&quot;/data/downloads/gather&quot;"), "{}", requests[0]);
        assert!(requests[0].contains("d.custom1.set=&quot;gather-7&quot;"), "{}", requests[0]);
    }

    #[test]
    fn rtorrent_call_parses_xml_values() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 { break; }
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(pos) = text.find("\r\n\r\n") {
                    let length = text[..pos].lines().find_map(|line| {
                        line.to_ascii_lowercase().strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    }).unwrap_or(0);
                    if buf.len() >= pos + 4 + length { break; }
                }
            }
            let body = "<?xml version=\"1.0\"?><methodResponse><params><param><value><string>0.9.8</string></value></param></params></methodResponse>";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let config = json!({"url": format!("http://{address}")});
        assert_eq!(rtorrent_call(&config, "system.client_version", &[]).unwrap(), json!("0.9.8"));
        server.join().unwrap();
    }

    #[test]
    fn blackhole_drops_watch_file_and_reports_completed_move() {
        let root = std::env::temp_dir().join(format!("soh-blackhole-{}", std::process::id()));
        let watch = root.join("watch");
        let save = root.join("completed");
        std::fs::create_dir_all(&watch).unwrap();
        std::fs::create_dir_all(&save).unwrap();
        let config = json!({"download_clients":{"blackhole":{
            "watch_dir": watch.to_string_lossy(), "save_path": save.to_string_lossy()
        }}});
        assert!(client_configured_key(&config, "blackhole"));
        let controls = validate_controls(&json!({"torrentClient":"blackhole"})).unwrap();
        assert_eq!(torrent_client(&config, &controls), Some("blackhole"));
        let is_configured = validate_controls(&json!({"usenetClient":"blackhole"})).unwrap();
        assert_eq!(usenet_client(&config, &is_configured), Some("blackhole"));
        let url = "magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc";
        let release = json!({"protocol":"torrent","url":url,"title":"Film"});
        let identity = submit_with_controls(&config, &release, 12, &controls).unwrap();
        assert_eq!(identity, "blackhole:Stories on Hand-12.magnet");
        let dropped = watch.join("Stories on Hand-12.magnet");
        assert_eq!(std::fs::read_to_string(&dropped).unwrap(), url);
        let status = progress(&config, &identity).unwrap();
        assert_eq!(status["state"], "downloading");
        let queue = queue(&config);
        assert_eq!(queue["clients"]["blackhole"]["ok"], json!(true));
        assert_eq!(queue["items"].as_array().unwrap().len(), 1);
        std::fs::remove_file(&dropped).unwrap();
        std::fs::write(save.join("Stories on Hand-12.mkv"), b"video").unwrap();
        let completed = progress(&config, &identity).unwrap();
        assert_eq!(completed["state"], "importing");
        assert!(completed["path"].as_str().unwrap().ends_with("Stories on Hand-12.mkv"));
        std::fs::write(&dropped, b"pending").unwrap();
        cleanup(&config, &identity).unwrap();
        assert!(!dropped.exists());
        std::fs::write(&dropped, b"pending").unwrap();
        queue_action(&config, "blackhole", "Stories on Hand-12.magnet", "remove").unwrap();
        assert!(!dropped.exists());
        assert!(queue_action(&config, "blackhole", "Stories on Hand-12.magnet", "pause").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
