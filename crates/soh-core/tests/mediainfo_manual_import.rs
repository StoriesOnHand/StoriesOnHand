//! Manual imports measure the staged video with a bounded ffprobe call so
//! MediaInfo naming tokens render real stream values, and keep the import
//! working with a recorded notice when the tool is missing or broken.
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{json, Value};
use soh_core::{config::Config, media_probe, naming, manual_import};

const TEMPLATE: &str =
    "{Movie Title} [{MediaInfo VideoCodec} {MediaInfo AudioCodec} {MediaInfo AudioChannels}]";

fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn has_media_tools() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

/// Real H.264 8-bit + E-AC-3 5.1 (English) fixture.
fn media_fixture(dir: &Path) -> std::path::PathBuf {
    let media = dir.join("Example.Film.2020.1080p.mkv");
    let status = Command::new("ffmpeg")
        .args([
            "-v", "error", "-y",
            "-f", "lavfi", "-i", "color=black:s=160x90:r=1:d=2",
            "-f", "lavfi", "-i", "sine=frequency=420:duration=2",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "eac3", "-ac", "6", "-channel_layout", "5.1",
            "-metadata:s:a:0", "language=eng",
        ])
        .arg(&media)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not generate the media fixture");
    media
}

fn config(dir: &Path) -> Config {
    let library = dir.join("library");
    Config::from_value(json!({
        "public_url": "https://stories.example.test",
        "session_secret": "mediainfo-manual-import-session-secret",
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir,
        "engine": {
            "library_root": library,
            "import_mode": "shared-library",
            "library_write_roots": [library]
        }
    }))
    .unwrap()
}

fn seeded_db(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,metadata TEXT NOT NULL); CREATE TABLE IF NOT EXISTS request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created REAL);",
    )
    .unwrap();
    soh_core::engine::initialize(&db).unwrap();
    db.execute(
        "INSERT INTO catalog(id,title,kind,provider,provider_id,metadata) VALUES(1,'Example Movie','movie','tmdb','1',?)",
        [json!({"kind": "movie", "title": "Example Movie", "year": 2020}).to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO request(id,owner_id,catalog_id,created) VALUES(1,1,1,0)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES(1,1,1,'title','{}','waiting','No release','now')",
        [],
    )
    .unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)",
    )
    .unwrap();
    db.execute(
        "INSERT INTO media_naming(id,settings) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
        [json!({"movieFile": TEMPLATE}).to_string()],
    )
    .unwrap();
    db
}

struct ProbeEnv {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl ProbeEnv {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let previous = std::env::var_os(key);
        // SAFETY: tests in this binary are serialized by `test_lock`.
        unsafe { std::env::set_var(key, value) };
        Self { key, previous }
    }
}

