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

const SECRET: &str = "notifications-test-session-secret-0123456789";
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
    std::fs::write(
        assets.join("index.html"),
        "<!doctype html><title>Stories</title>",
    )
    .unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,provider TEXT NOT NULL,
               provider_id TEXT NOT NULL,metadata TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'movie','Example Film','tmdb','10',
               '{\"kind\":\"movie\",\"title\":\"Example Film\",\"provider\":\"tmdb\",\"providerId\":\"10\",\"ref\":\"tmdb:movie:10\",\"certification\":\"G\"}');",
        )?;
        conn.execute_batch(soh_core::community::SCHEMA)?;
        conn.execute_batch(soh_core::notifications::SCHEMA)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::notifications::emit(
            conn,
            1,
            "ready",
            "Example Film",
            "Ready in your library.",
            Some(10),
            "ready:10",
        )
        .unwrap();
        soh_core::notifications::emit(
            conn,
            1,
            "issue",
            "Account notice",
            "A reply was added.",
            None,
            "issue:1",
        )
        .unwrap();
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
    let state = AppState::new(config, db, assets);
    Harness {
        app: router(state),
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
    if body.is_some() {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(
            body.map(|value| Body::from(value.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap()
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let response = h
        .app
        .clone()
        .oneshot(request(h, method, uri, body))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn notification_list_matches_python_shape() {
    let h = harness();

    let (status, body) = send(&h, "GET", "/api/notifications?page=1", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["page"], 1);
    assert_eq!(body["hasMore"], false);
    assert_eq!(body["unread"], 2);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert_eq!(body["items"][0]["title"], "Account notice");
    assert_eq!(body["items"][0]["catalogId"], Value::Null);
    assert_eq!(body["items"][0]["isRead"], 0);
    assert_eq!(body["items"][1]["title"], "Example Film");
    assert_eq!(body["items"][1]["catalogId"], 10);
    assert!(body["items"][1].get("catalog_id").is_none());
}

#[tokio::test]
async fn notification_read_marks_one_event() {
    let h = harness();
    let event_id = {
        let db = h.db();
        let conn = db.read().unwrap();
        conn.query_row(
            "SELECT id FROM notification_event WHERE event_key='ready:10'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };

    let (status, body) = send(
        &h,
        "POST",
        "/api/notifications/read",
        Some(json!({"id": event_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true}));

    let (status, body) = send(&h, "GET", "/api/notifications", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["unread"], 1);
    let ready = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == event_id)
        .unwrap();
    assert_eq!(ready["isRead"], 1);
}
