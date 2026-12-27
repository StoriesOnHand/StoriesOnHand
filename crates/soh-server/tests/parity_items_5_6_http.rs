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

const SECRET: &str = "parity-5-6-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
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
        Db::open(self.dir.path().join("gather.sqlite3")).unwrap()
    }
}

fn harness() -> Harness {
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
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
               variant TEXT NOT NULL DEFAULT 'standard',edition TEXT NOT NULL DEFAULT 'any',
               created_at TEXT NOT NULL DEFAULT '');
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT NOT NULL DEFAULT '',
               unit TEXT NOT NULL DEFAULT '{}',state TEXT NOT NULL,detached INTEGER NOT NULL DEFAULT 0,imported TEXT);
             CREATE TABLE user_tag(id INTEGER PRIMARY KEY,name TEXT NOT NULL,color TEXT NOT NULL DEFAULT '',created REAL NOT NULL DEFAULT 0);
             CREATE TABLE catalog_tag(tag_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,PRIMARY KEY(tag_id,catalog_id));
             CREATE TABLE request_tag(tag_id INTEGER NOT NULL,request_id INTEGER NOT NULL,PRIMARY KEY(tag_id,request_id));
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO catalog VALUES(10,'Example Film','movie','{}'),
               (11,'Example Show','tv','{\"seasonList\":[{\"number\":1,\"episodeCount\":2}]}');
             INSERT INTO request VALUES(20,1,10,'standard','any',''),(21,1,11,'standard','any','');
             INSERT INTO acquisition_job(id,catalog_id,unit_key,unit,state,detached)
               VALUES(1,11,'s1e1','{\"season\":1,\"episode\":1}','available',0);
             INSERT INTO user_tag(id,name) VALUES(3,'spanish');",
        )?;
        soh_core::content_policy::ContentPolicies::new(conn)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        soh_core::ops_log::initialize(conn)
            .map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "library_inventory": {"enabled": true},
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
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
    let request = builder
        .body(body.map(|value| Body::from(value.to_string())).unwrap_or_else(|| Body::from("{}")))
        .unwrap();
    let response = h.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value)
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    send(h, "GET", uri, None).await
}

async fn post(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
    send(h, "POST", uri, Some(body)).await
}

