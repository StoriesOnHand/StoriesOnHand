use axum::http::{Request, StatusCode, header};
use axum::{Router, body::Body};
use serde_json::{Map, Value, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "account-test-session-secret-0123456789";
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
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL); CREATE TABLE media_identity(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,user_id INTEGER NOT NULL); CREATE TABLE media_membership(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,display_name TEXT NOT NULL,email TEXT NOT NULL DEFAULT '',active INTEGER NOT NULL DEFAULT 1,server_admin INTEGER NOT NULL DEFAULT 0,last_seen TEXT NOT NULL,PRIMARY KEY(provider,server_id,remote_id)); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL),(2,'alice','Alice',0,1,0,NULL),(3,'alicia','Alicia',0,1,0,NULL); INSERT INTO media_identity VALUES('plex','server','remote',2); INSERT INTO media_membership VALUES('plex','server','remote','Alice Plex','',1,0,'now');")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.path().to_string_lossy(),"initial_setup_required":true,"engine":{"configured":true,"import_mode":"shared-library"},"tmdb_key":"key"})).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: dir,
    }
}
impl Harness {
    fn cookie(&self) -> String {
        let mut s = Map::new();
        s.insert("user_id".into(), json!(1));
        s.insert("owner_session".into(), json!(OWNER_TOKEN));
        s.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&s, now_unix()))
    }
}
async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() {
        b = b
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let response = h
        .app
        .clone()
        .oneshot(
            b.body(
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
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn admin_settings_and_request_members_match_python_shapes() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["testing"], false);
    assert_eq!(body["sharedLibrary"], true);
    assert_eq!(body["engineConfigured"], true);
    let (status, body) = send(&h, "GET", "/api/admin/request-members?q=ali", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"items":[{"id":2,"name":"Alice"},{"id":3,"name":"Alicia"}],"more":false})
    );
}

#[tokio::test]
async fn setup_progress_finish_and_account_signins_are_wired() {
    let h = harness();
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/setup/progress",
        Some(json!({"step":3})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(&h, "GET", "/api/admin/setup", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["step"], 3);
    assert_eq!(body["required"], true);
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/setup/finish",
        Some(json!({"confirm":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    let (status, body) = send(&h, "GET", "/api/account/sign-ins", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"items":[]}));
}
