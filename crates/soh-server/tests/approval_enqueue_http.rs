//! Regression: approving a pending request must enqueue it (and honour the
//! request's stored season selection). QA found approvals returned 200 with
//! zero acquisition_job / job_subscription rows because enqueue ran inside an
//! already-open write transaction, and episodic expansion ignored
//! request_tv_scope and defaulted to every season.

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use serde_json::{Map, Value, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "approval-test-session-secret-0123456789";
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
    let db = Db::open(db_path.clone()).unwrap();
    db.write(|conn| {
        conn.execute_batch(soh_core::request_policy::SCHEMA)?;
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL,seen REAL);
             CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,UNIQUE(kind,provider,provider_id));
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT,variant TEXT DEFAULT 'standard',edition TEXT DEFAULT 'any',UNIQUE(owner_id,catalog_id,variant,edition));
             CREATE TABLE IF NOT EXISTS request_approval(request_id INTEGER PRIMARY KEY,state TEXT NOT NULL DEFAULT 'approved',decided_by INTEGER,decided_at TEXT);
             CREATE TABLE IF NOT EXISTS request_tv_scope(request_id INTEGER PRIMARY KEY,policy TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO gather_user VALUES(2,'member','Member',0,1,0,NULL);
             INSERT INTO engine_setting VALUES('enabled','true');",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog VALUES(10,'movie','tmdb','10','Released Film',?)",
            [json!({
                "kind": "movie", "provider": "tmdb", "providerId": "10",
                "ref": "tmdb:movie:10", "title": "Released Film",
                "releaseDate": "1990-11-16", "status": "Released"
            })
            .to_string()],
        )?;
        conn.execute(
            "INSERT INTO catalog VALUES(31,'anime','tmdb','31','Copper Valley Anime',?)",
            [json!({
                "kind": "anime", "provider": "tmdb", "providerId": "31",
                "ref": "tmdb:anime:31", "title": "Copper Valley Anime",
                "seasonList": [
                    {"number": 1, "name": "Season 1", "episodeCount": 1, "airDate": "2020-01-01"},
                    {"number": 2, "name": "Season 2", "episodeCount": 1, "airDate": "2021-01-01"}
                ]
            })
            .to_string()],
        )?;
        conn.execute(
            "INSERT INTO request VALUES(1,1,10,'2026-12-23T20:00:00Z','standard','any')",
            [],
        )?;
        conn.execute(
            "INSERT INTO request VALUES(2,1,31,'2026-12-23T20:00:00Z','standard','any')",
            [],
        )?;
        conn.execute("INSERT INTO request_approval(request_id,state) VALUES(1,'pending'),(2,'pending')", [])?;
        conn.execute(
            "INSERT INTO catalog VALUES(11,'movie','tmdb','11','Declined Film',?)",
            [json!({
                "kind": "movie", "provider": "tmdb", "providerId": "11",
                "ref": "tmdb:movie:11", "title": "Declined Film",
                "releaseDate": "1995-05-05", "status": "Released"
            })
            .to_string()],
        )?;
        conn.execute(
            "INSERT INTO request VALUES(3,2,11,'2026-12-20T20:00:00Z','standard','any')",
            [],
        )?;
        conn.execute(
            "INSERT INTO request_approval(request_id,state,decided_by,decided_at) VALUES(3,'declined',1,'2026-12-21T00:00:00Z')",
            [],
        )?;
        conn.execute(
            "INSERT INTO request_tv_scope VALUES(2,?)",
            [json!({"mode": "selected", "seasons": [2], "futureSeasons": false}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": "https://stories.example.test",
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path()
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

    async fn raw(
        &self,
        method: &str,
        uri: &str,
        body: Body,
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test")
            .header(header::COOKIE, self.cookie());
        if method != "GET" {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token");
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).to_string(),
        )
    }
}

#[tokio::test]
async fn approving_a_pending_request_enqueues_job_and_honours_season_scope() {
    let h = harness();
    // Movie approval.
    let (status, _, text) = h
        .raw(
            "POST",
            "/api/admin/requests/1/decision",
            Body::from(json!({"decision": "approved"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Request approved."), "{text}");
    // Anime approval (season 2 selected only).
    let (status, _, text) = h
        .raw(
            "POST",
            "/api/admin/requests/2/decision",
            Body::from(json!({"decision": "approved"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let conn = rusqlite::Connection::open(&h.db_path).unwrap();
    let jobs: Vec<(i64, i64, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT request_id,catalog_id,unit_key,unit FROM acquisition_job ORDER BY request_id")
            .unwrap();
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    };
    assert_eq!(jobs.len(), 2, "both approvals must create an acquisition job: {jobs:?}");
    assert_eq!(jobs[0].1, 10);
    assert_eq!(jobs[0].2, "title");
    assert_eq!(conn.query_row("SELECT state FROM acquisition_job WHERE catalog_id=10",[],|r|r.get::<_,String>(0)).unwrap(),"unreleased",
        "approval and a generic releaseDate are not evidence of home availability");
    let unit: Value = serde_json::from_str(&jobs[1].3).unwrap();
    assert_eq!(unit["_tvScope"]["mode"], json!("selected"), "{unit}");
    assert_eq!(unit["_tvScope"]["seasons"], json!([2]), "{unit}");
    let subs: i64 = conn
        .query_row("SELECT count(*) FROM job_subscription", [], |r| r.get(0))
        .unwrap();
    assert_eq!(subs, 2);

    // Expanding the approved anime job must only create the S02 child.
    let config = json!({});
    let tick_conn = rusqlite::Connection::open(&h.db_path).unwrap();
    soh_core::engine_runtime::tick(&tick_conn, &config).unwrap();
    let keys: Vec<String> = {
        let mut stmt = tick_conn
            .prepare("SELECT unit_key FROM acquisition_job WHERE catalog_id=31 AND unit_key<>'title' ORDER BY unit_key")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(keys, vec!["s02e01"], "only the requested season may be queued");
}

#[tokio::test]
async fn requesting_again_for_a_member_after_a_decline_preserves_the_decision() {
    let h = harness();
    let conn = rusqlite::Connection::open(&h.db_path).unwrap();
    conn.execute(
        "INSERT INTO request_policy(scope,settings) VALUES(2,?)",
        [json!({"approvalRequired":true}).to_string()],
    )
    .unwrap();
    let (status, _, text) = h
        .raw(
            "POST",
            "/api/admin/catalog/11/request-for",
            Body::from(json!({"memberId": 2}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["message"], "A declined request for this title exists — remove it first.");
    let unchanged: bool = conn
        .query_row(
            "SELECT state='declined' AND decided_by=1 AND decided_at='2026-12-21T00:00:00Z' FROM request_approval WHERE request_id=3",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(unchanged);
}

#[tokio::test]
async fn member_request_then_decline_then_retry_returns_conflict() {
    let h = harness();
    let conn = rusqlite::Connection::open(&h.db_path).unwrap();
    conn.execute(
        "INSERT INTO request_policy(scope,settings) VALUES(2,?)",
        [json!({"approvalRequired":true}).to_string()],
    )
    .unwrap();
    let path = "/api/admin/catalog/10/request-for";
    let member = || Body::from(json!({"memberId": 2}).to_string());
    let (status, _, text) = h.raw("POST", path, member()).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["status"], "pending");
    let id = body["id"].as_i64().unwrap();
    let (status, _, text) = h
        .raw(
            "POST",
            &format!("/api/admin/requests/{id}/decision"),
            Body::from(json!({"decision":"declined"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _, text) = h.raw("POST", path, member()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(soh_core::request_policy::state(&conn, id).unwrap(), "declined");
}
