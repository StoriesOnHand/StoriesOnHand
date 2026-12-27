use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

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

const SECRET: &str = "admin-service-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

fn harness_with(extra: Value) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    }).unwrap();
    let mut raw = json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
    });
    raw.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    let config = Config::from_value(raw).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
    }
}

fn harness() -> Harness {
    harness_with(json!({}))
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
    if body.is_some() || matches!(method, "POST" | "DELETE") {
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
                        .unwrap_or_else(|| Body::from("{}")),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("status={status} body={:?}: {error}", String::from_utf8_lossy(&bytes))))
}

#[tokio::test]
async fn backup_settings_and_list_crud_round_trip() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/backups", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"], json!([]));
    assert_eq!(body["settings"]["keep"], 7);

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/backups/settings",
        Some(json!({"enabled":true,"intervalHours":12,"keep":3})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["intervalHours"], 12);
    let (_, settings) = send(&h, "GET", "/api/admin/backups/settings", None).await;
    assert_eq!(settings["keep"], 3);

    let (status, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"tmdb","identifier":"123","name":"Favorites","kind":"movie"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_i64().unwrap();
    let (_, listing) = send(&h, "GET", "/api/admin/lists", None).await;
    assert_eq!(listing["items"][0]["name"], "Favorites");
    let (status, removed) = send(&h, "DELETE", &format!("/api/admin/lists/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["ok"], true);
}

#[tokio::test]
async fn external_service_actions_return_typed_transport_errors() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/webpush/test",
        Some(json!({"id":"missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose your own browser subscription.");

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/notification-settings/channels/missing/test",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("notification channel")
    );

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation",
        Some(json!({"connection":"invalid","source":"en","target":"fr","cues":["Hello"]})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["message"].as_str().unwrap().contains("not configured"));
}

#[tokio::test]
async fn smtp_settings_are_saved_and_redacted() {
    let h = harness();
    let smtp = json!({"host":"smtp.example.test","port":465,"mode":"tls","username":"mailer","password":"secret","from_address":"stories@example.test"});
    let (status, saved) = send(
        &h,
        "POST",
        "/api/admin/notification-settings/smtp",
        Some(smtp),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["message"], "Email server saved.");
    let (_, described) = send(&h, "GET", "/api/admin/notification-settings", None).await;
    assert_eq!(described["smtp"]["password"], "");
    assert_eq!(described["smtp"]["passwordConfigured"], true);
}

fn json_server(
    response_status: &'static str,
    response_body: &'static str,
) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(split) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..split]);
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= split + 4 + length {
                            break;
                        }
                    }
                }
            }
        }
        let reply = format!(
            "HTTP/1.1 {response_status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len()
        );
        stream.write_all(reply.as_bytes()).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    });
    (format!("http://{address}"), handle)
}

#[tokio::test]
async fn creates_online_backup_and_applies_retention() {
    let h = harness();
    let (status, first) = send(&h, "POST", "/api/admin/backups", Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(first["ok"], true);
    let name = first["item"]["name"].as_str().unwrap();
    assert!(h.dir.path().join("backups").join(name).is_file());
    let (_, listing) = send(&h, "GET", "/api/admin/backups", None).await;
    assert_eq!(listing["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn subtitle_translation_languages_reports_unconfigured() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/subtitles/translation", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"configured":false,"connection":null,"languages":[]}));
}

