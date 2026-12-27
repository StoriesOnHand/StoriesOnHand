//! Final end-to-end verification per media type.
//!
//! Each video case walks the full chain against the real engine, router and SQLite
//! schema: add (catalog + request) → search → grab → download complete →
//! import → subtitle search/choose → seen in the app library.
//! External services are local HTTP fixtures; filesystem, database and router
//! are the production code paths.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_server::app::{AppState, now_unix, router};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

const SECRET: &str = "e2e-media-types-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct MediaCase {
    kind: &'static str,
    title: &'static str,
    destination: &'static str,
    folder_kind: &'static str,
    metadata: Value,
    release_title: &'static str,
    file_name: &'static str,
}

fn cases() -> Vec<MediaCase> {
    let quality = json!({"preferredResolution": 1080, "allowedResolutions": [1080], "targetSizeGB": [0.1, 1.0]});
    vec![
        MediaCase {
            kind: "movie",
            title: "Example Movie",
            destination: "Movies",
            folder_kind: "movie",
            metadata: json!({"kind": "movie", "title": "Example Movie", "year": 2020, "tmdbId": 10, "destination": "Movies",
                "releaseDatesProviderId": "10", "releaseDatesCheckedAt": now_secs(),
                "regionalReleaseDates": {"US": {"physical": "2020-01-01"}}, "_quality": quality}),
            release_title: "Example.Movie.2020.1080p.WEB-DL",
            file_name: "Example.Movie.2020.1080p.mkv",
        },
        MediaCase {
            kind: "tv",
            title: "Example Show",
            destination: "TV",
            folder_kind: "tv",
            metadata: json!({"kind": "tv", "title": "Example Show", "year": 2020, "tvdbId": 20, "tmdbId": 20, "destination": "TV", "seasonList": [{"number": 1, "episodeCount": 1, "airDate": "2020-01-01"}], "_quality": quality}),
            release_title: "Example.Show.S01E01.1080p.WEB-DL",
            file_name: "Example.Show.S01E01.1080p.mkv",
        },
        MediaCase {
            kind: "anime",
            title: "Example Anime",
            destination: "Anime",
            folder_kind: "anime",
            metadata: json!({"kind": "anime", "title": "Example Anime", "year": 2020, "tvdbId": 30, "tmdbId": 30, "destination": "Anime", "seasonList": [{"number": 1, "episodeCount": 1, "airDate": "2020-01-01"}], "_quality": quality}),
            release_title: "Example.Anime.S01E01.1080p.WEB-DL",
            file_name: "Example.Anime.S01E01.1080p.mkv",
        },
    ]
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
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
            if let Some(length) = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            }) {
                if buf.len() >= pos + 4 + length {
                    break;
                }
            } else {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Fixture external services: Prowlarr-compatible indexer, qBittorrent client
/// and OpenSubtitles. Released when the test ends.
struct Fixtures {
    base: String,
    #[allow(dead_code)]
    stage: Arc<std::sync::Mutex<(usize, String)>>,
}

fn spawn_fixtures(case: &MediaCase, completed: String) -> Fixtures {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let base_for_thread = base.clone();
    let stage = Arc::new(std::sync::Mutex::new((0usize, String::new())));
    let stage_thread = stage.clone();
    let release = case.release_title.to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(120) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("").to_string();
            let (status, headers, body) = if first.contains("/api/v1/search") {
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!([{
                        "protocol": "torrent",
                        "magnetUrl": "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "title": release,
                        "guid": "release-1",
                        "indexer": "Fixture",
                        "indexerId": 1,
                        "size": 1024,
                        "seeders": 5,
                        "infoHash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    }])
                    .to_string(),
                )
            } else if first.contains("/api/v2/auth/login") {
                ("200 OK", "Set-Cookie: ***\r\n", "Ok.".into())
            } else if first.contains("/api/v2/torrents/add") {
                let mut guard = stage_thread.lock().unwrap();
                guard.0 = 1;
                if let Some(position) = request.find("gather-") {
                    let tail: String = request[position..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                        .collect();
                    guard.1 = tail;
                }
                ("200 OK", "", "Ok.".into())
            } else if first.contains("/api/v2/torrents/info") {
                let (progress, state, tag) = {
                    let mut guard = stage_thread.lock().unwrap();
                    let value = guard.0;
                    if value > 0 {
                        guard.0 += 1;
                    }
                    let tag = guard.1.clone();
                    if value >= 2 {
                        (1.0, "uploading", tag)
                    } else if value == 1 {
                        (0.5, "downloading", tag)
                    } else {
                        (0.0, "queued", tag)
                    }
                };
                let rows = if tag.is_empty() {
                    json!([])
                } else {
                    json!([{
                        "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "category": "gather",
                        "tags": tag,
                        "progress": progress,
                        "state": state,
                        "eta": 60,
                        "content_path": completed
                    }])
                };
                ("200 OK", "Content-Type: application/json\r\n", rows.to_string())
            } else if first.contains("/subtitles") && first.starts_with("GET") {
                // OpenSubtitles-shaped search fixture: echoes the requested TMDB id.
                let tmdb = first
                    .split("tmdb_id=")
                    .nth(1)
                    .and_then(|tail| {
                        tail.chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect::<String>()
                            .parse::<i64>()
                            .ok()
                    })
                    .unwrap_or(10);
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!({
                        "data": [{
                            "attributes": {
                                "language": "en",
                                "foreign_parts_only": false,
                                "feature_details": {"tmdb_id": tmdb},
                                "files": [{"file_id": 9, "file_name": format!("{release}.en.srt")}],
                                "release": release,
                                "hearing_impaired": false,
                                "download_count": 4
                            }
                        }]
                    })
                    .to_string(),
                )
            } else if first.contains("/download") && first.starts_with("POST") {
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!({"link": format!("{base_for_thread}/fixture.srt")}).to_string(),
                )
            } else if first.contains("/fixture.srt") {
                (
                    "200 OK",
                    "Content-Type: text/plain\r\n",
                    "1\n00:00:01,000 --> 00:00:02,000\n<br><i>Hello</i>\n".to_string(),
                )
            } else {
                ("404 Not Found", "", String::new())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
        }
    });
    Fixtures { base, stage }
}

