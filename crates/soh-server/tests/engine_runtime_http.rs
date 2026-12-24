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
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER); INSERT INTO catalog VALUES(1,'movie','Example Movie','{\"year\":2020,\"destination\":\"Movies\",\"regionalReleaseDates\":{\"US\":{\"cinema\":\"2020-01-01\"}},\"_quality\":{\"preferredResolution\":1080,\"allowedResolutions\":[1080],\"targetSizeGB\":[0.1,1.0]}}'); INSERT INTO request VALUES(1,1);").unwrap();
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
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog VALUES(1,'movie','Example Movie',?)",
        [json!({"year":2020,"destination":"Movies","regionalReleaseDates":{"US":{"cinema":"2020-01-01"}},"_quality":definition}).to_string()],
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
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog VALUES(1,'movie','Example Movie',?)",
        [json!({"year":2020,"destination":"Movies","_quality":definition}).to_string()],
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
            "regionalReleaseDates": {"US": {"cinema": date}},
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
    db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER); CREATE TABLE release_history(id INTEGER PRIMARY KEY AUTOINCREMENT,catalog_id INTEGER,job_id INTEGER,fingerprint TEXT,title TEXT,provider TEXT,protocol TEXT,event TEXT,created_at INTEGER); CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);").unwrap();
    db.execute(
        "INSERT INTO catalog VALUES(1,'movie','The Odyssey',?)",
        [json!({"year":2026,"destination":"Movies","imdbId":"tt33764258","regionalReleaseDates":{"US":{"cinema":"2026-01-01"}},"_quality":{"preferredResolution":1080,"allowedResolutions":[1080],"targetSizeGB":[0.1,1.0]}}).to_string()],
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
