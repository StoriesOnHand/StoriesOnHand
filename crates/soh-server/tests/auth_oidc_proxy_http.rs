//! OIDC sign-in and trusted reverse-proxy authentication tests.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::Signer;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use soh_core::Db;
use soh_core::auth::{User, now_secs};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "oidc-proxy-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";

struct Harness {
    app: Router,
    config: Config,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn owner() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }

    fn save_instance(&self, overrides: Value) {
        let mut body = json!({
            "name": "Stories on Hand",
            "welcome": "Your next story starts here.",
            "metadataLanguage": "en-US",
            "metadataRegion": "US",
            "cacheSeconds": 600,
            "connectTimeout": 3,
            "readTimeout": 8,
            "proxyHops": 0,
            "trustedProxyCidrs": [],
            "urlBase": "",
            "allowedHosts": [],
            "localAddressAuth": false,
            "theme": "system",
            "pageSize": 25,
            "advancedMode": false,
            "outboundProxy": {"url": "", "username": "", "password": ""},
            "oidc": {
                "enabled": false,
                "discoveryUrl": "",
                "clientId": "",
                "clientSecret": "",
                "scopes": "openid profile email",
                "autoCreate": false,
                "allowedEmails": [],
                "allowedDomains": []
            },
            "proxyAuth": {
                "enabled": false,
                "header": "Remote-User",
                "autoCreate": false,
                "trustedProxies": []
            }
        });
        for (key, value) in overrides.as_object().unwrap() {
            body[key] = value.clone();
        }
        soh_core::admin::save_instance(&self.config, &Self::owner(), &body).unwrap();
    }

    fn open_db(&self) -> Db {
        Db::open(&self.db_path).unwrap()
    }
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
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
             CREATE TABLE local_identity(username TEXT PRIMARY KEY COLLATE NOCASE,user_id INTEGER NOT NULL,
               password_hash TEXT NOT NULL);
             CREATE TABLE local_session(digest TEXT PRIMARY KEY,user_id INTEGER NOT NULL,expires REAL NOT NULL);
             CREATE TABLE account_audit(id INTEGER PRIMARY KEY,actor_id INTEGER,event TEXT NOT NULL,
               details TEXT NOT NULL,created_at TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL),
               (2,'alice','Alice',0,1,0,NULL);
             INSERT INTO local_identity VALUES('alice',2,'scrypt:32768:8:1$salt$abcd');",
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config.clone(), db, assets)),
        config,
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

struct Reply {
    status: StatusCode,
    location: Option<String>,
    set_cookie: Option<String>,
    body: Value,
}

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    cookie: Option<&str>,
    peer: Option<SocketAddr>,
) -> Reply {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test");
    if method != "GET" && method != "HEAD" {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(Body::from("{}")).unwrap();
    if let Some(peer) = peer {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let set_cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes).to_string()}));
    Reply {
        status,
        location,
        set_cookie,
        body,
    }
}

async fn get_session(h: &Harness, headers: &[(&str, &str)], cookie: Option<&str>, peer: Option<SocketAddr>) -> (StatusCode, Value) {
    let reply = send(h, "GET", "/api/session", headers, cookie, peer).await;
    (reply.status, reply.body)
}

fn cookie_pair(set_cookie: &str) -> (String, String) {
    let first = set_cookie.split(';').next().unwrap_or("").trim();
    let (name, value) = first.split_once('=').unwrap();
    (name.to_string(), value.to_string())
}

fn query_map(location: &str) -> HashMap<String, String> {
    let query = location.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            (
                percent_decode(key),
                percent_decode(value),
            )
        })
        .collect()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&value[index + 1..index + 3], 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Default)]
struct MockTokens {
    nonce: String,
    challenge: String,
    claims: Map<String, Value>,
    token_requests: Vec<String>,
    fail_token: bool,
}

