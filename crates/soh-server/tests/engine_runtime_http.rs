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

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER); INSERT INTO catalog VALUES(1,'movie','Example Movie','{\"year\":2020,\"destination\":\"Movies\",\"_quality\":{\"preferredResolution\":1080,\"allowedResolutions\":[1080],\"targetSizeGB\":[0.1,1.0]}}'); INSERT INTO request VALUES(1,1);").unwrap();
    soh_core::engine::initialize(&db).unwrap();
    soh_core::engine::set_downloads_enabled(&db, true).unwrap();
    db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated) VALUES(1,1,'title','{}','0')", []).unwrap();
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
    let config = json!({"engine":{"configured":true,"import_mode":"shared-library","library_root":library,"library_write_roots":[library]},"indexer_connector":{"url":base,"api_key":"secret"},"download_clients":{"qbittorrent":{"url":base,"username":"user","password":"secret","save_path":"/downloads","remote_download_root":staging,"local_download_root":staging}}});
    let db = database();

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
        .join("Movies/Example Movie (2020)/Example Movie (2020).mkv")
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