struct Harness {
    app: axum::Router,
    db: Db,
    raw: rusqlite::Connection,

    config: Value,
    codec: SessionCodec,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

fn harness(case: &MediaCase, fixture_base: &str, staging: &std::path::Path, approval: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let library = dir.path().join("library");
    let folder = library.join(case.destination);
    std::fs::create_dir_all(&folder).unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::schema::seed_owner(
            conn,
            &json!({"username": "owner", "display_name": "Owner", "password_hash": "scrypt:32768:8:1$salt$abcd"}),
        )?;
        conn.execute(
            "INSERT INTO catalog(id,kind,title,provider,provider_id,metadata) VALUES(10,?,?,?,'10',?)",
            rusqlite::params![case.kind, case.title, if case.kind == "movie" { "tmdb" } else { "fixture" }, case.metadata.to_string()],
        )?;

        conn.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES(?,?,?)",
            rusqlite::params![case.destination, folder.to_string_lossy().into_owned(), case.folder_kind],
        )?;
        soh_core::engine::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::subtitles::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::engine::set_downloads_enabled(conn, true).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        if approval {
            conn.execute_batch(soh_core::request_policy::SCHEMA)?;
            conn.execute("INSERT INTO gather_user(id,username,display_name,is_admin,can_request) VALUES(2,'member','Member',0,1)", [])?;
            conn.execute("INSERT INTO request_policy(scope,settings) VALUES(2,?)", [json!({"approvalRequired":true}).to_string()])?;
            return Ok(());
        }
        conn.execute("INSERT INTO request(id,owner_id,catalog_id,variant,edition,created_at) VALUES(1,1,10,'standard','any',strftime('%s','now'))", [])?;
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated) VALUES(1,10,'title','{}','queued','0')",
            [],
        )?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(1,1)", [])?;
        Ok(())
    })
    .unwrap();
    let raw = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "engine": {
            "configured": true,
            "library_root": library,
            "existing_root": library,
            "downloads_root": staging,
            "library_write_roots": [library],
            "test_library": library
        },
        "indexer_connector": {"url": fixture_base, "api_key": "fixture-key"},
        "download_clients": {
            "qbittorrent": {
                "url": fixture_base,
                "username": "user",
                "password": "secret",
                "save_path": "/downloads",
                "remote_download_root": staging,
                "local_download_root": staging
            }
        },
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": fixture_base}
        }
    });
    let config = Config::from_value(raw).unwrap();
    let api_db = Db::open(&db_path).unwrap();
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    Harness {
        app: router(AppState::new(config.clone(), api_db, assets)),
        db,
        raw,

        config: config.raw.clone(),
        codec: SessionCodec::new(SECRET),
        root: library,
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

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.send_as(&self.cookie(), method, uri, body).await
    }

    async fn send_as(&self, cookie: &str, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test")
            .header(header::COOKIE, cookie);
        if body.is_some() {
            builder = builder
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, PUBLIC_URL);
        }
        let response = self
            .app
            .clone()
            .oneshot(
                builder
                    .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)})),
        )
    }
}

