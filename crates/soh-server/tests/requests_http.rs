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

const SECRET: &str = "requests-test-session-secret-0123456789";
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
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);",
        )?;
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        conn.execute_batch(soh_core::reading_history::SCHEMA)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "movie",
                "Example Film",
                "tmdb",
                "10",
                json!({
                    "kind": "movie", "title": "Example Film", "provider": "tmdb",
                    "providerId": "10", "ref": "tmdb:movie:10", "certification": "G",
                    "cover": "https://images.example.test/10.jpg", "authors": []
                }).to_string()
            ],
        )?;
        Ok(())
    }).unwrap();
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
    if body.is_some() || method == "DELETE" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
            if method == "DELETE" {
                Body::from("{}")
            } else {
                Body::empty()
            }
        }))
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
async fn create_list_and_detail_request_match_python_shapes() {
    let h = harness();
    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        body,
        json!({
            "id": 1, "status": "saved", "downloadsEnabled": false,
            "message": "Saved to Stories on Hand. Requests are currently paused."
        })
    );

    let (status, body) = send(&h, "GET", "/api/requests?kind=movie", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["downloadsEnabled"], false);
    assert_eq!(body["collections"], json!([]));
    assert_eq!(body["items"][0]["id"], 1);
    assert_eq!(body["items"][0]["catalogId"], 1);
    assert_eq!(body["items"][0]["title"], "Example Film");
    assert_eq!(body["items"][0]["state"], "saved");
    assert_eq!(body["items"][0]["canDelete"], true);

    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["item"]["id"], 1);
    assert_eq!(body["item"]["catalogId"], 1);
    assert_eq!(body["item"]["cover"], "https://images.example.test/10.jpg");
    assert_eq!(body["downloadsEnabled"], false);
}

#[tokio::test]
async fn cancel_removes_owned_request_and_missing_is_404() {
    let h = harness();
    let (status, _) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = send(&h, "DELETE", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "ok": true,
            "message": "Request removed from Stories on Hand. Library files and active downloads were kept."
        })
    );
    let db = h.db();
    let conn = db.read().unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    drop(conn);

    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Request not found.");
}
