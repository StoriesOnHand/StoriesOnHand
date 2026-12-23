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

const SECRET: &str = "storybuilder-test-session-secret-0123456789";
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
        soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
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

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.send("GET", uri, None).await
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test")
            .header(header::COOKIE, self.cookie("csrf-token"));
        if body.is_some() || method == "DELETE" {
            builder = builder
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, PUBLIC_URL);
        }
        let request = builder
            .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
                if method == "DELETE" {
                    Body::from("{}")
                } else {
                    Body::empty()
                }
            }))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }
}

fn insert_catalog(conn: &rusqlite::Connection, id: i64, kind: &str, title: &str, metadata: Value) {
    conn.execute(
        "INSERT INTO catalog(id,kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            id,
            kind,
            title,
            if kind == "manga" || kind == "manhwa" || kind == "webtoon" {
                "suwayomi"
            } else {
                "tmdb"
            },
            id.to_string(),
            metadata.to_string()
        ],
    )
    .unwrap();
}

fn insert_request(
    conn: &rusqlite::Connection,
    id: i64,
    catalog_id: i64,
    created_at: &str,
) {
    conn.execute(
        "INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(?,1,?,?)",
        rusqlite::params![id, catalog_id, created_at],
    )
    .unwrap();
}

#[tokio::test]
async fn request_list_paginates_with_totals_and_has_more() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        for i in 1..=5 {
            insert_catalog(
                conn,
                100 + i,
                "movie",
                &format!("Film {i}"),
                json!({
                    "kind": "movie", "title": format!("Film {i}"), "provider": "tmdb",
                    "providerId": (100 + i).to_string(), "ref": format!("tmdb:movie:{}", 100 + i),
                    "authors": []
                }),
            );
            insert_request(conn, i, 100 + i, &format!("2026-01-0{i}T00:00:00Z"));
        }
        insert_catalog(
            conn,
            200,
            "tv",
            "Show Filter",
            json!({
                "kind": "tv", "title": "Show Filter", "provider": "tmdb",
                "providerId": "200", "ref": "tmdb:tv:200", "authors": []
            }),
        );
        insert_request(conn, 6, 200, "2026-01-06T00:00:00Z");
        Ok(())
    })
    .unwrap();

    let (status, page1) = h.get("/api/requests?kind=movie&page=1&per_page=2").await;
    assert_eq!(status, StatusCode::OK, "{page1}");
    assert_eq!(page1["page"], 1);
    assert_eq!(page1["perPage"], 2);
    assert_eq!(page1["total"], 5);
    assert_eq!(page1["totalPages"], 3);
    assert_eq!(page1["hasMore"], true);
    let ids: Vec<i64> = page1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![5, 4], "{page1}");

    let (status, page2) = h.get("/api/requests?kind=movie&page=2&per_page=2").await;
    assert_eq!(status, StatusCode::OK, "{page2}");
    assert_eq!(page2["page"], 2);
    assert_eq!(page2["perPage"], 2);
    assert_eq!(page2["total"], 5);
    assert_eq!(page2["totalPages"], 3);
    assert_eq!(page2["hasMore"], true);
    let ids: Vec<i64> = page2["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![3, 2], "{page2}");

    let (status, page3) = h.get("/api/requests?kind=movie&page=3&per_page=2").await;
    assert_eq!(status, StatusCode::OK, "{page3}");
    assert_eq!(page3["page"], 3);
    assert_eq!(page3["total"], 5);
    assert_eq!(page3["totalPages"], 3);
    assert_eq!(page3["hasMore"], false);
    assert_eq!(page3["items"].as_array().unwrap().len(), 1);
    assert_eq!(page3["items"][0]["id"], 1);

    let (status, defaulted) = h.get("/api/requests?page=0&per_page=500").await;
    assert_eq!(status, StatusCode::OK, "{defaulted}");
    assert_eq!(defaulted["page"], 1);
    assert_eq!(defaulted["perPage"], 20);
    assert_eq!(defaulted["total"], 6);
    assert_eq!(defaulted["totalPages"], 1);
    assert_eq!(defaulted["hasMore"], false);
    assert_eq!(defaulted["items"].as_array().unwrap().len(), 6);

    let (status, empty) = h.get("/api/requests?kind=movie&page=9&per_page=2").await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["page"], 9);
    assert_eq!(empty["total"], 5);
    assert_eq!(empty["totalPages"], 3);
    assert_eq!(empty["hasMore"], false);
    assert_eq!(empty["items"], json!([]));
}

