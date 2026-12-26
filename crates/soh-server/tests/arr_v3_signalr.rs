//! Regression tests for the live-event feed analogue that closes the Bazarr
//! library-sync gap (parity row 151): negotiate + WebSocket upgrade + SignalR
//! JSON hub protocol (`/signalr/messages`) and the legacy ASP.NET SignalR 1.5
//! transport (`/signalr`), both authenticated with a read-only `/api/v3` key.
//!
//! The deterministic library-change event is a harmless manual import of a
//! fixture file into a temporary library root; it flips the acquisition job to
//! `available` and the feed must deliver the matching `movie` `updated`
//! resource whose shape equals what `/api/v3/movie/{id}` serves.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::Db;
use soh_server::app::{AppState, now_unix, router};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower::ServiceExt;

const SECRET: &str = "signalr-feed-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    state: std::sync::Arc<AppState>,
    codec: SessionCodec,
    root: std::path::PathBuf,
    downloads: std::path::PathBuf,
    token: String,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let root = dir.path().join("library");
    let downloads = dir.path().join("downloads");
    for path in [&assets, &root, &downloads] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    let token = db
        .write(|conn| {
            soh_core::schema::initialize_full(conn)?;
            conn.execute(
                "INSERT INTO gather_user(id,username,display_name,is_admin,can_request) VALUES(1,'owner','Owner',1,1)",
                [],
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO owner_session(token_hash,created,seen) VALUES(?,?,?)",
                rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
            )?;
            soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
            conn.execute(
                "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(10,'movie','tmdb','10','Example Film','{\"kind\":\"movie\",\"title\":\"Example Film\",\"tmdbId\":10}')",
                [],
            )?;
            conn.execute(
                "INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(20,1,10,'2026-01-01T00:00:00Z')",
                [],
            )?;
            conn.execute(
                "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES(30,20,10,'title','{}','waiting','No release','2026-01-01T00:00:00Z')",
                [],
            )?;
            soh_core::api_keys::ensure(conn).map_err(soh_core::Error::Invalid)?;
            let created = soh_core::api_keys::create(conn, 1, &json!({"name": "Bazarr", "scope": "read"}))
                .map_err(soh_core::Error::Invalid)?;
            Ok(created["token"].as_str().unwrap().to_string())
        })
        .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {
            "library_root": root,
            "existing_root": root,
            "downloads_root": downloads,
            "manual_import_root": downloads,
            "import_mode": "shared-library",
            "library_write_roots": [root]
        }
    }))
    .unwrap();
    let state = AppState::new(config, db, assets);
    let app = router(state.clone());
    Harness {
        app,
        state,
        codec: SessionCodec::new(SECRET),
        root,
        downloads,
        token,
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
    let response = h.app.clone().oneshot(builder.body(payload).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)})),
    )
}

/// Serves the harness router on an ephemeral loopback port for real WebSocket
/// upgrades, returning the bound address. The server task is aborted on drop.
struct LiveServer {
    address: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(h: &Harness) -> LiveServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = h.app.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    LiveServer { address, task }
}

/// Minimal HTTP/1.1 exchange over a fresh connection (no keep-alive).
async fn http_request(address: SocketAddr, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buffer = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        let count = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .expect("HTTP response timed out")
            .unwrap();
        if count == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..count]);
        let text = String::from_utf8_lossy(&buffer);
        if let Some(index) = text.find("\r\n\r\n") {
            let (head, rest) = text.split_at(index + 4);
            let length = head
                .lines()
                .find_map(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            if rest.len() >= length {
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&buffer).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).unwrap_or_default();
    (status, body)
}

async fn ws_connect(address: SocketAddr, path_and_query: &str) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: stories.example.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let count = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .expect("WebSocket upgrade timed out")
            .unwrap();
        assert!(count > 0, "connection closed before upgrade response");
        buffer.extend_from_slice(&chunk[..count]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer).to_ascii_lowercase();
    assert!(text.starts_with("http/1.1 101"), "handshake rejected: {text}");
    assert!(
        text.contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
        "wrong accept header: {text}"
    );
    stream
}

