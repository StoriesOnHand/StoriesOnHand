//! Automatic metadata write-back after an acquisition import.
//!
//! Administrators can enable embedded EPUB metadata updates and player-facing
//! sidecars in settings. The hook is deliberately best-effort: file imports
//! succeed even when an individual book cannot be rewritten or a hand-edited
//! sidecar has to be preserved. Every skip is reported as a notice so the job
//! record explains what happened instead of silently dropping metadata.

use std::io::Read;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::sidecars::TEXT_MARKER;

/// Stored in `engine_setting`.
pub const SETTING_KEY: &str = "import-metadata-settings";

pub const PLAYERS: [&str; 4] = ["plex", "emby", "jellyfin", "kodi"];
pub const SIDECAR_KINDS: [&str; 3] = ["nfo", "plexmatch", "artwork"];
pub const LINK_MODES: [&str; 2] = ["copy", "hardlink"];

pub fn defaults() -> Value {
    json!({
        "ebookTagging": false,
        "ebookSidecar": true,
        "mediaSidecars": false,
        "players": [],
        "sidecarKinds": ["nfo", "plexmatch"],
        "linkMode": "copy",
        "filePermissions": "",
        "fileUid": "",
        "fileGid": "",
        "calibreRetag": false,
        "calibreServerUrl": "",
        "calibreToken": "",
        "artworkDownload": false
    })
}

/// Parse an administratively configured permission mode such as `0640`.
/// Empty input means "leave permissions unchanged".
pub fn parse_permission_mode(raw: &str) -> Result<Option<u32>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let digits = raw.strip_prefix("0o").unwrap_or(raw);
    if !(3..=4).contains(&digits.len()) || !digits.chars().all(|c| ('0'..='7').contains(&c)) {
        return Err("Choose file permissions between 0000 and 0777, or leave blank.".into());
    }
    let bits = u32::from_str_radix(digits, 8)
        .map_err(|_| "Choose file permissions between 0000 and 0777, or leave blank.".to_string())?;
    if bits > 0o777 {
        return Err("Choose file permissions between 0000 and 0777, or leave blank.".into());
    }
    Ok(Some(bits))
}

/// Parse an administratively configured numeric uid or gid. Empty input means
/// "leave that ownership component unchanged".
pub fn parse_owner_id(raw: &str, label: &str) -> Result<Option<u32>, String> {
    let raw = raw.trim();
    let message = format!("Choose a numeric {label} between 0 and 4294967295, or leave blank.");
    if raw.is_empty() {
        return Ok(None);
    }
    if !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(message);
    }
    let value = raw.parse::<u32>().map_err(|_| message.clone())?;
    Ok(Some(value))
}

/// Effective permission bits from stored settings, if configured.
pub fn permission_mode(settings: &Value) -> Option<u32> {
    settings
        .get("filePermissions")
        .and_then(Value::as_str)
        .and_then(|raw| parse_permission_mode(raw).ok().flatten())
}

/// Effective uid/gid from stored settings, if configured.
pub fn ownership(settings: &Value) -> (Option<u32>, Option<u32>) {
    let uid = settings
        .get("fileUid")
        .and_then(Value::as_str)
        .and_then(|raw| parse_owner_id(raw, "uid").ok().flatten());
    let gid = settings
        .get("fileGid")
        .and_then(Value::as_str)
        .and_then(|raw| parse_owner_id(raw, "gid").ok().flatten());
    (uid, gid)
}

fn normalized_owner_id(value: Option<&Value>, label: &str) -> Result<String, String> {
    let message = format!("Choose a numeric {label} between 0 and 4294967295, or leave blank.");
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(raw)) => match parse_owner_id(raw, label)? {
            Some(id) => Ok(id.to_string()),
            None => Ok(String::new()),
        },
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|id| *id <= u32::MAX as u64)
            .map(|id| id.to_string())
            .ok_or(message),
        Some(_) => Err(message),
    }
}

fn normalized_calibre_url(value: Option<&Value>) -> Result<String, String> {
    let raw = match value {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(text)) => text.trim(),
        Some(_) => return Err("Enter a valid http or https Calibre server address.".into()),
    };
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.len() > 2000 || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Enter a valid http or https Calibre server address.".into());
    }
    let parsed = url::Url::parse(raw)
        .map_err(|_| "Enter a valid http or https Calibre server address.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Enter a valid http or https Calibre server address.".into());
    }
    Ok(raw.trim_end_matches('/').to_string())
}

