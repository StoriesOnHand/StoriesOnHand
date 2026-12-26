//! End-to-end HTTP coverage for the native Profilarr lifecycle surface:
//! settings/conflict strategy, scheduled-sync state, import + rollback, change
//! history, regex cascade, mappings and diagnostics. Runs entirely against the
//! Stories on Hand router and its SQLite file; no Profilarr service exists.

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

const SECRET: &str = "profilarr-lifecycle-test-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    dir: tempfile::TempDir,
}

fn snapshot(score: i64, pattern: &str, revision: &str) -> Value {
    json!({
        "license": "MIT",
        "revision": revision,
        "retrieved": "2026-12-24",
        "source": "https://github.com/TRaSH-Guides/Guides",
        "files": {
            "docs/json/radarr/cf/hdr.json": {
                "trash_id": "11111111111111111111111111111111",
                "name": "HDR",
                "includeCustomFormatWhenRenaming": false,
                "trash_scores": {"default": score},
                "specifications": [{
                    "name": "HDR",
                    "implementation": "ReleaseTitleSpecification",
                    "negate": false,
                    "required": true,
                    "fields": {"value": pattern}
                }]
            },
            "docs/json/radarr/quality-profiles/hd.json": {
                "trash_id": "22222222222222222222222222222222",
                "name": "HD Test",
                "trash_description": "<p>Test profile</p>",
                "upgradeAllowed": true,
                "minFormatScore": 0,
                "cutoffFormatScore": 100,
                "minUpgradeFormatScore": 10,
                "cutoff": "Bluray-1080p",
                "trash_score_set": "default",
                "items": [
                    {"name": "Bluray-1080p", "allowed": true},
                    {"name": "WEBDL-1080p", "allowed": true}
                ],
                "formatItems": {"HDR": "11111111111111111111111111111111"}
            },
            "docs/json/radarr/quality-size/movie.json": {
                "trash_id": "33333333333333333333333333333333",
                "type": "movie",
                "qualities": [{"quality": "Bluray-1080p", "min": 50.8, "preferred": 1999, "max": 2000}]
            }
        }
    })
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let snapshot_path = dir.path().join("guide-snapshot.json");
    std::fs::write(&snapshot_path, snapshot(100, r"\bHDR\b", &"a".repeat(40)).to_string()).unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT NOT NULL,display_name TEXT NOT NULL,
               is_admin INTEGER NOT NULL DEFAULT 0,can_request INTEGER NOT NULL DEFAULT 1,
               disabled INTEGER NOT NULL DEFAULT 0,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL NOT NULL,seen REAL NOT NULL);
             CREATE TABLE user_privilege(user_id INTEGER NOT NULL,capability TEXT NOT NULL,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);
             INSERT INTO owner_session VALUES('',0,0);",
        )?;
        conn.execute("DELETE FROM owner_session", [])?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {"library_root": library, "library_write_roots": [library]}
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        dir,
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
    (status, serde_json::from_slice(&bytes).unwrap_or(json!({})))
}

