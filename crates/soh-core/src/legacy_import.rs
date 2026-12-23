//! Import credentials that already exist in the owner's legacy *arr stack.
//!
//! The legacy configuration is read **read-only** from a root directory
//! (default `/legacy`, overridable with `SOH_LEGACY_CONFIG_ROOT`). Parsers only
//! extract the fields Stories on Hand needs; secret values are placed straight
//! into connection candidates and are never returned, logged or formatted.
//!
//! The import is idempotent: a field that already has a value in Stories on
//! Hand is kept and never overwritten, so re-running after edits is safe.
//! `preview` performs no network calls and no writes; `apply` verifies each
//! candidate through the normal connection save path before storing it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection as Sqlite, OpenFlags, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::connections::ConnectionSettings;

pub const LEGACY_ROOT_ENV: [&str; 2] = ["SOH_LEGACY_CONFIG_ROOT", "STORIESONHAND_LEGACY_CONFIG_ROOT"];
pub const DEFAULT_LEGACY_ROOT: &str = "/legacy";

/// Resolve the legacy configuration root: environment first, then the
/// `legacy_import.root` setting, then `/legacy` when it exists.
pub fn legacy_root(config: &Value) -> Option<PathBuf> {
    legacy_root_with(config, |key| std::env::var(key).ok())
}

