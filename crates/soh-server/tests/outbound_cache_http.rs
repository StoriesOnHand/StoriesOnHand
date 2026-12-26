//! HTTP-level proof that the catalog cache, instance transport settings and
//! outbound proxy are wired to real behaviour.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::web_media::MetadataCache;
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "outbound-cache-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

// AppState::new installs process-wide outbound settings, so tests that touch
// them run one at a time and restore the defaults afterwards.
static SERIAL: Mutex<()> = Mutex::new(());

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        soh_core::outbound::reset();
    }
}

fn serial() -> (std::sync::MutexGuard<'static, ()>, Restore) {
    let guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    soh_core::outbound::reset();
    (guard, Restore)
}

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
    fn db(&self) -> Db {
        Db::open(self.dir.path().join("gather.sqlite3")).unwrap()
    }
}

fn harness() -> Harness {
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
             CREATE TABLE account_audit(id INTEGER PRIMARY KEY,event TEXT NOT NULL,created_at TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
        )?;
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        conn.execute_batch(soh_core::reading_history::SCHEMA)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,state TEXT,progress REAL,message TEXT,updated TEXT,detached INTEGER,unit TEXT,client_id TEXT);
             CREATE TABLE IF NOT EXISTS acquisition_transfer_estimate(job_id INTEGER,client_id TEXT,sampled_at INTEGER,seconds INTEGER);
             CREATE TABLE IF NOT EXISTS acquisition_client_observation(job_id INTEGER,client_id TEXT,kind TEXT,first_seen REAL);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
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
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
    }
}

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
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
    let request = builder
        .body(
            body.map(|value| Body::from(value.to_string()))
                .unwrap_or_else(|| Body::from("{}")),
        )
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value)
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    send(h, "GET", uri, None).await
}

fn read_head(stream: &mut std::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).is_ok() {
        data.push(byte[0]);
        if data.len() >= 4 && &data[data.len() - 4..] == b"\r\n\r\n" {
            break;
        }
        if data.len() > 16_384 {
            break;
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

#[tokio::test]
async fn cache_clear_reports_and_removes_real_entries() {
    let (_guard, _restore) = serial();
    let h = harness();
    let db = h.db();
    let now = now_secs() as i64;
    db.write(|conn| {
        let cache = MetadataCache::new(conn).unwrap();
        cache.put("catalog:tmdb:one", &json!({"title":"Arrival"}), now, 600).unwrap();
        cache.put("catalog:tmdb:two", &json!({"title":"Dune"}), now, 600).unwrap();
        Ok(())
    })
    .unwrap();

    let (status, activity) = get(&h, "/api/admin/activity").await;
    assert_eq!(status, StatusCode::OK, "activity: {activity}");
    assert_eq!(activity["cacheEntries"], 2);

    let (status, cleared) = send(&h, "POST", "/api/admin/cache/clear", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "clear: {cleared}");
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared["cleared"], 2);
    assert_eq!(
        cleared["message"],
        "Cleared 2 cached catalog entries. Library files and request history are kept."
    );

    let (_, activity) = get(&h, "/api/admin/activity").await;
    assert_eq!(activity["cacheEntries"], 0);
    let conn = db.read().unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM web_metadata_cache", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    assert!(MetadataCache::new(&conn).unwrap().get("catalog:tmdb:one", now, 600).unwrap().is_none());
    drop(conn);

    // Clearing an already empty cache is truthful and idempotent.
    let (status, empty) = send(&h, "POST", "/api/admin/cache/clear", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["cleared"], 0);
    assert_eq!(
        empty["message"],
        "Cleared 0 cached catalog entries. Library files and request history are kept."
    );
}

#[tokio::test]
async fn cache_clear_stays_administrator_only() {
    let (_guard, _restore) = serial();
    let h = harness();
    let request = Request::builder()
        .method("POST")
        .uri("/api/admin/cache/clear")
        .header(header::HOST, "stories.example.test")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert!(
        matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST
        ),
        "anonymous clear must be refused, got {}",
        response.status()
    );
}

