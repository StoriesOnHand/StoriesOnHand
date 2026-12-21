use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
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

const SECRET: &str = "misc-test-session-secret-0123456789abcdef";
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
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);CREATE TABLE catalog(id INTEGER PRIMARY KEY,provider TEXT,provider_id TEXT,metadata TEXT,kind TEXT);CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,detached INTEGER);INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        Ok(())
    }).unwrap();
    let snapshot = json!({"license":"MIT","revision":"a".repeat(40),"files":{"docs/json/radarr/quality-profiles/hd.json":{"trash_id":"0123456789abcdef0123456789abcdef","name":"HD","items":[{"name":"HD","allowed":true}],"cutoff":"HD","formatItems":{}}}});
    let config = Config::from_value(json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.path(),"guide_snapshot":snapshot,"engine":{"library_root":dir.path().join("library")}})).unwrap();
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
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("status={status} body={:?}: {error}", String::from_utf8_lossy(&bytes))))
}

#[tokio::test]
async fn guide_catalog_and_preview_are_wired() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/guides", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["revision"], "a".repeat(40));
    assert_eq!(body["profiles"][0]["application"], "radarr");
    assert_eq!(body["profiles"][0]["name"], "HD");
    assert_eq!(body["profiles"][0]["available"], true);
    assert_eq!(body["profiles"][0]["ready"], true);

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/guides/preview",
        Some(json!({"path":"bad","revision":"bad"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("installed official guide snapshot")
    );
}

#[tokio::test]
async fn release_block_and_native_cutover_apply_validate_requests() {
    let h = harness();
    let (status, body) = send(&h, "POST", "/api/admin/releases/block", Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose a recent visible release.");

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/native-reading/8/migration/apply",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Preview the series and confirm its title.");
}
