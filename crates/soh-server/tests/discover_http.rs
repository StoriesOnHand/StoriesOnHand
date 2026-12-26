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

const SECRET: &str = "discover-test-session-secret-0123456789";
const TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "ok").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER);
          CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL,seen REAL);
          CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
          CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
          CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
          CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,UNIQUE(kind,provider,provider_id));
          CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT,variant TEXT DEFAULT 'standard',edition TEXT DEFAULT 'any');
          CREATE TABLE taste_feedback(user_id INTEGER,catalog_id INTEGER,value INTEGER,PRIMARY KEY(user_id,catalog_id));
          CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);
          INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
          INSERT INTO engine_setting VALUES('visible-media-types','[\"movie\",\"manga\",\"manhwa\",\"webtoon\"]');
          INSERT INTO catalog VALUES(10,'movie','tmdb','10','Future Film','{\"kind\":\"movie\",\"provider\":\"tmdb\",\"providerId\":\"10\",\"ref\":\"tmdb:movie:10\",\"title\":\"Future Film\",\"regionalReleaseDates\":{\"US\":{\"physical\":\"2026-01-05\"}}}');
          INSERT INTO catalog VALUES(11,'manga','anilist','11','Solanin','{\"kind\":\"manga\",\"provider\":\"anilist\",\"providerId\":\"11\",\"ref\":\"anilist:manga:11\",\"title\":\"Solanin\",\"rating\":8.4}');
          INSERT INTO catalog VALUES(12,'manhwa','anilist','12','Solo Leveling','{\"kind\":\"manhwa\",\"provider\":\"anilist\",\"providerId\":\"12\",\"ref\":\"anilist:manhwa:12\",\"title\":\"Solo Leveling\",\"aliases\":[\"Na Honjaman Level Up\"],\"rating\":8.7}');
          INSERT INTO catalog VALUES(13,'webtoon','suwayomi','13','Tower of God','{\"kind\":\"webtoon\",\"provider\":\"suwayomi\",\"providerId\":\"13\",\"ref\":\"suwayomi:webtoon:13\",\"title\":\"Tower of God\"}');
          CREATE TABLE inventory_item(payload TEXT);
          INSERT INTO inventory_item VALUES('{\"paths\":[\"/library/Solanin.cbz\"],\"refs\":[\"anilist:manga:11\"]}');
          INSERT INTO request VALUES(21,1,12,'2026-01-01T00:00:00Z','standard','any');
          INSERT INTO request VALUES(20,1,10,'2026-01-01T00:00:00Z','standard','any');")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({"public_url":"https://stories.example.test","session_secret":SECRET,"owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},"data_dir":dir.path()})).unwrap();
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
        session.insert("owner_session".into(), json!(TOKEN));
        session.insert("csrf".into(), json!("csrf-token"));
        format!("{COOKIE_NAME}={}", self.codec.encode(&session, now_unix()))
    }
    async fn request(&self, method: &str, uri: &str, body: Body) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test")
            .header(header::COOKIE, self.cookie());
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
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }
}

#[tokio::test]
async fn calendar_returns_requested_titles_in_range() {
    let h = harness();
    let (status, body) = h
        .request(
            "GET",
            "/api/calendar?start=2026-01-01&days=10",
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["start"], "2026-01-01");
    assert_eq!(body["days"], 10);
    assert_eq!(body["items"][0]["catalogId"], 10);
    assert_eq!(body["items"][0]["date"], "2026-01-05");
}

#[tokio::test]
async fn feedback_validates_and_persists_preference() {
    let h = harness();
    let (status, body) = h
        .request(
            "POST",
            "/api/feedback",
            Body::from(r#"{"catalogId":10,"value":-1}"#),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    let (status, body) = h
        .request(
            "POST",
            "/api/feedback",
            Body::from(r#"{"catalogId":10,"value":0}"#),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Choose a title and a preference.");
}

#[tokio::test]
async fn hidden_discover_and_chart_regions_have_python_shapes() {
    let h = harness();
    let (status, body) = h
        .request("GET", "/api/discover?kind=book", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hidden"], true);
    assert_eq!(body["items"], json!([]));
    let (status, body) = h.request("GET", "/api/charts/regions", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["code"] == "US")
    );
}

#[tokio::test]
async fn illustrated_reading_discover_and_search_load_local_catalog() {
    let h = harness();
    for (kind, title) in [
        ("manga", "Solanin"),
        ("manhwa", "Solo Leveling"),
        ("webtoon", "Tower of God"),
    ] {
        let (status, body) = h
            .request("GET", &format!("/api/discover?kind={kind}"), Body::empty())
            .await;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body["items"][0]["title"], title, "{kind}: {body}");
        assert!(body["items"][0]["catalogId"].is_i64(), "{kind}: {body}");
        assert_eq!(body["items"][0]["inLibrary"], kind == "manga", "{kind}: {body}");
        assert_eq!(body["items"][0]["requestedGlobally"], kind == "manhwa", "{kind}: {body}");
    }
    let (status, body) = h
        .request("GET", "/api/charts?kind=manga&region=world", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["title"], "Solanin", "{body}");
    assert_eq!(body["items"][0]["availability"], "available");

    let (status, body) = h
        .request("GET", "/api/explore/options?kind=movie&region=US", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body["genres"].as_array().unwrap().is_empty(), "{body}");
    assert!(!body["providers"].as_array().unwrap().is_empty(), "{body}");

    let (status, body) = h
        .request(
            "GET",
            "/api/search?q=honjaman&kind=manhwa",
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["title"], "Solo Leveling", "{body}");
}