fn legacy_root_with(config: &Value, get: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    for key in LEGACY_ROOT_ENV {
        if let Some(value) = get(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    if let Some(value) = config
        .get("legacy_import")
        .and_then(|section| section.get("root"))
        .and_then(Value::as_str)
    {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let default = PathBuf::from(DEFAULT_LEGACY_ROOT);
    if default.is_dir() { Some(default) } else { None }
}

/// Dry-run report: what the old stack contains and what would be imported.
/// No network calls, no writes, no secret values.
pub fn preview(config: &Value, connections: &ConnectionSettings, root: &Path) -> Value {
    // Preview never writes; a clone lets both paths share one implementation.
    let mut working = connections.clone_for_blocking();
    report(config, &mut working, root, false)
}

/// Run the import: every candidate is verified through the connection save
/// path. Fields already present in Stories on Hand are kept untouched.
pub fn apply(config: &Value, connections: &mut ConnectionSettings, root: &Path) -> Value {
    report(config, connections, root, true)
}

fn report(
    config: &Value,
    connections: &mut ConnectionSettings,
    root: &Path,
    applied: bool,
) -> Value {
    let generated_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if !root.is_dir() {
        return json!({
            "available": false,
            "root": root.display().to_string(),
            "applied": applied,
            "generatedAt": generated_at,
            "message": format!(
                "No legacy configuration was found at {}. Mount the old stack read-only at that path or set SOH_LEGACY_CONFIG_ROOT.",
                root.display()
            ),
            "items": [],
            "summary": {"imported": 0, "wouldImport": 0, "unchanged": 0, "skipped": 0, "failed": 0, "reported": 0},
        });
    }

    let legacy = LegacySources::read(config, root);
    let mut items: Vec<Value> = Vec::new();

    for plan in legacy.connection_plans() {
        items.push(run_connection(connections, plan, applied));
    }

    items.extend(legacy.informational_items());

    let mut summary = Map::new();
    for (key, status) in [
        ("imported", "imported"),
        ("wouldImport", "would_import"),
        ("unchanged", "unchanged"),
        ("skipped", "skipped"),
        ("failed", "failed"),
        ("reported", "reported"),
    ] {
        let count = items
            .iter()
            .filter(|item| item.get("status").and_then(Value::as_str) == Some(status))
            .count();
        summary.insert(key.to_string(), json!(count));
    }
    let imported = summary.get("imported").and_then(Value::as_u64).unwrap_or(0);
    let would = summary.get("wouldImport").and_then(Value::as_u64).unwrap_or(0);

    json!({
        "available": true,
        "root": root.display().to_string(),
        "applied": applied,
        "generatedAt": generated_at,
        "message": if applied {
            if imported > 0 {
                format!("Imported {imported} connection(s) from the old stack. Existing settings were kept.")
            } else {
                "Nothing new was imported. Existing connections already cover the old stack.".to_string()
            }
        } else if would > 0 {
            format!("Found {would} connection(s) that can be imported from the old stack.")
        } else {
            "Nothing to import: Stories on Hand already has these connections.".to_string()
        },
        "items": items,
        "summary": summary,
    })
}

// ---------------------------------------------------------------------------
// Connection plans
// ---------------------------------------------------------------------------

struct Plan {
    id: &'static str,
    name: &'static str,
    secret_field: &'static str,
    source: String,
    url_hints: Vec<String>,
    credential: Option<String>,
    credential_source: Option<String>,
    username: Option<String>,
    username_source: Option<String>,
    notes: Vec<String>,
    skipped: Option<String>,
}

fn field(name: &str, status: &str, detail: impl Into<String>) -> Value {
    json!({"field": name, "status": status, "detail": detail.into()})
}

fn run_connection(connections: &mut ConnectionSettings, plan: Plan, applied: bool) -> Value {
    let current = connections.current(plan.id).unwrap_or_default();
    let text = |map: &Map<String, Value>, key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let cur_url = text(&current, "url").trim_end_matches('/').to_string();
    let cur_credential = text(&current, plan.secret_field);
    let cur_username = text(&current, "username");
    let need_url = cur_url.is_empty();
    let need_credential = cur_credential.is_empty();
    let need_username = plan.id == "qbittorrent" && cur_username.is_empty();

    let mut fields: Vec<Value> = Vec::new();
    if !need_url {
        fields.push(field("url", "unchanged", "Already set in Stories on Hand; kept."));
    }
    if !need_credential {
        fields.push(field(
            plan.secret_field,
            "unchanged",
            "Already saved in Stories on Hand; kept.",
        ));
    }
    if plan.id == "qbittorrent" && !need_username {
        fields.push(field("username", "unchanged", "Already set in Stories on Hand; kept."));
    }

    let finish = |status: &str, message: String, fields: Vec<Value>, notes: &[String]| -> Value {
        json!({
            "id": plan.id,
            "service": plan.name,
            "source": plan.source,
            "status": status,
            "message": message,
            "fields": fields,
            "notes": notes,
        })
    };

    if let Some(reason) = &plan.skipped {
        return finish("skipped", reason.clone(), fields, &plan.notes);
    }

    // Candidate addresses: the configured address first (when present), then
    // addresses named in the old stack.
    let mut urls: Vec<String> = Vec::new();
    if !need_url {
        urls.push(cur_url.clone());
    }
    for hint in &plan.url_hints {
        let trimmed = hint.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() && !urls.contains(&trimmed) {
            urls.push(trimmed);
        }
    }

    if !need_url && !need_credential && !need_username {
        if plan.source.is_empty() {
            fields.push(field(
                "legacy",
                "not_found",
                "No legacy source file was found for this connection; existing values were kept.",
            ));
        } else {
            fields.push(field(
                "legacy",
                "unchanged",
                format!("Old-stack source {} found; nothing needed.", plan.source),
            ));
        }
        if !applied {
            return finish(
                "unchanged",
                "Already configured in Stories on Hand; your existing values were kept.".to_string(),
                fields,
                &plan.notes,
            );
        }
        // Configured already: verify the saved connection. A saved value that
        // no longer works (for example after the service's password changed)
        // is repaired from the old stack when it holds a working credential;
        // working user edits are left untouched.
        if connections.test(plan.id, &json!({})).is_ok() {
            return finish(
                "unchanged",
                "Already configured and verified in Stories on Hand; your existing values were kept.".to_string(),
                fields,
                &plan.notes,
            );
        }
        let credential_detail = plan
            .credential_source
            .clone()
            .unwrap_or_else(|| plan.source.clone());
        let Some(legacy_credential) = plan.credential.clone() else {
            fields.push(field(
                "verification",
                "failed",
                "The saved connection did not verify just now, and the old stack has no credential to repair it with. Nothing was changed.",
            ));
            return finish(
                "unchanged",
                "The saved connection could not be verified; nothing was changed.".to_string(),
                fields,
                &plan.notes,
            );
        };
        let mut repaired_at: Option<String> = None;
        for url in &urls {
            let mut body = Map::new();
            body.insert("url".into(), json!(url));
            body.insert("credential".into(), json!(legacy_credential));
            if need_username {
                if let Some(username) = &plan.username {
                    body.insert("username".into(), json!(username));
                }
            }
            if connections.save(plan.id, &Value::Object(body)).is_ok() {
                repaired_at = Some(url.clone());
                break;
            }
        }
        let Some(repaired_at) = repaired_at else {
            fields.push(field(
                plan.secret_field,
                "failed",
                "The saved value did not verify and the legacy credential did not verify either; nothing was changed.",
            ));
            return finish(
                "failed",
                "The saved connection could not be verified and the legacy credential did not work either; nothing was changed."
                    .to_string(),
                fields,
                &plan.notes,
            );
        };
        // Replace the "kept" rows for the repaired credential with the import outcome.
        let secret_name = plan.secret_field;
        fields.retain(|row| row.get("field").and_then(Value::as_str) != Some(secret_name));
        fields.push(field(
            secret_name,
            "imported",
            format!(
                "The previously saved value did not verify; the legacy credential from {} verified and was saved.",
                credential_detail
            ),
        ));
        if repaired_at != cur_url {
            fields.retain(|row| row.get("field").and_then(Value::as_str) != Some("url"));
            fields.push(field(
                "url",
                "imported",
                format!("Saved address did not verify; the legacy address {repaired_at} verified and was saved."),
            ));
        }
        return finish(
            "imported",
            "Repaired from the old stack: the saved credential failed verification and the legacy one works."
                .to_string(),
            fields,
            &plan.notes,
        );
    }

    if need_credential && plan.credential.is_none() {
        fields.push(field(
            plan.secret_field,
            "skipped",
            plan.notes
                .first()
                .cloned()
                .unwrap_or_else(|| "No usable credential was found in the legacy files.".to_string()),
        ));
        return finish(
            "skipped",
            "No usable legacy credential was found for this connection.".to_string(),
            fields,
            &plan.notes,
        );
    }

    if need_url && plan.url_hints.is_empty() {
        fields.push(field(
            "url",
            "skipped",
            "No server address was found in the legacy files. Enter it in Connections, then import again.",
        ));
        return finish(
            "skipped",
            "The server address must be entered in Connections first.".to_string(),
            fields,
            &plan.notes,
        );
    }

    let credential_detail = plan
        .credential_source
        .clone()
        .unwrap_or_else(|| plan.source.clone());

    if !applied {
        if need_url {
            fields.push(field(
                "url",
                "would_import",
                format!("Found in {}.", plan.source),
            ));
        }
        if need_credential {
            fields.push(field(
                plan.secret_field,
                "would_import",
                format!("Found in {credential_detail}; the value is never displayed."),
            ));
        }
        if need_username {
            let source = plan
                .username_source
                .clone()
                .unwrap_or_else(|| plan.source.clone());
            fields.push(field(
                "username",
                "would_import",
                format!("Found in {source}."),
            ));
        }
        return finish(
            "would_import",
            "Available from the old stack. Import verifies each connection before saving it.".to_string(),
            fields,
            &plan.notes,
        );
    }

    // Apply: try each candidate address through the normal verified save path.
    let mut saved = false;
    for url in &urls {
        if !need_url && url != &cur_url && !need_credential {
            // Changing the address requires re-entering the credential; never
            // move an existing credential to a different address silently.
            continue;
        }
        let mut body = Map::new();
        body.insert("url".into(), json!(url));
        if need_credential {
            if let Some(credential) = &plan.credential {
                body.insert("credential".into(), json!(credential));
            }
        }
        if need_username {
            if let Some(username) = &plan.username {
                body.insert("username".into(), json!(username));
            }
        }
        if connections.save(plan.id, &Value::Object(body)).is_ok() {
            saved = true;
            break;
        }
    }

    if saved {
        if need_url {
            fields.push(field(
                "url",
                "imported",
                format!("Verified and saved from {}.", plan.source),
            ));
        }
        if need_credential {
            fields.push(field(
                plan.secret_field,
                "imported",
                format!("Verified and saved from {credential_detail}; the value is never displayed."),
            ));
        }
        if need_username {
            let source = plan
                .username_source
                .clone()
                .unwrap_or_else(|| plan.source.clone());
            fields.push(field("username", "imported", format!("Saved from {source}.")));
        }
        return finish(
            "imported",
            "Verified against the running service and saved to Stories on Hand.".to_string(),
            fields,
            &plan.notes,
        );
    }

    if need_url {
        fields.push(field(
            "url",
            "failed",
            "No legacy address verified; nothing was saved.",
        ));
    }
    if need_credential {
        fields.push(field(
            plan.secret_field,
            "failed",
            "The legacy credential did not verify at a known address; nothing was saved.",
        ));
    }
    if need_username {
        fields.push(field("username", "failed", "Nothing was saved."));
    }
    finish(
        "failed",
        "Could not verify the legacy service; nothing was saved and existing settings are unchanged."
            .to_string(),
        fields,
        &plan.notes,
    )
}

// ---------------------------------------------------------------------------
// Legacy source reading
// ---------------------------------------------------------------------------

#[derive(Default)]
struct DownloadClientRow {
    host: String,
    port: Option<u16>,
    use_ssl: bool,
    username: Option<String>,
    password: Option<String>,
    api_key: Option<String>,
    source: String,
}

impl DownloadClientRow {
    fn url(&self) -> Option<String> {
        let host = self.host.trim();
        if host.is_empty() {
            return None;
        }
        let port = self.port?;
        let scheme = if self.use_ssl { "https" } else { "http" };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Some(format!("{scheme}://{host}:{port}"))
    }
}

struct BazarrInstance {
    name: String,
    source: String,
    api_key: Option<String>,
    url_hint: Option<String>,
    providers: Vec<String>,
    provider_credentials: Vec<String>,
}

#[derive(Default)]
struct LegacySources {
    prowlarr_key: Option<String>,
    prowlarr_urls: Vec<String>,
    prowlarr_source: String,
    indexers: Vec<Value>,
    sab_key: Option<String>,
    sab_source: Option<String>,
    sab_rows: Vec<DownloadClientRow>,
    qb_username: Option<String>,
    qb_password: Option<String>,
    qb_source: Option<String>,
    qb_rows: Vec<DownloadClientRow>,
    qb_conf_url: Option<String>,
    qb_conf_notes: Vec<String>,
    bazarr: Vec<BazarrInstance>,
    plex_token: Option<String>,
    plex_source: Option<String>,
    emby_token: Option<String>,
    emby_source: Option<String>,
    jellyfin_token: Option<String>,
    jellyfin_source: Option<String>,
    tmdb_key: Option<String>,
    tmdb_source: Option<String>,
}

fn open_readonly(path: &Path) -> Option<Sqlite> {
    let conn = Sqlite::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(800));
    Some(conn)
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Value of a simple element like `<ApiKey>value</ApiKey>`.
fn xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    let value = xml_unescape(text[start..end].trim());
    (!value.is_empty()).then_some(value)
}

/// Value of a quoted attribute like `PlexOnlineToken="value"`.
fn xml_attr(text: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = text.find(&needle)? + needle.len();
    let end = text[start..].find('"')? + start;
    let value = xml_unescape(&text[start..end]);
    (!value.is_empty()).then_some(value)
}

fn ini_sections(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
            sections.push((name, Vec::new()));
            current = Some(sections.len() - 1);
            continue;
        }
        let (Some(index), Some((key, value))) = (current, line.split_once('=')) else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = strip_quotes(value.trim());
        sections[index].1.push((key, value));
    }
    sections
}

