use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Map, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    book_reader::edition_key,
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "media-route-test-session-secret-0123456789";
const TOKEN: &str = "owner-media-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    root: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let root = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(root.join("Books")).unwrap();
    std::fs::write(assets.join("index.html"), "index").unwrap();
    std::fs::write(root.join("Books/example.pdf"), b"%PDF-fixture-media").unwrap();
    let db = Db::open(dir.path().join("db.sqlite3")).unwrap();
    db.write(|c| {
        c.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL,seen REAL); CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT); CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,provider TEXT,provider_id TEXT,metadata TEXT); CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT); CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,imported TEXT,detached INTEGER); CREATE TABLE job_subscription(request_id INTEGER,job_id INTEGER); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL); INSERT INTO catalog VALUES(10,'book','Fixture Book','openlibrary','OL1','{\"kind\":\"book\",\"title\":\"Fixture Book\",\"provider\":\"openlibrary\",\"providerId\":\"OL1\",\"ref\":\"openlibrary:book:OL1\"}'); INSERT INTO request VALUES(20,1,10,'standard','any'); INSERT INTO acquisition_job VALUES(30,10,'title','{}','available','{\"root\":\"library\",\"files\":[\"Books/example.pdf\"]}',0); INSERT INTO job_subscription VALUES(20,30);")?;
        c.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({"public_url":"https://stories.example.test","session_secret":SECRET,"data_dir":dir.path(),"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"engine":{"existing_root":root,"library_root":root,"test_library":root}})).unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        root,
        _dir: dir,
    }
}

impl Harness {
    fn cookie(&self) -> String {
        let mut m = Map::new();
        m.insert("user_id".into(), json!(1));
        m.insert("owner_session".into(), json!(TOKEN));
        m.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&m, now_unix()))
    }
    async fn get(&self, uri: &str) -> axum::response::Response {
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::HOST, "stories.example.test")
                    .header(header::COOKIE, self.cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }
    async fn post(&self, uri: &str, value: serde_json::Value) -> axum::response::Response {
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, "stories.example.test")
                    .header(header::COOKIE, self.cookie())
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-csrf-token", "csrf-token")
                    .header(header::ORIGIN, "https://stories.example.test")
                    .body(Body::from(value.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn catalog_provider_route_returns_fixture_metadata_without_network() {
    let h = harness();
    let response = h.get("/api/catalog/10/providers?region=US").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["items"], json!([]));
    assert_eq!(body["region"], "US");
}

#[tokio::test]
async fn history_file_route_preserves_not_found_contract() {
    let h = harness();
    let response=h.get("/api/requests/999/history-files/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn edition_match_is_fixture_only_and_typed() {
    let h = harness();
    let response = h
        .post(
            "/api/reading/edition-transfer/match",
            json!({"items":[{"title":"Fixture","bundle":{}}]}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["items"][0]["reason"], "no-exact-edition");
}

#[tokio::test]
async fn audiobookshelf_progress_requires_configuration_without_network() {
    let h = harness();
    let response = h
        .get("/api/catalog/10/audiobookshelf/fixture/progress")
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn serves_owned_request_file_with_media_headers() {
    let h = harness();
    let response = h.get("/api/requests/20/files/30/0").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
    assert!(
        response.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("example.pdf")
    );
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"%PDF-fixture-media"
    );
}

#[tokio::test]
async fn pdf_route_serves_only_matching_owned_edition() {
    let h = harness();
    let edition = edition_key(&h.root.join("Books/example.pdf")).unwrap();
    let response = h.get(&format!("/api/catalog/10/pdf/{edition}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
    assert_eq!(
        to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
        b"%PDF-fixture-media"
    );
    let response = h.get("/api/catalog/10/pdf/../../etc/passwd").await;
    assert_ne!(response.status(), StatusCode::OK);
}
