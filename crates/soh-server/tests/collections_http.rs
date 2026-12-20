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

const SECRET: &str = "collections-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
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
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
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
            .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "music", "Example Album", "musicbrainz", "album-1",
                json!({"kind":"music","title":"Example Album","provider":"musicbrainz","providerId":"album-1","ref":"musicbrainz:music:album-1"}).to_string()
            ],
        )?;
        conn.execute_batch(
            "INSERT INTO collection(id,title,expected_count,source_complete) VALUES(1,'Example collection',1,1);
             INSERT INTO collection_request(id,owner_id,source_ref,root_catalog_id,collection_id)
               VALUES(1,1,'hardcover:series:10',1,1);
             INSERT INTO reading_collection_monitor(group_id) VALUES(1);",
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

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let request = builder
        .body(
            body.map(|value| Body::from(value.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn collection_browse_and_request_validation_match_python_shapes() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/catalog/1/collections", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"items": []}));

    let (status, body) = send(
        &h,
        "POST",
        "/api/catalog/1/collections/request",
        Some(json!({"knownOnly": false})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"message": "Choose a collection."}));

    let (status, body) = send(
        &h,
        "POST",
        "/api/collection-requests/1/monitor",
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"ok": true, "message": "Collection monitoring paused. Existing requests are kept."})
    );

    let (status, body) = send(&h, "DELETE", "/api/collection-requests/1", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "ok": true,
            "message": "Collection removed. Existing individual requests, files and client downloads were kept."
        })
    );
}
