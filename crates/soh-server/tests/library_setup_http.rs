use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use serde_json::{Map, Value, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "library-setup-test-session-secret";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    root: std::path::PathBuf,
    downloads: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let root = dir.path().join("library");
    let downloads = dir.path().join("downloads");
    for path in [&assets, &root, &downloads] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE IF NOT EXISTS gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL,can_request INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE IF NOT EXISTS owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,metadata TEXT NOT NULL); CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,created REAL NOT NULL); DELETE FROM gather_user; INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT OR REPLACE INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        conn.execute("INSERT INTO catalog(id,title,kind,provider,provider_id,metadata) VALUES(10,'Example Film','movie','tmdb','10','{\"kind\":\"movie\",\"title\":\"Example Film\"}')", [])?;
        conn.execute("INSERT INTO request(id,owner_id,catalog_id,created) VALUES(20,1,10,0)", [])?;
        conn.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES(30,20,10,'title','{}','waiting','No release','now')", [])?;
        conn.execute("INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(40,30,'fp','{\"title\":\"Example.Release\"}')", [])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url":PUBLIC_URL,"session_secret":SECRET,
        "owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir":dir.path(),
        "engine":{"library_root":root,"existing_root":root,"downloads_root":downloads,"manual_import_root":downloads,"import_mode":"shared-library","library_write_roots":[root]}
    })).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        db_path,
        root,
        downloads,
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
}

async fn send(h: &Harness, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    let payload = if let Some(body) = body {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = h
        .app
        .clone()
        .oneshot(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("status={status} body={:?}: {error}", String::from_utf8_lossy(&bytes))))
}

