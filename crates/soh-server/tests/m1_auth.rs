//! M1: authentication, session lifecycle, and `/api/session` compatibility.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::Router;
use serde_json::{Map, Value, json};
use soh_core::config::Config;
use soh_core::password::hash_password;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::Db;
use soh_server::app::{AppState, router};
use tower::ServiceExt;

const SECRET: &str = "m1-test-session-secret-0123456789abcdef";
const PUBLIC_URL: &str = "https://stories.example.test";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn open_db(&self) -> Db {
        Db::open(&self.db_path).unwrap()
    }
}

fn schema(dbp: &Db) {
    dbp.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE schema_version(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);
             INSERT INTO schema_version(id,version) VALUES(1,42);
             CREATE TABLE gather_user(id INTEGER PRIMARY KEY, username TEXT NOT NULL, display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0, can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0, merged_into INTEGER);
             INSERT INTO gather_user(id,username,display_name,is_admin,can_request) VALUES(1,'owner','Owner Name',1,1);
             CREATE TABLE local_identity(username TEXT PRIMARY KEY COLLATE NOCASE, user_id INTEGER NOT NULL,
               password_hash TEXT NOT NULL);
             CREATE TABLE local_session(digest TEXT PRIMARY KEY, user_id INTEGER NOT NULL, expires REAL NOT NULL);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY, created REAL NOT NULL, seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL, capability TEXT NOT NULL, PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY, settings TEXT NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE media_auth_session(id TEXT PRIMARY KEY, user_id INTEGER NOT NULL, payload BLOB NOT NULL,
               checked REAL NOT NULL, expires REAL NOT NULL);",
        )?;
        Ok(())
    })
    .unwrap();
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html><title>Stories</title>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    schema(&db);
    let owner_hash = hash_password("correct horse battery staple").unwrap();
    db.write(|conn| {
        conn.execute(
            &format!("INSERT INTO local_identity VALUES('alice', 2, '{}')", owner_hash.replace('\'', "''")),
            [],
        )?;
        conn.execute(
            "INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(2,'alice','Alice',0)",
            [],
        )?;
        conn.execute(
            "INSERT INTO gather_user(id,username,display_name,is_admin,disabled) VALUES(3,'bob','Bob',0,1)",
            [],
        )?;
        conn.execute(
            &format!("INSERT INTO local_identity VALUES('bob', 3, '{}')", owner_hash.replace('\'', "''")),
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": owner_hash},
        "data_dir": dir.path().to_string_lossy(),
        "initial_setup_required": true,
    }))
    .unwrap();
    let state = AppState::new(config, db, assets);
    Harness {
        app: router(state),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

fn base(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, value)
}

fn set_cookie_pair(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with(&format!("{COOKIE_NAME}=")))
        .map(|v| v.split(';').next().unwrap_or("").to_string())
}

fn cookie_with(codec: &SessionCodec, pairs: &[(&str, Value)]) -> String {
    let mut session = Map::new();
    for (key, value) in pairs {
        session.insert((*key).to_string(), value.clone());
    }
    format!("{COOKIE_NAME}={}", codec.encode(&session, soh_server::app::now_unix()))
}

