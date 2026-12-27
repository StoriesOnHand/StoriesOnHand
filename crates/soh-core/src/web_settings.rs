//! Web-facing settings and utility behavior not owned by an HTTP framework.
//!
//! Ports the framework-independent behavior from branding, directory, storage,
//! instance settings, and folder profile preview/apply. Address and download
//! path behavior is already in `crate::paths`; settings persistence/validation
//! is already in `crate::admin`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const GB: u64 = 1024 * 1024 * 1024;
pub const BRAND_ASSETS: [&str; 4] = [
    "brand.css",
    "stories-mark.png",
    "stories-wordmark.png",
    "stories-icon.png",
];

#[derive(Debug)]
pub enum WebSettingsError {
    NotFound(String),
    Forbidden(String),
    Invalid(String),
    Service(String),
    Internal(String),
}

impl WebSettingsError {
    pub fn status(&self) -> u16 {
        match self {
            Self::NotFound(_) => 404,
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Service(_) => 503,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(v)
            | Self::Forbidden(v)
            | Self::Invalid(v)
            | Self::Service(v)
            | Self::Internal(v) => v,
        }
    }
}

impl fmt::Display for WebSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for WebSettingsError {}

fn internal(error: impl fmt::Display) -> WebSettingsError {
    WebSettingsError::Internal(error.to_string())
}

