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

const SECRET: &str = "request-detail-test-session-secret-0123456789";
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
    std::fs::create_dir_all(&assets).unwrap();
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
             CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER);
             CREATE TABLE title_audience(ref TEXT PRIMARY KEY,min_age INTEGER NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO user_content_policy VALUES(1,'{\"age\":null,\"allowedKinds\":[\"movie\",\"tv\",\"anime\",\"book\",\"audiobook\",\"manga\",\"manhwa\",\"comic\",\"webtoon\"],\"movieRating\":null,\"tvRating\":null,\"matureSources\":false}');",
        )?;
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES('movie','Example Film','tmdb','10',?)",
            [json!({"kind":"movie","title":"Example Film","ref":"tmdb:movie:10","certification":"G",
                "releaseDatesProviderId":"10","releaseDatesCheckedAt":soh_core::auth::now_secs(),
                "regionalReleaseDates":{"US":{"physical":"2020-01-01"}}}).to_string()],
        )?;
        conn.execute(
            "INSERT INTO request(owner_id,catalog_id,created_at,variant,edition) VALUES(1,1,'2026-01-01','standard','any')",
            [],
        )?;
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,selected_release,imported,updated)
             VALUES(30,1,1,'title','{}','available','Ready',NULL,?, '2026-01-02')",
            [json!({"files":["Example Film/movie.mkv"],"root":"library"}).to_string()],
        )?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(1,30)", [])?;
        conn.execute(
            "INSERT INTO acquisition_release(id,job_id,fingerprint,payload) VALUES(40,30,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',?)",
            [json!({"title":"Example.1080p","provider":"indexer","protocol":"usenet","size":1000,"seeders":null,"assessment":{"eligible":true,"selectable":true,"score":10}}).to_string()],
        )?;
        Ok(())
    }).unwrap();
    soh_core::engine::set_downloads_enabled(&db.read().unwrap(), true).unwrap();
    let library = dir.path().join("library");
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {"library_root": library}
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
async fn options_routes_expose_choices_and_save_request_options() {
    let h = harness();
    let (status, choices) = send(&h, "GET", "/api/request-options?catalogId=1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(choices["kind"], "movie");
    assert_eq!(choices["canConfigure"], true);
    assert_eq!(choices["variants"].as_array().unwrap().len(), 2);

    let db = h.db();
    db.read()
        .unwrap()
        .execute("DELETE FROM job_subscription", [])
        .unwrap();
    db.read()
        .unwrap()
        .execute("DELETE FROM acquisition_job", [])
        .unwrap();
    let (status, saved) = send(
        &h,
        "POST",
        "/api/requests/1/options",
        Some(json!({"variant":"standard","edition":"directors"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["options"]["edition"], "directors");
    assert_eq!(
        saved["message"],
        "Request options saved. Start the request when ready; active and existing files are kept."
    );
}

#[tokio::test]
async fn files_releases_and_start_routes_match_request_state() {
    let h = harness();
    let (status, files) = send(&h, "GET", "/api/requests/1/files", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        files,
        json!({"items":[{"name":"movie.mkv","existing":false,"url":"/api/requests/1/files/30/0"}]})
    );

    let (status, releases) = send(&h, "GET", "/api/requests/1/releases?jobId=30", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(releases["selectedJob"], 30);
    assert_eq!(releases["items"][0]["id"], 40);
    assert_eq!(releases["kind"], "movie");

    let db = h.db();
    db.read()
        .unwrap()
        .execute("UPDATE acquisition_job SET state='failed' WHERE id=30", [])
        .unwrap();
    let (status, started) = send(&h, "POST", "/api/requests/1/start", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        started,
        json!({"ok":true,"message":"Request queued for a fresh search."})
    );
    assert_eq!(
        db.read()
            .unwrap()
            .query_row("SELECT state FROM acquisition_job WHERE id=30", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "queued"
    );
    // A retry after the date was withdrawn must not promise a new search.
    db.read().unwrap().execute_batch("UPDATE catalog SET metadata=json_remove(metadata,'$.regionalReleaseDates') WHERE id=1;
        UPDATE acquisition_job SET state='failed' WHERE id=30;").unwrap();
    let (status, parked) = send(&h, "POST", "/api/requests/1/start", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parked["status"], "unreleased");
    assert_eq!(parked["count"], 0);
    assert_eq!(db.read().unwrap().query_row("SELECT state FROM acquisition_job WHERE id=30", [], |r| r.get::<_,String>(0)).unwrap(), "unreleased");
}

#[tokio::test]
async fn legacy_blocked_job_retry_refuses_dead_client_and_request_start_requeues_safely() {
    let h = harness();
    let h_db = h.db();
    h_db
        .write(|conn| {
            conn.execute(
                "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,selected_release,client_id,progress,imported,updated) VALUES(31,1,1,'title','{}','blocked','The download is ready, but its location, space or import needs attention. Existing files were kept.',41,'suwayomi:1221',100.0,?,'old')",
                [json!({"files":["Example Film/movie.mkv"],"root":"library"}).to_string()],
            )?;
            conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(1,31)", [])?;
            Ok(())
        })
        .unwrap();

    // Job-level retry must not send a retired client back to `importing`.
    let (status, refused) = send(&h, "POST", "/api/admin/jobs/31/retry", Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or("")
            .contains("legacy Suwayomi"),
        "{refused}"
    );
    let after_refusal: (String, Option<String>, Option<i64>, String) = h_db
        .read()
        .unwrap()
        .query_row(
            "SELECT state,client_id,selected_release,imported FROM acquisition_job WHERE id=31",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(after_refusal.0, "blocked");
    assert_eq!(after_refusal.1.as_deref(), Some("suwayomi:1221"));
    assert_eq!(after_refusal.2, Some(41));
    assert!(after_refusal.3.contains("Example Film/movie.mkv"));

    // The request-level retry is the safe manual path: clear the dead identity
    // for a fresh search while keeping recorded library files.
    let (status, started) = send(&h, "POST", "/api/requests/1/start", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(
        started,
        json!({"ok":true,"message":"Request queued for a fresh search."})
    );
    let after_start: (String, String, Option<String>, Option<i64>, String) = h_db
        .read()
        .unwrap()
        .query_row(
            "SELECT state,message,client_id,selected_release,imported FROM acquisition_job WHERE id=31",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(after_start.0, "queued");
    assert_eq!(after_start.1, "Request queued for a fresh search.");
    assert_eq!(after_start.2, None);
    assert_eq!(after_start.3, None);
    assert!(after_start.4.contains("Example Film/movie.mkv"));
}