#[tokio::test]
async fn request_list_reflects_live_acquisition_state_message_and_progress() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            10,
            "movie",
            "Live Film",
            json!({
                "kind": "movie", "title": "Live Film", "provider": "tmdb",
                "providerId": "10", "ref": "tmdb:movie:10", "authors": []
            }),
        );
        insert_request(conn, 1, 10, "2026-01-01T00:00:00Z");
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
             VALUES(1,1,10,'title','{}','downloading','Downloading Live Film 42%',42.5,'2026-01-01T00:00:00Z')",
            [],
        )?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(1,1)", [])?;

        insert_catalog(
            conn,
            20,
            "tv",
            "Multi Show",
            json!({
                "kind": "tv", "title": "Multi Show", "provider": "tmdb",
                "providerId": "20", "ref": "tmdb:tv:20", "authors": []
            }),
        );
        insert_request(conn, 2, 20, "2026-01-02T00:00:00Z");
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
             VALUES(2,2,20,'s01e01','{}','available','Episode one ready',100.0,'2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
             VALUES(3,2,20,'s01e02','{}','downloading','Downloading episode two',50.0,'2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(2,2)", [])?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(2,3)", [])?;
        Ok(())
    })
    .unwrap();

    let (status, body) = h.get("/api/requests").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["downloadsEnabled"], false);
    let single = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == 1)
        .unwrap();
    assert_eq!(single["state"], "downloading", "{single}");
    assert_eq!(single["message"], "Downloading Live Film 42%", "{single}");
    assert_eq!(single["progress"], json!(42.5), "{single}");
    assert_eq!(single["ready"], 0, "{single}");
    assert_eq!(single["total"], 1, "{single}");
    assert_eq!(single["destination"], "Movies", "{single}");

    let multi = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == 2)
        .unwrap();
    assert_eq!(multi["state"], "partial", "{multi}");
    assert_eq!(multi["message"], "1 of 2 episodes ready", "{multi}");
    assert_eq!(multi["progress"], json!(75.0), "{multi}");
    assert_eq!(multi["ready"], 1, "{multi}");
    assert_eq!(multi["total"], 2, "{multi}");
    assert_eq!(multi["destination"], "TV Shows", "{multi}");
}

