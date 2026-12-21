use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Map, Value, json};
use soh_core::reader_accounts::{
    ReaderAccountsError, ReaderIdentity, ReaderLibrary, ReaderTransport,
};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash, session_digest},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use soh_server::reader_routes::{AudienceRequest, AudienceTransport};
use tower::ServiceExt;

const SECRET: &str = "reader-http-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";
const LOCAL_TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Default)]
struct ReaderFixture;
impl ReaderTransport for ReaderFixture {
    fn libraries(&self, _: &str, _: &Value) -> Result<Vec<ReaderLibrary>, ReaderAccountsError> {
        Ok(vec![ReaderLibrary {
            id: 2,
            name: "Books".into(),
        }])
    }
    fn identify(
        &self,
        _: &str,
        _: &Value,
        username: &str,
        password: &str,
        _: bool,
    ) -> Result<ReaderIdentity, ReaderAccountsError> {
        if username != "alice" || password != "correct horse" {
            return Err(ReaderAccountsError::Service("bad login".into()));
        }
        Ok(ReaderIdentity {
            remote_id: "41".into(),
            libraries: vec![2],
            native_admin: false,
        })
    }
    fn verify_admin(
        &self,
        _: &str,
        _: &Value,
        _: &str,
        _: &str,
    ) -> Result<(), ReaderAccountsError> {
        Ok(())
    }
    fn assign_libraries(
        &self,
        _: &str,
        _: &Value,
        _: &str,
        _: &str,
        _: &[i64],
    ) -> Result<(), ReaderAccountsError> {
        Ok(())
    }
    fn create(
        &self,
        _: &str,
        _: &Value,
        _: &str,
        _: &mut Value,
        libraries: &[i64],
    ) -> Result<ReaderIdentity, ReaderAccountsError> {
        Ok(ReaderIdentity {
            remote_id: "99".into(),
            libraries: libraries.to_vec(),
            native_admin: false,
        })
    }
}

#[derive(Default)]
struct AudienceFixture {
    writes: Mutex<Vec<Value>>,
    policy: Mutex<Option<Value>>,
}
impl AudienceTransport for AudienceFixture {
    fn request(&self, request: AudienceRequest) -> Result<Value, ReaderAccountsError> {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/System/Info/Public") => Ok(json!({"Id":"jelly-server"})),
            ("GET", "/Users/remote") => {
                let policy = self.policy.lock().unwrap().clone().unwrap_or_else(|| json!({
                    "IsAdministrator":false,"IsDisabled":false,"MaxParentalRating":null,"BlockUnratedItems":[]
                }));
                Ok(json!({"Id":"remote", "ServerId":"jelly-server", "Policy":policy}))
            }
            ("GET", "/System/Configuration") => Ok(json!({"MetadataCountryCode":"US"})),
            ("GET", "/Localization/ParentalRatings") => Ok(json!([
                {"Name":"G","Value":1},{"Name":"PG","Value":2},{"Name":"PG-13","Value":3},{"Name":"R","Value":4},{"Name":"NC-17","Value":5},
                {"Name":"TV-Y","Value":1},{"Name":"TV-G","Value":2},{"Name":"TV-Y7","Value":3},{"Name":"TV-Y7-FV","Value":3},{"Name":"TV-PG","Value":4},{"Name":"TV-14","Value":5},{"Name":"TV-MA","Value":6}
            ])),
            ("POST", "/Users/remote/Policy") => {
                let body = request.body.unwrap();
                self.writes.lock().unwrap().push(body.clone());
                *self.policy.lock().unwrap() = Some(body);
                Ok(Value::Null)
            }
            _ => Err(ReaderAccountsError::Service(
                "unexpected fixture request".into(),
            )),
        }
    }
}