fn ini_value<'a>(
    sections: &'a [(String, Vec<(String, String)>)],
    section: &str,
    key: &str,
) -> Option<&'a str> {
    sections
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(section))
        .and_then(|(_, entries)| {
            entries
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.as_str())
        })
}

fn ini_key_like<'a>(
    sections: &'a [(String, Vec<(String, String)>)],
    section: &str,
    suffix: &str,
) -> Option<&'a str> {
    sections
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(section))
        .and_then(|(_, entries)| {
            entries
                .iter()
                .find(|(name, _)| name.ends_with(&suffix.to_ascii_lowercase()))
                .map(|(_, value)| value.as_str())
        })
}

fn strip_quotes(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }
    trimmed.to_string()
}

fn yaml_sections(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut current: Option<usize> = None;
    for raw in text.lines() {
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if indent == 0 {
            let Some((name, _)) = raw.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            if name.is_empty() {
                current = None;
                continue;
            }
            sections.push((name, Vec::new()));
            current = Some(sections.len() - 1);
            // Inline values on the top-level key are not needed for our fields.
            continue;
        }
        let Some(index) = current else { continue };
        if indent > 4 {
            continue;
        }
        let trimmed = raw.trim();
        if let Some(item) = trimmed.strip_prefix("- ") {
            // Block-style YAML list item: attach to the last key of this section.
            if let Some((_, entries)) = sections.get_mut(index) {
                if let Some((_, value)) = entries.last_mut() {
                    let item = strip_quotes(item.trim());
                    if !item.is_empty() {
                        if !value.is_empty() {
                            value.push_str(", ");
                        }
                        value.push_str(&item);
                    }
                }
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty() || key.starts_with('-') {
            continue;
        }
        sections[index]
            .1
            .push((key, strip_quotes(value.trim())));
    }
    sections
}

fn yaml_list(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    inner
        .split(',')
        .map(|item| strip_quotes(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

impl LegacySources {
    fn read(config: &Value, root: &Path) -> LegacySources {
        let mut sources = LegacySources::default();
        sources.read_prowlarr(root);
        sources.read_sabnzbd(root);
        sources.read_qbittorrent(root);
        sources.read_bazarr(root);
        sources.read_media_servers(root);
        if let Some(key) = config
            .get("tmdb_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            sources.tmdb_key = Some(key.to_string());
            sources.tmdb_source = Some("settings.json (tmdb_key)".to_string());
        }
        sources
    }

    fn read_prowlarr(&mut self, root: &Path) {
        let dir = root.join("prowlarr");
        if let Some(text) = read_text(&dir.join("config.xml")) {
            self.prowlarr_key = xml_tag(&text, "ApiKey");
            self.prowlarr_source = "prowlarr/config.xml".to_string();
            let port = xml_tag(&text, "Port");
            let ssl_port = xml_tag(&text, "SslPort");
            let enable_ssl = xml_tag(&text, "EnableSsl")
                .map(|value| value.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if let Some(port) = if enable_ssl { ssl_port.or(port) } else { port } {
                let scheme = if enable_ssl { "https" } else { "http" };
                self.prowlarr_urls.push(format!("{scheme}://prowlarr:{port}"));
            }
        }
        // The database gives the address other containers already use and the
        // indexer inventory (reported, not stored: Prowlarr keeps managing them).
        if let Some(conn) = open_readonly(&dir.join("prowlarr.db")) {
            if let Ok(mut statement) =
                conn.prepare("SELECT Settings FROM Applications ORDER BY Id")
            {
                if let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0)) {
                    for settings in rows.flatten() {
                        if let Ok(value) = serde_json::from_str::<Value>(&settings) {
                            if let Some(url) = value
                                .get("prowlarrUrl")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|url| !url.is_empty())
                            {
                                if !self.prowlarr_urls.iter().any(|existing| existing == url) {
                                    self.prowlarr_urls.push(url.to_string());
                                }
                            }
                        }
                    }
                }
            }
            if let Ok(mut statement) =
                conn.prepare("SELECT Name, Implementation, Enable, Settings FROM Indexers ORDER BY Id")
            {
                if let Ok(rows) = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2).unwrap_or(0),
                        row.get::<_, Option<String>>(3).unwrap_or(None),
                    ))
                }) {
                    for (name, implementation, enabled, settings) in rows.flatten() {
                        let credential = settings
                            .as_deref()
                            .and_then(|text| serde_json::from_str::<Value>(text).ok())
                            .map(|value| {
                                ["apiKey", "api_key", "token", "password", "username"]
                                    .iter()
                                    .any(|key| {
                                        value
                                            .get(*key)
                                            .and_then(Value::as_str)
                                            .is_some_and(|v| !v.trim().is_empty())
                                    })
                            })
                            .unwrap_or(false);
                        self.indexers.push(json!({
                            "name": name,
                            "implementation": implementation,
                            "enabled": enabled != 0,
                            "credential": credential,
                        }));
                    }
                }
            }
        }
        if !self.indexers.is_empty() && self.prowlarr_source.is_empty() {
            self.prowlarr_source = "prowlarr/prowlarr.db".to_string();
        }
    }

    fn read_sabnzbd(&mut self, root: &Path) {
        let dir = root.join("sabnzbd");
        if let Some(text) = read_text(&dir.join("sabnzbd.ini")) {
            let sections = ini_sections(&text);
            if let Some(key) = ini_value(&sections, "misc", "api_key")
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                self.sab_key = Some(key.to_string());
                self.sab_source = Some("sabnzbd/sabnzbd.ini".to_string());
            }
            let port = ini_value(&sections, "misc", "port").and_then(|value| value.parse::<u16>().ok());
            if let Some(port) = port {
                self.sab_rows.push(DownloadClientRow {
                    host: "sabnzbd".to_string(),
                    port: Some(port),
                    ..Default::default()
                });
            }
        }
        // Radarr/Sonarr download-client settings carry the same key and the
        // reachable host address.
        for app in ["radarr", "sonarr", "radarr-asian", "radarr-kids", "sonarr-anime", "sonarr-asian"] {
            for row in download_clients(root, app, "sabnzbd") {
                if self.sab_key.is_none() {
                    if let Some(key) = row.api_key.clone() {
                        self.sab_key = Some(key);
                        self.sab_source = Some(row.source.clone());
                    }
                }
                self.sab_rows.push(row);
            }
        }
    }

    fn read_qbittorrent(&mut self, root: &Path) {
        let dir = root.join("qbittorrent");
        if let Some(text) = read_text(&dir.join("qBittorrent").join("qBittorrent.conf")) {
            let sections = ini_sections(&text);
            let https_port = ini_key_like(&sections, "preferences", "webui\\https\\port")
                .and_then(|value| value.parse::<u16>().ok());
            let port = ini_key_like(&sections, "preferences", "webui\\port")
                .and_then(|value| value.parse::<u16>().ok());
            let use_https = ini_key_like(&sections, "preferences", "webui\\https\\enabled")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
            if let Some(port) = if use_https { https_port.or(port) } else { port } {
                let scheme = if use_https { "https" } else { "http" };
                self.qb_conf_url = Some(format!("{scheme}://qbittorrent:{port}"));
            }
            if ini_key_like(&sections, "preferences", "webui\\password_pbkdf2").is_some() {
                self.qb_conf_notes.push(
                    "qBittorrent.conf stores only a PBKDF2 password hash, which cannot be reused as a password; the username and password were read from the old Radarr/Sonarr download-client settings instead."
                        .to_string(),
                );
            }
        }
        for app in ["radarr", "sonarr", "radarr-asian", "radarr-kids", "sonarr-anime", "sonarr-asian"] {
            for row in download_clients(root, app, "qbittorrent") {
                if self.qb_username.is_none() && self.qb_password.is_none() {
                    if row.username.is_some() && row.password.is_some() {
                        self.qb_username = row.username.clone();
                        self.qb_password = row.password.clone();
                        self.qb_source = Some(row.source.clone());
                    }
                }
                self.qb_rows.push(row);
            }
        }
    }

    fn read_bazarr(&mut self, root: &Path) {
        for name in ["bazarr", "bazarr-main", "bazarr-anime", "bazarr-asian", "bazarr-kids"] {
            let path = root.join(name).join("config").join("config.yaml");
            let Some(text) = read_text(&path) else {
                continue;
            };
            let sections = yaml_sections(&text);
            let value = |section: &str, key: &str| {
                sections
                    .iter()
                    .find(|(name, _)| name == section)
                    .and_then(|(_, entries)| {
                        entries
                            .iter()
                            .find(|(name, _)| name == key)
                            .map(|(_, value)| value.clone())
                    })
            };
            let api_key = value("auth", "apikey")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let providers = value("general", "enabled_providers")
                .map(|value| yaml_list(&value))
                .unwrap_or_default();
            let mut provider_credentials = Vec::new();
            for provider in ["opensubtitlescom", "opensubtitles", "subdl", "tingo"] {
                if let Some(entries) = sections
                    .iter()
                    .find(|(section, _)| section == provider)
                    .map(|(_, entries)| entries)
                {
                    let has_credential = entries.iter().any(|(key, value)| {
                        matches!(key.as_str(), "username" | "password" | "api_key")
                            && !value.trim().is_empty()
                    });
                    if has_credential {
                        provider_credentials.push(provider.to_string());
                    }
                }
            }
            self.bazarr.push(BazarrInstance {
                name: name.to_string(),
                source: format!("{name}/config/config.yaml"),
                api_key,
                url_hint: None,
                providers,
                provider_credentials,
            });
        }
    }

    fn read_media_servers(&mut self, root: &Path) {
        // Plex: the owner token lives in Preferences.xml.
        for relative in [
            "Plex/config/Library/Application Support/Plex Media Server/Preferences.xml",
            "Plex/Library/Application Support/Plex Media Server/Preferences.xml",
            "Plex/Preferences.xml",
        ] {
            if let Some(text) = read_text(&root.join(relative)) {
                if let Some(token) = xml_attr(&text, "PlexOnlineToken") {
                    self.plex_token = Some(token);
                    self.plex_source = Some(relative.to_string());
                }
                break;
            }
        }
        // Emby: own integration token by application name.
        if let Some(conn) = open_readonly(&root.join("emby").join("data").join("authentication.db")) {
            if let Ok(mut statement) = conn.prepare(
                "SELECT AccessToken FROM Tokens_2 WHERE IsActive=1 AND AppName IN ('Stories on Hand','Gleanarr') ORDER BY DateLastActivityInt DESC LIMIT 1",
            ) {
                if let Ok(Some(token)) = statement.query_row([], |row| row.get::<_, String>(0)).optional() {
                    let token = token.trim().to_string();
                    if !token.is_empty() {
                        self.emby_token = Some(token);
                        self.emby_source = Some("emby/data/authentication.db".to_string());
                    }
                }
            }
        }
        // Jellyfin: API keys created for Stories on Hand (never another app's key).
        if let Some(conn) = open_readonly(&root.join("jellyfin").join("data").join("jellyfin.db")) {
            if let Ok(mut statement) = conn.prepare("SELECT Name, AccessToken FROM ApiKeys") {
                if let Ok(rows) = statement.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                }) {
                    for (name, token) in rows.flatten() {
                        let token = token.trim().to_string();
                        if token.is_empty() {
                            continue;
                        }
                        if name.eq_ignore_ascii_case("Stories on Hand") || name.eq_ignore_ascii_case("Gleanarr") {
                            self.jellyfin_token = Some(token);
                            self.jellyfin_source = Some("jellyfin/data/jellyfin.db".to_string());
                            break;
                        }
                    }
                }
            }
        }
    }

    fn connection_plans(&self) -> Vec<Plan> {
        let mut plans = Vec::new();

        // Prowlarr
        plans.push(Plan {
            id: "prowlarr",
            name: "Prowlarr",
            secret_field: "api_key",
            source: self.prowlarr_source.clone(),
            url_hints: self.prowlarr_urls.clone(),
            credential: self.prowlarr_key.clone(),
            credential_source: (!self.prowlarr_source.is_empty())
                .then(|| format!("{} (ApiKey)", self.prowlarr_source)),
            username: None,
            username_source: None,
            notes: Vec::new(),
            skipped: None,
        });

        // TMDB (no key exists in the *arr configs; the existing settings file
        // carries the one Eric already had in the old app).
        plans.push(Plan {
            id: "tmdb",
            name: "TMDB",
            secret_field: "api_key",
            source: self.tmdb_source.clone().unwrap_or_default(),
            url_hints: Vec::new(),
            credential: self.tmdb_key.clone(),
            credential_source: self.tmdb_source.clone(),
            username: None,
            username_source: None,
            notes: if self.tmdb_key.is_none() {
                vec!["TMDB keys are not stored in the old *arr configs; no key was found in the existing Stories on Hand settings file either.".to_string()]
            } else {
                Vec::new()
            },
            skipped: None,
        });

        // SABnzbd
        let mut sab_urls = Vec::new();
        for row in &self.sab_rows {
            if let Some(url) = row.url() {
                if !sab_urls.contains(&url) {
                    sab_urls.push(url);
                }
            }
        }
        let sab_source = self.sab_source.clone().unwrap_or_default();
        plans.push(Plan {
            id: "sabnzbd",
            name: "SABnzbd",
            secret_field: "api_key",
            source: sab_source.clone(),
            url_hints: sab_urls,
            credential: self.sab_key.clone(),
            credential_source: (!sab_source.is_empty()).then(|| sab_source.clone()),
            username: None,
            username_source: None,
            notes: if self.sab_key.is_none() {
                vec!["No SABnzbd API key was found in sabnzbd.ini or the old Radarr/Sonarr download-client settings.".to_string()]
            } else {
                Vec::new()
            },
            skipped: None,
        });

        // qBittorrent
        let mut qb_urls = Vec::new();
        for row in &self.qb_rows {
            if let Some(url) = row.url() {
                if !qb_urls.contains(&url) {
                    qb_urls.push(url);
                }
            }
        }
        if let Some(url) = &self.qb_conf_url {
            if !qb_urls.contains(url) {
                qb_urls.push(url.clone());
            }
        }
        let qb_source = self.qb_source.clone().unwrap_or_default();
        plans.push(Plan {
            id: "qbittorrent",
            name: "qBittorrent",
            secret_field: "password",
            source: qb_source.clone(),
            url_hints: qb_urls,
            credential: self.qb_password.clone(),
            credential_source: (!qb_source.is_empty()).then(|| {
                format!("{qb_source} (qBittorrent download-client username and password)")
            }),
            username: self.qb_username.clone(),
            username_source: (!qb_source.is_empty()).then(|| qb_source.clone()),
            notes: if self.qb_password.is_none() {
                let mut notes = self.qb_conf_notes.clone();
                notes.push(
                    "No reusable qBittorrent password was found. qBittorrent.conf only stores a hash, so set the password in Connections."
                        .to_string(),
                );
                notes
            } else {
                self.qb_conf_notes.clone()
            },
            skipped: None,
        });

        // Plex / Emby / Jellyfin
        plans.push(Plan {
            id: "plex",
            name: "Plex",
            secret_field: "api_key",
            source: self.plex_source.clone().unwrap_or_default(),
            url_hints: Vec::new(),
            credential: self.plex_token.clone(),
            credential_source: self.plex_source.clone(),
            username: None,
            username_source: None,
            notes: if self.plex_token.is_none() {
                vec!["No Plex owner token (PlexOnlineToken) was found in the legacy Plex preferences.".to_string()]
            } else {
                Vec::new()
            },
            skipped: None,
        });
        plans.push(Plan {
            id: "emby",
            name: "Emby",
            secret_field: "api_key",
            source: self.emby_source.clone().unwrap_or_default(),
            url_hints: Vec::new(),
            credential: self.emby_token.clone(),
            credential_source: self.emby_source.clone(),
            username: None,
            username_source: None,
            notes: if self.emby_token.is_none() {
                vec!["No active Emby token created for Stories on Hand or Gather was found.".to_string()]
            } else {
                Vec::new()
            },
            skipped: None,
        });
        plans.push(Plan {
            id: "jellyfin",
            name: "Jellyfin",
            secret_field: "api_key",
            source: self.jellyfin_source.clone().unwrap_or_default(),
            url_hints: Vec::new(),
            credential: self.jellyfin_token.clone(),
            credential_source: self.jellyfin_source.clone(),
            username: None,
            username_source: None,
            notes: if self.jellyfin_token.is_none() {
                vec!["No Jellyfin API key named Stories on Hand or Gather was found in the legacy Jellyfin database.".to_string()]
            } else {
                Vec::new()
            },
            skipped: None,
        });

        plans
    }

    fn informational_items(&self) -> Vec<Value> {
        let mut items = Vec::new();

        if !self.indexers.is_empty() {
            let enabled = self.indexers.iter().filter(|row| row["enabled"] == json!(true)).count();
            let fields: Vec<Value> = self
                .indexers
                .iter()
                .map(|row| {
                    let name = row["name"].as_str().unwrap_or("Indexer");
                    let implementation = row["implementation"].as_str().unwrap_or("");
                    let on = row["enabled"] == json!(true);
                    let credential = row["credential"] == json!(true);
                    field(
                        name,
                        if on { "reported" } else { "disabled" },
                        format!(
                            "{implementation} · {} · {}",
                            if on { "enabled" } else { "disabled" },
                            if credential { "credential stored in Prowlarr" } else { "no credential needed" }
                        ),
                    )
                })
                .collect();
            items.push(json!({
                "id": "prowlarr-indexers",
                "service": "Prowlarr indexers",
                "source": "prowlarr/prowlarr.db",
                "status": "reported",
                "message": format!(
                    "{} indexer(s) found, {} enabled. They stay managed by Prowlarr and are read through the Prowlarr connection; no per-indexer key is copied.",
                    self.indexers.len(),
                    enabled
                ),
                "fields": fields,
                "notes": [],
            }));
        }

        for instance in &self.bazarr {
            let mut fields = Vec::new();
            fields.push(field(
                "api_key",
                "skipped",
                if instance.api_key.is_some() {
                    "Found in the legacy Bazarr config. Bazarr's key only opens Bazarr's own web interface, so it is not copied into a connection."
                } else {
                    "No Bazarr API key was set in the legacy config."
                },
            ));
            fields.push(field(
                "providers",
                "reported",
                if instance.providers.is_empty() {
                    "No automatic subtitle providers were enabled in this Bazarr instance.".to_string()
                } else {
                    format!("Legacy enabled providers: {}.", instance.providers.join(", "))
                },
            ));
            if !instance.provider_credentials.is_empty() {
                fields.push(field(
                    "provider_credentials",
                    "would_import",
                    format!(
                        "Bazarr has saved credentials for {}.",
                        instance.provider_credentials.join(", ")
                    ),
                ));
            }
            let mut notes = vec![
                "Stories on Hand fetches subtitles itself (OpenSubtitles and SubDL in Settings → Subtitles) and keeps Bazarr as a service link, so there is no Bazarr connection to fill.".to_string(),
            ];
            if let Some(url) = &instance.url_hint {
                notes.push(format!("Legacy address hint: {url}."));
            }
            items.push(json!({
                "id": format!("bazarr:{}", instance.name),
                "service": format!("Bazarr ({})", instance.name),
                "source": instance.source,
                "status": "skipped",
                "message": "Read the legacy Bazarr instance; no matching Stories on Hand connection.".to_string(),
                "fields": fields,
                "notes": notes,
            }));
        }

        if !self.qb_conf_notes.is_empty() {
            items.push(json!({
                "id": "qbittorrent.conf",
                "service": "qBittorrent web settings",
                "source": "qbittorrent/qBittorrent/qBittorrent.conf",
                "status": "reported",
                "message": self.qb_conf_notes.join(" "),
                "fields": [],
                "notes": [],
            }));
        }

        items
    }
}