#[tokio::test]
async fn tv_title_job_expands_into_episode_jobs_and_summarizes() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            30,
            "tv",
            "Example Show",
            json!({
                "kind": "tv", "title": "Example Show", "provider": "tmdb",
                "providerId": "30", "ref": "tmdb:tv:30", "authors": [],
                "status": "Ended", "seasonList": [
                    {"number": 0, "name": "Specials", "episodeCount": 1},
                    {"number": 1, "name": "Season 1", "episodeCount": 2, "airDate": "2020-01-01"},
                    {"number": 2, "name": "Season 2", "episodeCount": 1, "airDate": "2021-01-01"}
                ]
            }),
        );
        insert_request(conn, 1, 30, "2026-01-01T00:00:00Z");
        insert_catalog(
            conn,
            31,
            "anime",
            "Example Anime",
            json!({
                "kind": "anime", "title": "Example Anime", "provider": "tmdb",
                "providerId": "31", "ref": "tmdb:anime:31", "authors": [],
                "seasonList": [
                    {"number": 0, "name": "Specials", "episodeCount": 1},
                    {"number": 1, "name": "Season 1", "episodeCount": 2, "airDate": "2020-01-01"},
                    {"number": 2, "name": "Season 2", "episodeCount": 1, "airDate": "2021-01-01"}
                ]
            }),
        );
        insert_request(conn, 2, 31, "2026-01-02T00:00:00Z");
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
             VALUES(1,1,30,'title','{\"manual\":false}','queued','',0,'2026-01-01T00:00:00Z')",
            [],
        )?;
        conn.execute(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
             VALUES(2,2,31,'title','{\"manual\":false,\"_tvScope\":{\"mode\":\"selected\",\"seasons\":[2],\"includeSpecials\":false}}','queued','',0,'2026-01-02T00:00:00Z')",
            [],
        )?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(1,1)", [])?;
        conn.execute("INSERT INTO job_subscription(request_id,job_id) VALUES(2,2)", [])?;
        soh_core::engine::set_downloads_enabled(conn, true).map_err(soh_core::Error::Invalid)?;
        Ok(())
    })
    .unwrap();

    let config = json!({});
    let conn = rusqlite::Connection::open(&h.db_path).unwrap();
    let message = soh_core::engine_runtime::tick(&conn, &config).unwrap();
    assert!(message.contains("expanded job 1 into 3 episodes"), "{message}");
    assert!(message.contains("expanded job 2 into 1 episodes"), "{message}");

    let conn = db.read().unwrap();
    let state: String = conn
        .query_row(
            "SELECT state FROM acquisition_job WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "expanded");
    let title_message: String = conn
        .query_row(
            "SELECT message FROM acquisition_job WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title_message, "3 episodes scheduled.");

    let keys: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT unit_key FROM acquisition_job WHERE catalog_id=30 AND unit_key<>'title' ORDER BY unit_key")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    };
    assert_eq!(keys, vec!["s01e01", "s01e02", "s02e01"]);

    let anime_keys: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT unit_key FROM acquisition_job WHERE catalog_id=31 AND unit_key<>'title' ORDER BY unit_key")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect()
    };
    assert_eq!(anime_keys, vec!["s02e01"]);

    let unit: String = conn
        .query_row(
            "SELECT unit FROM acquisition_job WHERE catalog_id=30 AND unit_key='s02e01'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let unit: Value = serde_json::from_str(&unit).unwrap();
    assert_eq!(unit["season"], json!(2));
    assert_eq!(unit["episode"], json!(1));

    let subscriptions: i64 = conn
        .query_row(
            "SELECT count(*) FROM job_subscription s JOIN acquisition_job j ON j.id=s.job_id WHERE j.catalog_id=30 AND j.unit_key<>'title'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(subscriptions, 3);
    drop(conn);

    let (status, listed) = h.get("/api/requests?kind=tv").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let row = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == 1)
        .unwrap();
    assert_eq!(row["total"], 3, "{row}");
    assert_eq!(row["ready"], 0, "{row}");
    assert_eq!(row["message"], "0 of 3 episodes ready", "{row}");
    assert_eq!(row["state"], "queued", "{row}");
}

#[tokio::test]
async fn explore_options_returns_genres_and_providers_and_rejects_bad_region() {
    let h = harness();
    let (status, movie) = h.get("/api/explore/options?kind=movie&region=US").await;
    assert_eq!(status, StatusCode::OK, "{movie}");
    assert_eq!(movie["region"], "US");
    let movie_genres = movie["genres"].as_array().unwrap();
    assert!(!movie_genres.is_empty(), "{movie}");
    assert!(movie_genres.iter().any(|g| g["name"] == "Action"), "{movie}");
    assert!(movie_genres.iter().all(|g| g["id"].is_i64() && g["name"].is_string()));
    let movie_providers = movie["providers"].as_array().unwrap();
    assert!(!movie_providers.is_empty(), "{movie}");
    assert!(movie_providers.iter().all(|p| p["id"].is_i64() && p["name"].is_string()));
    assert_eq!(movie["sorts"], json!(["popular", "rating", "newest", "oldest"]));

    let (status, tv) = h.get("/api/explore/options?kind=tv&region=GB").await;
    assert_eq!(status, StatusCode::OK, "{tv}");
    assert_eq!(tv["region"], "GB");
    let tv_genres = tv["genres"].as_array().unwrap();
    assert!(!tv_genres.is_empty(), "{tv}");
    assert!(tv_genres.iter().any(|g| g["name"] == "Action & Adventure"), "{tv}");
    assert!(tv_genres.iter().all(|g| g["name"] != "Action"), "{tv}");
    assert!(!tv["providers"].as_array().unwrap().is_empty(), "{tv}");

    for (uri, expected) in [
        ("/api/explore/options?kind=movie&region=usa", "Choose a two-letter country code."),
        ("/api/explore/options?kind=tv&region=u", "Choose a two-letter country code."),
        ("/api/explore/options?kind=movie&region=U1", "Choose a two-letter country code."),
        ("/api/explore/options?kind=book&region=US", "Choose a video category."),
    ] {
        let (status, body) = h.get(uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["message"], expected, "{uri}: {body}");
    }
}

#[tokio::test]
async fn illustrated_reading_discover_search_and_charts_use_local_catalog() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            11,
            "manga",
            "Solanin",
            json!({
                "kind": "manga", "provider": "anilist", "providerId": "11",
                "ref": "anilist:manga:11", "title": "Solanin", "rating": 8.4
            }),
        );
        insert_catalog(
            conn,
            12,
            "manhwa",
            "Solo Leveling",
            json!({
                "kind": "manhwa", "provider": "anilist", "providerId": "12",
                "ref": "anilist:manhwa:12", "title": "Solo Leveling",
                "aliases": ["Na Honjaman Level Up"], "rating": 8.7
            }),
        );
        insert_catalog(
            conn,
            13,
            "webtoon",
            "Tower of God",
            json!({
                "kind": "webtoon", "provider": "suwayomi", "providerId": "13",
                "ref": "suwayomi:webtoon:13", "title": "Tower of God", "rating": 9.1
            }),
        );
        Ok(())
    })
    .unwrap();

    for (kind, title, catalog_id) in [
        ("manga", "Solanin", 11),
        ("manhwa", "Solo Leveling", 12),
        ("webtoon", "Tower of God", 13),
    ] {
        let (status, body) = h.get(&format!("/api/discover?kind={kind}")).await;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body["items"][0]["title"], title, "{kind}: {body}");
        assert_eq!(body["items"][0]["kind"], kind, "{kind}: {body}");
        assert_eq!(body["items"][0]["catalogId"], catalog_id, "{kind}: {body}");

        let (status, paged) = h
            .get(&format!("/api/discover?kind={kind}&page=1&per_page=12"))
            .await;
        assert_eq!(status, StatusCode::OK, "{kind}: {paged}");
        assert_eq!(paged["total"], 1, "{kind}: {paged}");
        assert_eq!(paged["hasMore"], false, "{kind}: {paged}");

        let (status, chart) = h
            .get(&format!("/api/charts?kind={kind}&region=world"))
            .await;
        assert_eq!(status, StatusCode::OK, "{kind}: {chart}");
        assert_eq!(chart["kind"], kind, "{kind}: {chart}");
        assert_eq!(chart["items"][0]["title"], title, "{kind}: {chart}");
        assert_eq!(chart["items"][0]["chartRank"], 1, "{kind}: {chart}");
    }

    let (status, search) = h.get("/api/search?q=honjaman&kind=manhwa").await;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert_eq!(search["items"][0]["title"], "Solo Leveling", "{search}");
    assert_eq!(search["items"][0]["kind"], "manhwa", "{search}");

    let (status, search) = h.get("/api/search?q=solanin&kind=manga").await;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert_eq!(search["items"][0]["title"], "Solanin", "{search}");

    let (status, search) = h.get("/api/search?q=tower&kind=webtoon").await;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert_eq!(search["items"][0]["title"], "Tower of God", "{search}");
}

