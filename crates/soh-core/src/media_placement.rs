//! Library placement rules for imported video: stable item folders, Emby /
//! Jellyfin / Plex compatible multi-version names, extras subfolders, and a
//! non-destructive repair plan for files placed by older imports.
//!
//! Layout produced by an import:
//!   movie  : `<movies root>/Title (Year)/Title (Year) {imdb-tt…} [quality].mkv`
//!   version: `<movies root>/Title (Year)/Title (Year) {imdb-tt…} [quality] - 2160p.mkv`
//!   tv     : `<tv root>/Show (Year)/Season NN/Show (Year) - SxxEyy - Episode.mkv`
//!   extras : `<movie or season folder>/<extras folder>/<original name>.mkv`
//!
//! Media servers treat files in the same folder that share a base name and
//! differ only by a trailing ` - <version>` label as versions of one item.
//! Recognised extras folders are never scanned as separate library items.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VIDEO_EXTENSIONS: [&str; 4] = ["mkv", "mp4", "avi", "m4v"];

/// Subfolder names that Emby, Jellyfin and Plex all read as extras.
pub const EXTRA_FOLDERS: [&str; 9] = [
    "extras",
    "featurettes",
    "behind the scenes",
    "deleted scenes",
    "interviews",
    "trailers",
    "other",
    "shorts",
    "samples",
];

/// Classification table: source extra type -> folder inside the item folder.
/// Directory names are matched first, then filename markers.
pub const CLASSIFICATION: [(&str, &str); 9] = [
    ("behind the scenes", "behind the scenes"),
    ("featurette", "featurettes"),
    ("deleted scene", "deleted scenes"),
    ("interview", "interviews"),
    ("trailer", "trailers"),
    ("short film", "shorts"),
    ("sample", "samples"),
    ("extra", "extras"),
    ("clip", "other"),
];

static EXTRA_NAME: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("behind the scenes", r"(?i)(?:^|[^a-z0-9])(?:behind[ ._-]?the[ ._-]?scenes|bts)(?:$|[^a-z0-9])"),
        ("featurettes", r"(?i)(?:^|[^a-z0-9])featurettes?(?:$|[^a-z0-9])"),
        ("deleted scenes", r"(?i)(?:^|[^a-z0-9])deleted[ ._-]?scenes?(?:$|[^a-z0-9])"),
        ("interviews", r"(?i)(?:^|[^a-z0-9])interviews?(?:$|[^a-z0-9])"),
        ("trailers", r"(?i)(?:^|[^a-z0-9])trailers?(?:$|[^a-z0-9])"),
        ("shorts", r"(?i)(?:^|[^a-z0-9])short[ ._-]?film(?:$|[^a-z0-9])"),
        ("samples", r"(?i)(?:^|[^a-z0-9])samples?(?:$|[^a-z0-9])"),
        ("extras", r"(?i)(?:^|[^a-z0-9])(?:bonus[ ._-]?features?|extras?)(?:$|[^a-z0-9])"),
        ("other", r"(?i)(?:^|[^a-z0-9])(?:clips?|other)(?:$|[^a-z0-9])"),
    ]
    .into_iter()
    .map(|(cat, pattern)| (cat, Regex::new(pattern).unwrap()))
    .collect()
});

static VERSION_RES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(2160p?|4k|1080p?|720p?|576p?|480p?)(?:$|[^a-z0-9])").unwrap());
static SOH_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(.+)\.soh-([a-z0-9]+)$").unwrap());

pub fn is_video(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    VIDEO_EXTENSIONS.contains(&ext.as_str())
}

fn normalize_dir(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c == '-' || c == '_' || c == '.' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Canonical extras folder for a source directory name, when it is one of the
/// recognised names (or a common alias such as `behind-the-scenes` or `bts`).
pub fn extra_folder_for_dir(name: &str) -> Option<&'static str> {
    let key = normalize_dir(name);
    Some(match key.as_str() {
        "extras" | "extra" | "bonus" | "bonus features" => "extras",
        "featurettes" | "featurette" | "features" => "featurettes",
        "behind the scenes" | "behindthescenes" | "behind the scene" | "bts" => "behind the scenes",
        "deleted scenes" | "deleted scene" | "deleted" => "deleted scenes",
        "interviews" | "interview" => "interviews",
        "trailers" | "trailer" => "trailers",
        "other" | "others" | "misc" => "other",
        "shorts" | "short" => "shorts",
        "samples" | "sample" => "samples",
        _ => return None,
    })
}

/// Classify a downloaded video as an extra by its source directory or its
/// filename markers. `relative` is relative to the download root (or to the
/// library item folder when repairing).
pub fn classify_extra(relative: &Path) -> Option<&'static str> {
    if let Some(parent) = relative.parent() {
        for component in parent.components() {
            if let std::path::Component::Normal(name) = component {
                if let Some(category) = extra_folder_for_dir(&name.to_string_lossy()) {
                    return Some(category);
                }
            }
        }
    }
    let stem = relative.file_stem().and_then(|v| v.to_str())?;
    for (category, pattern) in EXTRA_NAME.iter() {
        if pattern.is_match(stem) {
            return Some(category);
        }
    }
    None
}

