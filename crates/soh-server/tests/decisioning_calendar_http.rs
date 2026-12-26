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

const SECRET: &str = "decisioning-test-session-secret-0123456789";
const TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    api_key: String,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "ok").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    let today = soh_core::calendar::today_utc();
    let soon = soh_core::calendar::add_days(&today, 3).unwrap();
    let api_key = db
        .write(|conn| {
            conn.execute_batch(
                "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER);
                 CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL,seen REAL);
                 CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
                 CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
                 CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
                 CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,UNIQUE(kind,provider,provider_id));
                 CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT,variant TEXT DEFAULT 'standard',edition TEXT DEFAULT 'any');
                 CREATE TABLE taste_feedback(user_id INTEGER,catalog_id INTEGER,value INTEGER,PRIMARY KEY(user_id,catalog_id));
                 CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);
                 INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
                 INSERT INTO engine_setting VALUES('visible-media-types','[\"movie\",\"tv\",\"book\"]');",
            )?;
            conn.execute(
                "INSERT INTO owner_session VALUES(?,?,?)",
                rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(10,'movie','tmdb','10','Future Film',?)",
                [json!({
                    "kind": "movie", "provider": "tmdb", "providerId": "10",
                    "ref": "tmdb:movie:10", "title": "Future Film", "regionalReleaseDates":{"US":{"physical":"2026-01-05"}}
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(30,'tv','tmdb','30','Schedule Show',?)",
                [json!({
                    "kind": "tv", "provider": "tmdb", "providerId": "30",
                    "ref": "tmdb:tv:30", "title": "Schedule Show", "status": "Continuing",
                    "episodes": [
                        {"season": 1, "number": 1, "airDate": "2026-01-06", "title": "Pilot"},
                        {"season": 1, "number": 2, "airDate": "2026-01-13", "title": "Second"},
                        {"season": 1, "number": 3, "airDate": "2025-01-01", "title": "Old"}
                    ]
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(31,'book','openlibrary','31','Book No Date',?)",
                [json!({"kind": "book", "title": "Book No Date"}).to_string()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(32,'book','openlibrary','32','Book Dated',?)",
                [json!({
                    "kind": "book", "title": "Book Dated", "releaseDate": "2026-01-10"
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(33,'tv','tmdb','33','Cancelled Show',?)",
                [json!({
                    "kind": "tv", "title": "Cancelled Show", "status": "Cancelled",
                    "episodes": [{"season": 1, "number": 1, "airDate": "2025-02-01"}]
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO catalog VALUES(40,'movie','tmdb','40','Soon Film',?)",
                [json!({
                    "kind": "movie", "title": "Soon Film", "regionalReleaseDates":{"US":{"streaming":soon}}
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO request VALUES(20,1,10,'2026-01-01T00:00:00Z','standard','any')",
                [],
            )?;
            let created = soh_core::api_keys::create(conn, 1, &json!({"name": "calendar", "scope": "read"}))
                .map_err(soh_core::Error::Invalid)?;
            Ok(created["token"].as_str().unwrap_or("").to_string())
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
        api_key,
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
        with_cookie: bool,
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test");
        if with_cookie {
            request = request.header(header::COOKIE, self.cookie());
        }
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

    async fn request(&self, method: &str, uri: &str, body: Body) -> (StatusCode, Value) {
        let (status, _, text) = self.raw(method, uri, body, true).await;
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, value)
    }
}

#[tokio::test]
async fn release_profiles_and_quality_definitions_admin_crud() {
    let h = harness();

    let (status, created) = h
        .request(
            "POST",
            "/api/admin/release-profiles",
            Body::from(
                r#"{"name":"Books","mustContain":["epub"],"mustNotContain":["sample"],"preferred":[{"word":"retail","score":25}],"tags":["vip"]}"#,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["profile"]["mustContain"], json!(["epub"]));

    let (status, listed) = h.request("GET", "/api/admin/release-profiles", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["profiles"].as_array().unwrap().len(), 1);

    let (status, updated) = h
        .request(
            "PUT",
            &format!("/api/admin/release-profiles/{id}"),
            Body::from(r#"{"mustNotContain":["sample","draft"]}"#),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["profile"]["mustNotContain"], json!(["sample", "draft"]));
    assert_eq!(updated["profile"]["name"], "Books");

    let (status, _) = h
        .request(
            "POST",
            "/api/admin/release-profiles",
            Body::from(r#"{"name":"Bad","preferred":[{"word":"x","score":1.5}]}"#),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, response) = h
        .request("DELETE", &format!("/api/admin/release-profiles/{id}"), Body::from("{}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let (_, listed) = h.request("GET", "/api/admin/release-profiles", Body::empty()).await;
    assert!(listed["profiles"].as_array().unwrap().is_empty());

    // Editable quality definitions: replace list, upsert one, delete one.
    let (status, saved) = h
        .request(
            "POST",
            "/api/admin/quality-definitions",
            Body::from(
                r#"{"definitions":[{"quality":"WEBDL-1080p","minimum":0.5,"preferred":1,"maximum":1.5}]}"#,
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["definitions"].as_array().unwrap().len(), 1);
    assert_eq!(saved["sizes"][0]["quality"], "WEBDL-1080p");

    let (status, upserted) = h
        .request(
            "POST",
            "/api/admin/quality-definitions",
            Body::from(r#"{"quality":"WEBDL-1080p","minimum":1,"preferred":2,"maximum":3}"#),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{upserted}");
    assert_eq!(upserted["definitions"][0]["maximum"], 3.0);

    let (status, fetched) = h.request("GET", "/api/admin/quality-definitions", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["definitions"][0]["maximum"], 3.0);

    let (status, _) = h
        .request(
            "POST",
            "/api/admin/quality-definitions",
            Body::from(r#"{"quality":"Bad","minimum":5,"preferred":2,"maximum":1}"#),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = h
        .request(
            "DELETE",
            "/api/admin/quality-definitions/WEBDL-1080p",
            Body::from("{}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, fetched) = h.request("GET", "/api/admin/quality-definitions", Body::empty()).await;
    assert!(fetched["definitions"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn tag_scoped_delays_and_grace_hours_admin() {
    let h = harness();

    let (status, saved) = h
        .request(
            "POST",
            "/api/admin/tag-scopes",
            Body::from(r#"{"releaseDelays":[{"tag":"hold","usenet":120,"torrent":60}]}"#),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["scopes"]["releaseDelays"][0]["tag"], "hold");
    let (status, fetched) = h.request("GET", "/api/admin/tag-scopes", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["releaseDelays"][0]["usenet"], 120);

    let (status, _) = h
        .request(
            "POST",
            "/api/admin/tag-scopes",
            Body::from(r#"{"releaseDelays":[{"tag":"hold","usenet":-1,"torrent":0}]}"#),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, grace) = h
        .request(
            "POST",
            "/api/admin/release-grace-hours",
            Body::from(r#"{"hours":6}"#),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{grace}");
    assert_eq!(grace["hours"], 6.0);
    let (status, fetched) = h.request("GET", "/api/admin/release-grace-hours", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["hours"], 6.0);
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/release-grace-hours",
            Body::from(r#"{"hours":169}"#),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn calendar_schedule_uses_metadata_and_filters_kind() {
    let h = harness();
    let (status, body) = h
        .request(
            "GET",
            "/api/calendar?start=2026-01-01&end=2026-01-31",
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["start"], "2026-01-01");
    assert_eq!(body["end"], "2026-01-31");
    assert_eq!(body["days"], 31);
    let items = body["items"].as_array().unwrap();
    let pairs: Vec<(i64, &str)> = items
        .iter()
        .map(|i| (i["catalogId"].as_i64().unwrap(), i["date"].as_str().unwrap()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (10, "2026-01-05"),
            (30, "2026-01-06"),
            (32, "2026-01-10"),
            (30, "2026-01-13"),
        ]
    );
    // Episode metadata is expanded; non-requested titles are included.
    assert_eq!(items[1]["unit"], "S01E01");
    assert_eq!(items[1]["title"], "Schedule Show");
    // The cancelled title's past episode is excluded.
    assert!(!items.iter().any(|i| i["catalogId"] == 33));

    let (status, body) = h
        .request(
            "GET",
            "/api/calendar?start=2026-01-01&days=31&kind=tv",
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|i| i["catalogId"] == 30 && i["kind"] == "tv"));
    let (status, _) = h
        .request(
            "GET",
            "/api/calendar?start=2026-01-01&kind=nonsense",
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn ical_feed_requires_api_key_and_publishes_window() {
    let h = harness();
    let (status, _, _) = h.raw("GET", "/calendar.ics", Body::empty(), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A browser session cookie alone is not an API key for the feed.
    let (status, _, _) = h.raw("GET", "/calendar.ics", Body::empty(), true).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, headers, feed) = h
        .raw(
            "GET",
            &format!("/calendar.ics?apikey={}", h.api_key),
            Body::empty(),
            false,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{feed}");
    assert!(headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .starts_with("text/calendar"));
    assert!(feed.starts_with("BEGIN:VCALENDAR\r\n"));
    assert!(feed.contains("BEGIN:VEVENT\r\n"));
    assert!(feed.contains("SUMMARY:Soon Film\r\n"));
    assert!(feed.contains("END:VCALENDAR\r\n"));
}
