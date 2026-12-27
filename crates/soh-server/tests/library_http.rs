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

const SECRET: &str = "library-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    harness_with("")
}

fn harness_with(extra_sql: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(
        assets.join("index.html"),
        "<!doctype html><title>Stories</title>",
    )
    .unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE user_preferences(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,provider TEXT NOT NULL,
               provider_id TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
               created_at TEXT NOT NULL,variant TEXT NOT NULL DEFAULT 'standard',edition TEXT NOT NULL DEFAULT 'any');
             CREATE TABLE request_approval(request_id INTEGER PRIMARY KEY,state TEXT NOT NULL DEFAULT 'approved');
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,request_id INTEGER,catalog_id INTEGER NOT NULL,
               unit_key TEXT NOT NULL,unit TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'queued',message TEXT NOT NULL DEFAULT '',
               selected_release INTEGER,client_id TEXT,progress REAL NOT NULL DEFAULT 0,imported TEXT,updated TEXT NOT NULL,
               detached INTEGER NOT NULL DEFAULT 0,scope_key TEXT NOT NULL DEFAULT '',language_key TEXT NOT NULL DEFAULT '');
             CREATE TABLE job_subscription(request_id INTEGER NOT NULL,job_id INTEGER NOT NULL,PRIMARY KEY(request_id,job_id));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);
             INSERT INTO catalog VALUES
               (10,'movie','Ready Film','tmdb','10','{\"kind\":\"movie\",\"title\":\"Ready Film\",\"provider\":\"tmdb\",\"providerId\":\"10\",\"ref\":\"tmdb:movie:10\",\"cover\":\"ready.jpg\",\"certification\":\"PG\",\"movieCollection\":{\"id\":7}}'),
               (11,'tv','Missing Show','tmdb','11','{\"kind\":\"tv\",\"title\":\"Missing Show\",\"provider\":\"tmdb\",\"providerId\":\"11\",\"ref\":\"tmdb:tv:11\"}');
             INSERT INTO request VALUES
               (20,1,10,'2026-01-02T00:00:00Z','standard','any'),
               (21,1,11,'2026-01-01T00:00:00Z','standard','any');
             INSERT INTO request_approval VALUES(20,'approved'),(21,'approved');
             INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
               VALUES(30,20,10,'title','{}','available','Ready in library',100,'2026-01-02T01:00:00Z');
             INSERT INTO job_subscription VALUES(20,30);
             INSERT INTO engine_setting VALUES('enabled','true');",
        )?;
        conn.execute_batch(soh_core::community::SCHEMA)?;
        conn.execute("INSERT INTO watchlist VALUES(1,11,'2026-01-03T00:00:00Z')", [])?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        if !extra_sql.is_empty() {
            conn.execute_batch(extra_sql)?;
        }
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path().to_string_lossy(),
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("GET")
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie())
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn library_lists_owned_titles_with_availability_and_filters() {
    let h = harness();
    let (status, body) = get(&h, "/api/library?page=1&per_page=40").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["downloadsEnabled"], true);
    assert_eq!(body["page"], 1);
    assert_eq!(body["total"], 2);
    assert_eq!(body["items"][0]["catalogId"], 10);
    assert_eq!(body["items"][0]["availability"], "available");
    assert_eq!(body["items"][0]["inLibrary"], true);
    assert_eq!(body["items"][1]["catalogId"], 11);
    assert_eq!(body["items"][1]["availability"], "missing");

    let (status, body) = get(&h, "/api/library?tab=missing").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["title"], "Missing Show");
}

#[tokio::test]
async fn catalog_detail_reports_policy_request_and_watchlist_state() {
    let h = harness();
    let (status, body) = get(&h, "/api/catalog/11?variant=standard").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["item"]["catalogId"], 11);
    assert_eq!(body["item"]["title"], "Missing Show");
    assert_eq!(body["item"]["availability"], "missing");
    assert_eq!(body["watchlisted"], true);
    assert_eq!(body["requested"], true);
    assert_eq!(body["requestId"], 21);
    assert_eq!(body["requestSummary"]["state"], "saved");
    assert_eq!(body["audience"]["minimumAge"], Value::Null);
    assert!(body.get("readers").is_none());
    assert!(body.get("nativeBook").is_none());

    let (status, body) = get(&h, "/api/catalog/999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Search for this title again.");
}

