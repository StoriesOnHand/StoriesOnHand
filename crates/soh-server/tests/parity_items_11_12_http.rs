use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{User, now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "parity-11-12-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    config: Config,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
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
            "outboundProxy": {"url": "", "username": "", "password": ""}
        });
        for (key, value) in overrides.as_object().unwrap() {
            body[key] = value.clone();
        }
        soh_core::admin::save_instance(
            &self.config,
            &User {
                id: 1,
                username: "owner".into(),
                display_name: "Owner".into(),
                is_admin: true,
                can_request: true,
            },
            &body,
        )
        .unwrap();
    }
}

fn harness(extra: Value) -> Harness {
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
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        let film = json!({
            "kind":"movie","title":"Example Film","provider":"tmdb","providerId":"603",
            "ref":"tmdb:movie:603","imdbId":"tt0133093","tmdbId":603,
            "popularity":25.5,"status":"Released","authors":[]
        });
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES('movie','Example Film','tmdb','603',?)",
            [film.to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let mut raw = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    });
    raw.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap());
    let config = Config::from_value(raw).unwrap();
    Harness {
        app: router(AppState::new(config.clone(), db, assets)),
        config,
        codec: SessionCodec::new(SECRET),
        _dir: dir,
    }
}

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    host: &str,
    body: Option<Value>,
    with_cookie: bool,
    peer: Option<SocketAddr>,
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host);
    if with_cookie {
        builder = builder.header(header::COOKIE, h.cookie());
    }
    if body.is_some() || matches!(method, "POST" | "DELETE") {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let mut request = builder
        .body(
            body.map(|v| Body::from(v.to_string()))
                .unwrap_or_else(|| Body::from("{}")),
        )
        .unwrap();
    if let Some(peer) = peer {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value, location)
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    let (status, value, _) = send(h, "GET", uri, "stories.example.test", None, true, None).await;
    (status, value)
}

async fn post(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
    let (status, value, _) = send(
        h,
        "POST",
        uri,
        "stories.example.test",
        Some(body),
        true,
        None,
    )
    .await;
    (status, value)
}

#[tokio::test]
async fn typed_id_search_aliases_resolve_external_ids() {
    let h = harness(json!({}));
    for uri in [
        "/api/search?type=tmdb&id=603",
        "/api/search?tmdbId=603",
        "/api/search?imdbId=tt0133093",
        "/api/search/id?isbn=978-0-441-01359-3",
    ] {
        let (status, body) = get(&h, uri).await;
        if uri.contains("isbn") {
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
        } else {
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["items"][0]["title"], "Example Film", "{uri}");
            let expected = if uri.contains("imdb") { "imdb" } else { "tmdb" };
            assert_eq!(body["provider"], expected, "{uri}");
        }
    }
    let (status, body) = post(&h, "/api/search/id", json!({"imdbId": "tt0133093"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["title"], "Example Film");
    let (status, _) = get(&h, "/api/search?tmdbId=not-a-number").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn collection_auto_add_setting_defaults_off_and_persists() {
    let h = harness(json!({}));
    let (status, body) = get(&h, "/api/admin/collections/auto-add").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"enabled": false}));
    let (status, body) = post(
        &h,
        "/api/admin/collections/auto-add",
        json!({"enabled": "yes"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = post(
        &h,
        "/api/v1/collections/auto-add",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    let (_, body) = get(&h, "/api/v1/collections/auto-add").await;
    assert_eq!(body["enabled"], true);
}

#[tokio::test]
async fn indexer_health_reports_unconfigured_and_reads_prowlarr() {
    let h = harness(json!({}));
    let (status, body) = get(&h, "/api/admin/indexers/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], false);
    assert_eq!(body["items"], json!([]));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 4096];
            while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                }
            }
            let request = String::from_utf8_lossy(&bytes);
            let first = request.lines().next().unwrap_or("");
            let body = if first.starts_with("GET /api/v1/indexer ") {
                json!([
                    {"id":1,"name":"Good","enable":true,"protocol":"usenet"},
                    {"id":2,"name":"Off","enable":false,"protocol":"torrent"},
                    {"id":3,"name":"Flaky","enable":true,"protocol":"torrent"}
                ])
            } else if first.starts_with("GET /api/v1/indexerstatus ") {
                json!([{"indexerId":3,"mostRecentFailure":"timed out","escalationLevel":1}])
            } else {
                json!([{"indexerId":1,"successful":true,"date":"2026-12-22T01:00:00Z"}])
            };
            let text = body.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let h = harness(json!({"indexer_connector": {"url": format!("http://{address}"), "api_key": "fixture"}}));
    let (status, body) = get(&h, "/api/v1/indexers/health").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], true);
    assert_eq!(body["items"].as_array().unwrap().len(), 3, "{body}");
    assert_eq!(body["items"][0]["state"], "ok");
    assert_eq!(body["items"][1]["state"], "disabled");
    assert_eq!(body["items"][2]["state"], "error");
    assert_eq!(body["disabled"], 1);
    assert_eq!(body["failing"], 1);
    server.join().unwrap();
}

#[tokio::test]
async fn url_base_allowed_hosts_and_local_auth_policy_are_enforced() {
    let h = harness(json!({}));
    // Defaults: local-address skip is off, so an unauthenticated browser gets
    // the normal anonymous session response.
    let (status, body, _) = send(
        &h,
        "GET",
        "/api/session",
        "stories.example.test",
        None,
        false,
        Some("127.0.0.1:1234".parse().unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("user").is_none() || body["user"].is_null(), "{body}");

    h.save_instance(json!({"urlBase": "/soh", "allowedHosts": ["alt.example.test"]}));
    let (status, _, location) = send(
        &h,
        "GET",
        "/",
        "stories.example.test",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(location.as_deref(), Some("https://stories.example.test/soh/"));
    let (status, _, _) = send(
        &h,
        "GET",
        "/api/session",
        "stories.example.test",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &h,
        "GET",
        "/soh/api/session",
        "alt.example.test",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &h,
        "GET",
        "/soh/",
        "untrusted.example.test",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    h.save_instance(json!({"localAddressAuth": true}));
    let (status, body, _) = send(
        &h,
        "GET",
        "/api/session",
        "stories.example.test",
        None,
        false,
        Some("127.0.0.1:1234".parse().unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["id"], 1, "{body}");
    // Public clients still do not qualify.
    let (status, body, _) = send(
        &h,
        "GET",
        "/api/session",
        "stories.example.test",
        None,
        false,
        Some("203.0.113.9:1234".parse().unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("user").is_none() || body["user"].is_null(), "{body}");
}