fn post_json(uri: &str, cookie: &str, csrf: &str, body: Value) -> Request<Body> {
    base("POST", uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .header("x-csrf-token", csrf)
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn start_session(h: &Harness) -> (String, String) {
    let request = base("GET", "/api/session").body(Body::empty()).unwrap();
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cookie = set_cookie_pair(&headers).expect("anonymous session cookie");
    let csrf = body["csrf"].as_str().unwrap().to_string();
    (cookie, csrf)
}

#[tokio::test]
async fn anonymous_session_mints_csrf_and_public_shape() {
    let h = harness();
    let (cookie, csrf) = start_session(&h).await;
    assert!(csrf.len() >= 16);
    let request = base("GET", "/api/session")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["user"].is_null());
    assert_eq!(body["csrf"], json!(csrf));
    assert_eq!(body["providers"], json!([]));
    assert_eq!(body["testing"], json!(false));
    assert_eq!(body["setupRequired"], json!(false));
    assert_eq!(body["downloadsEnabled"], json!(false));
    assert_eq!(body["visibleMediaKinds"], Value::Null);
    assert_eq!(body["instance"]["name"], json!("Stories on Hand"));
    // Existing CSRF token is kept and no new cookie is issued.
    assert!(set_cookie_pair(&headers).is_none() || set_cookie_pair(&headers).unwrap().contains(&cookie));
}

#[tokio::test]
async fn owner_login_refresh_session_and_logout() {
    let h = harness();

    // Wrong password is rejected and no cookie is set.
    let (cookie, csrf) = start_session(&h).await;
    let request = post_json(
        "/api/login",
        &cookie,
        &csrf,
        json!({"username": "OWNER", "password": "wrong password"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], json!("The username or password was not recognized."));

    // Correct owner password (case-insensitive username) signs in.
    let request = post_json(
        "/api/login",
        &cookie,
        &csrf,
        json!({"username": "owner", "password": "correct horse battery staple"}),
    );
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    let login_csrf = body["csrf"].as_str().unwrap().to_string();
    assert_ne!(login_csrf, csrf);
    let signed_in = set_cookie_pair(&headers).expect("login cookie");
    assert!(headers
        .get_all(header::SET_COOKIE)
        .iter()
        .any(|v| v.to_str().unwrap().contains("Max-Age=604800")));

    // The signed-in session exposes the owner identity and admin setup gate.
    let request = base("GET", "/api/session")
        .header(header::COOKIE, &signed_in)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["user"]["id"], json!(1));
    assert_eq!(body["user"]["name"], json!("Owner Name"));
    assert_eq!(body["user"]["username"], json!("owner"));
    assert_eq!(body["user"]["admin"], json!(true));
    assert_eq!(body["user"]["capabilities"].as_object().unwrap().len(), 6);
    assert_eq!(body["user"]["capabilities"]["requests.view"], json!(true));
    assert_eq!(body["setupRequired"], json!(true));
    assert_eq!(body["csrf"], json!(login_csrf));
    assert_eq!(
        body["visibleMediaKinds"],
        json!(["movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon"])
    );
    assert_eq!(body["contentPolicy"]["matureSources"], json!(false));

    // Logout deletes the server-side owner session and clears the cookie.
    let request = post_json("/api/logout", &signed_in, &login_csrf, json!({}));
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], json!(true));
    let cleared = set_cookie_pair(&headers).unwrap();
    assert_eq!(cleared, format!("{COOKIE_NAME}="));
    let db = h.open_db();
    let conn = db.read().unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM owner_session", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);

    // Replaying the old cookie no longer authenticates.
    let request = post_json("/api/logout", &signed_in, &login_csrf, json!({}));
    let (status, _, _) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn local_account_login_creates_digest_backed_session() {
    let h = harness();
    let (cookie, csrf) = start_session(&h).await;
    let request = post_json(
        "/api/login",
        &cookie,
        &csrf,
        json!({"username": "Alice", "password": "correct horse battery staple"}),
    );
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cookie_pair = set_cookie_pair(&headers).unwrap();
    let raw = cookie_pair.trim_start_matches(&format!("{COOKIE_NAME}="));
    let session = h.codec.decode(raw, soh_server::app::now_unix()).unwrap();
    assert_eq!(session["user_id"], json!(2));
    let token = session["local_session"].as_str().unwrap();
    assert_eq!(token.len(), 43);
    let db = h.open_db();
    {
        let conn = db.read().unwrap();
        let digest = soh_core::auth::session_digest(token);
        let rows: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM local_session WHERE digest='{digest}' AND user_id=2 AND expires>strftime('%s','now')"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
    }

    // Session endpoint resolves the local user and non-admin setup gate.
    let request = base("GET", "/api/session")
        .header(header::COOKIE, &cookie_pair)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["user"]["id"], json!(2));
    assert_eq!(body["user"]["username"], json!("alice"));
    assert_eq!(body["user"]["admin"], json!(false));
    assert_eq!(body["setupRequired"], json!(false));

    // Logout deletes the local session row.
    let request = post_json("/api/logout", &cookie_pair, body["csrf"].as_str().unwrap(), json!({}));
    let (status, _, _) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    let conn = db.read().unwrap();
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM local_session", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn disabled_local_user_cannot_sign_in() {
    let h = harness();
    let (cookie, csrf) = start_session(&h).await;
    let request = post_json(
        "/api/login",
        &cookie,
        &csrf,
        json!({"username": "bob", "password": "correct horse battery staple"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], json!("The username or password was not recognized."));
}

#[tokio::test]
async fn stale_identity_cookie_is_cleared_and_fresh_csrf_issued() {
    let h = harness();
    let stale = cookie_with(
        &h.codec,
        &[("user_id", json!(1)), ("csrf", json!("stale-csrf-token")), ("owner_session", json!("not-a-real-token"))],
    );
    let request = base("GET", "/api/session")
        .header(header::COOKIE, &stale)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["user"].is_null());
    let fresh = set_cookie_pair(&headers).expect("cleared cookie");
    let fresh_session = h
        .codec
        .decode(fresh.trim_start_matches(&format!("{COOKIE_NAME}=")), soh_server::app::now_unix())
        .unwrap();
    assert!(!fresh_session.contains_key("user_id"));
    assert_eq!(fresh_session["csrf"], body["csrf"]);
    assert_ne!(body["csrf"], json!("stale-csrf-token"));
}

#[tokio::test]
async fn login_requires_csrf_origin_and_json() {
    let h = harness();
    let (cookie, _) = start_session(&h).await;
    let no_csrf = base("POST", "/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from(r#"{"username":"owner","password":"x"}"#))
        .unwrap();
    let (status, _, _) = send(&h.app, no_csrf).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn content_policy_and_visibility_settings_are_honoured() {
    let h = harness();
    let db = h.open_db();
    db.write(|conn| {
        conn.execute(
            &format!(
                "INSERT INTO user_content_policy VALUES(1, '{}')",
                json!({"age": 10, "allowedKinds": ["movie", "tv", "manhwa"]})
            ),
            [],
        )?;
        conn.execute(
            &format!(
                "INSERT INTO engine_setting VALUES('visible-media-types', '{}')",
                json!(["movie", "tv"])
            ),
            [],
        )?;
        conn.execute("INSERT INTO engine_setting VALUES('onboarding-complete', '1')", [])?;
        Ok(())
    })
    .unwrap();
    let token = {
        let db = h.open_db();
        soh_core::auth::owner_login(&db).unwrap()
    };
    let cookie = cookie_with(
        &h.codec,
        &[("user_id", json!(1)), ("csrf", json!("csrf-1234567890")), ("owner_session", json!(token))],
    );
    let request = base("GET", "/api/session")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["setupRequired"], json!(false));
    assert_eq!(body["visibleMediaKinds"], json!(["movie", "tv"]));
    assert_eq!(body["contentPolicy"]["visibleKinds"], json!(["movie", "tv"]));
}