struct Harness {
    app: Router,
    codec: SessionCodec,
    audience: Arc<AudienceFixture>,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER); CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL); CREATE TABLE media_identity(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,user_id INTEGER NOT NULL); CREATE TABLE media_membership(provider TEXT NOT NULL,server_id TEXT NOT NULL,remote_id TEXT NOT NULL,display_name TEXT NOT NULL,email TEXT NOT NULL DEFAULT '',active INTEGER NOT NULL DEFAULT 1,server_admin INTEGER NOT NULL DEFAULT 0,last_seen TEXT NOT NULL,PRIMARY KEY(provider,server_id,remote_id)); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL),(2,'alice','Alice',0,1,0,NULL),(3,'bob','Bob',0,1,0,NULL); INSERT INTO media_identity VALUES('plex','plex-server','plex-remote',2),('jellyfin','jelly-server','remote',3); INSERT INTO media_membership VALUES('plex','plex-server','plex-remote','Alice','',1,0,'now'),('jellyfin','jelly-server','remote','Alice','',1,0,'now');")?;
        conn.execute("INSERT INTO owner_session VALUES(?,?,?)", rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()])?;
        conn.execute_batch("CREATE TABLE local_session(digest TEXT PRIMARY KEY,user_id INTEGER NOT NULL,expires REAL NOT NULL); CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);")?;
        conn.execute("INSERT INTO local_session VALUES(?,?,?)", rusqlite::params![session_digest(LOCAL_TOKEN), 2, now_secs() + 3600.0])?;
        conn.execute("INSERT INTO user_content_policy VALUES(?,?)", rusqlite::params![3, json!({"age":null,"allowedKinds":["movie","tv","anime","book","audiobook","manga","manhwa","comic","webtoon"],"movieRating":"PG-13","tvRating":null,"matureSources":false}).to_string()])?;
        Ok(())
    }).unwrap();
    let config = Config::from_value(json!({
        "public_url":PUBLIC_URL,"session_secret":SECRET,
        "owner":{"username":"owner","password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir":dir.path().to_string_lossy(),
        "services":{"kavita":{"url":"http://reader.test","public_url":"https://reader.example","api_key":"key","invitation_logging_safe":true}},
        "media_providers":{"jellyfin":{"url":"http://jelly.test","server_id":"jelly-server"}},
        "user_directory":{"jellyfin":{"api_key":"admin-key"}}
    })).unwrap();
    let audience = Arc::new(AudienceFixture::default());
    let state = AppState::new_with_transports(
        config,
        db,
        assets,
        Arc::new(ReaderFixture),
        audience.clone(),
    );
    Harness {
        app: router(state),
        codec: SessionCodec::new(SECRET),
        audience,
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
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-csrf-token", "csrf-token")
            .header(header::ORIGIN, PUBLIC_URL);
    }
    let response = h
        .app
        .clone()
        .oneshot(
            request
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
async fn admin_configuration_and_defaults_use_injected_reader_transport() {
    let h = harness();
    let (status, body) = send(&h, "GET", "/api/admin/readers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["items"][0]["libraries"],
        json!([{"id":2,"name":"Books"}])
    );
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/readers/kavita/defaults",
        Some(json!({"libraries":[2]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn member_link_list_and_credentials_use_injected_reader_transport() {
    let h = harness();
    let mut member = Map::new();
    member.insert("user_id".into(), json!(2));
    member.insert("local_session".into(), json!(LOCAL_TOKEN));
    member.insert("csrf".into(), json!("csrf-token"));
    let cookie = format!("{COOKIE_NAME}={}", h.codec.encode(&member, now_unix()));
    let request = Request::builder()
        .method("POST")
        .uri("/api/account/readers/kavita/link")
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-csrf-token", "csrf-token")
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from(
            json!({"username":"alice","password":"correct horse"}).to_string(),
        ))
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut member = Map::new();
    member.insert("user_id".into(), json!(2));
    member.insert("local_session".into(), json!(LOCAL_TOKEN));
    member.insert("csrf".into(), json!("csrf-token"));
    let member_cookie = format!("{COOKIE_NAME}={}", h.codec.encode(&member, now_unix()));
    let request = Request::builder()
        .method("GET")
        .uri("/api/account/readers")
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, member_cookie.clone())
        .body(Body::empty())
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["items"][0]["state"], "ready");
    assert!(body["items"][0].get("password").is_none());

    let request = Request::builder()
        .method("POST")
        .uri("/api/account/readers/kavita/credentials")
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, member_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-csrf-token", "csrf-token")
        .header(header::ORIGIN, PUBLIC_URL)
        .body(Body::from("{}"))
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"username":"alice","password":"correct horse"})
    );
}

#[tokio::test]
async fn member_audience_sync_previews_and_applies_with_injected_transport() {
    let h = harness();
    let (status, preview) =
        send(&h, "GET", "/api/admin/users/3/audience/sync/jellyfin", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["server"], "Jellyfin");
    assert_eq!(preview["changes"]["ceiling"], 3);
    let proof = preview["preview"].clone();
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/users/3/audience/sync/jellyfin",
        Some(json!({"preview":proof})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(h.audience.writes.lock().unwrap().len(), 1);
}
