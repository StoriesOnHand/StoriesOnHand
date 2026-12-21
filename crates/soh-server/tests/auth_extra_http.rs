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

const SECRET: &str = "auth-extra-test-session-secret-0123456789";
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
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE media_identity(provider TEXT,server_id TEXT,remote_id TEXT,user_id INTEGER,PRIMARY KEY(provider,server_id,remote_id)); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "media_providers": {},
        "engine": {"configured": true}
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: dir,
    }
}

impl Harness {
    fn session(&self, admin: bool) -> String {
        let mut session = Map::new();
        session.insert("csrf".into(), json!("csrf-token"));
        if admin {
            session.insert("user_id".into(), json!(1));
            session.insert("owner_session".into(), json!(OWNER_TOKEN));
        }
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
}

async fn post(h: &Harness, uri: &str, body: Value, admin: bool) -> (StatusCode, Value) {
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::HOST, "stories.example.test")
                .header(header::COOKIE, h.session(admin))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, PUBLIC_URL)
                .body(Body::from(body.to_string()))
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
async fn disabled_media_provider_is_rejected_without_network() {
    let h = harness();
    let (status, body) = post(
        &h,
        "/api/auth/media/emby",
        json!({"username":"reader","password":"secret"}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "This sign-in option is unavailable.");
}

#[tokio::test]
async fn seerr_preview_validates_connection_fields_before_network() {
    let h = harness();
    let (status, body) = post(
        &h,
        "/api/admin/migration/seerr/preview",
        json!({"url":"https://old.example"}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Check the old Seerr connection fields.");
}

#[tokio::test]
async fn setup_claim_is_explicitly_unavailable_on_configured_server() {
    let h = harness();
    let (status, body) = post(&h, "/api/setup/claim", json!({}), false).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["message"],
        "This server is not in pre-configuration mode."
    );
}
