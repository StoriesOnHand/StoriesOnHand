//! Approved-root validation and no-move library-folder setup.
//!
//! This is the filesystem-safe subset of Python `library_setup.py` used by
//! `/api/admin/folders` and the folder list returned from `/api/admin/profiles`.
//! Filesystem inspection is deliberately read-only: this module never creates,
//! moves, or removes a library directory.

use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::User;
use crate::catalog_tags;
use crate::config::Config;
use crate::profiles::{ProfileError, Profiles, scan_only_path};

#[derive(Debug, Clone, PartialEq)]
pub enum LibrarySetupError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl LibrarySetupError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(message) | Self::Invalid(message) | Self::Internal(message) => message,
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}

impl std::fmt::Display for LibrarySetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for LibrarySetupError {}

fn internal(error: impl std::fmt::Display) -> LibrarySetupError {
    LibrarySetupError::Internal(error.to_string())
}

impl From<ProfileError> for LibrarySetupError {
    fn from(error: ProfileError) -> Self {
        match error {
            ProfileError::Forbidden(message) => Self::Forbidden(message),
            ProfileError::Invalid(message) => Self::Invalid(message),
            ProfileError::Internal(message) => Self::Internal(message),
        }
    }
}

fn engine_path(config: &Config, key: &str, fallback: &str) -> PathBuf {
    config
        .raw
        .get("engine")
        .and_then(|engine| engine.get(key))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(fallback))
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Ensure every existing component from `root` to `path` is a real directory.
/// Missing trailing components are allowed, matching `save_folder` when naming
/// is configured to create missing folders later.
fn safe_directory_read_only(root: &Path, path: &Path) -> Result<(), LibrarySetupError> {
    if !path.starts_with(root) {
        return Err(LibrarySetupError::Invalid(
            "Choose a folder inside an available approved library root.".into(),
        ));
    }
    let root_meta = std::fs::symlink_metadata(root).map_err(|_| {
        LibrarySetupError::Invalid(
            "Choose a folder inside an available approved library root.".into(),
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(LibrarySetupError::Invalid(
            "Choose a folder inside an available approved library root.".into(),
        ));
    }
    let mut current = root.to_path_buf();
    for component in path
        .strip_prefix(root)
        .unwrap_or(Path::new(""))
        .components()
    {
        if !matches!(component, Component::Normal(_)) {
            return Err(LibrarySetupError::Invalid(
                "Choose a folder inside an available approved library root.".into(),
            ));
        }
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(LibrarySetupError::Invalid(
                    "Linked folders need an explicit mounted root.".into(),
                ));
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(LibrarySetupError::Invalid(
                    "The library folder is not available.".into(),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => {
                return Err(LibrarySetupError::Invalid(
                    "The folder could not be created or opened. Check its mount and permissions."
                        .into(),
                ));
            }
        }
    }
    Ok(())
}

pub struct LibrarySetup {
    config: Config,
}

impl LibrarySetup {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn root(&self) -> PathBuf {
        absolute_lexical(&engine_path(&self.config, "library_root", "/library"))
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![
            self.root(),
            absolute_lexical(&engine_path(&self.config, "existing_root", "/existing")),
        ];
        roots.dedup();
        roots
    }

    pub fn approved(&self) -> Vec<PathBuf> {
        let root = self.root();
        let mut approved = Vec::new();
        if let Some(values) = self
            .config
            .raw
            .get("engine")
            .and_then(|engine| engine.get("library_write_roots"))
            .and_then(Value::as_array)
        {
            for value in values.iter().filter_map(Value::as_str) {
                let path = absolute_lexical(Path::new(value));
                if path.starts_with(&root) && !approved.contains(&path) {
                    approved.push(path);
                }
            }
        }
        approved
    }

    /// Revalidate both the session principal and the live database account.
    pub fn admin(&self, db: &Connection, actor: &User) -> Result<(), LibrarySetupError> {
        if !actor.is_admin {
            return Err(LibrarySetupError::Forbidden(
                "Only administrators can configure library folders.".into(),
            ));
        }
        let has_users: Option<i64> = db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name='gather_user'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)?;
        if has_users.is_some() {
            let live: Option<(i64, i64, Option<i64>)> = db
                .query_row(
                    "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                    params![actor.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            if !matches!(live, Some((admin, 0, None)) if admin != 0) {
                return Err(LibrarySetupError::Forbidden(
                    "Administrator access is required.".into(),
                ));
            }
        }
        Ok(())
    }

    /// Validate a prospective write destination without creating it.
    pub fn prepare(&self, path: &Path) -> Result<PathBuf, LibrarySetupError> {
        let path = absolute_lexical(path);
        let mut approved = self.approved();
        approved.sort_by_key(|candidate| std::cmp::Reverse(candidate.components().count()));
        let Some(root) = approved
            .into_iter()
            .find(|candidate| path.starts_with(candidate))
        else {
            return Err(LibrarySetupError::Invalid(
                "Approve the writable library mount before creating library folders.".into(),
            ));
        };
        let downloads =
            absolute_lexical(&engine_path(&self.config, "downloads_root", "/downloads"));
        if path.starts_with(downloads) {
            return Err(LibrarySetupError::Invalid(
                "Choose a library folder outside the download source.".into(),
            ));
        }
        safe_directory_read_only(&root, &path)?;
        Ok(path)
    }

    /// Folder-list output consumed by the admin UI.
    pub fn folders(&self, db: &Connection, actor: &User) -> Result<Vec<Value>, LibrarySetupError> {
        self.admin(db, actor)?;
        Profiles::new(db)?.folders().map_err(Into::into)
    }

    /// Create or update one library-folder mapping. No filesystem mutation is
    /// performed; `prepared` is therefore always false.
    pub fn save_folder(
        &self,
        db: &Connection,
        actor: &User,
        body: &Value,
        identity: Option<i64>,
    ) -> Result<Value, LibrarySetupError> {
        let Some(body) = body.as_object() else {
            return Err(LibrarySetupError::Invalid("Enter a library folder.".into()));
        };
        self.admin(db, actor)?;
        let profiles = Profiles::new(db)?;
        if let Some(identity) = identity {
            let found: Option<i64> = db
                .query_row(
                    "SELECT 1 FROM library_folder WHERE id=? AND kind IN ('movie','movies','tv','anime')",
                    params![identity],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?;
            if found.is_none() {
                return Err(LibrarySetupError::Invalid(
                    "Choose an existing library folder.".into(),
                ));
            }
        }
        let profile_id = match body.get("profileId") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_i64().ok_or_else(|| {
                LibrarySetupError::Invalid("Choose a media type and a quality profile".into())
            })?),
        };
        let values = profiles.folder_values(
            actor,
            body.get("name").and_then(Value::as_str),
            body.get("path").and_then(Value::as_str),
            body.get("kind").and_then(Value::as_str),
            profile_id,
        )?;
        let routing = body
            .get("routingTags")
            .map(|tags| catalog_tags::validate(tags, &values.2).map_err(LibrarySetupError::Invalid))
            .transpose()?;
        let path = absolute_lexical(Path::new(&values.1));
        let Some(read_root) = self.roots().into_iter().find(|root| path.starts_with(root)) else {
            return Err(LibrarySetupError::Invalid(
                "Choose a folder inside a mounted library or existing-media parent.".into(),
            ));
        };
        let prior = if let Some(identity) = identity {
            profiles
                .folders()?
                .into_iter()
                .find(|folder| folder.get("id").and_then(Value::as_i64) == Some(identity))
        } else {
            None
        };
        let writable = self
            .approved()
            .iter()
            .any(|approved| path.starts_with(approved))
            && !scan_only_path(db, &values.1)?;
        let prior_imports = prior.as_ref().is_some_and(|folder| {
            folder.get("path").and_then(Value::as_str) == Some(values.1.as_str())
                && folder.get("scanOnly").and_then(Value::as_bool) == Some(false)
        });
        let write_enabled = writable || prior_imports;
        if routing.as_ref().is_some_and(|tags| !tags.is_empty()) && !write_enabled {
            return Err(LibrarySetupError::Invalid(
                "Enable this folder for new imports before adding routing tags.".into(),
            ));
        }
        if path.exists() {
            safe_directory_read_only(&read_root, &path)?;
        } else if writable {
            // Validate the approved mount and all existing ancestors, but do not
            // create the missing path in this core service.
            self.prepare(&path)?;
        }

        self.admin(db, actor)?;
        let saved_id = match identity {
            None => {
                db.execute(
                    "INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,?)",
                    params![values.0, values.1, values.2, values.3],
                )
                .map_err(internal)?;
                db.last_insert_rowid()
            }
            Some(identity) => {
                let changed = db
                    .execute(
                        "UPDATE library_folder SET name=?,path=?,kind=?,profile_id=? WHERE id=?",
                        params![values.0, values.1, values.2, values.3, identity],
                    )
                    .map_err(internal)?;
                if changed == 0 {
                    return Err(LibrarySetupError::Invalid(
                        "Choose an existing library folder.".into(),
                    ));
                }
                identity
            }
        };
        if routing.is_some() || !["movie", "tv", "anime"].contains(&values.2.as_str()) {
            db.execute(
                "UPDATE library_folder SET routing_tags=? WHERE id=?",
                params![json!(routing.unwrap_or_default()).to_string(), saved_id],
            )
            .map_err(internal)?;
        }
        if write_enabled {
            db.execute(
                "DELETE FROM library_scan_only WHERE folder_id=?",
                params![saved_id],
            )
            .map_err(internal)?;
        } else {
            db.execute(
                "INSERT OR IGNORE INTO library_scan_only VALUES(?)",
                params![saved_id],
            )
            .map_err(internal)?;
        }
        self.admin(db, actor)?;
        Ok(json!({
            "id": saved_id,
            "prepared": false,
            "scanOnly": !write_enabled,
            "message": if write_enabled {
                "Library folder saved for new imports."
            } else {
                "Folder saved for read-only scanning. New imports are controlled separately."
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use crate::config::Config;
    use rusqlite::Connection;
    use serde_json::json;

    fn admin() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }

    fn config(root: &Path, existing: &Path, downloads: &Path) -> Config {
        Config::from_value(json!({
            "public_url": "http://localhost",
            "session_secret": "0123456789abcdef",
            "owner": {"username": "owner", "password_hash": "scrypt$x"},
            "engine": {
                "library_root": root,
                "existing_root": existing,
                "downloads_root": downloads,
                "import_mode": "shared-library",
                "library_write_roots": [root]
            }
        }))
        .unwrap()
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); INSERT INTO gather_user VALUES(1,1,0,NULL);").unwrap();
        Profiles::new(&db).unwrap();
        db
    }

    #[test]
    fn roots_and_prepare_reject_escapes_downloads_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let existing = temp.path().join("existing");
        let downloads = temp.path().join("downloads");
        std::fs::create_dir_all(root.join("movies")).unwrap();
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let setup = LibrarySetup::new(config(&root, &existing, &downloads));
        assert_eq!(setup.roots(), vec![root.clone(), existing]);
        assert_eq!(
            setup.prepare(&root.join("movies")).unwrap(),
            root.join("movies")
        );
        assert_eq!(
            setup.prepare(&root.join("missing")).unwrap(),
            root.join("missing")
        );
        assert_eq!(
            setup.prepare(&downloads.join("bad")).unwrap_err().status(),
            400
        );
        assert_eq!(
            setup
                .prepare(&temp.path().join("outside"))
                .unwrap_err()
                .status(),
            400
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path(), root.join("linked")).unwrap();
            assert_eq!(
                setup.prepare(&root.join("linked")).unwrap_err().status(),
                400
            );
        }
    }

    #[test]
    fn save_folder_sets_scan_only_routing_and_default_profile_shape() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let existing = temp.path().join("existing");
        let downloads = temp.path().join("downloads");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(existing.join("shows")).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let setup = LibrarySetup::new(config(&root, &existing, &downloads));
        let db = db();

        let writable = setup
            .save_folder(
                &db,
                &admin(),
                &json!({
                    "name": "Movies", "path": root.join("movies"), "kind": "movie",
                    "profileId": null, "routingTags": ["genre:878"]
                }),
                None,
            )
            .unwrap();
        assert_eq!(writable["scanOnly"], false);
        assert_eq!(writable["prepared"], false);

        let scanned = setup.save_folder(&db, &admin(), &json!({
            "name": "TV Shows", "path": existing.join("shows"), "kind": "tv", "profileId": null
        }), None).unwrap();
        assert_eq!(scanned["scanOnly"], true);
        let folders = setup.folders(&db, &admin()).unwrap();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0]["routingTags"], json!(["genre:878"]));
        assert_eq!(folders[0]["profileMode"], "default");
        assert!(folders[0]["effectiveProfileId"].is_i64());
        assert_eq!(folders[1]["scanOnly"], true);
    }

    #[test]
    fn update_preserves_import_access_for_same_path_and_checks_live_admin() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let existing = temp.path().join("existing");
        let downloads = temp.path().join("downloads");
        std::fs::create_dir_all(root.join("movies")).unwrap();
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let mut raw = config(&root, &existing, &downloads);
        raw.raw["engine"]["library_write_roots"] = json!([]);
        let setup = LibrarySetup::new(raw);
        let db = db();
        let profiles = Profiles::new(&db).unwrap();
        let id = profiles
            .save_folder(
                &admin(),
                Some("Movies"),
                root.join("movies").to_str(),
                Some("movie"),
                None,
                None,
            )
            .unwrap();

        let result = setup.save_folder(&db, &admin(), &json!({
            "name": "Renamed", "path": root.join("movies"), "kind": "movie", "profileId": null
        }), Some(id)).unwrap();
        assert_eq!(result["scanOnly"], false);

        db.execute("UPDATE gather_user SET disabled=1 WHERE id=1", [])
            .unwrap();
        let error = setup.folders(&db, &admin()).unwrap_err();
        assert_eq!(error.status(), 403);
    }
}
