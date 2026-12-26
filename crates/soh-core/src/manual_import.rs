//! Verified operator-driven imports from approved mounts into the library.
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MEDIA: &[&str] = &["mkv", "mp4", "m4v", "avi", "epub", "pdf", "cbz", "m4b", "mp3", "flac"];
const SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt"];

fn invalid(message: &str) -> crate::Error { crate::Error::Invalid(message.into()) }
fn extension(path: &Path) -> String { path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase() }
fn table(db: &Connection, name: &str) -> bool {
    db.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", [name], |_| Ok(())).optional().ok().flatten().is_some()
}
fn digest(path: &Path) -> crate::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop { let count = file.read(&mut buffer)?; if count == 0 { break; } hash.update(&buffer[..count]); }
    Ok(hash.finalize().to_vec())
}
fn copy_atomic(source: &Path, destination: &Path, nonce: &str) -> crate::Result<()> {
    if fs::symlink_metadata(destination).is_ok() { return Err(invalid("A destination filename already exists. Nothing was overwritten.")); }
    let parent = destination.parent().ok_or_else(|| invalid("The library destination is invalid."))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".stories-manual-{nonce}.partial"));
    let result = (|| -> crate::Result<()> {
        let mut input = fs::File::open(source)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(&temporary)
            .map_err(|_| invalid("A temporary import file already exists. No file was overwritten."))?;
        std::io::copy(&mut input, &mut output)?;
        output.flush()?; output.sync_all()?;
        if fs::metadata(source)?.len() != fs::metadata(&temporary)?.len() || digest(source)? != digest(&temporary)? {
            return Err(invalid("The copied file could not be verified."));
        }
        fs::hard_link(&temporary, destination).map_err(|_| invalid("A destination filename already exists. Nothing was overwritten."))?;
        fs::remove_file(&temporary)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result
}

/// Returns `(path, extra category)` pairs. Files inside recognised extras
/// subfolders (featurettes, behind the scenes, …) carry their category.
fn collect_source(path: &Path) -> crate::Result<Vec<(PathBuf, Option<&'static str>)>> {
    let metadata = fs::symlink_metadata(path).map_err(|_| invalid("Choose an entry inside the mounted import source."))?;
    if metadata.file_type().is_symlink() { return Err(invalid("Linked entries cannot be imported.")); }
    if metadata.is_file() {
        if !MEDIA.contains(&extension(path).as_str()) { return Err(invalid("Choose a supported media file or folder.")); }
        let mut files = vec![(path.to_path_buf(), None)];
        let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
        if let Some(parent) = path.parent() {
            for entry in fs::read_dir(parent)? {
                let candidate = entry?.path();
                let name = candidate.file_stem().and_then(|v| v.to_str()).unwrap_or("");
                if name.starts_with(&format!("{stem}.")) && SUBTITLES.contains(&extension(&candidate).as_str())
                    && fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) { files.push((candidate, None)); }
            }
        }
        files.sort(); return Ok(files);
    }
    if !metadata.is_dir() { return Err(invalid("Choose a supported media file or folder.")); }
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let candidate = entry?.path();
        let metadata = fs::symlink_metadata(&candidate)?;
        if metadata.file_type().is_symlink() { return Err(invalid("Linked entries cannot be imported.")); }
        if metadata.is_file() && (MEDIA.contains(&extension(&candidate).as_str()) || SUBTITLES.contains(&extension(&candidate).as_str())) {
            files.push((candidate, None));
        } else if metadata.is_dir() {
            let Some(category) = candidate
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(crate::media_placement::extra_folder_for_dir)
            else { continue };
            for child in fs::read_dir(&candidate)? {
                let file = child?.path();
                let meta = fs::symlink_metadata(&file)?;
                if meta.file_type().is_symlink() { return Err(invalid("Linked entries cannot be imported.")); }
                if meta.is_file() && MEDIA.contains(&extension(&file).as_str()) {
                    files.push((file, Some(category)));
                }
            }
        }
    }
    files.sort();
    if !files.iter().any(|(path, category)| category.is_none() && MEDIA.contains(&extension(path).as_str())) {
        return Err(invalid("Choose a supported media file or folder."));
    }
    Ok(files)
}