fn normalized_calibre_token(value: Option<&Value>) -> Result<String, String> {
    let raw = match value {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(text)) => text.trim(),
        Some(_) => return Err("The Calibre token is invalid.".into()),
    };
    if raw.len() > 4000 || raw.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | b'\0')) {
        return Err("The Calibre token is invalid.".into());
    }
    Ok(raw.to_string())
}

fn truthy(value: &Value, key: &str, default: bool) -> Result<bool, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(format!("Choose on or off for {key}.")),
    }
}

fn name_list(
    value: Option<&Value>,
    allowed: &[&str],
    label: &str,
) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err(format!("Choose supported {label}."));
    };
    let mut out = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else {
            return Err(format!("Choose supported {label}."));
        };
        let cleaned = raw.trim().to_ascii_lowercase();
        if !allowed.contains(&cleaned.as_str()) || out.contains(&cleaned) {
            return Err(format!("Choose supported {label}."));
        }
        out.push(cleaned);
    }
    Ok(out)
}

pub fn validate(value: &Value) -> Result<Value, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Check the automatic metadata settings.".to_string())?;
    let allowed_keys = [
        "ebookTagging",
        "ebookSidecar",
        "mediaSidecars",
        "players",
        "sidecarKinds",
        "linkMode",
        "filePermissions",
        "fileUid",
        "fileGid",
        "calibreRetag",
        "calibreServerUrl",
        "calibreToken",
        "calibreTokenConfigured",
        "artworkDownload",
    ];
    if object.keys().any(|key| !allowed_keys.contains(&key.as_str())) {
        return Err("Check the automatic metadata settings.".into());
    }
    let ebook_tagging = truthy(value, "ebookTagging", false)?;
    let ebook_sidecar = truthy(value, "ebookSidecar", true)?;
    let media_sidecars = truthy(value, "mediaSidecars", false)?;
    let artwork_download = truthy(value, "artworkDownload", false)?;
    let calibre_retag = truthy(value, "calibreRetag", false)?;
    let link_mode = match value.get("linkMode") {
        None | Some(Value::Null) => "copy".to_string(),
        Some(Value::String(raw)) => {
            let cleaned = raw.trim().to_ascii_lowercase();
            if !LINK_MODES.contains(&cleaned.as_str()) {
                return Err("Choose copy or hardlink for imported files.".into());
            }
            cleaned
        }
        Some(_) => return Err("Choose copy or hardlink for imported files.".into()),
    };
    let permissions = match value.get("filePermissions") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(raw)) => match parse_permission_mode(raw)? {
            Some(bits) => format!("{bits:04o}"),
            None => String::new(),
        },
        Some(_) => return Err("Choose file permissions between 0000 and 0777, or leave blank.".into()),
    };
    let file_uid = normalized_owner_id(value.get("fileUid"), "uid")?;
    let file_gid = normalized_owner_id(value.get("fileGid"), "gid")?;
    let calibre_url = normalized_calibre_url(value.get("calibreServerUrl"))?;
    let calibre_token = normalized_calibre_token(value.get("calibreToken"))?;
    let players = name_list(value.get("players"), &PLAYERS, "media players")?;
    let mut kinds = name_list(
        value.get("sidecarKinds"),
        &SIDECAR_KINDS,
        "sidecar kinds",
    )?;
    if kinds.is_empty() && media_sidecars {
        // Configured-player defaults: Plex understands .plexmatch and .nfo,
        // while Emby/Jellyfin/Kodi read .nfo. Artwork is only produced when
        // artwork bytes are available; the text sidecars are always safe.
        kinds.push("nfo".into());
        if players.is_empty() || players.iter().any(|player| player == "plex") {
            kinds.push("plexmatch".into());
        }
    }
    Ok(json!({
        "ebookTagging": ebook_tagging,
        "ebookSidecar": ebook_sidecar,
        "mediaSidecars": media_sidecars,
        "players": players,
        "sidecarKinds": kinds,
        "linkMode": link_mode,
        "filePermissions": permissions,
        "fileUid": file_uid,
        "fileGid": file_gid,
        "calibreRetag": calibre_retag,
        "calibreServerUrl": calibre_url,
        "calibreToken": calibre_token,
        "artworkDownload": artwork_download
    }))
}

pub fn load(conn: &Connection) -> Value {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key=?",
            [SETTING_KEY],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| validate(&value).ok())
        .unwrap_or_else(defaults)
}

