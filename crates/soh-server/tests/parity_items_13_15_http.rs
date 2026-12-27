use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "parity-13-15-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
    fn db(&self) -> Db {
        Db::open(self.dir.path().join("gather.sqlite3")).unwrap()
    }
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL,kind TEXT NOT NULL);
             CREATE TABLE user_tag(id INTEGER PRIMARY KEY,name TEXT NOT NULL,color TEXT NOT NULL DEFAULT '',created REAL NOT NULL DEFAULT 0);
             CREATE TABLE catalog_tag(tag_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,PRIMARY KEY(tag_id,catalog_id));
             CREATE TABLE inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'Example Film','movie','{}');
             INSERT INTO user_tag(id,name) VALUES(3,'spanish');
             INSERT INTO catalog_tag VALUES(3,10);",
        )?;
        soh_core::subtitles::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::ops_log::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
    }
}

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() || matches!(method, "POST" | "DELETE") {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let request = builder
        .body(
            body.map(|value| Body::from(value.to_string()))
                .unwrap_or_else(|| Body::from("{}")),
        )
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value)
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    send(h, "GET", uri, None).await
}

async fn post(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
    send(h, "POST", uri, Some(body)).await
}

#[tokio::test]
async fn subtitle_settings_expose_scoring_tag_profiles_and_hook() {
    let h = harness();
    let (status, settings) = get(&h, "/api/admin/subtitles/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["minScore"], json!(0));
    assert!(settings["tagProfiles"].is_array());
    assert!(settings["providerBackoff"].is_array());
    assert!(settings["hook"].is_null());

    // Save a minimum score preference and read it back.
    let (status, saved) = post(
        &h,
        "/api/admin/subtitles/settings",
        json!({"enabled": true, "languages": ["en"], "hearing": "any", "forced": false, "minScore": 40}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["minScore"], json!(40));

    // A tag profile assigns languages to a tag and applies on scan/resolve.
    let (status, profile) = post(
        &h,
        "/api/admin/subtitles/tag-profiles",
        json!({"tagId": 3, "languages": ["es", "spa"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["tagProfiles"][0]["tag"], "spanish");
    assert_eq!(profile["tagProfiles"][0]["languages"], json!(["es"]));
    let (status, listed) = get(&h, "/api/admin/subtitles/tag-profiles").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["tagProfiles"].as_array().unwrap().len(), 1);
    let (status, removed) = send(&h, "DELETE", "/api/admin/subtitles/tag-profiles/3", None).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert!(removed["tagProfiles"].as_array().unwrap().is_empty());

    // Hook settings save, list and clear.
    let (status, hook) = post(
        &h,
        "/api/admin/subtitles/hook",
        json!({"command": "true", "timeoutSeconds": 5}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{hook}");
    let (status, hook_get) = get(&h, "/api/admin/subtitles/hook").await;
    assert_eq!(status, StatusCode::OK, "{hook_get}");
    assert_eq!(hook_get["hook"]["command"], "true");
    assert_eq!(hook_get["hook"]["timeoutSeconds"], json!(5));
    let (status, cleared) = post(&h, "/api/admin/subtitles/hook", json!({"command": ""})).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    let (_, hook_get) = get(&h, "/api/admin/subtitles/hook").await;
    assert!(hook_get["hook"].is_null());
}

#[tokio::test]
async fn bulk_rename_and_unmapped_files_endpoints() {
    let h = harness();
    let root = h.dir.path().join("library");
    std::fs::create_dir_all(&root).unwrap();
    let old = root.join("Old Name.mkv");
    std::fs::write(&old, b"video").unwrap();
    let stray = root.join("Stray Book.epub");
    std::fs::write(&stray, b"epub").unwrap();
    std::fs::write(root.join("Stray Film.mkv"), b"video").unwrap();
    let h_db = h.db();
    h_db
        .write(|conn| {
            conn.execute(
                "INSERT INTO library_folder VALUES(1,'Library',?,'movie')",
                [root.to_string_lossy().to_string()],
            )?;
            let payload = json!({"paths": [old.to_string_lossy().to_string()]}).to_string();
            conn.execute("INSERT INTO inventory_item VALUES('files','1',?)", [payload])?;
            Ok(())
        })
        .unwrap();

    let target = root.join("New Name.mkv");
    let items = json!([{"source": old.to_string_lossy(), "target": target.to_string_lossy()}]);
    let (status, preview) = post(
        &h,
        "/api/admin/library/rename/preview",
        json!({"items": items, "options": {"mode": "move", "modeBits": 420}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["items"][0]["state"], "ok");
    assert!(old.exists(), "preview must not rename files");

    let (status, applied) = post(
        &h,
        "/api/admin/library/rename/apply",
        json!({"items": items, "options": {"mode": "move"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert!(!old.exists());
    assert_eq!(std::fs::read(&target).unwrap(), b"video");

    // Unmapped listing shows the stray file and hides the tracked one.
    let (status, unmapped) = get(&h, "/api/admin/library/unmapped").await;
    assert_eq!(status, StatusCode::OK, "{unmapped}");
    let rows = unmapped["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{unmapped}");
    assert!(rows[0]["path"].as_str().unwrap().ends_with("Stray Film.mkv"));
    assert_eq!(std::fs::read(&stray).unwrap(), b"epub");
    let (status, matched) = post(
        &h,
        "/api/admin/library/unmapped/match",
        json!({"path": rows[0]["path"], "catalogId": 10}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{matched}");
    let (_, unmapped) = get(&h, "/api/admin/library/unmapped").await;
    assert!(unmapped["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn log_viewer_filters_by_level_and_regex() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        let now = now_unix() as f64;
        soh_core::ops_log::write(conn, "info", "engine", "Search started", json!({}), now)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::ops_log::write(conn, "warn", "engine", "Provider timeout while searching", json!({}), now + 1.0)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::ops_log::write(conn, "error", "storage", "Disk timeout on write", json!({}), now + 2.0)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        Ok(())
    })
    .unwrap();
    let (status, all) = get(&h, "/api/admin/logs").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["total"], json!(3));
    let (status, filtered) = get(&h, "/api/admin/logs?level=warn&regex=timeout").await;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["total"], json!(1), "{filtered}");
    assert_eq!(filtered["items"][0]["level"], "warn");
    let (status, bad) = get(&h, "/api/admin/logs?regex=(").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
}

#[tokio::test]
async fn instance_ui_preferences_persist() {
    let h = harness();
    let body = json!({
        "name": "Stories on Hand",
        "welcome": "Your next story starts here.",
        "metadataLanguage": "en-US",
        "metadataRegion": "US",
        "cacheSeconds": 600,
        "connectTimeout": 3,
        "readTimeout": 8,
        "proxyHops": 0,
        "trustedProxyCidrs": [],
        "urlBase": "",
        "allowedHosts": [],
        "localAddressAuth": false,
        "theme": "dark",
        "pageSize": 50,
        "advancedMode": true,
        "outboundProxy": {"url": "", "username": "", "password": ""}
    });
    let (status, saved) = post(&h, "/api/admin/instance", body).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["settings"]["theme"], "dark");
    assert_eq!(saved["settings"]["pageSize"], json!(50));
    assert_eq!(saved["settings"]["advancedMode"], json!(true));
    let (status, loaded) = get(&h, "/api/admin/instance").await;
    assert_eq!(status, StatusCode::OK, "{loaded}");
    assert_eq!(loaded["settings"]["theme"], "dark");
    assert_eq!(loaded["settings"]["pageSize"], json!(50));
    assert_eq!(loaded["settings"]["advancedMode"], json!(true));

    // Out-of-range values are rejected without changing stored settings.
    let mut invalid = saved["settings"].clone();
    invalid["pageSize"] = json!(5);
    let (status, rejected) = post(&h, "/api/admin/instance", invalid).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    let (_, loaded) = get(&h, "/api/admin/instance").await;
    assert_eq!(loaded["settings"]["pageSize"], json!(50));
}

#[tokio::test]
async fn placement_repair_previews_and_applies_only_with_approval() {
    let h = harness();
    let root = h.dir.path().join("movies");
    let folder = root.join("The Odyssey (2026)");
    std::fs::create_dir_all(&folder).unwrap();
    let main = folder.join("The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p].mkv");
    std::fs::write(&main, vec![1u8; 512]).unwrap();
    let wrong = folder.join("The Odyssey (2026).soh-4k.mkv");
    std::fs::write(&wrong, vec![2u8; 1024]).unwrap();
    let db = h.db();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO library_folder VALUES(1,'Movies',?,'movie')",
            [root.to_string_lossy().to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let (status, preview) = get(&h, "/api/admin/library/placement/repair").await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["applied"], json!(false));
    let items = preview["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{preview}");
    assert_eq!(items[0]["state"], json!("ok"));
    assert!(items[0]["target"].as_str().unwrap().ends_with(" - 2160p.mkv"));
    assert!(!items[0]["target"].as_str().unwrap().contains("soh-"));
    assert!(wrong.is_file(), "preview must not rename files");

    let (status, refused) = post(&h, "/api/admin/library/placement/repair", json!({"apply": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(wrong.is_file(), "apply without approval must not rename files");

    let (status, applied) = post(
        &h,
        "/api/admin/library/placement/repair",
        json!({"apply": true, "approve": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["done"], json!(1));
    assert!(!wrong.exists());
    assert!(main.is_file(), "nothing may be deleted");
    let target = folder.join("The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p] - 2160p.mkv");
    assert!(target.is_file(), "{}", applied);
    assert_eq!(std::fs::read(&target).unwrap(), vec![2u8; 1024]);
    let (_, again) = get(&h, "/api/admin/library/placement/repair").await;
    assert!(again["items"].as_array().unwrap().is_empty(), "{again}");
}
