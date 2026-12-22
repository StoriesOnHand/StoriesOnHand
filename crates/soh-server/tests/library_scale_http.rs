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

const SECRET: &str = "library-scale-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html><title>Stories</title>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);",
        )?;
        conn.execute_batch(soh_core::saved_filters::SCHEMA)?;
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
        "data_dir": dir.path().to_string_lossy(),
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self, csrf: &str) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!(csrf));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }

    fn db(&self) -> Db {
        Db::open(&self.db_path).unwrap()
    }
}

fn request(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie("csrf-token"));
    if body.is_some() || method == "DELETE" || method == "PUT" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
            if method == "DELETE" || method == "PUT" {
                Body::from("{}")
            } else {
                Body::empty()
            }
        }))
        .unwrap()
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let response = h.app.clone().oneshot(request(h, method, uri, body)).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn saved_filters_persist_across_reopen_and_validate_fields() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/library/filters",
        Some(json!({
            "name": "Vip books",
            "query": {"kind": "book", "tags": ["vip"], "monitored": true}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["filter"]["id"].as_i64().unwrap();

    // Reopen the database to prove the filter is persisted, not cached.
    drop(h.db());
    let reopened = Db::open(&h.db_path).unwrap();
    let conn = reopened.read().unwrap();
    let stored = soh_core::saved_filters::get(&conn, 1, id).unwrap();
    assert_eq!(stored["name"], "Vip books");
    assert_eq!(stored["query"], json!({"kind": "book", "tags": ["vip"], "monitored": true}));
    drop(conn);

    let (status, body) = send(&h, "GET", "/api/library/filters", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["filters"].as_array().unwrap().len(), 1);
    let presets = body["presets"].as_array().unwrap();
    assert_eq!(presets.len(), 5);
    assert!(presets.iter().any(|preset| preset["id"] == "cutoff-unmet"));

    let (status, body) = send(
        &h,
        "POST",
        "/api/library/filters",
        Some(json!({"name": "Bad", "query": {"drop table": 1}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose supported filter fields.");

    let (status, body) = send(
        &h,
        "PUT",
        &format!("/api/library/filters/{id}"),
        Some(json!({"query": {"kind": "movie"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["filter"]["query"]["kind"], "movie");

    let (status, _) = send(&h, "DELETE", &format!("/api/library/filters/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&h, "DELETE", &format!("/api/library/filters/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn library_view_mode_defaults_and_persists() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/library/view", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["viewMode"], "table");

    let (status, body) = send(
        &h,
        "POST",
        "/api/library/view",
        Some(json!({"viewMode": "poster"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["viewMode"], "poster");

    let reopened = Db::open(&h.db_path).unwrap();
    let conn = reopened.read().unwrap();
    assert_eq!(soh_core::saved_filters::view_mode(&conn, 1).unwrap(), "poster");
    drop(conn);

    let (status, body) = send(
        &h,
        "POST",
        "/api/library/view",
        Some(json!({"viewMode": "grid"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose a library view: table, poster or banner.");
}
