//! Blocking Prowlarr and download-client transports used by the engine worker.
//! API calls use bounded timeouts and never follow redirects.

use crate::services::{self, ServiceError, ServiceResult};
use serde_json::{json, Value};
use std::time::Duration;

fn agent(timeout: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(timeout))
        .build()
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

pub fn prowlarr_search(config: &Value, item: &Value, unit: &Value) -> ServiceResult<Vec<Value>> {
    let cfg = config.get("indexer_connector").ok_or_else(|| {
        ServiceError::Rejected("Connect Prowlarr in your server configuration first.".into())
    })?;
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let category = match kind {
        "movie" => 2000,
        "tv" | "anime" => 5000,
        "audiobook" => 3030,
        "book" => 7020,
        _ => 7030,
    };
    let queries = services::search_queries(item, unit)?;
    let mut all = Vec::new();
    let mut responded = false;
    for query in queries {
        let result = agent(12)
            .get(&format!("{url}/api/v1/search"))
            .set("X-Api-Key", key)
            .query("query", &query)
            .query("type", "search")
            .query("categories", &category.to_string())
            .call();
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
    let text = response.into_string().unwrap_or_default();
    if text.trim() != "Ok." || cookie.is_empty() {
        return Err(ServiceError::DownloadClientUnavailable(
            "qBittorrent rejected its saved sign-in.".into(),
        ));
    }
    Ok((a, base, cookie))
}

pub fn submit(config: &Value, release: &Value, job_id: i64) -> ServiceResult<String> {
    let protocol = release
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("");
    if protocol == "torrent" {
        let cfg = &config["download_clients"]["qbittorrent"];
        let (a, base, cookie) = qb_login(cfg)?;
        let tag = format!("gather-{job_id}");
        let url = release.get("url").and_then(Value::as_str).unwrap_or("");
        if !url.starts_with("magnet:") {
            return Err(ServiceError::Rejected(
                "Provider did not return a supported torrent link.".into(),
            ));
        }
        let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
        let response = a
            .post(&format!("{base}/api/v2/torrents/add"))
            .set("Cookie", &cookie)
            .send_form(&[
                ("urls", url),
                ("category", "gather"),
                ("tags", &tag),
                ("savepath", save),
                ("autoTMM", "false"),
            ])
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
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let name = format!("Stories on Hand-{job_id}");
        let release_url = release.get("url").and_then(Value::as_str).unwrap_or("");
        let request = agent(15)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "addurl")
            .query("name", release_url)
            .query("cat", "gather")
            .query("nzbname", &name)
            .call();
        let data = response_json(request, "SABnzbd did not confirm submission.")?;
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
    if client == "sabnzbd" {
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let response = agent(10)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "queue")
            .query("name", "delete")
            .query("value", id)
            .query("del_files", "1")
            .call();
        let _ = response_json(response, "SABnzbd could not remove the failed job.")?;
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
