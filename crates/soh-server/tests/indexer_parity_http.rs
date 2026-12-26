//! End-to-end route tests for indexer sync profiles, app sync, usage limits,
//! privacy-safe analytics, the TVDB change feed surface, Newznab feeds and the
//! read-only Sonarr/Radarr v3 endpoints.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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

const SECRET: &str = "indexer-parity-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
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
             CREATE TABLE catalog(id INTEGER PRIMARY KEY, kind TEXT, provider TEXT, provider_id TEXT, title TEXT, metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY, catalog_id INTEGER, created_at TEXT, edition TEXT, variant TEXT);
             CREATE TABLE request_state(request_id INTEGER PRIMARY KEY, state TEXT);
             CREATE TABLE request_tv_scope(request_id INTEGER PRIMARY KEY, policy TEXT);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY, name TEXT, path TEXT, kind TEXT, routing_tags TEXT DEFAULT '[]');
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY, name TEXT, description TEXT, media_types TEXT);
             CREATE TABLE profile_default(kind TEXT PRIMARY KEY, profile_id INTEGER);
             CREATE TABLE episode_numbering(catalog_id INTEGER, season INTEGER, episode INTEGER);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, request_id INTEGER, catalog_id INTEGER, state TEXT,
               progress REAL DEFAULT 0, message TEXT DEFAULT '', updated TEXT DEFAULT '', selected_release TEXT, detached INTEGER DEFAULT 0);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(7,'movie','tmdb','438631','Dune','{\"tmdbId\":438631,\"year\":2021,\"overview\":\"Spice.\"}');
             INSERT INTO catalog VALUES(8,'tv','tvdb','81189','Breaking Bad','{\"tvdbId\":81189,\"year\":2008}');
             INSERT INTO request VALUES(3,7,'2026-01-02T03:04:05Z','any','standard');
             INSERT INTO request VALUES(4,8,'2026-01-03T03:04:05Z','any','standard');
             INSERT INTO request_state VALUES(3,'available');
             INSERT INTO request_state VALUES(4,'pending');
             INSERT INTO request_tv_scope VALUES(4,'\"all\"');
             INSERT INTO library_folder VALUES(1,'Movies','/media/movies','movie','[]');
             INSERT INTO library_folder VALUES(2,'TV','/media/tv','tv','[\"anime\",\"kids\"]');
             INSERT INTO quality_profile VALUES(1,'HD-1080p','Default','[\"movie\",\"tv\"]');
             INSERT INTO profile_default VALUES('movie',1);
             INSERT INTO episode_numbering VALUES(8,1,1),(8,1,2),(8,2,1);
             INSERT INTO acquisition_job VALUES(9,4,8,'downloading',42.0,'Downloading','2026-01-04T00:00:00Z','{\"title\":\"Breaking.Bad.S01E01\"}',0);",
        )?;
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        soh_core::api_keys::ensure(conn).map_err(soh_core::Error::Invalid)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let raw = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    });
    let config = Config::from_value(raw).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    if body.is_some() || matches!(method, "POST" | "DELETE") {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let request = builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| Body::from("{}")))
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn get_json(h: &Harness, uri: &str) -> (StatusCode, Value) {
    let (status, text) = send(h, "GET", uri, None, &[]).await;
    (status, serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text})))
}

async fn post_json(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
    let (status, text) = send(h, "POST", uri, Some(body), &[]).await;
    (status, serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text})))
}

/// Tiny HTTP mock that answers app-sync requests and records every call.
struct MockApp {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<String>>>,
    indexers: Arc<Mutex<Vec<Value>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockApp {
    fn start() -> MockApp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let indexers = Arc::new(Mutex::new(Vec::<Value>::new()));
        let stop_flag = stop.clone();
        let calls_log = calls.clone();
        let remote = indexers.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut bytes = Vec::new();
                        let mut buffer = [0u8; 4096];
                        while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut buffer) {
                                Ok(0) | Err(_) => break,
                                Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                            }
                        }
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        let first = text.lines().next().unwrap_or("").to_string();
                        calls_log.lock().unwrap().push(first.clone());
                        let (status, body) = if first.starts_with("GET /api/v3/indexer ") {
                            ("200 OK", Value::Array(remote.lock().unwrap().clone()).to_string())
                        } else if first.starts_with("POST /api/v3/indexer ") {
                            let created = json!({"id": 41, "name": "Fixture NZB"});
                            remote.lock().unwrap().push(created.clone());
                            ("201 Created", created.to_string())
                        } else if first.starts_with("PUT /api/v3/indexer/") || first.starts_with("DELETE /api/v3/indexer/") {
                            if first.starts_with("DELETE") {
                                remote.lock().unwrap().clear();
                            }
                            ("200 OK", "{}".to_string())
                        } else {
                            ("404 Not Found", "{}".to_string())
                        };
                        let reply = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(reply.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        MockApp { address, stop, calls, indexers, handle: Some(handle) }
    }
}