async fn ws_send_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    assert!(payload.len() < 126, "test frame too long");
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut frame = vec![0x81u8, 0x80 | payload.len() as u8];
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]));
    stream.write_all(&frame).await.unwrap();
}

async fn ws_read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut head))
        .await
        .expect("WebSocket frame timed out")
        .unwrap();
    let opcode = head[0] & 0x0f;
    assert_eq!(head[1] & 0x80, 0, "server frames must not be masked");
    let length = match head[1] & 0x7f {
        126 => {
            let mut bytes = [0u8; 2];
            stream.read_exact(&mut bytes).await.unwrap();
            u16::from_be_bytes(bytes) as usize
        }
        127 => {
            let mut bytes = [0u8; 8];
            stream.read_exact(&mut bytes).await.unwrap();
            u64::from_be_bytes(bytes) as usize
        }
        other => other as usize,
    };
    let mut payload = vec![0u8; length];
    if length > 0 {
        stream.read_exact(&mut payload).await.unwrap();
    }
    (opcode, payload)
}

/// Reads SignalR records (0x1e-delimited JSON) until one matches `pick`.
async fn ws_wait_for_record(
    stream: &mut TcpStream,
    pending: &mut String,
    pick: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let value = ws_read_record(stream, pending).await;
        if pick(&value) {
            return value;
        }
    }
}

