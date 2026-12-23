use serde_json::json;
use soh_core::{Config, Db};
use soh_server::workers::tick_once;
use std::io::{Read, Write};

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = match stream.read(&mut tmp) { Ok(0) => break, Ok(n) => n, Err(_) => break };
        buf.extend_from_slice(&tmp[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(pos) = text.find("\r\n\r\n") {
            let head = &text[..pos];
            if let Some(cl) = head.lines().find_map(|line| {
                let lower = line.to_ascii_lowercase();
                lower.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())
            }) {
                if buf.len() >= pos + 4 + cl { break; }
            } else { break; }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn fixture(extra: serde_json::Value) -> (tempfile::TempDir, Config, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize(conn)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
        )?;
        Ok(())
    })
    .unwrap();
    let mut value = json!({"public_url":"http://localhost","session_secret":"0123456789abcdef0123456789abcdef","owner":{"username":"owner","password_hash":"pbkdf2:sha256$1$x$y"},"data_dir":dir.path()});
    if let (Some(target), Some(source)) = (value.as_object_mut(), extra.as_object()) {
        for (k, v) in source {
            target.insert(k.clone(), v.clone());
        }
    }
    (dir, Config::from_value(value).unwrap(), db)
}

#[test]
fn update_tick_fetches_valid_manifest_and_persists_snapshot() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request);
        let body = r#"{"channel":"latest","releases":[{"version":"9.0.0","date":"2026-01-01","severity":"normal","changes":["Fixture"]}]}"#;
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
    });
    let (_dir, config, db) =
        fixture(json!({"updates":{"url":format!("http://{address}/updates.json")}}));
    let result = tick_once("updates", &config, &db).unwrap();
    assert!(result.starts_with("update check:"));
    let saved: String = db
        .read()
        .unwrap()
        .query_row(
            "SELECT value FROM engine_setting WHERE key='update-manifest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&saved).unwrap()["releases"][0]["version"],
        "9.0.0"
    );
    server.join().unwrap();
}

