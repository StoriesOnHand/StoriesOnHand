use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "catalog-admin-test-session-secret";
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
    let library = dir.path().join("library");
    let existing = dir.path().join("existing");
    let downloads = dir.path().join("downloads");
    for path in [&assets, &library, &existing, &downloads] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL,can_request INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,variant TEXT NOT NULL,edition TEXT NOT NULL);
             CREATE TABLE request_approval(request_id INTEGER PRIMARY KEY,state TEXT NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'movie','Arrival','tmdb','329865','{\"kind\":\"movie\",\"title\":\"Arrival\",\"provider\":\"tmdb\",\"providerId\":\"329865\",\"ref\":\"tmdb:movie:329865\",\"certification\":\"PG-13\",\"usRatingChecked\":true}');
             INSERT INTO request VALUES(20,1,10,'standard','any');
             INSERT INTO request_approval VALUES(20,'approved');",
        )?;
        conn.execute_batch(soh_core::community::SCHEMA)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {
            "library_root": library,
            "existing_root": existing,
            "downloads_root": downloads,
            "library_write_roots": [library]
        }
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

async fn request(
    h: &Harness,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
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
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn title_audience_review_round_trips() {
    let h = harness();
    let (status, body) = request(&h, Method::GET, "/api/admin/catalog/10/audience", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["certification"], "PG-13");
    assert_eq!(body["titleMinimumAge"], Value::Null);

    let (status, body) = request(
        &h,
        Method::POST,
        "/api/admin/catalog/10/audience",
        Some(json!({"minimumAge":12,"scope":"title"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);

    let (_, body) = request(&h, Method::GET, "/api/admin/catalog/10/audience", None).await;
    assert_eq!(body["titleMinimumAge"], 12);
}

#[tokio::test]
async fn video_policy_and_managed_requests_are_wired() {
    let h = harness();
    let (status, body) = request(
        &h,
        Method::POST,
        "/api/admin/library/video-policy",
        Some(json!({"replaceUpgrades":true,"hardlinkImports":false,"writeNfo":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["replaceUpgrades"], true);
    assert_eq!(body["writeNfo"], true);

    let (status, body) = request(&h, Method::GET, "/api/admin/library/video-policy", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hardlinkImports"], false);

    let (status, body) = request(
        &h,
        Method::GET,
        "/api/admin/catalog/10/managed-copy-requests",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["requests"][0]["id"], 20);
    assert_eq!(body["requests"][0]["variant"], "standard");
}
