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

const SECRET: &str = "catalog-actions-test-session-secret";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    library: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    harness_with_media(None)
}

fn harness_with_media(media: Option<Value>) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let library = dir.path().join("library");
    let movies = library.join("Movies");
    let existing = dir.path().join("existing");
    let downloads = dir.path().join("downloads");
    for path in [&assets, &movies, &existing, &downloads] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    std::fs::write(movies.join("Existing.Name.mkv"), b"movie fixture").unwrap();
    std::fs::write(
        movies.join("Existing.Name.en.srt"),
        b"1\n00:00:00,000 --> 00:00:01,000\nHello\n",
    )
    .unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL,can_request INTEGER NOT NULL,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER NOT NULL,state TEXT NOT NULL,detached INTEGER NOT NULL DEFAULT 0,imported TEXT,message TEXT,progress REAL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'movie','Arrival','tmdb','329865','{\"kind\":\"movie\",\"title\":\"Arrival\",\"provider\":\"tmdb\",\"providerId\":\"329865\",\"ref\":\"tmdb:movie:329865\",\"certification\":\"PG-13\",\"usRatingChecked\":true}');
             INSERT INTO catalog VALUES(11,'tv','Fixture Show','tmdb','11','{\"kind\":\"tv\",\"title\":\"Fixture Show\",\"provider\":\"tmdb\",\"providerId\":\"11\",\"ref\":\"tmdb:tv:11\",\"seasonList\":[{\"number\":1,\"name\":\"Season 1\"}],\"canonicalEpisodes\":[{\"season\":1,\"episode\":1,\"id\":101,\"name\":\"Pilot\",\"airDate\":\"2024-01-01\"}]}');
             INSERT INTO acquisition_job VALUES(20,10,'available',0,'{\"root\":\"library\",\"existing\":false,\"files\":[\"Movies/Existing.Name.mkv\"]}','',100);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    let mut raw_config = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {
            "library_root": library,
            "existing_root": existing,
            "downloads_root": downloads,
            "library_write_roots": [movies]
        }
    });
    if let Some(media) = media {
        for key in ["services", "media_providers", "user_directory"] {
            if let Some(value) = media.get(key) {
                raw_config[key] = value.clone();
            }
        }
    }
    let config = Config::from_value(raw_config).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        library,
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

async fn send(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>, String) {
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
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, bytes, content_type)
}

#[tokio::test]
async fn audience_nfo_exports_verified_rating() {
    let h = harness();
    let (status, body, content_type) =
        send(&h, "GET", "/api/admin/catalog/10/audience/nfo", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "application/xml");
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("<title>Arrival</title>"));
    assert!(text.contains("<tmdbid>329865</tmdbid>"));
    assert!(text.contains("<mpaa>PG-13</mpaa>"));
}