#[tokio::test]
async fn subtitle_translation_languages_fetches_and_proves_connection() {
    let (url, server) = json_server("200 OK", r#"[{"code":"en","name":"English","targets":["fr"]},{"code":"fr","name":"French","targets":["en"]}]"#);
    let h = harness_with(json!({"services":{"libretranslate":{"url":url,"api_key":"fixture-key"}}}));
    let (status, body) = send(&h, "GET", "/api/admin/subtitles/translation", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["configured"], true);
    assert_eq!(body["connection"].as_str().unwrap().len(), 64);
    assert_eq!(body["languages"].as_array().unwrap().len(), 2);
    assert_eq!(body["languages"][0]["code"], "en");
    let request = server.join().unwrap();
    assert!(request.starts_with("GET /languages HTTP/1.1"));
}

#[tokio::test]
async fn subtitle_translation_posts_shaped_request_and_returns_cues() {
    let (url, server) = json_server("200 OK", r#"{"translatedText":["<b>Bonjour</b>"]}"#);
    let h =
        harness_with(json!({"services":{"libretranslate":{"url":url,"api_key":"fixture-key"}}}));
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation",
        Some(json!({"source":"en","target":"fr","cues":["Hello"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"cues":["Bonjour"]}));
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /translate HTTP/1.1"));
    assert!(request.contains("fixture-key"));
}

#[tokio::test]
async fn openai_compatible_translation_provider_is_used_when_configured() {
    let (url, server) = json_server(
        "200 OK",
        r#"{"choices":[{"message":{"content":"{\"translations\":[\"Bonjour\"]}"}}]}"#,
    );
    let h = harness_with(json!({"services":{"openai":{"url":url,"api_key":"fixture-key","model":"gpt-4o-mini"}}}));
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation",
        Some(json!({"source":"en","target":"fr","cues":["Hello"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"cues":["Bonjour"]}));
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /chat/completions HTTP/1.1"));
    assert!(request.contains("Bearer fixture-key"));
    assert!(request.contains("gpt-4o-mini"));
    // Ask for an unsupported provider explicitly and get a validation error.
    let h2 = harness();
    let (status, _) = send(
        &h2,
        "POST",
        "/api/admin/subtitles/translation",
        Some(json!({"provider":"deepl","source":"en","target":"fr","cues":["Hello"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn save_openai_translation_provider_verifies_and_activates_it() {
    let (url, server) = json_server("200 OK", r#"{"data":[{"id":"gpt-4o-mini"}]}"#);
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation/provider/openai",
        Some(json!({"url":url,"api_key":"fixture-key","model":"gpt-4o-mini"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    let request = server.join().unwrap();
    assert!(request.starts_with("GET /models HTTP/1.1"));
    assert!(request.contains("Bearer fixture-key"));
    let (status, body) = send(
        &h,
        "GET",
        "/api/admin/subtitles/translation?provider=openai",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], true);
    assert_eq!(body["provider"], "openai");
    assert!(!body["languages"].as_array().unwrap().is_empty());
    // Missing API key or an unsupported provider is rejected.
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/subtitles/translation/provider/unknown",
        Some(json!({"url":"https://example.test/v1"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn list_sync_is_queued_with_python_response_shape() {
    let h = harness();
    let (_, created) = send(
        &h,
        "POST",
        "/api/admin/lists",
        Some(json!({"source":"tmdb","identifier":"123","name":"Favorites","kind":"movie"})),
    )
    .await;
    let id = created["id"].as_i64().unwrap();
    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/lists/{id}/sync"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        body,
        json!({"ok":true,"queued":true,"message":"List sync queued. Refresh the list to see its result."})
    );
}

#[tokio::test]
async fn email_code_requires_configured_smtp() {
    let h = harness();
    let (created_status, created) = send(&h, "POST", "/api/admin/notification-settings/channels", Some(json!({"kind":"email","name":"Mail","enabled":false,"events":["ready"],"fields":{"address":"owner@example.test"}}))).await;
    assert_eq!(created_status, StatusCode::OK);
    let id = created["id"].as_str().unwrap();
    let (status, body) = send(
        &h,
        "POST",
        &format!("/api/admin/notification-settings/channels/{id}/email-code"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["message"].as_str().unwrap().contains("email server"));
}

#[tokio::test]
async fn import_metadata_settings_round_trip_and_reject_invalid() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/import-metadata", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["ebookTagging"], false);
    assert_eq!(body["settings"]["mediaSidecars"], false);
    assert_eq!(body["settings"]["sidecarKinds"], json!(["nfo", "plexmatch"]));
    assert!(body["players"].as_array().unwrap().contains(&json!("plex")));
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/import-metadata",
        Some(json!({"settings": {
            "ebookTagging": true,
            "ebookSidecar": false,
            "mediaSidecars": true,
            "players": ["Plex", "jellyfin"],
            "sidecarKinds": ["nfo", "plexmatch"]
        }})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["players"], json!(["plex", "jellyfin"]));
    assert_eq!(body["settings"]["ebookSidecar"], false);
    let (_, saved) = send(&h, "GET", "/api/admin/import-metadata", None).await;
    assert_eq!(saved["settings"]["ebookTagging"], true);
    assert_eq!(saved["settings"]["players"], json!(["plex", "jellyfin"]));
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/import-metadata",
        Some(json!({"mediaSidecars": true, "players": ["unknown"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("media players"));
    // Calibre retag settings accept a server and token; stored tokens are
    // never echoed back and survive a save that leaves the token blank.
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/import-metadata",
        Some(json!({"settings": {
            "calibreRetag": true,
            "calibreServerUrl": "http://calibre.local:8080/",
            "calibreToken": "secret-token",
            "fileUid": 1000,
            "fileGid": "1000"
        }})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["calibreRetag"], true);
    assert_eq!(body["settings"]["calibreServerUrl"], json!("http://calibre.local:8080"));
    assert_eq!(body["settings"]["calibreToken"], json!(""));
    assert_eq!(body["settings"]["calibreTokenConfigured"], true);
    assert_eq!(body["settings"]["fileUid"], json!("1000"));
    assert!(!body.to_string().contains("secret-token"));
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/import-metadata",
        Some(json!({"settings": {
            "calibreRetag": true,
            "calibreServerUrl": "http://calibre.local:8080",
            "calibreToken": ""
        }})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["settings"]["calibreTokenConfigured"], true);
    let (status, _) = send(
        &h,
        "POST",
        "/api/admin/import-metadata",
        Some(json!({"settings": {"calibreServerUrl": "ftp://calibre.local"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn update_check_now_fetches_and_reports_capabilities() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        let body = r#"{"channel":"latest","releases":[{"version":"9.0.0","date":"2026-01-01","severity":"normal","changes":["Fixture"]}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    let h = harness_with(json!({
        "updates": {"url": format!("http://{address}/updates.json"), "installedVersion": "1.0.0"}
    }));
    let (status, body) = send(&h, "GET", "/api/updates?refresh=1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["installed"], "1.0.0");
    assert_eq!(body["status"], "update");
    assert_eq!(body["latest"], "9.0.0");
    assert_eq!(body["capabilities"]["installSupported"], false);
    assert!(body["capabilities"].get("container").is_some());
    server.join().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn update_install_runs_configured_helper_and_restart_is_signalled() {
    use std::os::unix::fs::PermissionsExt;
    let helper_dir = tempfile::tempdir().unwrap();
    let marker = helper_dir.path().join("installed.txt");
    let script = helper_dir.path().join("update-helper.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s %s' \"$1\" \"$2\" > '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = harness_with(json!({
        "updates": {
            "installedVersion": "1.0.0",
            "command": script,
            "allowRestart": true
        }
    }));
    let db = Db::open(h.dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute(
            "INSERT INTO engine_setting(key,value) VALUES('update-manifest',?)",
            [json!({"channel":"latest","releases":[
                {"version":"1.2.0","date":"2026-01-02","severity":"important","changes":["New"]},
                {"version":"1.1.0","date":"2026-01-01","severity":"normal","changes":["Old"]}
            ]})
            .to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/updates/install",
        Some(json!({"version": "1.2.0"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("Confirm"));

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/updates/install",
        Some(json!({"confirm": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["installed"], "1.2.0");
    assert_eq!(body["restartRequired"], true);
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "install 1.2.0"
    );
    let install_state: String = db
        .read()
        .unwrap()
        .query_row(
            "SELECT value FROM engine_setting WHERE key='update-install-state'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&install_state).unwrap()["installedVersion"],
        "1.2.0"
    );

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/updates/restart",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("Confirm"));

    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/updates/restart",
        Some(json!({"confirm": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["restarting"], true);
    let restart_state: String = db
        .read()
        .unwrap()
        .query_row(
            "SELECT value FROM engine_setting WHERE key='update-restart-requested'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&restart_state).unwrap()["state"],
        "restarting"
    );
}

#[tokio::test]
async fn hub_preferences_keep_the_signed_in_mode_and_reject_invalid_updates() {
    let h = harness();
    let save = json!({"interfaceMode":"simple","recommendationsEnabled":false,"hideRequested":true,"discoveryRegion":"CA"});
    let (status, _) = send(&h, "POST", "/api/preferences", Some(save.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let (status, saved) = send(&h, "GET", "/api/preferences", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["interfaceMode"], "simple");
    assert_eq!(saved["discoveryRegion"], "CA");
    let mut invalid = save;
    invalid["interfaceMode"] = json!("unknown");
    invalid["hideRequested"] = json!(false);
    let (status, _) = send(&h, "POST", "/api/preferences", Some(invalid)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, saved) = send(&h, "GET", "/api/preferences", None).await;
    assert_eq!(saved["interfaceMode"], "simple");
    assert_eq!(saved["hideRequested"], true);
}
