//! One bounded acquisition worker tick: poll/import, search/select/submit, then
//! periodically wake wanted items. All HTTP and filesystem work is synchronous;
//! the server runs this module on `spawn_blocking`.

use crate::{
    engine::{self, JobChange},
    engine_clients, release_management,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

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

fn import_root(config: &Value) -> Result<(PathBuf, bool), String> {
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
    } else {
        client
    };
    let cfg = &config["download_clients"][normalized];
    let remote_root = cfg
        .get("remote_download_root")
        .and_then(Value::as_str)
        .unwrap_or("");
    let local_root = cfg
        .get("local_download_root")
        .and_then(Value::as_str)
        .unwrap_or(remote_root);
    let path = Path::new(remote);
    let local = if !remote_root.is_empty() && path.starts_with(remote_root) {
        PathBuf::from(local_root).join(
            path.strip_prefix(remote_root)
                .map_err(|_| "Invalid completed path")?,
        )
    } else {
        path.to_path_buf()
    };
    let root =
        fs::canonicalize(local_root).map_err(|_| "The completed-download mount is unavailable.")?;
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
fn files(kind: &str, source: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if source.is_file() {
        if supported(kind, source) {
            out.push(source.to_path_buf())
        }
    } else if source.is_dir() {
        for entry in fs::read_dir(source).map_err(|e| e.to_string())?.take(301) {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_file() && !path.is_symlink() && supported(kind, &path) {
                out.push(path)
            }
        }
    }
    if out.is_empty() {
        return Err("No supported files were found.".into());
    }
    if matches!(kind, "movie" | "tv" | "anime") && out.len() != 1 {
        return Err("This download contains multiple videos and needs manual review.".into());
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
    let mut path = root.join(destination).join(folder);
    if matches!(item["kind"].as_str(), Some("tv" | "anime")) {
        let field = if unit.get("season").and_then(Value::as_i64) == Some(0) {
            "specialsFolder"
        } else {
            "seasonFolder"
        };
        path.push(
            crate::naming::render(
                naming[field].as_str().unwrap_or("Season {season:00}"),
                &vals,
                &naming,
            )?
            .0,
        )
    }
    if !path.starts_with(&root) {
        return Err("The import destination is outside the configured library.".into());
    }
    Ok(path)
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
fn publish(
    conn: &Connection,
    config: &Value,
    job_id: i64,
    catalog_id: i64,
    unit: &Value,
    client: &str,
    remote: &str,
    release_id: i64,
) -> Result<Vec<String>, String> {
    let item = item(conn, catalog_id)?;
    let source = source_path(config, client, remote)?;
    let inputs = files(item["kind"].as_str().unwrap_or(""), &source)?;
    let folder = target_folder(conn, config, &item, unit)?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let root = import_root(config)?.0;
    let mut imported = Vec::new();
    for input in inputs {
        if fs::metadata(&input).map_err(|e| e.to_string())?.len() < 100 {
            return Err("The downloaded file is empty.".into());
        }
        let target = folder.join(target_name(conn, &item, unit, &input)?);
        if target.exists() {
            if fs::metadata(&target).map_err(|e| e.to_string())?.len()
                != fs::metadata(&input).map_err(|e| e.to_string())?.len()
            {
                return Err("A different file already exists; nothing was replaced.".into());
            }
        } else {
            let temp = folder.join(format!(".stories-import-{job_id}"));
            fs::copy(&input, &temp).map_err(|e| e.to_string())?;
            fs::hard_link(&temp, &target).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(temp);
        }
        imported.push(
            target
                .strip_prefix(&root)
                .map_err(|_| "The import target left the library root.")?
                .to_string_lossy()
                .replace('\\', "/"),
        );
    }
    release_management::record(conn, job_id, Some(release_id), "imported");
    Ok(imported)
}

fn poll_one(conn: &Connection, config: &Value) -> Result<Option<String>, String> {
    let row: Option<(i64, i64, String, String, i64)> = conn.query_row(
        "SELECT id,catalog_id,unit,client_id,selected_release FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing') AND client_id IS NOT NULL ORDER BY id LIMIT 1",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ).optional().map_err(|e| e.to_string())?;
    let Some((id, catalog_id, unit_text, client_id, release_id)) = row else {
        return Ok(None);
    };
    let unit: Value = serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({}));
    let progress = match engine_clients::progress(config, &client_id) {
        Ok(value) => value,
        Err(_) => return Ok(Some(format!("waiting for client job {id}"))),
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
        release_management::record(conn, id, Some(release_id), "failed");
        set_job(
            conn,
            id,
            "retrying",
            0.0,
            "The download client reported a failed copy. Searching for another release.",
        )?;
        return Ok(Some(format!("job {id} failed; retrying")));
    }
    if state == "importing" {
        if let Some(path) = progress.get("path").and_then(Value::as_str) {
            let client = client_id.split(':').next().unwrap_or("");
            match publish(
                conn, config, id, catalog_id, &unit, client, path, release_id,
            ) {
                Ok(paths) => {
                    let imported = json!({"existing":false,"root":if import_root(config)?.1 {"library"} else {"test"},"files":paths});
                    engine::transition(
                        conn,
                        id,
                        JobChange {
                            state: Some("available"),
                            progress: Some(100.0),
                            message: Some("Ready in your library"),
                            imported: Some(&imported),
                            ..Default::default()
                        },
                    )?;
                    return Ok(Some(format!("imported job {id}")));
                }
                Err(error) => {
                    set_job(
                        conn,
                        id,
                        "blocked",
                        100.0,
                        &format!("The download is ready, but import needs attention: {error}"),
                    )?;
                    return Ok(Some(format!("blocked import {id}")));
                }
            }
        }
    }
    Ok(Some(format!("polled job {id}")))
}

fn search_submit(conn: &Connection, config: &Value) -> Result<Option<String>, String> {
    let Some(job) = engine::next_job(conn, &[])? else {
        return Ok(None);
    };
    let item = item(conn, job.catalog_id)?;
    set_job(
        conn,
        job.id,
        "searching",
        0.0,
        "Searching connected indexers",
    )?;
    let releases = match engine_clients::prowlarr_search(config, &item, &job.unit) {
        Ok(v) => v,
        Err(error) => {
            set_job(
                conn,
                job.id,
                "waiting",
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
    let choice: Option<(i64, String)> = conn
        .query_row(
            "SELECT id,payload FROM acquisition_release WHERE job_id=? AND rejected=0 ORDER BY id",
            [job.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((release_id, text)) = choice else {
        set_job(
            conn,
            job.id,
            "waiting",
            0.0,
            "No matching copy found yet. Stories on Hand checks again automatically.",
        )?;
        return Ok(Some(format!("no release for job {}", job.id)));
    };
    let release: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if release
        .pointer("/assessment/eligible")
        .and_then(Value::as_bool)
        != Some(true)
    {
        set_job(conn,job.id,"waiting",0.0,"Matching copies did not meet the selected profile. Stories on Hand checks again automatically.")?;
        return Ok(Some(format!("no eligible release for job {}", job.id)));
    }
    engine::transition(
        conn,
        job.id,
        JobChange {
            state: Some("submitting"),
            selected_release: Some(Some(release_id)),
            message: Some("Sending the selected release"),
            ..Default::default()
        },
    )?;
    match engine_clients::submit(config, &release, job.id) {
        Ok(client) => {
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
        Err(error) => {
            conn.execute(
                "UPDATE acquisition_release SET rejected=1,failed_at=? WHERE id=?",
                params![crate::acquisition::now(), release_id],
            )
            .map_err(|e| e.to_string())?;
            release_management::record(conn, job.id, Some(release_id), "failed");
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
        .unwrap_or(900.0);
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
    conn.execute("UPDATE acquisition_job SET state='retrying',message='Automatic wanted search is due.',updated=? WHERE id IN (SELECT id FROM acquisition_job WHERE detached=0 AND client_id IS NULL AND state='waiting' ORDER BY updated LIMIT 5)",[now]).map_err(|e|e.to_string())
}

pub fn tick(conn: &Connection, config: &Value) -> Result<String, String> {
    engine::initialize(conn)?;
    if !engine::downloads_enabled(conn)? {
        return Ok("skipped: acquisition disabled".into());
    }
    if config
        .pointer("/engine/configured")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Ok("skipped: engine disabled".into());
    }
    if let Some(message) = poll_one(conn, config)? {
        return Ok(message);
    }
    if let Some(message) = search_submit(conn, config)? {
        return Ok(message);
    }
    let count = wanted(conn)?;
    Ok(if count > 0 {
        format!("queued {count} wanted searches")
    } else {
        "idle: no acquisition job due".into()
    })
}