#[tokio::test]
async fn instance_settings_install_transport_as_well_as_persist() {
    let (_guard, _restore) = serial();
    let h = harness();
    let body = json!({
        "cacheSeconds": 120,
        "connectTimeout": 2,
        "readTimeout": 5,
        "outboundProxy": {"url": "http://127.0.0.1:9/", "username": "reader", "password": "secret"}
    });
    let (status, saved) = send(&h, "POST", "/api/admin/instance", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "save: {saved}");
    assert_eq!(saved["settings"]["cacheSeconds"], 120);
    assert_eq!(saved["settings"]["outboundProxy"]["url"], "http://127.0.0.1:9");
    assert_eq!(saved["settings"]["outboundProxy"]["password"], "");
    assert_eq!(saved["settings"]["outboundProxy"]["passwordConfigured"], true);

    // The saved values are live immediately for subsequent outbound requests.
    let outbound = soh_core::outbound::current();
    assert_eq!(outbound.cache_seconds, 120);
    assert_eq!(outbound.connect_timeout, Duration::from_secs(2));
    assert_eq!(outbound.read_timeout, Duration::from_secs(5));
    assert_eq!(outbound.proxy.as_deref(), Some("http://reader:secret@127.0.0.1:9"));

    let (status, fetched) = get(&h, "/api/admin/instance").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["settings"]["readTimeout"], 5);
    assert_eq!(fetched["settings"]["outboundProxy"]["password"], "");

    // A restart reads the same encrypted document back into runtime settings.
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": h.dir.path(),
    }))
    .unwrap();
    let document = soh_core::auth::instance_document(&config);
    let restored = soh_core::outbound::Outbound::from_instance(&document);
    assert_eq!(restored.cache_seconds, 120);
    assert_eq!(restored.read_timeout, Duration::from_secs(5));
    assert_eq!(restored.proxy.as_deref(), Some("http://reader:secret@127.0.0.1:9"));
}

#[tokio::test]
async fn connection_test_uses_the_configured_outbound_proxy() {
    let (_guard, _restore) = serial();
    let h = harness();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let head = read_head(&mut stream);
        // The merged Prowlarr probe reads /api/v1/indexer/categories and needs
        // a JSON array row with a numeric id to treat the connection as live.
        let body = "[{\"id\":1,\"name\":\"Test\"}]";
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        );
        head
    });
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/instance",
        Some(json!({"outboundProxy": {"url": format!("http://127.0.0.1:{proxy_port}"), "username": "", "password": ""}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "save proxy: {saved}");

    let (status, tested) = send(
        &h,
        "POST",
        "/api/admin/connections/prowlarr/test",
        Some(json!({"url": "http://prowlarr.invalid:9696", "credential": "test-key"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "connection test through proxy: {tested}");
    assert_eq!(tested["ok"], true);
    let head = proxy.join().unwrap();
    assert!(
        head.starts_with("GET http://prowlarr.invalid:9696/api/v1/indexer/categories HTTP/1.1"),
        "proxy did not receive the outbound request: {head}"
    );
    assert!(head.contains("X-Api-Key: test-key"), "missing api key header: {head}");
}

#[tokio::test]
async fn connection_test_fails_instead_of_bypassing_a_dead_proxy() {
    let (_guard, _restore) = serial();
    let h = harness();
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = closed.local_addr().unwrap().port();
    drop(closed);
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    upstream.set_nonblocking(true).unwrap();
    let upstream_port = upstream.local_addr().unwrap().port();
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/instance",
        Some(json!({"outboundProxy": {"url": format!("http://127.0.0.1:{dead_port}"), "username": "", "password": ""}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "save dead proxy: {saved}");

    // Even a request aimed at a live local server must fail because the
    // configured proxy is unreachable; it must never go around the proxy.
    let (status, tested) = send(
        &h,
        "POST",
        "/api/admin/connections/prowlarr/test",
        Some(json!({"url": format!("http://127.0.0.1:{upstream_port}"), "credential": "test-key"})),
    )
    .await;
    assert!(
        status.is_client_error() || status.is_server_error(),
        "dead proxy must fail the connection test, got {status} {tested}"
    );
    assert!(
        upstream.accept().is_err(),
        "request bypassed the configured proxy and reached the upstream server"
    );
}
