use axum::{
    Router,
    body::{Body, to_bytes},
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

const SECRET: &str = "site-extra-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

fn harness(user_directory: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(assets.join("fonts")).unwrap();
    std::fs::write(
        assets.join("index.html"),
        "<!doctype html><title>Stories on Hand</title>",
    )
    .unwrap();
    std::fs::write(
        assets.join("offline-audio.html"),
        "<!doctype html><title>Offline audiobooks</title>",
    )
    .unwrap();
    std::fs::write(
        assets.join("offline-audio-worker.js"),
        "const CACHE='ASSET_REVISION';",
    )
    .unwrap();
    std::fs::write(assets.join("offline-audio-store.js"), "store").unwrap();
    std::fs::write(assets.join("offline-audio-player.js"), "player").unwrap();
    std::fs::write(assets.join("offline-audio.css"), "body{}").unwrap();
    std::fs::write(assets.join("help.css"), "body{color:white}").unwrap();
    std::fs::write(assets.join("help-ui.js"), "console.log('help')").unwrap();
    std::fs::write(
        assets.join("HELP.md"),
        "# Stories on Hand help\n\nRead the guide. Start with [Getting started](#getting-started).\n\n## Getting started\n\nWelcome to Stories on Hand.\n\n- First **bullet** with `code`.\n- Second bullet.\n\n1. First step.\n2. Second step.\n",
    )
    .unwrap();
    std::fs::write(assets.join("LICENSE"), "GNU AFFERO GENERAL PUBLIC LICENSE").unwrap();
    std::fs::write(assets.join("DISCLAIMER.md"), "Legal & responsible use").unwrap();
    std::fs::write(assets.join("AI_DISCLOSURE.md"), "AI assistance disclosure").unwrap();
    std::fs::write(
        assets.join("compose.yaml"),
        "services:\n  stories-on-hand:\n",
    )
    .unwrap();
    std::fs::write(
        assets.join("compose.starter.yaml"),
        "services:\n  stories-on-hand:\n",
    )
    .unwrap();
    std::fs::write(
        assets.join("stories-brand.svg"),
        "<svg><title>Stories on Hand</title></svg>",
    )
    .unwrap();
    std::fs::write(assets.join("fonts/source-sans-3.ttf"), b"font").unwrap();
    std::fs::write(assets.join("fonts/outfit.ttf"), b"heading-font").unwrap();
    std::fs::write(assets.join("release_notes.json"), r#"{"channel":"latest","releases":[{"version":"1.0.0","date":"2026-01-01","severity":"normal","changes":["Initial release"]}]}"#).unwrap();

    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let mut config = json!({"public_url":PUBLIC_URL,"session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.path(),"engine":{}});
    if user_directory {
        config["user_directory"] = json!(["jellyfin"]);
    }
    let config = Config::from_value(config).unwrap();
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

    async fn request(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test");
        if uri.starts_with("/api/admin") {
            builder = builder.header(header::COOKIE, self.cookie());
        }
        if body.is_some() {
            builder = builder
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, PUBLIC_URL);
        }
        let response = self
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
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 2 << 20)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
    }
}

#[tokio::test]
async fn robots_compose_updates_and_site_assets_have_expected_content() {
    let h = harness(false);
    let (status, headers, body) = h.request("GET", "/robots.txt", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert_eq!(body, b"User-agent: *\nAllow: /\n");

    let (_, headers, body) = h.request("GET", "/compose.yaml", None).await;
    assert_eq!(headers[header::CONTENT_TYPE], "application/yaml");
    assert!(String::from_utf8(body).unwrap().contains("stories-on-hand"));

    let (_, headers, body) = h.request("GET", "/updates.json", None).await;
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    assert!(String::from_utf8(body).unwrap().contains("Initial release"));

    let (_, headers, body) = h
        .request("GET", "/site-assets/stories-brand.svg", None)
        .await;
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("image/svg+xml")
    );
    assert!(String::from_utf8(body).unwrap().contains("Stories on Hand"));
}

#[tokio::test]
async fn help_and_legal_routes_negotiate_html_text_and_downloads() {
    let h = harness(false);
    let (status, headers, body) = h.request("GET", "/help", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(String::from_utf8(body).unwrap().contains("Getting started"));

    let (_, _, body) = h.request("GET", "/help", None).await;
    let page = String::from_utf8(body).unwrap();
    assert!(
        page.contains("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"),
        "help page needs a mobile viewport"
    );
    assert!(page.contains("<ul><li>First <strong>bullet</strong> with <code>code</code>.</li>"));
    assert!(page.contains("<ol><li>First step.</li>"));
    assert!(page.contains("<a href=\"/help#getting-started\">Getting started</a>"));
    assert!(page.contains("data-help-toc=\"getting-started\""));
    assert!(!page.contains("**"), "help page leaks raw markdown");
    assert!(!page.contains("]("), "help page leaks raw markdown links");

    let (_, headers, body) = h.request("GET", "/help/guide.md", None).await;
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/markdown")
    );
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("Stories on Hand help")
    );

    for route in ["/license", "/disclaimer"] {
        let (status, _, body) = h.request("GET", route, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(body).unwrap().contains("min-height:44px"), "{route}");
    }
    let (_, headers, body) = h.request("GET", "/license?format=text", None).await;
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(String::from_utf8(body).unwrap().contains("AFFERO"));
}

#[tokio::test]
async fn offline_worker_is_revisioned_and_spa_pages_still_fall_back() {
    let h = harness(false);
    let (status, headers, body) = h.request("GET", "/offline-audiobooks/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("Offline audiobooks")
    );

    let (_, headers, body) = h
        .request("GET", "/offline-audiobooks/worker.js", None)
        .await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    let worker = String::from_utf8(body).unwrap();
    assert!(!worker.contains("ASSET_REVISION"));

    for page in [
        "/login",
        "/settings/audiobooks",
        "/library",
        "/library/movie",
        "/library/audiobook",
        "/browse/anime",
        "/movie",
        "/activity",
        "/calendar",
        "/wanted",
        "/discover",
    ] {
        let (status, _, body) = h.request("GET", page, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(String::from_utf8(body).unwrap().contains("Stories on Hand"));
    }
}

#[tokio::test]
async fn audiobook_admin_and_user_sync_routes_are_wired_without_network() {
    let h = harness(false);
    let (status, _, body) = h
        .request(
            "POST",
            "/api/admin/audiobookshelf/settings",
            Some(json!({"enabled":false,"libraries":[],"notifyImports":false})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("Audiobook libraries saved")
    );

    let (status, _, body) = h
        .request(
            "GET",
            "/api/admin/audiobookshelf/books/missing/metadata",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("Sync an enabled Audiobookshelf library")
    );

    let (status, _, _) = h
        .request("POST", "/api/admin/audiobookshelf/invalid", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, body) = h
        .request("POST", "/api/admin/users/sync", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("user-directory connections need configuring")
    );

    let h = harness(true);
    let (status, _, body) = h
        .request("POST", "/api/admin/users/sync", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("Checking server users in the background")
    );
}

#[tokio::test]
async fn dynamic_opds_download_route_matches_edition_extension_shape() {
    let h = harness(false);
    let (status, headers, body) = h.request("GET", "/api/opds/7/edition-key.epub", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key(header::WWW_AUTHENTICATE));
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("device username and password")
    );
}
