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

/// Profiles, history and organise/rename `/api/v1` aliases must answer with
/// exactly the same status and payload as the session route they alias.
#[tokio::test]
async fn v1_profiles_history_and_organise_aliases_match_the_session_handlers() {
    let h = harness();
    let (status, created) = send(
        &h,
        session_request(&h, "POST", "/api/admin/api-keys", Some(json!({"name": "parity-admin"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let admin = created["token"].as_str().unwrap().to_string();
    let (status, read_key) = send(
        &h,
        session_request(
            &h,
            "POST",
            "/api/admin/api-keys",
            Some(json!({"name": "parity-read", "scope": "read"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read_key}");
    let read = read_key["token"].as_str().unwrap().to_string();

    let cases: Vec<(&str, &str, &str, &str, Value)> = vec![
        ("GET", "/api/v1/profiles", "GET", "/api/admin/profiles", json!({})),
        ("GET", "/api/v1/history", "GET", "/api/admin/activity", json!({})),
        ("GET", "/api/v1/history/999999", "GET", "/api/admin/activity/999999", json!({})),
        ("POST", "/api/v1/profiles/defaults", "POST", "/api/admin/profiles/defaults", json!({})),
        ("POST", "/api/v1/profiles/import", "POST", "/api/admin/profiles/import", json!({})),
        ("POST", "/api/v1/profiles/reading", "POST", "/api/admin/profiles/reading", json!({})),
        ("POST", "/api/v1/profiles/1/video-policy", "POST", "/api/admin/profiles/1/video-policy", json!({})),
        ("POST", "/api/v1/profiles/1/delays", "POST", "/api/admin/profiles/1/delays", json!({})),
        ("POST", "/api/v1/profiles/1/formats", "POST", "/api/admin/profiles/1/formats", json!({})),
        ("POST", "/api/v1/organise/999999/preview", "POST", "/api/admin/catalog/999999/organize-preview", json!({})),
        ("POST", "/api/v1/organise/999999/apply", "POST", "/api/admin/catalog/999999/organize-apply", json!({})),
        ("POST", "/api/v1/rename/999999/preview", "POST", "/api/admin/catalog/999999/organize-preview", json!({})),
        ("POST", "/api/v1/rename/999999/apply", "POST", "/api/admin/catalog/999999/organize-apply", json!({})),
        ("POST", "/api/v1/library/inventory/refresh", "POST", "/api/admin/library/inventory/refresh", json!({})),
        ("POST", "/api/v1/lists/1/sync", "POST", "/api/admin/lists/1/sync", json!({})),
        ("POST", "/api/v1/backups/none.zip/restore", "POST", "/api/admin/backups/none.zip/restore", json!({"confirm": true})),
    ];
    for (v1_method, v1_path, session_method, session_path, body) in &cases {
        let body = body.clone();
        let (session_status, session_body) =
            send(&h, session_request(&h, session_method, session_path, Some(body.clone()))).await;
        assert_ne!(session_status, StatusCode::NOT_FOUND, "{session_path}: session route missing");
        assert_ne!(session_status, StatusCode::METHOD_NOT_ALLOWED, "{session_path}: method missing");

        let (keyed_status, keyed_body) =
            send(&h, key_request(v1_method, v1_path, Some(&admin), Some(body.clone()))).await;
        assert_eq!(keyed_status, session_status, "{v1_path}: status differs from {session_path}: {keyed_body}");
        assert_eq!(keyed_body, session_body, "{v1_path}: payload differs from {session_path}");

        // No key at all → 401 (never a 404, so the alias is really registered).
        let (anon_status, _) = send(&h, key_request(v1_method, v1_path, None, Some(body.clone()))).await;
        assert_eq!(anon_status, StatusCode::UNAUTHORIZED, "{v1_path} without a key");

        // A read-scope key may read but never mutate.
        let (read_status, read_body) =
            send(&h, key_request(v1_method, v1_path, Some(&read), Some(body))).await;
        if *v1_method == "GET" {
            assert_ne!(read_status, StatusCode::FORBIDDEN, "{v1_path} with a read key");
        } else {
            assert_eq!(read_status, StatusCode::FORBIDDEN, "{v1_path} with a read key");
            assert_eq!(read_body["message"], "This API key is read-only.");
        }
    }
}

/// The served OpenAPI document must be the committed one, list every
/// `/api/v1` route registered in `app.rs`, and need no credentials.
#[tokio::test]
async fn openapi_document_lists_every_v1_route_and_is_served_without_a_key() {
    let h = harness();
    let response = h
        .app
        .clone()
        .oneshot(key_request("GET", "/api/v1/openapi.json", None, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(content_type.starts_with("application/json"), "content type was {content_type:?}");
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let served: Value = serde_json::from_slice(&bytes).unwrap();

    let committed: Value = serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap();
    assert_eq!(served, committed, "the served document must equal docs/openapi.json");
    assert_eq!(served["openapi"], "3.1.0");

    // Paths registered in app.rs: the odd tokens of a quote split are string
    // literals, so a literal starting with `/api/v1/` is a route.
    let source = include_str!("../src/app.rs");
    let mut registered: Vec<String> = source
        .split('"')
        .enumerate()
        .filter(|(i, text)| i % 2 == 1 && text.starts_with("/api/v1/"))
        .map(|(_, text)| text.to_string())
        .collect();
    registered.sort();
    registered.dedup();

    let documented: Vec<String> = served["paths"]
        .as_object()
        .expect("paths object")
        .keys()
        .cloned()
        .collect();
    let mut documented_sorted = documented.clone();
    documented_sorted.sort();
    assert_eq!(documented_sorted, registered, "OpenAPI paths must equal the registered /api/v1 routes");

    let methods = ["get", "post", "put", "patch", "delete"];
    let mut operation_ids: Vec<String> = Vec::new();
    for (path, item) in served["paths"].as_object().unwrap() {
        let item = item.as_object().unwrap();
        let operations: Vec<&String> = item.keys().filter(|k| methods.contains(&k.as_str())).collect();
        assert!(!operations.is_empty(), "{path} documents no operation");
        for method in operations {
            let op = &item[method];
            let operation_id = op["operationId"].as_str().unwrap_or_else(|| panic!("{method} {path}: missing operationId"));
            operation_ids.push(operation_id.to_string());
            assert!(op["responses"].as_object().is_some_and(|r| !r.is_empty()), "{method} {path}: no responses");
        }
    }
    let total = operation_ids.len();
    operation_ids.sort();
    operation_ids.dedup();
    assert_eq!(operation_ids.len(), total, "operationId values must be unique");
    assert_eq!(total, 32, "every /api/v1 operation is documented");

    // The document is route metadata only: no credential-shaped fields.
    let text = served.to_string();
    assert!(!text.contains("soh_") || text.contains("soh_…"), "document leaks a token");
    assert!(served["components"]["securitySchemes"]["ApiKeyHeader"].is_object());
    assert!(served["paths"]["/api/v1/openapi.json"]["get"]["security"].is_array());
}
