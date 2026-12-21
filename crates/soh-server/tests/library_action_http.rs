use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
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

const SECRET: &str = "library-actions-test-session-secret";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

fn harness(inventory_enabled: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL,can_request INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
            CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
            INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL, "session_secret": SECRET,
        "owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir":dir.path(),
        "engine":{"library_root":library,"library_write_roots":[library]},
        "library_inventory":{"enabled":inventory_enabled}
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

async fn send(h: &Harness, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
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
async fn inventory_refresh_is_wired_and_checks_configuration() {
    let enabled = harness(true);
    let (status, body) = send(
        &enabled,
        Method::POST,
        "/api/admin/library/inventory/refresh",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        body,
        json!({"ok":true,"message":"Library matching refresh scheduled."})
    );

    let disabled = harness(false);
    let (status, body) = send(
        &disabled,
        Method::POST,
        "/api/admin/library/inventory/refresh",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Library matching is not enabled in this deployment."
    );
}

#[tokio::test]
async fn mapping_settings_round_trip_through_admin_routes() {
    let h = harness(true);
    let (status, initial) = send(&h, Method::GET, "/api/admin/library/mappings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["configurationNeedsReview"], false);
    assert!(
        initial["approvedRoots"]
            .as_array()
            .is_some_and(|roots| !roots.is_empty())
    );

    let payload = json!({"enabled":false,"pathMappings":{},"readingRoots":[]});
    let (status, saved) = send(
        &h,
        Method::POST,
        "/api/admin/library/mappings",
        Some(payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["enabled"], false);
    assert_eq!(
        saved["message"],
        "Library mappings saved. Existing files are unchanged."
    );
}

#[tokio::test]
async fn folder_profile_routes_validate_preview_and_apply_payloads() {
    let h = harness(true);
    for uri in [
        "/api/admin/folders/profiles/preview",
        "/api/admin/folders/profiles/apply",
    ] {
        let (status, body) = send(&h, Method::POST, uri, Some(json!({}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{body}"
        );
    }
}
