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

const SECRET: &str = "requests-test-session-secret-0123456789";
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
    std::fs::write(
        assets.join("index.html"),
        "<!doctype html><title>Stories</title>",
    )
    .unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner Name',1,1,0,NULL);",
        )?;
        soh_core::library::Library::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.message().to_string()))?;
        conn.execute_batch(soh_core::reading_history::SCHEMA)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "movie",
                "Example Film",
                "tmdb",
                "10",
                json!({
                    "kind": "movie", "title": "Example Film", "provider": "tmdb",
                    "providerId": "10", "ref": "tmdb:movie:10", "certification": "G",
                    "cover": "https://images.example.test/10.jpg", "authors": []
                }).to_string()
            ],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "tv",
                "Example Show",
                "tmdb",
                "20",
                json!({
                    "kind": "tv", "title": "Example Show", "provider": "tmdb",
                    "providerId": "20", "ref": "tmdb:tv:20", "certification": "TV-G",
                    "cover": "https://images.example.test/20.jpg", "authors": [],
                    "status": "Ended", "seasonList": [
                        {"number": 1, "name": "Season 1", "episodeCount": 2, "airDate": "2020-01-01"},
                        {"number": 2, "name": "Season 2", "episodeCount": 1, "airDate": "2021-01-01"}
                    ],
                    "episodes": [
                        {"season": 1, "number": 1, "name": "One", "airDate": "2020-01-01"},
                        {"season": 1, "number": 2, "name": "Two", "airDate": "2020-01-08"},
                        {"season": 2, "number": 1, "name": "Three", "airDate": "2021-01-01"}
                    ]
                }).to_string()
            ],
        )?;
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            rusqlite::params![
                "manga",
                "Example Manga",
                "suwayomi",
                "30",
                json!({
                    "kind": "manga", "title": "Example Manga", "provider": "suwayomi",
                    "providerId": "30", "ref": "suwayomi:manga:30", "certification": "G",
                    "cover": "https://images.example.test/30.jpg", "authors": [],
                    "nativeSource": {"key": "native:example", "name": "Built-in source"},
                    "chapters": [{"number": 1, "name": "Start"}, {"number": 5, "name": "Five"}]
                }).to_string()
            ],
        )?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path().to_string_lossy(),
    }))
    .unwrap();
    let state = AppState::new(config, db, assets);
    Harness {
        app: router(state),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self, csrf: &str) -> String {
        let mut session = Map::new();
        session.insert("user_id".into(), json!(1));
        session.insert("owner_session".into(), json!(OWNER_TOKEN));
        session.insert("csrf".into(), json!(csrf));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }

    fn db(&self) -> Db {
        Db::open(&self.db_path).unwrap()
    }
}

fn request(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie("csrf-token"));
    if body.is_some() || method == "DELETE" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
            if method == "DELETE" {
                Body::from("{}")
            } else {
                Body::empty()
            }
        }))
        .unwrap()
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let response = h
        .app
        .clone()
        .oneshot(request(h, method, uri, body))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn create_list_and_detail_request_match_python_shapes() {
    let h = harness();
    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        body,
        json!({
            "id": 1, "status": "saved", "downloadsEnabled": false,
            "message": "Saved to Stories on Hand. Requests are currently paused."
        })
    );

    let (status, body) = send(&h, "GET", "/api/requests?kind=movie", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["downloadsEnabled"], false);
    assert_eq!(body["collections"], json!([]));
    assert_eq!(body["items"][0]["id"], 1);
    assert_eq!(body["items"][0]["catalogId"], 1);
    assert_eq!(body["items"][0]["title"], "Example Film");
    assert_eq!(body["items"][0]["state"], "saved");
    assert_eq!(body["items"][0]["canDelete"], true);

    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["item"]["id"], 1);
    assert_eq!(body["item"]["catalogId"], 1);
    assert_eq!(body["item"]["cover"], "https://images.example.test/10.jpg");
    assert_eq!(body["downloadsEnabled"], false);
}

