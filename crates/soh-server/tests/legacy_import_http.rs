//! HTTP coverage for the legacy *arr credential import routes.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use rusqlite::Connection as Sqlite;
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "legacy-import-http-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";
const PROWLARR_KEY: &str = "prowlarr-legacy-key-1234567890abcd";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

fn harness_with(extra: Value) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let mut raw = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    });
    raw.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    let config = Config::from_value(raw).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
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

async fn send(h: &Harness, method: &str, uri: &str) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if method == "POST" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let response = h
        .app
        .clone()
        .oneshot(builder.body(Body::from("{}")).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            panic!(
                "status={status} body={:?}: {error}",
                String::from_utf8_lossy(&bytes)
            )
        }),
    )
}

fn prowlarr_legacy(root: &std::path::Path, base: &str) {
    fs::create_dir_all(root.join("prowlarr")).unwrap();
    fs::write(
        root.join("prowlarr").join("config.xml"),
        format!("<Config><Port>9696</Port><EnableSsl>False</EnableSsl><ApiKey>{PROWLARR_KEY}</ApiKey></Config>"),
    )
    .unwrap();
    let db = Sqlite::open(root.join("prowlarr").join("prowlarr.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE Applications(Id INTEGER PRIMARY KEY, Name TEXT, Settings TEXT);
         CREATE TABLE Indexers(Id INTEGER PRIMARY KEY, Name TEXT, Implementation TEXT, Enable INTEGER, Settings TEXT);
         INSERT INTO Applications VALUES(1,'Sonarr','{{\"prowlarrUrl\":\"{base}\"}}');
         INSERT INTO Indexers VALUES(1,'NZBgeek','Newznab',1,'{{\"baseUrl\":\"https://geek.example\",\"apiKey\":\"geek-secret-key\"}}');"
    ))
    .unwrap();
}

fn fake_prowlarr() -> String {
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
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    base
}

fn with_root(extra: &mut Value, root: &std::path::Path) {
    extra.as_object_mut().unwrap().insert(
        "legacy_import".into(),
        json!({"root": root.display().to_string()}),
    );
}

#[tokio::test]
async fn preview_then_apply_is_verified_idempotent_and_secret_free() {
    let base = fake_prowlarr();
    let legacy = tempfile::tempdir().unwrap();
    prowlarr_legacy(legacy.path(), &base);
    let mut extra = json!({});
    with_root(&mut extra, legacy.path());
    let h = harness_with(extra);

    let (status, preview) = send(&h, "GET", "/api/admin/connections/legacy-import").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["available"], json!(true));
    let item = preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "prowlarr")
        .unwrap();
    assert_eq!(item["status"], json!("would_import"));
    assert!(preview.to_string().find(PROWLARR_KEY).is_none(), "preview leaked a secret");
    assert!(!h.dir.path().join("connections.enc").exists());

    let (status, applied) = send(&h, "POST", "/api/admin/connections/legacy-import").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(applied["applied"], json!(true));
    let item = applied["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "prowlarr")
        .unwrap();
    assert_eq!(item["status"], json!("imported"), "report: {applied}");
    assert!(applied.to_string().find(PROWLARR_KEY).is_none(), "report leaked a secret");

    // The connection is now configured and verified through the normal describe path.
    let (status, configuration) =
        send(&h, "GET", "/api/admin/connections/configuration").await;
    assert_eq!(status, StatusCode::OK);
    let prowlarr = configuration["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "prowlarr")
        .unwrap();
    assert_eq!(prowlarr["configured"], json!(true));
    assert_eq!(prowlarr["credentialConfigured"], json!(true));
    assert_eq!(prowlarr["fields"]["url"], json!(base));
    assert!(configuration.to_string().find(PROWLARR_KEY).is_none());

    // Re-running keeps everything and reports it unchanged.
    let (status, again) = send(&h, "POST", "/api/admin/connections/legacy-import").await;
    assert_eq!(status, StatusCode::OK);
    let item = again["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "prowlarr")
        .unwrap();
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(again["summary"]["imported"], json!(0));
}

#[tokio::test]
async fn missing_legacy_root_reports_unavailable() {
    let legacy = tempfile::tempdir().unwrap();
    let absent = legacy.path().join("not-mounted");
    let mut extra = json!({});
    with_root(&mut extra, &absent);
    let h = harness_with(extra);
    let (status, report) = send(&h, "GET", "/api/admin/connections/legacy-import").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["available"], json!(false));
    assert!(report["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn anonymous_requests_are_rejected() {
    let legacy = tempfile::tempdir().unwrap();
    let mut extra = json!({});
    with_root(&mut extra, legacy.path());
    let h = harness_with(extra);
    let request = Request::builder()
        .method("GET")
        .uri("/api/admin/connections/legacy-import")
        .header(header::HOST, "stories.example.test")
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
