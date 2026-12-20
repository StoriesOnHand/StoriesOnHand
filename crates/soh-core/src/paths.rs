//! Credential-free service addresses and completed-download path mapping.
//!
//! Ported from `storiesonhand_web/addresses.py` and
//! `storiesonhand_web/download_paths.py`. Messages and decisions mirror the
//! Python reference.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const DEFAULT_CLIENT_MEDIA_ROOT: &str = "/data";
pub const DEFAULT_DOWNLOADS_ROOT: &str = "/downloads";
pub const DEFAULT_MANUAL_IMPORT_ROOT: &str = "/imports";
pub const DEFAULT_LIBRARY_ROOT: &str = "/library";
pub const DEFAULT_EXISTING_ROOT: &str = "/existing";
pub const DEFAULT_TEST_LIBRARY: &str = "/testing";
pub const CLIENTS: [&str; 2] = ["sabnzbd", "qbittorrent"];

const ADDRESS_ERROR: &str = "Enter a complete http:// or https:// server address.";
const ADDRESS_CREDENTIALS: &str =
    "Use a server address without a username, password or query string.";
const ADDRESS_PORT: &str = "The server port is invalid.";
const FOLDER_ERROR: &str = "Enter an absolute completed-download folder.";
const FOLDER_TRAVERSAL_ERROR: &str =
    "Enter an absolute completed-download folder without traversal.";
const OUTSIDE_CLIENT: &str = "The file is outside this client\u{2019}s completed-download folder.";
const LOCAL_MOUNT_ERROR: &str =
    "Use a folder inside the app\u{2019}s completed-download mount.";
const MISMATCH: &str =
    "The download path does not match this client. Check its completed-download folder mapping in Connections.";
const LEAVES_MOUNT: &str = "The completed download leaves the approved download mount.";

/// `addresses.valid_url` — returns the address without a trailing slash.
pub fn valid_url(value: &str) -> Result<String> {
    if value.chars().count() > 500
        || value.chars().any(|c| (c as u32) < 33 || (c as u32) == 127)
    {
        return Err(Error::Invalid(ADDRESS_ERROR.into()));
    }
    // Python `urlsplit` never rejects a bad port up front; it fails when
    // `parsed.port` is read. The `url` crate rejects it while parsing, so map
    // parse failures back to the Python messages.
    let parsed = match url::Url::parse(value) {
        Ok(parsed) => parsed,
        Err(_) => {
            if has_http_scheme(value) && authority_has_bad_port(value) {
                return Err(Error::Invalid(ADDRESS_PORT.into()));
            }
            return Err(Error::Invalid(ADDRESS_CREDENTIALS.into()));
        }
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(Error::Invalid(ADDRESS_CREDENTIALS.into()));
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(Error::Invalid(ADDRESS_CREDENTIALS.into()));
    }
    Ok(value.trim_end_matches('/').to_string())
}