#[tokio::test]
async fn cancel_removes_owned_request_and_missing_is_404() {
    let h = harness();
    let (status, _) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = send(&h, "DELETE", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "ok": true,
            "message": "Request removed from Stories on Hand. Library files and active downloads were kept."
        })
    );
    let db = h.db();
    let conn = db.read().unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    drop(conn);

    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Request not found.");
}

#[tokio::test]
async fn advanced_request_accepts_seasons_episodes_and_chapter_ranges() {
    let h = harness();
    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({
        "catalogId": 2,
        "seasonSelection": {"seasons": [1], "futureSeasons": false}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, listed) = send(&h, "GET", "/api/requests", None).await;
    assert_eq!(status, StatusCode::OK);
    let row = listed["items"].as_array().unwrap().iter().find(|row| row["catalogId"] == 2).unwrap();
    assert_eq!(row["seasonSelection"]["mode"], "selected");
    assert_eq!(row["seasonSelection"]["seasons"], json!([1]));

    let (status, seasons) = send(&h, "GET", "/api/catalog/2/seasons", None).await;
    assert_eq!(status, StatusCode::OK, "{seasons}");
    assert_eq!(seasons["requestId"], 1);
    assert_eq!(seasons["selection"]["seasons"], json!([1]));
    assert_eq!(seasons["items"][0]["requested"], true);
    assert_eq!(seasons["items"][1]["requested"], false);

    let (status, episodes) = send(&h, "GET", "/api/catalog/2/episodes?season=1&page=1", None).await;
    assert_eq!(status, StatusCode::OK, "{episodes}");
    assert_eq!(episodes["total"], 2);
    assert_eq!(episodes["hasMore"], false);
    assert_eq!(episodes["items"][0]["number"], 1);
    assert_eq!(episodes["items"][0]["requestedByYou"], true);
    assert_eq!(episodes["items"][0]["aired"], true);

    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({
        "catalogId": 2,
        "seasonSelection": {"seasons": [], "episodeSelection": {"season": 2, "page": 1, "numbers": [1]}}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, listed) = send(&h, "GET", "/api/requests", None).await;
    let row = listed["items"].as_array().unwrap().iter().find(|row| row["catalogId"] == 2).unwrap();
    assert_eq!(row["seasonSelection"]["seasons"], json!([1]));
    assert_eq!(row["seasonSelection"]["episodes"]["2"], json!([1]));

    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({
        "catalogId": 3,
        "chapterSelection": {"from": 1, "through": 5}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, listed) = send(&h, "GET", "/api/requests", None).await;
    let row = listed["items"].as_array().unwrap().iter().find(|row| row["catalogId"] == 3).unwrap();
    assert_eq!(row["chapterRanges"], json!([[1, 5]]));
    let (status, chapters) = send(&h, "GET", "/api/catalog/3/chapters", None).await;
    assert_eq!(status, StatusCode::OK, "{chapters}");
    assert_eq!(chapters["chapterRanges"], json!([[1, 5]]));
    assert_eq!(chapters["wholeSeries"], false);
}

#[tokio::test]
async fn tags_crud_assignment_and_request_filter_round_trip() {
    let h = harness();
    let (status, _) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 2}))).await;
    assert_eq!(status, StatusCode::CREATED);

    // Admin tag CRUD.
    let (status, body) = send(&h, "POST", "/api/admin/tags", Some(json!({"name": "Keepers", "color": "#336699"}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tag_id = body["tag"]["id"].as_i64().unwrap();
    assert_eq!(body["tag"]["name"], "Keepers");
    let (status, body) = send(&h, "POST", "/api/admin/tags", Some(json!({"name": "keepers"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = send(&h, "PUT", &format!("/api/admin/tags/{tag_id}"), Some(json!({"name": "Favourites"}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["tag"]["name"], "Favourites");
    assert_eq!(body["tag"]["color"], "#336699");

    // Assign tags to request 1 (creates "4K"), unassigned request 2.
    let (status, body) = send(&h, "POST", "/api/requests/1/tags", Some(json!({"tags": ["Favourites", "4K"]}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["tags"], json!(["4K", "Favourites"]));

    // Detail and list reflect the tags; filter narrows to the tagged request.
    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["item"]["tags"], json!(["4K", "Favourites"]));
    let (status, body) = send(&h, "GET", "/api/requests", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 2);
    let (status, body) = send(&h, "GET", "/api/requests?tag=Favourites", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["id"], 1);
    let (status, body) = send(&h, "GET", "/api/requests?tag=favourites", None).await;
    assert_eq!(body["total"], 1, "tag filter is case-insensitive: {body}");

    // Any signed-in account can read the tag list; counts match.
    let (status, body) = send(&h, "GET", "/api/tags", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tags = body["tags"].as_array().unwrap();
    assert_eq!(tags.len(), 2);
    let fav = tags.iter().find(|t| t["name"] == "Favourites").unwrap();
    assert_eq!(fav["count"], 1);

    // Removing a tag from a request and deleting a tag.
    let (status, body) = send(&h, "POST", "/api/requests/1/tags", Some(json!({"tags": []}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["tags"], json!([]));
    let (status, body) = send(&h, "DELETE", &format!("/api/admin/tags/{tag_id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(&h, "DELETE", &format!("/api/admin/tags/{tag_id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Unknown request and bad payloads.
    let (status, _) = send(&h, "POST", "/api/requests/999/tags", Some(json!({"tags": ["x"]}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&h, "POST", "/api/requests/2/tags", Some(json!({"tags": "x"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(&h, "POST", "/api/admin/tags", Some(json!({"name": ""}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn confirm_schedules_the_job_and_reports_its_real_state() {
    let h = harness();
    {
        let db = h.db();
        db.write(|conn| {
            soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
            soh_core::engine::set_downloads_enabled(conn, true)
                .map_err(soh_core::Error::Invalid)?;
            // A released movie, so the job is queued instead of release-gated.
            let mut item: Value = serde_json::from_str(
                &conn
                    .query_row("SELECT metadata FROM catalog WHERE id=1", [], |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap(),
            )
            .unwrap();
            item["regionalReleaseDates"] = json!({"US":{"physical":"2020-01-01"}});
            item["releaseDatesProviderId"] = json!("10");
            item["releaseDatesCheckedAt"] = json!(now_secs());
            conn.execute(
                "UPDATE catalog SET metadata=? WHERE id=1",
                [item.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    }

    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["status"], "queued", "{body}");
    assert_eq!(body["downloadsEnabled"], true);
    assert_eq!(
        body["message"],
        "Request queued. Stories on Hand will search your providers and choose a matching copy."
    );

    // The request really has a queued job attached, so the Requests page and
    // the confirmation toast describe the same state.
    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["state"], "queued", "{body}");
    let db = h.db();
    let conn = db.read().unwrap();
    let jobs: i64 = conn
        .query_row(
            "SELECT count(*) FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=1 AND j.state='queued'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 1);

    // A saved request with downloads enabled (an older row, or one whose job
    // was never created) must not claim downloads were disabled.
    drop(conn);
    {
        let db = h.db();
        db.write(|conn| {
            conn.execute("DELETE FROM job_subscription WHERE request_id=1", [])?;
            conn.execute("DELETE FROM acquisition_job WHERE request_id=1", [])?;
            Ok(())
        })
        .unwrap();
    }
    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["state"], "saved", "{body}");
    assert_eq!(
        body["item"]["message"],
        "Not started yet. Use Start request to begin.",
        "{body}"
    );
}

#[tokio::test]
async fn release_gated_confirm_does_not_promise_a_search() {
    let h = harness();
    {
        let db = h.db();
        db.write(|conn| {
            soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
            soh_core::engine::set_downloads_enabled(conn, true)
                .map_err(soh_core::Error::Invalid)?;
            Ok(())
        })
        .unwrap();
    }
    // The fixture movie has no release date, so it is held rather than queued.
    let (status, body) = send(&h, "POST", "/api/requests", Some(json!({"catalogId": 1}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_ne!(body["status"], "queued", "{body}");
    assert_ne!(body["status"], "saved", "{body}");
    let message = body["message"].as_str().unwrap_or("");
    assert!(!message.contains("will search your providers"), "{body}");
    let (status, body) = send(&h, "GET", "/api/requests/1", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["item"]["state"], "unreleased", "{body}");
}
