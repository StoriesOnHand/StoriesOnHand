//! Native Profilarr HTTP lifecycle tests: every route runs against the
//! packaged TRaSH snapshot and the local database with no Profilarr service.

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

const SECRET: &str = "profilarr-session-secret-0123456789abcdef";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "profilarr-owner-session-token";
const SNAPSHOT: &str = "../../assets/data/trash-guides.json";
const ANIME_PROFILE: &str = "docs/json/radarr/quality-profiles/anime-remux-1080p.json";

struct Harness {
    app: Router,
    codec: SessionCodec,
    snapshot_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let library = dir.path().join("library");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let snapshot_path = dir.path().join("guide-snapshot.json");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(SNAPSHOT),
        &snapshot_path,
    )
    .unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::schema::seed_owner(
            conn,
            &json!({"username": "owner", "display_name": "Owner", "password_hash": "scrypt:32768:8:1$salt$abcd"}),
        )?;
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
        snapshot_path,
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

    fn set_profile_min_score(&self, profile_path: &str, value: i64) {
        let raw = std::fs::read_to_string(&self.snapshot_path).unwrap();
        let mut snapshot: Value = serde_json::from_str(&raw).unwrap();
        snapshot["files"][profile_path]["minFormatScore"] = json!(value);
        std::fs::write(&self.snapshot_path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    }
}

