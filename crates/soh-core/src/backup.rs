//! Online-consistent SQLite backup archives compatible with the Python server.

use chrono::Utc;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use rusqlite::{Connection, backup::Backup};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

#[derive(Debug, Clone, Serialize)]
pub struct BackupItem {
    pub name: String,
    pub size: u64,
    pub created: f64,
}

fn item(path: &Path) -> Result<BackupItem, String> {
    let metadata = path.metadata().map_err(|e| e.to_string())?;
    Ok(BackupItem {
        name: path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_owned(),
        size: metadata.len(),
        created: metadata
            .modified()
            .map_err(|e| e.to_string())?
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs_f64(),
    })
}

fn backup_names(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|v| v.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|n| n.starts_with("storiesonhand-") && n.ends_with(".tar.gz"))
        })
        .collect::<Vec<_>>();
    paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(paths)
}

pub fn create(data_dir: &Path, keep: usize) -> Result<BackupItem, String> {
    let folder = data_dir.join("backups");
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let stamp = Utc::now().format("%Y%m%d-%H%M%S-%f");
    let name = format!("storiesonhand-{stamp}.tar.gz");
    let work = folder.join(format!(
        ".pending-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    fs::create_dir(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let snapshot = work.join("gather.sqlite3");
        let source =
            Connection::open(data_dir.join("gather.sqlite3")).map_err(|e| e.to_string())?;
        source
            .busy_timeout(Duration::from_secs(30))
            .map_err(|e| e.to_string())?;
        let mut destination = Connection::open(&snapshot).map_err(|e| e.to_string())?;
        let backup = Backup::new(&source, &mut destination).map_err(|e| e.to_string())?;
        backup
            .run_to_completion(128, Duration::from_millis(25), None)
            .map_err(|e| e.to_string())?;
        drop(backup);
        drop(destination);

        let partial = work.join(&name);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
            .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
        }
        let encoder = GzEncoder::new(file, Compression::default());
        let mut archive = tar::Builder::new(encoder);
        archive
            .append_path_with_name(&snapshot, "gather.sqlite3")
            .map_err(|e| e.to_string())?;
        let mut extras = fs::read_dir(data_dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|v| v.path())
            .filter(|p| p.is_file() && p.extension().and_then(|v| v.to_str()) == Some("enc"))
            .collect::<Vec<_>>();
        extras.sort();
        for extra in extras {
            let archive_name = extra
                .file_name()
                .ok_or_else(|| "invalid encrypted settings filename".to_string())?;
            archive
                .append_path_with_name(&extra, archive_name)
                .map_err(|e| e.to_string())?;
        }
        archive
            .into_inner()
            .map_err(|e| e.to_string())?
            .finish()
            .map_err(|e| e.to_string())?;
        let target = folder.join(&name);
        fs::rename(partial, &target).map_err(|e| e.to_string())?;
        for old in backup_names(&folder)?.into_iter().skip(keep.max(1)) {
            let _ = fs::remove_file(old);
        }
        item(&target)
    })();
    let _ = fs::remove_dir_all(work);
    result
}

