use rusqlite::Connection;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
};

fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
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
            if let Some(cl) = head.lines().find_map(|line| {
                let lower = line.to_ascii_lowercase();
                lower
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            }) {
                if buf.len() >= pos + 4 + cl {
                    break;
                }
            } else {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn fixture(stage: Arc<AtomicUsize>, completed: String, failed: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().take(30) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("");
            let (status, headers, body) = if first.contains("/api/v1/search") {
                ("200 OK", "Content-Type: application/json\r\n", json!([{"protocol":"torrent","magnetUrl":"magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"Example Movie 2020 1080p WEB-DL","guid":"release-1","indexer":"Fixture","indexerId":1,"size":1024,"seeders":5,"infoHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]).to_string())
            } else if first.contains("/api/v2/auth/login") {
                ("200 OK", "Set-Cookie: SID=test; Path=/\r\n", "Ok.".into())
            } else if first.contains("/api/v2/torrents/add") {
                stage.store(1, Ordering::SeqCst);
                ("200 OK", "", "Ok.".into())
            } else if first.contains("/api/v2/torrents/info") {
                let value = stage.load(Ordering::SeqCst);
                let (progress, state) = if failed {
                    (0.2, "error")
                } else if value >= 2 {
                    (1.0, "uploading")
                } else {
                    (0.5, "downloading")
                };
                if !failed && value > 0 {
                    stage.fetch_add(1, Ordering::SeqCst);
                }
                ("200 OK", "Content-Type: application/json\r\n", json!([{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","category":"gather","tags":"gather-1","progress":progress,"state":state,"eta":60,"content_path":completed}]).to_string())
            } else {
                ("404 Not Found", "", "".into())
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()).unwrap();
        }
    });
    base
}

fn seed_database(db: &Connection) {
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER); INSERT INTO catalog(id,kind,title,metadata,provider,provider_id) VALUES(1,'movie','Example Movie','{\"year\":2020,\"destination\":\"Movies\",\"regionalReleaseDates\":{\"US\":{\"physical\":\"2020-01-01\"}},\"_quality\":{\"preferredResolution\":1080,\"allowedResolutions\":[1080],\"targetSizeGB\":[0.1,1.0]}}','tmdb','1'); INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(db).unwrap();
    db.execute(
        "UPDATE catalog SET metadata=json_set(metadata,'$.releaseDatesProviderId',provider_id,'$.releaseDatesCheckedAt',?) WHERE id=1",
        [soh_core::auth::now_secs()],
    ).unwrap();
    soh_core::engine::set_downloads_enabled(db, true).unwrap();
    db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title','{}','0')", []).unwrap();
}

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    seed_database(&db);
    db
}

fn database_at(path: &std::path::Path) -> Connection {
    let db = Connection::open(path).unwrap();
    seed_database(&db);
    db
}

#[test]
fn search_submit_poll_and_completed_import_are_end_to_end() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fixture.mkv");
    std::fs::write(&source, vec![7u8; 256]).unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();

    let first = soh_core::engine_runtime::tick(&db, &config).unwrap();
    assert!(first.contains("submitted"), "{first}");
    let (state, client): (String, String) = db
        .query_row(
            "SELECT state,client_id FROM acquisition_job WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "downloading");
    assert_eq!(client, "qbittorrent:gather-1");
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let progress: f64 = db
        .query_row("SELECT progress FROM acquisition_job WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(progress, 50.0);
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let state: String = db
        .query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "available");
    assert!(library
        .join("movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv")
        .is_file());
    let events: i64 = db
        .query_row(
            "SELECT count(*) FROM release_history WHERE event IN ('grabbed','imported')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(events, 2);
}

fn fixture_tracking_deletes(completed: String) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let deleted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = deleted.clone();
    thread::spawn(move || {
        for stream in listener.incoming().take(40) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("").to_string();
            let (status, headers, body) = if first.contains("/api/v1/search") {
                ("200 OK", "Content-Type: application/json\r\n", json!([{"protocol":"torrent","magnetUrl":"magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"Example Movie 2020 1080p WEB-DL","guid":"release-1","indexer":"Fixture","indexerId":1,"size":1024,"seeders":5,"infoHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]).to_string())
            } else if first.contains("/api/v2/auth/login") {
                ("200 OK", "Set-Cookie: SID=fixture\r\n", "Ok.".into())
            } else if first.contains("/api/v2/torrents/add") {
                ("200 OK", "", "Ok.".into())
            } else if first.contains("/api/v2/torrents/info") {
                ("200 OK", "Content-Type: application/json\r\n", json!([{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","category":"gather","tags":"gather-1","progress":1.0,"state":"uploading","eta":0,"content_path":completed}]).to_string())
            } else if first.contains("/api/v2/torrents/delete") {
                sink.lock().unwrap().push(request.clone());
                ("200 OK", "", "".into())
            } else {
                ("404 Not Found", "", "".into())
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()).unwrap();
        }
    });
    (base, deleted)
}

fn completed_import_fixture_with_remove_completed(
    remove_completed: bool,
) -> (tempfile::TempDir, Connection, serde_json::Value, Arc<std::sync::Mutex<Vec<String>>>, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fixture.mkv");
    std::fs::write(&source, vec![7u8; 256]).unwrap();
    let (base, deleted) = fixture_tracking_deletes(source.to_string_lossy().into_owned());
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    let controls = json!({"removeCompleted": remove_completed});
    db.execute(
        "INSERT INTO engine_setting(key,value) VALUES('download-controls',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [controls.to_string()],
    )
    .unwrap();
    (temp, db, config, deleted, library)
}

#[test]
fn completed_import_removes_client_entry_only_when_remove_completed_is_enabled() {
    let _guard = test_lock();
    for remove_completed in [false, true] {
        let (_temp, db, config, deleted, library) =
            completed_import_fixture_with_remove_completed(remove_completed);
        let first = soh_core::engine_runtime::tick(&db, &config).unwrap();
        assert!(first.contains("submitted"), "{first}");
        soh_core::engine_runtime::tick(&db, &config).unwrap();
        let state: String = db
            .query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "available", "removeCompleted={remove_completed}");
        assert!(library
            .join("movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv")
            .is_file());
        let recorded = deleted.lock().unwrap().clone();
        if remove_completed {
            assert_eq!(recorded.len(), 1, "expected one post-import client delete");
            let request = &recorded[0];
            assert!(request.contains("POST /api/v2/torrents/delete"), "{request}");
            assert!(request.contains("hashes=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), "{request}");
            assert!(request.contains("deleteFiles=true"), "{request}");
            let message: String = db
                .query_row("SELECT message FROM acquisition_job WHERE id=1", [], |r| r.get(0))
                .unwrap();
            assert!(!message.contains("could not be removed"), "{message}");
            assert!(message.contains("library"), "{message}");
        } else {
            assert!(recorded.is_empty(), "unexpected client delete: {recorded:?}");
        }
    }
}

#[derive(Default)]
struct FakeQbState {
    torrents: Vec<serde_json::Value>,
    polls: usize,
    log: Vec<String>,
    delete_requests: Vec<String>,
}

/// Local qBittorrent stand-in for the post-import cleanup path. It keeps a
/// real queue entry, reports 50% on the first progress poll and 100% after,
/// filters `/torrents/info` by `tag`, and honours `/torrents/delete` by
/// dropping the matching entry and (when `deleteFiles=true`) removing the
/// staged download from disk. No external network or live client is used.
fn cleanup_fixture_server(
    source: std::path::PathBuf,
) -> (String, Arc<std::sync::Mutex<FakeQbState>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(std::sync::Mutex::new(FakeQbState::default()));
    let shared = state.clone();
    thread::spawn(move || {
        for stream in listener.incoming().take(120) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first_line = request.lines().next().unwrap_or("").to_string();
            let path_part = first_line.split_whitespace().nth(1).unwrap_or("").to_string();
            let request_body = request
                .split_once("\r\n\r\n")
                .map(|(_, body)| body.to_string())
                .unwrap_or_default();
            let (status, headers, response_body) = if first_line.contains("/api/v1/search") {
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!([{"protocol":"torrent","magnetUrl":"magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"Example Movie 2020 1080p WEB-DL","guid":"release-1","indexer":"Fixture","indexerId":1,"size":1024,"seeders":5,"infoHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]).to_string(),
                )
            } else if first_line.contains("/api/v2/auth/login") {
                ("200 OK", "Set-Cookie: ***\r\n", "Ok.".into())
            } else if first_line.contains("/api/v2/torrents/add") {
                let mut guard = shared.lock().unwrap();
                guard.torrents = vec![json!({
                    "hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "category":"gather",
                    "tags":"gather-1",
                    "progress":0.0,
                    "state":"downloading",
                    "eta":60,
                    "content_path":source.to_string_lossy()
                })];
                guard.log.push("POST /api/v2/torrents/add".into());
                ("200 OK", "", "Ok.".into())
            } else if first_line.contains("/api/v2/torrents/info") {
                let mut guard = shared.lock().unwrap();
                guard.log.push(format!("GET {path_part}"));
                let mut rows = Vec::new();
                if !guard.torrents.is_empty() {
                    guard.polls += 1;
                    let completed = guard.polls >= 2;
                    for row in &guard.torrents {
                        let mut row = row.clone();
                        row["progress"] = json!(if completed { 1.0 } else { 0.5 });
                        row["state"] = json!(if completed { "uploading" } else { "downloading" });
                        rows.push(row);
                    }
                }
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    serde_json::Value::Array(rows).to_string(),
                )
            } else if first_line.contains("/api/v2/torrents/delete") {
                let mut guard = shared.lock().unwrap();
                guard
                    .log
                    .push(format!("POST {path_part} {request_body}"));
                guard
                    .delete_requests
                    .push(format!("{first_line}\n{request_body}"));
                let delete_files = request_body.contains("deleteFiles=true");
                let lowered = request_body.to_ascii_lowercase();
                let before = guard.torrents.len();
                guard.torrents.retain(|row| {
                    let hash = row["hash"].as_str().unwrap_or("").to_ascii_lowercase();
                    !lowered.contains(&hash)
                });
                let removed = guard.torrents.len() < before;
                drop(guard);
                if delete_files && removed {
                    let _ = std::fs::remove_file(&source);
                }
                ("200 OK", "", "".into())
            } else {
                ("404 Not Found", "", "".into())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{response_body}",
                response_body.len()
            );
        }
    });
    (base, state)
}

#[test]
fn completed_import_removes_completed_download_and_leaves_consistent_state() {
    let _guard = test_lock();
    for remove_completed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("downloads");
        std::fs::create_dir_all(&staging).unwrap();
        let source = staging.join("fixture.mkv");
        std::fs::write(&source, vec![7u8; 256]).unwrap();
        let (base, fake) = cleanup_fixture_server(source.clone());
        let library = temp.path().join("library");
        std::fs::create_dir_all(library.join("movies")).unwrap();
        let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
        let db = database();
        db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);")
            .unwrap();
        db.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
            [library.join("movies").to_string_lossy().into_owned()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO engine_setting(key,value) VALUES('download-controls',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [json!({"removeCompleted": remove_completed}).to_string()],
        )
        .unwrap();

        // 1. Search finds the release and submits it to the (fixture) client.
        let first = soh_core::engine_runtime::tick(&db, &config).unwrap();
        assert!(
            first.contains("submitted"),
            "removeCompleted={remove_completed}: {first}"
        );
        // 2. First progress poll: the download is still in flight (50%).
        let second = soh_core::engine_runtime::tick(&db, &config).unwrap();
        assert!(
            second.contains("polled job 1"),
            "removeCompleted={remove_completed}: {second}"
        );
        let progress: f64 = db
            .query_row("SELECT progress FROM acquisition_job WHERE id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(progress, 50.0, "removeCompleted={remove_completed}");

        // 3. Second poll reports completion: the import runs, then post-import
        // cleanup runs in the same tick.
        let third = soh_core::engine_runtime::tick(&db, &config).unwrap();
        let (state, message, client_id, imported_text): (String, String, String, String) = db
            .query_row(
                "SELECT state,message,client_id,imported FROM acquisition_job WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(state, "available", "removeCompleted={remove_completed}: {third}");
        assert_eq!(client_id, "qbittorrent:gather-1");
        assert!(
            message.contains("library"),
            "removeCompleted={remove_completed}: {message}"
        );
        assert!(
            !message.contains("could not be removed"),
            "removeCompleted={remove_completed}: {message}"
        );

        // Imported file exists and matches the downloaded bytes.
        let imported: serde_json::Value = serde_json::from_str(&imported_text).unwrap();
        let files: Vec<String> = imported["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            files,
            vec!["movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv"],
            "removeCompleted={remove_completed}"
        );
        let imported_file = library.join(&files[0]);
        assert!(imported_file.is_file());
        assert_eq!(std::fs::read(&imported_file).unwrap(), vec![7u8; 256]);

        let (log, delete_requests, torrent_count) = {
            let guard = fake.lock().unwrap();
            (
                guard.log.clone(),
                guard.delete_requests.clone(),
                guard.torrents.len(),
            )
        };
        if remove_completed {
            assert!(
                third.contains("removed completed job 1 from client"),
                "cleanup note missing from tick: {third}"
            );
            assert_eq!(
                delete_requests.len(),
                1,
                "removeCompleted=true must issue exactly one client delete: {delete_requests:?}"
            );
            let delete_request = &delete_requests[0];
            assert!(
                delete_request.contains("POST /api/v2/torrents/delete"),
                "{delete_request}"
            );
            assert!(
                delete_request.contains("hashes=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
                "{delete_request}"
            );
            assert!(
                delete_request.contains("deleteFiles=true"),
                "{delete_request}"
            );
            // Cleanup first resolved the owned tag to its hash, then deleted.
            let delete_position = log
                .iter()
                .position(|line| line.contains("POST /api/v2/torrents/delete"))
                .unwrap();
            assert!(
                log[..delete_position]
                    .iter()
                    .any(|line| line.contains("GET /api/v2/torrents/info?tag=gather-1")),
                "cleanup must look up the owned tag before deleting: {log:?}"
            );
            // The client honoured the delete: queue entry gone, staged data gone.
            assert_eq!(torrent_count, 0, "completed queue entry should be gone");
            assert!(
                !source.exists(),
                "client deleteFiles=true should remove the staged download"
            );
        } else {
            assert!(
                delete_requests.is_empty(),
                "removeCompleted=false must not delete from client: {delete_requests:?}"
            );
            assert_eq!(
                torrent_count, 1,
                "removeCompleted=false must leave the client entry in place"
            );
            assert!(source.exists(), "removeCompleted=false must keep the staged download");
        }

        // 4. A further tick neither repeats cleanup nor re-imports/orphans state.
        let _ = soh_core::engine_runtime::tick(&db, &config).unwrap();
        let (state_after, delete_count_after, torrent_count_after) = {
            let guard = fake.lock().unwrap();
            let state_after: String = db
                .query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                    r.get(0)
                })
                .unwrap();
            (state_after, guard.delete_requests.len(), guard.torrents.len())
        };
        assert_eq!(state_after, "available");
        if remove_completed {
            assert_eq!(delete_count_after, 1, "cleanup must not repeat on later ticks");
            assert_eq!(torrent_count_after, 0);
        } else {
            assert_eq!(delete_count_after, 0);
            assert_eq!(torrent_count_after, 1);
        }

        // Queue/history hygiene: one job, consistent events, no orphaned rows.
        let jobs: i64 = db
            .query_row("SELECT count(*) FROM acquisition_job", [], |r| r.get(0))
            .unwrap();
        assert_eq!(jobs, 1);
        let events: i64 = db
            .query_row(
                "SELECT count(*) FROM release_history WHERE event IN ('grabbed','imported')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(events, 2, "removeCompleted={remove_completed}");
        let orphan_releases: i64 = db
            .query_row(
                "SELECT count(*) FROM acquisition_release r LEFT JOIN acquisition_job j ON j.id=r.job_id WHERE j.id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphan_releases, 0, "no release rows may outlive their job");
        let orphan_history: i64 = db
            .query_row(
                "SELECT count(*) FROM release_history h LEFT JOIN acquisition_job j ON j.id=h.job_id WHERE h.job_id IS NOT NULL AND j.id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphan_history, 0, "no history rows may outlive their job");
        let observations: i64 = db
            .query_row(
                "SELECT count(*) FROM acquisition_client_observation",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            observations, 0,
            "a clean import must not leave a missing/unreachable client observation: removeCompleted={remove_completed}"
        );
        let timing_waits: i64 = db
            .query_row("SELECT count(*) FROM acquisition_timing_wait", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            timing_waits, 0,
            "a clean import must not leave a pending timing wait: removeCompleted={remove_completed}"
        );
        let mut statement = db.prepare("PRAGMA foreign_key_check").unwrap();
        let violations = statement.query_map([], |_| Ok(())).unwrap().count();
        assert_eq!(violations, 0, "foreign_key_check must be clean");
    }
}

#[test]
fn scheduled_upgrade_finds_better_copy_replaces_owned_file_and_settles() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("upgrade.mkv");
    std::fs::write(&source, vec![7u8; 256]).unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies/Example Movie (2020)")).unwrap();
    let old_file = library.join("movies/Example Movie (2020)/Example Movie (2020).mkv");
    std::fs::write(&old_file, vec![1u8; 256]).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = Connection::open_in_memory().unwrap();
    let definition = json!({
        "source":"test","application":"radarr","implementationStatus":"custom-formats-v1",
        "acquisitionReady":true,"maxSizeGB":100,
        "videoPolicy":{"upgrades":true,"seasonPacks":false,"corrections":"ignore"},
        "profile":{"upgradeAllowed":true,"cutoff":"HD-1080p","cutoffFormatScore":0,"minUpgradeFormatScore":1,
            "items":[
                {"name":"UHD-2160p","allowed":true,"items":["WEBDL-2160p"]},
                {"name":"HD-1080p","allowed":true,"items":["WEBDL-1080p"]},
                {"name":"HD-720p","allowed":true,"items":["WEBDL-720p"]}
            ]},
        "formats":[]
    });
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog(id,kind,title,metadata,provider,provider_id) VALUES(1,'movie','Example Movie',?,'tmdb','1')",
        [json!({"year":2020,"destination":"Movies","releaseDatesProviderId":"1","releaseDatesCheckedAt":soh_core::auth::now_secs(),"regionalReleaseDates":{"US":{"physical":"2020-01-01"}},"_quality":definition}).to_string()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title','{}','0')", []).unwrap();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    let old_release = json!({"title":"Example Movie 2020 720p WEB-DL","size":1024,"protocol":"torrent","seeders":5,"guid":"old-1","provider":"Fixture","providerId":1,"url":"magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"});
    db.execute(
        "INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(10,1,'old-fp',?)",
        [old_release.to_string()],
    )
    .unwrap();
    db.execute(
        "UPDATE acquisition_job SET state='available',selected_release=10,progress=100,imported=? WHERE id=1",
        [json!({"existing":false,"root":"library","files":["movies/Example Movie (2020)/Example Movie (2020).mkv"]}).to_string()],
    )
    .unwrap();

    let first = soh_core::engine_runtime::tick(&db, &config).unwrap();
    assert!(first.contains("queued upgrade check"), "{first}");
    let (state, client, selected): (String, String, i64) = db
        .query_row(
            "SELECT state,client_id,selected_release FROM acquisition_job WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, "downloading");
    assert_eq!(client, "qbittorrent:gather-1");
    assert_ne!(selected, 10);
    let (previous, unit): (String, String) = db
        .query_row(
            "SELECT u.previous,j.unit FROM acquisition_upgrade u JOIN acquisition_job j ON j.id=u.job_id WHERE j.id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(previous.contains("\"selected_release\":10"), "{previous}");
    assert!(serde_json::from_str::<serde_json::Value>(&unit).unwrap()["_upgrade"].as_bool() == Some(true));

    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let progress: f64 = db.query_row("SELECT progress FROM acquisition_job WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(progress, 50.0);
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state, message, imported): (String, String, String) = db
        .query_row("SELECT state,message,imported FROM acquisition_job WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!(state, "available");
    assert!(message.contains("Upgraded to a better copy"), "{message}");
    assert!(imported.contains("Example Movie (2020) [WEBDL-1080p].mkv"), "{imported}");
    // The legacy pre-fix name is retired; the upgraded copy sits at the new
    // quality-qualified name inside the same movie folder.
    assert!(!old_file.exists());
    let upgraded = library.join("movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv");
    assert_eq!(std::fs::read(&upgraded).unwrap(), vec![7u8; 256]);
    let (previous_after, next_check): (Option<String>, f64) = db
        .query_row("SELECT previous,next_check FROM acquisition_upgrade WHERE job_id=1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert!(previous_after.is_none());
    assert!(next_check > 1_700_000_000.0);
    let unit_after: String = db.query_row("SELECT unit FROM acquisition_job WHERE id=1", [], |r| r.get(0)).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&unit_after).unwrap().get("_upgrade").is_none());
}

#[test]
fn scheduled_upgrade_respects_profile_cutoff() {
    let _guard = test_lock();
    let db = Connection::open_in_memory().unwrap();
    let definition = json!({
        "source":"test","application":"radarr","implementationStatus":"custom-formats-v1",
        "acquisitionReady":true,"maxSizeGB":100,
        "videoPolicy":{"upgrades":true,"seasonPacks":false,"corrections":"ignore"},
        "profile":{"upgradeAllowed":true,"cutoff":"HD-1080p","cutoffFormatScore":0,"minUpgradeFormatScore":1,
            "items":[
                {"name":"UHD-2160p","allowed":true,"items":["WEBDL-2160p"]},
                {"name":"HD-1080p","allowed":true,"items":["WEBDL-1080p"]},
                {"name":"HD-720p","allowed":true,"items":["WEBDL-720p"]}
            ]},
        "formats":[]
    });
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog(id,kind,title,metadata,provider,provider_id) VALUES(1,'movie','Example Movie',?,'tmdb','1')",
        [json!({"year":2020,"destination":"Movies","releaseDatesProviderId":"1","releaseDatesCheckedAt":soh_core::auth::now_secs(),"regionalReleaseDates":{"US":{"physical":"2020-01-01"}},"_quality":definition}).to_string()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title','{}','0')", []).unwrap();
    let release = json!({"title":"Example Movie 2020 1080p WEB-DL","size":1024,"protocol":"torrent","seeders":5,"guid":"current-1","provider":"Fixture","providerId":1,"url":"magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc"});
    db.execute("INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(10,1,'current-fp',?)", [release.to_string()]).unwrap();
    db.execute("UPDATE acquisition_job SET state='available',selected_release=10,progress=100,imported='{\"files\":[\"movies/Example Movie (2020)/Example Movie (2020).mkv\"]}' WHERE id=1", []).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let message = soh_core::engine_runtime::tick(&db, &json!({"engine":{"configured":true}})).unwrap();
    assert!(message.contains("at cutoff"), "{message}");
    let (state, selected, next_check, upgrade_message): (String, i64, f64, String) = db
        .query_row(
            "SELECT j.state,j.selected_release,u.next_check,u.message FROM acquisition_job j JOIN acquisition_upgrade u ON u.job_id=j.id WHERE j.id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(state, "available");
    assert_eq!(selected, 10);
    assert!(next_check > now + 20000.0, "{next_check} {now}");
    assert!(upgrade_message.contains("cutoff"), "{upgrade_message}");
}

#[test]
fn failed_download_rejects_release_and_retries_job() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(
        stage,
        temp.path().join("missing").to_string_lossy().into_owned(),
        true,
    );
    let config = json!({"engine":{"configured":true},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads"}}});
    let db = database();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state,rejected): (String,i64) = db.query_row("SELECT j.state,r.rejected FROM acquisition_job j JOIN acquisition_release r ON r.id=j.selected_release WHERE j.id=1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(state, "retrying");
    assert_eq!(rejected, 1);
}

#[test]
fn sabnzbd_addurl_and_history_completion_use_fixture_api() {
    let _guard = test_lock();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let server_calls = calls.clone();
    thread::spawn(move || {
        for stream in listener.incoming().take(4) {
            let mut stream = stream.unwrap();
            let _ = read_request(&mut stream);
            let call = server_calls.fetch_add(1, Ordering::SeqCst);
            let body = if call == 0 {
            json!({"status":true,"nzo_ids":["sab-123"]})
        } else if call == 1 {
            json!({"queue":{"slots":[]}})
        } else {
            json!({"history":{"slots":[{"nzo_id":"sab-123","status":"Completed","storage":"/downloads/done"}]}})
        }.to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let config = json!({"download_clients":{"sabnzbd":{"url":base,"api_key":"secret"}}});
    let release = json!({"protocol":"usenet","url":format!("{base}/api/v1/download/1")});
    let identity = soh_core::engine_clients::submit(&config, &release, 9).unwrap();
    assert_eq!(identity, "sabnzbd:sab-123");
    let progress = soh_core::engine_clients::progress(&config, &identity).unwrap();
    assert_eq!(progress["state"], "importing");
    assert_eq!(progress["path"], "/downloads/done");
}

#[test]
fn sab_queue_lists_owned_jobs_and_actions_reach_client() {
    let _guard = test_lock();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorded = seen.clone();
    let server = thread::spawn(move || {
        for stream in listener.incoming().take(3) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("").to_string();
            recorded.lock().unwrap().push(first);
            let body = if request.contains("mode=queue") && !request.contains("name=") {
                json!({"queue":{"slots":[
                    {"nzo_id":"SAB123","filename":"Stories on Hand-9","status":"Downloading","percentage":"42.5","mb":"1024.0","mbleft":"588.8","timeleft":"0:05:00","category":"gather","priority":"Normal"},
                    {"nzo_id":"OTHER1","filename":"Someone.Else.nzb","status":"Downloading","percentage":"10","mb":"10","mbleft":"9","timeleft":"0:00:10","category":"other","priority":"Normal"}
                ]}}).to_string()
            } else {
                json!({"status": true}).to_string()
            };
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let config = json!({"download_clients":{"sabnzbd":{"url":base,"api_key":"secret"}}});
    let queue = soh_core::engine_clients::queue(&config);
    assert_eq!(queue["clients"]["sabnzbd"]["ok"], json!(true), "{queue}");
    let items = queue["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{queue}");
    assert_eq!(items[0]["id"], json!("SAB123"));
    assert_eq!(items[0]["name"], json!("Stories on Hand-9"));
    assert_eq!(items[0]["progress"], json!(42.5));
    assert_eq!(items[0]["sizeBytes"], json!(1073741824i64));

    soh_core::engine_clients::queue_action(&config, "sabnzbd", "SAB123", "pause").unwrap();
    soh_core::engine_clients::queue_action(&config, "sabnzbd", "SAB123", "remove").unwrap();
    server.join().unwrap();
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(requests[1].contains("name=pause") && requests[1].contains("value=SAB123"), "{:?}", requests[1]);
    assert!(requests[2].contains("name=delete") && requests[2].contains("del_files=1"), "{:?}", requests[2]);
}

#[test]
fn completed_import_applies_configured_sidecars() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fixture.mkv");
    std::fs::write(&source, vec![7u8; 256]).unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO engine_setting(key,value) VALUES('import-metadata-settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [json!({"mediaSidecars":true,"players":["plex"],"sidecarKinds":["nfo","plexmatch"]}).to_string()],
    )
    .unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state, imported): (String, String) = db
        .query_row(
            "SELECT state,imported FROM acquisition_job WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "available");
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    assert_eq!(imported["metadata"]["notices"], json!([]));
    assert_eq!(imported["metadata"]["applied"].as_array().unwrap().len(), 2);
    let folder = library.join("movies/Example Movie (2020)");
    let nfo = std::fs::read_to_string(folder.join("Example Movie (2020) [WEBDL-1080p].nfo")).unwrap();
    assert!(nfo.contains("Generated by Stories on Hand"), "{nfo}");
    assert!(folder.join("Example Movie (2020) [WEBDL-1080p].plexmatch").is_file());
}

#[test]
fn completed_import_copies_configured_extra_file_extensions() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fixture.mkv");
    std::fs::write(&source, vec![7u8; 256]).unwrap();
    std::fs::write(staging.join("fixture.lrc"), b"[00:01.00]la la la").unwrap();
    std::fs::write(staging.join("fixture.en.lrc"), b"[00:02.00]en").unwrap();
    std::fs::write(staging.join("fixture.nfo"), b"not in the configured list").unwrap();
    std::fs::write(staging.join("Other.lrc"), b"different basename").unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    let mut naming = soh_core::naming::defaults();
    naming["extraFileExtensions"] = json!(["lrc"]);
    let naming = soh_core::naming::validate(&naming).unwrap();
    db.execute_batch("CREATE TABLE IF NOT EXISTS media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)").unwrap();
    db.execute(
        "INSERT INTO media_naming(id,settings) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
        [naming.to_string()],
    )
    .unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state, imported): (String, String) = db
        .query_row(
            "SELECT state,imported FROM acquisition_job WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "available");
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    let folder = library.join("movies/Example Movie (2020)");
    let target = folder.join("Example Movie (2020) [WEBDL-1080p].mkv");
    assert!(target.is_file(), "{imported}");
    // Configured extra-file extensions are copied beside the renamed import,
    // preserving the companion suffix; unconfigured or unrelated files are not.
    let lrc = folder.join("Example Movie (2020) [WEBDL-1080p].lrc");
    assert_eq!(std::fs::read(&lrc).unwrap(), b"[00:01.00]la la la");
    let en_lrc = folder.join("Example Movie (2020) [WEBDL-1080p].en.lrc");
    assert_eq!(std::fs::read(&en_lrc).unwrap(), b"[00:02.00]en");
    assert!(!folder.join("Example Movie (2020) [WEBDL-1080p].nfo").exists());
    assert!(!folder.join("Other.lrc").exists());
}

#[cfg(unix)]
#[test]
fn completed_import_hardlinks_source_and_applies_permission_bits() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fixture.mkv");
    std::fs::write(&source, vec![9u8; 256]).unwrap();
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO engine_setting(key,value) VALUES('import-metadata-settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [json!({"linkMode":"hardlink","filePermissions":"0640"}).to_string()],
    )
    .unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state, imported): (String, String) = db
        .query_row(
            "SELECT state,imported FROM acquisition_job WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "available");
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    assert_eq!(imported["metadata"]["notices"], json!([]), "{imported}");
    let target = library.join("movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv");
    assert!(target.is_file());
    // Hardlink mode shares the source inode; permission bits apply to both.
    assert_eq!(
        std::fs::metadata(&source).unwrap().ino(),
        std::fs::metadata(&target).unwrap().ino()
    );
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(std::fs::read(&source).unwrap(), vec![9u8; 256]);
}

#[cfg(unix)]
#[test]
fn completed_import_applies_ownership_and_records_failure_notices() {
    use std::os::unix::fs::MetadataExt;
    let _guard = test_lock();
    let run = |settings: serde_json::Value| -> (String, serde_json::Value, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("downloads");
        std::fs::create_dir_all(&staging).unwrap();
        let source = staging.join("fixture.mkv");
        std::fs::write(&source, vec![8u8; 256]).unwrap();
        let stage = Arc::new(AtomicUsize::new(0));
        let base = fixture(stage, source.to_string_lossy().into_owned(), false);
        let library = temp.path().join("library");
        std::fs::create_dir_all(library.join("movies")).unwrap();
        let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
        let db = database();
        db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
        db.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
            [library.join("movies").to_string_lossy().into_owned()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO engine_setting(key,value) VALUES('import-metadata-settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [settings.to_string()],
        )
        .unwrap();
        for _ in 0..3 {
            soh_core::engine_runtime::tick(&db, &config).unwrap();
        }
        let (state, imported): (String, String) = db
            .query_row(
                "SELECT state,imported FROM acquisition_job WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "available");
        let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
        (state, imported, temp)
    };

    // Setting ownership to the current uid/gid succeeds without notices.
    let probe = tempfile::tempdir().unwrap();
    let uid = std::fs::metadata(probe.path()).unwrap().uid();
    let gid = std::fs::metadata(probe.path()).unwrap().gid();
    let (_, imported, temp) = run(json!({"fileUid": uid, "fileGid": gid}));
    assert_eq!(imported["metadata"]["notices"], json!([]), "{imported}");
    assert_eq!(imported["metadata"]["applied"], json!([]));
    let target = temp.path().join("library/movies/Example Movie (2020)/Example Movie (2020) [WEBDL-1080p].mkv");
    assert_eq!(std::fs::metadata(&target).unwrap().uid(), uid);
    assert_eq!(std::fs::metadata(&target).unwrap().gid(), gid);

    // A refused ownership change is recorded as a notice, not a failed import.
    if uid != 0 {
        let (state, imported, _temp) = run(json!({"fileUid": 0, "fileGid": 0}));
        assert_eq!(state, "available");
        let notices = imported["metadata"]["notices"].as_array().unwrap();
        assert!(
            notices.iter().any(|notice| notice
                .as_str()
                .is_some_and(|text| text.contains("Could not change ownership"))),
            "{imported}"
        );
    }
}

#[test]
fn future_release_is_never_searched_until_the_date_passes() {
    let _guard = test_lock();
    let searches = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let counter = searches.clone();
    thread::spawn(move || {
        for stream in listener.incoming().take(20) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("");
            let (status, headers, body) = if first.contains("/api/v1/search") {
                counter.fetch_add(1, Ordering::SeqCst);
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    "[]".to_string(),
                )
            } else {
                ("404 Not Found", "", String::new())
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let today = soh_core::calendar::today_utc();
    let future = soh_core::calendar::add_days(&today, 40).unwrap();
    let past = soh_core::calendar::add_days(&today, -1).unwrap();
    let db = database();
    let metadata = |date: &str| {
        json!({
            "year": 2027, "destination": "Movies", "title": "Future Movie",
            "releaseDatesProviderId":"1", "releaseDatesCheckedAt":soh_core::auth::now_secs(),
            "regionalReleaseDates": {"US": {"physical": date}},
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080], "targetSizeGB": [0.1, 1.0]}
        })
        .to_string()
    };
    db.execute(
        "UPDATE catalog SET metadata=? WHERE id=1",
        [metadata(&future)],
    )
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({
        "engine": {"configured": true, "import_mode": "shared-library", "library_root": library, "library_write_roots": [library]},
        "indexer_connector": {"url": base, "api_key": "secret"}
    });

    let first = soh_core::engine_runtime::tick(&db, &config).unwrap();
    println!("RELEASE GATE PROOF: tick 1 with release date {future}: {first}; prowlarr search requests = {}", searches.load(Ordering::SeqCst));
    assert!(first.contains("parked"), "{first}");
    assert_eq!(searches.load(Ordering::SeqCst), 0, "no provider search for an unreleased title");
    let (state, message): (String, String) = db
        .query_row("SELECT state,message FROM acquisition_job WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(state, "unreleased");
    assert!(message.contains("Not released yet"), "{message}");
    assert!(message.contains(&future), "{message}");
    let releases: i64 = db
        .query_row("SELECT count(*) FROM acquisition_release", [], |r| r.get(0))
        .unwrap();
    assert_eq!(releases, 0, "nothing was grabbed");

    // Once the release date passes the job is promoted and searched normally.
    db.execute(
        "UPDATE catalog SET metadata=? WHERE id=1",
        [metadata(&past)],
    )
    .unwrap();
    let second = soh_core::engine_runtime::tick(&db, &config).unwrap();
    println!("RELEASE GATE PROOF: tick 2 with release date {past}: {second}; prowlarr search requests = {}", searches.load(Ordering::SeqCst));
    assert!(second.contains("released"), "{second}");
    assert!(searches.load(Ordering::SeqCst) >= 1, "search ran after release");
    let state: String = db
        .query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_ne!(state, "unreleased", "job left the release gate: {state}");
}

fn multi_season_pack_manifest(seasons: &[(i64, i64)]) -> serde_json::Value {
    let mut rows = Vec::new();
    for (season, episodes) in seasons {
        for episode in 1..=*episodes {
            rows.push(json!({"season": season, "episode": episode}));
        }
    }
    json!({"season": seasons.first().map(|(season, _)| *season).unwrap_or(1), "_pack": rows})
}

/// Drive one completed multi-season pack download through the real import path.
fn run_pack_import(
    files: &[&str],
    manifest: serde_json::Value,
) -> (String, String, String, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    let download = staging.join("Severance.S01-S03.1080p.WEB-DL");
    std::fs::create_dir_all(&download).unwrap();
    for name in files {
        std::fs::write(download.join(name), vec![5u8; 256]).unwrap();
    }
    let base = release_fixture(
        "Severance S01-S03 1080p WEB-DL",
        download.to_string_lossy().into_owned(),
    );
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("tv")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog VALUES(1,'tv','Severance',?)",
        [json!({
            "kind": "tv", "title": "Severance", "year": 2022, "tvdbId": 100, "tmdbId": 100,
            "destination": "TV",
            "seasonList": [
                {"number": 1, "episodeCount": 3}, {"number": 2, "episodeCount": 3}, {"number": 3, "episodeCount": 3}
            ],
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080], "targetSizeGB": [0.1, 1.0]}
        })
        .to_string()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('TV',?,'tv')",
        [library.join("tv").to_string_lossy().into_owned()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'season-pack:1-3',?,'0')",
        [manifest.to_string()],
    )
    .unwrap();
    let release = json!({"title":"Severance S01-S03 1080p WEB-DL","size":1024,"protocol":"torrent","seeders":5,"guid":"release-1","provider":"Fixture","providerId":1,"url":"magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"});
    db.execute(
        "INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(1,1,'fp',?)",
        [release.to_string()],
    )
    .unwrap();
    db.execute(
        "UPDATE acquisition_job SET state='downloading',client_id='qbittorrent:gather-1',selected_release=1,progress=50 WHERE id=1",
        [],
    )
    .unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let (state, message, imported): (String, String, Option<String>) = db
        .query_row(
            "SELECT state,message,imported FROM acquisition_job WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    (state, message, imported.unwrap_or_default(), temp)
}

#[test]
fn multi_season_pack_import_routes_each_file_to_its_season_folder() {
    let _guard = test_lock();
    let manifest = multi_season_pack_manifest(&[(1, 3), (2, 3), (3, 3)]);
    let (state, message, imported, temp) = run_pack_import(
        &[
            "Severance.S01E01.1080p.mkv",
            "Severance.S02E02.1080p.mkv",
            "Severance.S03E03.1080p.mkv",
        ],
        manifest,
    );
    assert_eq!(state, "available", "{message}");
    let series = temp.path().join("library/tv/Severance (2022)");
    for (season, episode) in [(1, 1), (2, 2), (3, 3)] {
        let folder = series.join(format!("Season {season:02}"));
        let names: Vec<String> = std::fs::read_dir(&folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        assert_eq!(names.len(), 1, "{}: {names:?}", folder.display());
        assert!(
            names[0].contains(&format!("S{season:02}E{episode:02}")),
            "{names:?}"
        );
        assert!(folder.join(&names[0]).is_file());
    }
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    let files = imported["files"].as_array().unwrap();
    assert_eq!(files.len(), 3, "{imported}");
    for season in 1..=3 {
        assert!(
            files
                .iter()
                .any(|file| file.as_str().is_some_and(|path| path.contains(&format!("Season {season:02}/")))),
            "{imported}"
        );
    }
    assert_eq!(std::fs::read_dir(&series).unwrap().count(), 3);
}

#[test]
fn multi_season_pack_import_rejects_an_ambiguous_file_mapping() {
    let _guard = test_lock();
    let manifest = multi_season_pack_manifest(&[(1, 2), (2, 2)]);
    let (state, message, _imported, _temp) = run_pack_import(
        &["Severance.S01E01.1080p.mkv", "Severance.S01E01.S02E01.1080p.mkv"],
        manifest,
    );
    assert_eq!(state, "blocked");
    assert!(
        message.contains(
            "Could not match Severance.S01E01.S02E01.1080p.mkv to exactly one episode in this season pack"
        ),
        "{message}"
    );
    assert!(message.contains("Rename it to include SxxExx"), "{message}");
}

fn release_fixture(release_title: &str, completed: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let title = release_title.to_string();
    thread::spawn(move || {
        for stream in listener.incoming().take(60) {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let first = request.lines().next().unwrap_or("");
            let (status, headers, body) = if first.contains("/api/v1/search") {
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!([{"protocol":"torrent","magnetUrl":"magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":title,"guid":"release-1","indexer":"Fixture","indexerId":1,"size":1024,"seeders":5,"infoHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]).to_string(),
                )
            } else if first.contains("/api/v2/auth/login") {
                ("200 OK", "Set-Cookie: ***\r\n", "Ok.".into())
            } else if first.contains("/api/v2/torrents/add") {
                ("200 OK", "", "Ok.".into())
            } else if first.contains("/api/v2/torrents/info") {
                (
                    "200 OK",
                    "Content-Type: application/json\r\n",
                    json!([{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","category":"gather","tags":"gather-1","progress":1.0,"state":"uploading","eta":0,"content_path":completed}]).to_string(),
                )
            } else {
                ("404 Not Found", "", "".into())
            };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len());
        }
    });
    base
}

#[test]
fn import_places_extras_in_subfolders_and_reimport_is_idempotent() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    let download = staging.join("The.Odyssey.2026.1080p.WEB-DL");
    std::fs::create_dir_all(download.join("featurettes")).unwrap();
    std::fs::create_dir_all(download.join("behind the scenes")).unwrap();
    std::fs::create_dir_all(download.join("other")).unwrap();
    std::fs::create_dir_all(download.join("trailers")).unwrap();
    std::fs::write(download.join("The.Odyssey.2026.1080p.WEB-DL.mkv"), vec![3u8; 1200]).unwrap();
    std::fs::write(download.join("featurettes/Making the Wave.mkv"), vec![3u8; 300]).unwrap();
    std::fs::write(download.join("behind the scenes/Set visit.mkv"), vec![3u8; 300]).unwrap();
    std::fs::write(download.join("other/Clip reel.mkv"), vec![3u8; 300]).unwrap();
    std::fs::write(download.join("trailers/Official trailer.mkv"), vec![3u8; 300]).unwrap();
    let base = release_fixture("The Odyssey 2026 1080p WEB-DL", download.to_string_lossy().into_owned());
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog(id,kind,title,metadata,provider,provider_id) VALUES(1,'movie','The Odyssey',?,'tmdb','1')",
        [json!({"year":2026,"destination":"Movies","imdbId":"tt33764258","releaseDatesProviderId":"1","releaseDatesCheckedAt":soh_core::auth::now_secs(),"regionalReleaseDates":{"US":{"physical":"2026-01-01"}},"_quality":{"preferredResolution":1080,"allowedResolutions":[1080],"targetSizeGB":[0.1,1.0]}}).to_string()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title','{}','0')", []).unwrap();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();

    for _ in 0..4 {
        soh_core::engine_runtime::tick(&db, &config).unwrap();
    }
    let (state, imported): (String, String) = db
        .query_row("SELECT state,imported FROM acquisition_job WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(state, "available", "{imported}");
    let folder = library.join("movies/The Odyssey (2026)");
    let main = folder.join("The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p].mkv");
    assert!(main.is_file(), "{}", folder.display());
    assert!(folder.join("featurettes/Making the Wave.mkv").is_file());
    assert!(folder.join("behind the scenes/Set visit.mkv").is_file());
    assert!(folder.join("other/Clip reel.mkv").is_file());
    assert!(folder.join("trailers/Official trailer.mkv").is_file());
    let root_videos = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .count();
    assert_eq!(root_videos, 1, "extras must never sit at the movie folder root");
    assert_eq!(std::fs::read_dir(library.join("movies")).unwrap().count(), 1);
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    let files = imported["files"].as_array().unwrap();
    assert_eq!(files.len(), 5, "{imported}");
    assert!(files.iter().any(|f| f.as_str().is_some_and(|p| p.contains("/featurettes/"))));

    // Re-importing the same item is idempotent: no second folder, no second file.
    db.execute("UPDATE acquisition_job SET state='downloading' WHERE id=1", []).unwrap();
    for _ in 0..4 {
        soh_core::engine_runtime::tick(&db, &config).unwrap();
    }
    let state: String = db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "available");
    assert_eq!(std::fs::read_dir(library.join("movies")).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&folder).unwrap().flatten().filter(|e| e.path().is_file()).count(), 1);
    assert_eq!(std::fs::read_dir(folder.join("featurettes")).unwrap().count(), 1);

    // A 4K variant lands as a VERSION beside the main file, one movie folder.
    db.execute(
        "UPDATE acquisition_job SET state='downloading', unit=? WHERE id=1",
        [json!({"_requestOptions":{"variant":"4k"}}).to_string()],
    )
    .unwrap();
    for _ in 0..4 {
        soh_core::engine_runtime::tick(&db, &config).unwrap();
    }
    let state: String = db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "available");
    let version = folder.join("The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p] - 2160p.mkv");
    assert!(version.is_file(), "{}", version.display());
    let root_videos = std::fs::read_dir(&folder).unwrap().flatten().filter(|e| e.path().is_file()).count();
    assert_eq!(root_videos, 2);
    assert_eq!(std::fs::read_dir(library.join("movies")).unwrap().count(), 1);
    let leftovers: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.contains("soh-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}


#[test]
fn import_applies_evaluated_release_group_custom_format_and_edition_naming_tokens() {
    let _guard = test_lock();
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = staging.join("Example.Movie.2020.Extended.1080p.WEB-DL-FLUX.mkv");
    std::fs::write(&source, vec![9u8; 512]).unwrap();
    let base = release_fixture(
        "Example.Movie.2020.Extended.1080p.WEB-DL-FLUX",
        staging.to_string_lossy().into_owned(),
    );
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT,provider_id TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    let definition = json!({
        "preferredResolution": 1080, "allowedResolutions": [1080], "targetSizeGB": [0.1, 1.0],
        "formats": [{"id": "custom:1", "name": "FLUX Group", "score": 40,
            "specifications": [{"implementation": "ReleaseTitleSpecification", "negate": false,
                                 "required": false, "fields": {"value": "(?i)FLUX"}}]}]
    });
    db.execute(
        "INSERT INTO catalog(id,kind,title,metadata,provider,provider_id) VALUES(1,'movie','Example Movie',?,'tmdb','1')",
        [json!({"year":2020,"destination":"Movies","releaseDatesProviderId":"1","releaseDatesCheckedAt":soh_core::auth::now_secs(),"regionalReleaseDates":{"US":{"physical":"2020-01-01"}},"_quality":definition}).to_string()],
    )
    .unwrap();
    db.execute_batch("INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    let mut naming_settings = soh_core::naming::defaults();
    naming_settings["movieFile"] = json!("{Movie Title} ({Release Year}) [{Edition Tags}] [{Release Group}] [{Custom Formats}] [{Quality Full}]");
    db.execute_batch("CREATE TABLE media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)").unwrap();
    db.execute("INSERT INTO media_naming VALUES(1,?)", [naming_settings.to_string()]).unwrap();
    db.execute(
        "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title',?,'0')",
        [json!({"_requestOptions": {"edition": "extended"}}).to_string()],
    )
    .unwrap();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    for _ in 0..4 {
        soh_core::engine_runtime::tick(&db, &config).unwrap();
    }
    let (state, imported): (String, String) = db
        .query_row("SELECT state,imported FROM acquisition_job WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(state, "available", "{imported}");
    let expected = library.join(
        "movies/Example Movie (2020)/Example Movie (2020) [Extended Edition] [FLUX] [FLUX Group] [WEBDL-1080p] - Extended Edition.mkv",
    );
    assert!(expected.is_file(), "expected {expected:?}; imported: {imported}");
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    let files = imported["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f.as_str().is_some_and(|p| p.contains("[Extended Edition] [FLUX] [FLUX Group]"))), "{imported}");
}


const MEDIAINFO_TEMPLATE: &str =
    "{Movie Title} [{MediaInfo VideoCodec} {MediaInfo AudioCodec} {MediaInfo AudioChannels}]";

fn has_media_tools() -> bool {
    std::process::Command::new("ffmpeg").arg("-version").output().is_ok()
        && std::process::Command::new("ffprobe").arg("-version").output().is_ok()
}

/// Real H.264 8-bit + E-AC-3 5.1 (English) fixture for measured MediaInfo tokens.
fn media_naming_fixture(dir: &std::path::Path) -> std::path::PathBuf {
    let media = dir.join("fixture.mkv");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v", "error", "-y",
            "-f", "lavfi", "-i", "color=black:s=160x90:r=1:d=2",
            "-f", "lavfi", "-i", "sine=frequency=420:duration=2",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "eac3", "-ac", "6", "-channel_layout", "5.1",
            "-metadata:s:a:0", "language=eng",
        ])
        .arg(&media)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not generate the media fixture");
    media
}

fn set_mediainfo_naming(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS media_naming(id INTEGER PRIMARY KEY CHECK(id=1),settings TEXT NOT NULL)",
    )
    .unwrap();
    db.execute(
        "INSERT INTO media_naming(id,settings) VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
        [json!({"movieFile": MEDIAINFO_TEMPLATE}).to_string()],
    )
    .unwrap();
}

fn mediainfo_config(base: &str, library: &std::path::Path, staging: &std::path::Path) -> serde_json::Value {
    json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}})
}

struct ProbeEnv {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl ProbeEnv {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let previous = std::env::var_os(key);
        // SAFETY: engine runtime tests are serialized by `test_lock`.
        unsafe { std::env::set_var(key, value) };
        Self { key, previous }
    }
}

impl Drop for ProbeEnv {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => unsafe { std::env::set_var(self.key, value) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
}

#[test]
fn mediainfo_naming_renders_measured_streams_and_persists_after_reopen() {
    let _guard = test_lock();
    if !has_media_tools() {
        eprintln!("skipping: ffmpeg/ffprobe is not installed");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("downloads");
    std::fs::create_dir_all(&staging).unwrap();
    let source = media_naming_fixture(&staging);
    let stage = Arc::new(AtomicUsize::new(0));
    let base = fixture(stage, source.to_string_lossy().into_owned(), false);
    let library = temp.path().join("library");
    std::fs::create_dir_all(library.join("movies")).unwrap();
    let config = mediainfo_config(&base, &library, &staging);
    let db_path = temp.path().join("gather.sqlite3");
    let db = database_at(&db_path);
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
    db.execute(
        "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
        [library.join("movies").to_string_lossy().into_owned()],
    )
    .unwrap();
    set_mediainfo_naming(&db);
    // The probe itself is bounded well below three seconds on this fixture.
    let direct_probe = soh_core::media_probe::probe(&source);
    assert!(direct_probe.metadata.is_some(), "probe measured nothing");
    assert!(
        direct_probe.elapsed_ms < 3_000,
        "probe took {} ms",
        direct_probe.elapsed_ms
    );

    soh_core::engine_runtime::tick(&db, &config).unwrap();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let started = std::time::Instant::now();
    soh_core::engine_runtime::tick(&db, &config).unwrap();
    let import_elapsed = started.elapsed();

    let (state, imported): (String, String) = db
        .query_row("SELECT state,imported FROM acquisition_job WHERE id=1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(state, "available");
    let imported: serde_json::Value = serde_json::from_str(&imported).unwrap();
    let relative = "movies/Example Movie (2020)/Example Movie [H.264 DDP 5.1].mkv";
    assert_eq!(imported["files"], json!([relative]), "{imported}");
    assert!(library.join(relative).is_file(), "{}", library.join(relative).display());
    assert_eq!(imported["metadata"]["notices"], json!([]), "{imported}");
    let info = &imported["mediaInfo"][relative];
    assert_eq!(info["videoCodec"], json!("H.264"), "{imported}");
    assert_eq!(info["videoBitDepth"], json!("8"), "{imported}");
    assert_eq!(info["audioCodec"], json!("DDP"), "{imported}");
    assert_eq!(info["audioChannels"], json!("5.1"), "{imported}");
    assert_eq!(info["audioLanguages"], json!(["EN"]), "{imported}");
    // The import tick (probe included) stays bounded; 15 s is the guard against
    // an unbounded wait under a busy build host, while the probe timeout is 3 s.
    assert!(
        import_elapsed < std::time::Duration::from_secs(15),
        "import tick with probe took {import_elapsed:?}"
    );
    drop(db);

    // Reopen the database: the imported record still carries the measured
    // stream metadata and naming renders the same values again.
    let reopened = Connection::open(&db_path).unwrap();
    let imported_text: String = reopened
        .query_row("SELECT imported FROM acquisition_job WHERE id=1", [], |row| row.get(0))
        .unwrap();
    let stored: serde_json::Value = serde_json::from_str(&imported_text).unwrap();
    assert_eq!(stored["mediaInfo"][relative]["audioCodec"], json!("DDP"));
    let item = json!({"kind": "movie", "title": "Example Movie", "year": 2020});
    let naming_item = soh_core::media_probe::naming_item_with_stored(&item, &stored, relative);
    assert_eq!(naming_item["_namingMetadata"]["videoCodec"], json!("H.264"));
    let values = soh_core::naming::values(&naming_item, &json!({}), Some("fixture"));
    let options = soh_core::naming::defaults();
    let (stem, missing) = soh_core::naming::render(MEDIAINFO_TEMPLATE, &values, &options).unwrap();
    assert_eq!(stem, "Example Movie [H.264 DDP 5.1]");
    assert!(missing.is_empty(), "{missing:?}");
    let (full, _) = soh_core::naming::render("{MediaInfo Full}", &values, &options).unwrap();
    assert_eq!(full, "H.264 DDP 5.1 EN");
    let (parts, _) = soh_core::naming::render(
        "{MediaInfo VideoCodec} {MediaInfo VideoBitDepth} {MediaInfo AudioCodec} {MediaInfo AudioChannels} {MediaInfo AudioLanguages}",
        &values,
        &options,
    )
    .unwrap();
    assert_eq!(parts, "H.264 8 DDP 5.1 EN");
    eprintln!(
        "media probe measured in {} ms; import tick measured in {import_elapsed:?}",
        direct_probe.elapsed_ms
    );
}

#[test]
fn mediainfo_naming_missing_or_broken_probe_keeps_import_and_records_notice() {
    let _guard = test_lock();
    if !has_media_tools() {
        eprintln!("skipping: ffmpeg/ffprobe is not installed");
        return;
    }
    let run = |tool: &str| -> (String, serde_json::Value, String, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("downloads");
        std::fs::create_dir_all(&staging).unwrap();
        let source = media_naming_fixture(&staging);
        let stage = Arc::new(AtomicUsize::new(0));
        let base = fixture(stage, source.to_string_lossy().into_owned(), false);
        let library = temp.path().join("library");
        std::fs::create_dir_all(library.join("movies")).unwrap();
        let config = mediainfo_config(&base, &library, &staging);
        let db = database();
        db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT);").unwrap();
        db.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Movies',?,'movie')",
            [library.join("movies").to_string_lossy().into_owned()],
        )
        .unwrap();
        set_mediainfo_naming(&db);
        let _env = ProbeEnv::set("SOH_FFPROBE", std::ffi::OsStr::new(tool));
        for _ in 0..3 {
            soh_core::engine_runtime::tick(&db, &config).unwrap();
        }
        let read = |db: &Connection| -> (String, String, String) {
            db.query_row("SELECT state,message,imported FROM acquisition_job WHERE id=1", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
        };
        let (state, message, imported_text) = read(&db);
        // A later tick must not retry the probe or alter the finished import.
        soh_core::engine_runtime::tick(&db, &config).unwrap();
        let (again_state, again_message, again_imported) = read(&db);
        assert_eq!(state, "available");
        assert_eq!(again_state, state);
        assert_eq!(again_message, message, "job message changed after another tick");
        let imported: serde_json::Value = serde_json::from_str(&imported_text).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&again_imported).unwrap(),
            imported,
            "job record changed after another tick"
        );
        (state, imported, message, temp)
    };

    let (state, imported, message, temp) = run("/nonexistent/soh-ffprobe");
    assert_eq!(state, "available");
    assert_eq!(
        imported["files"],
        json!(["movies/Example Movie (2020)/Example Movie.mkv"]),
        "brackets collapse when probe output is missing: {imported}"
    );
    assert!(temp
        .path()
        .join("library/movies/Example Movie (2020)/Example Movie.mkv")
        .is_file());
    assert_eq!(imported["mediaInfo"], json!({}), "{imported}");
    let notices = imported["metadata"]["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1, "{imported}");
    assert!(
        notices[0].as_str().unwrap().contains("ffprobe is not available"),
        "{imported}"
    );
    assert!(
        message.contains("1 automatic metadata step(s) were skipped"),
        "{message}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script_dir = tempfile::tempdir().unwrap();
        let script = script_dir.path().join("broken-ffprobe");
        std::fs::write(&script, "#!/bin/sh\necho broken >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (state, imported, _message, temp) = run(script.to_str().unwrap());
        assert_eq!(state, "available");
        assert_eq!(
            imported["files"],
            json!(["movies/Example Movie (2020)/Example Movie.mkv"]),
            "{imported}"
        );
        assert!(temp
            .path()
            .join("library/movies/Example Movie (2020)/Example Movie.mkv")
            .is_file());
        let notices = imported["metadata"]["notices"].as_array().unwrap();
        assert_eq!(notices.len(), 1, "{imported}");
        assert!(
            notices[0].as_str().unwrap().contains("ffprobe exited with status 3"),
            "{imported}"
        );
    }
}