/// t_d89bdc4d: a requested movie that is not out on physical or streaming in
/// the configured region reports its evaluated release state, so the Library
/// row reads waiting for release instead of "Requested". US cinema and a
/// foreign digital date never count as home availability.
#[tokio::test]
async fn library_exposes_release_state_for_requested_movies() {
    let h = harness_with(
        "INSERT INTO catalog VALUES
           (12,'movie','Dune: Part Three','tmdb','12','{\"kind\":\"movie\",\"title\":\"Dune: Part Three\",\"regionalReleaseDates\":{\"US\":{\"cinema\":\"2026-12-18\"},\"GB\":{\"streaming\":\"2026-12-15\"}},\"releaseDatesCheckedAt\":1798000000}'),
           (13,'movie','Future Physical','tmdb','13','{\"kind\":\"movie\",\"title\":\"Future Physical\",\"regionalReleaseDates\":{\"US\":{\"physical\":\"2090-02-10\"}}}'),
           (14,'movie','Out Now','tmdb','14','{\"kind\":\"movie\",\"title\":\"Out Now\",\"regionalReleaseDates\":{\"US\":{\"streaming\":\"2020-01-01\"}}}');
         UPDATE catalog SET metadata=json_set(metadata,'$.provider','tmdb','$.providerId','14',
           '$.releaseDatesProviderId','14','$.releaseDatesCheckedAt',unixepoch()) WHERE id=14;
         INSERT INTO request VALUES
           (22,1,12,'2026-12-20T00:00:00Z','standard','any'),
           (23,1,13,'2026-12-19T00:00:00Z','standard','any'),
           (24,1,14,'2026-12-18T00:00:00Z','standard','any');
         INSERT INTO request_approval VALUES(22,'approved'),(23,'approved'),(24,'approved');
         INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated) VALUES
           (40,22,12,'title','{}','retrying','No matching version yet.',0,'2026-12-20T01:00:00Z'),
           (41,23,13,'title','{}','unreleased','Not released yet.',0,'2026-12-19T01:00:00Z'),
           (42,24,14,'title','{}','queued','Released.',0,'2026-12-18T01:00:00Z');
         INSERT INTO job_subscription VALUES(22,40),(23,41),(24,42);",
    );
    let (status, body) = get(&h, "/api/library?page=1&per_page=40").await;
    assert_eq!(status, StatusCode::OK);
    let item = |id: i64| {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["catalogId"] == id)
            .cloned()
            .unwrap()
    };
    // Dune: retrying job, US cinema only and a foreign streaming date.
    let dune = item(12);
    assert_eq!(dune["state"], "retrying");
    assert_eq!(dune["release"]["status"]["state"], "unknown");
    assert_eq!(dune["release"]["status"]["released"], false);
    assert_eq!(dune["release"]["status"]["date"], Value::Null);
    assert_eq!(dune["release"]["status"]["country"], "US");
    assert_eq!(dune["release"]["dates"][0]["type"], "cinema");
    assert_eq!(dune["release"]["dates"][0]["date"], "2026-12-18");
    // Confirmed future US physical date.
    let future = item(13);
    assert_eq!(future["state"], "unreleased");
    assert_eq!(future["release"]["status"]["state"], "unreleased");
    assert_eq!(future["release"]["status"]["date"], "2090-02-10");
    assert_eq!(future["release"]["status"]["window"], "physical");
    assert!(future["release"]["status"]["daysUntil"].as_i64().unwrap() > 0);
    // Already out in the US.
    let out = item(14);
    assert_eq!(out["release"]["status"]["state"], "released");
    assert_eq!(out["release"]["status"]["released"], true);
    // TV entries do not acquire the movie release block.
    assert!(item(11).get("release").is_none());
}

#[tokio::test]
async fn stored_kind_controls_rating_for_library_detail_and_breakdown() {
    let h = harness_with(
        r#"CREATE TABLE IF NOT EXISTS user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
           INSERT INTO user_content_policy VALUES(1,'{"tvRating":"TV-PG","allowedKinds":["movie","tv","anime"]}');
           UPDATE catalog SET metadata=json_set(metadata,'$.kind','movie','$.certification','TV-MA') WHERE id=11;"#,
    );
    let (status, body) = get(&h, "/api/library").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["catalogId"], 10);
    for url in ["/api/catalog/11", "/api/catalog/11/breakdown"] {
        assert_eq!(get(&h, url).await.0, StatusCode::FORBIDDEN);
    }
}
