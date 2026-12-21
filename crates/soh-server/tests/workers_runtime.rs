use serde_json::json;
use soh_core::{Config, Db};
use soh_server::workers::tick_once;
use std::io::{Read, Write};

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
fn plex_watchlist_tick_advances_due_cursor() {
    let (_dir, config, db) = fixture(json!({"services":{"plex":{"url":"http://plex.invalid"}}}));
    db.write(|conn| { conn.execute_batch("CREATE TABLE plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced'); INSERT INTO plex_watchlist_sync(owner_id,mode,next_check,offset) VALUES(2,'request',0,0);")?; Ok(()) }).unwrap();
    assert_eq!(
        tick_once("plex-watchlist", &config, &db).unwrap(),
        "checked 1 Plex watchlists"
    );
    let (offset, next): (i64, f64) = db
        .read()
        .unwrap()
        .query_row(
            "SELECT offset,next_check FROM plex_watchlist_sync WHERE owner_id=2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(offset, 1);
    assert!(next > 0.0);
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
