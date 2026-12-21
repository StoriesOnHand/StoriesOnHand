//! Regression tests for live media-server session revalidation.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use serde_json::{Value, json};
use soh_core::auth;
use soh_core::db::Db;
use soh_core::web_core_misc::MediaSessions;

fn temp_db(name: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "soh-media-reval-{name}-{}-{}",
        std::process::id(),
        soh_core::auth::url_token(6)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("gather.sqlite3");
    let db = Db::open(&path).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize(conn).map_err(soh_core::Error::from)?;
        soh_core::schema::seed_owner(
            conn,
            &json!({"username": "owner", "display_name": "Owner"}),
        )
        .map_err(soh_core::Error::from)
    })
    .unwrap();
    (db, dir)
}

fn mock_jellyfin(disabled: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().take(1) {
            let mut stream = stream.unwrap();
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let body = if disabled {
                json!({"Id":"remote","Policy":{"IsDisabled":true,"EnableRemoteAccess":true}}).to_string()
            } else {
                json!({"Id":"remote","Policy":{"IsDisabled":false,"EnableRemoteAccess":true}}).to_string()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn config(url: &str) -> Value {
    json!({
        "public_url": "http://localhost:18187",
        "media_providers": {
            "jellyfin": {"url": url, "server_id": "srv"}
        }
    })
}

fn stale_proof(db: &Db, secret: &str) -> String {
    let identity = json!({
        "provider": "jellyfin",
        "server_id": "srv",
        "remote_id": "remote",
        "name": "Owner",
        "token": "test-token",
        "device_id": "device"
    });
    let conn = db.read().unwrap();
    let sessions = MediaSessions::new(&conn, secret).unwrap();
    sessions
        .create_at(1, &identity, soh_core::auth::now_secs() - 1000.0)
        .unwrap()
}

#[test]
fn stale_media_session_is_revalidated_and_kept_when_provider_accepts() {
    let (db, dir) = temp_db("ok");
    let secret = "test-secret-for-revalidation";
    let proof = stale_proof(&db, secret);
    let url = mock_jellyfin(false);
    let cfg = config(&url);
    let mut session = serde_json::Map::new();
    session.insert("user_id".into(), json!(1));
    session.insert("media_session".into(), json!(proof));

    let user = auth::load_user_with_config(&db, &session, &cfg, secret).unwrap();
    assert_eq!(user.map(|u| u.id), Some(1));
    let checked: f64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT checked FROM media_auth_session WHERE id=?",
            [&proof],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        soh_core::auth::now_secs() - checked < 60.0,
        "successful revalidation should refresh the checked timestamp"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stale_media_session_is_revoked_when_provider_rejects() {
    let (db, dir) = temp_db("rejected");
    let secret = "test-secret-for-revalidation";
    let proof = stale_proof(&db, secret);
    let url = mock_jellyfin(true);
    let cfg = config(&url);
    let mut session = serde_json::Map::new();
    session.insert("user_id".into(), json!(1));
    session.insert("media_session".into(), json!(proof));

    let user = auth::load_user_with_config(&db, &session, &cfg, secret).unwrap();
    assert!(user.is_none());
    let left: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM media_auth_session WHERE id=?",
            [&proof],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "rejected provider proof should be deleted");
    let _ = std::fs::remove_dir_all(dir);
}
