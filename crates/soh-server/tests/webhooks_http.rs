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

const SECRET: &str = "webhooks-test-session-secret-0123456789";
const TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "ok").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE account_audit(id INTEGER PRIMARY KEY,actor_id INTEGER,event TEXT NOT NULL,details TEXT NOT NULL,created_at TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,provider TEXT NOT NULL,
               provider_id TEXT NOT NULL,metadata TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'movie','Example Film','tmdb','10','{\"kind\":\"movie\",\"title\":\"Example Film\"}');",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": "https://stories.example.test",
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path().to_string_lossy(),
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }

    async fn admin(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test")
            .header(header::COOKIE, self.cookie());
        if method != "GET" {
            builder = builder
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, "https://stories.example.test");
        }
        let request = builder
            .body(Body::from(body.map(|value| value.to_string()).unwrap_or_default()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn inbound(&self, id: i64, secret: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri(format!("/api/webhooks/inbound/{id}"))
            .header(header::HOST, "stories.example.test")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(secret) = secret {
            builder = builder.header("x-soh-webhook-secret", secret);
        }
        let request = builder.body(Body::from(body.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn inbound_webhooks_authenticate_record_and_rotate_secret() {
    let h = harness();
    let (status, created) = h
        .admin(
            "POST",
            "/api/admin/webhooks",
            Some(json!({"name": "Plex", "actions": ["audit", "rescan"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["webhook"]["id"].as_i64().unwrap();
    let secret = created["secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("sohwh_"));
    // The secret is not listed later.
    let (status, listed) = h.admin("GET", "/api/admin/webhooks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!listed.to_string().contains(&secret));
    assert_eq!(listed["webhooks"][0]["name"], json!("Plex"));
    assert_eq!(listed["webhooks"][0]["actions"], json!(["audit", "rescan"]));

    // Missing or wrong secrets are rejected without touching the database.
    let (status, _) = h.inbound(id, None, json!({"event": "catalog.updated"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.inbound(id, Some("wrong"), json!({"event": "catalog.updated"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Valid requests record the event and run configured actions. A rescan
    // without a catalogId is reported as a safe notice rather than a failure.
    let (status, received) = h
        .inbound(id, Some(&secret), json!({"event": "catalog.updated", "source": "plex"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{received}");
    assert_eq!(received["ok"], json!(true));
    assert_eq!(received["event"], json!("catalog.updated"));
    assert_eq!(received["status"], json!("partial"));
    assert_eq!(received["results"][0]["action"], json!("audit"));
    assert!(received["notices"][0].as_str().unwrap().contains("catalogId"));

    let (status, events) = h.admin("GET", &format!("/api/admin/webhooks/{id}/events"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(events["events"].as_array().unwrap().len(), 1);
    assert_eq!(events["events"][0]["event"], json!("catalog.updated"));
    assert!(events["events"][0]["payload"].as_str().unwrap().contains("plex"));
    let audit_rows: i64 = h
        ._dir
        .path()
        .join("gather.sqlite3")
        .to_str()
        .map(|path| {
            let conn = rusqlite::Connection::open(path).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM account_audit WHERE event='inbound-webhook'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        })
        .unwrap();
    assert_eq!(audit_rows, 1);

    // Rotation invalidates the old secret immediately.
    let (status, rotated) = h
        .admin("POST", &format!("/api/admin/webhooks/{id}/rotate"), Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    let next = rotated["secret"].as_str().unwrap().to_string();
    let (status, _) = h.inbound(id, Some(&secret), json!({"event": "again"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.inbound(id, Some(&next), json!({"event": "again"})).await;
    assert_eq!(status, StatusCode::OK);

    // A disabled webhook refuses calls, and deletion removes it.
    let db = Db::open(h.db_path.clone()).unwrap();
    db.write(|conn| {
        conn.execute("UPDATE inbound_webhook SET enabled=0 WHERE id=?", [id])?;
        Ok(())
    })
    .unwrap();
    let (status, _) = h.inbound(id, Some(&next), json!({"event": "again"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    db.write(|conn| {
        conn.execute("UPDATE inbound_webhook SET enabled=1 WHERE id=?", [id])?;
        Ok(())
    })
    .unwrap();
    let (status, _) = h.admin("DELETE", &format!("/api/admin/webhooks/{id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.inbound(id, Some(&next), json!({"event": "again"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Validation failures and unknown ids.
    let (status, _) = h
        .admin("POST", "/api/admin/webhooks", Some(json!({"name": "Bad", "actions": ["shell"]})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = h
        .admin("POST", "/api/admin/webhooks", Some(json!({"name": ""})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = h.inbound(999, Some(&next), json!({"event": "x"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
