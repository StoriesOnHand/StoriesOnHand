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

const SECRET: &str = "admin-service-test-session-secret-0123456789";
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
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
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
        "data_dir": dir.path(),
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
    if body.is_some() || matches!(method, "POST" | "DELETE") {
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
                        .unwrap_or_else(|| Body::from("{}")),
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
async fn backup_settings_and_list_crud_round_trip() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/backups", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"], json!([]));
    assert_eq!(body["settings"]["keep"], 7);

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/backups/settings",
        Some(json!({"enabled":true,"intervalHours":12,"keep":3})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["intervalHours"], 12);
    let (_, settings) = send(&h, "GET", "/api/admin/backups/settings", None).await;
    assert_eq!(settings["keep"], 3);

    let (status, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"tmdb","identifier":"123","name":"Favorites","kind":"movie"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().unwrap();
    let (_, listing) = send(&h, "GET", "/api/admin/lists", None).await;
    assert_eq!(listing["items"][0]["name"], "Favorites");
    let (status, removed) = send(&h, "DELETE", &format!("/api/admin/lists/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["ok"], true);
}

#[tokio::test]
async fn external_service_actions_return_typed_transport_errors() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/webpush/test",
        Some(json!({"id":"missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose your own browser subscription.");

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/notification-settings/channels/missing/test",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(body["message"].as_str().unwrap().contains("transport"));

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation",
        Some(json!({"connection":"invalid","source":"en","target":"fr","cues":["Hello"]})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["message"].as_str().unwrap().contains("not configured"));
}

#[tokio::test]
async fn smtp_settings_are_saved_and_redacted() {
    let h = harness();
    let smtp = json!({"host":"smtp.example.test","port":465,"mode":"tls","username":"mailer","password":"secret","from_address":"stories@example.test"});
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/notification-settings/smtp",
        Some(smtp),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["message"], "Email server saved.");
    let (_, described) = send(&h, "GET", "/api/admin/notification-settings", None).await;
    assert_eq!(described["smtp"]["password"], "");
    assert_eq!(described["smtp"]["passwordConfigured"], true);
}
