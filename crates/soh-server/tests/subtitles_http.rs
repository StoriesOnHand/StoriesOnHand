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
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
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
    harness_with(json!({}))
}

fn harness_with(extra: Value) -> Harness {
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
    let mut config_value = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    });
    if let (Some(target), Some(source)) = (config_value.as_object_mut(), extra.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    let config = Config::from_value(config_value).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        db_path,
        _dir: dir,
    }
}

impl Harness {
    fn root(&self) -> &std::path::Path {
        self._dir.path()
    }
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        buf.extend_from_slice(&tmp[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(pos) = text.find("\r\n\r\n") {
            let head = &text[..pos];
            if let Some(length) = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            }) {
                if buf.len() >= pos + 4 + length {
                    break;
                }
            } else {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn serve(
    expected: usize,
    handler: impl Fn(&str, usize) -> (String, String) + Send + 'static,
) -> (SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for index in 0..expected {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            let (content_type, body) = handler(&request, index);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.as_bytes().len()
            )
            .unwrap();
        }
    });
    (address, handle)
}

fn insert_candidate_job(h: &Harness, id: &str, media: &std::path::Path, candidate: Candidate) {
    h.db()
        .write(|conn| {
            soh_core::subtitles::upsert_job(
                conn,
                &NewSubtitleJob {
                    id: id.into(),
                    actor_id: 1,
                    catalog_id: 10,
                    media: media.to_string_lossy().into_owned(),
                    identity: json!({"tmdbId":10}),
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
            soh_core::subtitles::save_candidates(conn, id, &[candidate], 2.0)
                .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
            soh_core::subtitles::update_job_state(conn, id, "review", "Choose a release.", 2.0, 2.0)
                .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
            Ok(())
        })
        .unwrap();
}

fn opensubtitles_candidate() -> Candidate {
    Candidate {
        provider: "opensubtitles".into(),
        file_id: json!(9),
        release: "Example.Film.Release".into(),
        language: "en".into(),
        hearing_impaired: false,
        forced: false,
        exact: true,
        hash_match: false,
        downloads: 4,
        extra: json!({}),
    }
}

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\n<i>Hello</i>\n";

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
async fn provider_scan_and_title_search_return_service_unavailable_without_providers() {
    let h = harness();
    for (uri, body) in [
        ("/api/admin/catalog/10/subtitles/scan", Some(json!({}))),
        ("/api/admin/subtitles/10/search", Some(json!({}))),
    ] {
        let (status, response) = send(&h, "POST", uri, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert_eq!(
            response["message"],
            "Connect OpenSubtitles or SubDL in Connections before searching for subtitles."
        );
    }
}

#[tokio::test]
async fn scan_and_title_search_return_real_opensubtitles_and_subdl_candidates() {
    let opensubtitles = json!({
        "data": [{
            "attributes": {
                "language": "en",
                "foreign_parts_only": false,
                "feature_details": {"tmdb_id": 10},
                "files": [{"file_id": 9, "file_name": "Example.Film.Release.en.srt"}],
                "release": "Example.Film.Release",
                "hearing_impaired": false,
                "download_count": 4
            }
        }]
    })
    .to_string();
    let subdl = json!({
        "status": true,
        "results": [{"type": "movie", "tmdb_id": 10}],
        "subtitles": [{
            "n_id": "p",
            "unpack_files": [{
                "format": "srt",
                "language": "en",
                "url": "/subtitle/p/f",
                "file_n_id": "f",
                "size": 50,
                "hi": false,
                "name": "Example.Film.Release"
            }]
        }]
    })
    .to_string();
    let (address, server) = serve(4, move |request, _| {
        if request.contains("/api/v2/subtitles/search") {
            ("application/json".into(), subdl.clone())
        } else {
            assert!(request.starts_with("GET /subtitles"), "{request}");
            ("application/json".into(), opensubtitles.clone())
        }
    });
    let h = harness_with(json!({
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")},
            "subdl": {"api_key": "fixture-subdl", "url": format!("http://{address}")}
        }
    }));

    let (status, scan) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scan["total"], 2);
    let ids = scan["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(ids.contains(&"9".to_string()), "{ids:?}");
    assert!(ids.contains(&"f".to_string()), "{ids:?}");
    assert_eq!(scan["hasMore"], false);

    let (status, search) = send(
        &h,
        "POST",
        "/api/admin/subtitles/10/search",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(search["total"], 2);
    assert_eq!(search["title"], "Example Film");

    server.join().unwrap();
}

#[tokio::test]
async fn refresh_languages_fetches_opensubtitles_catalog_and_persists_it() {
    let body = json!({
        "data": [
            {"language_code": "en", "language_name": "English"},
            {"language_code": "es", "language_name": "Spanish"},
            {"language_code": "pb", "language_name": "Portuguese (BR)"}
        ]
    })
    .to_string();
    let (address, server) = serve(1, move |request, _| {
        assert!(
            request.starts_with("GET /api/v1/infos/languages HTTP/1.1"),
            "{request}"
        );
        assert!(
            request.to_ascii_lowercase().contains("api-key: fixtur"),
            "{request}"
        );
        ("application/json".into(), body.clone())
    });
    let h = harness_with(json!({
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}/api/v1")}
        }
    }));

    let (status, refreshed) = send(
        &h,
        "GET",
        "/api/admin/subtitles/settings?refreshLanguages=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(refreshed["languageCatalogSource"], "OpenSubtitles");
    assert_eq!(refreshed["languageCatalogRefreshed"], true);
    assert!(refreshed["languageCatalogRefreshedAt"].as_i64().is_some());
    assert_eq!(refreshed["languagesAvailable"]["pb"], "Portuguese (BR)");
    server.join().unwrap();

    let (status, cached) = send(&h, "GET", "/api/admin/subtitles/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cached["languageCatalogSource"], "OpenSubtitles");
    assert_eq!(cached["languageCatalogRefreshed"], true);
    assert_eq!(cached["languagesAvailable"]["es"], "Spanish");
}

#[tokio::test]
async fn choose_downloads_candidate_and_writes_cleaned_srt_beside_video() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (address, server) = {
        let listener = listener;
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                let (content_type, body) = if request.starts_with("POST /download") {
                    (
                        "application/json",
                        json!({"link": format!("http://{address}/fixture.srt")}).to_string(),
                    )
                } else {
                    assert!(request.starts_with("GET /fixture.srt"), "{request}");
                    ("text/plain", SRT.to_string())
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.as_bytes().len()
                )
                .unwrap();
            }
        });
        (address, handle)
    };
    let h = harness_with(json!({
        "services": {"opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}}
    }));
    let media = h.root().join("Film.mkv");
    std::fs::write(&media, b"video").unwrap();
    let id = "0123456789abcdef0123456789abcdef";
    insert_candidate_job(&h, id, &media, opensubtitles_candidate());

    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/choose"),
        Some(json!({"candidateId": "9"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["message"], "Subtitle saved.");
    assert_eq!(body["filename"], "Film.en.srt");
    let saved = std::fs::read_to_string(h.root().join("Film.en.srt")).unwrap();
    assert!(saved.contains("Hello"));
    assert!(!saved.contains("<i>"));
    let conn = h.db();
    let conn = conn.read().unwrap();
    let job = soh_core::subtitles::load_job(&conn, id).unwrap().unwrap();
    assert_eq!(job.state, "available");
    assert_eq!(job.selected.as_deref(), Some("9"));
    server.join().unwrap();
}

#[tokio::test]
async fn preview_and_confirm_persist_adjusted_srt_beside_video() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            let (content_type, body) = if request.starts_with("POST /download") {
                (
                    "application/json",
                    json!({"link": format!("http://{address}/fixture.srt")}).to_string(),
                )
            } else {
                assert!(request.starts_with("GET /fixture.srt"), "{request}");
                ("text/plain", SRT.to_string())
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.as_bytes().len()
            )
            .unwrap();
        }
    });
    let h = harness_with(json!({
        "services": {"opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}}
    }));
    let media = h.root().join("Film2.mkv");
    std::fs::write(&media, b"video").unwrap();
    let id = "fedcba9876543210fedcba9876543210";
    insert_candidate_job(&h, id, &media, opensubtitles_candidate());

    let (status, preview) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/preview"),
        Some(json!({
            "candidateId": "9",
            "timing": {"offsetMs": 1000, "fromFps": "same", "toFps": "same"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["message"], "Subtitle preview ready.");
    assert_eq!(preview["timingPreview"]["before"][0]["timing"], "00:00:01,000 --> 00:00:02,000");
    assert_eq!(preview["timingPreview"]["after"][0]["timing"], "00:00:02,000 --> 00:00:03,000");
    let (_, listed) = send(&h, "GET", "/api/admin/subtitles?status=preview", None).await;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["timingPreview"]["after"][0]["timing"], "00:00:02,000 --> 00:00:03,000");

    let (status, confirmed) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/confirm"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    assert_eq!(confirmed["message"], "Subtitle saved.");
    assert_eq!(confirmed["filename"], "Film2.en.srt");
    let saved = std::fs::read_to_string(h.root().join("Film2.en.srt")).unwrap();
    assert!(saved.contains("00:00:02,000 --> 00:00:03,000"), "{saved}");
    assert!(saved.contains("Hello"));
    server.join().unwrap();
}

#[tokio::test]
async fn subtitle_provider_keys_save_without_a_connections_card_or_echo() {
    let h = harness();
    let secret = "test-provider-key-placeholder-0123";
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/providers/opensubtitles",
        Some(json!({"api_key": secret})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(!saved.to_string().contains(secret));
    let opensubtitles = saved["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "opensubtitles")
        .unwrap();
    assert_eq!(opensubtitles["configured"], true);
    assert!(opensubtitles.get("api_key").is_none());

    let (_, settings) = send(&h, "GET", "/api/admin/subtitles/settings", None).await;
    assert!(!settings.to_string().contains(secret));
    let opensubtitles = settings["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "opensubtitles")
        .unwrap();
    assert_eq!(opensubtitles["configured"], true);

    let (_, connections) = send(&h, "GET", "/api/admin/connections", None).await;
    let connection_ids: Vec<&str> = connections["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert!(!connection_ids.contains(&"opensubtitles"));
    assert!(!connection_ids.contains(&"subdl"));

    let (status, cleared) = send(
        &h,
        "POST",
        "/api/admin/subtitles/providers/opensubtitles",
        Some(json!({"clear": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    let opensubtitles = cleared["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "opensubtitles")
        .unwrap();
    assert_eq!(opensubtitles["configured"], false);
}

#[tokio::test]
async fn subtitle_processing_language_mappings_and_wanted_support_upload() {
    let h = harness();
    let id = "abcdefabcdefabcdefabcdefabcdefab";
    let media = h.root().join("Film.mkv");
    std::fs::write(&media, b"video").unwrap();
    insert_candidate_job(&h, id, &media, opensubtitles_candidate());

    let (_, settings) = send(&h, "GET", "/api/admin/subtitles/settings", None).await;
    assert_eq!(settings["languageMappings"], json!({}));
    assert_eq!(settings["processing"]["hearingSuffix"], "sdh");
    assert_eq!(settings["antiCaptcha"]["configured"], false);

    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/language-mappings",
        Some(json!({"brazilian": "pt-br"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["languageMappings"]["brazilian"], "pt-br");
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/subtitles/language-mappings",
        Some(json!({"bad code!": "en"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, captcha) = send(
        &h,
        "POST",
        "/api/admin/subtitles/anti-captcha",
        Some(json!({"provider":"capsolver","endpoint":"https://api.capsolver.test","apiKeyEnv":"SOH_ANTICAPTCHA_KEY"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{captcha}");
    assert_eq!(captcha["antiCaptcha"]["provider"], "capsolver");
    assert!(captcha["antiCaptcha"].get("apiKey").is_none());

    let (status, processing) = send(
        &h,
        "POST",
        "/api/admin/subtitles/processing",
        Some(json!({
            "hearingSuffix": "cc",
            "chmod": 420,
            "reencodeUtf8": true,
            "stripHiTags": true,
            "fixCasing": true,
            "audioSync": false,
            "audioSyncCommand": "",
            "refreshMediaServer": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{processing}");
    assert_eq!(processing["processing"]["hearingSuffix"], "cc");

    let (status, wanted) = send(&h, "GET", "/api/admin/subtitles/wanted", None).await;
    assert_eq!(status, StatusCode::OK, "{wanted}");
    assert_eq!(wanted["total"], 1);
    assert_eq!(wanted["items"][0]["id"], id);
    assert_eq!(wanted["items"][0]["title"], "Example Film");

    let upload = json!({
        "filename": "Film.en.cc.srt",
        "content": "1\n00:00:01,000 --> 00:00:02,000\n<font color=\"red\">[MUSIC]</font> HELLO WORLD\n"
    });
    let (status, uploaded) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/upload"),
        Some(upload),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{uploaded}");
    assert_eq!(uploaded["message"], "Subtitle uploaded.");
    assert_eq!(uploaded["filename"], "Film.en.cc.srt");
    let saved = std::fs::read_to_string(media.with_file_name("Film.en.cc.srt")).unwrap();
    assert!(saved.contains("Hello world"), "{saved}");
    assert!(!saved.contains("MUSIC"), "{saved}");
    assert!(!saved.contains("<font"), "{saved}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(media.with_file_name("Film.en.cc.srt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644);
    }
    let (_, wanted) = send(&h, "GET", "/api/admin/subtitles/wanted", None).await;
    assert_eq!(wanted["total"], 0);
    let job = h
        .db()
        .read()
        .unwrap()
        .query_row("SELECT state,selected,message FROM subtitle_job WHERE id=?", [id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?))
        })
        .unwrap();
    assert_eq!(job.0, "available");
    assert_eq!(job.1.as_deref(), Some("manual"));
    assert_eq!(job.2, "Subtitle uploaded.");

    let (status, reject) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/upload"),
        Some(json!({"content":"not a subtitle"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reject}");
    let (status, reject) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/upload"),
        Some(json!({"filename":"../evil.srt","content":"1\n00:00:01,000 --> 00:00:02,000\nHi\n"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reject}");
}

#[tokio::test]
async fn language_mapping_aliases_are_queried_and_normalized_in_live_search() {
    let opensubtitles = json!({
        "data": [{
            "attributes": {
                "language": "pob",
                "foreign_parts_only": false,
                "feature_details": {"tmdb_id": 10},
                "files": [{"file_id": 21, "file_name": "Example.Film.Release.pob.srt"}],
                "release": "Example.Film.Release",
                "hearing_impaired": false,
                "download_count": 3
            }
        }]
    })
    .to_string();
    let empty = json!({"data": []}).to_string();
    let (address, server) = serve(2, move |request, index| {
        assert!(request.starts_with("GET /subtitles"), "{request}");
        if index == 0 {
            assert!(request.contains("languages=pt-br"), "{request}");
            ("application/json".into(), empty.clone())
        } else {
            assert!(request.contains("languages=pob"), "{request}");
            ("application/json".into(), opensubtitles.clone())
        }
    });
    let h = harness_with(json!({
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}
        }
    }));
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/language-mappings",
        Some(json!({"pob": "pt-br"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/subtitles/settings",
        Some(json!({"enabled":true,"languages":["pt-br"],"hearing":"any","forced":false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, scan) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["total"], 1, "{scan}");
    assert_eq!(scan["candidates"][0]["language"], "pt-br", "{scan}");
    assert_eq!(scan["candidates"][0]["id"], "21", "{scan}");
    server.join().unwrap();
}

#[tokio::test]
async fn language_profile_mode_and_cutoff_round_trip_and_limit_provider_queries() {
    let empty = json!({"data": []}).to_string();
    let (address, server) = serve(1, move |request, _| {
        assert!(request.starts_with("GET /subtitles"), "{request}");
        assert!(request.contains("languages=en"), "{request}");
        assert!(!request.contains("languages=fr"), "{request}");
        ("application/json".into(), empty.clone())
    });
    let h = harness_with(json!({
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}
        }
    }));
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/settings",
        Some(json!({
            "enabled": true,
            "languages": ["en", "fr"],
            "hearing": "any",
            "forced": false,
            "languageMode": "all",
            "cutoff": "en"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["languageMode"], "all");
    assert_eq!(saved["cutoff"], "en");
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/subtitles/settings",
        Some(json!({
            "enabled": true,
            "languages": ["en", "fr"],
            "hearing": "any",
            "forced": false,
            "languageMode": "newest"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/subtitles/settings",
        Some(json!({
            "enabled": true,
            "languages": ["en", "fr"],
            "hearing": "any",
            "forced": false,
            "cutoff": "pt-br"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, scan) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["total"], 0, "{scan}");
    server.join().unwrap();
}

fn opensubtitles_body(file_id: i64, release: &str) -> String {
    json!({
        "data": [{
            "attributes": {
                "language": "en",
                "foreign_parts_only": false,
                "feature_details": {"tmdb_id": 10},
                "files": [{"file_id": file_id, "file_name": format!("{release}.en.srt")}],
                "release": release,
                "hearing_impaired": false,
                "download_count": 4
            }
        }]
    })
    .to_string()
}

#[tokio::test]
async fn multiple_provider_accounts_are_searched_and_downloaded_from_their_own_account() {
    // Two OpenSubtitles accounts pointing at different endpoints.
    let (address_a, server_a) = serve(1, |request, _| {
        assert!(request.starts_with("GET /subtitles"), "{request}");
        ("application/json".into(), opensubtitles_body(101, "Example.Film.A"))
    });
    let listener_b = TcpListener::bind("127.0.0.1:0").unwrap();
    let address_b = listener_b.local_addr().unwrap();
    let server_b = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener_b.accept().unwrap();
            let request = read_request(&mut stream);
            let (content_type, body) = if request.starts_with("POST /download") {
                (
                    "application/json",
                    json!({"link": format!("http://{address_b}/fixture.srt")}).to_string(),
                )
            } else if request.starts_with("GET /fixture.srt") {
                ("text/plain", SRT.to_string())
            } else {
                assert!(request.starts_with("GET /subtitles"), "{request}");
                ("application/json", opensubtitles_body(202, "Example.Film.B"))
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.as_bytes().len()
            )
            .unwrap();
        }
    });
    let h = harness();
    let (status, first) = send(
        &h,
        "POST",
        "/api/admin/subtitles/provider-accounts",
        Some(json!({
            "kind": "opensubtitles",
            "name": "Primary",
            "api_key": "fixture-account-key-a",
            "url": format!("http://{address_a}")
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["id"], "opensubtitles-1");
    let (status, second) = send(
        &h,
        "POST",
        "/api/admin/subtitles/provider-accounts",
        Some(json!({
            "kind": "opensubtitles",
            "name": "Backup",
            "api_key": "fixture-account-key-b",
            "url": format!("http://{address_b}")
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["id"], "opensubtitles-2");
    let accounts = second["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    assert!(accounts.iter().all(|row| row.get("api_key").is_none()));
    assert_eq!(second.to_string().contains("fixture-account-key-b"), false);

    let (status, scan) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["total"], 2, "{scan}");
    let rows = scan["candidates"].as_array().unwrap();
    let accounts_seen: Vec<&str> = rows
        .iter()
        .filter_map(|row| row["account"].as_str())
        .collect();
    assert!(accounts_seen.contains(&"opensubtitles-1"), "{accounts_seen:?}");
    assert!(accounts_seen.contains(&"opensubtitles-2"), "{accounts_seen:?}");

    // Choosing the candidate found by the backup account downloads from that
    // account's endpoint (a fixture with no legacy key configured).
    let media = h.root().join("Film.mkv");
    std::fs::write(&media, b"video").unwrap();
    let id = "0123456789abcdef0123456789abcdef";
    let mut candidate = opensubtitles_candidate();
    candidate.file_id = json!(202);
    candidate.release = "Example.Film.B".into();
    candidate.extra = json!({"account": "opensubtitles-2"});
    insert_candidate_job(&h, id, &media, candidate);
    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/subtitles/{id}/choose"),
        Some(json!({"candidateId": "202"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["filename"], "Film.en.srt");
    assert!(std::fs::read_to_string(h.root().join("Film.en.srt"))
        .unwrap()
        .contains("Hello"));

    // Disabling the backup account removes it from search and from the list.
    let (status, disabled) = send(
        &h,
        "POST",
        "/api/admin/subtitles/provider-accounts/opensubtitles-2",
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    let (status, removed) = send(
        &h,
        "DELETE",
        "/api/admin/subtitles/provider-accounts/opensubtitles-2",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["accounts"].as_array().unwrap().len(), 1);

    server_a.join().unwrap();
    server_b.join().unwrap();
}

fn has_ffmpeg() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[tokio::test]
async fn embedded_subtitle_extractor_lists_embedded_tracks_and_extracts_them() {
    if !has_ffmpeg() {
        eprintln!("skipping embedded extractor test: ffmpeg is not installed");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("library");
    std::fs::create_dir_all(root.join("Example Film")).unwrap();
    let sub = scratch.path().join("fixture.srt");
    std::fs::write(&sub, "1\n00:00:00,000 --> 00:00:00,800\nEmbedded line\n").unwrap();
    let video = root.join("Example Film/Example.Film.mkv");
    let built = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "color=c=black:s=64x64:d=1"])
        .arg("-i")
        .arg(&sub)
        .args(["-c:v", "libx264", "-c:s", "srt", "-shortest"])
        .arg(&video)
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));

    let library_root = root.to_string_lossy().to_string();
    let h2 = harness_with(json!({"engine": {"library_root": library_root}}));
    let db2 = h2.db();
    let media = root.join("Example Film/Example.Film.mkv");
    db2.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS acquisition_job(id INTEGER PRIMARY KEY, catalog_id INTEGER, detached INTEGER DEFAULT 0, imported TEXT);
             DELETE FROM library_folder;",
        )?;
        conn.execute(
            "INSERT INTO library_folder(id,name,path,kind) VALUES(4,'Movies',?,'movie')",
            [root.to_string_lossy().to_string()],
        )?;
        conn.execute(
            "INSERT INTO acquisition_job(id,catalog_id,detached,imported) VALUES(1,10,0,?)",
            [json!({"root":"library","existing":false,"files":["Example Film/Example.Film.mkv"]}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    // Embedded extractor off: no candidates and no provider configured.
    let (status, _) = send(
        &h2,
        "POST",
        "/api/admin/subtitles/providers/embedded",
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, settings) = send(&h2, "GET", "/api/admin/subtitles/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        settings["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "embedded")
            .unwrap()["configured"],
        true
    );
    let (status, scan) = send(
        &h2,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    let rows = scan["candidates"].as_array().unwrap();
    let embedded = rows
        .iter()
        .find(|row| row["provider"] == "embedded")
        .unwrap_or_else(|| panic!("no embedded candidate: {scan}"));
    let candidate_id = embedded["id"].as_str().unwrap().to_string();
    assert!(candidate_id.contains(':'), "{candidate_id}");
    assert!(embedded.get("media").is_some());

    let track: u64 = candidate_id.rsplit(':').next().unwrap().parse().unwrap();
    let candidate = Candidate {
        provider: "embedded".into(),
        file_id: json!(candidate_id.clone()),
        release: "Example.Film.mkv".into(),
        language: "en".into(),
        hearing_impaired: false,
        forced: false,
        exact: true,
        hash_match: false,
        downloads: 0,
        extra: json!({"media": media.to_string_lossy(), "track": track}),
    };
    let job_id = "0123456789abcdef0123456789abcdef";
    insert_candidate_job(&h2, job_id, &media, candidate);
    let (status, body) = send(
        &h2,
        "POST",
        &format!("/api/admin/subtitles/{job_id}/choose"),
        Some(json!({"candidateId": candidate_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = std::fs::read_to_string(root.join("Example Film/Example.Film.en.srt")).unwrap();
    assert!(saved.contains("Embedded line"), "{saved}");

    // Turning the extractor off returns to the no-provider state.
    let (status, _) = send(
        &h2,
        "POST",
        "/api/admin/subtitles/providers/embedded",
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &h2,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn blacklisted_releases_are_hidden_from_scans_and_searches_until_removed() {
    let body = json!({
        "data": [
            {
                "attributes": {
                    "language": "en",
                    "foreign_parts_only": false,
                    "feature_details": {"tmdb_id": 10},
                    "files": [{"file_id": 9, "file_name": "Example.Film.Release.A.en.srt"}],
                    "release": "Example.Film.Release.A",
                    "hearing_impaired": false,
                    "download_count": 4
                }
            },
            {
                "attributes": {
                    "language": "en",
                    "foreign_parts_only": false,
                    "feature_details": {"tmdb_id": 10},
                    "files": [{"file_id": 11, "file_name": "Example.Film.Release.B.en.srt"}],
                    "release": "Example.Film.Release.B",
                    "hearing_impaired": false,
                    "download_count": 2
                }
            }
        ]
    })
    .to_string();
    // Serve every request for the lifetime of the test: three searches happen.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let payload = body.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = read_request(&mut stream);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.as_bytes().len()
            );
        }
    });
    let h = harness_with(json!({
        "services": {
            "opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}
        }
    }));

    let (status, scan) = send(&h, "POST", "/api/admin/catalog/10/subtitles/scan", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scan["total"], 2);
    let ids = |value: &Value| {
        value["candidates"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(ids(&scan), vec!["9".to_string(), "11".to_string()]);

    // Blacklist the first release permanently.
    let (status, added) = send(&h, "POST", "/api/admin/subtitles/blacklist", Some(json!({
        "provider": "opensubtitles", "fileId": "9", "language": "en",
        "release": "Example.Film.Release.A", "catalogId": 10
    }))).await;
    assert_eq!(status, StatusCode::OK, "{added:?}");
    assert_eq!(added["message"], "Subtitle release blacklisted. It will never be offered again.");
    let rows = added["blacklist"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["provider"], "opensubtitles");
    assert_eq!(rows[0]["fileId"], "9");
    let blacklist_id = rows[0]["id"].as_i64().unwrap();

    // Scans and job searches skip it; the other release is still offered.
    let (status, scan) = send(&h, "POST", "/api/admin/catalog/10/subtitles/scan", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&scan), vec!["11".to_string()]);
    let (status, search) = send(&h, "POST", "/api/admin/subtitles/10/search", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&search), vec!["11".to_string()]);

    // Removing the blacklist entry offers it again.
    let (status, removed) = send(&h, "DELETE", &format!("/api/admin/subtitles/blacklist/{blacklist_id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{removed:?}");
    assert_eq!(removed["message"], "Subtitle release removed from the blacklist.");
    assert_eq!(removed["blacklist"].as_array().unwrap().len(), 0);
    let (status, scan) = send(&h, "POST", "/api/admin/catalog/10/subtitles/scan", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&scan), vec!["9".to_string(), "11".to_string()]);
}

#[tokio::test]
async fn title_queue_action_creates_jobs_per_episode_and_filters_a_season() {
    let dir = std::env::temp_dir().join(format!("soh-queue-http-{}", std::process::id()));
    let library = dir.join("library");
    let season_one = library.join("Show").join("Season 01");
    let season_two = library.join("Show").join("Season 02");
    std::fs::create_dir_all(&season_one).unwrap();
    std::fs::create_dir_all(&season_two).unwrap();
    for name in ["Example.Show.S01E01.mkv", "Example.Show.S01E02.mkv"] {
        std::fs::write(season_one.join(name), b"video").unwrap();
    }
    std::fs::write(season_two.join("Example.Show.S02E01.mkv"), b"video").unwrap();
    let h = harness_with(json!({
        "engine": {"library_root": library.to_string_lossy()}
    }));
    let conn = rusqlite::Connection::open(&h.db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,state TEXT,unit TEXT,imported TEXT);",
    )
    .unwrap();
    conn.execute("UPDATE catalog SET kind='tv', metadata=? WHERE id=10", rusqlite::params![
        json!({"tmdbId": 20, "title": "Example Film"}).to_string()
    ])
    .unwrap();
    for (id, season, files) in [
        (1, 1, vec!["Show/Season 01/Example.Show.S01E01.mkv", "Show/Season 01/Example.Show.S01E02.mkv"]),
        (2, 2, vec!["Show/Season 02/Example.Show.S02E01.mkv"]),
    ] {
        conn.execute(
            "INSERT INTO acquisition_job VALUES(?,10,'available',?,?)",
            rusqlite::params![
                id,
                json!({"season": season, "episode": 1}).to_string(),
                json!({"files": files}).to_string()
            ],
        )
        .unwrap();
    }
    let mut preferences = soh_core::subtitles::SubtitlePreferences::default();
    preferences.enabled = true;
    preferences.languages = vec!["en".into()];
    soh_core::subtitles::save_preferences(&conn, None, &preferences).unwrap();

    let (status, queued) = send(&h, "POST", "/api/admin/catalog/10/subtitles/queue", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{queued:?}");
    assert_eq!(queued["queued"], 3, "{queued:?}");
    assert_eq!(queued["message"], "3 subtitle searches queued.");

    // Identities carry the parsed season and episode.
    let identities: Vec<String> = {
        let mut statement = conn.prepare("SELECT identity FROM subtitle_job ORDER BY media").unwrap();
        let rows = statement.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.flatten().collect()
    };
    assert_eq!(identities.len(), 3);
    let parsed: Vec<(i64, i64)> = identities
        .iter()
        .map(|raw| {
            let value: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(value["tmdbId"], 20);
            (value["season"].as_i64().unwrap(), value["episode"].as_i64().unwrap())
        })
        .collect();
    assert_eq!(parsed, vec![(1, 1), (1, 2), (2, 1)]);

    // Running again does not duplicate queued jobs.
    let (status, again) = send(&h, "POST", "/api/admin/catalog/10/subtitles/queue", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{again:?}");
    assert_eq!(again["queued"], 0);

    // Season scope only queues that season.
    conn.execute("DELETE FROM subtitle_job WHERE catalog_id=10", []).unwrap();
    let (status, season) = send(&h, "POST", "/api/admin/catalog/10/subtitles/queue", Some(json!({"season": 2}))).await;
    assert_eq!(status, StatusCode::OK, "{season:?}");
    assert_eq!(season["queued"], 1, "{season:?}");
    let identity: String = conn
        .query_row("SELECT identity FROM subtitle_job WHERE catalog_id=10", [], |row| row.get(0))
        .unwrap();
    let value: Value = serde_json::from_str(&identity).unwrap();
    assert_eq!((value["season"].as_i64(), value["episode"].as_i64()), (Some(2), Some(1)));

    // A season with no imported videos explains itself.
    let (status, empty) = send(&h, "POST", "/api/admin/catalog/10/subtitles/queue", Some(json!({"season": 7}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(empty["message"], "No imported videos were found for that season yet.");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn processing_settings_store_refresh_libraries_and_libraries_route_reports_servers() {
    let h = harness();
    let (status, libraries) = send(&h, "GET", "/api/admin/media-servers/libraries", None).await;
    assert_eq!(status, StatusCode::OK, "{libraries:?}");
    let servers = libraries["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 3);
    for server in servers {
        assert_eq!(server["configured"], false);
        assert_eq!(server["online"], false);
        assert!(server["libraries"].as_array().unwrap().is_empty());
    }

    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/subtitles/processing",
        Some(json!({"refreshMediaServer": true, "refreshLibraries": {"plex": ["1", "3"], "jellyfin": []}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved:?}");
    assert_eq!(saved["processing"]["refreshLibraries"]["plex"], json!(["1", "3"]));
    let (status, fetched) = send(&h, "GET", "/api/admin/subtitles/processing", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["processing"]["refreshLibraries"]["plex"], json!(["1", "3"]));

    // Unknown servers and path-like ids are refused.
    for bad in [
        json!({"refreshLibraries": {"jellyfin": ["1/../../etc"]}}),
        json!({"refreshLibraries": {"bazarr": ["1"]}}),
        json!({"refreshLibraries": {"plex": [1]}}),
    ] {
        let (status, _) = send(&h, "POST", "/api/admin/subtitles/processing", Some(bad.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    let _ = h;
}


#[tokio::test]
async fn provider_captcha_challenge_is_solved_and_replayed_with_a_token() {
    let opensubtitles = json!({
        "data": [{
            "attributes": {
                "language": "en",
                "foreign_parts_only": false,
                "feature_details": {"tmdb_id": 10},
                "files": [{"file_id": 9, "file_name": "Example.Film.Release.en.srt"}],
                "release": "Example.Film.Release",
                "hearing_impaired": false,
                "download_count": 4
            }
        }]
    })
    .to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            let lower = request.to_ascii_lowercase();
            captured.lock().unwrap().push(request.clone());
            let (status, body) = if lower.starts_with("post /in.php") {
                ("200 OK", r#"{"status":1,"request":"task-1"}"#.to_string())
            } else if lower.starts_with("get /res.php") {
                ("200 OK", r#"{"status":1,"request":"solved-token"}"#.to_string())
            } else if lower.starts_with("get /subtitles") {
                if lower.contains("x-captcha-token: solved-token") {
                    ("200 OK", opensubtitles.clone())
                } else {
                    (
                        "403 Forbidden",
                        r#"{"captcha":{"type":"recaptcha","sitekey":"fixture-site-key","pageurl":"https://provider.example/search"}}"#.to_string(),
                    )
                }
            } else {
                ("404 Not Found", "{}".to_string())
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    // SAFETY: test-only, uniquely named environment variable read by this test.
    unsafe {
        std::env::set_var("SOH_TEST_ANTICAPTCHA_KEY", "fixture-solver-key");
    }
    let h = harness_with(json!({
        "services": {"opensubtitles": {"api_key": "fixture-opensubtitles", "url": format!("http://{address}")}}
    }));
    let solver_url = format!("http://{address}");
    h.db()
        .write(|conn| {
            soh_core::subtitles::save_anti_captcha_settings(
                conn,
                &json!({"provider":"2captcha","endpoint":solver_url,"apiKeyEnv":"SOH_TEST_ANTICAPTCHA_KEY"}),
            )
            .map_err(|e| soh_core::Error::Invalid(format!("{e:?}")))?;
            Ok(())
        })
        .unwrap();
    let (status, scan) = send(
        &h,
        "POST",
        "/api/admin/catalog/10/subtitles/scan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["total"], 1, "{scan}");
    server.join().unwrap();
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 4, "{captured:?}");
    let create = captured
        .iter()
        .find(|request| request.to_ascii_lowercase().starts_with("post /in.php"))
        .expect("solver create request");
    assert!(create.contains("key=fixture-solver-key"), "{create}");
    assert!(create.contains("sitekey=fixture-site-key"), "{create}");
    assert!(create.contains("pageurl=https%3A%2F%2Fprovider.example%2Fsearch"), "{create}");
    let polled = captured
        .iter()
        .any(|request| request.to_ascii_lowercase().starts_with("get /res.php"));
    assert!(polled, "{captured:?}");
    let replay = captured
        .iter()
        .filter(|request| request.to_ascii_lowercase().starts_with("get /subtitles"))
        .nth(1)
        .expect("replayed provider search");
    assert!(
        replay.to_ascii_lowercase().contains("x-captcha-token: solved-token"),
        "{replay}"
    );
}