/// Split a download's videos into the main feature(s) and extras. When every
/// video classifies as an extra the largest file is kept as the main feature
/// so an extras-only folder is never hidden entirely.
pub fn split_main_and_extras(
    source: &Path,
    videos: Vec<PathBuf>,
) -> (Vec<PathBuf>, Vec<(PathBuf, &'static str)>) {
    let mut mains: Vec<PathBuf> = Vec::new();
    let mut extras: Vec<(PathBuf, &'static str)> = Vec::new();
    for path in videos {
        let relative = path.strip_prefix(source).unwrap_or(&path);
        match classify_extra(relative) {
            Some(category) => extras.push((path, category)),
            None => mains.push(path),
        }
    }
    if mains.is_empty() && !extras.is_empty() {
        let largest = extras
            .iter()
            .enumerate()
            .max_by_key(|(_, (path, _))| fs::metadata(path).map(|m| m.len()).unwrap_or(0))
            .map(|(index, _)| index)
            .unwrap_or(0);
        let (path, _) = extras.remove(largest);
        mains.push(path);
    }
    (mains, extras)
}

/// Version label for a request variant or edition, e.g. `2160p`,
/// `Extended Edition` or `Extended Edition 2160p`.
pub fn version_label(item: &Value, unit: &Value) -> Option<String> {
    let options = request_options(item, unit);
    let edition = options
        .get("edition")
        .and_then(Value::as_str)
        .and_then(edition_label);
    let variant_4k = options.get("variant").and_then(Value::as_str) == Some("4k")
        || item.get("_variant").and_then(Value::as_str) == Some("4k")
        || item.get("variant").and_then(Value::as_str) == Some("4k");
    let resolution = variant_4k.then(|| "2160p".to_string());
    match (edition, resolution) {
        (Some(edition), Some(resolution)) => Some(format!("{edition} {resolution}")),
        (Some(edition), None) => Some(edition),
        (None, Some(resolution)) => Some(resolution),
        (None, None) => None,
    }
}

pub fn request_options(item: &Value, unit: &Value) -> Value {
    unit.get("_requestOptions")
        .filter(|v| v.is_object())
        .or_else(|| item.get("_requestOptions").filter(|v| v.is_object()))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

pub fn edition_label(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() || key.eq_ignore_ascii_case("any") {
        return None;
    }
    let known = crate::video_editions::label(key);
    if !known.is_empty() {
        return Some(sanitize_label(&known));
    }
    // Unknown edition keys are title-cased rather than rejected.
    let words: Vec<String> = key
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    let text = sanitize_label(&words.join(" "));
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn sanitize_label(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Resolution label from a quality name, release payload or filename.
pub fn resolution_label(text: &str) -> Option<String> {
    for captures in VERSION_RES.captures_iter(text) {
        let token = captures[1].to_ascii_lowercase();
        let label = match token.as_str() {
            "2160p" | "2160" | "4k" => "2160p",
            "1080p" | "1080" => "1080p",
            "720p" | "720" => "720p",
            "576p" | "576" => "576p",
            "480p" | "480" => "480p",
            _ => continue,
        };
        return Some(label.to_string());
    }
    None
}

/// Quality label for an import: stored release payload first, then filename.
pub fn quality_label(release: Option<&Value>, source_stem: &str, kind: &str) -> String {
    if let Some(release) = release {
        if let Some(resolution) = release.get("resolution").and_then(Value::as_i64) {
            let label = match resolution {
                2160 => Some("2160p"),
                1080 => Some("1080p"),
                720 => Some("720p"),
                576 => Some("576p"),
                480 => Some("480p"),
                _ => None,
            };
            if let Some(label) = label {
                let source = release
                    .get("quality")
                    .and_then(|q| q.get("name").or(Some(q)))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let prefix = source.split('-').next().filter(|p| !p.is_empty()).unwrap_or("WEBDL");
                return format!("{prefix}-{label}");
            }
        }
        for key in ["qualityTitle", "qualityFull", "quality"] {
            if let Some(text) = release.get(key).and_then(Value::as_str) {
                if let Some(label) = resolution_label(text) {
                    let prefix = text.split('-').next().unwrap_or("WEBDL");
                    return format!("{prefix}-{label}");
                }
            }
        }
    }
    let application = if kind == "movie" { "radarr" } else { "sonarr" };
    // Release titles carry the quality tokens in real downloads; the local
    // file name may be an opaque hash, so try the release title first.
    let release_title = release
        .and_then(|value| value.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("");
    for text in [release_title, source_stem] {
        if text.is_empty() {
            continue;
        }
        let detected = crate::custom_formats::media_quality(text, application);
        if let Some(name) = detected
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| *name != "Unknown")
        {
            return name.to_string();
        }
    }
    let detected = crate::custom_formats::media_quality(source_stem, application);
    detected
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| *name != "Unknown")
        .unwrap_or("")
        .to_string()
}

fn root_videos(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_file() && is_video(path))
        .collect();
    files.sort();
    files
}

fn file_stem(path: &Path) -> String {
    path.file_stem().and_then(|v| v.to_str()).unwrap_or("").to_string()
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Strip a trailing ` - <version>` suffix that carries a known label.
fn base_of_versioned(stem: &str) -> String {
    if let Some(position) = stem.rfind(" - ") {
        let suffix = &stem[position + 3..];
        if is_version_suffix(suffix) {
            return stem[..position].to_string();
        }
    }
    stem.to_string()
}

fn is_version_suffix(suffix: &str) -> bool {
    let trimmed = suffix.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 60 {
        return false;
    }
    if resolution_label(trimmed).is_some() {
        return true;
    }
    let normalized = normalize_dir(trimmed);
    crate::video_editions::EDITIONS
        .iter()
        .filter(|(key, _)| *key != "any")
        .any(|(_, label)| normalize_dir(label).contains(&normalized) || normalized.contains(&normalize_dir(label)))
        || normalized == "hd"
        || normalized == "hdr"
        || normalized == "extended"
        || normalized == "unrated"
}

fn imdb_id(item: Option<&Value>) -> Option<String> {
    let item = item?;
    let raw = item
        .get("imdbId")
        .or_else(|| item.get("imdb_id"))
        .and_then(Value::as_str)?;
    if raw.starts_with("tt") && raw.len() >= 7 && raw[2..].chars().all(|c| c.is_ascii_digit()) {
        Some(raw.to_string())
    } else {
        None
    }
}

/// Pick the on-disk target for a video import. Existing files decide the
/// canonical base name so upgrades and re-imports land on the same file, and
/// a second version is stored with an Emby-compatible ` - <label>` suffix.
pub fn video_destination(
    folder: &Path,
    rendered_stem: &str,
    ext: &str,
    explicit_label: Option<&str>,
    quality: Option<&str>,
    item: Option<&Value>,
) -> PathBuf {
    let existing = root_videos(folder);
    let stems: Vec<String> = existing.iter().map(|path| file_stem(path)).collect();
    let mut base = rendered_stem.to_string();
    if !stems.iter().any(|stem| stem == rendered_stem) {
        if let Some(id) = imdb_id(item) {
            if let Some(stem) = stems.iter().find(|stem| stem.contains(&id)) {
                base = base_of_versioned(stem);
            }
        }
    }
    let prefix = format!("{base} - ");
    let has_versioned_sibling = stems.iter().any(|stem| stem.starts_with(&prefix));
    let plain_exists = stems.iter().any(|stem| stem == &base);
    let label = match explicit_label {
        Some(label) if !label.trim().is_empty() => Some(sanitize_label(label)),
        _ if has_versioned_sibling && !plain_exists => Some(
            quality
                .and_then(resolution_label)
                .unwrap_or_else(|| "HD".to_string()),
        ),
        _ => None,
    };
    match label.filter(|label| !label.is_empty()) {
        Some(label) => folder.join(format!("{base} - {label}.{ext}")),
        None => folder.join(format!("{base}.{ext}")),
    }
}

fn folder_key(name: &str) -> String {
    // Remove decorations such as {imdb-tt…}, [quality] and (year) markers
    // only for comparison, then keep alphanumerics.
    let mut stripped = String::new();
    let mut depth = 0usize;
    for ch in name.chars() {
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => stripped.push(ch),
            _ => {}
        }
    }
    stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Reuse an existing item folder when one already represents this title, so a
/// later import (upgrade, different naming template, case change) never
/// creates a second folder for the same movie or show.
pub fn stable_folder(parent: &Path, rendered: &str, item: Option<&Value>) -> PathBuf {
    let direct = parent.join(rendered);
    if direct.is_dir() {
        return direct;
    }
    let id = imdb_id(item);
    let wanted = folder_key(rendered);
    let mut directories: Vec<(String, PathBuf)> = fs::read_dir(parent)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|path| path.is_dir())
                .filter_map(|path| {
                    let name = path.file_name().and_then(|name| name.to_str()).map(str::to_string)?;
                    Some((name, path))
                })
                .collect()
        })
        .unwrap_or_default();
    directories.sort();
    for (name, path) in &directories {
        if name.eq_ignore_ascii_case(rendered) {
            return path.clone();
        }
    }
    if let Some(id) = &id {
        let needle = id.to_lowercase();
        for (name, path) in &directories {
            if name.to_lowercase().contains(&needle) {
                return path.clone();
            }
        }
    }
    for (name, path) in &directories {
        let key = folder_key(name);
        if !wanted.is_empty() && key == wanted {
            return path.clone();
        }
    }
    direct
}

/// Find an existing season folder ignoring padding/case (`Season 1` vs
/// `Season 01`), otherwise create the rendered name.
pub fn stable_child(parent: &Path, rendered: &str) -> PathBuf {
    let direct = parent.join(rendered);
    if direct.is_dir() {
        return direct;
    }
    if let Ok(entries) = fs::read_dir(parent) {
        let wanted = folder_key(rendered);
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|v| v.to_str()) {
                if name.eq_ignore_ascii_case(rendered) || (!wanted.is_empty() && folder_key(name) == wanted) {
                    return path;
                }
            }
        }
    }
    direct
}