async fn ws_read_record(stream: &mut TcpStream, pending: &mut String) -> Value {
    loop {
        if let Some(index) = pending.find('\u{1e}') {
            let record: String = pending.drain(..=index).collect();
            let record = record.trim_end_matches('\u{1e}');
            if record.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(record).unwrap_or_else(|error| panic!("{record}: {error}"));
        }
        // Legacy SignalR 1.5 frames are whole JSON messages (no 0x1e separator).
        if !pending.trim().is_empty() {
            if let Ok(value) = serde_json::from_str::<Value>(pending.trim()) {
                pending.clear();
                return value;
            }
        }
        let (opcode, payload) = ws_read_frame(stream).await;
        match opcode {
            0x1 => pending.push_str(&String::from_utf8_lossy(&payload)),
            0x8 => panic!("feed closed the WebSocket"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn signalr_negotiate_requires_an_api_key_and_advertises_websockets() {
    let h = harness();
    let server = serve(&h).await;

    let (status, _) = http_request(
        server.address,
        "POST /signalr/messages/negotiate HTTP/1.1\r\nHost: stories.example.test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401, "negotiate must require an API key");

    let (status, body) = http_request(
        server.address,
        &format!(
            "POST /signalr/messages/negotiate?access_token={} HTTP/1.1\r\nHost: stories.example.test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            h.token
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let negotiate: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(negotiate["negotiateVersion"], json!(1));
    assert!(negotiate["connectionId"].as_str().is_some_and(|value| !value.is_empty()));
    let transports = negotiate["availableTransports"].as_array().unwrap();
    assert_eq!(transports[0]["transport"], json!("WebSockets"));
    assert_eq!(transports[0]["transferFormats"], json!(["Text", "Binary"]));

    // No cookie, no CSRF, no JSON content type: the negotiate POST is part of
    // the read-only handshake for a read-scope key (the guard must not 403/415).
    let (status, body) = http_request(
        server.address,
        &format!(
            "GET /signalr/negotiate?clientProtocol=1.5&connectionData=%5B%7B%22name%22%3A%22%22%7D%5D&apikey={} HTTP/1.1\r\nHost: stories.example.test\r\nConnection: close\r\n\r\n",
            h.token
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let legacy: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(legacy["TryWebSockets"], json!(true));
    assert!(legacy["ConnectionToken"].as_str().is_some_and(|value| !value.is_empty()));
    assert_eq!(legacy["ProtocolVersion"], json!("1.5"));

    let (status, _) = http_request(
        server.address,
        "GET /signalr/negotiate?apikey=not-a-real-key HTTP/1.1\r\nHost: stories.example.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401, "invalid API key must be rejected");

    let (status, _) = http_request(
        server.address,
        "GET /signalr/messages?access_token=not-a-real-key HTTP/1.1\r\nHost: stories.example.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401, "unauthorized WebSocket upgrade must be rejected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signalr_messages_feed_delivers_the_imported_movie_as_a_live_event() {
    let h = harness();
    let server = serve(&h).await;

    let (status, body) = http_request(
        server.address,
        &format!(
            "POST /signalr/messages/negotiate?access_token={} HTTP/1.1\r\nHost: stories.example.test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            h.token
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let negotiate: Value = serde_json::from_str(&body).unwrap();
    let connection_id = negotiate["connectionToken"].as_str().unwrap().to_string();

    let mut client = ws_connect(
        server.address,
        &format!("/signalr/messages?id={connection_id}&access_token={}", h.token),
    )
    .await;
    ws_send_text(&mut client, "{\"protocol\":\"json\",\"version\":1}\u{1e}").await;
    let mut pending = String::new();
    let handshake = ws_read_record(&mut client, &mut pending).await;
    assert_eq!(handshake, json!({}), "expected the empty JSON hub handshake ACK");

    // Feed is read-only: a client invocation gets an error completion and
    // cannot mutate anything.
    ws_send_text(
        &mut client,
        "{\"type\":1,\"invocationId\":\"7\",\"target\":\"DeleteMovie\",\"arguments\":[20]}\u{1e}",
    )
    .await;
    let completion = ws_wait_for_record(&mut client, &mut pending, |value| {
        value.get("type") == Some(&json!(3)) && value.get("invocationId") == Some(&json!("7"))
    })
    .await;
    assert!(
        completion["error"].as_str().is_some_and(|value| value.contains("read-only")),
        "{completion}"
    );
    let db_check = Db::open(h._dir.path().join("gather.sqlite3")).unwrap();
    {
        let conn = db_check.read().unwrap();
        let still_waiting: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=30", [], |row| row.get(0))
            .unwrap();
        assert_eq!(still_waiting, "waiting", "read-only feed must not mutate the library");
    }

    // Harmless deterministic library change: manual import of fixture files.
    std::fs::write(h.downloads.join("Example.Film.mkv"), b"video").unwrap();
    std::fs::write(h.downloads.join("Example.Film.en.srt"), b"captions").unwrap();
    let (status, imported) = send(
        &h,
        Method::POST,
        "/api/admin/manual-import",
        Some(json!({"path": "Example.Film.mkv", "jobId": 30})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["ok"], json!(true));
    assert!(h.root.join("Example Film").join("Example Film.mkv").is_file());

    let event = ws_wait_for_record(&mut client, &mut pending, |value| {
        value.get("type") == Some(&json!(1)) && value.get("target") == Some(&json!("receiveMessage"))
    })
    .await;
    let arguments = event["arguments"].as_array().unwrap();
    assert_eq!(arguments.len(), 1);
    let payload = &arguments[0];
    assert_eq!(payload["name"], json!("movie"), "{payload}");
    assert_eq!(payload["body"]["action"], json!("updated"), "{payload}");
    assert_eq!(payload["body"]["resource"]["id"], json!(20), "{payload}");
    assert_eq!(payload["body"]["resource"]["title"], json!("Example Film"), "{payload}");

    // The live event carries the same resource the REST surface serves.
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/v3/movie/20")
        .header(header::HOST, "stories.example.test")
        .header("x-api-key", h.token.as_str())
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let rest: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(payload["body"]["resource"], rest, "live event resource must match /api/v3/movie/{{id}}");

    // REST still refuses cookie-only access; the feed did not change that.
    let (status, _) = send(&h, Method::GET, "/api/v3/movie/20", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_signalr_feed_delivers_the_imported_movie_as_a_named_event() {
    let h = harness();
    let server = serve(&h).await;

    let (status, body) = http_request(
        server.address,
        &format!(
            "GET /signalr/negotiate?clientProtocol=1.5&connectionData=%5B%7B%22name%22%3A%22%22%7D%5D&apikey={} HTTP/1.1\r\nHost: stories.example.test\r\nConnection: close\r\n\r\n",
            h.token
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let negotiate: Value = serde_json::from_str(&body).unwrap();
    let connection_token = negotiate["ConnectionToken"].as_str().unwrap().to_string();

    let mut client = ws_connect(
        server.address,
        &format!(
            "/signalr/connect?transport=webSockets&connectionToken={connection_token}&connectionData=%5B%7B%22name%22%3A%22%22%7D%5D&clientProtocol=1.5&apikey={}",
            h.token
        ),
    )
    .await;
    let (status, started) = http_request(
        server.address,
        &format!(
            "GET /signalr/start?transport=webSockets&connectionToken={connection_token}&connectionData=%5B%7B%22name%22%3A%22%22%7D%5D&clientProtocol=1.5&apikey={} HTTP/1.1\r\nHost: stories.example.test\r\nConnection: close\r\n\r\n",
            h.token
        ),
    )
    .await;
    assert_eq!(status, 200, "{started}");
    assert_eq!(serde_json::from_str::<Value>(&started).unwrap()["Response"], json!("started"));

    // Legacy clients do not wait for a hub handshake; wait for the server-side
    // subscription so the broadcast lands on this socket.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while h.state.library_events.receiver_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline, "feed never subscribed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    std::fs::write(h.downloads.join("Example.Film.mkv"), b"video").unwrap();
    let (status, imported) = send(
        &h,
        Method::POST,
        "/api/admin/manual-import",
        Some(json!({"path": "Example.Film.mkv", "jobId": 30})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");

    let mut pending = String::new();
    let message = ws_wait_for_record(&mut client, &mut pending, |value| {
        value
            .get("M")
            .and_then(Value::as_array)
            .is_some_and(|messages| !messages.is_empty())
    })
    .await;
    assert_eq!(message["C"], json!(connection_token));
    let hub_message = &message["M"][0];
    assert_eq!(hub_message["H"], json!(""), "Bazarr registers the unnamed hub");
    assert_eq!(hub_message["M"], json!("movie"), "{hub_message}");
    let payload = &hub_message["A"][0];
    assert_eq!(payload["name"], json!("movie"), "{payload}");
    assert_eq!(payload["body"]["action"], json!("updated"), "{payload}");
    assert_eq!(payload["body"]["resource"]["id"], json!(20), "{payload}");
    assert_eq!(payload["body"]["resource"]["title"], json!("Example Film"), "{payload}");

    // A library removal produces the matching `deleted` envelope for the same
    // resource identity (Bazarr clears the title on `action == "deleted"`).
    let db = Db::open(h._dir.path().join("gather.sqlite3")).unwrap();
    let deleted = {
        let conn = db.read().unwrap();
        soh_core::arr_v3::library_event_for_catalog(&conn, 10, "deleted").expect("deleted envelope")
    };
    assert_eq!(deleted["name"], json!("movie"));
    assert_eq!(deleted["body"]["action"], json!("deleted"));
    assert_eq!(deleted["body"]["resource"]["id"], json!(20));

    // Broadcast it through the same hub and confirm a connected client receives
    // the named legacy event for deletions too.
    let delivered = soh_server::arr_v3_signalr::publish_library_event(&h.state, deleted);
    assert_eq!(delivered, 1, "one legacy subscriber should be connected");
    let message = ws_wait_for_record(&mut client, &mut pending, |value| {
        value
            .get("M")
            .and_then(Value::as_array)
            .is_some_and(|messages| messages.first().and_then(|item| item.get("A")).and_then(|args| args.get(0)).and_then(|payload| payload.pointer("/body/action")) == Some(&json!("deleted")))
    })
    .await;
    assert_eq!(message["M"][0]["M"], json!("movie"));
    assert_eq!(message["M"][0]["A"][0]["body"]["resource"]["id"], json!(20));
}
