use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::auth::{now_secs, owner_token_hash};
use soh_core::config::Config;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use soh_core::subtitles::{Candidate, Hearing, NewSubtitleJob, SubtitlePolicy, SubtitlePreview};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "subtitles-test-session-secret-0123456789";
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
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL,kind TEXT NOT NULL);
             CREATE TABLE subtitle_folder_language(folder_id INTEGER NOT NULL,language TEXT NOT NULL,ordinal INTEGER NOT NULL,PRIMARY KEY(folder_id,language));
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'Example Film','movie','{\"kind\":\"movie\",\"ref\":\"tmdb:movie:10\"}');
             INSERT INTO library_folder VALUES(4,'Movies','/library/movies','movie');",
        )?;
        soh_core::subtitles::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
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
async fn global_title_and_folder_preferences_round_trip() {
    let h = harness();
    let (status, defaults) = send(&h, "GET", "/api/admin/subtitles/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(defaults["enabled"], false);
    assert_eq!(defaults["languages"], json!(["en"]));

    let preferences = json!({"enabled":true,"languages":["en","fr"],"hearing":"prefer","forced":false,"skipMatchingAudio":true,"upgradeDays":7});
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/settings",
        Some(preferences.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        saved["message"],
        "Subtitle preferences saved. Existing video and subtitle files are kept."
    );
    assert_eq!(saved["languages"], json!(["en", "fr"]));

    let title = json!({"enabled":true,"languages":["fr"],"hearing":"any","forced":true});
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/preferences",
        Some(title),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        saved["message"],
        "Subtitle preferences saved for this title."
    );
    let (_, loaded) = send(
        &h,
        "GET",
        "/api/admin/catalog/10/subtitles/preferences",
        None,
    )
    .await;
    assert_eq!(loaded["title"], "Example Film");
    assert_eq!(loaded["overridden"], true);
    assert_eq!(loaded["languages"], json!(["fr"]));

    let (status, folder) = send(
        &h,
        "POST",
        "/api/admin/subtitles/folders/4",
        Some(json!({"languages":["en","es"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        folder["folderProfiles"][0]["languages"],
        json!(["en", "es"])
    );
}

#[tokio::test]
async fn jobs_list_candidates_preview_and_support_db_actions() {
    let h = harness();
    let id = "0123456789abcdef0123456789abcdef";
    let db = h.db();
    db.write(|conn| {
        soh_core::subtitles::upsert_job(
            conn,
            &NewSubtitleJob {
                id: id.into(),
                actor_id: 1,
                catalog_id: 10,
                media: "Example/Film.mkv".into(),
                identity: json!({"scan":"fixture"}),
                policy: SubtitlePolicy {
                    language: "en".into(),
                    hearing: Hearing::Any,
                    forced: false,
                    upgrade: false,
                    automatic_upgrade: false,
                },
                signature: "sig".into(),
                due: 1.0,
                updated: 2.0,
            },
        )
        .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        let candidate = Candidate {
            provider: "fixture".into(),
            file_id: json!(42),
            release: "Film.Release".into(),
            language: "en".into(),
            hearing_impaired: false,
            forced: false,
            exact: true,
            hash_match: true,
            downloads: 10,
            extra: json!({"id":"candidate-1"}),
        };
        soh_core::subtitles::save_candidates(conn, id, &[candidate], 2.0)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::subtitles::update_job_state(conn, id, "preview", "Review timing.", 2.0, 2.0)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::subtitles::save_preview(
            conn,
            &SubtitlePreview {
                job_id: id.into(),
                identity: json!({"scan":"fixture"}).to_string(),
                signature: "sig".into(),
                content: b"caption".to_vec(),
                before_sample: "[\"before\"]".into(),
                after_sample: "[\"after\"]".into(),
                expires: 4_102_444_800.0,
            },
        )
        .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        Ok(())
    })
    .unwrap();

    let (status, body) = send(
        &h,
        "GET",
        "/api/admin/subtitles?status=preview&page=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["file"], "Film.mkv");
    assert_eq!(body["items"][0]["candidates"][0]["id"], "candidate-1");
    assert_eq!(
        body["items"][0]["timingPreview"]["before"],
        json!(["before"])
    );

    let (status, excluded) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/exclude"),
        Some(json!({"candidateId":"candidate-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        excluded,
        json!({"ok":true,"message":"Subtitle release skipped."})
    );

    let (status, cancelled) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/cancel"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cancelled["message"], "Subtitle work cancelled.");
    let conn = db.read().unwrap();
    assert_eq!(
        soh_core::subtitles::load_job(&conn, id)
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
}

#[tokio::test]
async fn provider_dependent_scan_returns_service_unavailable() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body["message"],
        "Subtitle provider searches are unavailable in this server build."
    );
}