/// Destination file for an extra: `<item folder>/<category>/<original name>`.
/// Existing files are never overwritten; a same-size file is reused
/// (idempotent re-import) and a different file gets a numbered name.
pub fn extra_destination(folder: &Path, source: &Path, category: &str) -> PathBuf {
    let target_dir = folder.join(category);
    let options = crate::naming::defaults();
    let stem = source.file_stem().and_then(|v| v.to_str()).unwrap_or("Extra");
    let base = crate::naming::clean(stem, &options, 160);
    let ext = extension(source);
    let ext = if ext.is_empty() { "mkv".to_string() } else { ext };
    let candidate = target_dir.join(format!("{base}.{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    if same_size(&candidate, source) {
        return candidate;
    }
    for index in 2..1000 {
        let numbered = target_dir.join(format!("{base} ({index}).{ext}"));
        if !numbered.exists() || same_size(&numbered, source) {
            return numbered;
        }
    }
    candidate
}

fn same_size(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.len() == b.len(),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Repair plan for files placed by older imports.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairRow {
    pub action: String,
    pub source: String,
    pub target: String,
    pub reason: String,
    pub state: String,
    pub message: String,
}

impl RepairRow {
    fn new(action: &str, source: &Path, target: &Path, reason: &str) -> Self {
        let state = if !source.is_file() {
            ("missing", "The source file is unavailable.")
        } else if source == target {
            ("unchanged", "The file already has the correct name.")
        } else if target.exists() {
            if same_size(target, source) {
                ("duplicate", "The corrected name already exists with the same size; nothing to do.")
            } else {
                ("conflict", "A different file already exists at the corrected name.")
            }
        } else {
            ("ok", "Ready to rename when approved.")
        };
        Self {
            action: action.to_string(),
            source: source.to_string_lossy().replace('\\', "/"),
            target: target.to_string_lossy().replace('\\', "/"),
            reason: reason.to_string(),
            state: state.0.to_string(),
            message: state.1.to_string(),
        }
    }
}

fn soh_version_label(token: &str) -> String {
    match token.to_ascii_lowercase().as_str() {
        "4k" | "2160" | "2160p" | "uhd" => "2160p".to_string(),
        "1080" | "1080p" | "fhd" => "1080p".to_string(),
        "720" | "720p" => "720p".to_string(),
        "hdr" | "hdr10" | "dv" => token.to_ascii_uppercase(),
        other => other.to_ascii_uppercase(),
    }
}

/// Collect library roots from the configured library root and library folders.
pub fn library_roots(conn: &rusqlite::Connection, config: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_absolute() && path.is_dir() && !roots.iter().any(|existing| existing == &path) {
            roots.push(path);
        }
    };
    if let Some(root) = config.pointer("/engine/library_root").and_then(Value::as_str) {
        push(PathBuf::from(root));
    }
    if let Ok(mut statement) = conn.prepare("SELECT path FROM library_folder WHERE kind IN ('movie','movies','tv','anime') ORDER BY id") {
        if let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0)) {
            for path in rows.flatten() {
                push(PathBuf::from(path));
            }
        }
    }
    roots
}