fn has_http_scheme(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// True when the authority after the scheme contains a `:` that the URL crate
/// rejected as a port (non-numeric or out of range), ignoring IPv6 brackets
/// and userinfo.
fn authority_has_bad_port(value: &str) -> bool {
    let Some((_, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or("");
    if hostport.starts_with('[') {
        return hostport
            .split_once(']')
            .and_then(|(_, tail)| tail.strip_prefix(':'))
            .is_some();
    }
    hostport.contains(':')
}

// ---------------------------------------------------------------------------
// Remote (downloader-side) paths — mirrors `pathlib.PurePosixPath` /
// `pathlib.PureWindowsPath` part splitting.
// ---------------------------------------------------------------------------

/// Parse an absolute remote path the way `download_paths.remote_path` does.
/// Returns `(normalized, windows)`.
pub fn remote_path(value: &str) -> Result<(String, bool)> {
    let count = value.chars().count();
    if !(1..=1200).contains(&count) || value.chars().any(|c| (c as u32) < 32) {
        return Err(Error::Invalid(FOLDER_ERROR.into()));
    }
    let windows = looks_windows(value);
    if windows {
        remote_windows(value)
    } else {
        remote_posix(value)
    }
}

fn looks_windows(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || value.starts_with("\\\\")
        || value.starts_with("//")
}

fn remote_posix(value: &str) -> Result<(String, bool)> {
    if !value.starts_with('/') || value.contains('\\') {
        return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split('/').filter(|p| !p.is_empty()) {
        if part == ".." {
            return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
        }
        if part != "." {
            parts.push(part);
        }
    }
    let normalized = if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    };
    Ok((normalized, false))
}

fn remote_windows(value: &str) -> Result<(String, bool)> {
    let slashed = value.replace('/', "\\");
    if slashed.starts_with("\\\\") {
        // UNC: \\server\share\...
        let trimmed = slashed.trim_start_matches('\\');
        let mut items = trimmed.split('\\').filter(|p| !p.is_empty());
        let (Some(server), Some(share)) = (items.next(), items.next()) else {
            return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
        };
        let rest: Vec<&str> = items.collect();
        if rest.contains(&"..") {
            return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
        }
        let mut normalized = format!("\\\\{server}\\{share}");
        for part in rest.into_iter().filter(|p| *p != ".") {
            normalized.push('\\');
            normalized.push_str(part);
        }
        return Ok((normalized, true));
    }
    let drive = slashed.chars().next().unwrap_or('C');
    // `C:folder` is drive-relative and therefore not absolute.
    let body = slashed.get(2..).unwrap_or("");
    if slashed.as_bytes().get(1) != Some(&b':') || !body.starts_with('\\') {
        return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
    }
    let rest: Vec<&str> = body.split('\\').filter(|p| !p.is_empty()).collect();
    if rest.contains(&"..") {
        return Err(Error::Invalid(FOLDER_TRAVERSAL_ERROR.into()));
    }
    let mut normalized = format!("{drive}:\\");
    let mut first = true;
    for part in rest.into_iter().filter(|p| *p != ".") {
        if !first {
            normalized.push('\\');
        }
        first = false;
        normalized.push_str(part);
    }
    Ok((normalized, true))
}

/// Split a normalized path into comparable parts including its root marker,
/// mirroring `PurePosixPath.parts` / `PureWindowsPath.parts`.
fn path_parts(path: &str, windows: bool) -> Vec<String> {
    if windows {
        if let Some(rest) = path.strip_prefix("\\\\") {
            let mut items = rest.split('\\').map(|p| p.to_string());
            let server = items.next().unwrap_or_default();
            let share = items.next().unwrap_or_default();
            let mut parts = vec![format!("\\\\{server}"), share];
            parts.extend(items.filter(|p| !p.is_empty()));
            return parts;
        }
        let drive = path.chars().next().unwrap_or('C');
        let mut parts = vec![format!("{drive}:\\")];
        parts.extend(
            path[2..]
                .split('\\')
                .filter(|p| !p.is_empty())
                .map(|p| p.to_string()),
        );
        return parts;
    }
    let mut parts = vec!["/".to_string()];
    parts.extend(
        path.split('/')
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string()),
    );
    parts
}

/// `relative_remote(path, root)` — returns the path parts below `root`.
pub fn relative_remote(path: &str, root: &str) -> Result<Vec<String>> {
    let (value, windows) = remote_path(path)?;
    let (base, base_windows) = remote_path(root)?;
    if windows != base_windows {
        return Err(Error::Invalid(OUTSIDE_CLIENT.into()));
    }
    let value_parts = path_parts(&value, windows);
    let base_parts = path_parts(&base, windows);
    let compare = |parts: &[String]| -> Vec<String> {
        if windows {
            parts.iter().map(|p| p.to_lowercase()).collect()
        } else {
            parts.to_vec()
        }
    };
    if value_parts.len() < base_parts.len()
        || compare(&value_parts[..base_parts.len()]) != compare(&base_parts)
    {
        return Err(Error::Invalid(OUTSIDE_CLIENT.into()));
    }
    Ok(value_parts[base_parts.len()..].to_vec())
}

fn engine_str<'a>(config: &'a serde_json::Value, key: &str, fallback: &'a str) -> &'a str {
    config
        .get("engine")
        .and_then(|e| e.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or(fallback)
}

/// Default `(remote_download_root, local_download_root)` from config engine.
pub fn defaults(config: &serde_json::Value) -> (String, String) {
    let client_root = engine_str(config, "client_media_root", DEFAULT_CLIENT_MEDIA_ROOT);
    let downloads_root = engine_str(config, "downloads_root", DEFAULT_DOWNLOADS_ROOT);
    (posix_join(client_root, "downloads"), downloads_root.to_string())
}

fn posix_join(base: &str, tail: &str) -> String {
    match base.trim_end_matches('/') {
        "" => format!("/{tail}"),
        trimmed => format!("{trimmed}/{tail}"),
    }
}

/// Lexical POSIX normalization (`posixpath.normpath`-like).
fn posix_norm(value: &str) -> String {
    let absolute = value.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split('/').filter(|p| !p.is_empty()) {
        match part {
            "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// `validate_mapping(config, remote, local) -> (remote, local)`.
pub fn validate_mapping(
    config: &serde_json::Value,
    remote: &str,
    local: &str,
) -> Result<(String, String)> {
    remote_path(remote)?;
    let count = local.chars().count();
    if !(1..=1200).contains(&count) || local.chars().any(|c| (c as u32) < 32) {
        return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
    }
    let base = defaults(config).1;
    // Mirrors `bool(Path(base).drive)`: only true when the app itself runs on
    // Windows with a drive-letter base.
    let native_windows = base.as_bytes().get(1) == Some(&b':');
    let (normalized_remote, _) = remote_path(remote)?;
    if native_windows {
        let root = base.replace('/', "\\");
        let Ok((normalized_base, _)) = remote_windows(&root) else {
            return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
        };
        if !looks_windows(local) {
            return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
        }
        let (normalized, _) = remote_windows(local)?;
        let (path_parts, root_parts) = (
            path_parts(&normalized, true),
            path_parts(&normalized_base, true),
        );
        let lower = |parts: &[String]| parts.iter().map(|p| p.to_lowercase()).collect::<Vec<_>>();
        if lower(&path_parts).get(..root_parts.len()) != Some(lower(&root_parts).as_slice()) {
            return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
        }
        return Ok((normalized_remote, normalized));
    }
    if !local.starts_with('/') || local.contains('\\') {
        return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
    }
    let segments: Vec<&str> = local.split('/').filter(|p| !p.is_empty()).collect();
    if segments.contains(&"..") {
        return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
    }
    let normalized = format!(
        "/{}",
        segments
            .iter()
            .filter(|p| **p != ".")
            .copied()
            .collect::<Vec<_>>()
            .join("/")
    );
    let root = posix_norm(&base);
    let root_parts: Vec<&str> = root.split('/').filter(|p| !p.is_empty()).collect();
    let local_parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty()).collect();
    if local_parts.len() < root_parts.len() || local_parts[..root_parts.len()] != root_parts[..] {
        return Err(Error::Invalid(LOCAL_MOUNT_ERROR.into()));
    }
    Ok((normalized_remote, normalized))
}

/// Resolve the way `Path.resolve()` does without requiring the path to exist:
/// canonicalize the longest existing ancestor and append the remainder.
fn resolve_lenient(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut existing = absolute.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&existing) {
            let mut out = real;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                if !existing.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    lexical_norm(&absolute)
}

fn lexical_norm(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_inside(base: &Path, path: &Path) -> bool {
    path.starts_with(base)
}

/// `manual_source_mounts(config)` — approved manual-import roots.
pub fn manual_source_mounts(config: &serde_json::Value) -> BTreeMap<String, PathBuf> {
    let mut roots = BTreeMap::new();
    let downloads = resolve_lenient(Path::new(&defaults(config).1));
    roots.insert("downloads".to_string(), downloads.clone());
    let value = engine_str(config, "manual_import_root", DEFAULT_MANUAL_IMPORT_ROOT);
    let staging = PathBuf::from(value);
    if !staging.is_absolute() {
        return roots;
    }
    let protected: Vec<PathBuf> = [
        ("library_root", DEFAULT_LIBRARY_ROOT),
        ("existing_root", DEFAULT_EXISTING_ROOT),
        ("test_library", DEFAULT_TEST_LIBRARY),
    ]
    .iter()
    .map(|(key, fallback)| resolve_lenient(Path::new(engine_str(config, key, fallback))))
    .chain(std::iter::once(downloads))
    .collect();
    match std::fs::symlink_metadata(&staging) {
        Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => {}
        _ => return roots,
    }
    let staging = resolve_lenient(&staging);
    if protected
        .iter()
        .all(|path| !is_inside(path, &staging) && !is_inside(&staging, path))
    {
        roots.insert("staging".to_string(), staging);
    }
    roots
}

// ---------------------------------------------------------------------------
// Fingerprint — compatible with Python `json.dumps(values, sort_keys=True)`
// ---------------------------------------------------------------------------

fn py_json(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(true) => out.push_str("true"),
        serde_json::Value::Bool(false) => out.push_str("false"),
        serde_json::Value::Number(number) => out.push_str(&number.to_string()),
        serde_json::Value::String(text) => py_string(text, out),
        serde_json::Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                py_json(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                py_string(key, out);
                out.push_str(": ");
                py_json(&map[key], out);
            }
            out.push('}');
        }
    }
}

fn py_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x80 => out.push(c),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    out.push('"');
}

fn fingerprint_value(config: &serde_json::Value) -> serde_json::Value {
    let (remote, local) = defaults(config);
    let manual_import = engine_str(config, "manual_import_root", DEFAULT_MANUAL_IMPORT_ROOT);
    let clients = config.get("download_clients");
    let mut client_map = serde_json::Map::new();
    for client in CLIENTS {
        let mut selected = serde_json::Map::new();
        if let Some(settings) = clients.and_then(|c| c.get(client)).and_then(|v| v.as_object()) {
            for key in ["remote_download_root", "local_download_root"] {
                if let Some(value) = settings.get(key) {
                    selected.insert(key.to_string(), value.clone());
                }
            }
        }
        client_map.insert(client.to_string(), serde_json::Value::Object(selected));
    }
    serde_json::Value::Array(vec![
        serde_json::Value::Array(vec![
            serde_json::Value::String(remote),
            serde_json::Value::String(local),
        ]),
        serde_json::Value::String(manual_import.to_string()),
        serde_json::Value::Object(client_map),
    ])
}

/// `fingerprint(config)` — SHA-256 over the sorted JSON of the path settings.
pub fn fingerprint(config: &serde_json::Value) -> String {
    let mut text = String::new();
    py_json(&fingerprint_value(config), &mut text);
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// `resolve(config, client, source)` — maps a remote finished download to a
/// path inside the approved local download mount.
pub fn resolve(
    config: &serde_json::Value,
    client: &str,
    source: &str,
) -> Result<(PathBuf, PathBuf)> {
    let (remote, local) = defaults(config);
    let settings = if CLIENTS.contains(&client) {
        config
            .get("download_clients")
            .and_then(|c| c.get(client))
            .and_then(|v| v.as_object())
    } else {
        None
    };
    let remote = settings
        .and_then(|s| s.get("remote_download_root"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or(remote);
    let local = settings
        .and_then(|s| s.get("local_download_root"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or(local);
    let mapped_result = validate_mapping(config, &remote, &local)
        .map_err(|_| Error::Invalid(MISMATCH.into()))
        .and_then(|(remote, local)| {
            relative_remote(source, &remote)
                .map(|relative| (local, relative))
                .map_err(|_| Error::Invalid(MISMATCH.into()))
        });
    let (local, relative) = mapped_result?;
    let root = resolve_lenient(Path::new(&defaults(config).1));
    let mapped = resolve_lenient(Path::new(&local));
    let mut path = mapped.clone();
    for part in &relative {
        path.push(part);
    }
    let path = resolve_lenient(&path);
    if !is_inside(&root, &mapped) || !is_inside(&mapped, &path) || !is_inside(&root, &path) {
        return Err(Error::Invalid(LEAVES_MOUNT.into()));
    }
    Ok((root, path))
}

/// `job_client(job)` — normalizes the shared qBittorrent job client id.
pub fn job_client(job: &serde_json::Value) -> Option<String> {
    let client = job
        .get("client_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let prefix = client.split(':').next().unwrap_or("");
    let normalized = if prefix == "qbittorrent-shared" {
        "qbittorrent"
    } else {
        prefix
    };
    Some(normalized.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn valid_url_matches_python_rules() {
        assert_eq!(
            valid_url("https://prowlarr.local:9696/").unwrap(),
            "https://prowlarr.local:9696"
        );
        assert_eq!(
            valid_url("https://host.example///").unwrap(),
            "https://host.example"
        );
        assert_eq!(
            valid_url("http://192.168.50.20:8080").unwrap(),
            "http://192.168.50.20:8080"
        );
        for bad in [
            "",
            "ftp://host/",
            "https://user:pass@host/",
            "https://host/?a=1",
            "https://host/#x",
            "https://",
        ] {
            let message = valid_url(bad).unwrap_err().to_string();
            assert_eq!(
                message,
                "Use a server address without a username, password or query string.",
                "{bad}"
            );
        }
        assert_eq!(
            valid_url("https://host:99999/").unwrap_err().to_string(),
            "The server port is invalid."
        );
        assert_eq!(
            valid_url("https://host:abc/").unwrap_err().to_string(),
            "The server port is invalid."
        );
        let long = format!("https://host/{}", "a".repeat(500));
        assert_eq!(valid_url(&long).unwrap_err().to_string(), ADDRESS_ERROR);
        assert_eq!(
            valid_url("https://host/ space").unwrap_err().to_string(),
            ADDRESS_ERROR
        );
    }

    #[test]
    fn remote_paths_posix_and_windows() {
        assert_eq!(
            remote_path("/data/downloads/").unwrap(),
            ("/data/downloads".into(), false)
        );
        assert_eq!(remote_path("/").unwrap(), ("/".into(), false));
        for bad in ["", "data/downloads", "/data/../etc", "/data\\downloads"] {
            assert!(remote_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            remote_path("C:\\Downloads\\Movies").unwrap(),
            ("C:\\Downloads\\Movies".into(), true)
        );
        assert_eq!(
            remote_path("C:/Downloads/").unwrap(),
            ("C:\\Downloads".into(), true)
        );
        assert!(remote_path("C:Downloads").is_err());
        assert!(remote_path("C:\\Downloads\\..\\x").is_err());
        assert_eq!(
            relative_remote("/data/downloads/Movie/file.mkv", "/data/downloads").unwrap(),
            vec!["Movie", "file.mkv"]
        );
        assert_eq!(
            relative_remote("C:\\Downloads\\Movie\\f.mkv", "c:\\downloads").unwrap(),
            vec!["Movie", "f.mkv"]
        );
        assert!(relative_remote("/data/uploads/file", "/data/downloads").is_err());
        assert!(relative_remote("/data/downloads/../x", "/data/downloads").is_err());
        assert!(relative_remote("C:\\Downloads\\x", "/data/downloads").is_err());
        assert_eq!(
            relative_remote("/data/downloads2/x", "/data/downloads")
                .unwrap_err()
                .to_string(),
            "The file is outside this client\u{2019}s completed-download folder."
        );
    }

    #[test]
    fn defaults_use_engine_roots() {
        let config = json!({"engine": {"client_media_root": "/mnt/media/"}});
        assert_eq!(
            defaults(&config),
            ("/mnt/media/downloads".into(), "/downloads".into())
        );
        let config = json!({"engine": {"downloads_root": "/srv/dl"}});
        assert_eq!(
            defaults(&config),
            ("/data/downloads".into(), "/srv/dl".into())
        );
    }

    #[test]
    fn validate_mapping_confines_local_paths() {
        let config = json!({"engine": {"downloads_root": "/downloads"}});
        assert_eq!(
            validate_mapping(&config, "/data/downloads", "/downloads/movies/").unwrap(),
            ("/data/downloads".into(), "/downloads/movies".into())
        );
        assert!(validate_mapping(&config, "/data", "/etc/passwd").is_err());
        assert!(validate_mapping(&config, "/data", "/downloads/../etc").is_err());
        assert!(validate_mapping(&config, "/data", "/downloads\\movies").is_err());
        assert_eq!(
            validate_mapping(&config, "/data", "/etc")
                .unwrap_err()
                .to_string(),
            "Use a folder inside the app\u{2019}s completed-download mount."
        );
    }

    #[test]
    fn fingerprint_matches_reference_layout() {
        let config =
            json!({"engine": {"client_media_root": "/data", "downloads_root": "/downloads"}});
        let expected_input = "[[\"/data/downloads\", \"/downloads\"], \"/imports\", {\"qbittorrent\": {}, \"sabnzbd\": {}}]";
        let mut hasher = Sha256::new();
        hasher.update(expected_input.as_bytes());
        assert_eq!(fingerprint(&config), format!("{:x}", hasher.finalize()));
        assert_eq!(
            fingerprint(&config),
            "7cd655df85f4597780d58f5cbacd5edab7e4e640309f99b28a7f7c45b7509bf8"
        );
    }

    #[test]
    fn fingerprint_includes_client_mappings() {
        let config = json!({
            "engine": {"downloads_root": "/downloads"},
            "download_clients": {
                "sabnzbd": {"remote_download_root": "C:\\Done", "local_download_root": "/downloads", "enabled": true},
            },
        });
        let expected_input = "[[\"/data/downloads\", \"/downloads\"], \"/imports\", {\"qbittorrent\": {}, \"sabnzbd\": {\"local_download_root\": \"/downloads\", \"remote_download_root\": \"C:\\\\Done\"}}]";
        let mut hasher = Sha256::new();
        hasher.update(expected_input.as_bytes());
        assert_eq!(fingerprint(&config), format!("{:x}", hasher.finalize()));
        assert_eq!(
            fingerprint(&config),
            "63328ecf2f90ff49ae08030be017e8f1b5651a29ac6422fb04954bf199c6f9b8"
        );
    }

    #[test]
    fn resolve_maps_inside_downloads_only() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        std::fs::create_dir_all(downloads.join("movies")).unwrap();
        let config = json!({
            "engine": {"client_media_root": "/data", "downloads_root": downloads.to_string_lossy()},
        });
        let (root, path) = resolve(&config, "qbittorrent", "/data/downloads/movies/a.mkv").unwrap();
        assert_eq!(root, std::fs::canonicalize(&downloads).unwrap());
        assert_eq!(path, root.join("movies").join("a.mkv"));
        assert!(resolve(&config, "qbittorrent", "/data/downloads/../../etc/passwd").is_err());
        assert_eq!(
            resolve(&config, "sabnzbd", "/other/file.mkv")
                .unwrap_err()
                .to_string(),
            MISMATCH
        );
    }

    #[test]
    fn resolve_rejects_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, downloads.join("escape")).unwrap();
        let config = json!({
            "engine": {"client_media_root": "/data", "downloads_root": downloads.to_string_lossy()},
        });
        let error = resolve(&config, "qbittorrent", "/data/downloads/escape/file.mkv").unwrap_err();
        assert_eq!(error.to_string(), LEAVES_MOUNT);
    }

    #[test]
    fn job_client_normalizes_shared_qbittorrent() {
        assert_eq!(
            job_client(&json!({"client_id": "qbittorrent-shared:1"})),
            Some("qbittorrent".into())
        );
        assert_eq!(
            job_client(&json!({"client_id": "sabnzbd:3"})),
            Some("sabnzbd".into())
        );
    }

    #[test]
    fn manual_mounts_skip_symlinked_staging() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        let staging = dir.path().join("staging");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &staging).unwrap();
        let config = json!({
            "engine": {
                "downloads_root": downloads.to_string_lossy(),
                "manual_import_root": staging.to_string_lossy(),
            },
        });
        let roots = manual_source_mounts(&config);
        assert!(roots.contains_key("downloads"));
        assert!(!roots.contains_key("staging"));
        std::fs::remove_file(&staging).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        let roots = manual_source_mounts(&config);
        assert!(roots.contains_key("staging"));
    }
}
