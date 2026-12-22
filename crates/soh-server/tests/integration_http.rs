use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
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

const SECRET: &str = "integration-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE reader_device(id TEXT PRIMARY KEY,owner_id INTEGER NOT NULL,label TEXT NOT NULL,digest TEXT NOT NULL,expires INTEGER NOT NULL); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.path(),"engine":{}})).unwrap();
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
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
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
async fn audiobook_status_and_books_are_wired_without_remote_io() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/audiobookshelf", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], false);
    assert_eq!(body["settings"]["enabled"], false);

    let (status, body) = send(&h, "GET", "/api/admin/audiobookshelf/books", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"page":1,"total":0,"totalPages":1,"items":[]}));
}

#[tokio::test]
async fn release_feed_setting_round_trips() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/release-feed",
        Some(json!({"enabled":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["message"], "New-release monitoring enabled.");

    let (_, settings) = send(&h, "GET", "/api/admin/settings", None).await;
    assert_eq!(settings["releaseFeedEnabled"], true);
}

#[tokio::test]
async fn reading_devices_can_be_created_listed_and_revoked() {
    let h = harness();
    let (status, created) = send(
        &h,
        "POST",
        "/api/account/reading-devices",
        Some(json!({"label":"My reader"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["url"], "https://stories.example.test/api/opds");
    let identity = created["username"].as_str().unwrap();
    assert!(identity.starts_with("soh-") && identity.len() == 28);
    assert_eq!(created["password"].as_str().unwrap().len(), 43);

    let (status, body) = send(&h, "GET", "/api/account/reading-devices", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["items"][0]["id"], identity);
    assert_eq!(body["items"][0]["label"], "My reader");

    let (status, body) = send(
        &h,
        "DELETE",
        "/api/account/reading-devices",
        Some(json!({"id":identity})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true}));
    let (_, body) = send(&h, "GET", "/api/account/reading-devices", None).await;
    assert_eq!(body["items"], json!([]));
}

#[tokio::test]
async fn reading_profile_can_be_saved() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/profiles/reading",
        Some(json!({"kind":"book","definition":{"formats":["pdf","epub"],"maximumGB":1.5}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["reading"]["book"]["formats"], json!(["pdf", "epub"]));
    assert_eq!(body["reading"]["book"]["maximumGB"], 1.5);
    let (status, body) = send(&h, "GET", "/api/admin/profiles", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reading"]["book"]["formats"], json!(["pdf", "epub"]));
    assert_eq!(body["reading"]["audiobook"]["production"], "standard");
}

#[tokio::test]
async fn profile_waiting_periods_round_trip_and_clear() {
    let h = harness();
    let (status, profiles) = send(&h, "GET", "/api/admin/profiles", None).await;
    assert_eq!(status, StatusCode::OK, "{profiles}");
    let profile = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["mediaTypes"].as_array().unwrap().iter().any(|k| k == "movie"))
        .cloned()
        .unwrap();
    let id = profile["id"].as_i64().unwrap();

    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/profiles/{id}/delays"),
        Some(json!({"usenet": 30, "torrent": 5})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["releaseDelays"], json!({"usenet": 30, "torrent": 5}));
    let (_, profiles) = send(&h, "GET", "/api/admin/profiles", None).await;
    let saved = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap();
    assert_eq!(
        saved["definition"]["releaseDelays"],
        json!({"usenet": 30, "torrent": 5})
    );

    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/profiles/{id}/delays"),
        Some(json!({"usenet": 10})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Choose a waiting period for both download routes."
    );

    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/profiles/{id}/delays"),
        Some(json!({"clear": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["releaseDelays"], Value::Null);
    let (_, profiles) = send(&h, "GET", "/api/admin/profiles", None).await;
    let cleared = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap();
    assert!(cleared["definition"].get("releaseDelays").is_none());
}

#[tokio::test]
async fn custom_formats_crud_and_profile_score_assignment() {
    let h = harness();
    let rule = json!({
        "implementation": "ReleaseTitleSpecification", "negate": false, "required": false,
        "fields": {"value": "(?i)\\bx265\\b"}
    });
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/custom-formats",
        Some(json!({"name": "x265", "application": "radarr", "specifications": [rule]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let format_id = body["format"]["id"].as_i64().unwrap();
    assert_eq!(body["format"]["specifications"][0]["fields"]["value"], json!("(?i)\\bx265\\b"));

    let (status, listed) = send(&h, "GET", "/api/admin/custom-formats", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["formats"].as_array().unwrap().len(), 1);

    let (status, body) = send(
        &h,
        "PUT",
        &format!("/api/admin/custom-formats/{format_id}"),
        Some(json!({"name": "HEVC encode", "specifications": [rule]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["format"]["name"], json!("HEVC encode"));

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/custom-formats",
        Some(json!({"name": "bad", "application": "radarr", "specifications": [
            {"implementation": "ReleaseTitleSpecification", "negate": false, "required": false, "fields": {"value": "("}}
        ]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (_, profiles) = send(&h, "GET", "/api/admin/profiles", None).await;
    let profile_id = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["mediaTypes"].as_array().unwrap().iter().any(|k| k == "movie"))
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/profiles/{profile_id}/formats"),
        Some(json!({"formats": [{"id": format_id, "score": 30}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["customFormatScores"][0]["name"], json!("HEVC encode"));
    assert_eq!(body["definition"]["formats"][0]["score"], json!(30));

    let (status, body) = send(
        &h,
        "DELETE",
        &format!("/api/admin/custom-formats/{format_id}"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, listed) = send(&h, "GET", "/api/admin/custom-formats", None).await;
    assert_eq!(listed["formats"], json!([]));
    let (_, profiles) = send(&h, "GET", "/api/admin/profiles", None).await;
    let profile = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == profile_id)
        .unwrap();
    assert!(profile["definition"]["formats"].as_array().unwrap().is_empty());
    assert!(profile["definition"]["customFormatScores"].as_array().unwrap().is_empty());
}