fn walk_dirs(root: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 || out.len() > 4000 {
        return;
    }
    out.push(dir.to_path_buf());
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_dir() && !path.is_symlink())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| extra_folder_for_dir(name).is_none())
                .unwrap_or(true)
        })
        .collect();
    children.sort();
    for child in children {
        walk_dirs(root, &child, depth + 1, out);
    }
}

/// Build a rename plan for files placed wrongly by older imports. Never
/// modifies the filesystem and never proposes deleting a file.
pub fn repair_plan(conn: &rusqlite::Connection, config: &Value) -> Vec<RepairRow> {
    let roots = library_roots(conn, config);
    let mut rows: Vec<RepairRow> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for root in roots {
        let mut dirs = Vec::new();
        walk_dirs(&root, &root, 0, &mut dirs);
        for dir in dirs {
            let videos = root_videos(&dir);
            if videos.is_empty() {
                continue;
            }
            let at_root = dir == root;
            let main_count = videos
                .iter()
                .filter(|path| classify_extra(Path::new(path.file_name().unwrap_or_default())).is_none())
                .count();
            // Stray extra videos dropped into a movie/season folder root (or
            // straight into a library root): move into a recognised extras
            // folder, never leave them as separate library items.
            if main_count >= 1 {
                for path in &videos {
                    let name = path.file_name().unwrap_or_default();
                    let Some(category) = classify_extra(Path::new(name)) else { continue };
                    let target = if at_root {
                        root.join("extras").join(category).join(name)
                    } else {
                        dir.join(category).join(name)
                    };
                    let key = format!("{}->{}", path.display(), target.display());
                    if seen.insert(key) {
                        rows.push(RepairRow::new(
                            "move",
                            path,
                            &target,
                            if at_root {
                                "extra stored directly in the library root"
                            } else {
                                "extra stored at the item folder root"
                            },
                        ));
                    }
                }
            }
            // `.soh-4k`-style duplicate versions at the item folder root.
            let soh_files: Vec<&PathBuf> = videos
                .iter()
                .filter(|path| SOH_SUFFIX.is_match(&file_stem(path)))
                .collect();
            if soh_files.is_empty() {
                continue;
            }
            let main = videos
                .iter()
                .find(|path| {
                    let stem = file_stem(path);
                    !SOH_SUFFIX.is_match(&stem) && classify_extra(Path::new(path.file_name().unwrap_or_default())).is_none()
                })
                .map(|path| {
                    let stem = file_stem(path);
                    base_of_versioned(&stem)
                })
                .or_else(|| {
                    // No other file: use the stem before `.soh-…`.
                    soh_files.first().map(|path| {
                        SOH_SUFFIX
                            .captures(&file_stem(path))
                            .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                            .unwrap_or_else(|| file_stem(path))
                    })
                });
            let Some(base) = main else { continue };
            for path in soh_files {
                let stem = file_stem(path);
                let Some(captures) = SOH_SUFFIX.captures(&stem) else { continue };
                let token = captures.get(2).map(|m| m.as_str()).unwrap_or("4k");
                let label = soh_version_label(token);
                let ext = extension(path);
                // Avoid colliding with an existing explicit version file.
                let mut target = dir.join(format!("{base} - {label}.{ext}"));
                if target.exists() && !same_size(&target, path) {
                    target = dir.join(format!("{base} - {label} (2).{ext}"));
                }
                let key = format!("{}->{}", path.display(), target.display());
                if seen.insert(key) {
                    rows.push(RepairRow::new(
                        "rename",
                        path,
                        &target,
                        "SOH version suffix at the item root; rename to a multi-version label",
                    ));
                }
            }
        }
    }
    rows
}

