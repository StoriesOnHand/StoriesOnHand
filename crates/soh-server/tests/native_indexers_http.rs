//! In-app Newznab/Torznab indexer management routes (admin surface).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "native-indexers-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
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
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: dir,
    }
}

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
    peer: Option<SocketAddr>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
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
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value)
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    send(h, "GET", uri, None, None).await
}

async fn post(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
    send(h, "POST", uri, Some(body), None).await
}

#[tokio::test]
async fn native_indexers_manage_credentials_categories_and_validation() {
    let h = harness(json!({}));
    let (status, body) = get(&h, "/api/admin/indexers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"], json!([]));
    assert_eq!(body["prowlarrConfigured"], false);
    assert_eq!(body["kinds"], json!(["newznab", "torznab", "cardigann"]));

    for bad in [
        json!({"name":"","kind":"newznab","url":"http://127.0.0.1:9","apiKey":"k"}),
        json!({"name":"Bad kind","kind":"rss","url":"http://127.0.0.1:9","apiKey":"k"}),
        json!({"name":"No key","kind":"newznab","url":"http://127.0.0.1:9"}),
        json!({"name":"Bad priority","kind":"newznab","url":"http://127.0.0.1:9","apiKey":"k","priority":101}),
        json!({"name":"Unknown field","kind":"newznab","url":"http://127.0.0.1:9","apiKey":"k","bogusField":1}),
        json!({"name":"Bad categories","kind":"newznab","url":"http://127.0.0.1:9","apiKey":"k","categories":"2;DROP"}),
    ] {
        let (status, body) = post(&h, "/api/admin/indexers", bad.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    let (status, body) = post(
        &h,
        "/api/admin/indexers",
        json!({
            "name": "Fixture NZB",
            "kind": "newznab",
            "url": "http://127.0.0.1:9",
            "apiKey": "super-secret-indexer-key",
            "categories": "2000,5000",
            "priority": 10
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = &body["item"];
    let id = saved["id"].as_i64().expect("saved indexer id");
    assert_eq!(saved["name"], "Fixture NZB");
    assert_eq!(saved["kind"], "newznab");
    assert_eq!(saved["url"], "http://127.0.0.1:9");
    assert_eq!(saved["categories"], "2000,5000");
    assert_eq!(saved["priority"], 10);
    assert_eq!(saved["apiKeySet"], true);
    assert!(saved.get("apiKey").is_none(), "raw key must not leak: {saved}");
    assert!(saved.get("api_key").is_none(), "raw key must not leak: {saved}");
    assert!(!body.to_string().contains("super-secret-indexer-key"));

    let (status, body) = get(&h, "/api/admin/indexers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["id"], id);
    assert_eq!(body["items"][0]["apiKeySet"], true);
    assert!(!body.to_string().contains("super-secret-indexer-key"));

    // Edit without re-sending the key keeps the stored credential.
    let (status, body) = post(
        &h,
        "/api/admin/indexers",
        json!({"id": id, "name": "Renamed NZB", "kind": "newznab", "url": "http://127.0.0.1:9", "priority": 20}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["name"], "Renamed NZB");
    assert_eq!(body["item"]["priority"], 20);
    assert_eq!(body["item"]["apiKeySet"], true);
    assert_eq!(body["item"]["categories"], "2000,5000");
    assert!(!body.to_string().contains("super-secret-indexer-key"));

    let (status, body) = send(&h, "DELETE", &format!("/api/admin/indexers/{id}"), None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["items"], json!([]));
    let (_, body) = get(&h, "/api/admin/indexers").await;
    assert_eq!(body["items"], json!([]));
    // Deleting an unknown identity is rejected rather than silently succeeding.
    let (status, _) = send(&h, "DELETE", "/api/admin/indexers/9999", None, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn native_indexer_test_route_probes_caps_and_rejects_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..1 {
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
            let request = String::from_utf8_lossy(&bytes).to_string();
            let body = if request.contains("t=caps") && request.contains("apikey=fixture-key") {
                "<?xml version=\"1.0\"?><caps><searching><search available=\"yes\"/></searching><categories><category id=\"2000\" name=\"Movies\"/><category id=\"5000\" name=\"TV\"/><category id=\"7000\" name=\"Books\"/></categories></caps>"
            } else {
                "<error code=\"100\" description=\"Incorrect user credentials\"/>"
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let h = harness(json!({}));
    let (status, body) = post(
        &h,
        "/api/admin/indexers/test",
        json!({"name":"Fixture","kind":"newznab","url":format!("http://{address}"),"apiKey":"fixture-key"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["categories"], 3);
    assert!(body["message"].as_str().unwrap().contains("3 categories"));
    server.join().unwrap();

    // Nothing is listening on this closed port: the test route reports a
    // client-facing failure instead of saving anything.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = closed.local_addr().unwrap();
    drop(closed);
    let (status, body) = post(
        &h,
        "/api/admin/indexers/test",
        json!({"name":"Dead","kind":"torznab","url":format!("http://{dead}"),"apiKey":"fixture-key"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (_, listing) = get(&h, "/api/admin/indexers").await;
    assert_eq!(listing["items"], json!([]), "test must not persist an indexer");
}
