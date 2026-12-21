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

fn collect_source(path: &Path) -> crate::Result<Vec<PathBuf>> {
    let metadata = fs::symlink_metadata(path).map_err(|_| invalid("Choose an entry inside the mounted import source."))?;
    if metadata.file_type().is_symlink() { return Err(invalid("Linked entries cannot be imported.")); }
    if metadata.is_file() {
        if !MEDIA.contains(&extension(path).as_str()) { return Err(invalid("Choose a supported media file or folder.")); }
        let mut files = vec![path.to_path_buf()];
        let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
        if let Some(parent) = path.parent() {
            for entry in fs::read_dir(parent)? {
                let candidate = entry?.path();
                let name = candidate.file_stem().and_then(|v| v.to_str()).unwrap_or("");
                if name.starts_with(&format!("{stem}.")) && SUBTITLES.contains(&extension(&candidate).as_str())
                    && fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) { files.push(candidate); }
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
        if metadata.is_file() && (MEDIA.contains(&extension(&candidate).as_str()) || SUBTITLES.contains(&extension(&candidate).as_str())) { files.push(candidate); }
    }
    files.sort();
    if !files.iter().any(|path| MEDIA.contains(&extension(path).as_str())) { return Err(invalid("Choose a supported media file or folder.")); }
    Ok(files)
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
    let item: Value = serde_json::from_str(&metadata_raw).map_err(|_| invalid("The Wanted item metadata is invalid."))?;
    let unit: Value = serde_json::from_str(&unit_raw).unwrap_or_else(|_| json!({}));
    let library_root = config.raw.pointer("/engine/library_root").and_then(Value::as_str).map(PathBuf::from)
        .ok_or_else(|| invalid("Configure a library destination first."))?;
    let destination_root: PathBuf = if table(db, "library_folder") {
        db.query_row("SELECT path FROM library_folder WHERE kind=? ORDER BY id LIMIT 1", [&kind], |r| r.get::<_,String>(0)).optional()?.map(PathBuf::from).unwrap_or(library_root.clone())
    } else { library_root.clone() };
    let settings = crate::naming::defaults();
    let values = crate::naming::values(&item, &unit, source.file_stem().and_then(|v| v.to_str()));
    let folder_template = if kind == "movie" { "movieFolder" } else if matches!(kind.as_str(), "tv"|"anime") { "seriesFolder" } else { "movieFolder" };
    let file_template = if kind == "movie" || !matches!(kind.as_str(), "tv"|"anime") { "movieFile" } else if kind == "anime" { "animeFile" } else { "episodeFile" };
    let folder = crate::naming::render(settings[folder_template].as_str().unwrap(), &values, &settings).map_err(|e| invalid(&e))?.0;
    let filename = crate::naming::render(settings[file_template].as_str().unwrap(), &values, &settings).map_err(|e| invalid(&e))?.0;
    if unit_key != "title" && matches!(kind.as_str(), "tv"|"anime") && unit.get("season").and_then(Value::as_i64).is_none() {
        return Err(invalid("The Wanted episode does not have verified numbering."));
    }
    let destination_dir = destination_root.join(folder);
    let primary_stem = source.file_stem().and_then(|v| v.to_str()).unwrap_or("");
    let stamp = crate::auth::now_secs();
    db.execute("UPDATE acquisition_job SET state='manual',message='Importing a verified local file.',updated=? WHERE id=? AND state=? AND client_id IS NULL AND detached=0", params![stamp.to_string(),job_id,state])?;
    let mut created = Vec::new();
    let work = (|| -> crate::Result<Vec<String>> {
        for (index, path) in files.iter().enumerate() {
            let ext = extension(path);
            let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
            let name = if MEDIA.contains(&ext.as_str()) { format!("{filename}.{ext}") }
                else { format!("{filename}{}.{}", stem.strip_prefix(primary_stem).unwrap_or(""), ext) };
            let destination = destination_dir.join(name);
            copy_atomic(path, &destination, &format!("{job_id}-{index}"))?;
            let relative = destination.strip_prefix(&library_root).unwrap_or(&destination).to_string_lossy().replace('\\', "/");
            created.push((destination, relative));
        }
        Ok(created.iter().map(|(_, relative)| relative.clone()).collect())
    })();
    match work {
        Ok(paths) => {
            let imported = json!({"existing":false,"root":"library","files":paths});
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