#[tokio::test]
async fn preview_lock_blocks_manual_actions_and_workers() {
    // Keep environment changes private to a child, even under parallel cargo test.
    if std::env::var_os("SOH_PREVIEW_TEST_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "preview_lock_blocks_manual_actions_and_workers"])
            .env("SOH_PREVIEW_TEST_CHILD", "1")
            .env("SOH_UI_TRIAL", "1")
            .env_remove("SOH_DISABLE_WORKERS")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let h = harness();
    for uri in ["/api/admin/manual-import", "/api/admin/releases/bulk-grab",
                "/api/v1/releases/bulk-grab", "/api/requests/20/start",
                "/api/admin/downloads/queue/action", "/api/requests"] {
        let (status, body) = send(&h, Method::POST, uri, Some(json!({}))).await;
        assert_eq!(status, StatusCode::LOCKED, "{uri}: {body}");
    }
    assert!(!soh_server::workers::WorkerOptions::from_env().enabled);
    assert_eq!(send(&h, Method::GET, "/health", None).await.0, StatusCode::OK);
    let db = rusqlite::Connection::open(&h.db_path).unwrap();
    let state: String = db.query_row("SELECT state FROM acquisition_job WHERE id=30", [], |row| row.get(0)).unwrap();
    assert_eq!(state, "waiting");
    assert_eq!(std::fs::read_dir(&h.root).unwrap().count(), 0);
}

#[tokio::test]
async fn setup_apply_creates_selected_folder_and_move_execute_is_journaled() {
    let h = harness();
    let (status, preview) = send(
        &h,
        Method::POST,
        "/api/admin/library/setup/preview",
        Some(json!({"root":h.root,"mode":"new","kinds":["movie"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["previewOnly"], true);
    assert_eq!(preview["items"][0]["kind"], "movie");
    assert!(!h.root.join("Movies").exists());

    let (status, applied) = send(
        &h,
        Method::POST,
        "/api/admin/library/setup/apply",
        Some(json!({"planId":preview["id"],"selected":[0]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["created"], 1);
    assert!(h.root.join("Movies").is_dir());

    let source = h.root.join("source");
    let destination = h.root.join("destination");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(source.join("film.mkv"), b"fixture").unwrap();
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        soh_core::profiles::Profiles::new(conn).map_err(|error| soh_core::Error::Invalid(error.message().to_string()))?;
        conn.execute("INSERT INTO library_folder(name,path,kind,profile_id) VALUES('Source',?,'movie',NULL)", [source.to_string_lossy().as_ref()])?;
        let source_id = conn.last_insert_rowid();
        conn.execute("INSERT INTO library_folder(name,path,kind,profile_id) VALUES('Destination',?,'movie',NULL)", [destination.to_string_lossy().as_ref()])?;
        let destination_id = conn.last_insert_rowid();
        Ok((source_id, destination_id))
    }).unwrap();
    let conn = db.read().unwrap();
    let ids: (i64, i64) = conn
        .query_row("SELECT (SELECT id FROM library_folder WHERE name='Source'),(SELECT id FROM library_folder WHERE name='Destination')", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    drop(conn);
    let (status, moved) = send(
        &h,
        Method::POST,
        "/api/admin/library/move/preview",
        Some(json!({"sourceId":ids.0,"destinationId":ids.1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(moved["previewOnly"], true);
    assert_eq!(moved["files"], 1);
    assert!(source.join("film.mkv").exists());
    let (status, result) = send(
        &h,
        Method::POST,
        "/api/admin/library/move/execute",
        Some(json!({"planId":moved["planId"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["changedFiles"], 1);
    assert!(!source.join("film.mkv").exists());
    assert!(destination.join("film.mkv").exists());
}

#[tokio::test]
async fn job_search_lists_local_releases_and_recovery_requeues_job() {
    let h = harness();
    let (status, selected) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/select",
        Some(json!({"releaseId":40,"replace":false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected["ok"], true);
    let db = Db::open(&h.db_path).unwrap();
    let conn = db.read().unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT release_id FROM release_selection WHERE job_id=30",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        40
    );
    drop(conn);

    let (status, searched) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/search",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{searched}");
    assert_eq!(searched["items"][0]["id"], 40);
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute("UPDATE acquisition_job SET state='failed' WHERE id=30", [])?;
        Ok(())
    })
    .unwrap();
    let (status, recovered) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/recover",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{recovered}");
    assert_eq!(recovered["state"], "waiting");
}

#[tokio::test]
async fn bulk_grab_selects_multiple_releases_and_search_options_validate() {
    let h = harness();
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute("INSERT INTO request(id,owner_id,catalog_id,created) VALUES(21,1,10,0)", [])?;
        conn.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES(31,21,10,'title','{}','waiting','No release','now')", [])?;
        conn.execute("INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(41,31,'fp2','{\"title\":\"Second.Release\"}')", [])?;
        Ok(())
    })
    .unwrap();
    let (status, bad) = send(
        &h,
        Method::POST,
        "/api/admin/releases/bulk-grab",
        Some(json!({"selections":[{"jobId":30,"releaseId":40},{"jobId":30,"releaseId":41}]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, grabbed) = send(
        &h,
        Method::POST,
        "/api/admin/releases/bulk-grab",
        Some(json!({"selections":[{"jobId":30,"releaseId":40},{"jobId":31,"releaseId":41}],"replace":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    assert_eq!(grabbed["count"], 2);
    let conn = db.read().unwrap();
    let rows: Vec<(i64, i64, i64)> = conn
        .prepare("SELECT job_id,release_id,replace_active FROM release_selection ORDER BY job_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, vec![(30, 40, 1), (31, 41, 1)]);
    drop(conn);

    // `releaseIds` form resolves each release to its owning job.
    let (status, by_ids) = send(
        &h,
        Method::POST,
        "/api/v1/releases/bulk-grab",
        Some(json!({"releaseIds":[40,41]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{by_ids}");
    assert_eq!(by_ids["count"], 2);
    let (status, _) = send(
        &h,
        Method::POST,
        "/api/admin/releases/bulk-grab",
        Some(json!({"selections":[{"jobId":30,"releaseId":999}]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/search?categories=bad",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/search?tmdbId=not-a-number",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, searched) = send(
        &h,
        Method::POST,
        "/api/admin/jobs/30/search?categories=2000,5030&tmdbId=603",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{searched}");
    assert_eq!(searched["items"][0]["id"], 40);
}

#[tokio::test]
async fn manual_import_post_validates_and_copies_to_named_library_path() {
    let h = harness();
    std::fs::write(h.downloads.join("Example.Film.mkv"), b"video").unwrap();
    std::fs::write(h.downloads.join("Example.Film.en.srt"), b"captions").unwrap();

    let (status, invalid) = send(
        &h,
        Method::POST,
        "/api/admin/manual-import",
        Some(json!({"path":"Example.Film.mkv","jobId":30,"extra":true})),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["message"], "Choose a file and a Wanted item.");

    let (status, body) = send(
        &h,
        Method::POST,
        "/api/admin/manual-import",
        Some(json!({"path":"Example.Film.mkv","jobId":30})),
    ).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["files"].as_array().unwrap().len(), 2);
    assert_eq!(body["message"], "Imported 2 file(s). The source file was kept.");
    assert!(h.downloads.join("Example.Film.mkv").is_file());
    assert!(h.root.join("Example Film").join("Example Film.mkv").is_file());
    assert!(h.root.join("Example Film").join("Example Film.en.srt").is_file());
    let db = Db::open(&h.db_path).unwrap();
    let conn = db.read().unwrap();
    let (state, progress, imported): (String, f64, String) = conn.query_row(
        "SELECT state,progress,imported FROM acquisition_job WHERE id=30", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(state, "available");
    assert_eq!(progress, 100.0);
    assert_eq!(serde_json::from_str::<Value>(&imported).unwrap()["files"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn plex_watchlist_post_validates_mode_and_saves_off() {
    let h = harness();
    let (status, invalid) = send(
        &h,
        Method::POST,
        "/api/plex-watchlist",
        Some(json!({"mode":"watch"})),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["message"], "Choose Off, Save titles or Request titles.");

    let (status, body) = send(
        &h,
        Method::POST,
        "/api/plex-watchlist",
        Some(json!({"mode":"off"})),
    ).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["message"], "Plex watchlist settings saved. Sync checks twenty entries at a time every fifteen minutes. Existing files and requests are kept.");
    let (_, status_body) = send(&h, Method::GET, "/api/plex-watchlist", None).await;
    assert_eq!(status_body["mode"], "off");
    assert_eq!(status_body["message"], "Settings saved");
}

#[tokio::test]
async fn manual_import_browse_is_read_only() {
    let h = harness();
    std::fs::write(h.downloads.join("example.epub"), b"book").unwrap();
    let (status, body) = send(&h, Method::GET, "/api/admin/manual-import", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["readOnly"], true);
    assert_eq!(body["items"][0]["name"], "example.epub");
}

#[tokio::test]
async fn bulk_import_preview_persists_read_only_batch() {
    let h = harness();
    std::fs::write(h.downloads.join("Example.Film.mkv"), b"video").unwrap();
    let (status, body) = send(
        &h,
        Method::POST,
        "/api/admin/library/bulk-import/preview",
        Some(json!({"mount":"downloads","path":""})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["previewOnly"], true);
    assert_eq!(body["items"][0]["state"], "matched");
    let batch = body["batchId"].as_str().unwrap();
    let (status, choices) = send(
        &h,
        Method::GET,
        &format!("/api/admin/library/bulk-import/{batch}/0/choices?q=Example"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{choices}");
    assert_eq!(choices["previewOnly"], true);

    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute(
            "UPDATE bulk_import_item SET match_state='ambiguous',job_id=NULL WHERE batch_id=? AND ordinal=0",
            [batch],
        )?;
        Ok(())
    })
    .unwrap();
    let match_path = format!("/api/admin/library/bulk-import/{batch}/0/match");
    let (status, reviewed) = send(&h, Method::POST, &match_path, Some(json!({"jobId":30}))).await;
    assert_eq!(status, StatusCode::OK, "{reviewed}");
    assert_eq!(reviewed["previewOnly"], true);
    let (status, saved) = send(
        &h,
        Method::POST,
        &match_path,
        Some(json!({"preview":reviewed["preview"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["jobId"], 30);

    let (status, imported) = send(
        &h,
        Method::POST,
        "/api/admin/library/bulk-import/execute",
        Some(json!({"batchId":batch,"confirmation":"IMPORT"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["importedCount"], 1);
    assert!(h.root.join("Example.Film.mkv").exists());
    assert!(h.downloads.join("Example.Film.mkv").exists());
}