fn insert_job(
    conn: &rusqlite::Connection,
    id: i64,
    request_id: i64,
    catalog_id: i64,
    unit_key: &str,
    state: &str,
    message: &str,
    progress: f64,
) {
    conn.execute(
        "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,updated)
         VALUES(?,?,?,?,'{}',?,?,?,'2026-01-01T00:00:00Z')",
        rusqlite::params![id, request_id, catalog_id, unit_key, state, message, progress],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO job_subscription(request_id,job_id) VALUES(?,?)",
        rusqlite::params![request_id, id],
    )
    .unwrap();
}

#[tokio::test]
async fn request_summary_counts_blocked_chapter_jobs_and_ignores_expanded_title_row() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            40,
            "manga",
            "Chapters Story",
            json!({
                "kind": "manga", "title": "Chapters Story", "provider": "suwayomi",
                "providerId": "40", "ref": "suwayomi:manga:40", "authors": []
            }),
        );
        insert_request(conn, 1, 40, "2026-01-01T00:00:00Z");
        insert_job(conn, 1, 1, 40, "title", "expanded", "3 chapters scheduled.", 0.0);
        insert_job(conn, 2, 1, 40, "chapter:1", "available", "Chapter one ready", 100.0);
        insert_job(conn, 3, 1, 40, "chapter:2", "available", "Chapter two ready", 100.0);
        insert_job(conn, 4, 1, 40, "chapter:3", "blocked", "Chapter three is blocked", 0.0);
        Ok(())
    })
    .unwrap();

    let (status, listed) = h.get("/api/requests").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let row = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == 1)
        .unwrap();
    assert_eq!(row["state"], "partial", "{row}");
    assert_eq!(row["ready"], 2, "{row}");
    assert_eq!(row["total"], 3, "{row}");
    assert_eq!(row["message"], "2 of 3 chapters ready", "{row}");

    let (status, detail) = h.get("/api/requests/1").await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let item = &detail["item"];
    assert_eq!(item["state"], "partial", "{item}");
    assert_eq!(item["ready"], 2, "{item}");
    assert_eq!(item["total"], 3, "{item}");
    assert_eq!(item["message"], "2 of 3 chapters ready", "{item}");
}

