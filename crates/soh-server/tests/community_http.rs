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

const SECRET: &str = "community-test-session-secret-0123456789";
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
            body.map(|v| Body::from(v.to_string()))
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
async fn watchlist_and_blocklist_routes_match_python_shapes() {
    let h = harness();

    let (status, body) = send(
        &h,
        "POST",
        "/api/catalog/10/watchlist",
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"ok": true, "message": "Saved to your watchlist."})
    );

    let (status, body) = send(&h, "GET", "/api/watchlist?page=1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["page"], 1);
    assert_eq!(body["hasMore"], false);
    assert_eq!(body["items"][0]["catalogId"], 10);
    assert_eq!(body["items"][0]["title"], "Example Film");

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/block",
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    let (status, body) = send(&h, "GET", "/api/admin/blocklist", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["id"], 10);
    assert_eq!(body["items"][0]["title"], "Example Film");

    let (status, body) = send(
        &h,
        "POST",
        "/api/issues",
        Some(json!({"catalogId": 10, "type": "video", "body": "Picture is broken"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["message"],
        "This title is not available to this account."
    );
}

#[tokio::test]
async fn issue_routes_cover_create_list_detail_comment_and_state() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/issues",
        Some(json!({"catalogId": 10, "type": "video", "body": "Picture is broken"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["id"], 1);

    let (status, body) = send(&h, "GET", "/api/issues?state=open&page=1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["title"], "Example Film");
    assert_eq!(body["items"][0]["owner"], "Owner Name");
    assert_eq!(body["types"][0], json!(["video", "Picture / video"]));

    let (status, body) = send(&h, "GET", "/api/issues/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["title"], "Example Film");
    assert_eq!(body["canReply"], true);
    assert_eq!(body["canResolve"], true);
    assert_eq!(body["comments"], json!([]));

    let (status, body) = send(
        &h,
        "POST",
        "/api/issues/1/comments",
        Some(json!({"body": "More detail"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true, "message": "Reply added."}));

    let (status, body) = send(
        &h,
        "POST",
        "/api/issues/1/state",
        Some(json!({"state": "resolved"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true, "message": "Issue updated."}));

    let db = h.db();
    let conn = db.read().unwrap();
    let state: String = conn
        .query_row("SELECT state FROM media_issue WHERE id=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    let comments: i64 = conn
        .query_row(
            "SELECT count(*) FROM issue_comment WHERE issue_id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "resolved");
    assert_eq!(comments, 1);
}