fn download_clients(root: &Path, app: &str, wanted: &str) -> Vec<DownloadClientRow> {
    let db = root.join(app).join(format!("{app}.db"));
    let Some(conn) = open_readonly(&db) else {
        return Vec::new();
    };
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='DownloadClients'",
            [],
            |row| row.get(0),
        )
        .ok();
    if exists.is_none() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let sql = "SELECT Name, Implementation, Enable, Settings FROM DownloadClients ORDER BY Id";
    let Ok(mut statement) = conn.prepare(sql) else {
        return rows;
    };
    let Ok(iter) = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0).unwrap_or_default(),
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, i64>(2).unwrap_or(0),
            row.get::<_, Option<String>>(3).unwrap_or(None),
        ))
    }) else {
        return rows;
    };
    for (name, implementation, enabled, settings) in iter.flatten() {
        if enabled == 0 {
            continue;
        }
        let matches = match wanted {
            "sabnzbd" => implementation.eq_ignore_ascii_case("Sabnzbd"),
            "qbittorrent" => implementation.eq_ignore_ascii_case("QBittorrent"),
            _ => false,
        };
        if !matches {
            continue;
        }
        let Some(settings) = settings.as_deref() else { continue };
        let Ok(value) = serde_json::from_str::<Value>(settings) else {
            continue;
        };
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
        };
        let row = DownloadClientRow {
            host: text("host").unwrap_or_default(),
            port: value.get("port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()),
            use_ssl: value.get("useSsl").and_then(Value::as_bool).unwrap_or(false),
            username: text("username"),
            password: text("password"),
            api_key: text("apiKey").or_else(|| text("api_key")),
            source: format!("{app}/{app}.db (download client “{name}”)"),
        };
        // Prefer the plain client name over variant copies such as
        // "SABnzbd (movies-kids)" when both exist.
        let is_variant = name.contains('(');
        if is_variant {
            rows.push(row);
        } else {
            rows.insert(0, row);
        }
    }
    rows
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::ConnectionSettings;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    const SECRET: &str = "legacy-import-test-session-secret-0123456789";

    fn config() -> Value {
        json!({
            "session_secret": SECRET,
            "public_url": "https://stories.example.test",
            "services": {"plex": {"url": "http://plex.example.test:32400"}},
        })
    }

    struct Fixture {
        dir: tempfile::TempDir,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("legacy");
            fs::create_dir_all(&root).unwrap();
            Fixture { dir, root }
        }

        fn write(&self, relative: &str, content: &str) {
            let path = self.root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn settings(&self) -> ConnectionSettings {
            ConnectionSettings::load(&config(), self.dir.path()).unwrap()
        }
    }

    fn prowlarr_fixture(f: &Fixture, base_url: &str) {
        f.write(
            "prowlarr/config.xml",
            &format!(
                "<Config><Port>9696</Port><SslPort>6969</SslPort><EnableSsl>False</EnableSsl><ApiKey>prowlarr-key-1234567890abcdef</ApiKey></Config>"
            ),
        );
        let db = Sqlite::open(f.root.join("prowlarr").join("prowlarr.db")).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE Applications(Id INTEGER PRIMARY KEY, Name TEXT, Settings TEXT);
             CREATE TABLE Indexers(Id INTEGER PRIMARY KEY, Name TEXT, Implementation TEXT, Enable INTEGER, Settings TEXT);
             INSERT INTO Applications VALUES(1,'Sonarr','{{\"prowlarrUrl\":\"{base_url}\"}}');
             INSERT INTO Indexers VALUES(1,'DrunkenSlug','Newznab',1,'{{\"baseUrl\":\"https://ds.example\",\"apiKey\":\"indexer-secret-abcdef\"}}');
             INSERT INTO Indexers VALUES(2,'Nyaa.si','Cardigann',0,'{{\"baseUrl\":\"https://nyaa.example\"}}');"
        ))
        .unwrap();
    }


    #[test]
    fn preview_maps_legacy_sources_without_exposing_secrets() {
        let f = Fixture::new();
        prowlarr_fixture(&f, "http://prowlarr:9696");
        f.write(
            "sabnzbd/sabnzbd.ini",
            "__version__ = 19\n[misc]\napi_key = sab-secret-key-1234567890abcdef\nport = 8080\n",
        );
        f.write(
            "qbittorrent/qBittorrent/qBittorrent.conf",
            "[Preferences]\nwebui\\port = 8081\nwebui\\password_pbkdf2 = \"pbkdf2:sha512:secret-hash\"\n",
        );
        f.write(
            "bazarr-main/config/config.yaml",
            "auth:\n  apikey: bazarr-secret-key-1234567890abcd\ngeneral:\n  enabled_providers: [yifysubtitles, subvault]\nsonarr:\n  apikey: sonarr-key\n",
        );
        f.write(
            "Plex/config/Library/Application Support/Plex Media Server/Preferences.xml",
            "<Preferences PlexOnlineToken=\"plex-secret-token-1234\" FriendlyName=\"Tech\"/>",
        );
        fs::create_dir_all(f.root.join("radarr")).unwrap();
        let radarr = Sqlite::open(f.root.join("radarr").join("radarr.db")).unwrap();
        radarr
            .execute_batch(
                "CREATE TABLE DownloadClients(Id INTEGER PRIMARY KEY, Name TEXT, Implementation TEXT, Enable INTEGER, Settings TEXT);
                 INSERT INTO DownloadClients VALUES(1,'qBittorrent','QBittorrent',1,'{\"host\":\"192.0.2.10\",\"port\":8081,\"useSsl\":false,\"username\":\"admin\",\"password\":\"qb-secret-pass-1234567890\"}');
                 INSERT INTO DownloadClients VALUES(2,'SABnzbd','Sabnzbd',1,'{\"host\":\"192.0.2.10\",\"port\":8080,\"useSsl\":false,\"apiKey\":\"sab-db-secret-key-1234567890\"}');",
            )
            .unwrap();
        let settings = f.settings();
        let report = preview(&config(), &settings, &f.root);
        let text = report.to_string();
        for secret in [
            "prowlarr-key-1234567890abcdef",
            "indexer-secret-abcdef",
            "sab-secret-key-1234567890abcdef",
            "pbkdf2:sha512:secret-hash",
            "bazarr-secret-key-1234567890abcd",
            "plex-secret-token-1234",
            "qb-secret-pass-1234567890",
            "sab-db-secret-key-1234567890",
        ] {
            assert!(!text.contains(secret), "preview leaked a secret value: {secret}");
        }
        let items = report["items"].as_array().unwrap();
        let item = |id: &str| items.iter().find(|item| item["id"] == id).unwrap().clone();
        assert_eq!(item("prowlarr")["status"], json!("would_import"));
        let url_field = item("prowlarr")["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["field"] == "url")
            .unwrap()
            .clone();
        assert_eq!(url_field["status"], json!("would_import"));
        assert_eq!(item("sabnzbd")["status"], json!("would_import"));
        assert_eq!(item("qbittorrent")["status"], json!("would_import"));
        assert_eq!(item("plex")["status"], json!("would_import"));
        assert_eq!(item("tmdb")["status"], json!("skipped"));
        assert_eq!(item("prowlarr-indexers")["status"], json!("reported"));
        assert!(item("prowlarr-indexers")["message"]
            .as_str()
            .unwrap()
            .contains("2 indexer(s) found, 1 enabled"));
        let bazarr = item("bazarr:bazarr-main");
        assert_eq!(bazarr["status"], json!("skipped"));
        assert!(bazarr["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["field"] == "providers" && row["detail"].as_str().unwrap().contains("yifysubtitles")));
        assert!(report["summary"]["wouldImport"].as_u64().unwrap() >= 4);
        // Preview must not write the connection store.
        assert!(!f.dir.path().join("connections.enc").exists());
    }

    #[test]
    fn apply_verifies_prowlarr_and_is_idempotent_without_clobbering() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let (status, body) = if request.starts_with("GET /api/v1/system/status") {
                    ("200 OK", "{\"version\":\"1.20.0\"}")
                } else {
                    ("404 Not Found", "{}")
                };
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                );
            }
        });
        let f = Fixture::new();
        prowlarr_fixture(&f, &base);
        let mut settings = f.settings();
        let report = apply(&config(), &mut settings, &f.root);
        let items = report["items"].as_array().unwrap();
        let prowlarr = items.iter().find(|item| item["id"] == "prowlarr").unwrap();
        assert_eq!(prowlarr["status"], json!("imported"), "report: {report}");
        assert_eq!(settings.current("prowlarr").unwrap()["api_key"], json!("prowlarr-key-1234567890abcdef"));
        assert_eq!(settings.current("prowlarr").unwrap()["url"], json!(base));
        assert!(!report.to_string().contains("prowlarr-key-1234567890abcdef"));

        // User edits the address, then the import is re-run: the edit is kept
        // and nothing is downloaded again (no duplicate connection, no clobber).
        settings
            .save("prowlarr", &json!({"url": base, "credential": "prowlarr-key-1234567890abcdef"}))
            .unwrap();
        let stored = fs::read(f.dir.path().join("connections.enc")).unwrap();
        let mut second = ConnectionSettings::load(&config(), f.dir.path()).unwrap();
        let report = apply(&config(), &mut second, &f.root);
        let prowlarr = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "prowlarr")
            .unwrap()
            .clone();
        assert_eq!(prowlarr["status"], json!("unchanged"));
        assert!(prowlarr["fields"].as_array().unwrap().iter().any(|row| {
            row["field"] == "api_key" && row["status"] == "unchanged"
        }));
        assert_eq!(fs::read(f.dir.path().join("connections.enc")).unwrap(), stored);
        assert_eq!(second.current("prowlarr").unwrap()["api_key"], json!("prowlarr-key-1234567890abcdef"));
    }

    #[test]
    fn apply_repairs_a_stale_saved_credential_but_keeps_working_edits() {
        use std::sync::{Arc, Mutex};
        let accepted = Arc::new(Mutex::new("working-key-one".to_string()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server_accepted = accepted.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let expected = server_accepted.lock().unwrap().clone();
                let (status, body) = if request.starts_with("GET /api/v1/system/status")
                    && request
                        .to_ascii_lowercase()
                        .contains(&format!("x-api-key: {}", expected.to_ascii_lowercase()))
                {
                    ("200 OK", "{\"version\":\"1.20.0\"}")
                } else {
                    ("401 Unauthorized", "{}")
                };
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                );
            }
        });
        let f = Fixture::new();
        let write_key = |key: &str| {
            f.write(
                "prowlarr/config.xml",
                &format!("<Config><Port>9696</Port><ApiKey>{key}</ApiKey></Config>"),
            );
        };
        write_key("working-key-one");
        let db = Sqlite::open(f.root.join("prowlarr").join("prowlarr.db")).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE Applications(Id INTEGER PRIMARY KEY, Name TEXT, Settings TEXT);\n             INSERT INTO Applications VALUES(1,'Sonarr','{{\"prowlarrUrl\":\"{base}\"}}');"
        ))
        .unwrap();
        let mut settings = f.settings();
        let report = apply(&config(), &mut settings, &f.root);
        assert_eq!(
            report["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["id"] == "prowlarr")
                .unwrap()["status"],
            json!("imported"),
            "report: {report}"
        );
        assert_eq!(
            settings.current("prowlarr").unwrap()["api_key"],
            json!("working-key-one")
        );

        // The service's key changes and the old stack already has the new one:
        // re-running repairs the stale saved credential from the old stack.
        *accepted.lock().unwrap() = "working-key-two".to_string();
        write_key("working-key-two");
        let mut settings = ConnectionSettings::load(&config(), f.dir.path()).unwrap();
        let report = apply(&config(), &mut settings, &f.root);
        let prowlarr = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "prowlarr")
            .unwrap();
        assert_eq!(prowlarr["status"], json!("imported"), "report: {report}");
        assert!(prowlarr["message"]
            .as_str()
            .unwrap()
            .contains("Repaired from the old stack"));
        assert!(!report.to_string().contains("working-key-two"));
        let reloaded = ConnectionSettings::load(&config(), f.dir.path()).unwrap();
        assert_eq!(
            reloaded.current("prowlarr").unwrap()["api_key"],
            json!("working-key-two")
        );

        // The user's saved value works, while the old stack has something
        // else: the working user edit is kept and not clobbered.
        write_key("different-old-stack-key");
        let report = apply(&config(), &mut reloaded.clone(), &f.root);
        let prowlarr = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "prowlarr")
            .unwrap();
        assert_eq!(prowlarr["status"], json!("unchanged"), "report: {report}");
    }

    #[test]
    fn missing_legacy_root_is_reported_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let settings = ConnectionSettings::empty(&config());
        let report = preview(&config(), &settings, &dir.path().join("absent"));
        assert_eq!(report["available"], json!(false));
        assert!(report["items"].as_array().unwrap().is_empty());
    }

    #[test]
    fn root_resolution_prefers_environment_then_setting() {
        let config = json!({});
        let env = legacy_root_with(&config, |key| (key == "SOH_LEGACY_CONFIG_ROOT").then(|| "/custom/legacy".to_string()));
        assert_eq!(env.unwrap(), PathBuf::from("/custom/legacy"));
        let none = legacy_root_with(&config, |_| None);
        assert_eq!(none.is_some(), PathBuf::from("/legacy").is_dir());
    }
}