fn destination_root(db: &Connection, config: &crate::Config, item: &Value, unit: &Value, kind: &str, library_root: &Path) -> PathBuf {
    let mut lookup = item.clone();
    if lookup.get("_requestOptions").is_none() {
        if let Some(options) = unit.get("_requestOptions").filter(|v| v.is_object()) {
            lookup["_requestOptions"] = options.clone();
        }
    }
    if let Ok(Some(folder)) = crate::profiles::library_folder(db, &lookup) {
        let path = PathBuf::from(folder.path);
        if path.is_absolute() && path.starts_with(library_root) {
            return path;
        }
    }
    let _ = config;
    if table(db, "library_folder") {
        let by_name: Option<String> = item
            .get("destination")
            .and_then(Value::as_str)
            .and_then(|name| {
                db.query_row(
                    "SELECT path FROM library_folder WHERE kind=? AND name=? ORDER BY id LIMIT 1",
                    [kind, name],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
            });
        let by_kind: Option<String> = db
            .query_row("SELECT path FROM library_folder WHERE kind=? ORDER BY id LIMIT 1", [&kind], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten();
        if let Some(path) = by_name.or(by_kind) {
            let path = PathBuf::from(path);
            if path.starts_with(library_root) {
                return path;
            }
        }
    }
    library_root.to_path_buf()
}

pub fn run(db: &Connection, config: &crate::Config, job_id: i64, source: &Path) -> crate::Result<Vec<String>> {
    let row: Option<(i64,String,String,String,String,Option<String>,String,String)> = db.query_row(
        "SELECT j.catalog_id,j.state,j.message,j.unit_key,j.unit,j.client_id,c.kind,c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=? AND j.detached=0",
        [job_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))
    ).optional()?;
    let Some((_catalog_id,state,previous_message,unit_key,unit_raw,client_id,kind,metadata_raw)) = row else { return Err(invalid("Choose an existing Wanted item.")); };
    if !matches!(state.as_str(), "waiting"|"failed"|"blocked"|"manual"|"paused") || client_id.is_some() {
        return Err(invalid("Choose an idle item from Wanted without a download client job."));
    }
    if state == "manual" && previous_message.contains("import") { return Err(invalid("This item is already being imported.")); }
    let files = collect_source(source)?;
    let mut item: Value = serde_json::from_str(&metadata_raw).map_err(|_| invalid("The Wanted item metadata is invalid."))?;
    if let Some(kind_value) = item.as_object_mut() {
        kind_value.entry("kind".to_string()).or_insert_with(|| json!(kind));
    }
    let unit: Value = serde_json::from_str(&unit_raw).unwrap_or_else(|_| json!({}));
    let library_root = config.raw.pointer("/engine/library_root").and_then(Value::as_str).map(PathBuf::from)
        .ok_or_else(|| invalid("Configure a library destination first."))?;
    let destination_root = destination_root(db, config, &item, &unit, &kind, &library_root);
    let is_video = matches!(kind.as_str(), "movie" | "tv" | "anime");
    let settings = crate::naming::Naming::new(db).map(|naming| naming.get()).unwrap_or_else(|_| Ok(crate::naming::defaults())).unwrap_or_else(|_| crate::naming::defaults());
    if unit_key != "title" && matches!(kind.as_str(), "tv"|"anime") && unit.get("season").and_then(Value::as_i64).is_none() {
        return Err(invalid("The Wanted episode does not have verified numbering."));
    }
    let primary_stem = files
        .iter()
        .find(|(path, category)| category.is_none() && MEDIA.contains(&extension(path).as_str()))
        .and_then(|(path, _)| path.file_stem())
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_string();
    let primary_video = if is_video {
        files
            .iter()
            .find(|(path, category)| category.is_none() && crate::media_probe::is_video_path(path))
            .map(|(path, _)| path.clone())
    } else {
        None
    };
    let mut metadata_notices: Vec<Value> = Vec::new();
    let mut probed_metadata: Option<Value> = None;
    let (naming_item, quality) = if is_video {
        let mut value = item.clone();
        if value.get("_requestOptions").is_none() {
            if let Some(options) = unit.get("_requestOptions").filter(|v| v.is_object()) {
                value["_requestOptions"] = options.clone();
            }
        }
        let quality = crate::media_placement::quality_label(None, &primary_stem, &kind);
        let mut rendered = serde_json::Map::new();
        if !quality.is_empty() {
            rendered.insert("qualityFull".into(), json!(quality));
            rendered.insert("qualityTitle".into(), json!(quality));
        }
        let group = crate::custom_formats::release_group(&json!({"title": primary_stem}));
        if !group.is_empty() {
            rendered.insert("releaseGroup".into(), json!(group));
        }
        let found = crate::video_editions::info(&primary_stem, Some(&value), None);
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
        if !labels.is_empty() {
            rendered.insert("editionTags".into(), json!(labels));
        }
        if !rendered.is_empty() {
            value["_release"] = Value::Object(rendered);
        }
        // Measure the staged video's real streams before naming renders the
        // filename. A missing, broken or slow probe is only a notice.
        if let Some(path) = &primary_video {
            let outcome = crate::media_probe::probe(path);
            if let Some(notice) = outcome.notice {
                metadata_notices.push(json!(notice));
            }
            if let Some(metadata) = &outcome.metadata {
                value = crate::media_probe::apply_to_item(&value, metadata);
            }
            probed_metadata = outcome.metadata;
        }
        (value, quality)
    } else {
        (item.clone(), String::new())
    };
    let values = crate::naming::values(&naming_item, &unit, Some(&primary_stem));
    let folder_template = if kind == "movie" || !is_video { "movieFolder" } else { "seriesFolder" };
    let file_template = if kind == "movie" || !is_video { "movieFile" } else if kind == "anime" { "animeFile" } else if unit.get("dateUnique").and_then(Value::as_bool) == Some(true) { "dailyFile" } else { "episodeFile" };
    let folder_name = crate::naming::render(settings[folder_template].as_str().unwrap(), &values, &settings).map_err(|e| invalid(&e))?.0;
    let mut destination_dir = crate::media_placement::stable_folder(&destination_root, &folder_name, Some(&item));
    if is_video && matches!(kind.as_str(), "tv" | "anime") {
        let season_template = if unit.get("season").and_then(Value::as_i64) == Some(0) { "specialsFolder" } else { "seasonFolder" };
        let season = crate::naming::render(settings[season_template].as_str().unwrap(), &values, &settings).map_err(|e| invalid(&e))?.0;
        destination_dir = crate::media_placement::stable_child(&destination_dir, &season);
    }
    let filename = crate::naming::render(settings[file_template].as_str().unwrap(), &values, &settings).map_err(|e| invalid(&e))?.0;
    let version = crate::media_placement::version_label(&item, &unit);
    let stamp = crate::auth::now_secs();
    db.execute("UPDATE acquisition_job SET state='manual',message='Importing a verified local file.',updated=? WHERE id=? AND state=? AND client_id IS NULL AND detached=0", params![stamp.to_string(),job_id,state])?;
    let mut created: Vec<(PathBuf, String)> = Vec::new();
    let mut media_info: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    let work = (|| -> crate::Result<Vec<String>> {
        for (index, (path, category)) in files.iter().enumerate() {
            let ext = extension(path);
            let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
            let destination = if let Some(category) = category {
                crate::media_placement::extra_destination(&destination_dir, path, category)
            } else if MEDIA.contains(&ext.as_str()) && is_video {
                crate::media_placement::video_destination(
                    &destination_dir,
                    &filename,
                    &ext,
                    version.as_deref(),
                    Some(quality.as_str()),
                    Some(&item),
                )
            } else if MEDIA.contains(&ext.as_str()) {
                destination_dir.join(format!("{filename}.{ext}"))
            } else {
                let suffix = stem.strip_prefix(primary_stem.as_str()).unwrap_or("");
                destination_dir.join(format!("{filename}{suffix}.{ext}"))
            };
            if destination.exists() {
                // Re-importing the same verified file is a no-op, never a duplicate.
                if fs::metadata(&destination).map(|m| m.len()).unwrap_or(u64::MAX)
                    != fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MIN)
                {
                    return Err(invalid("A different file already exists at the destination name. Nothing was overwritten."));
                }
            } else {
                copy_atomic(path, &destination, &format!("{job_id}-{index}"))?;
            }
            let relative = destination.strip_prefix(&library_root).unwrap_or(&destination).to_string_lossy().replace('\\', "/");
            if let (Some(metadata), Some(primary)) = (&probed_metadata, &primary_video) {
                if category.is_none() && path == primary {
                    crate::media_probe::media_info_entry(&mut media_info, &relative, Some(metadata));
                }
            }
            created.push((destination, relative));
        }
        Ok(created.iter().map(|(_, relative)| relative.clone()).collect())
    })();
    match work {
        Ok(paths) => {
            let imported = json!({"existing":false,"root":"library","files":paths,"mediaInfo":media_info,"metadata":{"applied":[],"notices":metadata_notices}});
            db.execute("UPDATE acquisition_job SET state='available',progress=100,message='Imported manually; the source file was kept.',imported=?,updated=? WHERE id=? AND state='manual'", params![imported.to_string(),crate::auth::now_secs().to_string(),job_id])?;
            let _ = crate::notifications::job_event(db, job_id, "available");
            Ok(imported["files"].as_array().unwrap().iter().filter_map(Value::as_str).map(str::to_string).collect())
        }
        Err(error) => {
            for (path, _) in created.iter().rev() { let _ = fs::remove_file(path); }
            let _ = db.execute("UPDATE acquisition_job SET state=?,message=?,updated=? WHERE id=? AND state='manual'", params![state,previous_message,crate::auth::now_secs().to_string(),job_id]);
            Err(error)
        }
    }
}