pub fn brand_asset(name: &str) -> bool {
    BRAND_ASSETS.contains(&name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegalDocument {
    pub name: &'static str,
    pub heading: &'static str,
    pub path: PathBuf,
}

pub fn legal_document(web_root: &Path, document: &str) -> Result<LegalDocument, WebSettingsError> {
    let (name, heading) = match document {
        "license" => ("LICENSE", "Software license"),
        "disclaimer" => ("DISCLAIMER.md", "Legal & responsible use"),
        "ai-disclosure" => ("AI_DISCLOSURE.md", "AI assistance disclosure"),
        _ => {
            return Err(WebSettingsError::NotFound(
                "Legal document not found.".into(),
            ));
        }
    };
    let parent = web_root.parent().unwrap_or(web_root);
    let preferred = parent.join("legal").join(name);
    let path = if preferred.is_file() {
        preferred
    } else {
        parent.join(name)
    };
    if !path.is_file() {
        return Err(WebSettingsError::NotFound(
            "Legal document not found.".into(),
        ));
    }
    Ok(LegalDocument {
        name,
        heading,
        path,
    })
}

pub fn reserve_bytes(config: &Value) -> u64 {
    let value = config.get("engine").and_then(|v| v.get("minimum_free_gb"));
    let gb = match value {
        Some(Value::Number(n)) => n.as_f64().filter(|v| (0.0..=100_000.0).contains(v)),
        _ => None,
    }
    .unwrap_or(100.0);
    (gb * GB as f64) as u64
}

pub fn require_free_bytes(
    config: &Value,
    free: u64,
    needed: u64,
    what: &str,
) -> Result<(), WebSettingsError> {
    let reserve = reserve_bytes(config);
    let total = needed.saturating_add(reserve);
    if free < total {
        return Err(WebSettingsError::Service(format!(
            "Not enough free space for {what}: about {:.0} GB is needed ({:.0} GB free, {:.0} GB kept in reserve). Free up space or lower engine.minimum_free_gb.",
            total as f64 / GB as f64,
            free as f64 / GB as f64,
            reserve as f64 / GB as f64,
        )));
    }
    Ok(())
}

#[cfg(unix)]
pub fn require_free(
    config: &Value,
    path: &Path,
    needed: u64,
    what: &str,
) -> Result<(), WebSettingsError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let name = CString::new(path.as_os_str().as_bytes()).map_err(internal)?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let result = unsafe { libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return Err(internal(std::io::Error::last_os_error()));
    }
    let stats = unsafe { stats.assume_init() };
    let free = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
    require_free_bytes(config, free, needed, what)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transport {
    pub connect_timeout: u64,
    pub read_timeout: u64,
    pub proxies: BTreeMap<String, String>,
}

pub fn public_instance(value: &Value) -> Value {
    json!({
        "name": value.get("name").and_then(Value::as_str).unwrap_or("Stories on Hand"),
        "welcome": value.get("welcome").and_then(Value::as_str).unwrap_or("Your next story starts here.")
    })
}

fn encode_component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

pub fn transport(value: &Value) -> Transport {
    let connect_timeout = value
        .get("connectTimeout")
        .and_then(Value::as_u64)
        .unwrap_or(3);
    let read_timeout = value
        .get("readTimeout")
        .and_then(Value::as_u64)
        .unwrap_or(8);
    let mut proxies = BTreeMap::new();
    let proxy = value.get("outboundProxy").and_then(Value::as_object);
    if let Some(url) = proxy
        .and_then(|p| p.get("url"))
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        if let Ok(mut parsed) = url::Url::parse(url) {
            let username = proxy
                .and_then(|p| p.get("username"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !username.is_empty() {
                let password = proxy
                    .and_then(|p| p.get("password"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let authority = match parsed.port() {
                    Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or("")),
                    None => parsed.host_str().unwrap_or("").to_string(),
                };
                let rewritten = format!(
                    "{}://{}:{}@{}",
                    parsed.scheme(),
                    encode_component(username),
                    encode_component(password),
                    authority
                );
                if let Ok(value) = url::Url::parse(&rewritten) {
                    parsed = value;
                }
            }
            let normalized = parsed.as_str().trim_end_matches('/').to_string();
            proxies.insert("http".into(), normalized.clone());
            proxies.insert("https".into(), normalized);
        }
    }
    Transport {
        connect_timeout,
        read_timeout,
        proxies,
    }
}

fn cidr_contains(cidr: &str, peer: IpAddr) -> bool {
    let (network, prefix) = cidr.split_once('/').unwrap_or((cidr, ""));
    let Ok(network) = network.parse::<IpAddr>() else {
        return false;
    };
    match (network, peer) {
        (IpAddr::V4(network), IpAddr::V4(peer)) => {
            let Ok(bits) = prefix.parse::<u32>() else {
                return false;
            };
            if bits > 32 {
                return false;
            }
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            u32::from(network) & mask == u32::from(peer) & mask
        }
        (IpAddr::V6(network), IpAddr::V6(peer)) => {
            let Ok(bits) = prefix.parse::<u32>() else {
                return false;
            };
            if bits > 128 {
                return false;
            }
            let mask = if bits == 0 {
                0
            } else {
                u128::MAX << (128 - bits)
            };
            u128::from(network) & mask == u128::from(peer) & mask
        }
        _ => false,
    }
}

pub fn peer_is_trusted(peer: &str, cidrs: &[String]) -> bool {
    let Ok(peer) = peer.parse::<IpAddr>() else {
        return false;
    };
    cidrs.iter().any(|cidr| cidr_contains(cidr, peer))
}

pub struct FolderProfiles<'a> {
    db: &'a Connection,
}

#[derive(Debug)]
struct FolderRow {
    id: i64,
    name: String,
    kind: String,
    path: String,
    profile_id: Option<i64>,
    default_id: i64,
    scan_only: bool,
}

impl<'a> FolderProfiles<'a> {
    pub fn new(db: &'a Connection) -> Result<Self, WebSettingsError> {
        crate::profiles::Profiles::new(db)
            .map_err(|error| WebSettingsError::Internal(error.message().to_string()))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS folder_profile_preview(actor INTEGER PRIMARY KEY, token TEXT NOT NULL, selection TEXT NOT NULL, digest TEXT NOT NULL, expires REAL NOT NULL)").map_err(internal)?;
        Ok(Self { db })
    }

    fn check_actor(&self, actor: i64) -> Result<(), WebSettingsError> {
        let admin: Option<i64> = self.db.query_row(
            "SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL",
            params![actor], |row| row.get(0),
        ).optional().map_err(internal)?;
        if admin.is_none() {
            return Err(WebSettingsError::Forbidden(
                "Administrator access is required.".into(),
            ));
        }
        Ok(())
    }

    fn selection(body: &Value) -> Result<(Vec<i64>, Option<i64>), WebSettingsError> {
        let Some(map) = body
            .as_object()
            .filter(|m| m.len() == 2 && m.contains_key("folderIds") && m.contains_key("profileId"))
        else {
            return Err(WebSettingsError::Invalid(
                "Choose folders and a profile to preview.".into(),
            ));
        };
        let Some(items) = map["folderIds"]
            .as_array()
            .filter(|v| (1..=100).contains(&v.len()))
        else {
            return Err(WebSettingsError::Invalid(
                "Choose between 1 and 100 distinct video folders.".into(),
            ));
        };
        let mut ids = Vec::new();
        for item in items {
            let Some(id) = item.as_i64().filter(|id| *id > 0) else {
                return Err(WebSettingsError::Invalid(
                    "Choose between 1 and 100 distinct video folders.".into(),
                ));
            };
            ids.push(id);
        }
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(WebSettingsError::Invalid(
                "Choose between 1 and 100 distinct video folders.".into(),
            ));
        }
        let target = if map["profileId"].is_null() {
            None
        } else {
            Some(
                map["profileId"]
                    .as_i64()
                    .filter(|id| *id > 0)
                    .ok_or_else(|| {
                        WebSettingsError::Invalid(
                            "Choose a compatible quality profile or the category default.".into(),
                        )
                    })?,
            )
        };
        Ok((ids, target))
    }

    fn snapshot(
        &self,
        ids: &[i64],
        target: Option<i64>,
    ) -> Result<(Vec<Value>, String), WebSettingsError> {
        let placeholders = (0..ids.len()).map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT f.id,f.name,f.kind,f.path,f.profile_id,d.profile_id AS default_id, s.folder_id IS NOT NULL AS scan_only FROM library_folder f LEFT JOIN profile_default d ON d.kind=f.kind LEFT JOIN library_scan_only s ON s.folder_id=f.id WHERE f.kind IN ('movie','movies','tv','anime') AND f.id IN ({placeholders}) ORDER BY f.id"
        );
        let mut stmt = self.db.prepare(&sql).map_err(internal)?;
        let folders: Vec<FolderRow> = stmt
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok(FolderRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    kind: row.get(2)?,
                    path: row.get(3)?,
                    profile_id: row.get(4)?,
                    default_id: row.get(5)?,
                    scan_only: row.get(6)?,
                })
            })
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
        if folders.len() != ids.len()
            || folders
                .iter()
                .any(|f| !crate::profiles::MEDIA.contains(&f.kind.as_str()))
        {
            return Err(WebSettingsError::Invalid(
                "One of the selected video folders no longer exists or has changed type.".into(),
            ));
        }
        let mut profiles: BTreeMap<i64, (String, Vec<String>, Value, String)> = BTreeMap::new();
        let mut digest = Sha256::new();
        let mut changes = Vec::new();
        for folder in folders {
            let previous = folder.profile_id.unwrap_or(folder.default_id);
            let after = target.unwrap_or(folder.default_id);
            for identity in [previous, after] {
                if let std::collections::btree_map::Entry::Vacant(entry) = profiles.entry(identity)
                {
                    let row: Option<(String, String, String)> = self
                        .db
                        .query_row(
                            "SELECT name,media_types,definition FROM quality_profile WHERE id=?",
                            params![identity],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()
                        .map_err(internal)?;
                    let Some((name, kinds, definition)) = row else {
                        return Err(WebSettingsError::Invalid(
                            "A profile used by these folders is unavailable.".into(),
                        ));
                    };
                    digest.update(json!([identity, name, kinds, definition]).to_string());
                    entry.insert((
                        name,
                        serde_json::from_str(&kinds).unwrap_or_default(),
                        serde_json::from_str(&definition).unwrap_or(json!({})),
                        definition,
                    ));
                }
            }
            let (name, kinds, definition, _) = &profiles[&after];
            if !kinds.iter().any(|kind| kind == &folder.kind) {
                return Err(WebSettingsError::Invalid(
                    "Choose a profile that supports every selected media type.".into(),
                ));
            }
            if definition.get("source").is_some()
                && !(definition.get("acquisitionReady") == Some(&Value::Bool(true))
                    && definition
                        .get("implementationStatus")
                        .and_then(Value::as_str)
                        == Some("custom-formats-v1"))
            {
                return Err(WebSettingsError::Invalid(
                    "Activate this guide profile before assigning it to folders.".into(),
                ));
            }
            digest.update(
                json!([
                    folder.id,
                    folder.name,
                    folder.kind,
                    folder.path,
                    folder.profile_id,
                    folder.default_id,
                    folder.scan_only
                ])
                .to_string(),
            );
            changes.push(json!({
                "id": folder.id, "name": folder.name, "path": folder.path, "scanOnly": folder.scan_only,
                "before": profiles[&previous].0, "beforeInherited": folder.profile_id.is_none(),
                "after": name, "afterInherited": target.is_none(), "changed": folder.profile_id != target,
            }));
        }
        Ok((changes, format!("{:x}", digest.finalize())))
    }

    pub fn preview(&self, actor: i64, body: &Value) -> Result<Value, WebSettingsError> {
        let (ids, target) = Self::selection(body)?;
        self.check_actor(actor)?;
        let (changes, digest) = self.snapshot(&ids, target)?;
        let mut random = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut random);
        let token = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(internal)?
            .as_secs_f64()
            + 600.0;
        self.db
            .execute(
                "INSERT OR REPLACE INTO folder_profile_preview VALUES(?,?,?,?,?)",
                params![actor, token, body.to_string(), digest, expires],
            )
            .map_err(internal)?;
        let count = changes
            .iter()
            .filter(|f| f["changed"] == Value::Bool(true))
            .count();
        Ok(json!({"previewId": token, "folders": changes, "changeCount": count}))
    }

    pub fn apply(&self, actor: i64, body: &Value) -> Result<Value, WebSettingsError> {
        let Some(map) = body
            .as_object()
            .filter(|m| m.len() == 2 && m.get("confirm") == Some(&Value::Bool(true)))
        else {
            return Err(WebSettingsError::Invalid(
                "Review the changes and confirm the preview.".into(),
            ));
        };
        let Some(token) = map
            .get("previewId")
            .and_then(Value::as_str)
            .filter(|v| v.len() == 32)
        else {
            return Err(WebSettingsError::Invalid(
                "Review the changes and confirm the preview.".into(),
            ));
        };
        self.check_actor(actor)?;
        let plan: Option<(String, String, f64)> = self.db.query_row(
            "SELECT selection,digest,expires FROM folder_profile_preview WHERE actor=? AND token=?",
            params![actor, token], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional().map_err(internal)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(internal)?
            .as_secs_f64();
        let Some((selection, stored_digest, _expires)) = plan.filter(|p| p.2 > now) else {
            return Err(WebSettingsError::Invalid(
                "This preview has expired or was replaced. Preview the changes again.".into(),
            ));
        };
        let selection: Value = serde_json::from_str(&selection).map_err(internal)?;
        let (ids, target) = Self::selection(&selection)?;
        let (changes, digest) = self.snapshot(&ids, target)?;
        if digest != stored_digest {
            return Err(WebSettingsError::Invalid(
                "Folders or profiles changed after this preview. Preview the changes again.".into(),
            ));
        }
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let result = (|| {
            let mut updated = 0usize;
            for folder in changes.iter().filter(|f| f["changed"] == Value::Bool(true)) {
                updated += self
                    .db
                    .execute(
                        "UPDATE library_folder SET profile_id=? WHERE id=?",
                        params![target, folder["id"].as_i64()],
                    )
                    .map_err(internal)?;
            }
            self.db
                .execute(
                    "DELETE FROM folder_profile_preview WHERE actor=?",
                    params![actor],
                )
                .map_err(internal)?;
            Ok(updated)
        })();
        match result {
            Ok(updated) => {
                self.db.execute_batch("COMMIT").map_err(internal)?;
                let label = if updated == 1 { "folder" } else { "folders" };
                Ok(
                    json!({"updated": updated, "message": format!("Updated quality profiles for {updated} {label}.")}),
                )
            }
            Err(error) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }
}

pub type DirectorySnapshot = (String, Result<Vec<Value>, WebSettingsError>);

pub fn sync_directory(
    db: &Connection,
    config: &Value,
    snapshots: Vec<DirectorySnapshot>,
) -> Result<bool, WebSettingsError> {
    let owner = config.get("owner").unwrap_or(&Value::Null);
    crate::accounts::Accounts::new(db, owner)
        .map_err(|error| WebSettingsError::Internal(error.message().to_string()))?;
    for (provider, snapshot) in snapshots {
        let server = config
            .get("media_providers")
            .and_then(|m| m.get(&provider))
            .and_then(|p| p.get("server_id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match snapshot {
            Ok(rows) => {
                let mut seen = BTreeSet::new();
                for entry in &rows {
                    crate::accounts::Accounts::new(db, owner)
                        .map_err(|error| WebSettingsError::Internal(error.message().to_string()))?
                        .provision(entry, None)
                        .map_err(|error| WebSettingsError::Internal(error.message().to_string()))?;
                    if let Some(remote) = entry.get("remote_id").and_then(Value::as_str) {
                        seen.insert(remote.to_string());
                    }
                }
                let existing: Vec<String> = db
                    .prepare(
                        "SELECT remote_id FROM media_membership WHERE provider=? AND server_id=?",
                    )
                    .map_err(internal)?
                    .query_map(params![provider, server], |r| r.get(0))
                    .map_err(internal)?
                    .collect::<Result<_, _>>()
                    .map_err(internal)?;
                for remote in existing.into_iter().filter(|id| !seen.contains(id)) {
                    db.execute("UPDATE media_membership SET active=0 WHERE provider=? AND server_id=? AND remote_id=?", params![provider, server, remote]).map_err(internal)?;
                }
                db.execute("INSERT INTO directory_status VALUES(?,1,'Synced from the server.',strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),?) ON CONFLICT(provider) DO UPDATE SET ok=excluded.ok,message=excluded.message,checked_at=excluded.checked_at,user_count=excluded.user_count", params![provider, rows.len()]).map_err(internal)?;
            }
            Err(_) => {
                let count: i64 = db
                    .query_row(
                        "SELECT count(*) FROM media_membership WHERE provider=? AND active=1",
                        params![provider],
                        |r| r.get(0),
                    )
                    .map_err(internal)?;
                db.execute("INSERT INTO directory_status VALUES(?,0,'Sync unavailable; existing accounts were kept.',strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),?) ON CONFLICT(provider) DO UPDATE SET ok=excluded.ok,message=excluded.message,checked_at=excluded.checked_at,user_count=excluded.user_count", params![provider, count]).map_err(internal)?;
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    #[test]
    fn branding_is_allowlisted_and_legal_documents_use_fallback() {
        assert!(brand_asset("stories-icon.png"));
        assert!(!brand_asset("settings.json"));
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("LICENSE"), "license").unwrap();
        let document = legal_document(&dir.path().join("web"), "license").unwrap();
        assert_eq!(document.heading, "Software license");
        assert_eq!(document.path, dir.path().join("LICENSE"));
        assert_eq!(
            legal_document(&dir.path().join("web"), "missing")
                .unwrap_err()
                .status(),
            404
        );
    }

    #[test]
    fn storage_reserve_and_free_space_errors_match_reference() {
        assert_eq!(reserve_bytes(&json!({})), 100 * GB);
        assert_eq!(
            reserve_bytes(&json!({"engine":{"minimum_free_gb":1.5}})),
            (1.5 * GB as f64) as u64
        );
        assert_eq!(
            reserve_bytes(&json!({"engine":{"minimum_free_gb":true}})),
            100 * GB
        );
        let error = require_free_bytes(
            &json!({"engine":{"minimum_free_gb":2}}),
            2 * GB,
            GB,
            "a copy",
        )
        .unwrap_err();
        assert_eq!(error.status(), 503);
        assert!(
            error
                .to_string()
                .contains("about 3 GB is needed (2 GB free, 2 GB kept in reserve)")
        );
    }

    fn folder_conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); INSERT INTO gather_user VALUES(1,1,0,NULL);").unwrap();
        crate::profiles::Profiles::new(&c).unwrap();
        c
    }

    #[test]
    fn folder_profile_preview_apply_and_stale_detection() {
        let c = folder_conn();
        let defaults = crate::profiles::Profiles::new(&c)
            .unwrap()
            .defaults()
            .unwrap();
        c.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Shows','/tv','tv')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Anime','/anime','anime')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO library_scan_only VALUES(1)", [])
            .unwrap();
        let body = json!({"folderIds":[1,2],"profileId":defaults["anime"]});
        let preview = FolderProfiles::new(&c).unwrap().preview(1, &body).unwrap();
        assert_eq!(preview["changeCount"], 2);
        assert_eq!(preview["folders"][0]["scanOnly"], true);
        let applied = FolderProfiles::new(&c)
            .unwrap()
            .apply(1, &json!({"previewId":preview["previewId"],"confirm":true}))
            .unwrap();
        assert_eq!(applied["updated"], 2);
        assert_eq!(
            FolderProfiles::new(&c)
                .unwrap()
                .apply(1, &json!({"previewId":preview["previewId"],"confirm":true}))
                .unwrap_err()
                .status(),
            400
        );

        let preview = FolderProfiles::new(&c)
            .unwrap()
            .preview(1, &json!({"folderIds":[1],"profileId":null}))
            .unwrap();
        c.execute("UPDATE library_folder SET name='Changed' WHERE id=1", [])
            .unwrap();
        assert_eq!(
            FolderProfiles::new(&c)
                .unwrap()
                .apply(1, &json!({"previewId":preview["previewId"],"confirm":true}))
                .unwrap_err()
                .status(),
            400
        );
        assert_eq!(
            c.query_row(
                "SELECT profile_id FROM library_folder WHERE id=1",
                [],
                |r| r.get::<_, Option<i64>>(0)
            )
            .unwrap(),
            Some(defaults["anime"])
        );
    }

    #[test]
    fn folder_profile_validation_and_permissions_have_typed_statuses() {
        let c = folder_conn();
        c.execute("INSERT INTO gather_user VALUES(2,0,0,NULL)", [])
            .unwrap();
        let error = FolderProfiles::new(&c)
            .unwrap()
            .preview(2, &json!({"folderIds":[1],"profileId":null}))
            .unwrap_err();
        assert_eq!(error.status(), 403);
        let error = FolderProfiles::new(&c)
            .unwrap()
            .preview(1, &json!({"folderIds":[true],"profileId":null}))
            .unwrap_err();
        assert_eq!(error.status(), 400);
    }

    #[test]
    fn directory_sync_provisions_deactivates_and_keeps_failed_provider_members() {
        let c = Connection::open_in_memory().unwrap();
        let config = json!({"owner":{"username":"owner"},"media_providers":{"emby":{"server_id":"server"}},"user_directory":{"emby":{}}});
        crate::accounts::Accounts::new(&c, &config["owner"]).unwrap();
        let row = json!({"provider":"emby","server_id":"server","remote_id":"reader","name":"Reader","active":true,"admin":false});
        sync_directory(&c, &config, vec![("emby".into(), Ok(vec![row]))]).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM gather_user", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        sync_directory(
            &c,
            &config,
            vec![(
                "emby".into(),
                Err(WebSettingsError::Service("offline".into())),
            )],
        )
        .unwrap();
        assert_eq!(
            c.query_row("SELECT active FROM media_membership", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        sync_directory(&c, &config, vec![("emby".into(), Ok(vec![]))]).unwrap();
        assert_eq!(
            c.query_row("SELECT active FROM media_membership", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn instance_settings_persist_encrypted_and_preserve_hidden_password() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let config = crate::Config::from_value(json!({
            "public_url":"http://localhost:8080",
            "session_secret":"unit-test-session-secret-0123456789",
            "data_dir":dir.path(),
            "owner":{"username":"owner","password_hash":"scrypt$x"}
        }))
        .unwrap();
        let admin = crate::auth::User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        };
        let member = crate::auth::User {
            is_admin: false,
            ..admin.clone()
        };
        let body = json!({
            "name":"Home", "welcome":"Hello", "metadataLanguage":"en-US", "metadataRegion":"US",
            "cacheSeconds":600, "connectTimeout":4, "readTimeout":10, "proxyHops":0,
            "trustedProxyCidrs":[], "outboundProxy":{"url":"http://proxy.test:8080","username":"reader","password":"secret"}
        });
        assert_eq!(
            crate::admin::save_instance(&config, &member, &body)
                .unwrap_err()
                .status(),
            403
        );
        let described = crate::admin::save_instance(&config, &admin, &body).unwrap();
        assert_eq!(described["outboundProxy"]["password"], "");
        assert_eq!(described["outboundProxy"]["passwordConfigured"], true);
        assert_eq!(
            crate::auth::instance_public(&config),
            json!({"name":"Home","welcome":"Hello"})
        );
        let path = dir.path().join("instance.enc");
        assert_ne!(std::fs::read_to_string(&path).unwrap(), body.to_string());
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut unchanged = body.clone();
        unchanged["outboundProxy"]["password"] = json!("");
        crate::admin::save_instance(&config, &admin, &unchanged).unwrap();
        let stored = crate::auth::instance_document(&config);
        assert_eq!(stored["outboundProxy"]["password"], "secret");
    }

    #[test]
    fn public_and_transport_settings_hide_password_and_encode_credentials() {
        let settings = json!({"name":"Home","welcome":"Hello","connectTimeout":4,"readTimeout":10,
            "outboundProxy":{"url":"http://proxy.test:8080","username":"a b","password":"p@ss"}});
        assert_eq!(
            public_instance(&settings),
            json!({"name":"Home","welcome":"Hello"})
        );
        let transport = transport(&settings);
        assert_eq!(transport.connect_timeout, 4);
        assert_eq!(transport.read_timeout, 10);
        assert_eq!(
            transport.proxies["http"],
            "http://a%20b:p%40ss@proxy.test:8080"
        );
        assert!(peer_is_trusted("10.0.0.5", &["10.0.0.0/24".into()]));
        assert!(!peer_is_trusted("10.0.1.5", &["10.0.0.0/24".into()]));
    }
}