#[tokio::test]
async fn request_summary_prefers_blocked_and_child_states_over_title_rows() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            41,
            "tv",
            "Blocked Show",
            json!({
                "kind": "tv", "title": "Blocked Show", "provider": "tmdb",
                "providerId": "41", "ref": "tmdb:tv:41", "authors": []
            }),
        );
        insert_request(conn, 2, 41, "2026-01-01T00:00:00Z");
        // A retrying title row is parent metadata while unit children exist.
        insert_job(conn, 10, 2, 41, "title", "retrying", "Retry requested.", 0.0);
        insert_job(conn, 11, 2, 41, "s01e01", "waiting", "Waiting for a match", 0.0);
        insert_job(conn, 12, 2, 41, "s01e02", "blocked", "Needs attention", 0.0);

        insert_catalog(
            conn,
            42,
            "tv",
            "Retrying Show",
            json!({
                "kind": "tv", "title": "Retrying Show", "provider": "tmdb",
                "providerId": "42", "ref": "tmdb:tv:42", "authors": []
            }),
        );
        insert_request(conn, 3, 42, "2026-01-02T00:00:00Z");
        insert_job(conn, 20, 3, 42, "title", "expanded", "2 episodes scheduled.", 0.0);
        insert_job(conn, 21, 3, 42, "s01e01", "retrying", "Trying another copy", 0.0);
        insert_job(conn, 22, 3, 42, "s01e02", "waiting", "Waiting for a match", 0.0);

        insert_catalog(
            conn,
            43,
            "tv",
            "Ready Show",
            json!({
                "kind": "tv", "title": "Ready Show", "provider": "tmdb",
                "providerId": "43", "ref": "tmdb:tv:43", "authors": []
            }),
        );
        insert_request(conn, 4, 43, "2026-01-03T00:00:00Z");
        insert_job(conn, 30, 4, 43, "title", "expanded", "2 episodes scheduled.", 0.0);
        insert_job(conn, 31, 4, 43, "s01e01", "available", "Episode one ready", 100.0);
        insert_job(conn, 32, 4, 43, "s01e02", "available", "Episode two ready", 100.0);
        Ok(())
    })
    .unwrap();

    let (status, listed) = h.get("/api/requests").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let rows = listed["items"].as_array().unwrap();

    let blocked = rows.iter().find(|row| row["id"] == 2).unwrap();
    assert_eq!(blocked["state"], "blocked", "{blocked}");
    assert_eq!(blocked["ready"], 0, "{blocked}");
    assert_eq!(blocked["total"], 2, "{blocked}");
    assert_eq!(blocked["message"], "0 of 2 episodes ready", "{blocked}");

    let retrying = rows.iter().find(|row| row["id"] == 3).unwrap();
    assert_eq!(retrying["state"], "retrying", "{retrying}");
    assert_eq!(retrying["total"], 2, "{retrying}");
    assert_eq!(retrying["ready"], 0, "{retrying}");

    let ready = rows.iter().find(|row| row["id"] == 4).unwrap();
    assert_eq!(ready["state"], "available", "{ready}");
    assert_eq!(ready["ready"], 2, "{ready}");
    assert_eq!(ready["total"], 2, "{ready}");
    assert_eq!(ready["message"], "2 of 2 episodes ready", "{ready}");
}