#[tokio::test]
async fn lifecycle_settings_import_rollback_history_and_diagnostics() {
    let h = harness();

    // Defaults: ask strategy, schedule off, no imports yet.
    let (status, settings) = send(&h, "GET", "/api/admin/profilarr/settings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["conflictStrategy"], "ask");
    assert_eq!(settings["schedule"]["enabled"], false);
    assert_eq!(settings["rollbackAvailable"], false);
    assert_eq!(settings["repositories"], json!([]));

    // Invalid strategy is a 400 with a readable error.
    let (status, error) = send(
        &h,
        "PUT",
        "/api/admin/profilarr/settings",
        Some(json!({"conflictStrategy": "invented"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error["message"].as_str().unwrap_or("").contains("ask, align or override"), "{error}");

    // Import the snapshot over HTTP.
    let (status, imported) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["counts"]["formats"]["inserted"], 1);
    assert_eq!(imported["counts"]["profiles"]["inserted"], 1);

    // Status carries the repository and lifecycle summary.
    let (status, status_body) = send(&h, "GET", "/api/admin/profilarr/status", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(status_body["conflictStrategy"], "ask");
    assert_eq!(status_body["repositories"].as_array().unwrap().len(), 1);

    // Diagnostics are healthy with the bundled snapshot.
    let (status, report) = send(&h, "GET", "/api/admin/profilarr/diagnostics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["ok"], true, "{report}");
    assert!(report["elapsedMs"].is_number());
    let checks = report["checks"].as_array().unwrap();
    for id in ["repository", "regexes", "conditions", "profiles", "qualityDefinitions", "mapping", "conflicts"] {
        assert!(checks.iter().any(|c| c["id"] == id), "missing check {id}");
    }

    // Mappings show links and reachable quality tiers.
    let (status, mappings) = send(&h, "GET", "/api/admin/profilarr/mappings", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mappings["coverage"]["missingLinks"], 0, "{mappings}");
    assert_eq!(mappings["qualityMapping"]["unmappedCount"], 0, "{mappings}");
    assert_eq!(mappings["qualityDefinitions"]["localRows"], 1);

    // Save strategy + schedule.
    let (status, saved) = send(
        &h,
        "PUT",
        "/api/admin/profilarr/settings",
        Some(json!({"conflictStrategy": "align", "schedule": {"enabled": true, "intervalHours": 6}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["conflictStrategy"], "align");
    assert_eq!(saved["schedule"]["enabled"], true);
    assert_eq!(saved["schedule"]["intervalHours"], 6.0);
    assert!(saved["schedule"]["nextRunAt"].is_number());

    // Regex edit cascades into the format's condition and profile definition.
    let (status, formats) = send(&h, "GET", "/api/admin/profilarr/formats?q=HDR", None).await;
    assert_eq!(status, StatusCode::OK);
    let format = &formats["formats"][0];
    let format_id = format["id"].as_i64().unwrap();
    let (status, regexes) = send(&h, "GET", "/api/admin/profilarr/regexes?q=HDR", None).await;
    assert_eq!(status, StatusCode::OK);
    let regex_id = regexes["regexes"][0]["id"].as_i64().unwrap();
    let (status, updated) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/regexes/{regex_id}"),
        Some(json!({"pattern": r"\bDV\b"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let (_, format_after) = send(&h, "GET", &format!("/api/admin/profilarr/formats/{format_id}"), None).await;
    assert_eq!(format_after["format"]["conditions"][0]["args"]["pattern"], r"\bDV\b", "{format_after}");

    // Second import with a changed score creates run 2; rolling it back restores run 1.
    std::fs::write(
        h.dir.path().join("guide-snapshot.json"),
        snapshot(250, r"\bDV\b", &"b".repeat(40)).to_string(),
    )
    .unwrap();
    let (status, second) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let (_, runs) = send(&h, "GET", "/api/admin/profilarr/runs?limit=10", None).await;
    let latest = runs["runs"].as_array().unwrap().iter().find(|r| r["canRollback"] == json!(true)).unwrap().clone();
    let rollback_id = latest["id"].as_i64().unwrap();
    let (status, rolled) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/runs/{rollback_id}/rollback"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rolled}");
    assert_eq!(rolled["rolledBackRunId"], rollback_id);
    let (_, profile) = send(&h, "GET", "/api/admin/profilarr/profiles", None).await;
    let id = profile["profiles"][0]["id"].as_i64().unwrap();
    let (_, detail) = send(&h, "GET", &format!("/api/admin/profilarr/profiles/{id}"), None).await;
    let hdr = detail["profile"]["formats"].as_array().unwrap().iter().find(|f| f["name"] == "HDR").unwrap().clone();
    assert_eq!(hdr["score"], 100, "rollback must restore the first import score");

    // Rolling the same run again fails with a readable message (error path).
    let (status, repeated) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/runs/{rollback_id}/rollback"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(repeated["message"].as_str().unwrap_or("").contains("already rolled back"), "{repeated}");

    // History includes lifecycle events from create, update, cascade and rollback.
    let (status, history) = send(&h, "GET", "/api/admin/profilarr/history?limit=100", None).await;
    assert_eq!(status, StatusCode::OK);
    let actions: Vec<String> = history["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["action"].as_str().unwrap_or("").to_string())
        .collect();
    for expected in ["created", "regex-cascade", "rollback"] {
        assert!(actions.iter().any(|a| a == expected), "missing {expected} in {actions:?}");
    }

    // Repair is safe on a healthy database and diagnostics stay healthy.
    let (status, repaired) = send(&h, "POST", "/api/admin/profilarr/repair", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{repaired}");
    assert_eq!(repaired["ok"], true);
    let (_, report) = send(&h, "GET", "/api/admin/profilarr/diagnostics", None).await;
    assert_eq!(report["ok"], true, "{report}");
}
