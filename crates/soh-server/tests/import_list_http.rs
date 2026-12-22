use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "import-list-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

fn harness_with(extra: Value) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(soh_core::library::SCHEMA)?;
        conn.execute_batch(soh_core::request_policy::SCHEMA)?;
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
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
        dir,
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

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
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
    let response = h
        .app
        .clone()
        .oneshot(
            builder
                .body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(|| Body::from("{}")),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn fixture_server(expected: usize) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for _ in 0..expected {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        bytes.extend_from_slice(&buffer[..count]);
                        if let Some(split) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&bytes[..split + 4]);
                            let length = headers
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(str::trim)
                                        .and_then(|v| v.parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if bytes.len() >= split + 4 + length {
                                break;
                            }
                        }
                    }
                }
            }
            let request = String::from_utf8_lossy(&bytes).into_owned();
            let first = request.lines().next().unwrap_or("");
            let body = if first.starts_with("GET /imdb/list/ls123456/export ") {
                "Const,Title,Title Type\r\ntt1234567,Fixture Film,Movie\r\n".to_string()
            } else if first.starts_with("GET /tmdb/find/tt1234567?") {
                json!({"movie_results":[{"id":101}],"tv_results":[]}).to_string()
            } else if first.starts_with("GET /tmdb/movie/101?") {
                json!({"id":101,"title":"Fixture Film","release_date":"2024-01-02","genre_ids":[],"adult":false}).to_string()
            } else if first.starts_with("POST /hardcover ") && request.contains("list_books") {
                json!({"data":{"lists":[{"id":77,"list_books":[{"book_id":501}]}]}}).to_string()
            } else if first.starts_with("POST /hardcover ") && request.contains("books(where") {
                json!({"data":{"books":[{"id":501,"title":"Fixture Book","alternative_titles":[],"release_date":"2020-01-01","description":"A fixture.","rating":4.0,"cached_image":{"url":"https://assets.hardcover.app/fixture.jpg"},"editions":[{"isbn_13":"9780306406157"}],"contributions":[{"author":{"name":"Test Author"}}]}]}}).to_string()
            } else {
                json!({"error":first}).to_string()
            };
            let content_type = if first.starts_with("GET /imdb/") {
                "text/csv"
            } else {
                "application/json"
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            requests.push(request);
        }
        requests
    });
    (format!("http://{address}"), handle)
}

async fn wait_for_result(h: &Harness, id: i64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, detail) = send(h, "GET", &format!("/api/admin/lists/{id}"), None).await;
        if detail["last_result"].get("queued").is_none() {
            return detail;
        }
        assert!(
            Instant::now() < deadline,
            "list sync did not complete: {detail}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn imdb_csv_sync_resolves_tmdb_and_creates_request() {
    let (base, server) = fixture_server(3);
    let h = harness_with(
        json!({"tmdb_key":"fixture","tmdb_base":format!("{base}/tmdb"),"imdb_base":format!("{base}/imdb")}),
    );
    let (_, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"imdb","identifier":"ls123456","name":"IMDb fixture","kind":"movie"})),
    )
    .await;
    let id = created["id"].as_i64().unwrap();
    let (status, queued) = send(
        &h,
        "POST",
        &format!("/api/admin/lists/{id}/sync"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(queued["queued"], true);
    let detail = wait_for_result(&h, id).await;
    assert_eq!(detail["last_result"]["added"], 1, "{detail}");
    assert_eq!(detail["last_result"]["ok"], true);
    let count: i64 = rusqlite::Connection::open(h.dir.path().join("gather.sqlite3"))
        .unwrap()
        .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let requests = server.join().unwrap();
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with("GET /tmdb/find/tt1234567?"))
    );
}

#[tokio::test]
async fn list_exclusions_are_skipped_during_sync_and_removable() {
    let (base, server) = fixture_server(2);
    let h = harness_with(
        json!({"tmdb_key":"fixture","tmdb_base":format!("{base}/tmdb"),"imdb_base":format!("{base}/imdb")}),
    );
    let (_, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"imdb","identifier":"ls123456","name":"IMDb fixture","kind":"movie"})),
    )
    .await;
    let list_id = created["id"].as_i64().unwrap();
    let (status, added) = send(
        &h,
        "POST",
        "/api/admin/lists/exclusions",
        Some(json!({
            "source":"imdb","identifier":"ls123456","media":"movie",
            "externalId":"101","title":"Fixture Film"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let exclusion_id = added["exclusion"]["id"].as_i64().unwrap();
    let (_, listed) = send(&h, "GET", "/api/admin/lists/exclusions", None).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    let (_, listed_v1) = send(&h, "GET", "/api/v1/lists/exclusions", None).await;
    assert_eq!(listed_v1["items"][0]["externalId"], "101");

    let (status, queued) = send(
        &h,
        "POST",
        &format!("/api/admin/lists/{list_id}/sync"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    let detail = wait_for_result(&h, list_id).await;
    assert_eq!(detail["last_result"]["ok"], true, "{detail}");
    assert_eq!(detail["last_result"]["added"], 0, "{detail}");
    assert_eq!(detail["last_result"]["excluded"], 1, "{detail}");
    let count: i64 = rusqlite::Connection::open(h.dir.path().join("gather.sqlite3"))
        .unwrap()
        .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2, "only the list fetch and IMDb lookup should hit the provider");

    let (status, _) = send(
        &h,
        "DELETE",
        &format!("/api/admin/lists/exclusions/{exclusion_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, listed) = send(&h, "GET", "/api/admin/lists/exclusions", None).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn hardcover_graphql_sync_fetches_metadata_and_creates_reading_request() {
    let (base, server) = fixture_server(2);
    let h = harness_with(
        json!({"hardcover_key":"fixture-token","hardcover_base":format!("{base}/hardcover")}),
    );
    let (_, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"hardcover","identifier":"77","name":"Books","kind":"book"})),
    )
    .await;
    let id = created["id"].as_i64().unwrap();
    let (status, _) = send(
        &h,
        "POST",
        &format!("/api/admin/lists/{id}/sync"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let detail = wait_for_result(&h, id).await;
    assert_eq!(detail["last_result"]["added"], 1, "{detail}");
    assert_eq!(detail["last_result"]["skipped"], 0);
    let conn = rusqlite::Connection::open(h.dir.path().join("gather.sqlite3")).unwrap();
    let row: (i64, String, String) = conn.query_row("SELECT count(*),min(c.kind),min(c.provider) FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE c.provider='hardcover'", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(row, (1, "book".into(), "hardcover".into()));
    let requests = server.join().unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.contains("Authorization: Bearer fixture-token")
                || r.contains("authorization: Bearer fixture-token"))
    );
}