#[tokio::test]
async fn request_summary_reports_season_pack_progress_without_inflating_unit_counts() {
    let h = harness();
    let db = h.db();
    db.write(|conn| {
        insert_catalog(
            conn,
            44,
            "tv",
            "Pack Show",
            json!({
                "kind": "tv", "title": "Pack Show", "provider": "tmdb",
                "providerId": "44", "ref": "tmdb:tv:44", "authors": []
            }),
        );
        insert_request(conn, 5, 44, "2026-01-01T00:00:00Z");
        insert_job(conn, 40, 5, 44, "s01e01", "available", "Episode one ready", 100.0);
        insert_job(conn, 41, 5, 44, "s01e02", "available", "Episode two ready", 100.0);
        insert_job(conn, 42, 5, 44, "season-pack:1", "downloading", "Downloading season 1 pack", 35.0);

        insert_catalog(
            conn,
            45,
            "tv",
            "Pack Only Show",
            json!({
                "kind": "tv", "title": "Pack Only Show", "provider": "tmdb",
                "providerId": "45", "ref": "tmdb:tv:45", "authors": []
            }),
        );
        insert_request(conn, 6, 45, "2026-01-02T00:00:00Z");
        insert_job(conn, 50, 6, 45, "season-pack:1", "downloading", "Downloading season 1 pack", 60.0);
        Ok(())
    })
    .unwrap();

    let (status, listed) = h.get("/api/requests").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let rows = listed["items"].as_array().unwrap();

    let mixed = rows.iter().find(|row| row["id"] == 5).unwrap();
    assert_eq!(mixed["state"], "partial", "{mixed}");
    assert_eq!(mixed["ready"], 2, "{mixed}");
    assert_eq!(mixed["total"], 2, "{mixed}");
    assert_eq!(mixed["progress"], json!(35.0), "{mixed}");
    assert_eq!(
        mixed["message"],
        "2 of 2 episodes ready · season pack in progress",
        "{mixed}"
    );

    let pack_only = rows.iter().find(|row| row["id"] == 6).unwrap();
    assert_eq!(pack_only["state"], "downloading", "{pack_only}");
    assert_eq!(pack_only["total"], 1, "{pack_only}");
    assert_eq!(pack_only["progress"], json!(60.0), "{pack_only}");
}