#[tokio::test]
async fn removal_preview_and_apply_recycle_verified_file() {
    let h = harness();
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/removal-preview",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let preview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(preview["fileCount"], 1);
    assert_eq!(preview["files"][0]["name"], "Movies/Existing.Name.mkv");
    let plan = preview["planId"].as_str().unwrap();

    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/remove-library",
        Some(json!({"planId":plan,"confirmation":"Arrival"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["removedFiles"], 1);
    assert!(!h.library.join("Movies/Existing.Name.mkv").exists());
}

#[tokio::test]
async fn organize_preview_and_apply_rename_without_overwrite() {
    let h = harness();
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/organize-preview",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let preview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(preview["entries"][0]["target"], "Movies/Arrival.mkv");
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/organize-apply",
        Some(json!({"planId":preview["planId"],"confirmation":"Arrival"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(h.library.join("Movies/Arrival.mkv").exists());
    assert!(!h.library.join("Movies/Existing.Name.mkv").exists());
}

#[tokio::test]
async fn local_subtitles_are_discovered_for_verified_media() {
    let h = harness();
    let (status, body, _) = send(&h, "GET", "/api/admin/catalog/10/subtitles/local", None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["items"][0]["name"], "Existing.Name.en.srt");
    assert_eq!(value["items"][0]["language"], "en");
}

#[tokio::test]
async fn speech_subtitles_name_missing_local_tool() {
    let h = harness();
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/speech",
        Some(json!({})),
    )
    .await;
    assert!(matches!(
        status,
        StatusCode::NOT_IMPLEMENTED | StatusCode::SERVICE_UNAVAILABLE
    ));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(value["message"].as_str().unwrap().contains("Whisper"));
}

#[tokio::test]
async fn numbering_uses_stored_canonical_episode_metadata() {
    let h = harness();
    let (status, body, _) = send(&h, "GET", "/api/admin/catalog/11/numbering?season=1", None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let page: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page["items"][0]["name"], "Pilot");
    assert_eq!(page["items"][0]["canMap"], true);
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/11/numbering?season=1",
        Some(json!({"revision":page["revision"],"mappings":[{"episode":1,"sceneSeason":2,"sceneEpisode":3,"absolute":1}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
}

#[tokio::test]
async fn embedded_subtitle_track_is_extracted_to_verified_sidecar() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("skipping: ffmpeg is not installed");
        return;
    }
    let h = harness();
    let video = h.library.join("Movies/Existing.Name.mkv");
    let source = h.library.join("Movies/source.srt");
    std::fs::write(
        &source,
        "1\n00:00:00,100 --> 00:00:00,900\nEmbedded fixture\n",
    )
    .unwrap();
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=black:s=160x90:r=1:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=420:duration=2",
            "-i",
        ])
        .arg(&source)
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264", "-c:a", "aac", "-c:s",
            "srt",
        ])
        .arg(&video)
        .status()
        .unwrap();
    assert!(status.success());
    let (status, body, _) = send(&h, "GET", "/api/admin/catalog/10/subtitles/embedded", None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let listing: Value = serde_json::from_slice(&body).unwrap();
    let video_id = listing["items"][0]["id"].as_str().unwrap();
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/embedded",
        Some(json!({"video":video_id,"offset":0,"track":2})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        result["content"]
            .as_str()
            .unwrap()
            .contains("Embedded fixture")
    );
    assert!(h.library.join("Movies/subtitle-track-2.srt").exists());
}

#[tokio::test]
async fn local_subtitle_timing_preview_and_confirmation_match_python_contract() {
    let h = harness();
    let (_, body, _) = send(&h, "GET", "/api/admin/catalog/10/subtitles/local", None).await;
    let listing: Value = serde_json::from_slice(&body).unwrap();
    let id = listing["items"][0]["id"].as_str().unwrap();
    let timing = json!({"offsetMs":1500,"fromFps":"same","toFps":"same"});
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/local",
        Some(json!({"id":id,"offset":0,"timing":timing})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let preview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        preview["after"][0]["timing"],
        "00:00:01,500 --> 00:00:02,500"
    );
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/local",
        Some(json!({"id":id,"offset":0,"timing":timing,"previewId":preview["previewId"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["filename"], "Existing.Name.en.corrected.srt");
    assert!(result["content"].as_str().unwrap().contains("00:00:01,500"));
}

fn plex_fixture() -> (String, std::sync::Arc<std::sync::Mutex<Option<String>>>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let rating = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let shared = rating.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buffer = [0u8; 16384];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..n]);
            let first = request.lines().next().unwrap_or("");
            let current = shared.lock().unwrap().clone();
            let body = if first.contains(" /identity ") {
                json!({"MediaContainer":{"machineIdentifier":"plex-fixture"}})
            } else if first.contains(" /library/all?") {
                json!({"MediaContainer":{"Metadata":[{"ratingKey":"77","type":"movie","Guid":[{"id":"tmdb://329865"}],"contentRating":current,"Field":[]}]}})
            } else if first.contains(" /library/metadata/77") {
                if first.starts_with("PUT ") {
                    *shared.lock().unwrap() = Some("PG-13".into());
                    Value::Null
                } else {
                    json!({"MediaContainer":{"Metadata":[{"ratingKey":"77","type":"movie","Guid":[{"id":"tmdb://329865"}],"contentRating":current,"Field":[]}]}})
                }
            } else {
                json!({"unexpected":first})
            };
            let payload = if body.is_null() {
                String::new()
            } else {
                body.to_string()
            };
            let code = if body.is_null() {
                "204 No Content"
            } else {
                "200 OK"
            };
            write!(stream, "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload).ok();
        }
    });
    (address, rating)
}

#[tokio::test]
async fn plex_audience_sync_previews_and_confirms_rating() {
    let (url, rating) = plex_fixture();
    let h = harness_with_media(Some(json!({
        "services":{"plex":{"url":url}},
        "media_providers":{"plex":{"server_id":"plex-fixture"}},
        "user_directory":{"plex":{"token":"fixture-token"}}
    })));
    let (status, body, _) = send(&h, "GET", "/api/admin/catalog/10/audience/sync/plex", None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let preview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(preview["changes"]["rating"], "PG-13");
    let (status, body, _) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/audience/sync/plex",
        Some(json!({"preview":preview["preview"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["ok"], true);
    assert_eq!(*rating.lock().unwrap(), Some("PG-13".into()));
}
