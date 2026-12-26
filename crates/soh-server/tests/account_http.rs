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
    _dir: Option<tempfile::TempDir>,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness_in(dir.path());
    h._dir = Some(dir);
    h
}

fn harness_in(dir: &std::path::Path) -> Harness {
    let assets = dir.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL); CREATE TABLE media_identity(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,user_id INTEGER NOT NULL); CREATE TABLE media_membership(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,display_name TEXT NOT NULL,email TEXT NOT NULL DEFAULT '',active INTEGER NOT NULL DEFAULT 1,server_admin INTEGER NOT NULL DEFAULT 0,last_seen TEXT NOT NULL,PRIMARY KEY(provider,server_id,remote_id)); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL),(2,'alice','Alice',0,1,0,NULL),(3,'alicia','Alicia',0,1,0,NULL); INSERT INTO media_identity VALUES('plex','server','remote',2); INSERT INTO media_membership VALUES('plex','server','remote','Alice Plex','',1,0,'now');")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.to_string_lossy(),"initial_setup_required":true,"engine":{"configured":true,"import_mode":"shared-library"},"tmdb_key":"key"})).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: None,
    }
}

/// Recreate the router and database handle on an existing data directory,
/// simulating a process restart against persisted state.
fn reopen(dir: &std::path::Path) -> Harness {
    let assets = dir.join("assets");
    let db = Db::open(dir.join("gather.sqlite3")).unwrap();
    let config = Config::from_value(json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.to_string_lossy(),"initial_setup_required":true,"engine":{"configured":true,"import_mode":"shared-library"},"tmdb_key":"key"})).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: None,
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
async fn admin_settings_round_trips_release_delays_and_movie_window() {
    let dir = tempfile::tempdir().unwrap();
    {
        let h = harness_in(dir.path());
        let (status, body) = send(&h, "GET", "/api/admin/settings", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["releaseDelays"], json!({"usenet": 0, "torrent": 0}));
        // Unset: the safety default is the confirmed home release.
        assert_eq!(body["movieWindow"], json!({"window": "home", "country": "US"}));

        let (status, _) = send(
            &h,
            "POST",
            "/api/admin/release-delays",
            Some(json!({"usenet": 30, "torrent": 15})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = send(&h, "GET", "/api/admin/settings", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["releaseDelays"], json!({"usenet": 30, "torrent": 15}));

        // An explicit cinema preference is stored and reported back verbatim.
        let (status, _) = send(
            &h,
            "POST",
            "/api/admin/movie-window",
            Some(json!({"window": "cinema", "country": "us"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = send(&h, "GET", "/api/admin/settings", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["movieWindow"], json!({"window": "cinema", "country": "US"}));
        {
            let conn = rusqlite::Connection::open(dir.path().join("gather.sqlite3")).unwrap();
            let stored: String = conn
                .query_row("SELECT value FROM engine_setting WHERE key='movie-window'", [], |r| r.get(0))
                .expect("movie-window preference row is written");
            assert_eq!(stored, r#"{"window":"cinema","country":"US"}"#);
        }

        // Saving the displayed values back must be idempotent.
        let (status, _) = send(
            &h,
            "POST",
            "/api/admin/release-delays",
            Some(body["releaseDelays"].clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(
            &h,
            "POST",
            "/api/admin/movie-window",
            Some(body["movieWindow"].clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Invalid payloads are rejected with 400 and leave the saved values intact.
        let (status, error) = send(
            &h,
            "POST",
            "/api/admin/release-delays",
            Some(json!({"usenet": -1, "torrent": 15})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error["message"].as_str().unwrap_or_default().is_empty());
        let (status, error) = send(
            &h,
            "POST",
            "/api/admin/movie-window",
            Some(json!({"window": "cinema", "country": "USA"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error["message"].as_str().unwrap_or_default().is_empty());
        let (status, body) = send(&h, "GET", "/api/admin/settings", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["releaseDelays"], json!({"usenet": 30, "torrent": 15}));
        assert_eq!(body["movieWindow"], json!({"window": "cinema", "country": "US"}));
    }

    // Fresh database handle and router on the same data directory: values survive restart.
    let restarted = reopen(dir.path());
    let (status, body) = send(&restarted, "GET", "/api/admin/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["releaseDelays"], json!({"usenet": 30, "torrent": 15}));
    assert_eq!(body["movieWindow"], json!({"window": "cinema", "country": "US"}));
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