async fn send(h: &Harness, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, h.cookie());
    if body.is_some() || method != "GET" {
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
    let bytes = axum::body::to_bytes(response.into_body(), 8 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn profilarr_admin_http_lifecycle_without_external_service() {
    let h = harness();

    // Status is readable before any import.
    let (status, body) = send(&h, "GET", "/api/admin/profilarr/status", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counts"]["profiles"], 0);

    // Preview computes the full diff without writing anything.
    let (status, preview) = send(&h, "POST", "/api/admin/profilarr/import/preview", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["counts"]["profiles"]["inserted"], 62);
    assert_eq!(preview["counts"]["formats"]["inserted"], 477);
    let (_, listed) = send(&h, "GET", "/api/admin/profilarr/profiles", None).await;
    assert_eq!(listed["profiles"].as_array().unwrap().len(), 0);

    // Apply imports the packaged snapshot once; a second apply is idempotent.
    let (status, applied) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["counts"]["profiles"]["inserted"], 62);
    assert_eq!(applied["counts"]["formats"]["inserted"], 477);
    let (status, again) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["counts"]["profiles"]["inserted"], 0);
    assert_eq!(again["counts"]["profiles"]["unchanged"], 62);
    let (status, preview_again) =
        send(&h, "POST", "/api/admin/profilarr/import/preview", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview_again["counts"]["profiles"]["inserted"], 0);
    assert_eq!(preview_again["counts"]["profiles"]["unchanged"], 62);

    let (status, body) = send(&h, "GET", "/api/admin/profilarr/status", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["counts"]["profiles"], 62);
    assert_eq!(body["counts"]["customFormats"], 477);

    // Regex validation and CRUD.
    let (status, valid) = send(
        &h,
        "POST",
        "/api/admin/profilarr/validate-regex",
        Some(json!({"pattern": "\\bHDR10\\b"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(valid["valid"], true);
    let (status, invalid) = send(
        &h,
        "POST",
        "/api/admin/profilarr/validate-regex",
        Some(json!({"pattern": "(unclosed"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(invalid["valid"], false);
    assert!(invalid["error"].as_str().unwrap().contains("not supported"));
    let (status, created) = send(
        &h,
        "POST",
        "/api/admin/profilarr/regexes",
        Some(json!({"name": "HTTP Test Regex", "pattern": "\\bHTTPTEST\\b"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let regex_id = created["regex"]["id"].as_i64().unwrap();
    let (status, listed) = send(&h, "GET", "/api/admin/profilarr/regexes?q=HTTP%20Test", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["regexes"].as_array().unwrap().iter().any(|r| r["id"] == json!(regex_id)));
    let (status, updated) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/regexes/{regex_id}"),
        Some(json!({"pattern": "\\bHTTPTEST2\\b"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["regex"]["pattern"], "\\bHTTPTEST2\\b");
    let (status, deleted) =
        send(&h, "DELETE", &format!("/api/admin/profilarr/regexes/{regex_id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["ok"], true);
    let (status, missing) =
        send(&h, "DELETE", &format!("/api/admin/profilarr/regexes/{regex_id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing["message"], "Regular expression not found.");

    // Formats: list, detail, create, update, test, delete.
    let (status, formats) = send(&h, "GET", "/api/admin/profilarr/formats?q=HDR&limit=5", None).await;
    assert_eq!(status, StatusCode::OK);
    let imported_format = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "HDR")
        .expect("HDR format imported")
        .clone();
    let imported_id = imported_format["id"].as_i64().unwrap();
    let (status, detail) =
        send(&h, "GET", &format!("/api/admin/profilarr/formats/{imported_id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["format"]["name"], "HDR");
    let rule = json!({
        "implementation": "ReleaseTitleSpecification",
        "negate": false,
        "required": false,
        "fields": {"value": "\\bLOCALTEST\\b"}
    });
    let (status, created_format) = send(
        &h,
        "POST",
        "/api/admin/profilarr/formats",
        Some(json!({
            "name": "HTTP Local Format",
            "application": "radarr",
            "specifications": [rule]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let format_id = created_format["format"]["id"].as_i64().unwrap();
    let (status, updated_format) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/formats/{format_id}"),
        Some(json!({
            "name": "HTTP Local Format Edited",
            "application": "radarr",
            "specifications": [rule]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated_format["format"]["name"], "HTTP Local Format Edited");
    let (status, tested) = send(
        &h,
        "POST",
        "/api/admin/profilarr/formats/test",
        Some(json!({"formatId": format_id, "release": "Movie.2024.1080p.LOCALTEST-GRP"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tested["matched"], true);
    let (status, not_matched) = send(
        &h,
        "POST",
        "/api/admin/profilarr/formats/test",
        Some(json!({"formatId": format_id, "release": "Movie.2024.1080p.OTHER-GRP"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(not_matched["matched"], false);
    let (status, bad_test) = send(
        &h,
        "POST",
        "/api/admin/profilarr/formats/test",
        Some(json!({"formatId": format_id, "release": ""})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_test["message"], "Enter a release name of 1–400 characters.");
    let (status, deleted) =
        send(&h, "DELETE", &format!("/api/admin/profilarr/formats/{format_id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["ok"], true);

    // Profiles: list, detail, create, update, delete.
    let (status, profiles) = send(&h, "GET", "/api/admin/profilarr/profiles", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 62);
    let (status, radarr_only) =
        send(&h, "GET", "/api/admin/profilarr/profiles?application=radarr", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(radarr_only["profiles"].as_array().unwrap().len(), 39);
    let anime = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "[Anime] Remux-1080p" && p["application"] == "radarr")
        .expect("anime radarr profile imported")
        .clone();
    let anime_id = anime["id"].as_i64().unwrap();
    let (status, detail) =
        send(&h, "GET", &format!("/api/admin/profilarr/profiles/{anime_id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["profile"]["name"], "[Anime] Remux-1080p");
    assert!(detail["profile"]["formats"].as_array().unwrap().len() > 20);
    let (status, created_profile) = send(
        &h,
        "POST",
        "/api/admin/profilarr/profiles",
        Some(json!({"name": "HTTP Local Profile", "application": "radarr"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let local_id = created_profile["profile"]["id"].as_i64().unwrap();
    let (status, updated_profile) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/profiles/{local_id}"),
        Some(json!({"name": "HTTP Local Profile Edited", "minFormatScore": 42})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated_profile["profile"]["name"], "HTTP Local Profile Edited");
    assert_eq!(updated_profile["profile"]["minFormatScore"], 42);
    let (status, deleted_profile) =
        send(&h, "DELETE", &format!("/api/admin/profilarr/profiles/{local_id}"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted_profile["ok"], true);
    let (status, missing_profile) =
        send(&h, "GET", &format!("/api/admin/profilarr/profiles/{local_id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_profile["message"], "Quality profile not found.");

    // Recent releases returns the stored release list shape (empty here).
    let (status, releases) = send(&h, "GET", "/api/admin/profilarr/releases", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(releases["releases"].is_array());

    // Pending changes: local edit + upstream delta -> propose -> apply.
    let (status, edited) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/profiles/{anime_id}"),
        Some(json!({"minFormatScore": 999})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited["profile"]["minFormatScore"], 999);
    h.set_profile_min_score(ANIME_PROFILE, 150);
    let (status, proposed) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(proposed["counts"]["profiles"]["proposed"], 1);
    let (status, changes) =
        send(&h, "GET", "/api/admin/profilarr/changes?status=pending", None).await;
    assert_eq!(status, StatusCode::OK);
    let change = changes["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["entityType"] == "profile" && c["entityName"] == "[Anime] Remux-1080p")
        .expect("pending profile change")
        .clone();
    let change_id = change["id"].as_i64().unwrap();
    let (status, applied_change) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/changes/{change_id}/apply"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(applied_change["ok"], true);
    let (_, after_apply) =
        send(&h, "GET", &format!("/api/admin/profilarr/profiles/{anime_id}"), None).await;
    assert_eq!(after_apply["profile"]["minFormatScore"], 150);
    // Resolving the same change again is refused.
    let (status, resolved) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/changes/{change_id}/apply"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(resolved["message"], "This change was already resolved.");

    // Another pending change is dismissed and leaves the local edit intact.
    let (status, edited_again) = send(
        &h,
        "PUT",
        &format!("/api/admin/profilarr/profiles/{anime_id}"),
        Some(json!({"minFormatScore": 333})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited_again["profile"]["minFormatScore"], 333);
    h.set_profile_min_score(ANIME_PROFILE, 200);
    let (status, proposed_again) =
        send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(proposed_again["counts"]["profiles"]["proposed"], 1);
    let (_, changes) = send(&h, "GET", "/api/admin/profilarr/changes?status=pending", None).await;
    let change_id = changes["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["entityType"] == "profile" && c["entityName"] == "[Anime] Remux-1080p")
        .expect("pending profile change")
        ["id"]
        .as_i64()
        .unwrap();
    let (status, dismissed) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/changes/{change_id}/dismiss"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dismissed["ok"], true);
    let (_, after_dismiss) =
        send(&h, "GET", &format!("/api/admin/profilarr/profiles/{anime_id}"), None).await;
    assert_eq!(after_dismiss["profile"]["minFormatScore"], 333);
    let (_, pending) = send(&h, "GET", "/api/admin/profilarr/changes?status=pending", None).await;
    assert!(pending["changes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn profilarr_http_simulate_scores_anime_and_surfaces_real_errors() {
    let h = harness();
    let (status, applied) = send(&h, "POST", "/api/admin/profilarr/import", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let (_, profiles) = send(&h, "GET", "/api/admin/profilarr/profiles", None).await;
    let profiles = profiles["profiles"].as_array().unwrap().clone();
    let anime = profiles
        .iter()
        .find(|p| p["name"] == "[Anime] Remux-1080p" && p["application"] == "radarr")
        .unwrap();
    let anime_id = anime["id"].as_i64().unwrap();
    let hd = profiles
        .iter()
        .find(|p| p["name"] == "HD Bluray + WEB" && p["application"] == "radarr")
        .unwrap();
    let hd_id = hd["id"].as_i64().unwrap();

    // Reported HD reproduction.
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({"profileId": hd_id, "release": "Movie.2024.1080p.BluRay.x264-GRP", "sizeGB": 8.0})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["quality"], "Bluray-1080p");
    assert_eq!(body["qualityAllowed"], true);

    // Reported Anime reproduction now returns a scoring result.
    let (status, body) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({"profileId": anime_id, "release": "Movie.2024.1080p.BluRay.x264-GRP", "sizeGB": 8.0})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["quality"], "Bluray-1080p");
    assert!(body["customFormatScore"].is_i64());
    assert!(body["formats"].as_array().unwrap().len() > 1);
    let (status, wrong) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({"profileId": anime_id, "release": "Show.S01E01.Unknown-GRP", "sizeGB": 8.0})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(wrong["quality"], "Unknown");
    assert_eq!(wrong["eligible"], false);

    // Profiles/{id}/test accepts the same body and surfaces real errors.
    let (status, tested) = send(
        &h,
        "POST",
        &format!("/api/admin/profilarr/profiles/{anime_id}/test"),
        Some(json!({"release": "Movie.2024.1080p.BluRay.x264-GRP", "sizeGB": 8.0})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tested["quality"], "Bluray-1080p");

    // Real validation errors are surfaced instead of the old generic message.
    let (status, missing_release) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({"profileId": anime_id, "release": ""})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_release["message"],
        "Enter a release name or choose a release from the library."
    );
    let (status, missing_profile) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({"profileId": 999999, "release": "Movie.2024.1080p.BluRay.x264-GRP"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing_profile["message"], "Quality profile not found.");
    let (status, unconfirmed) = send(
        &h,
        "POST",
        "/api/admin/profilarr/simulate",
        Some(json!({
            "profileId": anime_id,
            "release": "Movie.2024.1080p.BluRay.x264-GRP",
            "language": "not-a-language"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        unconfirmed["message"],
        "Language tags required by this guide profile are not confirmed."
    );
}
