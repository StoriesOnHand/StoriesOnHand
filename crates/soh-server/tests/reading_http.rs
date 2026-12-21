use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "reading-http-test-session-secret-0123456789";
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
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,
               provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE native_cutover_binding(catalog_id INTEGER PRIMARY KEY,source_key TEXT UNIQUE);
             CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);
             CREATE TABLE media_retirement(ref TEXT PRIMARY KEY);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL,
               kind TEXT NOT NULL,profile_id INTEGER,routing_tags TEXT NOT NULL DEFAULT '[]');
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL),(2,'member','Member',0,1,0,NULL);
             INSERT INTO user_content_policy VALUES(1,'{\"age\":null,\"allowedKinds\":[\"book\",\"comic\",\"manga\",\"manhwa\",\"webtoon\",\"audiobook\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}');
             INSERT INTO catalog VALUES(10,'book','openlibrary','OL10W','Example Book','{\"kind\":\"book\",\"provider\":\"openlibrary\",\"providerId\":\"OL10W\",\"title\":\"Example Book\",\"ref\":\"openlibrary:book:OL10W\"}');
             INSERT INTO library_folder VALUES(20,'Books','/books','book',NULL,'[]');",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path()
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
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
    let response = h
        .app
        .clone()
        .oneshot(
            builder
                .body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(Body::empty),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn reading_shelves_support_crud_and_portable_manifests() {
    let h = harness();
    let (status, shelf) = send(
        &h,
        "POST",
        "/api/reading-shelves",
        Some(json!({"name":"Favorites"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let id = shelf["id"].as_i64().unwrap();

    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/reading-shelves/{id}/titles"),
        Some(json!({"catalogId":10,"enabled":true})),
    )
    .await;
    assert_eq!((status, body), (StatusCode::OK, json!({"ok":true})));
    let (status, body) = send(&h, "GET", &format!("/api/reading-shelves/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["title"], "Example Book");
    let (status, manifest) = send(
        &h,
        "GET",
        &format!("/api/reading-shelves/{id}/export"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manifest["format"], "storiesonhand.reading-shelf.v1");
}

#[tokio::test]
async fn settings_webpush_and_reading_access_routes_are_wired() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/notification-settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["channels"].is_array());
    let (status, body) = send(&h, "GET", "/api/webpush", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["publicKey"].as_str().is_some());
    let (status, body) = send(&h, "GET", "/api/admin/reading-access", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["users"].is_array());
}