fn run_chain(case: &MediaCase) {
    run_flow(case, false);
}

#[test]
fn member_approval_to_library_without_manual_start() {
    for mut case in cases() {
        if case.kind != "movie" {
            case.metadata["seasonList"].as_array_mut().unwrap().push(json!({
                "number": 2, "episodeCount": 1, "airDate": "2020-02-01"
            }));
            (case.release_title, case.file_name) = match case.kind {
                "tv" => ("Example.Show.S02E01.1080p.WEB-DL", "Example.Show.S02E01.1080p.mkv"),
                "anime" => ("Example.Anime.S02E01.1080p.WEB-DL", "Example.Anime.S02E01.1080p.mkv"),
                _ => unreachable!(),
            };
        }
        run_flow(&case, true);
    }
}

#[tokio::test]
async fn declined_member_retry_preserves_decision() {
    let case = cases().into_iter().find(|c| c.kind == "movie").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let h = harness(&case, "http://127.0.0.1:1", dir.path(), true);
    let mut session = Map::new();
    session.insert("user_id".into(), json!(2));
    session.insert("local_session".into(), json!(soh_core::auth::mint_local_session(&h.db, 2).unwrap()));
    session.insert("csrf".into(), json!("csrf-token"));
    let member = format!("{COOKIE_NAME}={}", h.codec.encode(&session, now_unix()));
    let simple = json!({"catalogId":10});
    assert_eq!(h.send_as(&member,"POST","/api/requests",Some(simple.clone())).await.0, StatusCode::CREATED);
    assert_eq!(h.send("POST","/api/admin/requests/1/decision",Some(json!({"decision":"declined"}))).await.0, StatusCode::OK);
    let decision = || h.raw.query_row("SELECT state,decided_by,decided_at FROM request_approval WHERE request_id=1", [], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,f64>(2)?))).unwrap();
    let before = decision();
    assert_eq!(before.0, "declined");
    for payload in [simple, json!({"catalogId":10,"variant":"standard","options":{}})] {
        let (status, body) = h.send_as(&member,"POST","/api/requests",Some(payload)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(decision(), before);
    }
}

