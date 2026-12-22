//! Automatic metadata write-back after an acquisition import.
//!
//! Administrators can enable embedded EPUB metadata updates and player-facing
//! sidecars in settings. The hook is deliberately best-effort: file imports
//! succeed even when an individual book cannot be rewritten or a hand-edited
//! sidecar has to be preserved. Every skip is reported as a notice so the job
//! record explains what happened instead of silently dropping metadata.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::sidecars::TEXT_MARKER;

/// Stored in `engine_setting`.
pub const SETTING_KEY: &str = "import-metadata-settings";

pub const PLAYERS: [&str; 4] = ["plex", "emby", "jellyfin", "kodi"];
pub const SIDECAR_KINDS: [&str; 3] = ["nfo", "plexmatch", "artwork"];

pub fn defaults() -> Value {
    json!({
        "ebookTagging": false,
        "ebookSidecar": true,
        "mediaSidecars": false,
        "players": [],
        "sidecarKinds": ["nfo", "plexmatch"]
    })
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
    ];
    if object.keys().any(|key| !allowed_keys.contains(&key.as_str())) {
        return Err("Check the automatic metadata settings.".into());
    }
    let ebook_tagging = truthy(value, "ebookTagging", false)?;
    let ebook_sidecar = truthy(value, "ebookSidecar", true)?;
    let media_sidecars = truthy(value, "mediaSidecars", false)?;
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
        "sidecarKinds": kinds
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

/// Apply configured automatic metadata work to freshly imported files.
/// Returns a summary containing each applied action and any safe skips.
pub fn apply_after_import(conn: &Connection, item: &Value, paths: &[std::path::PathBuf]) -> Value {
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
                    None,
                    None,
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
                "sidecarKinds": ["nfo", "plexmatch"]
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
}