impl Drop for MockApp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[tokio::test]
async fn sync_profiles_and_app_sync_routes_work_end_to_end() {
    let h = harness();
    let mock = MockApp::start();

    // Profiles: create, list, validate, delete.
    let (status, body) = post_json(&h, "/api/admin/indexer-profiles", json!({"name": "", "searchEnabled": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = post_json(&h, "/api/admin/indexer-profiles", json!({"name": "Fast", "rssEnabled": true, "searchEnabled": false, "minSeeders": 12})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["name"], json!("Fast"));
    assert_eq!(body["item"]["minSeeders"], json!(12));
    let (status, body) = get_json(&h, "/api/admin/indexer-profiles").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Indexer with a per-indexer proxy, daily limits, seed goal and profile.
    let (status, body) = post_json(&h, "/api/admin/indexers", json!({
        "name": "Fixture NZB", "kind": "newznab", "url": format!("http://{}", mock.address),
        "apiKey": "idx-key", "profile": "Fast", "queryLimit": 5, "grabLimit": 2,
        "seedRatioGoal": 1.5, "seedTimeGoal": 24, "proxy": ""
    })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["queryLimit"], json!(5));
    assert_eq!(body["item"]["grabLimit"], json!(2));
    assert_eq!(body["item"]["seedRatioGoal"], json!(1.5));
    assert_eq!(body["item"]["seedTimeGoal"], json!(24));
    assert_eq!(body["item"]["profile"], json!("Fast"));
    assert_eq!(body["item"]["proxySet"], json!(false));
    let indexer_id = body["item"]["id"].as_i64().unwrap();

    // App: validation, save, write-only key, test, sync add, sync remove.
    let (status, _) = post_json(&h, "/api/admin/indexer-apps", json!({"name": "Radarr", "kind": "radarr", "url": format!("http://{}", mock.address), "apiKey": ""})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "api key required");
    let (status, body) = post_json(&h, "/api/admin/indexer-apps", json!({"name": "Radarr", "kind": "radarr", "url": format!("http://{}", mock.address), "apiKey": "app-secret-key", "syncLevel": "full"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["apiKeySet"], json!(true));
    assert!(!body.to_string().contains("app-secret-key"), "app key must stay write-only: {body}");
    let app_id = body["item"]["id"].as_i64().unwrap();

    let (status, body) = post_json(&h, &format!("/api/admin/indexer-apps/{app_id}/test"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    assert!(mock.calls.lock().unwrap().iter().any(|line| line.starts_with("GET /api/v3/indexer ")));

    let (status, body) = post_json(&h, "/api/admin/indexer-apps/sync", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sync"]["results"][0]["added"], json!(1), "{body}");
    assert_eq!(body["sync"]["results"][0]["status"], json!("ok"));
    assert_eq!(body["sync"]["results"][0]["appKind"], json!("Radarr"));
    assert_eq!(body["runs"].as_array().map(|rows| rows.len()).unwrap_or(0), 1);
    assert!(mock.calls.lock().unwrap().iter().any(|line| line.starts_with("POST /api/v3/indexer ")));
    assert!(!body.to_string().contains("app-secret-key"));

    // Removing the indexer and syncing again deletes SOH-managed remote indexers.
    let (status, _) = send(&h, "DELETE", &format!("/api/admin/indexers/{indexer_id}"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(&h, "/api/admin/indexer-apps/sync", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sync"]["results"][0]["removed"], json!(1), "{body}");
    assert!(mock.calls.lock().unwrap().iter().any(|line| line.starts_with("DELETE /api/v3/indexer/41 ")));

    // Usage surface reads and resets the daily counters.
    let (status, body) = get_json(&h, "/api/admin/indexer-usage").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["usage"], json!([]));
    let (status, _) = send(&h, "DELETE", &format!("/api/admin/indexer-profiles/Fast"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    // Clean up the app row.
    let (status, _) = send(&h, "DELETE", &format!("/api/admin/indexer-apps/{app_id}"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn analytics_and_tvdb_feed_are_opt_in_and_never_echo_keys() {
    let h = harness();
    let (status, body) = get_json(&h, "/api/admin/analytics").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(false));
    assert_eq!(body["totals"], json!({}));

    let (status, body) = post_json(&h, "/api/admin/analytics", json!({"enabled": true})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["analytics"]["enabled"], json!(true));
    let (_, body) = get_json(&h, "/api/admin/analytics").await;
    assert_eq!(body["enabled"], json!(true));
    assert_eq!(body["events"].as_array().unwrap().len(), 10);
    assert!(body.get("users").is_none());
    let (status, body) = send(&h, "DELETE", "/api/admin/analytics", None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = post_json(&h, "/api/admin/analytics", json!({"enabled": false})).await;
    assert_eq!(body["analytics"]["enabled"], json!(false));

    // TVDB feed status starts unconfigured and sync refuses without a key.
    let (status, body) = get_json(&h, "/api/admin/tvdb-feed").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], json!(false));
    assert_eq!(body["feedUrl"], json!("https://api4.thetvdb.com/v4/updates"));
    let (status, body) = post_json(&h, "/api/admin/tvdb-feed/sync", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["message"].as_str().unwrap().contains("TVDB API key"));

    // Saving a key never echoes it; clearing it reports unconfigured again.
    let (status, text) = send(&h, "POST", "/api/admin/tvdb-feed", Some(json!({"apiKey": "tvdb-secret-value"})), &[]).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("tvdb-secret-value"), "key must not echo: {text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["tvdb"]["configured"], json!(true));
    let (status, text) = send(&h, "POST", "/api/admin/tvdb-feed", Some(json!({"apiKey": ""})), &[]).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["tvdb"]["configured"], json!(false));
}

#[tokio::test]
async fn newznab_feeds_require_the_indexer_key_and_serve_caps() {
    let h = harness();
    let mock = MockApp::start();
    let (status, body) = post_json(&h, "/api/admin/indexers", json!({
        "name": "Fixture NZB", "kind": "newznab", "url": format!("http://{}", mock.address), "apiKey": "idx-key"
    })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["item"]["id"].as_i64().unwrap();

    let (status, text) = send(&h, "GET", &format!("/indexers/{id}/api?t=caps&apikey=idx-key"), None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("<caps"), "{text}");
    assert!(text.contains("searching"), "{text}");

    let (status, text) = send(&h, "GET", &format!("/indexers/{id}/api?t=caps&apikey=wrong"), None, &[]).await;
    assert_eq!(status, StatusCode::from_u16(100).unwrap_or(StatusCode::BAD_REQUEST), "{text}");
    assert!(text.contains("Incorrect user credentials"), "{text}");
    let (status, _) = send(&h, "GET", &format!("/indexers/{id}/api?t=caps"), None, &[]).await;
    assert_eq!(status, StatusCode::from_u16(100).unwrap_or(StatusCode::BAD_REQUEST));

    let (status, text) = send(&h, "GET", "/indexers/aggregate/api?t=caps&apikey=idx-key", None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("<caps"), "{text}");
    let (status, _) = send(&h, "GET", "/indexers/aggregate/api?t=caps&apikey=wrong", None, &[]).await;
    assert_eq!(status, StatusCode::from_u16(100).unwrap_or(StatusCode::BAD_REQUEST));
}

#[tokio::test]
async fn arr_v3_endpoints_serve_the_requested_library_to_api_keys() {
    let h = harness();
    let token = {
        let db = Db::open(&h.db_path).unwrap();
        db.write(|conn| {
            let created = soh_core::api_keys::create(conn, 1, &json!({"name": "Radarr", "scope": "read"}))
                .map_err(soh_core::Error::Invalid)?;
            Ok(created["token"].as_str().unwrap().to_string())
        })
        .unwrap()
    };
    let key_header = [("x-api-key", token.as_str())];

    let (status, _) = send(&h, "GET", "/api/v3/system/status", None, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "cookie-only access must not work");

    let (status, text) = send(&h, "GET", "/api/v3/system/status", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let status_body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(status_body["appName"], json!("Stories on Hand"));

    let (status, text) = send(&h, "GET", "/api/v3/movie", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let movies: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(movies.as_array().unwrap().len(), 1);
    assert_eq!(movies[0]["title"], json!("Dune"));
    assert_eq!(movies[0]["tmdbId"], json!(438631));
    assert_eq!(movies[0]["hasFile"], json!(true));
    assert_eq!(movies[0]["qualityProfileId"], json!(1));

    let (status, text) = send(&h, "GET", "/api/v3/series", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let series: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(series.as_array().unwrap().len(), 1);
    assert_eq!(series[0]["title"], json!("Breaking Bad"));
    assert_eq!(series[0]["tvdbId"], json!(81189));
    assert_eq!(series[0]["seasons"].as_array().unwrap().len(), 2);
    assert_eq!(series[0]["id"], json!(4));

    let (status, text) = send(&h, "GET", "/api/v3/episode?seriesId=4&seasonNumber=1", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let episodes: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(episodes.as_array().unwrap().len(), 2, "{episodes}");
    assert_eq!(episodes[0]["seasonNumber"], json!(1));
    assert_eq!(episodes[0]["monitored"], json!(true));

    let (status, text) = send(&h, "GET", "/api/v3/queue", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let queue: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(queue["totalRecords"], json!(1));
    assert_eq!(queue["records"][0]["trackedDownloadState"], json!("downloading"));

    let (status, text) = send(&h, "GET", "/api/v3/importlist/soh?kind=movie", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let list: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(list["items"][0]["tmdbId"], json!(438631));

    let (status, text) = send(&h, "GET", "/api/v3/rootfolder", None, &key_header).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let folders: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(folders.as_array().unwrap().len(), 2);

    // Unknown ids are 404, not empty objects.
    let (status, _) = send(&h, "GET", "/api/v3/movie/999", None, &key_header).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