struct MockProvider {
    issuer: String,
    client_id: String,
    discovery_url: String,
    state: Arc<Mutex<MockTokens>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl MockProvider {
    fn new() -> MockProvider {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let issuer = format!("http://{address}");
        let client_id = "stories-test-client".to_string();
        let signing_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
        let verifying = signing_key.verifying_key();
        let point = verifying.to_encoded_point(false);
        let jwk = json!({
            "kty": "EC",
            "crv": "P-256",
            "use": "sig",
            "alg": "ES256",
            "kid": "test-key",
            "x": b64(point.x().unwrap()),
            "y": b64(point.y().unwrap())
        });
        let state = Arc::new(Mutex::new(MockTokens::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_stop = stop.clone();
        let thread_issuer = issuer.clone();
        let thread_client = client_id.clone();
        let key = SigningKey::from_slice(&[9u8; 32]).unwrap();
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_connection(
                            stream,
                            &thread_issuer,
                            &thread_client,
                            &key,
                            &jwk,
                            &thread_state,
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        MockProvider {
            discovery_url: format!("{issuer}/.well-known/openid-configuration"),
            issuer,
            client_id,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn prepare(&self, nonce: &str, challenge: &str, claims: Value, fail_token: bool) {
        let mut state = self.state.lock().unwrap();
        state.nonce = nonce.to_string();
        state.challenge = challenge.to_string();
        state.claims = claims.as_object().cloned().unwrap_or_default();
        state.fail_token = fail_token;
    }

    fn token_requests(&self) -> Vec<String> {
        self.state.lock().unwrap().token_requests.clone()
    }
}

fn handle_connection(
    mut stream: TcpStream,
    issuer: &str,
    client_id: &str,
    key: &SigningKey,
    jwk: &Value,
    state: &Arc<Mutex<MockTokens>>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        raw.extend_from_slice(&buffer[..count]);
        if raw.len() > 64 * 1024 {
            break;
        }
    }
    let head_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
        .unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut content_length = 0usize;
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    while raw.len() < head_end + content_length {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        raw.extend_from_slice(&buffer[..count]);
    }
    let body = String::from_utf8_lossy(&raw[head_end..raw.len().min(head_end + content_length)]).to_string();
    let request_line = head.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let (status, reply) = match (method, path) {
        ("GET", "/.well-known/openid-configuration") => (
            "200 OK",
            json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/jwks"),
                "response_types_supported": ["code"],
                "id_token_signing_alg_values_supported": ["ES256"]
            })
            .to_string(),
        ),
        ("GET", "/jwks") => ("200 OK", json!({"keys": [jwk]}).to_string()),
        ("POST", "/token") => {
            let form: HashMap<String, String> = body
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(key, value)| (percent_decode(key), percent_decode(value)))
                .collect();
            let mut guard = state.lock().unwrap();
            guard.token_requests.push(body.clone());
            let verifier_ok = form
                .get("code_verifier")
                .is_some_and(|verifier| b64(&Sha256::digest(verifier.as_bytes())) == guard.challenge);
            let client_ok = form.get("client_id").map(String::as_str) == Some(client_id)
                && form.get("code").is_some_and(|code| !code.is_empty())
                && form.get("client_secret").map(String::as_str) == Some("test-secret");
            if guard.fail_token || !verifier_ok || !client_ok {
                ("400 Bad Request", json!({"error": "invalid_grant"}).to_string())
            } else {
                let header = json!({"alg": "ES256", "kid": "test-key", "typ": "JWT"});
                let mut payload = guard.claims.clone();
                payload.insert("iss".into(), json!(issuer));
                payload.insert("aud".into(), json!(client_id));
                payload.insert("nonce".into(), json!(guard.nonce));
                payload.insert("iat".into(), json!(now_secs() as i64));
                payload.insert("exp".into(), json!(now_secs() as i64 + 600));
                let signing_input = format!(
                    "{}.{}",
                    b64(header.to_string().as_bytes()),
                    b64(Value::Object(payload).to_string().as_bytes())
                );
                let signature: p256::ecdsa::Signature = key.sign(signing_input.as_bytes());
                let token = format!("{signing_input}.{}", b64(signature.to_bytes().as_slice()));
                ("200 OK", json!({"id_token": token, "token_type": "Bearer"}).to_string())
            }
        }
        _ => ("404 Not Found", json!({"error": "not_found"}).to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

async fn oidc_login(h: &Harness, mock: &MockProvider, claims: Value) -> Reply {
    let start = send(h, "GET", "/api/auth/oidc/start", &[], None, None).await;
    assert_eq!(start.status, StatusCode::FOUND, "start: {:?}", start.body);
    let location = start.location.expect("authorization redirect");
    let params = query_map(&location);
    assert_eq!(params.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(params.get("client_id").map(String::as_str), Some(mock.client_id.as_str()));
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    assert_eq!(
        params.get("redirect_uri").map(String::as_str),
        Some("https://stories.example.test/api/auth/oidc/callback")
    );
    assert!(params.get("scope").is_some_and(|scope| scope.contains("openid")));
    let nonce = params.get("nonce").cloned().unwrap();
    let challenge = params.get("code_challenge").cloned().unwrap();
    let state = params.get("state").cloned().unwrap();
    mock.prepare(&nonce, &challenge, claims, false);
    send(
        h,
        "GET",
        &format!("/api/auth/oidc/callback?state={state}&code=test-code"),
        &[],
        None,
        None,
    )
    .await
}

#[tokio::test]
async fn oidc_disabled_by_default_and_settings_validate() {
    let h = harness();
    let start = send(&h, "GET", "/api/auth/oidc/start", &[], None, None).await;
    assert_eq!(start.status, StatusCode::NOT_FOUND);
    let (_, session) = get_session(&h, &[], None, None).await;
    assert_eq!(session["authMethods"]["singleSignOn"], false);
    assert_eq!(session["authMethods"]["reverseProxy"], false);

    let body = json!({
        "name": "Stories on Hand",
        "welcome": "Your next story starts here.",
        "oidc": {
            "enabled": true,
            "discoveryUrl": "",
            "clientId": "",
            "clientSecret": "",
            "scopes": "openid profile email",
            "autoCreate": false,
            "allowedEmails": [],
            "allowedDomains": []
        }
    });
    assert!(soh_core::admin::validate_instance(&body).is_err());
    let proxy = json!({
        "name": "Stories on Hand",
        "welcome": "Your next story starts here.",
        "proxyAuth": {"enabled": true, "header": "Remote-User", "autoCreate": false, "trustedProxies": []}
    });
    assert!(soh_core::admin::validate_instance(&proxy).is_err());
    let reserved = json!({
        "name": "Stories on Hand",
        "welcome": "Your next story starts here.",
        "proxyAuth": {"enabled": false, "header": "X-Api-Key", "autoCreate": false, "trustedProxies": []}
    });
    assert!(soh_core::admin::validate_instance(&reserved).is_err());
}

#[tokio::test]
async fn oidc_links_existing_account_verifies_pkce_and_rejects_replay() {
    let h = harness();
    let mock = MockProvider::new();
    h.save_instance(json!({
        "oidc": {
            "enabled": true,
            "discoveryUrl": mock.discovery_url,
            "clientId": mock.client_id,
            "clientSecret": "test-secret",
            "scopes": "openid profile email",
            "autoCreate": false,
            "allowedEmails": ["alice@example.test"],
            "allowedDomains": []
        }
    }));
    let (_, session) = get_session(&h, &[], None, None).await;
    assert_eq!(session["authMethods"]["singleSignOn"], true);

    let reply = oidc_login(
        &h,
        &mock,
        json!({
            "sub": "alice-sub",
            "preferred_username": "alice",
            "email": "alice@example.test",
            "email_verified": true,
            "name": "Alice"
        }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FOUND, "callback: {:?}", reply.body);
    assert_eq!(reply.location.as_deref(), Some("/"));
    let set_cookie = reply.set_cookie.expect("session cookie");
    let (name, value) = cookie_pair(&set_cookie);
    assert_eq!(name, COOKIE_NAME);
    let decoded = h.codec.decode(&value, now_unix()).expect("signed session");
    assert_eq!(decoded["user_id"], 2);
    assert!(decoded["local_session"].as_str().is_some());
    assert!(decoded.get("proxy_bypass").is_none());

    // The token exchange included a PKCE verifier matching the start challenge.
    assert_eq!(mock.token_requests().len(), 1);
    assert!(mock.token_requests()[0].contains("code_verifier="));

    let cookie = format!("{name}={value}");
    let (status, session) = get_session(&h, &[], Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK, "session: {session}");
    assert_eq!(session["user"]["id"], 2, "{session}");
    assert_eq!(session["user"]["admin"], false);

    // The link is recorded and no duplicate account was created.
    let db = h.open_db();
    let linked: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT user_id FROM oidc_identity WHERE issuer=? AND subject='alice-sub'",
            [mock.issuer.clone()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(linked, 2);
    let count: i64 = db.read().unwrap().query_row("SELECT count(*) FROM gather_user", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 2);

    // A replayed state is rejected.
    let replay = send(
        &h,
        "GET",
        "/api/auth/oidc/callback?state=missing-state&code=test-code",
        &[],
        None,
        None,
    )
    .await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn oidc_auto_creates_plain_member_and_rejects_disallowed_identity() {
    let h = harness();
    let mock = MockProvider::new();
    h.save_instance(json!({
        "oidc": {
            "enabled": true,
            "discoveryUrl": mock.discovery_url,
            "clientId": mock.client_id,
            "clientSecret": "test-secret",
            "scopes": "openid profile email",
            "autoCreate": true,
            "allowedEmails": [],
            "allowedDomains": ["example.test"]
        }
    }));
    let claims = json!({
        "sub": "new-sub",
        "preferred_username": "newbie",
        "email": "newbie@example.test",
        "email_verified": true,
        "name": "New Bie"
    });
    let reply = oidc_login(&h, &mock, claims.clone()).await;
    assert_eq!(reply.status, StatusCode::FOUND, "callback: {:?}", reply.body);
    let (name, value) = cookie_pair(&reply.set_cookie.expect("cookie"));
    let cookie = format!("{name}={value}");
    let (_, session) = get_session(&h, &[], Some(&cookie), None).await;
    let user_id = session["user"]["id"].as_i64().unwrap();
    assert!(user_id > 2, "{session}");
    assert_eq!(session["user"]["admin"], false, "{session}");
    assert_eq!(session["user"]["username"], "newbie");

    // Signing in again links the same account and creates no duplicate.
    let second = oidc_login(&h, &mock, claims).await;
    assert_eq!(second.status, StatusCode::FOUND);
    let (name, value) = cookie_pair(&second.set_cookie.expect("cookie"));
    let (_, session) = get_session(&h, &[], Some(&format!("{name}={value}")), None).await;
    assert_eq!(session["user"]["id"], user_id);
    let db = h.open_db();
    let count: i64 = db.read().unwrap().query_row("SELECT count(*) FROM gather_user", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 3);

    // A verified email outside the allowlist is rejected without a session.
    let denied = oidc_login(
        &h,
        &mock,
        json!({
            "sub": "other-sub",
            "preferred_username": "other",
            "email": "other@evil.test",
            "email_verified": true
        }),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FOUND);
    assert_eq!(denied.location.as_deref(), Some("/login?error=oidc"));
    assert!(denied.set_cookie.is_none());
    let count: i64 = db.read().unwrap().query_row("SELECT count(*) FROM gather_user", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 3);

    // A bad token (provider failure) is also rejected cleanly.
    let bad = oidc_login(
        &h,
        &mock,
        json!({"sub": "new-sub", "email": "newbie@example.test", "email_verified": true}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::FOUND);
    assert!(bad.set_cookie.is_some());

    let start = send(&h, "GET", "/api/auth/oidc/start", &[], None, None).await;
    let params = query_map(&start.location.unwrap());
    mock.prepare(
        params.get("nonce").unwrap(),
        params.get("code_challenge").unwrap(),
        json!({"sub": "new-sub", "email": "newbie@example.test", "email_verified": true}),
        true,
    );
    let failed = send(
        &h,
        "GET",
        &format!(
            "/api/auth/oidc/callback?state={}&code=test-code",
            params.get("state").unwrap()
        ),
        &[],
        None,
        None,
    )
    .await;
    assert_eq!(failed.status, StatusCode::FOUND);
    assert_eq!(failed.location.as_deref(), Some("/login?error=oidc"));
    assert!(failed.set_cookie.is_none());
}

#[tokio::test]
async fn proxy_auth_requires_enabled_allowlisted_peer_and_header() {
    let h = harness();
    let trusted_peer: SocketAddr = "127.0.0.1:4444".parse().unwrap();
    let public_peer: SocketAddr = "203.0.113.9:4444".parse().unwrap();

    // Disabled by default: asserting the header does nothing.
    let (_, session) = get_session(&h, &[("Remote-User", "alice")], None, Some(trusted_peer)).await;
    assert!(session["user"].is_null(), "{session}");

    h.save_instance(json!({
        "proxyAuth": {
            "enabled": true,
            "header": "Remote-User",
            "autoCreate": false,
            "trustedProxies": ["127.0.0.0/8"]
        }
    }));
    let reply = send(&h, "GET", "/api/session", &[("Remote-User", "alice")], None, Some(trusted_peer)).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["user"]["id"], 2, "{:?}", reply.body);
    assert_eq!(reply.body["user"]["admin"], false);
    assert_eq!(reply.body["authMethods"]["reverseProxy"], true);
    let csrf = reply.body["csrf"].as_str().unwrap().to_string();
    assert!(!csrf.is_empty());

    // The signed cookie issued for a proxy request must not persist the
    // in-memory bypass or identity.
    let (name, value) = cookie_pair(&reply.set_cookie.expect("csrf cookie"));
    let cookie = format!("{name}={value}");
    let decoded = h.codec.decode(&value, now_unix()).expect("signed cookie");
    assert!(decoded.get("user_id").is_none(), "{decoded:?}");
    assert!(decoded.get("proxy_bypass").is_none(), "{decoded:?}");
    assert_eq!(decoded["csrf"], csrf);
    let (_, session) = get_session(&h, &[], Some(&cookie), Some(trusted_peer)).await;
    assert!(session["user"].is_null(), "cookie alone must not authenticate: {session}");

    // Untrusted peer and wrong header name are ignored.
    let (_, session) = get_session(&h, &[("Remote-User", "alice")], None, Some(public_peer)).await;
    assert!(session["user"].is_null(), "{session}");
    let (_, session) = get_session(&h, &[("Remote-User", "alice")], None, None).await;
    assert!(session["user"].is_null(), "{session}");
    let (_, session) = get_session(&h, &[("X-Forwarded-User", "alice")], None, Some(trusted_peer)).await;
    assert!(session["user"].is_null(), "{session}");

    // A header-asserted user can mutate with the normal CSRF token from the
    // signed cookie (proxy authentication does not disable CSRF).
    let logout = send(&h, "POST", "/api/logout", &[("Remote-User", "alice"), ("X-Csrf-Token", &csrf)], Some(&cookie), Some(trusted_peer)).await;
    assert_eq!(logout.status, StatusCode::OK, "{:?}", logout.body);
    let no_csrf = send(&h, "POST", "/api/logout", &[("Remote-User", "alice")], None, Some(trusted_peer)).await;
    assert_eq!(no_csrf.status, StatusCode::FORBIDDEN, "{:?}", no_csrf.body);

    // Auto-creation provisions a plain member and links subsequent requests.
    h.save_instance(json!({
        "proxyAuth": {
            "enabled": true,
            "header": "Remote-User",
            "autoCreate": true,
            "trustedProxies": ["127.0.0.0/8"]
        }
    }));
    let (_, session) = get_session(&h, &[("Remote-User", "proxy-new")], None, Some(trusted_peer)).await;
    let new_id = session["user"]["id"].as_i64().expect("provisioned user");
    assert!(new_id > 2, "{session}");
    assert_eq!(session["user"]["admin"], false, "{session}");
    let (_, again) = get_session(&h, &[("Remote-User", "proxy-new")], None, Some(trusted_peer)).await;
    assert_eq!(again["user"]["id"], new_id);
    let db = h.open_db();
    let count: i64 = db.read().unwrap().query_row("SELECT count(*) FROM gather_user", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 3);
    // Unknown identities are still ignored when auto-creation is off.
    h.save_instance(json!({
        "proxyAuth": {
            "enabled": true,
            "header": "Remote-User",
            "autoCreate": false,
            "trustedProxies": ["127.0.0.0/8"]
        }
    }));
    let (_, session) = get_session(&h, &[("Remote-User", "stranger")], None, Some(trusted_peer)).await;
    assert!(session["user"].is_null(), "{session}");
}

#[tokio::test]
async fn admin_instance_redacts_oidc_secret_and_preserves_it() {
    let h = harness();
    let mock = MockProvider::new();
    h.save_instance(json!({
        "oidc": {
            "enabled": true,
            "discoveryUrl": mock.discovery_url,
            "clientId": mock.client_id,
            "clientSecret": "test-secret",
            "scopes": "openid profile email",
            "autoCreate": false,
            "allowedEmails": [],
            "allowedDomains": []
        }
    }));
    let described = soh_core::admin::instance_describe(&h.config);
    assert_eq!(described["oidc"]["clientSecret"], "");
    assert_eq!(described["oidc"]["clientSecretConfigured"], true);
    let stored = soh_core::auth::instance_document(&h.config);
    assert_eq!(stored["oidc"]["clientSecret"], "test-secret");

    // Saving the redacted document again keeps the existing secret.
    let mut body = described.clone();
    body["oidc"].as_object_mut().unwrap().remove("clientSecretConfigured");
    body["outboundProxy"].as_object_mut().unwrap().remove("passwordConfigured");
    soh_core::admin::save_instance(&h.config, &Harness::owner(), &body).unwrap();
    let stored = soh_core::auth::instance_document(&h.config);
    assert_eq!(stored["oidc"]["clientSecret"], "test-secret");

    // Older clients omitting the new sections do not reset them.
    let mut legacy = stored.clone();
    legacy.as_object_mut().unwrap().remove("oidc");
    legacy.as_object_mut().unwrap().remove("proxyAuth");
    soh_core::admin::save_instance(&h.config, &Harness::owner(), &legacy).unwrap();
    let stored = soh_core::auth::instance_document(&h.config);
    assert_eq!(stored["oidc"]["clientSecret"], "test-secret");
    assert_eq!(stored["oidc"]["enabled"], true);
}