impl Drop for ProbeEnv {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => unsafe { std::env::set_var(self.key, value) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
}

fn read_job(db: &Connection) -> (String, Value) {
    let (state, imported): (String, String) = db
        .query_row("SELECT state,imported FROM acquisition_job WHERE id=1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    (state, serde_json::from_str(&imported).unwrap())
}

#[test]
fn mediainfo_manual_import_renders_measured_values_and_persists() {
    let _guard = test_lock();
    if !has_media_tools() {
        eprintln!("skipping: ffmpeg/ffprobe is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    let staging = dir.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let source = media_fixture(&staging);
    let config = config(dir.path());
    let db = seeded_db(&db_path);
    let direct_probe = media_probe::probe(&source);
    assert!(direct_probe.metadata.is_some(), "probe measured nothing");
    assert!(
        direct_probe.elapsed_ms < 3_000,
        "probe took {} ms",
        direct_probe.elapsed_ms
    );

    let started = Instant::now();
    let paths = manual_import::run(&db, &config, 1, &source).unwrap();
    let elapsed = started.elapsed();
    let relative = "Example Movie (2020)/Example Movie [H.264 DDP 5.1].mkv";
    assert_eq!(paths, vec![relative.to_string()]);
    assert!(library.join(relative).is_file());
    // The import (probe included) stays bounded; 15 s guards a busy host while
    // the probe timeout itself is 3 s.
    assert!(elapsed < Duration::from_secs(15), "manual import took {elapsed:?}");
    let (state, imported) = read_job(&db);
    assert_eq!(state, "available");
    assert_eq!(imported["metadata"]["notices"], json!([]), "{imported}");
    assert_eq!(imported["mediaInfo"][relative]["videoCodec"], json!("H.264"));
    assert_eq!(imported["mediaInfo"][relative]["videoBitDepth"], json!("8"));
    assert_eq!(imported["mediaInfo"][relative]["audioCodec"], json!("DDP"));
    assert_eq!(imported["mediaInfo"][relative]["audioChannels"], json!("5.1"));
    assert_eq!(imported["mediaInfo"][relative]["audioLanguages"], json!(["EN"]));
    drop(db);

    // Reopen: the stored record still drives naming for the imported file.
    let reopened = Connection::open(&db_path).unwrap();
    let (_, stored) = read_job(&reopened);
    let item = json!({"kind": "movie", "title": "Example Movie", "year": 2020});
    let naming_item = media_probe::naming_item_with_stored(&item, &stored, relative);
    let values = naming::values(&naming_item, &json!({}), Some("Example.Film.2020.1080p"));
    let options = naming::defaults();
    let (stem, missing) = naming::render(TEMPLATE, &values, &options).unwrap();
    assert_eq!(stem, "Example Movie [H.264 DDP 5.1]");
    assert!(missing.is_empty(), "{missing:?}");
    let (full, _) = naming::render("{MediaInfo Full}", &values, &options).unwrap();
    assert_eq!(full, "H.264 DDP 5.1 EN");
    eprintln!(
        "manual import probe measured in {} ms; import took {elapsed:?}",
        direct_probe.elapsed_ms
    );
}

#[test]
fn mediainfo_manual_import_missing_probe_keeps_import_with_notice() {
    let _guard = test_lock();
    if !has_media_tools() {
        eprintln!("skipping: ffmpeg/ffprobe is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    let staging = dir.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let source = media_fixture(&staging);
    let config = config(dir.path());
    let db = seeded_db(&db_path);
    let _env = ProbeEnv::set("SOH_FFPROBE", std::ffi::OsStr::new("/nonexistent/soh-ffprobe"));

    let paths = manual_import::run(&db, &config, 1, &source).expect("import still succeeds");
    let relative = "Example Movie (2020)/Example Movie.mkv";
    assert_eq!(paths, vec![relative.to_string()]);
    assert!(library.join(relative).is_file());
    let (state, imported) = read_job(&db);
    assert_eq!(state, "available");
    assert_eq!(imported["mediaInfo"], json!({}), "{imported}");
    let notices = imported["metadata"]["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1, "{imported}");
    assert!(
        notices[0].as_str().unwrap().contains("ffprobe is not available"),
        "{imported}"
    );
    // A second import attempt is rejected as already imported, not retried.
    assert!(manual_import::run(&db, &config, 1, &source).is_err());
    let (state, again) = read_job(&db);
    assert_eq!(state, "available");
    assert_eq!(again["files"], imported["files"]);
}

#[cfg(unix)]
#[test]
fn mediainfo_manual_import_broken_and_slow_probe_is_bounded() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = test_lock();
    if !has_media_tools() {
        eprintln!("skipping: ffmpeg/ffprobe is not installed");
        return;
    }
    let run = |script_body: &str, timeout_ms: Option<&str>| -> (Vec<String>, Value, Duration, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("gather.sqlite3");
        let library = dir.path().join("library");
        std::fs::create_dir_all(&library).unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let source = media_fixture(&staging);
        let config = config(dir.path());
        let db = seeded_db(&db_path);
        let script = staging.join("fake-ffprobe");
        std::fs::write(&script, script_body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _tool = ProbeEnv::set("SOH_FFPROBE", script.as_os_str());
        let _timeout = timeout_ms.map(|value| ProbeEnv::set("SOH_FFPROBE_TIMEOUT_MS", std::ffi::OsStr::new(value)));
        // Time the configured probe, not the unrelated durable file copy and SQLite commits.
        let started = Instant::now();
        let measured = media_probe::probe(&source);
        let elapsed = started.elapsed();
        let paths = manual_import::run(&db, &config, 1, &source).unwrap();
        let (state, imported) = read_job(&db);
        assert_eq!(state, "available");
        assert_eq!(imported["metadata"]["notices"][0].as_str(), measured.notice.as_deref());
        (paths, imported, elapsed, dir)
    };

    let (paths, imported, elapsed, dir) = run("#!/bin/sh\necho broken >&2\nexit 3\n", None);
    let relative = "Example Movie (2020)/Example Movie.mkv";
    assert_eq!(paths, vec![relative.to_string()]);
    assert!(dir.path().join("library").join(relative).is_file());
    let notices = imported["metadata"]["notices"].as_array().unwrap();
    let notice = notices[0].as_str().unwrap();
    assert!(notice.contains("ffprobe exited with status 3"), "{imported}");
    assert!(elapsed < Duration::from_secs(3), "broken probe took {elapsed:?}");

    let (paths, imported, elapsed, dir) = run("#!/bin/sh\nsleep 30\n", Some("250"));
    let relative = "Example Movie (2020)/Example Movie.mkv";
    assert_eq!(paths, vec![relative.to_string()]);
    assert!(dir.path().join("library").join(relative).is_file());
    let notices = imported["metadata"]["notices"].as_array().unwrap();
    let notice = notices[0].as_str().unwrap();
    assert!(notice.contains("timed out after 250 ms"), "{imported}");
    assert!(elapsed < Duration::from_secs(3), "slow probe was not bounded: {elapsed:?}");
    eprintln!("slow probe bounded at {elapsed:?}; manual import persisted the same notice");
}