/// Settings safe to return to the administration UI: the Calibre token is
/// never echoed back, only whether one is stored.
pub fn described(conn: &Connection) -> Value {
    let mut settings = load(conn);
    let configured = settings
        .get("calibreToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty());
    if let Some(object) = settings.as_object_mut() {
        object.insert("calibreTokenConfigured".into(), json!(configured));
        object.insert("calibreToken".into(), json!(""));
    }
    settings
}

/// Validate a save candidate while preserving an already stored Calibre token
/// when the same server address is kept and the submitted token is blank.
pub fn prepare_save(stored: &Value, candidate: &Value) -> Result<Value, String> {
    let mut candidate = candidate.clone();
    let Some(object) = candidate.as_object_mut() else {
        return validate(&candidate);
    };
    object.remove("calibreTokenConfigured");
    let old_token = stored
        .get("calibreToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let old_url = stored
        .get("calibreServerUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_string();
    let submitted_empty = match object.get("calibreToken") {
        None | Some(Value::Null) => true,
        Some(Value::String(raw)) => raw.trim().is_empty(),
        Some(_) => false,
    };
    if submitted_empty && !old_token.is_empty() {
        let submitted_url = match object.get("calibreServerUrl") {
            None | Some(Value::Null) => old_url.clone(),
            Some(Value::String(raw)) => raw
                .trim()
                .trim_end_matches('/')
                .to_string(),
            Some(_) => String::new(),
        };
        if submitted_url == old_url {
            object.insert("calibreToken".into(), json!(old_token));
        }
    }
    validate(&candidate)
}

fn is_epub(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("epub"))
}

fn is_mobi(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("mobi")
                || value.eq_ignore_ascii_case("azw3")
                || value.eq_ignore_ascii_case("azw")
        })
}

fn is_reading_kind(kind: &str) -> bool {
    matches!(
        kind,
        "book" | "audiobook" | "manga" | "manhwa" | "comic" | "webtoon"
    )
}

fn positive_id(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().filter(|id| *id > 0),
        Value::String(raw) => raw.trim().parse::<i64>().ok().filter(|id| *id > 0),
        _ => None,
    }
}

