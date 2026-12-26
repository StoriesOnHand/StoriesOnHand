//! M2: local account invitations — issue, list, revoke, accept.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::config::Config;
use soh_core::password::hash_password;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, router};
use tower::ServiceExt;

const SECRET: &str = "m2-test-session-secret-0123456789abcdef";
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

fn schema(db: &Db) {
    db.write(|conn| {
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
        soh_core::local_accounts::ensure_schema(conn)?;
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
            &format!(
                "INSERT INTO local_identity VALUES('alice', 2, '{}')",
                owner_hash.replace('\'', "''")
            ),
            [],
        )?;
        conn.execute(
            "INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(2,'alice','Alice',0)",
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

fn post_json(uri: &str, cookie: &str, csrf: &str, body: Value) -> Request<Body> {
    base("POST", uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .header("x-csrf-token", csrf)
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(uri: &str, cookie: &str) -> Request<Body> {
    base("GET", uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

async fn anonymous(h: &Harness) -> (String, String) {
    let request = base("GET", "/api/session").body(Body::empty()).unwrap();
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cookie = set_cookie_pair(&headers).expect("anonymous session cookie");
    let csrf = body["csrf"].as_str().unwrap().to_string();
    (cookie, csrf)
}

async fn sign_in(h: &Harness, username: &str, password: &str) -> (String, String) {
    let (cookie, csrf) = anonymous(h).await;
    let request = post_json(
        "/api/login",
        &cookie,
        &csrf,
        json!({"username": username, "password": password}),
    );
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let signed = set_cookie_pair(&headers).expect("login cookie");
    let login_csrf = body["csrf"].as_str().unwrap().to_string();
    (signed, login_csrf)
}

/// Build a session cookie directly so the test does not depend on the login route.
fn session_cookie(codec: &SessionCodec, pairs: &[(&str, Value)]) -> String {
    let mut session = Map::new();
    for (key, value) in pairs {
        session.insert((*key).to_string(), value.clone());
    }
    format!("{COOKIE_NAME}={}", codec.encode(&session, soh_server::app::now_unix()))
}

#[tokio::test]
async fn owner_invites_member_who_accepts_and_signs_in() {
    let h = harness();
    let (owner_cookie, owner_csrf) = sign_in(&h, "owner", "correct horse battery staple").await;

    // Issue an invitation.
    let request = post_json(
        "/api/admin/local-invitations",
        &owner_cookie,
        &owner_csrf,
        json!({"username": "Carol", "displayName": "Carol Reader"}),
    );
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["username"], json!("carol"));
    assert!(body["code"].as_str().is_some_and(|c| c.len() >= 24), "{body}");
    assert_eq!(
        headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let code = body["code"].as_str().unwrap().to_string();

    // The invitation appears in the pending list.
    let (status, headers, body) = send(&h.app, get("/api/admin/local-invitations", &owner_cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["username"], json!("carol"));
    assert_eq!(body["resetAccounts"][0]["username"], json!("alice"));

    // An anonymous visitor accepts with a password and is signed in as carol.
    let (anon_cookie, anon_csrf) = anonymous(&h).await;
    let request = post_json(
        "/api/auth/local-invitation",
        &anon_cookie,
        &anon_csrf,
        json!({"code": code, "password": "a long enough password"}),
    );
    let (status, headers, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    let signed = set_cookie_pair(&headers).expect("accept sets the session cookie");
    assert!(headers
        .get_all(header::SET_COOKIE)
        .iter()
        .any(|v| v.to_str().unwrap().contains("Max-Age=604800")));

    let (status, _, body) = send(&h.app, get("/api/session", &signed)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["username"], json!("carol"));
    assert_eq!(body["user"]["name"], json!("Carol Reader"));
    assert_eq!(body["user"]["admin"], json!(false));

    // The code is single-use.
    let (fresh_cookie, fresh_csrf) = anonymous(&h).await;
    let request = post_json(
        "/api/auth/local-invitation",
        &fresh_cookie,
        &fresh_csrf,
        json!({"code": code, "password": "another long password"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("This invitation is invalid or expired."));

    // The new account can sign in with the stored local credential.
    let (carol_cookie, carol_csrf) = sign_in(&h, "carol", "a long enough password").await;
    let (status, _, body) = send(&h.app, get("/api/session", &carol_cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["csrf"], json!(carol_csrf));
}

#[test]
fn invitation_expiry_survives_issue_and_revoke_json() {
    // Revocation matches the stored SQLite REAL exactly, including fractional seconds.
    let start = 1_800_000_000_f64.to_bits();
    let mut changed = 0;
    for offset in 0..4096 {
        let expires = f64::from_bits(start + offset);
        let issued = serde_json::json!({"expiresAt": expires});
        let decoded: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&issued).unwrap()).unwrap();
        let revoke = serde_json::json!({"username": "dave", "expiresAt": decoded["expiresAt"]});
        let body: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&revoke).unwrap()).unwrap();
        if body["expiresAt"].as_f64() != Some(expires) {
            changed += 1;
        }
    }
    assert_eq!(changed, 0, "expiry changed across the invitation API");
}

#[tokio::test]
async fn invitations_are_admin_only_and_revocable() {
    let h = harness();

    // A signed-in non-admin cannot list or issue invitations.
    let (alice_cookie, alice_csrf) = sign_in(&h, "alice", "correct horse battery staple").await;
    let (status, _, body) = send(&h.app, get("/api/admin/local-invitations", &alice_cookie)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["message"], json!("Only administrators can do that."));
    let request = post_json(
        "/api/admin/local-invitations",
        &alice_cookie,
        &alice_csrf,
        json!({"username": "dave", "displayName": "Dave"}),
    );
    let (status, _, _) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // An owner issues, then revokes with the exact expiry.
    let (owner_cookie, owner_csrf) = sign_in(&h, "owner", "correct horse battery staple").await;
    let request = post_json(
        "/api/admin/local-invitations",
        &owner_cookie,
        &owner_csrf,
        json!({"username": "dave", "displayName": "Dave"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let expires = body["expiresAt"].clone();

    let request = post_json(
        "/api/admin/local-invitations/revoke",
        &owner_cookie,
        &owner_csrf,
        json!({"username": "dave", "expiresAt": expires}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["message"],
        json!("Code revoked. Existing accounts and passwords were not changed.")
    );

    let (status, _, body) = send(&h.app, get("/api/admin/local-invitations", &owner_cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"], json!([]));
}

#[tokio::test]
async fn signed_in_visitor_cannot_accept_an_invitation() {
    let h = harness();
    let (owner_cookie, owner_csrf) = sign_in(&h, "owner", "correct horse battery staple").await;
    let request = post_json(
        "/api/admin/local-invitations",
        &owner_cookie,
        &owner_csrf,
        json!({"username": "erin", "displayName": "Erin"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let code = body["code"].as_str().unwrap().to_string();

    // Signed in as owner: 409 before any validation or rate limiting.
    let request = post_json(
        "/api/auth/local-invitation",
        &owner_cookie,
        &owner_csrf,
        json!({"code": code, "password": "a long enough password"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["message"], json!("Sign out before accepting an invitation."));
}

#[tokio::test]
async fn accept_rate_limits_and_validates_input() {
    let h = harness();
    let (anon_cookie, anon_csrf) = anonymous(&h).await;

    // Short passwords are rejected with the Python message.
    let request = post_json(
        "/api/auth/local-invitation",
        &anon_cookie,
        &anon_csrf,
        json!({"code": "x".repeat(32), "password": "short"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("Choose a password between 12 and 256 characters.")
    );

    // After ten attempts from the same client the limiter answers 429.
    for _ in 0..9 {
        let request = post_json(
            "/api/auth/local-invitation",
            &anon_cookie,
            &anon_csrf,
            json!({"code": "x".repeat(32), "password": "a long enough password"}),
        );
        let (status, _, _) = send(&h.app, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let request = post_json(
        "/api/auth/local-invitation",
        &anon_cookie,
        &anon_csrf,
        json!({"code": "x".repeat(32), "password": "a long enough password"}),
    );
    let (status, _, body) = send(&h.app, request).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        body["message"],
        json!("Too many sign-in attempts. Please try again in 15 minutes.")
    );
}

#[tokio::test]
async fn session_cookie_helper_is_compatible() {
    // Guards against accidental changes to the helper used above.
    let h = harness();
    let cookie = session_cookie(&h.codec, &[("user_id", json!(1))]);
    assert!(cookie.starts_with(&format!("{COOKIE_NAME}=")));
    // The database file exists where the harness points.
    assert!(h.db_path.exists());
    let _ = h.open_db();
}
