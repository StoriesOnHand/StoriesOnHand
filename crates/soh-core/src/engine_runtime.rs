//! One bounded acquisition worker tick: poll/import, search/select/submit, then
//! periodically wake wanted items. All HTTP and filesystem work is synchronous;
//! the server runs this module on `spawn_blocking`.

use crate::{
    engine::{self, JobChange},
    engine_clients, quality_policy, release_management, settings_ext,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn item(conn: &Connection, catalog_id: i64) -> Result<Value, String> {
    let (kind, title, text): (String, String, String) = conn
        .query_row(
            "SELECT kind,title,metadata FROM catalog WHERE id=?",
            [catalog_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let map = value
        .as_object_mut()
        .ok_or("Catalog metadata is invalid.")?;
    map.insert("kind".into(), json!(kind));
    map.insert("title".into(), json!(title));
    map.insert("catalogId".into(), json!(catalog_id));
    Ok(value)
}
fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Resolve the quality/custom-format profile that governs this catalog item.
/// Metadata may carry an explicit definition; otherwise use the requester's
/// chosen profile or the administrator's default for the media kind.
fn effective_definition(
    conn: &Connection,
    item: &Value,
    unit: &Value,
) -> Result<Option<Value>, String> {
    if let Some(profile) = item.get("_quality") {
        if profile.as_object().is_some_and(|object| !object.is_empty()) {
            return Ok(Some(profile.clone()));
        }
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let explicit = unit
        .pointer("/_requestOptions/profileId")
        .and_then(Value::as_i64);
    let text: Option<String> = if let Some(id) = explicit {
        conn.query_row(
            "SELECT definition FROM quality_profile WHERE id=?",
            [id],
            |row| row.get(0),
        )
        .optional()
    } else {
        conn.query_row(
            "SELECT q.definition FROM profile_default d JOIN quality_profile q ON q.id=d.profile_id WHERE d.kind=?",
            [kind],
            |row| row.get(0),
        )
        .optional()
    }
    .or_else(|error| {
        if error.to_string().contains("no such table") {
            Ok(None)
        } else {
            Err(error)
        }
    })
    .map_err(|e| e.to_string())?;
    text.map(|body| serde_json::from_str(&body).map_err(|e| e.to_string()))
        .transpose()
}

/// Attach the effective profile and request options to the catalog item so
/// release assessment enforces the same rules as the profile screens.
fn assessable_item(conn: &Connection, mut item: Value, unit: &Value) -> Result<Value, String> {
    if let Some(definition) = effective_definition(conn, &item, unit)? {
        item["_quality"] = definition;
    }
    let tags = item
        .get("catalogId")
        .and_then(Value::as_i64)
        .map(|id| crate::user_tags::tags_for_catalog_event(conn, id))
        .unwrap_or_default();
    item["_releaseDelays"] =
        crate::release_timing::effective_for_tags(conn, item.get("_quality"), &tags);
    item["_releaseProfiles"] = json!(crate::release_profiles::profiles_for_tags(conn, &tags));
    item["_releaseGraceHours"] = json!(crate::release_timing::read_grace_hours(conn));
    item["_qualityDefinitions"] = json!(crate::quality_policy::definitions(conn));
    if let Some(language) = unit.get("_language") {
        item["_language"] = language.clone();
    }
    if let Some(options) = unit.get("_requestOptions") {
        item["_requestOptions"] = options.clone();
    }
    Ok(item)
}

fn schedule_upgrade_check(
    conn: &Connection,
    job_id: i64,
    next_check: f64,
    message: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO acquisition_upgrade(job_id,next_check,message) VALUES(?,?,?)
         ON CONFLICT(job_id) DO UPDATE SET next_check=excluded.next_check,message=excluded.message
         WHERE acquisition_upgrade.previous IS NULL",
        params![job_id, next_check, message],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM acquisition_upgrade_check WHERE job_id=?",
        [job_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Restore an unchanged owned copy after an upgrade search could not produce a
/// verified better release. Existing files and imported metadata are preserved.
fn abort_upgrade(conn: &Connection, job_id: i64) -> Result<bool, String> {
    let now = now_secs();
    let settled = settings_ext::settle_upgrade(conn, job_id, now, false)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM acquisition_upgrade_check WHERE job_id=?",
        [job_id],
    )
    .map_err(|e| e.to_string())?;
    if settled {
        conn.execute(
            "UPDATE acquisition_upgrade SET message=? WHERE job_id=?",
            [
                "Existing copy kept; no verified better release was available.",
                &job_id.to_string(),
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(settled)
}

/// Scheduled upgrade-until-cutoff worker step. An available job whose profile
/// still permits improvement is queued for a better-copy search; jobs already
/// at their quality or custom-format cutoff are rechecked later without
/// querying indexers.
fn handle_due_upgrade(conn: &Connection) -> Result<Option<String>, String> {
    conn.execute_batch(settings_ext::UPGRADE_SCHEMA)
        .map_err(|e| e.to_string())?;
    let now = now_secs();
    let Some(due) = settings_ext::next_upgrade_check(conn, &[], now, false)
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let row: Option<(i64, String, String, Option<String>, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT catalog_id,unit,state,imported,selected_release,client_id FROM acquisition_job WHERE id=? AND detached=0 AND state='available'",
            [due.job_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((catalog_id, unit_text, _state, imported, selected_release, client_id)) = row else {
        conn.execute(
            "DELETE FROM acquisition_upgrade_check WHERE job_id=?",
            [due.job_id],
        )
        .map_err(|e| e.to_string())?;
        return Ok(Some(format!("upgrade check skipped for job {}", due.job_id)));
    };
    let base_item = item(conn, catalog_id)?;
    if base_item["kind"] == "movie" && crate::release_dates::evaluate_job(conn,catalog_id,"title",&Value::Null,&crate::calendar::today_utc()).blocked() {
        let status = crate::release_dates::evaluate_job(conn, catalog_id, "title", &Value::Null, &crate::calendar::today_utc());
        schedule_upgrade_check(conn, due.job_id, now + 86_400.0, &status.message())?;
        return Ok(None);
    }
    let kind = base_item.get("kind").and_then(Value::as_str).unwrap_or("");
    if !matches!(kind, "movie" | "tv" | "anime") {
        schedule_upgrade_check(conn, due.job_id, now + 86400.0, "Upgrades apply to video items only.")?;
        return Ok(Some(format!("upgrade check skipped for job {}", due.job_id)));
    }
    let unit: Value = serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
    let Some(definition) = effective_definition(conn, &base_item, &unit)? else {
        schedule_upgrade_check(
            conn,
            due.job_id,
            now + 21600.0,
            "No quality profile is selected for this item.",
        )?;
        return Ok(Some(format!("upgrade check job {}: no profile", due.job_id)));
    };
    let Some(old_release_id) = selected_release else {
        schedule_upgrade_check(
            conn,
            due.job_id,
            now + 21600.0,
            "No stored release is available to compare for an upgrade.",
        )?;
        return Ok(Some(format!("upgrade check job {}: no current release", due.job_id)));
    };
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM acquisition_release WHERE id=? AND job_id=?",
            params![old_release_id, due.job_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(payload) = payload else {
        schedule_upgrade_check(
            conn,
            due.job_id,
            now + 21600.0,
            "The current release details are unavailable; no upgrade was attempted.",
        )?;
        return Ok(Some(format!("upgrade check job {}: current release missing", due.job_id)));
    };
    let old_release: Value = serde_json::from_str(&payload).unwrap_or_else(|_| json!({}));
    let mut assessed_item = base_item.clone();
    assessed_item["_quality"] = definition.clone();
    if let Some(language) = unit.get("_language") {
        assessed_item["_language"] = language.clone();
    }
    if let Some(options) = unit.get("_requestOptions") {
        assessed_item["_requestOptions"] = options.clone();
    }
    let current = quality_policy::baseline(
        &definition,
        &crate::acquisition::assess(&old_release, &assessed_item, &unit, None),
    );
    if !quality_policy::can_improve(&definition, &current) {
        schedule_upgrade_check(
            conn,
            due.job_id,
            now + 21600.0,
            "At the profile cutoff; this copy cannot be improved under the current rules.",
        )?;
        return Ok(Some(format!("upgrade check job {}: at cutoff", due.job_id)));
    }
    let previous = json!({
        "imported": imported.unwrap_or_else(|| "{}".into()),
        "selected_release": old_release_id,
        "client_id": client_id,
    });
    settings_ext::begin_upgrade(conn, due.job_id, now + 21600.0, previous)
        .map_err(|e| e.to_string())?;
    engine::transition(
        conn,
        due.job_id,
        JobChange {
            state: Some("queued"),
            message: Some("Checking for a better copy; existing files are retained."),
            ..Default::default()
        },
    )?;
    conn.execute(
        "DELETE FROM acquisition_upgrade_check WHERE job_id=?",
        [due.job_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(Some(format!("queued upgrade check for job {}", due.job_id)))
}

/// True when this target path is one of the verified files owned by the
/// in-flight upgrade's previous import, so replacing it is safe.
fn upgrade_owned_target(
    conn: &Connection,
    job_id: i64,
    root: &Path,
    target: &Path,
) -> Result<bool, String> {
    let previous: Option<String> = conn
        .query_row(
            "SELECT previous FROM acquisition_upgrade WHERE job_id=?",
            [job_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(raw) = previous else {
        return Ok(false);
    };
    let previous: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let Some(imported_text) = previous.get("imported").and_then(Value::as_str) else {
        return Ok(false);
    };
    let imported: Value = serde_json::from_str(imported_text).unwrap_or_else(|_| json!({}));
    let Ok(relative) = target.strip_prefix(root) else {
        return Ok(false);
    };
    let relative = relative.to_string_lossy().replace('\\', "/");
    Ok(imported
        .get("files")
        .and_then(Value::as_array)
        .is_some_and(|files| files.iter().any(|file| file.as_str() == Some(relative.as_str()))))
}

/// Remove only the previous owned files that are not part of the new import.
/// Returns true when every old owned file was either replaced or safely removed.
fn retire_upgrade_files(
    conn: &Connection,
    config: &Value,
    job_id: i64,
    new_files: &[String],
) -> Result<bool, String> {
    let previous: Option<String> = conn
        .query_row(
            "SELECT previous FROM acquisition_upgrade WHERE job_id=?",
            [job_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(raw) = previous else {
        return Ok(false);
    };
    let previous: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let Some(imported_text) = previous.get("imported").and_then(Value::as_str) else {
        return Ok(false);
    };
    let imported: Value = serde_json::from_str(imported_text).unwrap_or_else(|_| json!({}));
    let old_files: Vec<String> = imported
        .get("files")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if old_files.is_empty() {
        return Ok(false);
    }
    let root = import_root(config)?.0;
    let mut all_retired = true;
    for old in old_files {
        if new_files.iter().any(|file| file == &old) {
            continue;
        }
        let path = root.join(&old);
        if !path.starts_with(&root) || path.is_symlink() {
            all_retired = false;
            continue;
        }
        if path.is_file() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(_) => all_retired = false,
            }
        }
    }
    Ok(all_retired)
}

fn set_job(
    conn: &Connection,
    id: i64,
    state: &str,
    progress: f64,
    message: &str,
) -> Result<(), String> {
    engine::transition(
        conn,
        id,
        JobChange {
            state: Some(state),
            progress: Some(progress),
            message: Some(message),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// Park an automatic no-release retry until the next search window. The marker
/// lives in the job's JSON unit so the schema and existing rows stay intact.
fn defer_retry(conn: &Connection, id: i64, base_seconds: u64) -> Result<(), String> {
    let text: String = conn
        .query_row(
            "SELECT unit FROM acquisition_job WHERE id=?",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let mut unit: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let due = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let Some(map) = unit.as_object_mut() else {
        return Ok(());
    };
    let attempt = map.get("_retryCount").and_then(Value::as_u64).unwrap_or(0);
    let delay = (base_seconds as f64 * 2f64.powi(attempt.min(5) as i32)).min(86400.0);
    map.insert("_retryAfter".into(), json!(due + delay));
    map.insert("_retryCount".into(), json!(attempt + 1));
    conn.execute(
        "UPDATE acquisition_job SET unit=? WHERE id=?",
        params![serde_json::to_string(&unit).map_err(|e| e.to_string())?, id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Keep at most one Prowlarr query per interval across all jobs, even when
/// several requests become due together. Manual retries still respect this
/// global cooldown so a burst of requests cannot hammer every indexer.
fn indexer_slot(conn: &Connection) -> Result<bool, String> {
    let interval = std::env::var("SOH_INDEXER_MIN_INTERVAL_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(60.0);
    if interval <= 0.0 {
        return Ok(true);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let last: Option<f64> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='indexer-last-search'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .and_then(|value| value.parse().ok());
    if last.is_some_and(|value| now - value < interval) {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO engine_setting(key,value) VALUES('indexer-last-search',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [now.to_string()],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

pub(crate) fn import_root(config: &Value) -> Result<(PathBuf, bool), String> {
    let engine = &config["engine"];
    let shared = engine.get("import_mode").and_then(Value::as_str) == Some("shared-library");
    let raw = if shared {
        engine.get("library_root").and_then(Value::as_str)
    } else {
        engine
            .get("test_library")
            .and_then(Value::as_str)
            .or(Some("/testing"))
    }
    .ok_or("Configure the library mount before importing.")?;
    let root = PathBuf::from(raw);
    if !root.is_absolute() {
        return Err("Configure an absolute library mount before importing.".into());
    }
    Ok((root, shared))
}
fn safe_component(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_matches(['.', ' '])
        .chars()
        .take(140)
        .collect()
}
fn source_path(config: &Value, client: &str, remote: &str) -> Result<PathBuf, String> {
    let normalized = if client == "qbittorrent-shared" {
        "qbittorrent"
    } else if client.starts_with("nzbget") {
        "nzbget"
    } else if client.starts_with("transmission") {
        "transmission"
    } else {
        client
    };
    let cfg = &config["download_clients"][normalized];
    let (default_remote, default_local) = crate::paths::defaults(config);
    let remote_root = cfg
        .get("remote_download_root")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(&default_remote);
    let local_root = cfg
        .get("local_download_root")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(&default_local);
    // Download clients may live on Windows while this server runs on Linux.
    // Normalize backslash separators before stripping the configured root so
    // remote paths like D:\Downloads\Movie map to the local mount correctly.
    let remote_text = remote.replace('\\', "/");
    let root_text = remote_root.replace('\\', "/");
    let root_trimmed = root_text.trim_end_matches('/');
    let root_lower = root_trimmed.to_ascii_lowercase();
    let remote_lower = remote_text.to_ascii_lowercase();
    let local = if !root_trimmed.is_empty()
        && (remote_lower == root_lower
            || remote_lower.starts_with(&format!("{root_lower}/")))
    {
        let rest = remote_text[root_trimmed.len()..].trim_start_matches('/');
        PathBuf::from(local_root).join(rest)
    } else {
        PathBuf::from(&remote_text)
    };
    let root =
        fs::canonicalize(&local_root).map_err(|_| "The completed-download mount is unavailable.")?;
    let resolved =
        fs::canonicalize(&local).map_err(|_| "Download is not available for validation.")?;
    if !resolved.starts_with(&root) {
        return Err("The completed download leaves the approved download mount.".into());
    }
    Ok(resolved)
}
fn supported(kind: &str, path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match kind {
        "movie" | "tv" | "anime" => ["mkv", "mp4", "avi", "m4v"].contains(&ext.as_str()),
        "audiobook" => ["m4b", "mp3", "flac"].contains(&ext.as_str()),
        _ => ["epub", "pdf", "cbz"].contains(&ext.as_str()),
    }
}
fn collect_files(kind: &str, source: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 || out.len() >= 500 {
        return;
    }
    if source.is_file() {
        if supported(kind, source) {
            out.push(source.to_path_buf());
        }
        return;
    }
    if !source.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(source) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|value| value.path()))
        .filter(|path| !path.is_symlink())
        .collect();
    paths.sort();
    for path in paths.into_iter().take(500) {
        if out.len() >= 500 {
            break;
        }
        if path.is_dir() {
            collect_files(kind, &path, depth + 1, out);
        } else if path.is_file() && supported(kind, &path) {
            out.push(path);
        }
    }
}
fn videos(kind: &str, source: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    collect_files(kind, source, 0, &mut out);
    if out.is_empty() {
        return Err("No supported files were found.".into());
    }
    Ok(out)
}
fn target_folder(
    conn: &Connection,
    config: &Value,
    item: &Value,
    unit: &Value,
) -> Result<PathBuf, String> {
    let (root, shared) = import_root(config)?;
    let destination = item.get("destination").and_then(Value::as_str).unwrap_or(
        match item["kind"].as_str().unwrap_or("") {
            "movie" => "Movies",
            "tv" => "TV",
            "anime" => "Anime",
            "audiobook" => "Audiobooks",
            _ => "Books",
        },
    );
    if !shared {
        return Ok(root
            .join(destination)
            .join(format!(
                "{}-{}",
                safe_component(item["title"].as_str().unwrap_or("Title")),
                item["catalogId"]
            ))
            .join("release"));
    }
    // Shared-library imports must land in the administrator's configured
    // library folder (for example Movies -> /library/video/movies), not in a
    // newly guessed directory under the library root. The root mount is
    // read-only in production; only the configured folder paths are writable.
    // Routing (request folder id, routing tags, Asian/Kids folders, destination
    // name) is resolved by the same profiles helper used for delivery checks.
    let mut lookup = item.clone();
    if lookup.get("_requestOptions").is_none() {
        if let Some(options) = unit.get("_requestOptions").filter(|v| v.is_object()) {
            lookup["_requestOptions"] = options.clone();
        }
    }
    // Legacy/minimal library_folder schemas may not support routing; fall back
    // to the destination-name lookup below rather than failing the import.
    let routed = crate::profiles::library_folder(conn, &lookup)
        .ok()
        .flatten()
        .map(|folder| PathBuf::from(folder.path));
    let configured: Option<String> = if routed.is_none() {
        conn.query_row(
            "SELECT path FROM library_folder WHERE kind=? AND name=?",
            rusqlite::params![item["kind"].as_str().unwrap_or(""), destination],
            |row| row.get(0),
        )
        .optional()
        .or_else(|error| {
            if error.to_string().contains("no such table") {
                Ok(None)
            } else {
                Err(error)
            }
        })
        .map_err(|e| e.to_string())?
    } else {
        None
    };
    let destination_root = match routed.or_else(|| configured.map(PathBuf::from)) {
        Some(path) => {
            if !path.is_absolute() || !path.starts_with(&root) {
                return Err("The configured library folder is outside the library root.".into());
            }
            path
        }
        None => root.join(destination),
    };
    let naming = crate::naming::Naming::new(conn)?.get()?;
    let vals = crate::naming::values(item, unit, None);
    let field = if item["kind"] == "movie" {
        "movieFolder"
    } else {
        "seriesFolder"
    };
    let folder = crate::naming::render(
        naming[field].as_str().unwrap_or("{Movie Title}"),
        &vals,
        &naming,
    )?
    .0;
    // Reuse an existing item folder so later imports and upgrades land in the
    // same place even if the template or decorations change.
    let mut path = crate::media_placement::stable_folder(&destination_root, &folder, Some(item));
    if matches!(item["kind"].as_str(), Some("tv" | "anime")) {
        let field = if unit.get("season").and_then(Value::as_i64) == Some(0) {
            "specialsFolder"
        } else {
            "seasonFolder"
        };
        let season = crate::naming::render(
            naming[field].as_str().unwrap_or("Season {season:00}"),
            &vals,
            &naming,
        )?
        .0;
        path = crate::media_placement::stable_child(&path, &season);
    }
    if !path.starts_with(&root) {
        return Err("The import destination is outside the configured library.".into());
    }
    Ok(path)
}

/// Stored release payload for the job's selected release, when available.
fn selected_release(conn: &Connection, job_id: i64, release_id: i64) -> Option<Value> {
    let text: Option<String> = conn
        .query_row(
            "SELECT payload FROM acquisition_release WHERE id=? AND job_id=?",
            params![release_id, job_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    text.and_then(|body| serde_json::from_str(&body).ok())
}

/// Attach the evaluated release context to the naming values so `{Quality Full}`,
/// `{Release Group}`, `{Custom Formats}` and `{Edition Tags}` render the real
/// imported copy instead of staying empty.
fn naming_item(
    item: &Value,
    unit: &Value,
    release: Option<&Value>,
    source_stem: &str,
) -> (Value, String) {
    let mut value = item.clone();
    if value.get("_requestOptions").is_none() {
        if let Some(options) = unit.get("_requestOptions").filter(|v| v.is_object()) {
            value["_requestOptions"] = options.clone();
        }
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let quality = crate::media_placement::quality_label(release, source_stem, kind);
    let mut rendered = value
        .get("_release")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !quality.is_empty() && rendered.get("qualityFull").and_then(Value::as_str).is_none() {
        rendered["qualityFull"] = json!(quality);
        rendered["qualityTitle"] = json!(quality);
    }
    if let Some(release) = release {
        if rendered.get("releaseGroup").and_then(Value::as_str).is_none() {
            let group = crate::custom_formats::release_group(release);
            if !group.is_empty() {
                rendered["releaseGroup"] = json!(group);
            }
        }
        if rendered.get("customFormats").and_then(Value::as_array).is_none() {
            let names: Vec<Value> = release
                .pointer("/assessment/customFormats")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(|row| {
                            row.get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                                .map(|name| json!(name))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !names.is_empty() {
                rendered["customFormats"] = Value::Array(names);
            }
        }
        if rendered.get("editionTags").and_then(Value::as_array).is_none() {
            let title = release.get("title").and_then(Value::as_str).unwrap_or("");
            let declared = release.get("edition").and_then(Value::as_str);
            let found = crate::video_editions::info(title, Some(&value), declared);
            let mut labels: Vec<String> = found
                .get("cuts")
                .and_then(Value::as_array)
                .map(|cuts| {
                    cuts.iter()
                        .filter_map(Value::as_str)
                        .map(crate::video_editions::label)
                        .filter(|label| !label.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let choice = crate::video_editions::wanted(&value);
            if choice != "any" {
                let label = crate::video_editions::label(&choice);
                if !label.is_empty() && !labels.contains(&label) {
                    labels.push(label);
                }
            }
            if labels.is_empty() {
                if let Some(text) = found
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    labels.push(text.to_string());
                }
            }
            if !labels.is_empty() {
                rendered["editionTags"] = json!(labels);
            }
        }
    }
    if !rendered.as_object().is_some_and(|object| object.is_empty()) {
        value["_release"] = rendered;
    }
    (value, quality)
}
fn target_name(
    conn: &Connection,
    item: &Value,
    unit: &Value,
    source: &Path,
) -> Result<String, String> {
    let naming = crate::naming::Naming::new(conn)?.get()?;
    let kind = item["kind"].as_str().unwrap_or("");
    let ext = source
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(kind, "movie" | "tv" | "anime") {
        let field = if kind == "movie" {
            "movieFile"
        } else if kind == "anime" {
            "animeFile"
        } else if unit.get("dateUnique").and_then(Value::as_bool) == Some(true) {
            "dailyFile"
        } else {
            "episodeFile"
        };
        let vals = crate::naming::values(item, unit, source.file_stem().and_then(|v| v.to_str()));
        let stem = crate::naming::render(
            naming[field].as_str().unwrap_or("{Original Filename}"),
            &vals,
            &naming,
        )?
        .0;
        Ok(format!("{stem}.{ext}"))
    } else {
        Ok(format!(
            "{}.{}",
            safe_component(
                source
                    .file_stem()
                    .and_then(|v| v.to_str())
                    .unwrap_or("Title")
            ),
            ext
        ))
    }
}

/// Rendered filename stem (no extension) for a video import.
fn target_stem(
    conn: &Connection,
    item: &Value,
    unit: &Value,
    source: &Path,
) -> Result<String, String> {
    let naming = crate::naming::Naming::new(conn)?.get()?;
    let kind = item["kind"].as_str().unwrap_or("");
    let field = if kind == "movie" {
        "movieFile"
    } else if kind == "anime" {
        "animeFile"
    } else if unit.get("dateUnique").and_then(Value::as_bool) == Some(true) {
        "dailyFile"
    } else {
        "episodeFile"
    };
    let vals = crate::naming::values(item, unit, source.file_stem().and_then(|v| v.to_str()));
    Ok(crate::naming::render(
        naming[field].as_str().unwrap_or("{Original Filename}"),
        &vals,
        &naming,
    )?
    .0)
}
/// Stage an imported file at `temp`. In hardlink mode the source inode is
/// linked directly (falling back to a copy when the filesystem refuses, for
/// example across mount points) and the fallback is reported as a notice.
fn stage_import_file(input: &Path, temp: &Path, hardlink: bool) -> Result<Option<String>, String> {
    let _ = fs::remove_file(temp);
    if hardlink {
        match fs::hard_link(input, temp) {
            Ok(()) => return Ok(None),
            Err(_) => {
                let _ = fs::remove_file(temp);
            }
        }
    }
    fs::copy(input, temp).map_err(|e| e.to_string())?;
    Ok(hardlink.then(|| "Hardlink unavailable; copied the file instead.".to_string()))
}

/// Apply configured imported-file ownership. Failures are returned for the
/// caller to record as import notices rather than failing the import.
#[cfg(unix)]
fn apply_import_ownership(path: &Path, uid: Option<u32>, gid: Option<u32>) -> Result<(), String> {
    if uid.is_none() && gid.is_none() {
        return Ok(());
    }
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "The import path contains an unsupported character.".to_string())?;
    let uid = uid.unwrap_or(u32::MAX) as libc::uid_t;
    let gid = gid.unwrap_or(u32::MAX) as libc::gid_t;
    // SAFETY: `c_path` is a valid NUL-terminated path and no pointers escape.
    let result = unsafe { libc::chown(c_path.as_ptr(), uid, gid) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

fn publish(
    conn: &Connection,
    config: &Value,
    job_id: i64,
    catalog_id: i64,
    unit: &Value,
    client: &str,
    remote: &str,
    release_id: i64,
) -> Result<(Vec<String>, Value, Value), String> {
    let item = item(conn, catalog_id)?;
    let kind = item["kind"].as_str().unwrap_or("");
    let source = source_path(config, client, remote)?;
    let pack = unit
        .get("_pack")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty() && matches!(kind, "tv" | "anime"));
    let is_video = matches!(kind, "movie" | "tv" | "anime");
    // Extras (featurettes, behind the scenes, trailers, …) are separated from
    // the main feature(s) before count checks and pack matching.
    let (inputs, extras) = if is_video {
        crate::media_placement::split_main_and_extras(&source, videos(kind, &source)?)
    } else {
        (videos(kind, &source)?, Vec::new())
    };
    if is_video && pack.is_none() && inputs.len() != 1 {
        return Err("This download contains multiple videos and needs manual review.".into());
    }
    let mut base_unit = unit.clone();
    if let Some(entries) = pack {
        if base_unit.get("season").and_then(Value::as_i64).is_none() {
            if let Some(season) = entries
                .first()
                .and_then(|entry| entry.get("season"))
                .and_then(Value::as_i64)
            {
                base_unit["season"] = json!(season);
            }
        }
    }
    let release = selected_release(conn, job_id, release_id);
    let first_stem = inputs
        .first()
        .and_then(|path| path.file_stem().and_then(|value| value.to_str()))
        .unwrap_or("");
    let (naming_source, quality) = naming_item(&item, &base_unit, release.as_ref(), first_stem);
    let mut metadata_applied: Vec<Value> = Vec::new();
    let mut metadata_notices: Vec<Value> = Vec::new();
    let mut media_info: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    // Measure each staged video's streams before naming renders anything, so
    // folder and filename templates can use real MediaInfo tokens. Probing is
    // bounded per file; a missing, broken or slow tool is recorded as a
    // notice and never fails the import.
    let mut probed: Vec<Option<Value>> = Vec::with_capacity(inputs.len());
    let mut folder_naming_source = naming_source.clone();
    if is_video {
        for (index, input) in inputs.iter().enumerate() {
            let metadata = if crate::media_probe::is_video_path(input) {
                let outcome = crate::media_probe::probe(input);
                if let Some(notice) = outcome.notice {
                    metadata_notices.push(json!(notice));
                }
                if index == 0 {
                    if let Some(metadata) = &outcome.metadata {
                        folder_naming_source =
                            crate::media_probe::apply_to_item(&folder_naming_source, metadata);
                    }
                }
                outcome.metadata
            } else {
                None
            };
            probed.push(metadata);
        }
    }
    let version = crate::media_placement::version_label(&item, &base_unit);
    let folder = target_folder(conn, config, &folder_naming_source, &base_unit)?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let root = import_root(config)?.0;
    let import_settings = crate::import_metadata::load(conn);
    let hardlink = import_settings.get("linkMode").and_then(Value::as_str) == Some("hardlink");
    let permission_bits = crate::import_metadata::permission_mode(&import_settings);
    let (owner_uid, owner_gid) = crate::import_metadata::ownership(&import_settings);
    let naming_settings = crate::naming::Naming::new(conn)
        .ok()
        .and_then(|naming| naming.get().ok())
        .unwrap_or_else(crate::naming::defaults);
    let extra_extensions: Vec<String> = naming_settings
        .get("extraFileExtensions")
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let mut imported = Vec::new();
    for (index, input) in inputs.into_iter().enumerate() {
        if fs::metadata(&input).map_err(|e| e.to_string())?.len() < 100 {
            return Err("The downloaded file is empty.".into());
        }
        let file_unit = if let Some(entries) = pack {
            let stem = input
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let detected = crate::episode_identity::evidence(stem);
            let default_season = base_unit.get("season").and_then(Value::as_i64).unwrap_or(0);
            let matched: Vec<(i64, i64)> = detected
                .pairs
                .iter()
                .filter(|(season, episode)| {
                    entries.iter().any(|entry| {
                        entry.get("episode").and_then(Value::as_i64) == Some(*episode)
                            && entry
                                .get("season")
                                .and_then(Value::as_i64)
                                .unwrap_or(default_season)
                                == *season
                    })
                })
                .copied()
                .collect();
            if matched.len() != 1 {
                return Err(format!(
                    "Could not match {} to exactly one episode in this season pack. Rename it to include SxxExx, then retry the import.",
                    input.file_name().and_then(|value| value.to_str()).unwrap_or("a file")
                ));
            }
            let mut matched_unit = base_unit.clone();
            matched_unit["season"] = json!(matched[0].0);
            matched_unit["episode"] = json!(matched[0].1);
            matched_unit
        } else {
            base_unit.clone()
        };
        // A pack can contain episodes from several seasons: each matched file
        // follows the season folder of its own episode rather than the first
        // manifest row's season.
        let destination_folder = if pack.is_some() {
            let destination = target_folder(conn, config, &naming_source, &file_unit)?;
            fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
            destination
        } else {
            folder.clone()
        };
        let target = if is_video {
            let file_naming = match probed.get(index).and_then(Option::as_ref) {
                Some(metadata) => crate::media_probe::apply_to_item(&naming_source, metadata),
                None => naming_source.clone(),
            };
            let stem = target_stem(conn, &file_naming, &file_unit, &input)?;
            let ext = input
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("mkv")
                .to_ascii_lowercase();
            crate::media_placement::video_destination(
                &destination_folder,
                &stem,
                &ext,
                version.as_deref(),
                Some(quality.as_str()),
                Some(&item),
            )
        } else {
            destination_folder.join(target_name(conn, &item, &file_unit, &input)?)
        };
        let upgrade_replaces_target = target.exists()
            && unit.get("_upgrade").and_then(Value::as_bool) == Some(true)
            && upgrade_owned_target(conn, job_id, &root, &target)?;
        if target.exists() {
            if upgrade_replaces_target {
                // The job owns this previous library file; replace it only after
                // the new download is fully staged in a temporary sibling.
                let temp = destination_folder.join(format!(".stories-import-{job_id}"));
                if let Some(notice) = stage_import_file(&input, &temp, hardlink)? {
                    metadata_notices.push(json!(notice));
                }
                fs::rename(&temp, &target).map_err(|e| {
                    let _ = fs::remove_file(&temp);
                    e.to_string()
                })?;
            } else if fs::metadata(&target).map_err(|e| e.to_string())?.len()
                != fs::metadata(&input).map_err(|e| e.to_string())?.len()
            {
                return Err("A different file already exists; nothing was replaced.".into());
            }
        } else {
            let temp = destination_folder.join(format!(".stories-import-{job_id}"));
            if let Some(notice) = stage_import_file(&input, &temp, hardlink)? {
                metadata_notices.push(json!(notice));
            }
            fs::rename(&temp, &target).map_err(|e| {
                let _ = fs::remove_file(&temp);
                e.to_string()
            })?;
        }
        let mut outputs = vec![target.clone()];
        if is_video {
            if let Some(relative) = crate::media_probe::relative_to(&root, &target) {
                crate::media_probe::media_info_entry(
                    &mut media_info,
                    &relative,
                    probed.get(index).and_then(Option::as_ref),
                );
            }
        }
        if !extra_extensions.is_empty() {
            outputs.extend(import_sidecars(&input, &outputs[0].clone(), &extra_extensions)?);
        }
        // Configured permission bits apply to every imported file: the main
        // file and any sidecars copied beside it.
        #[cfg(unix)]
        if let Some(bits) = permission_bits {
            for output in &outputs {
                fs::set_permissions(output, fs::Permissions::from_mode(bits)).map_err(|error| {
                    format!(
                        "Could not set permissions on {}: {error}",
                        output.display()
                    )
                })?;
            }
        }
        // Ownership/group changes are best-effort: a permission refusal is
        // recorded on the import job, never treated as a failed import.
        #[cfg(unix)]
        if owner_uid.is_some() || owner_gid.is_some() {
            for output in &outputs {
                if let Err(error) = apply_import_ownership(output, owner_uid, owner_gid) {
                    metadata_notices.push(json!(format!(
                        "Could not change ownership on {}: {error}",
                        output.display()
                    )));
                }
            }
        }
        let metadata = crate::import_metadata::apply_after_import(
            conn,
            &item,
            std::slice::from_ref(&target),
        );
        if let Some(rows) = metadata.get("applied").and_then(Value::as_array) {
            metadata_applied.extend(rows.iter().cloned());
        }
        if let Some(rows) = metadata.get("notices").and_then(Value::as_array) {
            metadata_notices.extend(rows.iter().cloned());
        }
        for output in outputs {
            imported.push(
                output
                    .strip_prefix(&root)
                    .map_err(|_| "The import target left the library root.")?
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    // Extras land in recognised subfolders inside the item folder and are
    // never placed in the library root or treated as separate library items.
    for (extra_source, category) in &extras {
        let destination = crate::media_placement::extra_destination(&folder, extra_source, category);
        if !destination.exists() {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let temp = destination.with_file_name(format!(
                ".stories-extra-{job_id}-{}",
                destination
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("tmp")
            ));
            if let Some(notice) = stage_import_file(extra_source, &temp, hardlink)? {
                metadata_notices.push(json!(notice));
            }
            fs::rename(&temp, &destination).map_err(|e| {
                let _ = fs::remove_file(&temp);
                e.to_string()
            })?;
        }
        #[cfg(unix)]
        if let Some(bits) = permission_bits {
            fs::set_permissions(&destination, fs::Permissions::from_mode(bits)).map_err(|error| {
                format!(
                    "Could not set permissions on {}: {error}",
                    destination.display()
                )
            })?;
        }
        #[cfg(unix)]
        if owner_uid.is_some() || owner_gid.is_some() {
            if let Err(error) = apply_import_ownership(&destination, owner_uid, owner_gid) {
                metadata_notices.push(json!(format!(
                    "Could not change ownership on {}: {error}",
                    destination.display()
                )));
            }
        }
        imported.push(
            destination
                .strip_prefix(&root)
                .map_err(|_| "The import target left the library root.")?
                .to_string_lossy()
                .replace('\\', "/"),
        );
    }
    release_management::record(conn, job_id, Some(release_id), "imported");
    let metadata = json!({
        "applied": metadata_applied,
        "notices": metadata_notices
    });
    Ok((imported, metadata, Value::Object(media_info.into_iter().collect())))
}

/// Copy configured extra-file sidecars (subtitles, nfo, artwork metadata) that
/// share the imported file's stem and live beside it in the download folder.
/// Existing destination files are never overwritten.
pub fn import_sidecars(
    source: &Path,
    target: &Path,
    extensions: &[String],
) -> Result<Vec<PathBuf>, String> {
    if extensions.is_empty() {
        return Ok(Vec::new());
    }
    let Some(parent) = source.parent() else {
        return Ok(Vec::new());
    };
    let Some(stem) = source.file_stem() else {
        return Ok(Vec::new());
    };
    let stem_text = stem.to_string_lossy();
    let Ok(entries) = fs::read_dir(parent) else {
        return Ok(Vec::new());
    };
    let wanted: Vec<String> = extensions
        .iter()
        .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == source {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let Some(candidate_stem) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        if candidate_stem != stem_text.as_ref()
            && !candidate_stem.starts_with(&format!("{stem_text}."))
        {
            continue;
        }
        let Some(ext) = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        if wanted.contains(&ext) {
            candidates.push(path);
        }
    }
    candidates.sort();
    let mut copied = Vec::new();
    for candidate in candidates {
        let Some(ext) = candidate
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        let candidate_stem = candidate
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let suffix = candidate_stem
            .strip_prefix(stem_text.as_ref())
            .unwrap_or("");
        let destination = if suffix.is_empty() {
            target.with_extension(&ext)
        } else {
            let target_stem = target
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("file");
            target.with_file_name(format!("{target_stem}{suffix}.{ext}"))
        };
        if destination.exists() {
            continue;
        }
        let temp = destination.with_file_name(format!(
            ".stories-sidecar-{}-{ext}",
            std::process::id()
        ));
        fs::copy(&candidate, &temp).map_err(|e| e.to_string())?;
        if let Err(error) = fs::rename(&temp, &destination) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        copied.push(destination);
    }
    Ok(copied)
}

#[cfg(test)]
fn poll_active(conn: &Connection, config: &Value) -> Result<(bool, String), String> {
    poll_active_collect(conn, config, &mut Vec::new())
}

/// Polls active downloads and pushes a live-event feed payload for every job
/// that just reached `available` through an import.
fn poll_active_collect(conn: &Connection, config: &Value, events: &mut Vec<Value>) -> Result<(bool, String), String> {
    let rows: Vec<(i64, i64, String, String, i64)> = {
        let mut statement = conn.prepare("SELECT id,catalog_id,unit,client_id,selected_release FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing') AND client_id IS NOT NULL ORDER BY id LIMIT 5").map_err(|e| e.to_string())?;
        let mapped = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        mapped
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut transitioned = false;
    let mut notes: Vec<String> = Vec::new();
    for (id, catalog_id, unit_text, client_id, release_id) in rows {
        let unit: Value = serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
        let progress = match engine_clients::progress(config, &client_id) {
            Ok(value) => value,
            Err(error) => {
                match error {
                    crate::services::ServiceError::DownloadNotPresent(message) => {
                        set_job(
                            conn,
                            id,
                            "blocked",
                            0.0,
                            &format!("The download client no longer has this job: {message} Choose another release or retry with a client connection."),
                        )?;
                        transitioned = true;
                        notes.push(format!("blocked missing client job {id}"));
                    }
                    // A retired or unknown client identity cannot ever report
                    // progress. Park it with a clear diagnostic instead of
                    // leaving the job spinning in downloading/importing.
                    _ if !engine::is_supported_transfer_client(&client_id) => {
                        set_job(
                            conn,
                            id,
                            "blocked",
                            0.0,
                            &engine::legacy_client_message(&client_id),
                        )?;
                        transitioned = true;
                        notes.push(format!("blocked unsupported client job {id}"));
                    }
                    _ => notes.push(format!("waiting for client job {id}")),
                }
                continue;
            }
        };
        let state = progress["state"].as_str().unwrap_or("downloading");
        let amount = progress["progress"].as_f64().unwrap_or(0.0);
        let client_failed = state == "failed"
            || (state == "blocked"
                && progress["message"]
                    .as_str()
                    .is_some_and(|value| value.contains("reports an error")));
        set_job(
            conn,
            id,
            state,
            amount,
            progress["message"].as_str().unwrap_or(""),
        )?;
        if client_failed {
            let _ = engine_clients::cleanup(config, &client_id);
            conn.execute(
                "UPDATE acquisition_release SET rejected=1,failed_at=? WHERE id=? AND job_id=?",
                params![crate::acquisition::now(), release_id, id],
            )
            .map_err(|e| e.to_string())?;
            let blocked = release_management::auto_block(conn, id, release_id).unwrap_or(false);
            release_management::record(conn, id, Some(release_id), "failed");
            defer_retry(conn, id, 900)?;
            set_job(
                conn,
                id,
                "retrying",
                0.0,
                "The download client reported a failed copy. Searching for another release.",
            )?;
            transitioned = true;
            notes.push(format!(
                "job {id} failed; {}retrying",
                if blocked { "release blocklisted; " } else { "" }
            ));
            continue;
        }
        if state == "importing" {
            if let Some(path) = progress.get("path").and_then(Value::as_str) {
                let client = client_id.split(':').next().unwrap_or("");
                match publish(
                    conn, config, id, catalog_id, &unit, client, path, release_id,
                ) {
                    Ok((paths, metadata, media_info)) => {
                        let upgrading = unit.get("_upgrade").and_then(Value::as_bool) == Some(true);
                        let replaced = if upgrading {
                            retire_upgrade_files(conn, config, id, &paths)?
                        } else {
                            false
                        };
                        let metadata_skipped = metadata
                            .get("notices")
                            .and_then(Value::as_array)
                            .map(|rows| rows.len())
                            .unwrap_or(0);
                        let base_message = if upgrading {
                            if replaced {
                                "Upgraded to a better copy; previous owned files were retired."
                            } else {
                                "Better copy ready; previous files were kept."
                            }
                        } else {
                            "Ready in your library"
                        };
                        let message = if metadata_skipped > 0 {
                            format!(
                                "{base_message}. {metadata_skipped} automatic metadata step(s) were skipped; see import details."
                            )
                        } else {
                            base_message.to_string()
                        };
                        let message = message.as_str();
                        let imported = json!({
                            "existing": false,
                            "root": if import_root(config)?.1 {"library"} else {"test"},
                            "files": paths,
                            "mediaInfo": media_info,
                            "metadata": metadata
                        });
                        engine::transition(
                            conn,
                            id,
                            JobChange {
                                state: Some("available"),
                                progress: Some(100.0),
                                message: Some(message),
                                imported: Some(&imported),
                                ..Default::default()
                            },
                        )?;
                        // Queue automatic subtitle searches for the imported videos.
                        if let Ok((subtitle_root, _)) = import_root(config) {
                            let known = match (
                                unit.get("season").and_then(Value::as_i64),
                                unit.get("episode").and_then(Value::as_i64),
                            ) {
                                (Some(season), Some(episode)) => Some((season, episode)),
                                _ => None,
                            };
                            let media: Vec<(PathBuf, Option<(i64, i64)>)> = paths
                                .iter()
                                .map(|relative| (subtitle_root.join(relative), known))
                                .collect();
                            let _ = crate::subtitles::queue_media_jobs(
                                conn,
                                catalog_id,
                                1,
                                &media,
                                now_secs(),
                            );
                        }
                        if upgrading {
                            let _ = settings_ext::settle_upgrade(conn, id, now_secs(), replaced)
                                .map_err(|e| e.to_string())?;
                            conn.execute(
                                "DELETE FROM acquisition_upgrade_check WHERE job_id=?",
                                [id],
                            )
                            .map_err(|e| e.to_string())?;
                            conn.execute(
                                "UPDATE acquisition_job SET message=? WHERE id=?",
                                params![message, id],
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        transitioned = true;
                        crate::analytics::record(conn, "download_complete");
                        notes.push(format!("imported job {id}"));
                        if let Some(event) = crate::arr_v3::library_event_for_job(conn, id, "updated") {
                            events.push(event);
                        }
                        let remove_completed = engine_clients::download_controls(conn)
                            .get("removeCompleted")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if remove_completed {
                            match engine_clients::cleanup(config, &client_id) {
                                Ok(()) => notes.push(format!("removed completed job {id} from client")),
                                Err(_) => notes.push(format!(
                                    "imported job {id}; completed client entry could not be removed"
                                )),
                            }
                        }
                    }
                    Err(error) => {
                        let upgrading = unit.get("_upgrade").and_then(Value::as_bool) == Some(true);
                        set_job(
                            conn,
                            id,
                            "blocked",
                            100.0,
                            &format!("The download is ready, but import needs attention: {error}"),
                        )?;
                        if upgrading {
                            let _ = abort_upgrade(conn, id)?;
                            notes.push(format!("upgrade import failed for job {id}; existing copy kept"));
                        } else {
                            notes.push(format!("blocked import {id}"));
                        }
                        transitioned = true;
                    }
                }
            } else {
                let upgrading = unit.get("_upgrade").and_then(Value::as_bool) == Some(true);
                set_job(
                    conn,
                    id,
                    "blocked",
                    100.0,
                    "The download client reported completion without a storage path. Fix the client path mapping, then retry the import.",
                )?;
                if upgrading {
                    let _ = abort_upgrade(conn, id)?;
                    notes.push(format!("upgrade import failed for job {id}; existing copy kept"));
                } else {
                    notes.push(format!("blocked import {id} (no storage path)"));
                }
                transitioned = true;
            }
            continue;
        }
        notes.push(format!("polled job {id}"));
    }
    Ok((transitioned, notes.join("; ")))
}

/// Waiting copy for a search that only saw rejected candidates. The real
/// rejection reason (identity, year, size…) is carried through so the job
/// does not blame the selected profile for a different mismatch.
fn rejected_release_message(reasons: &[String]) -> String {
    if reasons.is_empty() {
        "Matching copies did not meet the selected profile. Stories on Hand checks again automatically.".to_string()
    } else {
        format!(
            "Matching copies were rejected: {}. Stories on Hand checks again automatically.",
            reasons.join("; ")
        )
    }
}

fn skip_local_episode(conn: &Connection, job: &engine::Job) -> Result<bool, String> {
    if job.unit["_upgrade"] == true { return Ok(false); }
    let (Some(season), Some(episode)) = (job.unit["season"].as_i64(), job.unit["episode"].as_i64()) else {
        return Ok(false);
    };
    let title = item(conn, job.catalog_id)?;
    if !matches!(title["kind"].as_str(), Some("tv" | "anime"))
        || !crate::inventory::local_episodes(conn, job.catalog_id, &title).contains(&(season, episode)) {
        return Ok(false);
    }
    set_job(conn, job.id, "available", 100.0, "Episode already present in local inventory.")?;
    Ok(true)
}

/// A qualified home release with no suitable copy stays monitored. Persist the
/// deadline on this exact job, independently of metadata freshness and the
/// short transport-error retry counter. A restart cannot reset the interval.
fn wait_for_movie_copy(conn: &Connection, job: &engine::Job, message: &str) -> Result<(), String> {
    let next = now_secs() + 86_400.0;
    conn.execute("UPDATE acquisition_job SET state='waiting',progress=0,message=?,updated=?,
        unit=json_set(unit,'$._nextMovieSearch',?)
        WHERE id=? AND state='searching' AND detached=0 AND client_id IS NULL AND json_valid(unit)",
        params![message,crate::acquisition::now(),next,job.id]).map_err(|e| e.to_string())?;
    Ok(())
}

fn wake_due_movies(conn: &Connection) -> Result<(), String> {
    let now = now_secs();
    let mut q = conn.prepare("SELECT j.id FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
        WHERE j.detached=0 AND j.client_id IS NULL AND j.state='waiting' AND c.kind='movie'
          AND CASE WHEN json_valid(j.unit) THEN json_extract(j.unit,'$._nextMovieSearch')<=? ELSE 0 END
        ORDER BY j.updated,j.id LIMIT 32").map_err(|e|e.to_string())?;
    let ids=q.query_map([now],|r|r.get::<_,i64>(0)).map_err(|e|e.to_string())?
        .collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?;
    drop(q);
    let mut claimed=0;
    for job in ids {
        if !crate::release_dates::eligible_now(conn,job)? { continue; }
        let changed=conn.execute("UPDATE acquisition_job SET state='retrying',message='Scheduled movie search is due.',updated=?
            WHERE id=? AND detached=0 AND client_id IS NULL AND state='waiting'
              AND json_extract(unit,'$._nextMovieSearch')<=?",params![crate::acquisition::now(),job,now]).map_err(|e|e.to_string())?;
        claimed+=changed;
        if claimed>=5 {break;}
    }
    Ok(())
}

fn search_submit(conn: &Connection, config: &Value) -> Result<Option<String>, String> {
    if config
        .get("indexer_connector")
        .and_then(Value::as_object)
        .is_none()
    {
        return Ok(Some("Prowlarr is not connected; search deferred".into()));
    }
    let Some(job) = engine::next_job(conn, &[])? else {
        return Ok(None);
    };
    if skip_local_episode(conn, &job)? {
        return Ok(Some(format!("skipped local episode for job {}", job.id)));
    }
    // Release-date awareness: a title that has not been released (or has no
    // confirmed date) must never trigger a provider search or grab.
    let today = crate::calendar::today_utc();
    if crate::release_dates::job_gated(conn, job.catalog_id, &job.unit_key, &job.unit) {
        let status = crate::release_dates::evaluate_job(
            conn,
            job.catalog_id,
            &job.unit_key,
            &job.unit,
            &today,
        );
        if status.blocked() {
            set_job(conn, job.id, "unreleased", 0.0, &status.message())?;
            return Ok(Some(format!(
                "job {} parked: {}",
                job.id,
                status.summary()
            )));
        }
    }
    if !indexer_slot(conn)? {
        return Ok(Some("indexer cooldown; search deferred".into()));
    }
    let upgrading = job.unit.get("_upgrade").and_then(Value::as_bool) == Some(true);
    let item = assessable_item(conn, item(conn, job.catalog_id)?, &job.unit)?;
    let upgrade_state: Option<(Value, Value)> = if upgrading {
        let previous: Option<String> = conn
            .query_row(
                "SELECT previous FROM acquisition_upgrade WHERE job_id=?",
                [job.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let old_release_id = previous
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|value| value.get("selected_release").and_then(Value::as_i64));
        let definition = item.get("_quality").cloned();
        match (old_release_id, definition) {
            (Some(old_id), Some(definition)) => {
                let payload: Option<String> = conn
                    .query_row(
                        "SELECT payload FROM acquisition_release WHERE id=? AND job_id=?",
                        params![old_id, job.id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                match payload {
                    Some(payload) => {
                        let old_release: Value =
                            serde_json::from_str(&payload).unwrap_or_else(|_| json!({}));
                        let current = quality_policy::baseline(
                            &definition,
                            &crate::acquisition::assess(
                                &old_release,
                                &item,
                                &job.unit,
                                None,
                            ),
                        );
                        Some((definition, current))
                    }
                    None => None,
                }
            }
            _ => None,
        }
    } else {
        None
    };
    if upgrading && upgrade_state.is_none() {
        let restored = abort_upgrade(conn, job.id)?;
        if !restored {
            set_job(
                conn,
                job.id,
                "available",
                100.0,
                "Existing copy kept; upgrade comparison data was unavailable.",
            )?;
        }
        return Ok(Some(format!("upgrade check skipped for job {}", job.id)));
    }
    if !engine::transition(conn, job.id, JobChange {
        state: Some("searching"), progress: Some(0.0),
        message: Some("Searching connected indexers"), ..Default::default()
    })? { return Ok(None); }
    if item["kind"] == "movie" && !crate::release_dates::eligible_now(conn, job.id)? {
        let status = crate::release_dates::evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, &today);
        let (state, message) = if status.blocked() {
            ("unreleased", status.message())
        } else { ("paused", "Search is no longer eligible.".to_owned()) };
        conn.execute("UPDATE acquisition_job SET state=?,message=?,updated=?
            WHERE id=? AND detached=0 AND state='searching' AND client_id IS NULL",
            params![state,message,crate::acquisition::now(),job.id]).map_err(|e|e.to_string())?;
        return Ok(None);
    }
    let response = engine_clients::search_releases_with(Some(conn), config, &item, &job.unit);
    crate::analytics::record(conn, "search");
    // The HTTP call does not hold a writer lock: cancellation, approval and
    // postponements can all change while the indexer is answering.
    let still_searching: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE id=? AND detached=0 AND state='searching' AND client_id IS NULL)",
        [job.id], |r| r.get(0)).map_err(|e| e.to_string())?;
    if !still_searching { return Ok(None); }
    if !crate::release_dates::approved(conn, job.id)? {
        set_job(conn, job.id, "paused", 0.0, "Awaiting approval")?;
        return Ok(None);
    }
    if crate::release_dates::job_gated(conn, job.catalog_id, &job.unit_key, &job.unit) {
        let status = crate::release_dates::evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, &crate::calendar::today_utc());
        if status.blocked() {
            set_job(conn, job.id, "unreleased", 0.0, &status.message())?;
            crate::release_dates::reclassify_catalog(conn, job.catalog_id, &crate::calendar::today_utc())?;
            return Ok(None);
        }
    }
    let releases = match response {
        Ok(v) => v,
        Err(error) => {
            if upgrading {
                let _ = abort_upgrade(conn, job.id)?;
                return Ok(Some(format!(
                    "upgrade search unavailable for job {}; existing copy kept",
                    job.id
                )));
            }
            defer_retry(conn, job.id, 900)?;
            set_job(
                conn,
                job.id,
                "retrying",
                0.0,
                &format!("{error} Stories on Hand will retry automatically."),
            )?;
            return Ok(Some(format!("search waiting for job {}", job.id)));
        }
    };
    for release in &releases {
        let fp = release_management::fingerprint(release);
        conn.execute("INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?) ON CONFLICT(job_id,fingerprint) DO UPDATE SET payload=excluded.payload",params![job.id,fp,release.to_string()]).map_err(|e|e.to_string())?;
    }
    let has_sab = engine_clients::client_configured_key(config, "sabnzbd")
        || engine_clients::client_configured_key(config, "nzbget");
    let has_qb = engine_clients::client_configured_key(config, "qbittorrent")
        || engine_clients::client_configured_key(config, "transmission")
        || engine_clients::client_configured_key(config, "deluge")
        || engine_clients::client_configured_key(config, "rtorrent");
    let preference: String = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='download-preference'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "usenet-first".into());
    let controls_protocol = engine_clients::download_controls(conn)
        .get("preferredProtocol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut preferred_protocol = if matches!(controls_protocol.as_str(), "torrent" | "usenet") {
        controls_protocol.as_str()
    } else if preference == "torrent-first" {
        "torrent"
    } else {
        "usenet"
    }
    .to_string();
    // A tag-scoped downloader route for the job's title overrides the global
    // protocol preference and may pin a client category. Evaluated from the
    // current tags, so removing the tag drops the route on the next attempt.
    let mut submit_controls = engine_clients::download_controls(conn);
    let job_tags = crate::user_tags::tags_for_catalog_event(conn, job.catalog_id);
    if let Some((protocol, category)) = crate::tag_scopes::download_route_for_tags(conn, &job_tags) {
        preferred_protocol = protocol.clone();
        submit_controls["preferredProtocol"] = json!(protocol);
        if let Some(category) = category {
            let key = if protocol == "torrent" { "qbCategory" } else { "sabCategory" };
            submit_controls[key] = json!(category);
        }
    }
    let mut eligible: Vec<(i64, Value)> = Vec::new();
    let mut saw_candidate = false;
    let mut timing_held = false;
    let mut missing_client = false;
    let mut rejection_reasons: Vec<String> = Vec::new();
    {
        let mut statement = conn
            .prepare("SELECT id,payload FROM acquisition_release WHERE job_id=? AND rejected=0 ORDER BY id")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([job.id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (release_id, text) = row.map_err(|e| e.to_string())?;
            saw_candidate = true;
            let release: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(_) => {
                    conn.execute("UPDATE acquisition_release SET rejected=1 WHERE id=?", [release_id])
                        .map_err(|e| e.to_string())?;
                    continue;
                }
            };
            if release
                .pointer("/assessment/eligible")
                .and_then(Value::as_bool)
                == Some(true)
            {
                if let Some((definition, current)) = &upgrade_state {
                    let candidate = quality_policy::baseline(
                        definition,
                        release.get("assessment").unwrap_or(&Value::Null),
                    );
                    if !quality_policy::better(definition, current, &candidate) {
                        conn.execute(
                            "UPDATE acquisition_release SET rejected=1 WHERE id=?",
                            [release_id],
                        )
                        .map_err(|e| e.to_string())?;
                        continue;
                    }
                }
                let protocol = release.get("protocol").and_then(Value::as_str).unwrap_or("");
                let client_ready = match protocol {
                    "usenet" => has_sab,
                    "torrent" => has_qb,
                    _ => false,
                };
                if client_ready {
                    eligible.push((release_id, release));
                } else {
                    // Leave the release available: the user may connect the
                    // matching download client later instead of losing it.
                    missing_client = true;
                }
                continue;
            }
            if release
                .pointer("/assessment/timingHeld")
                .and_then(Value::as_bool)
                == Some(true)
            {
                // Delay-held releases become eligible later; do not burn them.
                timing_held = true;
                continue;
            }
            // This copy does not meet the selected profile. Reject it so the
            // next search can consider the rest of the candidate list instead
            // of picking the same ineligible release forever.
            // Remember why it was rejected so the waiting message can name the
            // real reason (identity, year, size…) instead of blaming the profile.
            if let Some(reasons) = release.pointer("/assessment/reasons").and_then(Value::as_array) {
                for reason in reasons.iter().filter_map(Value::as_str) {
                    let reason = reason.trim();
                    if !reason.is_empty()
                        && rejection_reasons.len() < 3
                        && !rejection_reasons.iter().any(|existing| existing == reason)
                    {
                        rejection_reasons.push(reason.to_string());
                    }
                }
            }
            conn.execute("UPDATE acquisition_release SET rejected=1 WHERE id=?", [release_id])
                .map_err(|e| e.to_string())?;
        }
    }
    eligible.sort_by(|left, right| {
        let protocol = |release: &Value| {
            release
                .get("protocol")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let pref = |release: &Value| if protocol(release) == preferred_protocol.as_str() { 0 } else { 1 };
        let rank = |release: &Value| {
            release
                .pointer("/assessment/qualityRank")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let score = |release: &Value| {
            release
                .pointer("/assessment/score")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        if upgrade_state.is_some() {
            rank(&right.1)
                .cmp(&rank(&left.1))
                .then_with(|| score(&right.1).cmp(&score(&left.1)))
                .then_with(|| pref(&left.1).cmp(&pref(&right.1)))
                .then_with(|| left.0.cmp(&right.0))
        } else {
            pref(&left.1)
                .cmp(&pref(&right.1))
                .then_with(|| score(&right.1).cmp(&score(&left.1)))
                .then_with(|| left.0.cmp(&right.0))
        }
    });
    // Per-indexer daily grab limits: skip releases whose native indexer has
    // already used today's grab budget so the next eligible release can win.
    let native_indexers = config
        .get("native_indexers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let usage_day = crate::indexer_ops::today();
    eligible.retain(|(_, release)| {
        let Some(indexer_id) = release.get("indexerId").and_then(Value::as_i64) else {
            return true;
        };
        let Some(indexer) = native_indexers
            .iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(indexer_id))
        else {
            return true;
        };
        let limit = indexer.get("grabLimit").and_then(Value::as_i64).unwrap_or(0);
        crate::indexer_ops::usage_allows(conn, indexer_id, "grabs", limit, &usage_day)
    });
    let Some((release_id, release)) = eligible.into_iter().next() else {
        if upgrading {
            let _ = abort_upgrade(conn, job.id)?;
            return Ok(Some(format!(
                "upgrade checked for job {}; existing copy kept",
                job.id
            )));
        }
        if timing_held {
            set_job(
                conn,
                job.id,
                "waiting",
                0.0,
                "A matching release is inside its release delay window. Stories on Hand will pick it up when the delay ends.",
            )?;
            return Ok(Some(format!("timing-held release for job {}", job.id)));
        }
        if missing_client {
            set_job(
                conn,
                job.id,
                "waiting",
                0.0,
                "A matching release was found, but no download client is connected for its protocol. Connect SABnzbd/NZBGet or qBittorrent/Transmission in Connections.",
            )?;
            return Ok(Some(format!("missing download client for job {}", job.id)));
        }
        if item["kind"] == "movie" && job.unit["manual"] != true {
            let reason = if saw_candidate { rejected_release_message(&rejection_reasons) }
                else { "No eligible copy yet. Monitoring continues.".to_string() };
            wait_for_movie_copy(conn, &job, &reason)?;
            return Ok(Some(format!("movie search scheduled for the next day on job {}",job.id)));
        }
        if saw_candidate {
            let message = rejected_release_message(&rejection_reasons);
            set_job(conn, job.id, "waiting", 0.0, &message)?;
            return Ok(Some(format!("no eligible release for job {}", job.id)));
        }
        // Every candidate from the latest search is already rejected (for
        // example a failed download). Keep a retrying job in the retry queue
        // instead of demoting it to the slower wanted-search cooldown.
        if job.state == "retrying" {
            defer_retry(conn, job.id, 21600)?;
            set_job(
                conn,
                job.id,
                "retrying",
                0.0,
                "No new eligible release found. Stories on Hand will retry automatically.",
            )?;
            return Ok(Some(format!("no eligible release for job {}", job.id)));
        }
        set_job(
            conn,
            job.id,
            "waiting",
            0.0,
            "No matching copy found yet. Stories on Hand checks again automatically.",
        )?;
        return Ok(Some(format!("no release for job {}", job.id)));
    };
    if skip_local_episode(conn, &job)? {
        return Ok(Some(format!("skipped local episode for job {}", job.id)));
    }
    if !engine::transition(
        conn,
        job.id,
        JobChange {
            state: Some("submitting"),
            selected_release: Some(Some(release_id)),
            message: Some("Sending the selected release"),
            ..Default::default()
        },
    )? { return Ok(None); }
    // Per-indexer seed goals override the global download controls for the
    // chosen release (0 keeps the global/client default).
    if let Some(indexer) = release
        .get("indexerId")
        .and_then(Value::as_i64)
        .and_then(|indexer_id| native_indexers.iter().find(|row| row.get("id").and_then(Value::as_i64) == Some(indexer_id)))
    {
        let ratio = indexer.get("seedRatioGoal").and_then(Value::as_f64).unwrap_or(0.0);
        if ratio > 0.0 && ratio <= 100.0 {
            submit_controls["seedRatio"] = json!((ratio * 10.0).round() / 10.0);
        }
        let hours = indexer.get("seedTimeGoal").and_then(Value::as_i64).unwrap_or(0);
        if hours > 0 && hours <= 87_600 {
            submit_controls["seedTime"] = json!(hours);
        }
    }
    // Approvals and release metadata may change after searching or while
    // choosing a release. Claim the exact generation before client dispatch.
    if item["kind"] == "movie" && !crate::release_dates::eligible_now(conn, job.id)? {
        let status = crate::release_dates::evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, &crate::calendar::today_utc());
        let (state, reason) = if status.blocked() {
            ("unreleased", status.message())
        } else { ("paused", String::from("Submission is no longer eligible.")) };
        conn.execute("UPDATE acquisition_job SET state=?,message=?,selected_release=NULL,updated=?
            WHERE id=? AND detached=0 AND state='submitting' AND client_id IS NULL AND selected_release=?",
            params![state,reason,crate::acquisition::now(),job.id,release_id]).map_err(|e|e.to_string())?;
        return Ok(None);
    }
    match engine_clients::submit_with_controls(config, &release, job.id, &submit_controls) {
        Ok(client) => {
            if let Some(indexer) = release
                .get("indexerId")
                .and_then(Value::as_i64)
                .and_then(|indexer_id| native_indexers.iter().find(|row| row.get("id").and_then(Value::as_i64) == Some(indexer_id)))
            {
                let indexer_id = indexer.get("id").and_then(Value::as_i64).unwrap_or(0);
                let name = indexer.get("name").and_then(Value::as_str).unwrap_or("Indexer");
                crate::indexer_ops::consume_usage(conn, indexer_id, name, "grabs", 0, &usage_day);
            }
            engine::transition(
                conn,
                job.id,
                JobChange {
                    state: Some("downloading"),
                    client_id: Some(Some(&client)),
                    progress: Some(0.0),
                    message: Some("Downloading with configured client"),
                    ..Default::default()
                },
            )?;
            release_management::record(conn, job.id, Some(release_id), "grabbed");
            Ok(Some(format!("submitted job {}", job.id)))
        }
        Err(error @ crate::services::ServiceError::SubmissionUncertain(_)) => {
            set_job(conn,job.id,"uncertain",0.0,"The client did not confirm submission. Check it before retrying to avoid duplicates.")?;
            Ok(Some(format!("uncertain submission {}: {error}", job.id)))
        }
        Err(error @ crate::services::ServiceError::DownloadClientUnavailable(_)) => {
            // The selected release is not bad; keep it for the next attempt
            // once the client connection is reachable again.
            defer_retry(conn, job.id, 1800)?;
            set_job(
                conn,
                job.id,
                "retrying",
                0.0,
                &format!("The download client is unavailable; the selected release is kept for retry: {error}"),
            )?;
            Ok(Some(format!("client unavailable for job {}", job.id)))
        }
        Err(error) => {
            conn.execute(
                "UPDATE acquisition_release SET rejected=1,failed_at=? WHERE id=?",
                params![crate::acquisition::now(), release_id],
            )
            .map_err(|e| e.to_string())?;
            release_management::record(conn, job.id, Some(release_id), "failed");
            defer_retry(conn, job.id, 900)?;
            set_job(
                conn,
                job.id,
                "retrying",
                0.0,
                &format!("The provider or client rejected this copy: {error}"),
            )?;
            Ok(Some(format!("rejected submission {}", job.id)))
        }
    }
}
fn wanted(conn: &Connection) -> Result<usize, String> {
    let interval = std::env::var("SOH_ACQUISITION_WANTED_SECONDS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(21600.0);
    let last: Option<f64> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='wanted-last-check'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .and_then(|v| v.parse().ok());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    if last.is_some_and(|v| now - v < interval) {
        return Ok(0);
    };
    conn.execute("INSERT INTO engine_setting(key,value) VALUES('wanted-last-check',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[now.to_string()]).map_err(|e|e.to_string())?;
    conn.execute("UPDATE acquisition_job SET state='retrying',message='Automatic wanted search is due.',updated=? WHERE id IN (SELECT id FROM acquisition_job WHERE detached=0 AND client_id IS NULL AND state='waiting' AND CASE WHEN json_valid(unit) THEN json_extract(unit,'$._nextMovieSearch') IS NULL ELSE 0 END ORDER BY updated LIMIT 5)",[now]).map_err(|e|e.to_string())
}

/// Expand queued TV/anime title jobs into per-episode jobs using the stored
/// season catalog (season number and episode count). The expanded title job is
/// kept as a summary row while each episode is searched and imported
/// independently, matching the library's per-episode progress model.
fn expand_title_jobs(conn: &Connection) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id,request_id,catalog_id,unit,language_key,scope_key
             FROM acquisition_job
             WHERE detached=0 AND unit_key='title' AND state IN ('queued','retrying')
             ORDER BY id LIMIT 2",
        )
        .map_err(|e| e.to_string())?;
    let candidates = stmt
        .query_map([], |row| {
            let text: String = row.get(3)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, i64>(2)?,
                serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({})),
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    for (job_id, request_id, catalog_id, unit, language_key, scope_key) in candidates {
        let Some(request_id) = request_id else { continue };
        let (kind, title, meta_text): (String, String, String) = conn
            .query_row(
                "SELECT kind,title,metadata FROM catalog WHERE id=?",
                [catalog_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| e.to_string())?;
        if !matches!(kind.as_str(), "tv" | "anime") {
            continue;
        }
        let Ok(item) = serde_json::from_str::<Value>(&meta_text) else {
            continue;
        };
        let Some(seasons) = item.get("seasonList").and_then(Value::as_array) else {
            continue;
        };
        let scope = unit.get("_tvScope");
        let mode = scope
            .and_then(|value| value.get("mode"))
            .and_then(Value::as_str)
            .unwrap_or("all");
        let include_specials = scope
            .and_then(|value| value.get("includeSpecials"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let selected: Vec<i64> = scope
            .and_then(|value| value.get("seasons"))
            .and_then(Value::as_array)
            .map(|rows| rows.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let mut planned: Vec<(i64, i64)> = Vec::new();
        for season in seasons {
            let Some(number) = season.get("number").and_then(Value::as_i64) else {
                continue;
            };
            if number == 0 && !include_specials && mode != "selected" {
                continue;
            }
            if mode == "selected" && !selected.contains(&number) {
                continue;
            }
            let count = season
                .get("episodeCount")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, 2000);
            for episode in 1..=count {
                planned.push((number, episode));
            }
        }
        if planned.is_empty() {
            continue;
        }
        let now = crate::acquisition::now();
        let today = crate::calendar::today_utc();
        conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
        let result = (|| -> Result<usize, String> {
            // The season set identifies the plan, not an individual episode.
            // Replace only this plan's subscribers' links, atomically, leaving
            // their jobs available for reuse until the new links are in place.
            let scope_key = scope_key.split("|seasons:").next().unwrap_or_default();
            conn.execute(
                "DELETE FROM job_subscription WHERE request_id IN
                 (SELECT request_id FROM job_subscription WHERE job_id=?) AND job_id IN
                 (SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key GLOB 's[0-9]*e[0-9]*')",
                params![job_id, catalog_id],
            ).map_err(|e| e.to_string())?;
            let mut created_count = 0usize;
            crate::episode_numbering::initialize(conn)?;
            let local = crate::inventory::local_episodes(conn, catalog_id, &item);
            for (season, episode) in &planned {
                // A plan establishes coordinates, not verified provider IDs or aliases.
                // Keep them atomic with the jobs and never overwrite a saved mapping.
                conn.execute(
                    "INSERT INTO episode_numbering(catalog_id,season,episode,payload) VALUES(?,?,?,?)
                     ON CONFLICT(catalog_id,season,episode) DO NOTHING",
                    params![catalog_id, season, episode, json!({
                        "season": season, "episode": episode, "source": "plan"
                    }).to_string()],
                ).map_err(|e| e.to_string())?;
                if local.contains(&(*season, *episode)) {
                    continue;
                }
                let unit_key = format!("s{:02}e{:02}", season, episode);
                let mut child_unit = unit.clone();
                if let Some(object) = child_unit.as_object_mut() {
                    object.insert("key".into(), json!(unit_key));
                    object.insert("season".into(), json!(season));
                    object.insert("episode".into(), json!(episode));
                    object.insert("name".into(), json!(""));
                    object.insert("dateUnique".into(), json!(false));
                }
                let existing: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM acquisition_job WHERE catalog_id=?1 AND unit_key=?2
                         AND language_key=?3 AND detached=0 AND (scope_key=?4 OR
                         instr(scope_key,?4 || '|seasons:')=1)
                         ORDER BY (state='available') DESC,id LIMIT 1",
                        params![catalog_id, unit_key, language_key, scope_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let child_id = if let Some(existing) = existing {
                    existing
                } else {
                    // Episodes that have not aired yet start parked so they
                    // never trigger an early search; reclassify promotes them
                    // when their air date passes.
                    let status = crate::release_dates::evaluate_job(
                        conn,
                        catalog_id,
                        &unit_key,
                        &child_unit,
                        &today,
                    );
                    let (child_state, child_message) = if status.blocked() {
                        ("unreleased", status.message())
                    } else {
                        ("queued", String::new())
                    };
                    conn.query_row(
                        "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated,language_key,scope_key,state,message)
                         VALUES(?,?,?,?,?,?,?,?,?) RETURNING id",
                        params![request_id, catalog_id, unit_key, child_unit.to_string(), now, language_key, scope_key, child_state, child_message],
                        |row| row.get(0),
                    )
                    .map_err(|e| e.to_string())?
                };
                conn.execute(
                    "INSERT OR IGNORE INTO job_subscription(request_id,job_id)
                     SELECT request_id,? FROM job_subscription WHERE job_id=?
                     UNION SELECT ?,? WHERE NOT EXISTS (SELECT 1 FROM job_subscription WHERE job_id=?)",
                    params![child_id, job_id, request_id, child_id, job_id],
                )
                .map_err(|e| e.to_string())?;
                created_count += 1;
            }
            conn.execute(
                "UPDATE acquisition_job SET detached=1 WHERE catalog_id=? AND unit_key GLOB 's[0-9]*e[0-9]*'
                 AND NOT EXISTS (SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)",
                [catalog_id],
            ).map_err(|e| e.to_string())?;
            let mut expanded_unit = unit.clone();
            if let Some(object) = expanded_unit.as_object_mut() {
                object.insert("seasons".into(), json!([]));
                object.insert("expanded".into(), json!(planned.len()));
                object.insert("seasonCounts".into(), json!({}));
            }
            conn.execute(
                "UPDATE acquisition_job SET state='expanded',message=?,unit=?,updated=? WHERE id=?",
                params![
                    format!("{created_count} episodes scheduled."),
                    expanded_unit.to_string(),
                    now,
                    job_id
                ],
            )
            .map_err(|e| e.to_string())?;
            crate::notifications::job_event(conn, job_id, "expanded")?;
            let _ = title;
            Ok(created_count)
        })();
        match result {
            Ok(count) => {
                conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
                notes.push(format!("expanded job {job_id} into {count} episodes"));
            }
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(error);
            }
        }
    }
    Ok((!notes.is_empty()).then(|| notes.join("; ")))
}

/// Release-date maintenance run at the start of every acquisition tick:
/// 1. refresh stored release fields (throttled) so SQL can sort by date;
/// 2. fetch missing TMDB release dates for movies that are parked or queued;
/// 3. reclassify jobs: unreleased titles park, released titles queue.
/// Returns a note when anything changed.
fn release_tick(conn: &Connection, config: &Value) -> Result<Option<String>, String> {
    let mut notes: Vec<String> = Vec::new();
    let now = now_secs();
    let last: Option<f64> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='release-sync-at'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .and_then(|v| v.parse().ok());
    if last.is_none_or(|v| now - v >= 300.0) {
        let _ = conn.execute(
            "INSERT INTO engine_setting(key,value) VALUES('release-sync-at',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [now.to_string()],
        );
        let refreshed = crate::release_dates::sync_all(conn)?;
        if refreshed > 0 {
            notes.push(format!("{refreshed} release dates refreshed"));
        }
    }
    if let Ok(Some(fetched)) = refresh_movie_release_dates(conn, config) {
        notes.push(fetched);
    }
    let today = crate::calendar::today_utc();
    let reclass = crate::release_dates::reclassify(conn, &today)?;
    if !reclass.demoted.is_empty() {
        notes.push(format!("{} jobs parked for release date", reclass.demoted.len()));
    }
    if !reclass.promoted.is_empty() {
        notes.push(format!("{} jobs released to the queue", reclass.promoted.len()));
    }
    Ok((!notes.is_empty()).then(|| notes.join("; ")))
}

/// Fetch TMDB release dates for a few movies that are waiting on a date and
/// have never been checked (or were checked over a day ago). Bounded so a
/// tick never blocks on more than three provider calls.
fn refresh_movie_release_dates(
    conn: &Connection,
    config: &Value,
) -> Result<Option<String>, String> {
    let key = config
        .get("tmdb_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if key.is_empty() {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT c.id, c.metadata, CAST(c.provider_id AS TEXT) FROM catalog c
             JOIN acquisition_job j ON j.catalog_id=c.id
             WHERE c.kind='movie' AND c.provider='tmdb' AND j.detached=0
               AND (j.state IN ('unreleased','queued','retrying','waiting') OR (j.state='available'
                    AND EXISTS(SELECT 1 FROM acquisition_upgrade_check u WHERE u.job_id=j.id)))
             ORDER BY CASE WHEN json_valid(c.metadata) THEN COALESCE(json_extract(c.metadata,'$.releaseDatesRetryAt'),
                json_extract(c.metadata,'$.releaseDatesCheckedAt') + 86400, 0) ELSE 0 END,c.id LIMIT 80",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, Value)> = stmt
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let raw: String = row.get(1)?;
            let mut item = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({}));
            crate::movie_availability::bind_movie(&mut item, &row.get::<_, String>(2)?);
            Ok((id, item))
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();
    let now = now_secs() as i64;
    let (_, country) = crate::release_dates::policy(conn);
    let candidates: Vec<i64> = rows
        .into_iter()
        .filter(|(_, meta)| crate::movie_availability::next_check(meta, &country, now) <= now)
        .map(|(id, _)| id)
        .take(3)
        .collect();
    if candidates.is_empty() {
        return Ok(None);
    }
    let catalog = crate::catalog::Catalog::new(key);
    let mut fetched = 0usize;
    for id in candidates {
        match crate::catalog_store::hydrate_release_dates(conn, id, &catalog) {
            Ok(Some(_)) => {
                let _ = crate::release_dates::refresh_catalog(conn, id);
                fetched += 1;
            }
            Ok(None) | Err(_) => {
                // The hydrator records retry backoff without renewing the old positive timestamp.
                crate::release_dates::refresh_catalog(conn, id)?;
            }
        }
    }
    Ok((fetched > 0).then(|| format!("{fetched} movie release dates fetched from TMDB")))
}

pub fn tick(conn: &Connection, config: &Value) -> Result<String, String> {
    tick_with_events(conn, config).map(|(message, _events)| message)
}

/// Same as [`tick`], also returning the live-event feed payloads for library
/// changes that happened during this tick (imports that reached `available`).
/// Callers forward them to the SignalR analogue for Bazarr library sync.
pub fn tick_with_events(conn: &Connection, config: &Value) -> Result<(String, Vec<Value>), String> {
    let mut events: Vec<Value> = Vec::new();
    engine::initialize(conn)?;
    if !engine::downloads_enabled(conn)? {
        return Ok(("skipped: acquisition disabled".into(), events));
    }
    if config
        .pointer("/engine/configured")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Ok(("skipped: engine disabled".into(), events));
    }
    let release_message = release_tick(conn, config)?;
    let expansion_message = expand_title_jobs(conn)?;
    let (_polled, poll_message) = poll_active_collect(conn, config, &mut events)?;
    // A transfer that just failed can have become ineligible while in flight.
    if _polled { crate::release_dates::reclassify(conn,&crate::calendar::today_utc())?; }
    let upgrade_message = handle_due_upgrade(conn)?;
    wake_due_movies(conn)?;
    let search_message = search_submit(conn, config)?;
    let mut notes: Vec<String> = Vec::new();
    for item in [
        release_message,
        expansion_message,
        Some(poll_message).filter(|value| !value.is_empty()),
        upgrade_message,
        search_message,
    ]
    .into_iter()
    .flatten()
    {
        notes.push(item);
    }
    if !notes.is_empty() {
        return Ok((notes.join("; "), events));
    }
    let count = wanted(conn)?;
    Ok((
        if count > 0 {
            format!("queued {count} wanted searches")
        } else {
            "idle: no acquisition job due".into()
        },
        events,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn rejection_message_names_the_actual_reason() {
        let reasons = vec!["Movie year is missing or different".to_string()];
        let message = rejected_release_message(&reasons);
        assert!(
            message.contains("Movie year is missing or different"),
            "{message}"
        );
        assert!(!message.contains("profile"), "{message}");
        assert_eq!(
            rejected_release_message(&[]),
            "Matching copies did not meet the selected profile. Stories on Hand checks again automatically."
        );
        let multiple = rejected_release_message(&[
            "Movie year is missing or different".into(),
            "Outside the 100 GB movie limit".into(),
        ]);
        assert!(
            multiple.contains("Movie year is missing or different; Outside the 100 GB movie limit"),
            "{multiple}"
        );
    }

    #[test]
    fn scanned_episodes_drive_seasons_posters_and_duplicate_prevention() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER,owner_id INTEGER);
             INSERT INTO request VALUES(5,2,1);",
        ).unwrap();
        let mut item = json!({"kind":"tv","ref":"tmdb:tv:77","catalogId":2,"seasonList":[
            {"number":1,"episodeCount":13},{"number":2,"episodeCount":18},{"number":3,"episodeCount":9,"airDate":"2099-01-05"}]});
        conn.execute("INSERT INTO catalog VALUES(2,'tv','Example',?,'tmdb','77')", [item.to_string()]).unwrap();
        engine::initialize(&conn).unwrap();
        crate::notifications::initialize(&conn).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut manifest = Vec::new();
        for (season, count) in [(1, 13), (2, 18)] {
            for episode in 1..=count {
                let key = format!("s{season:02}e{episode:02}");
                let file = root.join(format!("Example.{key}.mkv"));
                std::fs::write(&file, b"fixture").unwrap();
                manifest.push(json!({"kind":"tv","refs":[format!("tmdb:tv:77:{key}")],"paths":[file]}));
            }
        }
        manifest.push(manifest[0].clone());
        manifest.push(json!({"kind":"tv","refs":["tmdb:tv:777:s03e01","tmdb:tv:77:s03e99"],"paths":manifest[0]["paths"]}));
        let rows = crate::inventory::validate_manifest(&serde_json::to_vec(&manifest).unwrap(), &[root], |p| {
            p.canonicalize().ok().filter(|path| path.is_file())
        }).unwrap();
        crate::inventory::Inventory::new(&conn).unwrap().refresh_source("manifest", &rows, true, false, "now", &[]).unwrap();
        let detail = crate::library_breakdown::breakdown(&conn, 2).unwrap();
        assert_eq!(detail["summary"]["available"], 31);
        assert_eq!(detail["summary"]["total"], 40);
        if std::env::var_os("SOH_VERIFY_RENDERER").is_some() {
            let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/season-renderer.mjs");
            let result = std::process::Command::new("node").arg(script).arg(detail.to_string()).status().unwrap();
            assert!(result.success(), "season detail renderer did not match scanned inventory");
        }
        for (index, count) in [13, 18, 0].into_iter().enumerate() {
            assert_eq!(detail["items"][index]["availableEpisodes"], count);
        }
        crate::search::annotate_items(&conn, std::slice::from_mut(&mut item));
        assert_eq!(item["availability"], "partial");
        conn.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(5,2,'title','{}','0')", []).unwrap();
        for _ in 0..2 {
            conn.execute("UPDATE acquisition_job SET state='queued' WHERE unit_key='title'", []).unwrap();
            expand_title_jobs(&conn).unwrap().unwrap();
            let active: i64 = conn.query_row("SELECT COUNT(*) FROM acquisition_job WHERE detached=0 AND unit_key!='title'", [], |r| r.get(0)).unwrap();
            assert_eq!(active, 9);
            let premature: i64 = conn.query_row("SELECT COUNT(*) FROM acquisition_job WHERE unit_key LIKE 's03%' AND state!='unreleased'", [], |r| r.get(0)).unwrap();
            assert_eq!(premature, 0);
            let owned: i64 = conn.query_row("SELECT COUNT(*) FROM acquisition_job WHERE unit_key LIKE 's0_e%' AND unit_key NOT LIKE 's03%'", [], |r| r.get(0)).unwrap();
            assert_eq!(owned, 0);
        }
        conn.execute("UPDATE acquisition_job SET state='importing' WHERE unit_key='s03e01'", []).unwrap();
        let detail = crate::library_breakdown::breakdown(&conn, 2).unwrap();
        assert_eq!(detail["summary"]["available"], 31);
        assert_eq!(detail["items"][2]["missingEpisodes"], 9);
        assert_eq!(detail["items"][2]["monitored"], false);
        assert_eq!(detail["items"][2]["queuedEpisodes"], 0);
        // A file arrives between planning and retry. No network client is configured.
        conn.execute("UPDATE acquisition_job SET state='retrying' WHERE unit_key='s03e02'", []).unwrap();
        conn.execute("UPDATE acquisition_job SET state='unreleased' WHERE unit_key LIKE 's03%' AND unit_key!='s03e02'", []).unwrap();
        let path = dir.path().join("Example.s03e02.mkv");
        std::fs::write(&path, b"fixture").unwrap();
        manifest.push(json!({"kind":"tv","refs":["tmdb:tv:77:s03e02"],"paths":[path]}));
        let refreshed = crate::inventory::validate_manifest(&serde_json::to_vec(&manifest).unwrap(), &[dir.path().canonicalize().unwrap()], |p| {
            p.canonicalize().ok().filter(|path| path.is_file())
        }).unwrap();
        crate::inventory::Inventory::new(&conn).unwrap().refresh_source("manifest", &refreshed, true, false, "later", &[]).unwrap();
        let outcome = search_submit(&conn, &json!({"indexer_connector":{}})).unwrap().unwrap();
        assert!(outcome.contains("skipped local episode"), "{outcome}");
        assert!(engine::next_job(&conn, &[]).unwrap().is_none());
        assert_eq!(crate::library_breakdown::breakdown(&conn, 2).unwrap()["summary"]["available"], 32);
    }

    #[test]
    fn tv_title_job_expands_into_episode_jobs() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);
             INSERT INTO catalog VALUES(2,'tv','Example Show','{\"seasonList\":[{\"number\":0,\"episodeCount\":1},{\"number\":1,\"episodeCount\":2},{\"number\":2,\"episodeCount\":1}]}');
             INSERT INTO request VALUES(5,2);",
        )
        .unwrap();
        engine::initialize(&conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE request ADD COLUMN created_at TEXT DEFAULT '';
             CREATE TABLE IF NOT EXISTS request_state(request_id INTEGER PRIMARY KEY, state TEXT);",
        ).unwrap();
        crate::episode_numbering::initialize(&conn).unwrap();
        crate::notifications::initialize(&conn).unwrap();
        engine::set_downloads_enabled(&conn, true).unwrap();
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(5,2,'title','{\"manual\":false}','0')",
            [],
        )
        .unwrap();
        let message = expand_title_jobs(&conn).unwrap().unwrap();
        assert!(message.contains("expanded job"), "{message}");
        let state: String = conn
            .query_row(
                "SELECT state FROM acquisition_job WHERE catalog_id=2 AND unit_key='title'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "expanded");
        let episodes = crate::arr_v3::episodes(&conn, Some(5), None);
        assert_eq!(episodes.as_array().unwrap().len(), 3, "fresh expansion: {episodes}");
        assert_eq!(episodes[0]["seasonNumber"], 1);
        assert_eq!(episodes[0]["episodeNumber"], 1);
        assert_eq!(episodes[2]["seasonNumber"], 2);
        // A second expansion must not replace user mappings or duplicate episodes.
        conn.execute(
            "UPDATE episode_numbering SET payload=? WHERE catalog_id=2 AND season=1 AND episode=1",
            [r#"{"canonicalId":111,"absolute":42}"#],
        ).unwrap();
        conn.execute("UPDATE acquisition_job SET state='queued' WHERE unit_key='title'", []).unwrap();
        expand_title_jobs(&conn).unwrap();
        assert_eq!(crate::arr_v3::episodes(&conn, Some(5), None), episodes);
        let mapped = crate::episode_numbering::apply(&conn, 2, &json!({"season":1,"episode":1})).unwrap();
        assert_eq!(mapped["absolute"], 42);
        let unmapped = crate::episode_numbering::apply(&conn, 2, &json!({"season":1,"episode":2})).unwrap();
        assert!(unmapped.get("episodeId").is_none());
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM acquisition_job WHERE catalog_id=2 AND unit_key IN ('s01e01','s01e02','s02e01')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 3);
        let unit: String = conn
            .query_row(
                "SELECT unit FROM acquisition_job WHERE catalog_id=2 AND unit_key='s02e01'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let unit: Value = serde_json::from_str(&unit).unwrap();
        assert_eq!(unit["season"], json!(2));
        assert_eq!(unit["episode"], json!(1));
    }

    #[test]
    fn import_sidecars_copies_only_configured_matching_files() {
        let dir = std::env::temp_dir().join(format!("soh-sidecar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let source_dir = dir.join("download");
        let target_dir = dir.join("library");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&target_dir).unwrap();
        let source = source_dir.join("Movie.2020.mkv");
        let target = target_dir.join("Movie (2020).mkv");
        fs::write(&source, b"video-bytes").unwrap();
        fs::write(&target, b"video-bytes").unwrap();
        fs::write(source_dir.join("Movie.2020.srt"), b"subs").unwrap();
        fs::write(source_dir.join("Movie.2020.en.ass"), b"styled").unwrap();
        fs::write(source_dir.join("Movie.2020.nfo"), b"nfo").unwrap();
        fs::write(source_dir.join("Other.srt"), b"other").unwrap();
        let copied = import_sidecars(&source, &target, &["srt".into(), "ass".into()]).unwrap();
        assert_eq!(copied.len(), 2);
        assert!(target_dir.join("Movie (2020).srt").is_file());
        assert!(target_dir.join("Movie (2020).en.ass").is_file());
        assert!(!target_dir.join("Movie (2020).nfo").exists());
        // Existing destination sidecars are kept untouched.
        fs::write(target_dir.join("Movie (2020).srt"), b"existing-subs").unwrap();
        let again = import_sidecars(&source, &target, &["srt".into()]).unwrap();
        assert!(again.is_empty());
        assert_eq!(fs::read(target_dir.join("Movie (2020).srt")).unwrap(), b"existing-subs");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_backoff_grows_with_attempts_and_indexer_cooldown_is_global() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);",
        )
        .unwrap();
        engine::initialize(&conn).unwrap();
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,updated) VALUES(1,1,1,'title','{}','retrying','0')",
            [],
        )
        .unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        defer_retry(&conn, 1, 21600).unwrap();
        let first: Value = serde_json::from_str(&conn.query_row("SELECT unit FROM acquisition_job WHERE id=1", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
        let first_due = first["_retryAfter"].as_f64().unwrap();
        assert!((first_due - (now + 21600.0)).abs() < 60.0, "{first_due}");
        assert_eq!(first["_retryCount"], 1);
        defer_retry(&conn, 1, 21600).unwrap();
        let second: Value = serde_json::from_str(&conn.query_row("SELECT unit FROM acquisition_job WHERE id=1", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
        let second_due = second["_retryAfter"].as_f64().unwrap();
        assert!((second_due - (now + 43200.0)).abs() < 60.0, "{second_due}");
        assert_eq!(second["_retryCount"], 2);
        assert!(indexer_slot(&conn).unwrap());
        assert!(!indexer_slot(&conn).unwrap());
    }

    #[test]
    fn poll_parks_retired_legacy_client_with_diagnostic() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);",
        )
        .unwrap();
        engine::initialize(&conn).unwrap();
        engine::set_downloads_enabled(&conn, true).unwrap();
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,client_id,selected_release,progress,imported,updated) VALUES(1,1,1,'chapter-1221','{}','importing','suwayomi:1221',5,100.0,'{\"files\":[\"Manga/Chapter 1.cbz\"]}','old')",
            [],
        )
        .unwrap();
        let config = json!({
            "download_clients": {
                "sabnzbd": {"url": "http://127.0.0.1:1"},
                "qbittorrent": {"url": "http://127.0.0.1:1"}
            }
        });
        let (transitioned, notes) = poll_active(&conn, &config).unwrap();
        assert!(transitioned, "{notes}");
        assert!(notes.contains("blocked unsupported client job 1"), "{notes}");
        let row: (String, String, Option<String>, Option<i64>, String) = conn
            .query_row(
                "SELECT state,message,client_id,selected_release,imported FROM acquisition_job WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row.0, "blocked");
        assert!(row.1.contains("legacy Suwayomi"), "{}", row.1);
        assert_eq!(row.2.as_deref(), Some("suwayomi:1221"));
        assert_eq!(row.3, Some(5));
        assert!(row.4.contains("Manga/Chapter 1.cbz"), "{}", row.4);
        // The parked job is no longer polled, so it cannot starve active slots.
        let (transitioned, _) = poll_active(&conn, &config).unwrap();
        assert!(!transitioned);
    }

    #[test]
    fn placement_uses_configured_root_per_media_type() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let root_for = |name: &str| {
            let path = base.join(name);
            fs::create_dir_all(&path).unwrap();
            path.to_string_lossy().to_string()
        };
        let roots = [
            ("Movies", root_for("movies"), "movie"),
            ("Kids Movies", root_for("movies-kids"), "movie"),
            ("Asian Movies", root_for("movies-asian"), "movie"),
            ("TV Shows", root_for("tv"), "tv"),
            ("Anime", root_for("anime"), "anime"),
            ("Asian TV", root_for("asian-tv"), "tv"),
        ];
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT,profile_id INTEGER,routing_tags TEXT NOT NULL DEFAULT '[]');").unwrap();
        for (index, (name, path, kind)) in roots.iter().enumerate() {
            conn.execute(
                "INSERT INTO library_folder(id,name,path,kind,profile_id,routing_tags) VALUES(?,?,?,?,NULL,'[]')",
                params![index as i64 + 1, name, path, kind],
            )
            .unwrap();
        }
        // Asian Movies carries a routing rule; a generic destination still routes there.
        conn.execute("UPDATE library_folder SET routing_tags='[\"origin:KR\"]' WHERE name='Asian Movies'", []).unwrap();
        let config = json!({"engine": {"configured": true, "import_mode": "shared-library", "library_root": base}});

        let movie = json!({"kind": "movie", "title": "The Odyssey", "year": 2026, "imdbId": "tt33764258", "destination": "Movies", "catalogId": 1});
        let path = target_folder(&conn, &config, &movie, &json!({})).unwrap();
        assert_eq!(path, base.join("movies/The Odyssey (2026)"), "movie root");

        let kids = json!({"kind": "movie", "title": "A Family Film", "year": 2024, "destination": "Kids Movies", "catalogId": 2});
        let path = target_folder(&conn, &config, &kids, &json!({})).unwrap();
        assert_eq!(path, base.join("movies-kids/A Family Film (2024)"), "movies-kids root");

        let asian = json!({"kind": "movie", "title": "Asian Film", "year": 2022, "destination": "Movies", "provider": "tmdb",
            "originCountries": ["KR"], "language": "ko", "spokenLanguages": ["ko"], "catalogId": 3});
        let path = target_folder(&conn, &config, &asian, &json!({})).unwrap();
        assert_eq!(path, base.join("movies-asian/Asian Film (2022)"), "routing-tagged movies-asian root");

        let show = json!({"kind": "tv", "title": "Example Show", "year": 2010, "destination": "TV Shows", "catalogId": 4});
        let path = target_folder(&conn, &config, &show, &json!({"season": 2, "episode": 1})).unwrap();
        assert_eq!(path, base.join("tv/Example Show (2010)/Season 02"), "tv root and season folder");

        let anime = json!({"kind": "anime", "title": "Example Show", "year": 2010, "destination": "Anime", "catalogId": 5});
        let path = target_folder(&conn, &config, &anime, &json!({"season": 2, "episode": 1})).unwrap();
        assert_eq!(path, base.join("anime/Example Show (2010)/Season 02"), "anime root");

        let regional = json!({"kind": "tv", "title": "Regional Show", "year": 2019, "destination": "Asian TV", "catalogId": 6});
        let path = target_folder(&conn, &config, &regional, &json!({"season": 1, "episode": 3})).unwrap();
        assert_eq!(path, base.join("asian-tv/Regional Show (2019)/Season 01"), "asian tv root");

        // An existing folder (e.g. from an earlier import with decorations) is reused.
        fs::create_dir_all(base.join("movies/The Odyssey (2026) {imdb-tt33764258}")).unwrap();
        let renamed = json!({"kind": "movie", "title": "The Odyssey", "year": 2026, "imdbId": "tt33764258", "destination": "Movies", "catalogId": 1});
        let path = target_folder(&conn, &config, &renamed, &json!({})).unwrap();
        assert_eq!(path, base.join("movies/The Odyssey (2026) {imdb-tt33764258}"), "existing folder reused");
    }

    #[test]
    fn naming_item_carries_release_group_custom_formats_and_edition() {
        let item = json!({"title": "Example Movie", "year": 2020, "kind": "movie"});
        let unit = json!({"_requestOptions": {"edition": "extended"}});
        let release = json!({
            "title": "Example.Movie.2020.Extended.1080p.WEB-DL-FLUX",
            "assessment": {
                "quality": "WEBDL-1080p",
                "customFormats": [{"name": "FLUX Group", "score": 100}, {"name": "WEB Tier 01", "score": 500}]
            }
        });
        let (value, quality) = naming_item(
            &item,
            &unit,
            Some(&release),
            "Example.Movie.2020.Extended.1080p.WEB-DL-FLUX",
        );
        assert_eq!(quality, "WEBDL-1080p");
        assert_eq!(value["_release"]["releaseGroup"], json!("FLUX"));
        assert_eq!(value["_release"]["customFormats"], json!(["FLUX Group", "WEB Tier 01"]));
        assert_eq!(value["_release"]["editionTags"], json!(["Extended Edition"]));
        // No release payload: tokens stay empty instead of guessing.
        let (plain, _) = naming_item(&item, &json!({}), None, "original");
        assert!(plain["_release"].get("releaseGroup").is_none());
        assert!(plain["_release"].get("customFormats").is_none());
    }
}
