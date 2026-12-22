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

const SECRET: &str = "add-flow-test-session-secret-0123456789";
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
    std::fs::write(assets.join("index.html"), "<!doctype html><title>Stories</title>").unwrap();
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
        conn.execute_batch(soh_core::profiles::SCHEMA)?;
        conn.execute_batch(
            "INSERT INTO quality_profile(id,source_key,name,description,media_types,definition)
               VALUES(80,'custom:book','Book Quality','d','[\"book\",\"movie\"]','{}');
             INSERT INTO library_folder(id,name,path,kind,profile_id,routing_tags)
               VALUES(70,'Books','/books','book',80,'[]'),
                     (71,'Movies','/movies','movie',80,'[]');",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        let long_book = json!({
            "kind":"book","title":"Long Book","provider":"openlibrary","providerId":"OL1",
            "ref":"openlibrary:book:OL1","pages":320,"isbn":["9780441013593"],
            "authors":["A. Writer"]
        });
        let short_book = json!({
            "kind":"book","title":"Short Book","provider":"openlibrary","providerId":"OL2",
            "ref":"openlibrary:book:OL2","pages":40,"isbn":["9780306406157"],
            "authors":["B. Writer"]
        });
        let film = json!({
            "kind":"movie","title":"Example Film","provider":"tmdb","providerId":"603",
            "ref":"tmdb:movie:603","imdbId":"tt0133093","tmdbId":603,
            "popularity":25.5,"status":"Released","authors":[]
        });
        for (kind, title, provider, provider_id, meta) in [
            ("book", "Long Book", "openlibrary", "OL1", long_book),
            ("book", "Short Book", "openlibrary", "OL2", short_book),
            ("movie", "Example Film", "tmdb", "603", film),
        ] {
            conn.execute(
                "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
                rusqlite::params![kind, title, provider, provider_id, meta.to_string()],
            )?;
        }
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
    Harness {
        app: router(AppState::new(config, db, assets)),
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
    if body.is_some() || method == "DELETE" || method == "PUT" {
        builder = builder
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    builder
        .body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(|| {
            if method == "DELETE" || method == "PUT" {
                Body::from("{}")
            } else {
                Body::empty()
            }
        }))
        .unwrap()
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let response = h.app.clone().oneshot(request(h, method, uri, body)).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn catalog_lookup_resolves_external_ids_and_reports_missing() {
    let h = harness();
    let (status, body) = send(
        &h,
        "GET",
        "/api/catalog/lookup?type=isbn&id=978-0-441-01359-3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "isbn");
    assert_eq!(body["id"], "9780441013593");
    assert_eq!(body["items"][0]["catalogId"], 1);
    assert_eq!(body["items"][0]["title"], "Long Book");

    let (status, body) = send(
        &h,
        "POST",
        "/api/catalog/lookup",
        Some(json!({"type": "imdb", "id": "tt0133093"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["catalogId"], 3);

    let (status, body) = send(
        &h,
        "POST",
        "/api/catalog/lookup",
        Some(json!({"isbn": "9780306406157"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["catalogId"], 2);

    let (status, body) = send(
        &h,
        "GET",
        "/api/catalog/lookup?type=imdb&id=tt9999999",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "No local title matches this imdb ID.");

    let (status, body) = send(
        &h,
        "GET",
        "/api/catalog/lookup?type=bogus&id=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["message"].as_str().unwrap().contains("supported external ID"));
}

#[tokio::test]
async fn metadata_profile_gate_rejects_short_book_without_creating_request() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/metadata-profiles",
        Some(json!({
            "name": "Long books",
            "rules": {"minPages": 100, "skipMissingIsbn": true}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let profile_id = body["profile"]["id"].as_i64().unwrap();

    let (status, body) = send(
        &h,
        "POST",
        "/api/requests",
        Some(json!({
            "catalogId": 2,
            "options": {"metadataProfileId": profile_id}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "This title does not meet the metadata profile: at least 100 pages are required."
    );
    let db = h.db();
    let conn = db.read().unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    drop(conn);

    let (status, body) = send(
        &h,
        "POST",
        "/api/requests",
        Some(json!({
            "catalogId": 1,
            "options": {"metadataProfileId": profile_id}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = send(&h, "GET", "/api/admin/metadata-profiles", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["profiles"][0]["name"], "Long books");
    let (status, _) = send(
        &h,
        "PUT",
        &format!("/api/admin/metadata-profiles/{profile_id}"),
        Some(json!({"rules": {"minPages": 50}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &h,
        "DELETE",
        &format!("/api/admin/metadata-profiles/{profile_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn add_options_persist_root_monitor_profile_and_tags() {
    let h = harness();
    let (status, body) = send(
        &h,
        "POST",
        "/api/requests",
        Some(json!({
            "catalogId": 1,
            "options": {
                "rootFolderId": 70,
                "qualityProfileId": 80,
                "monitorPolicy": "first",
                "monitorNew": "new",
                "tags": ["vip", "keepers"]
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let request_id = body["id"].as_i64().unwrap();

    let (status, body) = send(&h, "GET", &format!("/api/requests/{request_id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = &body["item"];
    assert_eq!(item["rootFolderId"], 70);
    assert_eq!(item["qualityProfileId"], 80);
    assert_eq!(item["monitorPolicy"], "first");
    assert_eq!(item["monitorNew"], "new");
    assert_eq!(item["tags"], json!(["keepers", "vip"]));

    let (status, body) = send(&h, "GET", "/api/admin/titles/1/monitor", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"], "first");
    assert_eq!(body["monitorNew"], "new");

    let db = h.db();
    let conn = db.read().unwrap();
    let settings: String = conn
        .query_row(
            "SELECT settings FROM catalog_request_options WHERE request_id=?",
            [request_id],
            |row| row.get(0),
        )
        .unwrap();
    let settings: Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(settings["folderId"], 70);
    assert_eq!(settings["qualityProfileId"], 80);
    let tag_count: i64 = conn
        .query_row("SELECT count(*) FROM request_tag WHERE request_id=?", [request_id], |row| row.get(0))
        .unwrap();
    assert_eq!(tag_count, 2);
}