#[test]
fn plex_watchlist_tick_records_invalid_saved_identity() {
    let (_dir, config, db) = fixture(json!({"services":{"plex":{"url":"http://plex.invalid"}}}));
    db.write(|conn| { conn.execute_batch("CREATE TABLE plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced'); INSERT INTO plex_watchlist_sync(owner_id,mode,next_check,offset) VALUES(2,'request',0,0);")?; Ok(()) }).unwrap();
    assert_eq!(
        tick_once("plex-watchlist", &config, &db).unwrap(),
        "checked 1 Plex watchlists"
    );
    let (offset, next, message): (i64, f64, String) = db
        .read()
        .unwrap()
        .query_row(
            "SELECT offset,next_check,message FROM plex_watchlist_sync WHERE owner_id=2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(offset, 0);
    assert!(next > 0.0);
    assert!(message.contains("could not be synced"));
}

#[test]
fn scheduled_backup_calls_backup_core_and_records_file() {
    let (dir, config, db) = fixture(json!({}));
    db.write(|conn| {
        conn.execute(
            "INSERT INTO engine_setting(key,value) VALUES('backup-settings',?)",
            [json!({"enabled":true,"intervalHours":24,"keep":2}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let result = tick_once("backups", &config, &db).unwrap();
    assert!(result.starts_with("created "), "{result}");
    assert_eq!(
        std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn inventory_tick_reconciles_manifest_rows() {
    let (dir, mut config, db) = fixture(json!({}));
    let library = dir.path().join("library");
    std::fs::create_dir(&library).unwrap();
    let movie = library.join("Movie.mkv");
    std::fs::write(&movie, b"video").unwrap();
    let manifest = dir.path().join("inventory.json");
    std::fs::write(&manifest, serde_json::to_vec(&json!([{"kind":"movie","title":"Movie","refs":["tmdb:movie:42"],"paths":[movie]}])).unwrap()).unwrap();
    config.raw["engine"] = json!({"library_root":library,"existing_root":library});
    config.raw["library_inventory"] = json!({"enabled":true,"manifest_file":manifest});
    let result = tick_once("inventory", &config, &db).unwrap();
    assert_eq!(result, "refreshed 1 inventory sources");
    let count:i64=db.read().unwrap().query_row("SELECT count(*) FROM inventory_item WHERE source='manifest'",[],|r|r.get(0)).unwrap();
    assert_eq!(count,1);
}

#[test]
fn release_feed_tick_fetches_rss_and_wakes_matching_job() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server=std::thread::spawn(move||{
        for _ in 0..3 {
            let (mut stream,_)=listener.accept().unwrap();let request=read_request(&mut stream);
            let body=if request.contains("/api/v1/appprofile"){r#"[{"id":1,"enableRss":true,"minimumSeeders":0}]"#.to_string()}else if request.contains("/api/v1/indexer"){r#"[{"id":7,"name":"Fixture","protocol":"usenet","appProfileId":1,"enable":true,"supportsRss":true}]"#.to_string()}else{format!(r#"<?xml version="1.0"?><rss><channel><item><title>Fixture Movie 1080p</title><guid>fixture-guid</guid><pubDate>Wed, 01 Jan 2025 00:00:00 GMT</pubDate><enclosure url="http://{address}/download/1" length="1000" /></item></channel></rss>"#)};
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    let (_dir,config,db)=fixture(json!({"indexer_connector":{"url":format!("http://{address}"),"api_key":"fixture"}}));
    db.write(|conn|{conn.execute_batch("CREATE TABLE IF NOT EXISTS catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));")?;soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;conn.execute("INSERT INTO engine_setting(key,value) VALUES('release-feed-enabled','true')",[])?;conn.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(42,'movie','tmdb','42','Fixture Movie','{}')",[])?;conn.execute("INSERT INTO acquisition_job(id,catalog_id,unit_key,unit,state,updated) VALUES(9,42,'title','{}','waiting','0')",[])?;Ok(())}).unwrap();
    let result=tick_once("release-feed",&config,&db).unwrap();assert!(result.contains("matched 1"),"{result}");
    let state:String=db.read().unwrap().query_row("SELECT state FROM acquisition_job WHERE id=9",[],|r|r.get(0)).unwrap();assert_eq!(state,"retrying");
    server.join().unwrap();
}

#[test]
fn plex_watchlist_tick_creates_policy_checked_request() {
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
    let server=std::thread::spawn(move||{for _ in 0..2{let(mut stream,_)=listener.accept().unwrap();let request=read_request(&mut stream);let body=if request.contains("watchlist/all"){r#"{"MediaContainer":{"totalSize":1,"Metadata":[{"ratingKey":"abc","type":"movie","Guid":[{"id":"tmdb://42"}]}]}}"#}else{r#"{"id":42,"title":"Fixture Movie","overview":"Fixture"}"#};write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();}});
    let (_dir,config,db)=fixture(json!({"plex_watchlist_base":format!("http://{address}"),"tmdb_base":format!("http://{address}"),"tmdb_key":"fixture"}));
    let payload=soh_core::crypto::StoreCipher::new(&config.session_secret,soh_core::crypto::Store::PlexWatchlist).encrypt_json(&json!({"provider":"plex","token":"owner-token"}));
    db.write(|conn|{conn.execute_batch(soh_core::accounts::SCHEMA)?;soh_core::library::Library::initialize(conn).map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;conn.execute("INSERT OR IGNORE INTO gather_user(id,username,display_name,is_admin,can_request) VALUES(2,'member','Member',0,1)",[])?;conn.execute_batch("CREATE TABLE plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced');")?;conn.execute("INSERT INTO plex_watchlist_sync(owner_id,mode,payload) VALUES(2,'request',?)",[payload])?;Ok(())}).unwrap();
    assert_eq!(tick_once("plex-watchlist",&config,&db).unwrap(),"checked 1 Plex watchlists");
    let count:i64=db.read().unwrap().query_row("SELECT count(*) FROM request WHERE owner_id=2",[],|r|r.get(0)).unwrap();let message:String=db.read().unwrap().query_row("SELECT message FROM plex_watchlist_sync WHERE owner_id=2",[],|r|r.get(0)).unwrap();assert_eq!(count,1,"{message}");
    server.join().unwrap();
}

#[test]
fn subtitle_tick_downloads_verified_sidecar() {
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
    let server=std::thread::spawn(move||{for _ in 0..3{let(mut stream,_)=listener.accept().unwrap();let req=read_request(&mut stream);let (ctype,body)=if req.starts_with("GET /subtitles"){("application/json",r#"{"data":[{"attributes":{"hearing_impaired":false,"release":"Fixture","files":[{"file_id":7}]}}]}"#)}else if req.starts_with("POST /download"){("application/json",r#"{"link":"REPLACE"}"#)}else{("text/plain","1\n00:00:00,000 --> 00:00:01,000\nFixture subtitle\n")};let body=body.replace("REPLACE",&format!("http://{address}/fixture.srt"));write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();}});
    let (dir,config,db)=fixture(json!({"services":{"opensubtitles":{"api_key":"fixture","url":format!("http://{address}")}}}));let media=dir.path().join("movie.mkv");std::fs::write(&media,b"video").unwrap();
    db.write(|conn|{soh_core::subtitles::initialize(conn).map_err(|e|soh_core::Error::Invalid(e.to_string()))?;conn.execute("INSERT INTO subtitle_job(id,actor_id,catalog_id,media,identity,policy,signature,state,message,due,updated) VALUES('job',1,1,?,?,'{\"language\":\"en\",\"hearing\":\"any\",\"forced\":false}','sig','queued','',0,0)",rusqlite::params![media.to_string_lossy(),json!({"tmdbId":42}).to_string()])?;Ok(())}).unwrap();
    assert_eq!(tick_once("subtitles",&config,&db).unwrap(),"processed 1 subtitle job");assert!(dir.path().join("movie.en.srt").is_file());let state:String=db.read().unwrap().query_row("SELECT state FROM subtitle_job WHERE id='job'",[],|r|r.get(0)).unwrap();assert_eq!(state,"available");server.join().unwrap();
}

#[test]
fn subtitle_tick_queues_day_window_upgrade_and_surfaces_alternate_choices() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let req = read_request(&mut stream);
        assert!(req.starts_with("GET /subtitles"), "{req}");
        let body = r#"{"data":[{"attributes":{"hearing_impaired":false,"release":"Better Release","files":[{"file_id":8}]}}]}"#;
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    });
    let (dir, config, db) = fixture(json!({
        "services":{"opensubtitles":{"api_key":"fixture","url":format!("http://{address}")}}
    }));
    let media = dir.path().join("movie.mkv");
    std::fs::write(&media, b"video").unwrap();
    let existing = dir.path().join("movie.en.srt");
    std::fs::write(&existing, b"1\n00:00:00,000 --> 00:00:01,000\nExisting subtitle\n").unwrap();
    db.write(|conn| {
        soh_core::subtitles::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        let prefs: soh_core::subtitles::SubtitlePreferences =
            serde_json::from_value(json!({"enabled":true,"languages":["en"],"upgradeDays":7})).unwrap();
        soh_core::subtitles::save_preferences(conn, None, &prefs)
            .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))?;
        conn.execute(
            "INSERT INTO subtitle_job(id,actor_id,catalog_id,media,identity,policy,signature,state,message,selected,due,updated) VALUES('job',1,1,?,?,'{\"language\":\"en\",\"hearing\":\"any\",\"forced\":false}','sig','available','Subtitle saved.','7',0,0)",
            rusqlite::params![media.to_string_lossy(), json!({"tmdbId":42}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        tick_once("subtitles", &config, &db).unwrap(),
        "processed 1 subtitle job"
    );
    let (state, message, selected, candidates): (String, String, Option<String>, String) = db
        .read()
        .unwrap()
        .query_row(
            "SELECT state,message,selected,candidates FROM subtitle_job WHERE id='job'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(state, "review", "{message}");
    assert_eq!(selected, None);
    assert!(candidates.contains("Better Release"), "{candidates}");
    assert!(std::fs::read_to_string(&existing)
        .unwrap()
        .contains("Existing subtitle"));
    server.join().unwrap();
}

#[test]
fn scheduled_list_sync_uses_shared_sync_and_creates_request() {
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();let server=std::thread::spawn(move||{for _ in 0..2{let(mut stream,_)=listener.accept().unwrap();let req=read_request(&mut stream);let body=if req.contains("/list/fixture"){r#"{"items":[{"media_type":"movie","id":42}],"total_pages":1}"#}else{r#"{"id":42,"title":"Listed Movie","overview":"Fixture","genres":[]}"#};write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();}});
    let (_dir,config,db)=fixture(json!({"tmdb_key":"fixture","tmdb_base":format!("http://{address}")}));
    db.write(|conn|{soh_core::accounts::ensure_schema(conn,&json!({"username":"owner","display_name":"Owner"})).map_err(|e|soh_core::Error::Invalid(e.message().into()))?;soh_core::library::Library::initialize(conn).map_err(|e|soh_core::Error::Invalid(format!("{e:?}")))?;conn.execute("CREATE TABLE import_list(id INTEGER PRIMARY KEY,source TEXT NOT NULL,identifier TEXT NOT NULL,name TEXT NOT NULL,kind TEXT NOT NULL DEFAULT 'both',owner_id INTEGER NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,last_sync REAL,last_result TEXT,UNIQUE(source,identifier))",[])?;conn.execute("INSERT INTO import_list(id,source,identifier,name,kind,owner_id) VALUES(1,'tmdb','fixture','Fixture','movie',1)",[])?;Ok(())}).unwrap();
    assert_eq!(tick_once("list-sync",&config,&db).unwrap(),"synced 1 import lists");let result:String=db.read().unwrap().query_row("SELECT last_result FROM import_list WHERE id=1",[],|r|r.get(0)).unwrap();assert!(result.contains("\"ok\":true"),"{result}");let count:i64=db.read().unwrap().query_row("SELECT count(*) FROM request WHERE owner_id=1",[],|r|r.get(0)).unwrap();assert_eq!(count,1);server.join().unwrap();
}
