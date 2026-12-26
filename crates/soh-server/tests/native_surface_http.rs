//! HTTP behaviour coverage for native reader, audiobook progress/transfer,
//! migration flows and `/api/v1` aliases.
//!
//! Every fixture is isolated in a temp directory; outbound services are local
//! loopback stubs so the production handler, router, SQLite schema and error
//! mapping run end to end without touching any real server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::book_reader::edition_key;
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::Db;
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "native-surface-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const TOKEN: &str = "owner-native-surface-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    root: std::path::PathBuf,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness_with(extra: Value) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let root = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(root.join("Comics")).unwrap();
    std::fs::create_dir_all(root.join("Books")).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html><title>Stories</title>").unwrap();
    std::fs::write(assets.join("app.js"), "console.log('stories');").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::schema::seed_owner(
            conn,
            &json!({"username": "owner", "display_name": "Owner", "password_hash": "scrypt:32768:8:1$salt$abcd"}),
        )?;
        Ok(())
    })
    .unwrap();
    let mut config = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {"existing_root": root, "library_root": root, "test_library": root}
    });
    if let (Some(dst), Some(src)) = (config.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let config = Config::from_value(config).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        root,
        db_path,
        _dir: dir,
    }
}

fn harness() -> Harness {
    harness_with(json!({}))
}

impl Harness {
    fn cookie(&self) -> String {
        let mut m = Map::new();
        m.insert("user_id".into(), json!(1));
        m.insert("owner_session".into(), json!(TOKEN));
        m.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&m, now_unix()))
    }
    fn request(&self, method: &str, uri: &str, body: Option<Value>, authenticated: bool) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test");
        if authenticated {
            b = b.header(header::COOKIE, self.cookie());
        }
        if authenticated && !matches!(method, "GET" | "HEAD") {
            b = b
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, PUBLIC_URL);
        }
        if let Some(v) = body {
            return b.body(Body::from(v.to_string())).unwrap();
        }
        b.body(Body::empty()).unwrap()
    }
    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send_auth(method, uri, body, true).await
    }
    async fn send_auth(&self, method: &str, uri: &str, body: Option<Value>, authenticated: bool) -> (StatusCode, Value) {
        let response = self.app.clone().oneshot(self.request(method, uri, body, authenticated)).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
    }
    async fn raw(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = self.app.clone().oneshot(self.request("GET", uri, None, true)).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec();
        (status, headers, bytes)
    }
    fn query_one<T: rusqlite::types::FromSql>(&self, sql: &str) -> Option<T> {
        let db = Db::open(&self.db_path).unwrap();
        let conn = db.read().ok()?;
        conn.query_row(sql, [], |r| r.get::<_, T>(0)).ok()
    }
    fn execute(&self, sql: &str) {
        let db = Db::open(&self.db_path).unwrap();
        db.write(|conn| {
            conn.execute_batch(sql)?;
            Ok(())
        })
        .unwrap();
    }
}

