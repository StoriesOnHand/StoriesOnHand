//! API key management and key-authenticated `/api/v1` access.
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

const SECRET: &str = "api-keys-test-session-secret-0123456789";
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
    std::fs::write(assets.join("index.html"), "<!doctype html><title>Stories</title>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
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
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        conn.execute_batch(soh_core::reading_history::SCHEMA)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "movie",
                "Example Film",
                "tmdb",
                "10",
                json!({
                    "kind": "movie", "title": "Example Film", "provider": "tmdb",
                    "providerId": "10", "ref": "tmdb:movie:10", "certification": "G",
                    "cover": "https://images.example.test/10.jpg", "authors": []
                }).to_string()
            ],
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
}

/// Browser-style signed-in admin request with CSRF + Origin.
fn session_request(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie("csrf-token"));
    if body.is_some() || method == "DELETE" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
            if method == "DELETE" { Body::from("{}") } else { Body::empty() }
        }))
        .unwrap()
}

/// Integration request: no cookie, no CSRF, credential supplied by key.
fn key_request(method: &str, uri: &str, key: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test");
    if let Some(key) = key {
        builder = builder.header("x-api-key", key);
    }
    if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

async fn send(h: &Harness, request: Request<Body>) -> (StatusCode, Value) {
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn api_key_lifecycle_and_v1_access() {
    let h = harness();

    // Creating a key requires an administrator session with CSRF.
    let (status, created) = send(
        &h,
        session_request(&h, "POST", "/api/admin/api-keys", Some(json!({"name": "Nightly sync"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let token = created["token"].as_str().unwrap().to_string();
    let key_id = created["key"]["id"].as_i64().unwrap();
    assert!(token.starts_with("soh_"));
    assert_eq!(created["key"]["scope"], "admin");

    // The list never echoes a token or hash.
    let (status, listed) = send(&h, session_request(&h, "GET", "/api/admin/api-keys", None)).await;
    assert_eq!(status, StatusCode::OK);
    let row = &listed["keys"][0];
    assert_eq!(row["id"], key_id);
    assert!(row.get("token").is_none());
    assert!(row.get("keyHash").is_none());
    assert!(row.get("key_hash").is_none());

    // No credential → 401; wrong credential → 401 and does not fall back.
    let (status, _) = send(&h, key_request("GET", "/api/v1/library", None, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = send(&h, key_request("GET", "/api/v1/library", Some("soh_bogus-token-value-0000000000"), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], "Invalid API key.");

    // Header auth on /api/v1 matches the session route's payload.
    let (session_status, session_library) = send(&h, session_request(&h, "GET", "/api/library", None)).await;
    assert_eq!(session_status, StatusCode::OK);
    let (status, keyed_library) = send(&h, key_request("GET", "/api/v1/library", Some(&token), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(keyed_library, session_library);

    // Query-parameter auth works too.
    let (status, _) = send(
        &h,
        key_request("GET", &format!("/api/v1/library?apikey={token}"), None, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // An admin key can mutate without CSRF/Origin, as long as it sends JSON.
    let (status, created_request) = send(
        &h,
        key_request("POST", "/api/v1/requests", Some(&token), Some(json!({"catalogId": 1}))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created_request}");
    assert_eq!(created_request["id"], 1);

    // Read-only keys: GET succeeds, mutation is refused.
    let (status, read_key) = send(
        &h,
        session_request(&h, "POST", "/api/admin/api-keys", Some(json!({"name": "Dashboards", "scope": "read"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let read_token = read_key["token"].as_str().unwrap().to_string();
    let (status, _) = send(&h, key_request("GET", "/api/v1/requests", Some(&read_token), None)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send(
        &h,
        key_request("POST", "/api/v1/requests", Some(&read_token), Some(json!({"catalogId": 1}))),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["message"], "This API key is read-only.");

    // Rotation invalidates the old token immediately.
    let (status, rotated) = send(
        &h,
        session_request(&h, "POST", &format!("/api/admin/api-keys/{key_id}/rotate"), Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    let new_token = rotated["token"].as_str().unwrap().to_string();
    assert_ne!(new_token, token);
    let (status, _) = send(&h, key_request("GET", "/api/v1/library", Some(&token), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&h, key_request("GET", "/api/v1/library", Some(&new_token), None)).await;
    assert_eq!(status, StatusCode::OK);

    // Revocation ends access; deleting an unknown key is a 404.
    let (status, revoked) = send(
        &h,
        session_request(&h, "DELETE", &format!("/api/admin/api-keys/{key_id}"), Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoked["key"]["revoked"], true);
    let (status, _) = send(&h, key_request("GET", "/api/v1/library", Some(&new_token), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(
        &h,
        session_request(&h, "DELETE", "/api/admin/api-keys/9999", Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A valid key is not an admin bypass for key management: it acts as its
    // owning administrator, so admin routes still answer. A non-admin owner
    // (checked in core tests via is_active_admin) loses access with the role.
    let (status, _) = send(&h, key_request("GET", "/api/admin/api-keys", Some(&read_token), None)).await;
    assert_eq!(status, StatusCode::OK);

    // Session guard is unchanged: mutating session calls still need CSRF.
    let mut missing_csrf = Request::builder()
        .method("POST")
        .uri("/api/admin/api-keys")
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie("csrf-token"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from("{\"name\":\"No CSRF\"}"))
        .unwrap();
    missing_csrf.headers_mut().remove("x-csrf-token");
    let (status, _) = send(&h, missing_csrf).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
