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

/// Effective permission bits from stored settings, if configured.
pub fn permission_mode(settings: &Value) -> Option<u32> {
    settings
        .get("filePermissions")
        .and_then(Value::as_str)
        .and_then(|raw| parse_permission_mode(raw).ok().flatten())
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
        "artworkDownload",
    ];
    if object.keys().any(|key| !allowed_keys.contains(&key.as_str())) {
        return Err("Check the automatic metadata settings.".into());
    }
    let ebook_tagging = truthy(value, "ebookTagging", false)?;
    let ebook_sidecar = truthy(value, "ebookSidecar", true)?;
    let media_sidecars = truthy(value, "mediaSidecars", false)?;
    let artwork_download = truthy(value, "artworkDownload", false)?;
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

fn is_epub(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("epub"))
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
    let kinds: Vec<String> = settings
        .get("sidecarKinds")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if !ebook_tagging && !media_sidecars {
        return json!({"applied": [], "notices": [], "skipped": "disabled"});
    }
    if let Some(artwork) = &artwork {
        notices.extend(artwork.notices.iter().cloned());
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