fn run_flow(case: &MediaCase, approval: bool) {
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join(case.file_name);
    std::fs::write(&source, vec![7u8; 512]).unwrap();
    let fixtures = spawn_fixtures(case, source.to_string_lossy().into_owned());
    let h = harness(case, &fixtures.base, &staging, approval);
    let mut reader = h.cookie();
    if approval {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(2));
        session.insert("local_session".into(), json!(soh_core::auth::mint_local_session(&h.db, 2).unwrap()));
        session.insert("csrf".into(), json!("csrf-token"));
        reader = format!("{COOKIE_NAME}={}", h.codec.encode(&session, now_unix()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let uri = format!("/api/search?q=example&kind={}&progressive=1&flow=approval-{}", case.kind, case.kind);
        let (status, search) = runtime.block_on(h.send_as(&reader, "GET", &uri, None));
        assert_eq!(status, StatusCode::OK, "{search}");
        assert_eq!(search["items"][0]["catalogId"], 10, "{search}");
        let mut body = json!({"catalogId":search["items"][0]["catalogId"]});
        if case.kind != "movie" {
            body["seasonSelection"] = json!({"seasons":[2], "futureSeasons":false});
        }
        let (status, value) = runtime.block_on(h.send_as(&reader, "POST", "/api/requests", Some(body)));
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(soh_core::request_policy::state(&h.raw, 1).unwrap(), "pending");
        let jobs = || h.raw.query_row("SELECT count(*) FROM acquisition_job", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(jobs(), 0);
        let (status, value) = runtime.block_on(h.send("POST", "/api/admin/requests/1/decision", Some(json!({"decision":"approved"}))));
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(jobs(), 1);
    }

    // Tick the real acquisition engine until the job leaves the download.
    let mut log = Vec::new();
    for _ in 0..8 {
        let note = soh_core::engine_runtime::tick(&h.raw, &h.config)
            .unwrap_or_else(|e| format!("tick error: {e}"));
        log.push(note);
        let state: String = h
            .raw
            .query_row("SELECT state FROM acquisition_job ORDER BY id DESC LIMIT 1", [], |row| row.get(0))
            .unwrap();
        if state == "available" || state == "failed" {
            break;
        }
    }
    let (state, imported, message): (String, Option<String>, String) = h
        .raw
        .query_row(
            "SELECT state, imported, message FROM acquisition_job ORDER BY id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        state, "available",
        "kind {} message {:?} log {:?} imported {:?}",
        case.kind, message, log, imported
    );
    let imported: Value = serde_json::from_str(&imported.unwrap()).unwrap();
    let files: Vec<String> = imported["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(!files.is_empty(), "kind {}: no imported files", case.kind);
    let imported_path = h.root.join(&files[0]);
    assert!(imported_path.is_file(), "kind {}: missing {}", case.kind, imported_path.display());

    // History records the grab and the import.
    let events: Vec<String> = {
        let mut stmt = h
            .raw
            .prepare("SELECT event FROM release_history ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.flatten().collect()
    };
    assert!(events.iter().any(|e| e == "grabbed"), "kind {}: {:?}", case.kind, events);
    assert!(events.iter().any(|e| e == "imported"), "kind {}: {:?}", case.kind, events);

    // The library API lists the title as available.
    let (status, library) = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(h.send_as(&reader, "GET", &format!("/api/library?kind={}&per_page=40", case.kind), None));
    assert_eq!(status, StatusCode::OK, "kind {} library {:?}", case.kind, library);
    let listed = serde_json::to_string(&library).unwrap();
    if approval {
        let keys = h.raw.prepare("SELECT unit_key FROM acquisition_job ORDER BY id").unwrap()
            .query_map([], |row| row.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        let expected = if case.kind == "movie" { vec!["title"] } else { vec!["title", "s02e01"] };
        assert_eq!(keys, expected);
        assert!(source.is_file());
        let item = &library["items"][0];
        assert_eq!(item["state"], "available", "{listed}");
        assert_eq!(item["ready"], 1);
        assert_eq!(item["total"], 1);
        assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(&imported_path).unwrap());
        if case.kind != "movie" {
            assert!(files[0].contains("S02E01"));
            // Simulate an import made before child scopes became season-independent.
            h.raw.execute("UPDATE acquisition_job SET scope_key=(SELECT scope_key FROM acquisition_job WHERE unit_key='title') WHERE unit_key='s02e01'", []).unwrap();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let select = |season| {
                let body = json!({"catalogId":10,"seasonSelection":{"seasons":[season],"futureSeasons":false}});
                let (status, value) = runtime.block_on(h.send("POST", "/api/requests", Some(body)));
                assert_eq!(status, StatusCode::CREATED, "{value}");
                value
            };
            let shared = select(2);
            assert_eq!(shared["status"], "available");
            let extended = select(1);
            assert_eq!(extended["id"], shared["id"]);
            assert_eq!(extended["status"], "queued", "{extended}");
            soh_core::engine_runtime::tick(&h.raw, &h.config).unwrap();
            let summary = |id| soh_core::acquisition_jobs::summary(&h.raw, id).unwrap();
            let admin = extended["id"].as_i64().unwrap();
            let partial = summary(admin);
            assert_eq!(partial["total"], 2, "{partial}");
            assert_eq!(partial["ready"], 1);
            assert_eq!(partial["state"], "partial");
            assert_eq!(summary(1)["total"], 1);
            assert_eq!(summary(1)["state"], "available");
            assert_eq!(h.raw.query_row("SELECT count(*) FROM acquisition_job WHERE unit_key='s02e01'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        }
        eprintln!("{} {keys:?} {events:?} {files:?} member available 1/1", case.kind);
    }
    assert!(
        listed.contains(case.title),
        "kind {}: library did not list title: {}",
        case.kind,
        listed
    );

    {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (status, scan) = runtime.block_on(h.send(
            "POST",
            "/api/admin/catalog/10/subtitles/scan",
            Some(json!({})),
        ));
        assert_eq!(status, StatusCode::OK, "kind {} subtitle scan {:?}", case.kind, scan);
        let candidates = scan["candidates"].as_array().unwrap();
        assert!(!candidates.is_empty(), "kind {}: no subtitle candidates {}", case.kind, scan);
        let candidate: soh_core::subtitles::Candidate =
            serde_json::from_value(candidates[0].clone()).unwrap();
        let candidate_id = candidate
            .file_id
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| candidate.file_id.to_string());
        let job_id = "0123456789abcdef0123456789abcdef";
        h.raw.execute_batch("BEGIN IMMEDIATE").unwrap();
        {
            soh_core::subtitles::upsert_job(
                &h.raw,
                &soh_core::subtitles::NewSubtitleJob {
                    id: job_id.into(),
                    actor_id: 1,
                    catalog_id: 10,
                    media: imported_path.to_string_lossy().into_owned(),
                    identity: json!({"tmdbId": 10}),
                    policy: soh_core::subtitles::SubtitlePolicy {
                        language: "en".into(),
                        hearing: soh_core::subtitles::Hearing::Any,
                        forced: false,
                        upgrade: false,
                        automatic_upgrade: false,
                    },
                    signature: "sig".into(),
                    due: 1.0,
                    updated: 2.0,
                },
            )
            .unwrap();
            soh_core::subtitles::save_candidates(&h.raw, job_id, &[candidate], 2.0).unwrap();
        }
        h.raw.execute_batch("COMMIT").unwrap();
        let (status, chosen) = runtime.block_on(h.send(
            "POST",
            &format!("/api/admin/subtitles/{job_id}/choose"),
            Some(json!({"candidateId": candidate_id})),
        ));
        assert_eq!(status, StatusCode::OK, "kind {} subtitle choose {:?}", case.kind, chosen);
        assert_eq!(chosen["message"], "Subtitle saved.");
        let parent = imported_path.parent().unwrap().to_path_buf();
        let subtitle = std::fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "srt"));
        assert!(subtitle, "kind {}: no subtitle beside {}", case.kind, imported_path.display());
    }
}

#[test]
fn movie_add_search_grab_import_subtitle_seen_in_app() {
    let case = &cases()[0];
    run_chain(case);
}

#[test]
fn tv_add_search_grab_import_subtitle_seen_in_app() {
    let case = &cases()[1];
    run_chain(case);
}

#[test]
fn anime_add_search_grab_import_subtitle_seen_in_app() {
    let case = &cases()[2];
    run_chain(case);
}

#[tokio::test]
async fn upgraded_library_preserves_archived_requests_without_exposing_them() {
    let dir = tempfile::tempdir().unwrap();
    let h = harness(&cases()[0], "http://127.0.0.1:1", dir.path(), false);
    h.db.write(|conn| {
        conn.execute_batch(
            r#"INSERT INTO catalog(id,kind,title,provider,provider_id,metadata)
               VALUES(11,'book','Archive','fixture','11','{"kind":"movie","title":"Archive"}');
               INSERT INTO request(id,owner_id,catalog_id,created_at)
               VALUES(32,1,11,'2026-01-02');"#,
        )?;
        Ok(())
    })
    .unwrap();
    let (status, page) = h.send("GET", "/api/library?per_page=1", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["catalogId"], 10);
    for url in ["/api/catalog/11", "/api/catalog/11/breakdown"] {
        assert_eq!(h.send("GET", url, None).await.0, StatusCode::NOT_FOUND);
    }
    let kept: i64 = h
        .raw
        .query_row(
            "SELECT count(*) FROM request r JOIN catalog c ON c.id=r.catalog_id
         WHERE r.id=32 AND c.kind='book' AND json_extract(c.metadata,'$.kind')='movie'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, 1);
}
