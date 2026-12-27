use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::Router;
use serde_json::{Map, Value, json};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::Db;
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "integration-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";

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
    std::fs::write(assets.join("app.js"), "console.log('stories');").unwrap();

    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE schema_version(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);
             INSERT INTO schema_version(id,version) VALUES(1,42);",
        )?;
        Ok(())
    })
    .unwrap();

    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "public_url_aliases": ["https://alias.example.test"],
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

fn cookie_for(codec: &SessionCodec, csrf: &str, now: i64) -> String {
    let mut session = Map::new();
    session.insert("user_id".into(), json!(1));
    session.insert("csrf".into(), json!(csrf));
    session.insert("permanent".into(), json!(true));
    format!("{COOKIE_NAME}={}", codec.encode(&session, now))
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, headers, value)
}

fn base(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
}

#[tokio::test]
async fn signed_in_page_routes_use_the_packaged_hub_while_auth_stays_available() {
    let h = harness();
    let hub = h._dir.path().join("assets/hub");
    std::fs::create_dir(&hub).unwrap();
    std::fs::write(hub.join("index.html"), "<!doctype html><div id=\"root\"></div>").unwrap();
    let cookie = cookie_for(&h.codec, "test", now_unix());
    for path in ["/", "/discover", "/library", "/requests", "/wanted", "/calendar", "/settings", "/issues", "/watchlist", "/releases", "/search"] {
        let req = base("GET", path).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        let (status, headers, body) = send(&h.app, req).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(body.as_str().unwrap().contains("id=\"root\""), "{path}: {body}");
    }
    for path in ["/", "/login"] {
        let req = base("GET", path).body(Body::empty()).unwrap();
        let (_, _, body) = send(&h.app, req).await;
        assert!(body.as_str().unwrap().contains("<title>Stories</title>"));
    }
}

#[tokio::test]
async fn health_reports_ok_mode_and_headers() {
    let h = harness();
    let (status, headers, body) = send(&h.app, base("GET", "/health").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["mode"], "isolated-test");
    assert!(body["memory"]["rssMb"].as_f64().is_some());
    assert!(body["memory"]["threads"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["x-frame-options"], "DENY");
    assert_eq!(headers["referrer-policy"], "same-origin");
    assert!(headers["content-security-policy"].to_str().unwrap().contains("default-src 'self'"));
    assert_eq!(headers["strict-transport-security"], "max-age=15552000; includeSubDomains");
    assert_eq!(headers["cache-control"], "no-store");
}

#[tokio::test]
async fn rejects_untrusted_host() {
    let h = harness();
    let request = Request::builder()
        .uri("/health")
        .header(header::HOST, "evil.example")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "The requested page or operation is unavailable.");
}

#[tokio::test]
async fn alias_host_redirects_to_canonical_url() {
    let h = harness();
    let request = Request::builder()
        .uri("/settings?tab=libraries")
        .header(header::HOST, "alias.example.test")
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(
        response.headers()["location"],
        "https://stories.example.test/settings?tab=libraries"
    );
}

#[tokio::test]
async fn serves_index_and_static_assets() {
    let h = harness();
    let (status, headers, _) = send(&h.app, base("GET", "/settings").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-store");
    assert!(headers["content-type"].to_str().unwrap().starts_with("text/html"));

    let (status, headers, _) = send(&h.app, base("GET", "/assets/app.js").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"].to_str().unwrap().contains("javascript"));
}

#[tokio::test]
async fn unknown_api_is_json_404() {
    let h = harness();
    let (status, _, body) = send(&h.app, base("GET", "/api/nope").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "The requested page or operation is unavailable.");
}

#[tokio::test]
async fn unknown_html_navigation_redirects_home() {
    let h = harness();
    let request = base("GET", "/definitely-not-a-page")
        .header(header::ACCEPT, "text/html,application/xhtml+xml")
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["location"], "/");
}

#[tokio::test]
async fn mutation_without_csrf_is_rejected() {
    let h = harness();
    let request = base("POST", "/api/settings")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["message"], "Please refresh Stories on Hand and try again.");
}

#[tokio::test]
async fn mutation_rejects_foreign_origin() {
    let h = harness();
    let cookie = cookie_for(&h.codec, "tok-1", now_unix());
    let request = base("POST", "/api/settings")
        .header(header::COOKIE, cookie)
        .header("x-csrf-token", "tok-1")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let (status, _, _) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mutation_accepts_same_origin_and_valid_csrf() {
    let h = harness();
    let cookie = cookie_for(&h.codec, "tok-1", now_unix());
    let request = base("POST", "/api/settings")
        .header(header::COOKIE, cookie)
        .header("x-csrf-token", "tok-1")
        .header(header::ORIGIN, PUBLIC_URL)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from("{}"))
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    // Guard passes; no route exists yet so the fallback answers 404.
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "The requested page or operation is unavailable.");
}

#[tokio::test]
async fn mutation_requires_json_content_type_and_object_body() {
    let h = harness();
    let cookie = cookie_for(&h.codec, "tok-1", now_unix());
    let request = base("POST", "/api/settings")
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", "tok-1")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("{}"))
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(body["message"], "A JSON request is required.");

    let request = base("POST", "/api/settings")
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", "tok-1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("[1,2,3]"))
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "A JSON object is required.");
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let h = harness();
    let cookie = cookie_for(&h.codec, "tok-1", now_unix());
    let big = format!("{{\"blob\":\"{}\"}}", "a".repeat(70_000));
    let request = base("POST", "/api/settings")
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", "tok-1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(big))
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["message"], "The requested page or operation is unavailable.");
}

#[tokio::test]
async fn invalid_cookie_is_cleared_on_api_calls() {
    let h = harness();
    let request = base("GET", "/api/nope")
        .header(header::COOKIE, format!("{COOKIE_NAME}=garbage"))
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let set_cookie = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
    assert!(set_cookie.starts_with(&format!("{COOKIE_NAME}=;")));
    assert!(set_cookie.contains("Max-Age=0"));
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
}