/// Calibre book id carried by a catalog/inventory reading item.
pub fn calibre_book_id(item: &Value) -> Option<i64> {
    for key in ["calibreId", "calibre_id"] {
        if let Some(id) = item.get(key).and_then(positive_id) {
            return Some(id);
        }
    }
    for container in ["calibre", "metadata"] {
        if let Some(object) = item.get(container) {
            for key in ["id", "bookId", "calibreId"] {
                if let Some(id) = object.get(key).and_then(positive_id) {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// Retag a reading item in its Calibre Content Server record. Guarded: only
/// reading items with a Calibre book id and a configured server are sent.
pub fn retag_calibre(
    settings: &Value,
    item: &Value,
    transport: &dyn crate::provider_integrations::CalibreWriteTransport,
) -> Result<Value, String> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if !is_reading_kind(kind) {
        return Err("Calibre retag is only available for reading items.".into());
    }
    let book_id = calibre_book_id(item)
        .ok_or_else(|| "This reading item has no Calibre book id.".to_string())?;
    let server_url = settings
        .get("calibreServerUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if server_url.is_empty() {
        return Err("Calibre server address is not configured.".into());
    }
    let token = settings
        .get("calibreToken")
        .and_then(Value::as_str)
        .unwrap_or("");
    let result = crate::provider_integrations::push_calibre_metadata(
        transport,
        server_url,
        token,
        book_id,
        item,
    )
    .map_err(|error| error.message().to_string())?;
    Ok(json!({
        "kind": "calibre",
        "calibreId": book_id,
        "status": result.get("status").cloned().unwrap_or(Value::Null),
        "message": result.get("message").cloned().unwrap_or(Value::Null)
    }))
}

fn sidecar_is_generated(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .map(|text| text.contains(TEXT_MARKER))
        .unwrap_or(false)
}

/// Bounded artwork bytes supplied to the sidecar writer after an import.
#[derive(Debug, Clone, Default)]
pub struct ImportArtwork {
    pub poster: Option<Vec<u8>>,
    pub fanart: Option<Vec<u8>>,
    pub notices: Vec<String>,
}

fn artwork_url(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    if raw.starts_with("https://") || raw.starts_with("http://") {
        Some(raw.to_string())
    } else {
        None
    }
}

/// Poster and fanart URLs carried in stored item metadata.
pub fn artwork_urls(item: &Value) -> (Option<String>, Option<String>) {
    let poster = artwork_url(
        item.get("cover")
            .or_else(|| item.get("poster"))
            .or_else(|| item.get("posterUrl"))
            .or_else(|| item.get("coverUrl")),
    );
    let fanart = artwork_url(
        item.get("backdrop")
            .or_else(|| item.get("fanart"))
            .or_else(|| item.get("backdropUrl"))
            .or_else(|| item.get("fanartUrl")),
    );
    (poster, fanart)
}

/// Fetch one artwork image with a short timeout and a hard size cap. Failures
/// are returned as errors so the import can report a notice and continue.
pub fn fetch_artwork_url(url: &str) -> Result<Vec<u8>, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Artwork URLs must use http or https.".into());
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(8))
        .build();
    let response = agent
        .get(url)
        .set("Accept", "image/jpeg,image/png,image/*")
        .call()
        .map_err(|_| "Artwork could not be downloaded.".to_string())?;
    if response.status() != 200 {
        return Err(format!("Artwork download returned HTTP {}.", response.status()));
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(5 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Artwork could not be read.".to_string())?;
    if bytes.is_empty() {
        return Err("Artwork download was empty.".into());
    }
    if bytes.len() > 5 * 1024 * 1024 {
        return Err("Artwork download exceeded the 5 MB limit.".into());
    }
    Ok(bytes)
}

/// Download configured artwork for an item. Never panics or blocks an import
/// indefinitely: each failure becomes a notice and the sidecar writer falls
/// back to writing text sidecars only.
pub fn fetch_artwork(item: &Value) -> ImportArtwork {
    let mut out = ImportArtwork::default();
    let (poster_url, fanart_url) = artwork_urls(item);
    if poster_url.is_none() && fanart_url.is_none() {
        out.notices
            .push("Artwork download skipped: item metadata has no artwork URL.".into());
        return out;
    }
    if let Some(url) = poster_url {
        match fetch_artwork_url(&url) {
            Ok(bytes) => out.poster = Some(bytes),
            Err(message) => out.notices.push(format!("Skipped poster download: {message}")),
        }
    }
    if let Some(url) = fanart_url {
        match fetch_artwork_url(&url) {
            Ok(bytes) => out.fanart = Some(bytes),
            Err(message) => out.notices.push(format!("Skipped fanart download: {message}")),
        }
    }
    out
}

/// Apply configured automatic metadata work to freshly imported files.
/// Returns a summary containing each applied action and any safe skips.
pub fn apply_after_import(conn: &Connection, item: &Value, paths: &[std::path::PathBuf]) -> Value {
    let settings = load(conn);
    let media_sidecars = settings
        .get("mediaSidecars")
        .and_then(Value::as_bool)
        == Some(true);
    let artwork_download = settings
        .get("artworkDownload")
        .and_then(Value::as_bool)
        == Some(true);
    let kinds: Vec<String> = settings
        .get("sidecarKinds")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let artwork = (media_sidecars && artwork_download && kinds.iter().any(|kind| kind == "artwork"))
        .then(|| fetch_artwork(item));
    apply_after_import_with(conn, item, paths, artwork)
}

/// Same as [`apply_after_import`] but with caller-supplied artwork bytes,
/// which keeps the sidecar path testable without network access.
pub fn apply_after_import_with(
    conn: &Connection,
    item: &Value,
    paths: &[std::path::PathBuf],
    artwork: Option<ImportArtwork>,
) -> Value {
    apply_after_import_parts(
        conn,
        item,
        paths,
        artwork,
        &crate::provider_integrations::HttpCalibreWriteTransport,
    )
}

/// Testable core hook with explicit artwork bytes and Calibre transport.
pub fn apply_after_import_parts(
    conn: &Connection,
    item: &Value,
    paths: &[std::path::PathBuf],
    artwork: Option<ImportArtwork>,
    calibre_transport: &dyn crate::provider_integrations::CalibreWriteTransport,
) -> Value {
    let settings = load(conn);
    let mut applied = Vec::new();
    let mut notices = Vec::new();
    let ebook_tagging = settings
        .get("ebookTagging")
        .and_then(Value::as_bool)
        == Some(true);
    let ebook_sidecar = settings
        .get("ebookSidecar")
        .and_then(Value::as_bool)
        != Some(false);
    let media_sidecars = settings
        .get("mediaSidecars")
        .and_then(Value::as_bool)
        == Some(true);
    let calibre_retag = settings
        .get("calibreRetag")
        .and_then(Value::as_bool)
        == Some(true);
    let kinds: Vec<String> = settings
        .get("sidecarKinds")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if !ebook_tagging && !media_sidecars && !calibre_retag {
        return json!({"applied": [], "notices": [], "skipped": "disabled"});
    }
    if let Some(artwork) = &artwork {
        notices.extend(artwork.notices.iter().cloned());
    }
    if calibre_retag {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if is_reading_kind(kind) {
            match retag_calibre(&settings, item, calibre_transport) {
                Ok(result) => applied.push(result),
                Err(message) => notices.push(format!("Skipped Calibre retag: {message}")),
            }
        }
    }
    for path in paths {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("imported file");
        if ebook_tagging && is_epub(path) {
            let opf_path = path.with_extension("opf");
            let mut write_sidecar = ebook_sidecar;
            if write_sidecar && opf_path.exists() && !sidecar_is_generated(&opf_path) {
                write_sidecar = false;
                notices.push(format!(
                    "Kept hand-edited OPF sidecar for {name}; embedded EPUB metadata was still updated."
                ));
            }
            match crate::ebook_metadata::write_epub_metadata(path, item, None, write_sidecar) {
                Ok(result) => applied.push(json!({
                    "kind": "ebook",
                    "path": path,
                    "changed": result.get("changed").cloned().unwrap_or(json!(false)),
                    "sidecar": result.get("sidecar").cloned().unwrap_or(Value::Null)
                })),
                Err(message) => notices.push(format!(
                    "Skipped embedded metadata for {name}: {message}"
                )),
            }
        } else if ebook_tagging && is_mobi(path) {
            match crate::ebook_metadata::write_mobi_metadata(path, item) {
                Ok(result) => applied.push(json!({
                    "kind": "ebook",
                    "format": path
                        .extension()
                        .and_then(|value| value.to_str())
                        .map(str::to_ascii_lowercase),
                    "path": path,
                    "changed": result.get("changed").cloned().unwrap_or(json!(false)),
                    "backup": result.get("backup").cloned().unwrap_or(Value::Null)
                })),
                Err(message) => notices.push(format!(
                    "Skipped embedded metadata for {name}: {message}"
                )),
            }
        }
        if media_sidecars && !kinds.is_empty() {
            for kind in &kinds {
                match crate::sidecars::write_media_sidecars(
                    path,
                    item,
                    artwork.as_ref().and_then(|value| value.poster.as_deref()),
                    artwork.as_ref().and_then(|value| value.fanart.as_deref()),
                    std::slice::from_ref(kind),
                ) {
                    Ok(result) => {
                        let files = result.get("files").cloned().unwrap_or(json!([]));
                        applied.push(json!({
                            "kind": "sidecar",
                            "sidecarKind": kind,
                            "path": path,
                            "files": files
                        }));
                    }
                    Err(message) => notices.push(format!(
                        "Skipped {kind} sidecar for {name}: {message}"
                    )),
                }
            }
        }
    }
    json!({"applied": applied, "notices": notices})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn settings_validate_defaults_and_configured_players() {
        assert_eq!(load(&conn()), defaults());
        assert_eq!(
            validate(&json!({"ebookTagging": true, "mediaSidecars": true, "players": ["Plex", "kodi"]}))
                .unwrap(),
            json!({
                "ebookTagging": true,
                "ebookSidecar": true,
                "mediaSidecars": true,
                "players": ["plex", "kodi"],
                "sidecarKinds": ["nfo", "plexmatch"],
                "linkMode": "copy",
                "filePermissions": "",
                "fileUid": "",
                "fileGid": "",
                "calibreRetag": false,
                "calibreServerUrl": "",
                "calibreToken": "",
                "artworkDownload": false
            })
        );
        assert_eq!(
            validate(&json!({"mediaSidecars": true, "players": ["kodi"]}))
                .unwrap()["sidecarKinds"],
            json!(["nfo"])
        );
        assert!(validate(&json!({"players": ["unknown"]})).is_err());
        assert!(validate(&json!({"sidecarKinds": ["subtitle"]})).is_err());
        assert!(validate(&json!({"ebookTagging": "yes"})).is_err());
        assert!(validate(&json!({"unexpected": true})).is_err());
        assert!(validate(&json!({"sidecarKinds": ["nfo", "nfo"]})).is_err());
        // Import link mode, permissions and artwork download validate.
        assert_eq!(
            validate(&json!({"linkMode": "Hardlink", "filePermissions": "640", "artworkDownload": true}))
                .unwrap(),
            json!({
                "ebookTagging": false,
                "ebookSidecar": true,
                "mediaSidecars": false,
                "players": [],
                "sidecarKinds": [],
                "linkMode": "hardlink",
                "filePermissions": "0640",
                "fileUid": "",
                "fileGid": "",
                "calibreRetag": false,
                "calibreServerUrl": "",
                "calibreToken": "",
                "artworkDownload": true
            })
        );
        assert!(validate(&json!({"linkMode": "symlink"})).is_err());
        assert!(validate(&json!({"filePermissions": "0999"})).is_err());
        assert!(validate(&json!({"filePermissions": 640})).is_err());
        assert!(validate(&json!({"artworkDownload": "yes"})).is_err());
        assert_eq!(parse_permission_mode("").unwrap(), None);
        assert_eq!(parse_permission_mode("0640").unwrap(), Some(0o640));
        assert_eq!(parse_permission_mode("777").unwrap(), Some(0o777));
        assert!(parse_permission_mode("1000").is_err());
        // Ownership/group and Calibre fields validate and normalize.
        let configured = validate(&json!({
            "fileUid": 1000,
            "fileGid": " 1001 ",
            "calibreRetag": true,
            "calibreServerUrl": "http://calibre.local:8080/",
            "calibreToken": " token-123 "
        }))
        .unwrap();
        assert_eq!(configured["fileUid"], json!("1000"));
        assert_eq!(configured["fileGid"], json!("1001"));
        assert_eq!(configured["calibreRetag"], json!(true));
        assert_eq!(configured["calibreServerUrl"], json!("http://calibre.local:8080"));
        assert_eq!(configured["calibreToken"], json!("token-123"));
        assert_eq!(ownership(&configured), (Some(1000), Some(1001)));
        assert_eq!(parse_owner_id("", "uid").unwrap(), None);
        assert_eq!(parse_owner_id("65534", "uid").unwrap(), Some(65534));
        assert!(parse_owner_id("-1", "uid").is_err());
        assert!(parse_owner_id("abc", "gid").is_err());
        assert!(validate(&json!({"fileUid": -1})).is_err());
        assert!(validate(&json!({"fileGid": "7000000000"})).is_err());
        assert!(validate(&json!({"fileUid": "1000x"})).is_err());
        assert!(validate(&json!({"calibreServerUrl": "ftp://calibre.local"})).is_err());
        assert!(validate(&json!({"calibreServerUrl": "http://user:pass@calibre.local"})).is_err());
        assert!(validate(&json!({"calibreToken": "bad\ntoken"})).is_err());
        assert!(validate(&json!({"calibreRetag": "yes"})).is_err());

        // Stored tokens are preserved for the same server and redacted in the
        // administration description; changing the server clears a blank token.
        let old = json!({"calibreServerUrl":"http://calibre.local","calibreToken":"stored-secret"});
        let same = prepare_save(&old, &json!({"calibreServerUrl":"http://calibre.local/","calibreToken":""})).unwrap();
        assert_eq!(same["calibreToken"], json!("stored-secret"));
        let moved = prepare_save(&old, &json!({"calibreServerUrl":"http://other.local","calibreToken":""})).unwrap();
        assert_eq!(moved["calibreToken"], json!(""));
        let exhausted = prepare_save(
            &old,
            &json!({"calibreServerUrl":"http://calibre.local","calibreToken":""}),
        )
        .unwrap();
        let conn = conn();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, exhausted.to_string()],
        )
        .unwrap();
        let described = described(&conn);
        assert_eq!(described["calibreToken"], json!(""));
        assert_eq!(described["calibreTokenConfigured"], json!(true));
    }

    struct FakeCalibre {
        calls: std::sync::Mutex<Vec<crate::provider_integrations::CalibreWriteCall>>,
        status: u16,
    }

    impl crate::provider_integrations::CalibreWriteTransport for FakeCalibre {
        fn send(
            &self,
            call: &crate::provider_integrations::CalibreWriteCall,
        ) -> Result<u16, crate::provider_integrations::TypedError> {
            self.calls.lock().unwrap().push(call.clone());
            Ok(self.status)
        }
    }

    #[test]
    fn calibre_retag_is_guarded_recorded_and_never_fails_import() {
        let conn = conn();
        let stored = json!({
            "calibreRetag": true,
            "ebookTagging": true,
            "calibreServerUrl": "http://calibre.local:8080/",
            "calibreToken": "secret-token"
        })
        .to_string();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, stored],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.epub");
        std::fs::write(&path, crate::ebook_metadata::test_epub_bytes()).unwrap();
        let item = json!({
            "kind":"book","title":"New Title","authors":["Author"],
            "calibreId": 7, "externalIds":{"isbn":"9780441013593"}
        });
        let fake = FakeCalibre {
            calls: std::sync::Mutex::new(Vec::new()),
            status: 200,
        };
        let summary = apply_after_import_parts(
            &conn,
            &item,
            std::slice::from_ref(&path),
            None,
            &fake,
        );
        assert_eq!(summary["notices"], json!([]), "{summary}");
        assert_eq!(summary["applied"][0]["kind"], "calibre");
        assert_eq!(summary["applied"][0]["calibreId"], json!(7));
        assert_eq!(summary["applied"][1]["kind"], "ebook");
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].method, "PUT");
        assert_eq!(calls[0].url, "http://calibre.local:8080/ajax/books/7");
        assert!(
            calls[0]
                .headers
                .iter()
                .any(|(name, value)| name == "X-Calibre-Token" && value == "secret-token")
        );
        assert_eq!(calls[0].body["title"], json!("New Title"));

        // A non-reading item is not sent to Calibre.
        let movie = json!({"kind":"movie","title":"Film","calibreId":7});
        let ignored = FakeCalibre { calls: std::sync::Mutex::new(Vec::new()), status: 200 };
        let summary = apply_after_import_parts(
            &conn,
            &movie,
            &[dir.path().join("Film.mkv")],
            None,
            &ignored,
        );
        assert_eq!(summary["applied"], json!([]), "{summary}");
        assert_eq!(summary["notices"], json!([]));
        assert!(ignored.calls.lock().unwrap().is_empty());

        // Missing Calibre id and rejected server responses are notices only.
        let missing = json!({"kind":"book","title":"No Calibre Id"});
        let summary = apply_after_import_parts(
            &conn,
            &missing,
            &[path.clone()],
            None,
            &ignored,
        );
        assert_eq!(
            summary["notices"][0].as_str().unwrap().contains("Calibre book id"),
            true,
            "{summary}"
        );
        let failing = FakeCalibre { calls: std::sync::Mutex::new(Vec::new()), status: 500 };
        let summary = apply_after_import_parts(
            &conn,
            &item,
            std::slice::from_ref(&path),
            None,
            &failing,
        );
        assert_eq!(
            summary["notices"][0].as_str().unwrap().contains("Calibre rejected"),
            true,
            "{summary}"
        );
    }

    #[test]
    fn mobi_and_azw3_without_tool_are_omitted_with_notice() {
        let conn = conn();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, json!({"ebookTagging": true, "ebookSidecar": false}).to_string()],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.azw3");
        std::fs::write(&path, b"fake-mobi-bytes").unwrap();
        let item = json!({"kind":"book","title":"Book","authors":["Author"]});
        let fake = FakeCalibre { calls: std::sync::Mutex::new(Vec::new()), status: 200 };
        let summary = apply_after_import_parts(
            &conn,
            &item,
            std::slice::from_ref(&path),
            None,
            &fake,
        );
        if crate::ebook_metadata::find_ebook_meta_tool().is_none() {
            assert_eq!(summary["applied"], json!([]), "{summary}");
            let notice = summary["notices"][0].as_str().unwrap();
            assert!(notice.contains("ebook-meta"), "{notice}");
            assert_eq!(std::fs::read(&path).unwrap(), b"fake-mobi-bytes");
        }
        assert_eq!(calibre_book_id(&json!({"calibre":{"id":3}})), Some(3));
        assert_eq!(calibre_book_id(&json!({"calibreId":"9"})), Some(9));
        assert_eq!(calibre_book_id(&json!({"calibreId":0})), None);
    }

    #[test]
    fn apply_is_disabled_by_default_and_never_touches_files() {
        let conn = conn();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film.mkv");
        std::fs::write(&path, b"video").unwrap();
        let summary = apply_after_import(&conn, &json!({"kind":"movie","title":"Film"}), &[path.clone()]);
        assert_eq!(summary["skipped"], json!("disabled"));
        assert!(!dir.path().join("Film.nfo").exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"video");
    }

    #[test]
    fn apply_tags_epub_and_preserves_hand_edited_opf_sidecar() {
        let conn = conn();
        let stored = json!({"ebookTagging": true, "ebookSidecar": true}).to_string();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, stored],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Book.epub");
        std::fs::write(&path, crate::ebook_metadata::test_epub_bytes()).unwrap();
        let item = json!({"kind":"book","title":"New Title","authors":["Author"],"externalIds":{"isbn":"9780441013593"}});
        let summary = apply_after_import(&conn, &item, std::slice::from_ref(&path));
        assert_eq!(summary["notices"], json!([]), "{summary}");
        assert_eq!(summary["applied"][0]["kind"], "ebook");
        assert_eq!(summary["applied"][0]["changed"], true);
        assert!(dir.path().join("Book.epub.bak").is_file());
        let opf = std::fs::read_to_string(dir.path().join("Book.opf")).unwrap();
        assert!(opf.contains("New Title"), "{opf}");
        assert!(opf.contains("Generated by Stories on Hand"), "{opf}");
        assert!(std::fs::read(&path).unwrap() != crate::ebook_metadata::test_epub_bytes());

        // Replace the generated OPF with a hand-edited one: the embedded EPUB
        // still updates, but the hand-edited sidecar is left alone and noted.
        std::fs::write(dir.path().join("Book.opf"), "<package>mine</package>").unwrap();
        let summary = apply_after_import(&conn, &item, std::slice::from_ref(&path));
        assert_eq!(summary["notices"].as_array().unwrap().len(), 1, "{summary}");
        assert_eq!(summary["notices"][0].as_str().unwrap().contains("hand-edited OPF"), true);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Book.opf")).unwrap(),
            "<package>mine</package>"
        );
    }

    #[test]
    fn apply_writes_sidecars_and_preserves_hand_edited_conflicts() {
        let conn = conn();
        let stored = json!({"mediaSidecars": true, "players": ["plex"], "sidecarKinds": ["nfo", "plexmatch"]}).to_string();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, stored],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film (2020).mkv");
        std::fs::write(&path, b"video").unwrap();
        let item = json!({"kind":"movie","title":"Film","year":2020,"externalIds":{"tmdb":"42"}});
        let summary = apply_after_import(&conn, &item, std::slice::from_ref(&path));
        assert_eq!(summary["notices"], json!([]));
        assert!(dir.path().join("Film (2020).nfo").is_file());
        assert!(dir.path().join("Film (2020).plexmatch").is_file());
        let nfo = std::fs::read_to_string(dir.path().join("Film (2020).nfo")).unwrap();
        assert!(nfo.contains("Generated by Stories on Hand"), "{nfo}");
        // A hand-edited NFO is preserved while the other sidecar can refresh.
        std::fs::write(dir.path().join("Film (2020).nfo"), "<movie>mine</movie>").unwrap();
        std::fs::write(dir.path().join("Film (2020).plexmatch"), "hand edit").unwrap();
        let summary = apply_after_import(&conn, &item, std::slice::from_ref(&path));
        assert_eq!(summary["notices"].as_array().unwrap().len(), 2, "{summary}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Film (2020).nfo")).unwrap(),
            "<movie>mine</movie>"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Film (2020).plexmatch")).unwrap(),
            "hand edit"
        );
    }

    #[test]
    fn artwork_download_writes_sidecars_from_supplied_bytes_and_reports_skips() {
        let conn = conn();
        let stored = json!({
            "mediaSidecars": true,
            "players": ["plex"],
            "sidecarKinds": ["nfo", "artwork"],
            "artworkDownload": true
        })
        .to_string();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?,?)",
            rusqlite::params![SETTING_KEY, stored],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film (2020).mkv");
        std::fs::write(&path, b"video").unwrap();
        let item = json!({"kind":"movie","title":"Film","cover":"https://img.example.test/p.jpg","backdrop":"https://img.example.test/b.jpg"});
        assert_eq!(
            artwork_urls(&item),
            (
                Some("https://img.example.test/p.jpg".to_string()),
                Some("https://img.example.test/b.jpg".to_string())
            )
        );
        let summary = apply_after_import_with(
            &conn,
            &item,
            std::slice::from_ref(&path),
            Some(ImportArtwork {
                poster: Some(b"poster-bytes".to_vec()),
                fanart: Some(b"fanart-bytes".to_vec()),
                notices: vec![],
            }),
        );
        assert_eq!(summary["notices"], json!([]), "{summary}");
        assert_eq!(
            std::fs::read(dir.path().join("Film (2020)-poster.jpg")).unwrap(),
            b"poster-bytes"
        );
        assert_eq!(
            std::fs::read(dir.path().join("Film (2020)-fanart.jpg")).unwrap(),
            b"fanart-bytes"
        );

        // A fetch failure is a notice, never an import error; the text sidecar
        // and any available artwork still get written.
        let failed = apply_after_import_with(
            &conn,
            &json!({"kind":"movie","title":"Film"}),
            std::slice::from_ref(&path),
            Some(ImportArtwork {
                poster: None,
                fanart: None,
                notices: vec!["Skipped poster download: network unavailable".into()],
            }),
        );
        assert_eq!(failed["notices"].as_array().unwrap().len(), 1, "{failed}");
        assert!(failed["notices"][0].as_str().unwrap().contains("network unavailable"));

        // Items without artwork URLs produce a notice, and unsupported URL
        // schemes are rejected before any network call.
        let fetched = fetch_artwork(&json!({"kind":"movie","title":"Film"}));
        assert!(fetched.poster.is_none() && fetched.fanart.is_none());
        assert_eq!(fetched.notices.len(), 1);
        assert!(fetch_artwork_url("file:///etc/passwd").is_err());
        assert!(fetch_artwork_url("ftp://example.test/p.jpg").is_err());
    }
}