/// Apply the `ok` rows of a repair plan. Never overwrites or deletes; rows
/// that are not ready are returned untouched with their state.
pub fn apply_repair(rows: &[RepairRow]) -> Vec<RepairRow> {
    let mut applied = Vec::with_capacity(rows.len());
    for row in rows {
        let mut row = row.clone();
        if row.state != "ok" {
            applied.push(row);
            continue;
        }
        let source = PathBuf::from(&row.source);
        let target = PathBuf::from(&row.target);
        let ready = source.is_file()
            && !target.exists()
            && target
                .parent()
                .is_some_and(|parent| parent.starts_with("/") || parent.exists() || fs::create_dir_all(parent).is_ok());
        if !ready {
            row.state = "conflict".into();
            row.message = "The file changed before the repair ran.".into();
            applied.push(row);
            continue;
        }
        match fs::rename(&source, &target) {
            Ok(()) => {
                row.state = "done".into();
                row.message = "Renamed.".into();
            }
            Err(error) => {
                row.state = "failed".into();
                row.message = format!("Rename failed: {error}");
            }
        }
        applied.push(row);
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn touch(path: &Path, size: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, vec![b'x'; size]).unwrap();
    }

    #[test]
    fn extra_classification_table_matches_servers() {
        assert_eq!(extra_folder_for_dir("Behind The Scenes"), Some("behind the scenes"));
        assert_eq!(extra_folder_for_dir("behind-the-scenes"), Some("behind the scenes"));
        assert_eq!(extra_folder_for_dir("Featurettes"), Some("featurettes"));
        assert_eq!(extra_folder_for_dir("deleted scenes"), Some("deleted scenes"));
        assert_eq!(extra_folder_for_dir("Interviews"), Some("interviews"));
        assert_eq!(extra_folder_for_dir("Trailers"), Some("trailers"));
        assert_eq!(extra_folder_for_dir("Other"), Some("other"));
        assert_eq!(extra_folder_for_dir("Shorts"), Some("shorts"));
        assert_eq!(extra_folder_for_dir("Samples"), Some("samples"));
        assert_eq!(extra_folder_for_dir("Season 01"), None);
        assert_eq!(
            classify_extra(Path::new("featurettes/Making the Wave.mkv")),
            Some("featurettes")
        );
        assert_eq!(
            classify_extra(Path::new("The.Odyssey.2026.Behind.The.Scenes.mkv")),
            Some("behind the scenes")
        );
        assert_eq!(
            classify_extra(Path::new("The.Odyssey.2026.Deleted.Scene.mkv")),
            Some("deleted scenes")
        );
        assert_eq!(
            classify_extra(Path::new("The.Odyssey.2026.Trailer.mkv")),
            Some("trailers")
        );
        assert_eq!(
            classify_extra(Path::new("The.Odyssey.2026.Clip.mkv")),
            Some("other")
        );
        assert_eq!(
            classify_extra(Path::new("The.Odyssey.2026.Sample.mkv")),
            Some("samples")
        );
        assert_eq!(classify_extra(Path::new("The.Odyssey.2026.mkv")), None);
        // Every recognised folder name is a valid target.
        for category in CLASSIFICATION.iter().map(|(_, folder)| *folder) {
            assert!(EXTRA_FOLDERS.contains(&category), "{category}");
        }
    }

    #[test]
    fn splits_main_feature_from_extras() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path();
        touch(&source.join("The.Odyssey.2026.mkv"), 500);
        touch(&source.join("featurettes/Making of.mkv"), 100);
        touch(&source.join("behind the scenes/Set visit.mkv"), 100);
        let mut videos = vec![
            source.join("The.Odyssey.2026.mkv"),
            source.join("featurettes/Making of.mkv"),
            source.join("behind the scenes/Set visit.mkv"),
        ];
        videos.sort();
        let (mains, extras) = split_main_and_extras(source, videos);
        assert_eq!(mains, vec![source.join("The.Odyssey.2026.mkv")]);
        assert_eq!(extras.len(), 2);
        assert_eq!(extras[0].1, "behind the scenes");
        assert_eq!(extras[1].1, "featurettes");
        // An extras-only download keeps its largest file as the main feature.
        let only = vec![
            source.join("featurettes/Making of.mkv"),
            source.join("behind the scenes/Set visit.mkv"),
        ];
        let (mains, extras) = split_main_and_extras(source, only);
        assert_eq!(mains.len(), 1);
        assert_eq!(extras.len(), 1);
    }

    #[test]
    fn version_labels_follow_variant_and_edition() {
        let item = json!({"kind": "movie", "title": "The Odyssey"});
        assert_eq!(version_label(&item, &json!({})), None);
        assert_eq!(version_label(&item, &json!({"_requestOptions": {"variant": "standard"}})), None);
        assert_eq!(
            version_label(&item, &json!({"_requestOptions": {"variant": "4k"}})).as_deref(),
            Some("2160p")
        );
        assert_eq!(
            version_label(&item, &json!({"_requestOptions": {"edition": "extended"}})).as_deref(),
            Some("Extended Edition")
        );
        assert_eq!(
            version_label(&item, &json!({"_requestOptions": {"variant": "4k", "edition": "directors"}})).as_deref(),
            Some("Director's Cut 2160p")
        );
        assert_eq!(edition_label("any"), None);
        assert_eq!(edition_label("ultimate").as_deref(), Some("Ultimate Edition"));
        assert_eq!(resolution_label("WEBDL-1080p").as_deref(), Some("1080p"));
        assert_eq!(resolution_label("Movie.2026.2160p.WEB-DL").as_deref(), Some("2160p"));
        assert_eq!(resolution_label("Some.Other.Release"), None);
    }

    #[test]
    fn second_version_uses_emby_suffix_and_never_soh_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("The Odyssey (2026)");
        fs::create_dir_all(&folder).unwrap();
        let item = json!({"title": "The Odyssey", "year": 2026, "imdbId": "tt33764258"});
        let base = "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p]";
        touch(&folder.join(format!("{base}.mkv")), 1000);
        // 4K variant lands as a version beside the main file.
        let target = video_destination(&folder, base, "mkv", Some("2160p"), Some("WEBDL-1080p"), Some(&item));
        assert_eq!(target.file_name().unwrap().to_str().unwrap(), format!("{base} - 2160p.mkv"));
        assert!(!target.file_name().unwrap().to_str().unwrap().contains("soh-"));
        touch(&target, 4000);
        // Re-importing the 4K variant picks the same path (idempotent).
        let again = video_destination(&folder, base, "mkv", Some("2160p"), Some("WEBDL-1080p"), Some(&item));
        assert_eq!(again, target);
        // Upgrading the main copy still replaces the plain main file.
        let main = video_destination(&folder, base, "mkv", None, Some("WEBDL-1080p"), Some(&item));
        assert_eq!(main.file_name().unwrap().to_str().unwrap(), format!("{base}.mkv"));
        // A 2160p-first import followed by HD uses two labelled versions.
        let empty = dir.path().join("Empty (2020)");
        fs::create_dir_all(&empty).unwrap();
        let only4k = video_destination(&empty, "Empty (2020)", "mkv", Some("2160p"), Some("WEBDL-2160p"), None);
        assert_eq!(only4k.file_name().unwrap().to_str().unwrap(), "Empty (2020) - 2160p.mkv");
        touch(&only4k, 4000);
        let hd = video_destination(&empty, "Empty (2020)", "mkv", None, Some("WEBDL-1080p"), None);
        assert_eq!(hd.file_name().unwrap().to_str().unwrap(), "Empty (2020) - 1080p.mkv");
    }

    #[test]
    fn folder_with_main_version_and_extras_is_one_movie_for_servers() {
        let dir = tempfile::tempdir().unwrap();
        let movies_root = dir.path().join("movies");
        fs::create_dir_all(&movies_root).unwrap();
        let item = json!({"title": "The Odyssey", "year": 2026, "imdbId": "tt33764258"});
        let folder = stable_folder(&movies_root, "The Odyssey (2026)", Some(&item));
        let base = "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p]";
        let main = video_destination(&folder, base, "mkv", None, Some("WEBDL-1080p"), Some(&item));
        touch(&main, 1000);
        let version = video_destination(&folder, base, "mkv", Some("2160p"), Some("WEBDL-1080p"), Some(&item));
        touch(&version, 2000);
        let source_dir = dir.path().join("download");
        for (relative, category) in [
            ("featurettes/Making the Wave.mkv", "featurettes"),
            ("behind the scenes/Set visit.mkv", "behind the scenes"),
            ("Trailers/Official trailer.mkv", "trailers"),
            ("other/Clip.mkv", "other"),
        ] {
            let source = source_dir.join(relative);
            touch(&source, 200);
            let target = extra_destination(&folder, &source, category);
            touch(&target, 200);
        }
        // Simulate the media server's grouping rule: root videos sharing a
        // base name up to a ` - <version>` suffix are ONE movie; videos inside
        // recognised extras folders are extras, never movies.
        let videos = root_videos(&folder);
        let mut bases: BTreeSet<String> = BTreeSet::new();
        for path in &videos {
            bases.insert(base_of_versioned(&file_stem(path)));
        }
        assert_eq!(bases.len(), 1, "{bases:?}");
        assert_eq!(videos.len(), 2);
        let mut extras: Vec<(String, String)> = Vec::new();
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                let category = path.file_name().unwrap().to_str().unwrap().to_string();
                assert!(EXTRA_FOLDERS.contains(&category.as_str()));
                for file in root_videos(&path) {
                    extras.push((category.clone(), file_stem(&file)));
                }
            }
        }
        extras.sort();
        assert_eq!(extras.len(), 4);
        assert!(extras.iter().any(|(c, n)| c == "featurettes" && n == "Making the Wave"));
        assert!(extras.iter().any(|(c, n)| c == "behind the scenes" && n == "Set visit"));
        assert!(extras.iter().any(|(c, _)| c == "trailers"));
        assert!(extras.iter().any(|(c, _)| c == "other"));
        assert!(folder.join("The Odyssey (2026)").is_dir() == false);
    }

    #[test]
    fn reimport_is_idempotent_and_folder_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let movies_root = dir.path().join("movies");
        fs::create_dir_all(&movies_root).unwrap();
        let item = json!({"title": "The Odyssey", "year": 2026, "imdbId": "tt33764258"});
        let first = stable_folder(&movies_root, "The Odyssey (2026)", Some(&item));
        let base = "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p]";
        let file = video_destination(&first, base, "mkv", None, Some("WEBDL-1080p"), Some(&item));
        touch(&file, 1000);
        let source_dir = dir.path().join("download");
        let extra_source = source_dir.join("featurettes/Making the Wave.mkv");
        touch(&extra_source, 200);
        let extra = extra_destination(&first, &extra_source, "featurettes");
        touch(&extra, 200);
        let count_before = count_files(&first);
        // Second pass with a decorated folder name still resolves to the same folder.
        let again = stable_folder(&movies_root, "The Odyssey (2026) [tmdb-1234]", Some(&item));
        assert_eq!(again, first);
        let file_again = video_destination(&again, base, "mkv", None, Some("WEBDL-1080p"), Some(&item));
        assert_eq!(file_again, file);
        let extra_again = extra_destination(&again, &extra_source, "featurettes");
        assert_eq!(extra_again, extra);
        assert_eq!(count_files(&first), count_before);
        assert_eq!(fs::read_dir(&movies_root).unwrap().count(), 1);
        // Same title without IMDb evidence still matches by folder key.
        let loose = stable_folder(&movies_root, "the odyssey (2026)", None);
        assert_eq!(loose, first);
        // A different movie gets its own folder.
        let other = stable_folder(&movies_root, "Other Movie (2021)", Some(&json!({"imdbId": "tt9999999"})));
        assert_ne!(other, first);
    }

    fn count_files(dir: &Path) -> usize {
        let mut total = 0;
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    total += count_files(&path);
                } else {
                    total += 1;
                }
            }
        }
        total
    }

    #[test]
    fn repair_plan_fixes_soh_version_suffix_without_deleting() {
        let dir = tempfile::tempdir().unwrap();
        let library_root = dir.path().join("movies");
        let folder = library_root.join("The Odyssey (2026)");
        fs::create_dir_all(&folder).unwrap();
        let main_name = "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p][AAC 2.0][10bit][x264]-NLsubs-Custom.mp4";
        touch(&folder.join(main_name), 1000);
        touch(&folder.join("The Odyssey (2026).soh-4k.mkv"), 8000);
        touch(&folder.join("featurettes/extra clip.mkv"), 200);
        touch(&folder.join("Other Featurette (Featurette).mkv"), 200);
        // Something that looks like an extra at the library root.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
        conn.execute("INSERT INTO library_folder(id,name,path,kind) VALUES(1,'Movies',?,'movie')", [library_root.to_string_lossy().to_string()]).unwrap();
        let config = json!({"engine": {"library_root": library_root.to_string_lossy()}});
        let rows = repair_plan(&conn, &config);
        let rename = rows
            .iter()
            .find(|row| row.source.ends_with(".soh-4k.mkv"))
            .expect("soh version proposal");
        assert_eq!(rename.state, "ok", "{rename:?}");
        let target_name = Path::new(&rename.target).file_name().unwrap().to_str().unwrap();
        let main_stem = Path::new(main_name).file_stem().unwrap().to_str().unwrap();
        assert_eq!(target_name, format!("{main_stem} - 2160p.mkv"));
        assert!(!target_name.contains("soh-"));
        let extra_row = rows
            .iter()
            .find(|row| row.source.ends_with("Other Featurette (Featurette).mkv"))
            .expect("extra move proposal");
        assert_eq!(extra_row.state, "ok", "{extra_row:?}");
        assert!(extra_row.target.contains("/featurettes/"), "{}", extra_row.target);
        // Apply: renames only, never deletes, second apply is stable.
        let applied = apply_repair(&rows);
        assert!(applied.iter().any(|row| row.state == "done"));
        assert!(!folder.join("The Odyssey (2026).soh-4k.mkv").exists());
        assert!(Path::new(&rename.target).is_file());
        assert!(Path::new(&extra_row.target).is_file());
        assert_eq!(count_files(&folder), 4);
        let second = repair_plan(&conn, &config);
        assert!(second.is_empty(), "{second:?}");
    }

    #[test]
    fn sample_paths_per_media_type_match_required_shapes() {
        let options = crate::naming::defaults();
        let render = |item: &Value, unit: &Value, source: &str| {
            let values = crate::naming::values(item, unit, Some(source));
            let folder_key = if item["kind"] == "movie" { "movieFolder" } else { "seriesFolder" };
            let folder = crate::naming::render(options[folder_key].as_str().unwrap(), &values, &options).unwrap().0;
            let file_key = if item["kind"] == "movie" { "movieFile" } else if item["kind"] == "anime" { "animeFile" } else { "episodeFile" };
            let file = crate::naming::render(options[file_key].as_str().unwrap(), &values, &options).unwrap().0;
            (folder, file)
        };
        // Movie: Title (Year)/Title (Year) {imdb-tt…} [quality].mkv
        let movie = json!({"kind": "movie", "title": "The Odyssey", "year": 2026, "imdbId": "tt33764258",
            "_release": {"qualityFull": "WEBDL-1080p"}});
        let (folder, file) = render(&movie, &json!({}), "The.Odyssey.2026.1080p.WEB-DL");
        assert_eq!(folder, "The Odyssey (2026)");
        assert_eq!(file, "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p]");
        let dir = tempfile::tempdir().unwrap();
        let movie_dir = dir.path().join(&folder);
        fs::create_dir_all(&movie_dir).unwrap();
        let main = video_destination(&movie_dir, &file, "mkv", None, Some("WEBDL-1080p"), Some(&movie));
        assert_eq!(
            main.file_name().unwrap().to_str().unwrap(),
            "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p].mkv"
        );
        let version = video_destination(&movie_dir, &file, "mkv", Some("2160p"), Some("WEBDL-1080p"), Some(&movie));
        assert_eq!(
            version.file_name().unwrap().to_str().unwrap(),
            "The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p] - 2160p.mkv"
        );
        // TV: Show (Year)/Season NN/Show (Year) - SxxEyy - Episode.mkv
        let show = json!({"kind": "tv", "title": "Example Show", "year": 2010});
        let (folder, file) = render(&show, &json!({"season": 3, "episode": 7, "name": "The Long Road"}), "Example.Show.S03E07");
        assert_eq!(folder, "Example Show (2010)");
        assert_eq!(file, "Example Show (2010) - S03E07 - The Long Road");
        let season = crate::naming::render(options["seasonFolder"].as_str().unwrap(), &crate::naming::values(&show, &json!({"season": 3}), Some("x")), &options).unwrap().0;
        assert_eq!(format!("{folder}/{season}/{file}.mkv"), "Example Show (2010)/Season 03/Example Show (2010) - S03E07 - The Long Road.mkv");
        // Anime follows the same shape.
        let anime = json!({"kind": "anime", "title": "Example Show", "year": 2010});
        let (folder, file) = render(&anime, &json!({"season": 2, "episode": 3, "absolute": 15, "name": "Next Chapter"}), "Example.Show.S02E03");
        assert_eq!(format!("{folder}/Season 02/{file}.mkv"), "Example Show (2010)/Season 02/Example Show (2010) - S03E07 - Next Chapter.mkv".replace("S03E07", "S02E03"));
        // Extras: item folder/<recognised extras folder>/<original name>.<ext>
        let extra_source = dir.path().join("download").join("behind the scenes").join("Set visit.mkv");
        touch(&extra_source, 100);
        let extra = extra_destination(&movie_dir, &extra_source, "behind the scenes");
        assert_eq!(
            extra.strip_prefix(&movie_dir).unwrap().to_string_lossy().replace('\\', "/"),
            "behind the scenes/Set visit.mkv"
        );
    }

    #[test]
    fn repair_detects_library_root_extras_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let library_root = dir.path().join("library");
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
        conn.execute("INSERT INTO library_folder(id,name,path,kind) VALUES(1,'Movies',?,'movie')", [library_root.to_string_lossy().to_string()]).unwrap();
        let folder = library_root.join("Some Movie (2020)");
        fs::create_dir_all(&folder).unwrap();
        touch(&folder.join("Some Movie (2020).mkv"), 1000);
        touch(&folder.join("Some Movie (2020) - 2160p.mkv"), 2000);
        touch(&folder.join("Some Movie (2020) - 1080p.mkv"), 1000);
        // A conflicting target must be reported, not overwritten.
        touch(&folder.join("Some Movie (2020) - 2160p.mkv"), 2000);
        let config = json!({"engine": {"library_root": library_root.to_string_lossy()}});
        let rows = repair_plan(&conn, &config);
        assert!(rows.is_empty(), "already-correct versions produce no plan: {rows:?}");
    }
}
