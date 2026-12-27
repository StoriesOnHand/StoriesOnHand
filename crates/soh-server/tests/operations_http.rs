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

const SECRET: &str = "operations-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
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
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL,provider TEXT,provider_id TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO user_content_policy VALUES(1,'{\"age\":null,\"allowedKinds\":[\"movie\",\"tv\",\"anime\",\"book\",\"audiobook\",\"manga\",\"manhwa\",\"comic\",\"webtoon\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}');
             INSERT INTO catalog(id,title,kind,metadata) VALUES(10,'Example Film','movie','{\"kind\":\"movie\",\"title\":\"Example Film\",\"ref\":\"tmdb:movie:10\",\"year\":2024,\"regionalReleaseDates\":{\"US\":{\"physical\":\"2024-06-01\"}}}');
             INSERT INTO request VALUES(20,1,10);",
        )?;
        conn.execute(
            "UPDATE catalog SET provider='tmdb',provider_id=CAST(id AS TEXT),
             metadata=json_set(metadata,'$.releaseDatesProviderId',CAST(id AS TEXT),'$.releaseDatesCheckedAt',?) WHERE id=10",
            [soh_core::auth::now_secs()],
        )?;
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        soh_core::engine::set_downloads_enabled(conn, true).map_err(soh_core::Error::Invalid)?;
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES(30,20,10,'title','{}','waiting','No release','2026-01-01')",
            [],
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    {
        let conn = db.read().unwrap();
        soh_core::inventory::Inventory::new(&conn)
            .unwrap()
            .refresh_source("jellyfin", &[], true, false, "2026-01-02", &[])
            .unwrap();
    }
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {"library_root": library, "library_write_roots": [library]},
        "library_inventory": {"enabled": true}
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
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
    fn db(&self) -> Db {
        Db::open(&self.db_path).unwrap()
    }
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() {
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
                        .unwrap_or_else(Body::empty),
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

#[tokio::test]
async fn wanted_routes_list_and_queue_missing_jobs() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/wanted/missing?page=1&per_page=50", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["jobId"], 30);
    assert_eq!(body["items"][0]["title"], "Example Film");

    let (status, body) = send(
        &h,
        "POST",
        "/api/wanted/search",
        Some(json!({"jobIds":[30]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"ok":true,"count":1,"message":"1 missing item(s) queued for a new search."})
    );
    let db = h.db();
    {
        let conn = db.read().unwrap();
        assert_eq!(
            conn.query_row("SELECT state FROM acquisition_job WHERE id=30", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "queued"
        );
        conn.execute("UPDATE acquisition_job SET state='waiting' WHERE id=30", [])
            .unwrap();
    }
    let (status, body) = send(&h, "POST", "/api/admin/jobs/30/retry", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"message":"Retry queued."}));
    let conn = db.read().unwrap();
    assert_eq!(
        conn.query_row("SELECT state FROM acquisition_job WHERE id=30", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "retrying"
    );
}

#[tokio::test]
async fn inventory_and_recycle_routes_match_admin_shapes() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/library/inventory", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"items":[{"source":"jellyfin","ok":true,"checkedAt":"2026-01-02","files":0}],"refreshing":false})
    );

    let (status, body) = send(&h, "GET", "/api/admin/library/recycle-bin?offset=0", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"items":[],"hasMore":false,"retentionDays":7,"sizeLimitBytes":null})
    );

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/library/recycle-bin/policy",
        Some(json!({"retentionDays":3,"sizeLimitBytes":null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["retentionDays"], 3);
    assert_eq!(
        body["message"],
        "Retention saved. It also applies to files already in the recycle bin; expired files are removed by background cleanup."
    );
}
