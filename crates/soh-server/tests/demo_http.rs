use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use soh_core::Db;
use soh_core::config::Config;
use soh_server::app::{AppState, router};
use tower::ServiceExt;

const SECRET: &str = "demo-integration-test-session-secret";
const PUBLIC_URL: &str = "https://demo.example.test";

struct Harness {
    app: Router,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(
        assets.join("index.html"),
        "<!doctype html><title>Stories</title>",
    )
    .unwrap();

    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        let owner =
            json!({"username":"demo","display_name":"Demo Visitor","password_hash":"demo$only"});
        soh_core::accounts::ensure_schema(conn, &owner)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        soh_core::schema::initialize_full(conn)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        Ok(())
    })
    .unwrap();
    // Demo startup may run more than once over the same data directory.
    soh_server::app::seed_demo_data(&db).unwrap();
    soh_server::app::seed_demo_data(&db).unwrap();

    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username":"demo","display_name":"Demo Visitor","password_hash":"demo$only"},
        "data_dir": dir.path().to_string_lossy(),
        "demo": true,
        "setup_required": false,
    }))
    .unwrap();
    let state = AppState::new(config, db, assets);
    Harness {
        app: router(state),
        _dir: dir,
    }
}

fn request(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "demo.example.test")
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, value)
}

#[tokio::test]
async fn demo_session_is_synthetic_and_read_only() {
    let h = harness();
    let (status, body) = send(
        &h.app,
        request("GET", "/api/session").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["demo"], true);
    assert_eq!(body["setupRequired"], false);
    assert_eq!(body["downloadsEnabled"], false);
    assert_eq!(body["testing"], false);
    assert_eq!(body["user"]["username"], "demo");
    assert_eq!(body["user"]["admin"], false);

    let (status, body) = send(
        &h.app,
        request("POST", "/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"username":"demo","password":"not-a-real-password"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["message"].as_str().unwrap().contains("read-only"));
}

#[tokio::test]
async fn demo_search_uses_only_synthetic_catalog_rows() {
    let h = harness();
    let (status, body) = send(
        &h.app,
        request("GET", "/api/search?q=Demo&kind=movie")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["title"], "Demo Movie");
    assert_eq!(body["items"][0]["provider"], "fixture");
    assert_eq!(body["pending"], false);
}

#[tokio::test]
async fn demo_library_has_coherent_synthetic_sample_rows() {
    let h = harness();
    let (status, body) = send(
        &h.app,
        request("GET", "/api/library").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let anime = items.iter().find(|item| item["kind"] == "anime").unwrap();
    assert_eq!(anime["title"], "Demo Anime");
    // Older demo databases already have catalog rows at 9003 and 9004.
    assert!(!matches!(anime["catalogId"].as_i64(), Some(9003 | 9004)));
    for kind in ["movie", "tv", "anime"] {
        assert_eq!(
            items.iter().filter(|item| item["kind"] == kind).count(),
            1,
            "{body}"
        );
    }
    assert!(
        body["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["title"] == "Demo Movie"))
    );
}

#[tokio::test]
async fn demo_ignores_personal_auth_and_rejects_every_write() {
    let h = harness();
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let (status, _) = send(
            &h.app,
            request(method, "/api/library")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "method {method}");
    }
    let (status, _) = send(
        &h.app,
        request("GET", "/api/search?q=Demo")
            .header("x-api-key", "personal-fixture")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(
        &h.app,
        request("GET", "/api/session")
            .header(header::COOKIE, "soh_session=personal-fixture")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["demo"], true);
    assert_eq!(body["user"]["username"], "demo");
    assert_eq!(body["user"]["admin"], false);
    assert_eq!(body["user"]["capabilities"]["requests.approve"], false);
    let (status, _) = send(
        &h.app,
        request("GET", "/api/admin/settings")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