/// Spawn a loopback HTTP stub. `handler` receives the raw request head (first
/// line + headers) and returns `(status_line, content_type, body)`.
fn spawn_stub(
    handler: impl Fn(&str, usize) -> (u16, &'static str, String) + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_thread = seen.clone();
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().take(200).enumerate() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => break,
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            loop {
                let n = match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(pos) = text.find("\r\n\r\n") {
                    let head = &text[..pos];
                    if let Some(len) = head.lines().find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    }) {
                        if buf.len() >= pos + 4 + len {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            if let Ok(mut g) = seen_thread.lock() {
                g.push(text.clone());
            }
            let (code, ctype, body) = handler(&text, index);
            let reason = match code {
                200 => "OK",
                201 => "Created",
                202 => "Accepted",
                400 => "Bad Request",
                401 => "Unauthorized",
                403 => "Forbidden",
                404 => "Not Found",
                409 => "Conflict",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let response = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (base, seen)
}

fn write_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let off = out.len() as u32;
        out.extend(b"PK\x03\x04");
        out.extend(20u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend([0; 4]);
        out.extend(0u32.to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(name.as_bytes());
        out.extend(*data);
        central.extend(b"PK\x01\x02");
        central.extend(20u16.to_le_bytes());
        central.extend(20u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend([0; 4]);
        central.extend(0u32.to_le_bytes());
        central.extend((data.len() as u32).to_le_bytes());
        central.extend((data.len() as u32).to_le_bytes());
        central.extend((name.len() as u16).to_le_bytes());
        central.extend([0; 12]);
        central.extend(off.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend(&central);
    out.extend(b"PK\x05\x06");
    out.extend([0; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    std::fs::File::create(path).unwrap().write_all(&out).unwrap();
}

fn seed_owned_file(h: &Harness, catalog_id: i64, kind: &str, title: &str, relative: &str) {
    let metadata = json!({
        "kind": kind,
        "title": title,
        "provider": "openlibrary",
        "providerId": "OL1",
        "ref": "openlibrary:book:OL1"
    });
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(?,?, 'openlibrary','OL1',?,?)",
            rusqlite::params![catalog_id, kind, title, metadata.to_string()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO request(id,owner_id,catalog_id,created_at,variant,edition) VALUES(?1,1,?2,0,'standard','any')",
            rusqlite::params![catalog_id * 10 + 1, catalog_id],
        )?;
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated,detached,imported) VALUES(?1,?2,?3,'title','{}','available','Ready','now',0,?)",
            rusqlite::params![
                catalog_id * 10 + 2,
                catalog_id * 10 + 1,
                catalog_id,
                json!({"root": "library", "files": [relative]}).to_string()
            ],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO job_subscription(request_id,job_id) VALUES(?,?)",
            rusqlite::params![catalog_id * 10 + 1, catalog_id * 10 + 2],
        )?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn comic_reader_routes_serve_pages_and_reject_bad_requests() {
    let h = harness();
    write_zip(
        &h.root.join("Comics/Fixture.cbz"),
        &[
            ("2.jpg", b"JPEG-TWO"),
            ("10.png", b"PNG-TEN"),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ],
    );
    seed_owned_file(&h, 10, "comic", "Fixture Comic", "Comics/Fixture.cbz");
    let edition = edition_key(&h.root.join("Comics/Fixture.cbz")).unwrap();

    let (status, body) = h.send("GET", "/api/catalog/10/readers", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["title"], "Fixture Comic");
    assert_eq!(body["comics"].as_array().unwrap().len(), 1);
    assert_eq!(body["comics"][0]["edition"], json!(edition));
    assert_eq!(body["books"], json!([]));

    let (status, body) = h
        .send("GET", &format!("/api/catalog/10/comic/{edition}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["title"], "Fixture Comic");
    assert_eq!(body["pages"], 2);

    let (status, headers, bytes) = h.raw(&format!("/api/catalog/10/comic/{edition}/page/0")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    // The global security middleware rewrites Cache-Control to no-store for
    // every dynamic response, overriding the handler's private cache hint.
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(bytes, b"JPEG-TWO");

    let (status, headers, bytes) = h.raw(&format!("/api/catalog/10/comic/{edition}/page/1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(bytes, b"PNG-TEN");

    // Failure paths: page out of range, unowned edition, missing title, anonymous.
    let (status, body) = h
        .send("GET", &format!("/api/catalog/10/comic/{edition}/page/2"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Comic page not found.");

    let zero = "0".repeat(64);
    let (status, body) = h.send("GET", &format!("/api/catalog/10/comic/{zero}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Reading file not found.");

    let (status, _) = h
        .send("GET", &format!("/api/catalog/999/comic/{edition}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = h
        .send_auth("GET", &format!("/api/catalog/10/comic/{edition}"), None, false)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Repeated reads are stable and the archive is unchanged.
    let (status, body) = h
        .send("GET", &format!("/api/catalog/10/comic/{edition}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pages"], 2);
}

fn abs_stub() -> (String, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_thread = calls.clone();
    spawn_stub(move |head, _| {
        let n = calls_thread.fetch_add(1, Ordering::SeqCst);
        let (position, last_update) = match n {
            0 => (120.5, 1_700_000_000),
            1 => (150.0, 1_700_000_001),
            _ => (140.0, 1_699_999_999),
        };
        let body = json!({
            "id": "item-1",
            "libraryId": "lib-1",
            "userMediaProgress": {
                "libraryItemId": "item-1",
                "episodeId": null,
                "currentTime": position,
                "duration": 600.0,
                "isFinished": false,
                "lastUpdate": last_update
            }
        })
        .to_string();
        if head.contains("/api/items/item-1") {
            (200, "application/json", body)
        } else {
            (404, "application/json", json!({"message": "not found"}).to_string())
        }
    })
}

fn configure_abs(h: &Harness, base: &str, server_key: &str) {
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO engine_setting VALUES('audiobookshelf-service',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [json!({"url": base, "api_key": server_key}).to_string()],
        )?;
        conn.execute(
            "INSERT INTO inventory_item VALUES('audiobookshelf','item-1',?) ON CONFLICT(source,identity) DO UPDATE SET payload=excluded.payload",
            [json!({"reader": {"libraryId": "lib-1"}, "title": "Fixture Audio"}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn audiobook_progress_post_imports_persists_and_rejects_stale_or_invalid() {
    let (base, seen) = abs_stub();
    let h = harness();
    configure_abs(&h, &base, "server-api-key-123456");

    // Before configuration the same route must fail closed with 409.
    let bare = harness();
    let (status, body) = bare
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/item-1/progress",
            Some(json!({"key": "user-listening-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["message"], "Configure Audiobookshelf before importing progress.");

    // Value path: POST imports a listening position using the caller's own key.
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/item-1/progress",
            Some(json!({"key": "user-listening-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["progress"]["position"], 120.5);
    assert_eq!(body["progress"]["duration"], 600.0);
    assert_eq!(body["progress"]["finished"], false);
    assert_eq!(body["progress"]["updated"], 1_700_000_000i64);
    let requests = seen.lock().map(|g| g.clone()).unwrap_or_default();
    assert!(requests[0].starts_with("GET /api/items/item-1?"), "{}", requests[0]);
    let lower = requests[0].to_ascii_lowercase();
    assert!(lower.contains("expanded=1"));
    assert!(lower.contains("key=user-listening-key-123456"));
    assert!(lower.contains("authorization: bearer server-api-key"));

    // Persistence: the snapshot is written for the caller.
    assert_eq!(
        h.query_one::<f64>("SELECT position FROM audiobook_progress_snapshot WHERE user_id=1 AND item_id='item-1'"),
        Some(120.5)
    );

    // Recovery: a newer position replaces the snapshot.
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/item-1/progress",
            Some(json!({"key": "user-listening-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["progress"]["position"], 150.0);
    assert_eq!(
        h.query_one::<f64>("SELECT position FROM audiobook_progress_snapshot WHERE user_id=1 AND item_id='item-1'"),
        Some(150.0)
    );

    // A stale server answer (older lastUpdate) never rolls the snapshot back.
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/item-1/progress",
            Some(json!({"key": "user-listening-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["progress"]["position"], 140.0);
    assert_eq!(
        h.query_one::<f64>("SELECT position FROM audiobook_progress_snapshot WHERE user_id=1 AND item_id='item-1'"),
        Some(150.0)
    );

    // Failure paths: missing/duplicate key, unknown recording, bad identifier.
    let (status, body) = h
        .send("POST", "/api/catalog/10/audiobookshelf/item-1/progress", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("Enter an Audiobookshelf key"));

    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/item-1/progress",
            Some(json!({"key": "server-api-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Use your own listening key, not the configured server key."
    );

    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/unknown-item/progress",
            Some(json!({"key": "user-listening-key-123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("Sync an enabled Audiobookshelf library"));
}

const E1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const E2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const E9: &str = "9999999999999999999999999999999999999999999999999999999999999999";

#[tokio::test]
async fn audiobook_native_transfer_persists_progress_and_guards_existing_positions() {
    let h = harness();
    seed_owned_file(&h, 10, "audiobook", "Fixture Audio", "Books/example.pdf");
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/fixture/progress/native-transfer",
            Some(json!({
                "editions": [E1, E2],
                "durations": [100.0, 200.0],
                "position": 150.0,
                "duration": 300.0,
                "finished": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["message"], "Listening position saved to the Stories on Hand player.");

    // Persistence: first part is complete, second keeps the remaining offset.
    assert_eq!(
        h.query_one::<i64>("SELECT finished FROM native_audio_position WHERE owner_id=1 AND catalog_id=10 AND edition='1111111111111111111111111111111111111111111111111111111111111111'"),
        Some(1)
    );
    assert_eq!(
        h.query_one::<f64>("SELECT position FROM native_audio_position WHERE owner_id=1 AND catalog_id=10 AND edition='2222222222222222222222222222222222222222222222222222222222222222'"),
        Some(50.0)
    );
    assert_eq!(
        h.query_one::<i64>("SELECT finished FROM native_audio_position WHERE owner_id=1 AND catalog_id=10 AND edition='2222222222222222222222222222222222222222222222222222222222222222'"),
        Some(0)
    );
    assert!(h
        .query_one::<String>("SELECT revision FROM native_audio_position WHERE owner_id=1 AND catalog_id=10 AND edition='1111111111111111111111111111111111111111111111111111111111111111'")
        .is_some_and(|v| v.len() >= 16));

    // Recovery guard: existing local progress is never overwritten.
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/fixture/progress/native-transfer",
            Some(json!({
                "editions": [E1],
                "durations": [100.0],
                "position": 10.0,
                "duration": 100.0,
                "finished": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Existing Stories on Hand listening progress was kept.");
    assert_eq!(
        h.query_one::<f64>("SELECT position FROM native_audio_position WHERE owner_id=1 AND catalog_id=10 AND edition='1111111111111111111111111111111111111111111111111111111111111111'"),
        Some(100.0)
    );

    // Failure paths: duration mismatch, missing timeline, mismatched durations.
    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/fixture/progress/native-transfer",
            Some(json!({"editions": [E9], "durations": [100.0], "position": 10.0, "duration": 999.0})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "The local recording duration does not match the source.");

    let (status, body) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/fixture/progress/native-transfer",
            Some(json!({"position": 10.0})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "This recording has an unsupported part timeline.");

    let (status, _) = h
        .send(
            "POST",
            "/api/catalog/10/audiobookshelf/fixture/progress/native-transfer",
            Some(json!({"editions": [E9], "durations": [100.0, 50.0], "position": 10.0, "duration": 150.0})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn arr_stub(app_name: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    spawn_stub(move |head, _| {
        let first = head.lines().next().unwrap_or("");
        if first.contains("/api/v3/system/status") {
            (200, "application/json", json!({"appName": app_name}).to_string())
        } else if first.contains("/api/v3/config/naming") {
            (
                200,
                "application/json",
                json!({
                    "renameMovies": true,
                    "standardMovieFormat": "{Movie Title} [{Quality Full}]",
                    "movieFolderFormat": "{Movie Title}"
                })
                .to_string(),
            )
        } else if first.contains("/api/v3/qualityprofile")
            || first.contains("/api/v3/exclusions")
            || first.contains("/api/v3/customformat")
        {
            (200, "application/json", "[]".into())
        } else {
            (404, "application/json", json!({"message": "not found"}).to_string())
        }
    })
}

#[tokio::test]
async fn arr_migration_preview_apply_undo_and_history_round_trip() {
    let (base, _seen) = arr_stub("Radarr");
    let h = harness();

    // Failure paths before a valid preview exists.
    let (status, body) = h
        .send("POST", "/api/admin/migration/arr/preview", Some(json!({"url": base, "apiKey": "k"})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose Sonarr or Radarr and enter its address and API key.");

    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/arr/preview",
            Some(json!({"url": base, "apiKey": "k", "source": "lidarr"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose Sonarr or Radarr and enter its address and API key.");

    // Wrong application identity is rejected after reading system/status.
    let wrong = h
        .send(
            "POST",
            "/api/admin/migration/arr/preview",
            Some(json!({"url": base, "apiKey": "k", "source": "sonarr"})),
        )
        .await;
    assert_eq!(wrong.0, StatusCode::BAD_REQUEST);
    assert_eq!(wrong.1["message"], "The address did not identify itself as the selected app.");

    let unreachable = spawn_stub(|_, _| (500, "application/json", "{}".into()));
    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/arr/preview",
            Some(json!({"url": unreachable.0, "apiKey": "k", "source": "radarr"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Could not read those settings from the old app. Check its address, key and network access."
    );

    // Value path: preview stages naming changes without mutating settings.
    let (status, before) = h.send("GET", "/api/admin/naming", None).await;
    assert_eq!(status, StatusCode::OK);
    let original_file = before["settings"]["movieFile"].clone();

    let (status, preview) = h
        .send(
            "POST",
            "/api/admin/migration/arr/preview",
            Some(json!({"url": base, "apiKey": "k", "source": "radarr"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["source"], "radarr");
    let plan = preview["planId"].as_str().expect("preview should stage a plan").to_string();
    let ids: Vec<&str> = preview["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"movieFile"), "{preview}");
    assert!(ids.contains(&"movieFolder"), "{preview}");
    // Preview is read-only.
    let (_, still) = h.send("GET", "/api/admin/naming", None).await;
    assert_eq!(still["settings"]["movieFile"], original_file);

    // Failure: apply without a valid confirmation body.
    let (status, body) = h
        .send("POST", &format!("/api/admin/migration/arr/{plan}/apply"), Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Confirm the changes before continuing.");

    let (status, body) = h
        .send(
            "POST",
            &format!("/api/admin/migration/arr/{plan}/apply"),
            Some(json!({"fields": ["bogus"]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose the changes to apply from the preview.");

    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/arr/no-such-plan/apply",
            Some(json!({"fields": ["movieFile"]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("no longer available"));

    // Apply persists the chosen naming field and records history.
    let (status, applied) = h
        .send(
            "POST",
            &format!("/api/admin/migration/arr/{plan}/apply"),
            Some(json!({"fields": ["movieFile"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(
        applied["message"],
        "Applied 1 naming settings, added 0 list exclusions and imported 0 quality profiles. Defaults and files were not changed."
    );
    let (_, after) = h.send("GET", "/api/admin/naming", None).await;
    assert_eq!(after["settings"]["movieFile"], "{Movie Title} [{Quality Full}]");
    assert_eq!(after["settings"]["movieFolder"], before["settings"]["movieFolder"]);

    let (status, history) = h.send("GET", "/api/admin/migration/arr", None).await;
    assert_eq!(status, StatusCode::OK);
    let item = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(plan))
        .expect("applied plan listed in history")
        .clone();
    assert_eq!(item["status"], "applied");
    assert_eq!(item["source"], "radarr");

    // A completed plan cannot be applied twice.
    let (status, body) = h
        .send(
            "POST",
            &format!("/api/admin/migration/arr/{plan}/apply"),
            Some(json!({"fields": ["movieFile"]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("no longer available"));

    // Undo restores the original naming and marks the plan undone.
    let (status, body) = h
        .send(
            "POST",
            &format!("/api/admin/migration/arr/{plan}/undo"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Confirm the changes before continuing.");

    let (status, undone) = h
        .send(
            "POST",
            &format!("/api/admin/migration/arr/{plan}/undo"),
            Some(json!({"confirmed": true})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{undone}");
    assert!(undone["message"].as_str().unwrap().starts_with("Restored 1 naming settings"));
    let (_, restored) = h.send("GET", "/api/admin/naming", None).await;
    assert_eq!(restored["settings"]["movieFile"], original_file);

    let (_, history) = h.send("GET", "/api/admin/migration/arr", None).await;
    let item = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(plan))
        .unwrap();
    assert_eq!(item["status"], "undone");
}

fn seed_seerr_plan(h: &Harness, id: &str, expires_offset: i64) {
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        soh_core::migration::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.message().into()))?;
        let payload = json!({
            "source": "seerr",
            "users": [{"id": 7, "name": "Member", "identities": []}],
            "rows": [{
                "id": 11,
                "userId": 7,
                "type": "movie",
                "tmdbId": "42",
                "status": 2,
                "mediaStatus": 5,
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-02T00:00:00.000Z",
                "is4k": false,
                "seasons": []
            }],
            "watchlist": [],
            "blocklist": [],
            "warnings": []
        });
        conn.execute(
            "INSERT INTO history_plan(id,actor,payload,status,expires,progress,total,result) VALUES(?,1,?,'preview',?,0,0,'{}')",
            rusqlite::params![id, payload.to_string(), now_secs() as i64 + expires_offset],
        )?;
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn seerr_migration_start_completes_persists_and_is_idempotent() {
    let h = harness();
    seed_seerr_plan(&h, "plan-1", 600);
    seed_seerr_plan(&h, "plan-expired", -5);
    // suggestions map is required to match a source account to a local user.
    h.execute(
        "UPDATE history_plan SET payload=json_set(payload,'$.suggestions',json_object('7',1)) WHERE id='plan-1'",
    );

    // Failure: expired plan, unknown plan, incomplete review.
    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/seerr/plan-expired/start",
            Some(json!({"sourceAccounts": [7], "watchlist": false, "blocklist": false})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "The preview expired. Connect to Seerr again.");

    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/seerr/missing/start",
            Some(json!({"sourceAccounts": [7], "watchlist": false, "blocklist": false})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("preview expired"));

    let (status, body) = h
        .send("POST", "/api/admin/migration/seerr/plan-1/start", Some(json!({"sourceAccounts": [7]})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Review the Seerr account matches and lists before starting."
    );

    let (status, body) = h
        .send(
            "POST",
            "/api/admin/migration/seerr/plan-1/start",
            Some(json!({"sourceAccounts": [999], "watchlist": false, "blocklist": false})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Review the verified account matches before importing.");

    // Status before start reports the staged preview.
    let (status, body) = h.send("GET", "/api/admin/migration/seerr/plan-1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "preview");

    // Value path: start returns 202 and persists completion. No TMDB key is
    // configured, so the linked record is reported as metadataUnavailable
    // rather than silently dropped or invented.
    let (status, started) = h
        .send(
            "POST",
            "/api/admin/migration/seerr/plan-1/start",
            Some(json!({"sourceAccounts": [7], "watchlist": false, "blocklist": false})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["importedRecords"], 0);
    assert_eq!(started["metadataUnavailable"], 1);
    assert_eq!(started["downloadsStarted"], 0);

    let (status, body) = h.send("GET", "/api/admin/migration/seerr/plan-1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "completed");
    assert_eq!(body["progress"], 100);
    assert_eq!(body["result"]["metadataUnavailable"], 1);

    let stored: Option<String> = h.query_one("SELECT status FROM history_plan WHERE id='plan-1'");
    assert_eq!(stored.as_deref(), Some("completed"));
    assert_eq!(
        h.query_one::<i64>("SELECT progress FROM history_plan WHERE id='plan-1'"),
        Some(100)
    );

    // Recovery: re-running a completed plan returns the stored result.
    let (status, again) = h
        .send(
            "POST",
            "/api/admin/migration/seerr/plan-1/start",
            Some(json!({"sourceAccounts": [7], "watchlist": false, "blocklist": false})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(again, started);

    // History listing surfaces the plan.
    let (status, history) = h.send("GET", "/api/admin/migration/seerr", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(history["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["planId"] == "plan-1" && i["status"] == "completed"));
}

#[tokio::test]
async fn native_reading_migration_preview_and_apply_validate_before_network() {
    let h = harness();
    // Missing catalog.
    let (status, body) = h
        .send("POST", "/api/admin/native-reading/999/migration/preview", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose an existing Suwayomi series.");

    // A non-Suwayomi catalog is rejected.
    let db = Db::open(&h.db_path).unwrap();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(70,'manga','suwayomi','123','Native Fixture',?)",
            [json!({
                "kind": "manga",
                "provider": "suwayomi",
                "providerId": "123",
                "ref": "suwayomi:manga:123",
                "title": "Native Fixture"
            })
            .to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    // No Suwayomi connection configured: fails closed before any network call.
    let (status, body) = h
        .send("POST", "/api/admin/native-reading/70/migration/preview", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Connect the current Suwayomi source to verify this series."
    );

    // Preview is required before apply; confirmation must match the title.
    let (status, body) = h
        .send("POST", "/api/admin/native-reading/70/migration/apply", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Preview the series and confirm its title.");

    let (status, body) = h
        .send(
            "POST",
            "/api/admin/native-reading/70/migration/apply",
            Some(json!({"review": "missing", "confirmation": "Native Fixture"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Connect the current Suwayomi source to verify this series."
    );

    // Status endpoint still reports the series unbound: a failed preview
    // created no cutover preview or binding rows.
    let (status, body) = h.send("GET", "/api/admin/native-reading", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sources"].as_array().unwrap().len(), 3);
    assert_eq!(
        h.query_one::<i64>("SELECT count(*) FROM native_cutover_preview"),
        Some(0)
    );
    assert_eq!(
        h.query_one::<i64>("SELECT count(*) FROM native_cutover_binding"),
        Some(0)
    );
}

#[tokio::test]
async fn api_v1_aliases_match_their_canonical_routes() {
    let h = harness();
    for (canonical, alias) in [
        ("/api/library", "/api/v1/library"),
        ("/api/wanted/missing", "/api/v1/wanted/missing"),
        ("/api/wanted/cutoff", "/api/v1/wanted/cutoff"),
        ("/api/library/filters", "/api/v1/library/filters"),
        ("/api/tags", "/api/v1/tags"),
        ("/api/admin/profiles", "/api/v1/profiles"),
    ] {
        let (canonical_status, canonical_body) = h.send("GET", canonical, None).await;
        let (alias_status, alias_body) = h.send("GET", alias, None).await;
        assert_eq!(canonical_status, StatusCode::OK, "{canonical}: {canonical_body}");
        assert_eq!(alias_status, canonical_status, "{alias}: {alias_body}");
        assert_eq!(alias_body, canonical_body, "{alias} diverged from {canonical}");
        let (anonymous_status, _) = h.send_auth("GET", alias, None, false).await;
        assert_eq!(anonymous_status, StatusCode::UNAUTHORIZED, "{alias} must stay gated");
    }

    // A mutation alias enforces the same CSRF contract as its canonical route.
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/library/filters")
                .header(header::HOST, "stories.example.test")
                .header(header::COOKIE, h.cookie())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"name": "Alias", "query": "kind=book"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