#[tokio::test]
async fn mass_editor_previews_applies_and_journals_changes() {
    let h = harness();
    let body = json!({
        "catalogIds": [10, 11],
        "changes": {"monitorPolicy": "first", "monitorNew": "new", "tags": ["spanish"]}
    });
    let (status, preview) = post(&h, "/api/admin/library/mass-edit/preview", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["affected"], 2);
    let db = h.db();
    let (_, journal) = get(&h, "/api/admin/library/mass-edit/journal").await;
    assert_eq!(journal["items"].as_array().unwrap().len(), 1);
    assert_eq!(journal["items"][0]["action"], "preview");
    // Preview did not change monitoring or tags.
    assert_eq!(db.read().unwrap().query_row("SELECT count(*) FROM catalog_tag", [], |r| r.get::<_, i64>(0)).unwrap(), 0);

    let (status, applied) = post(&h, "/api/admin/library/mass-edit/apply", body).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["affected"], 2);
    assert_eq!(db.read().unwrap().query_row("SELECT count(*) FROM catalog_tag", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    let (_, journal) = get(&h, "/api/admin/library/mass-edit/journal").await;
    assert_eq!(journal["items"][0]["action"], "apply");
    // Invalid policy is rejected without writing a journal entry.
    let (status, _) = post(
        &h,
        "/api/admin/library/mass-edit/apply",
        json!({"catalogIds":[10],"changes":{"monitorPolicy":"bogus"}}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn scoped_rescan_checks_item_and_filtered_selections_and_detail_breaks_down_seasons() {
    let h = harness();
    h.db()
        .write(|conn| {
            conn.execute_batch(
                r#"INSERT INTO catalog VALUES(12,'Legacy item','retired','{"kind":"tv"}');
               INSERT INTO request VALUES(22,1,12,'standard','any','');"#,
            )?;
            Ok(())
        })
        .unwrap();
    let (status, scan) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=item",
        json!({"catalogId": 11}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{scan}");
    assert_eq!(scan["scope"], "item");
    assert_eq!(scan["scanned"], 1);
    assert_eq!(scan["items"][0]["catalogId"], 11);

    let (status, filtered) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=filter&kind=tv",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{filtered}");
    assert_eq!(filtered["scope"], "filter");
    assert_eq!(filtered["items"].as_array().unwrap().len(), 1);

    let (status, bad) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=item",
        json!({"catalogId": 9999}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    assert_eq!(filtered["items"][0]["catalogId"], 11);
    let (status, _) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=item",
        json!({"catalogId":12}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, all) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=all",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{all}");
    assert_eq!(all["matched"], 2);
    assert_eq!(all["scanned"], 2);
    assert_eq!(all["items"][0]["catalogId"], 10);
    assert_eq!(all["items"][1]["catalogId"], 11);
    let (status, _) = post(
        &h,
        "/api/admin/library/inventory/refresh?scope=filter&kind=book",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, library) = get(&h, "/api/library?per_page=1").await;
    assert_eq!(status, StatusCode::OK, "{library}");
    assert_eq!(library["total"], 2);
    assert_eq!(library["items"][0]["catalogId"], 11);
    assert_eq!(library["items"][0]["kind"], "tv");
    assert_eq!(library["items"][0]["title"], "Example Show");
    let (status, _) = get(&h, "/api/library?kind=book").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, page_two) = get(&h, "/api/library?page=2&per_page=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page_two["items"][0]["kind"], "movie");
    assert_eq!(page_two["items"][0]["title"], "Example Film");
    let db = h.db();
    let conn = db.read().unwrap();
    let unchanged: (i64, i64) = conn
        .query_row(
            "SELECT (SELECT count(*) FROM catalog_rescan WHERE catalog_id=12),
                (SELECT count(*) FROM catalog c JOIN request r ON c.id=r.catalog_id
                 WHERE c.id=12 AND c.kind='retired' AND json_extract(c.metadata,'$.kind')='tv')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(unchanged, (0, 1));
    drop(conn);
    for suffix in ["", "/breakdown"] {
        let (status, _) = get(&h, &format!("/api/catalog/12{suffix}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, breakdown) = get(&h, "/api/catalog/11/breakdown").await;
    assert_eq!(status, StatusCode::OK, "{breakdown}");
    assert_eq!(breakdown["breakdownType"], "seasons");
    let season_list = breakdown["items"].as_array().unwrap();
    assert_eq!(season_list[0]["season"], 1);
    assert_eq!(season_list[0]["availableEpisodes"], 1);
    assert_eq!(season_list[0]["missingEpisodes"], 1);

    // A provider hint cannot change the stored media type during detail reads.
    db.write(|conn| {
        conn.execute(
            "UPDATE catalog SET metadata=json_set(metadata, '$.kind', 'movie') WHERE id=11",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let (status, detail) = get(&h, "/api/catalog/11").await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["item"]["kind"], "tv");
    assert_eq!(detail["item"]["title"], "Example Show");
    assert_eq!(detail["breakdown"]["items"][0]["season"], 1);
}

#[tokio::test]
async fn unmapped_add_missing_creates_catalog_and_request_for_existing_file() {
    let h = harness();
    let file = h.dir.path().join("Missing Film (2021).mkv");
    std::fs::write(&file, b"media").unwrap();
    let path = file.to_string_lossy().to_string();
    let (status, added) = post(
        &h,
        "/api/admin/library/unmapped/add-missing",
        json!({"path": path}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["title"], "Missing Film (2021)");
    assert_eq!(added["kind"], "movie");
    let db = h.db();
    assert_eq!(
        db.read().unwrap().query_row("SELECT count(*) FROM request WHERE catalog_id=?", [added["catalogId"].as_i64().unwrap()], |r| r.get::<_, i64>(0)).unwrap(),
        1
    );
    let (status, missing) = post(
        &h,
        "/api/admin/library/unmapped/add-missing",
        json!({"path": h.dir.path().join("nope.mkv")}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
}