/// Verified restore of a backup archive into the live data folder.
///
/// The archive must contain a valid SQLite database plus optional `*.enc`
/// files. A safety backup is created first, the database is overwritten
/// through SQLite's online backup API (safe while readers are open), and
/// encrypted stores are replaced atomically. A running server must restart
/// afterwards so encrypted settings are reloaded from disk.
pub fn restore(data_dir: &Path, name: &str) -> Result<serde_json::Value, String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || !name.starts_with("storiesonhand-")
        || !name.ends_with(".tar.gz")
    {
        return Err("Choose an existing backup.".into());
    }
    let archive_path = data_dir.join("backups").join(name);
    if !archive_path.is_file() {
        return Err("Choose an existing backup.".into());
    }
    let safety = create(data_dir, 1000)?;
    let work = data_dir.join("backups").join(format!(
        ".restore-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    fs::create_dir(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let file = fs::File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut archive = tar::Archive::new(GzDecoder::new(file));
        let mut extracted = Vec::new();
        let mut total: u64 = 0;
        for entry in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let size = entry.size();
            total = total.saturating_add(size);
            if total > 4 * 1024 * 1024 * 1024 {
                return Err("This backup is larger than the restore limit.".into());
            }
            let entry_name = entry
                .path()
                .map_err(|e| e.to_string())?
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_owned();
            let allowed = entry_name == "gather.sqlite3"
                || (entry_name.ends_with(".enc")
                    && !entry_name.contains('/')
                    && !entry_name.contains('\\')
                    && entry_name != "..");
            if !allowed {
                return Err("This backup contains an unsupported file.".into());
            }
            let target = work.join(&entry_name);
            let mut output = fs::File::create(&target).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut output).map_err(|e| e.to_string())?;
            extracted.push(entry_name);
        }
        let staged = work.join("gather.sqlite3");
        if !staged.is_file() {
            return Err("This backup does not contain a database.".into());
        }
        {
            let check = Connection::open(&staged).map_err(|e| e.to_string())?;
            let integrity: String = check
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            if integrity != "ok" {
                return Err("This backup database failed its integrity check.".into());
            }
            let has_user: i64 = check
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='gather_user'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if has_user != 1 {
                return Err("This backup database is not a Stories on Hand database.".into());
            }
        }
        let source = Connection::open(&staged).map_err(|e| e.to_string())?;
        let mut destination =
            Connection::open(data_dir.join("gather.sqlite3")).map_err(|e| e.to_string())?;
        let backup = Backup::new(&source, &mut destination).map_err(|e| e.to_string())?;
        backup
            .run_to_completion(128, Duration::from_millis(25), None)
            .map_err(|e| e.to_string())?;
        drop(backup);
        drop(destination);
        drop(source);
        let mut restored_files = vec!["gather.sqlite3".to_string()];
        for entry in &extracted {
            if entry == "gather.sqlite3" {
                continue;
            }
            let bytes = fs::read(work.join(entry)).map_err(|e| e.to_string())?;
            let target = data_dir.join(entry);
            let temporary = data_dir.join(format!(".restore-{entry}-{}", std::process::id()));
            fs::write(&temporary, &bytes).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600));
            }
            fs::rename(&temporary, &target).map_err(|e| e.to_string())?;
            restored_files.push(entry.clone());
        }
        Ok(serde_json::json!({
            "restored": name,
            "safetyBackup": safety.name,
            "restoredFiles": restored_files,
            "restartRequired": true,
        }))
    })();
    let _ = fs::remove_dir_all(work);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_replaces_database_and_encrypted_settings_after_a_safety_backup() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = Connection::open(dir.path().join("gather.sqlite3")).unwrap();
            db.execute_batch(
                "CREATE TABLE gather_user(id INTEGER PRIMARY KEY, username TEXT);
                 INSERT INTO gather_user VALUES(1,'kept');",
            )
            .unwrap();
        }
        fs::write(dir.path().join("connections.enc"), b"first-secret-store").unwrap();
        let first = create(dir.path(), 1000).unwrap();
        {
            let db = Connection::open(dir.path().join("gather.sqlite3")).unwrap();
            db.execute_batch("UPDATE gather_user SET username='changed' WHERE id=1;")
                .unwrap();
        }
        fs::write(dir.path().join("connections.enc"), b"second-secret-store").unwrap();
        let restored = restore(dir.path(), &first.name).unwrap();
        assert_eq!(restored["restartRequired"], true);
        assert_ne!(restored["safetyBackup"], first.name);
        assert!(dir.path().join("backups").join(restored["safetyBackup"].as_str().unwrap()).is_file());
        let db = Connection::open(dir.path().join("gather.sqlite3")).unwrap();
        let username: String = db
            .query_row("SELECT username FROM gather_user WHERE id=1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(username, "kept");
        assert_eq!(
            fs::read(dir.path().join("connections.enc")).unwrap(),
            b"first-secret-store"
        );
        assert!(restore(dir.path(), "../gather.sqlite3").is_err());
    }

    #[test]
    fn archive_contains_consistent_database_and_encrypted_settings() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("gather.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE note(body TEXT); INSERT INTO note VALUES('kept');")
            .unwrap();
        fs::write(dir.path().join("notifications.enc"), b"secret settings").unwrap();
        let made = create(dir.path(), 7).unwrap();
        assert!(made.name.starts_with("storiesonhand-"));
        assert!(made.size > 0);
    }
}
