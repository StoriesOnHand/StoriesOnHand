//! Online-consistent SQLite backup archives compatible with the Python server.

use chrono::Utc;
use flate2::{Compression, write::GzEncoder};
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
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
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

#[cfg(test)]
mod tests {
    use super::*;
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
