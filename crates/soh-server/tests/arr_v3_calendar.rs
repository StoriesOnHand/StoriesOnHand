//! Regression tests for the upstream `/api/v3/calendar` compatibility route and
//! the field-coverage fixes it ships with: `nextAiring` on `/api/v3/series`
//! items and `seasonNumberRaw`/`seriesTitle` on `/api/v3/episode` items.
//!
//! These close the three upstream-compatibility gaps found by the G7
//! authenticated HTTP pair run: the calendar route was missing entirely and
//! those three fields were absent from their items.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use soh_core::config::Config;
use soh_core::Db;
use soh_server::app::{AppState, router};
use tower::ServiceExt;

const SECRET: &str = "v3-calendar-test-session-secret-012345678";
const PUBLIC_URL: &str = "https://stories.example.test";
const WINDOW_START: &str = "2026-12-01";
const WINDOW_END: &str = "2027-01-31";

struct Harness {
    app: Router,
    token: String,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    harness_with_air_dates("2026-12-27", "2027-01-03")
}

fn harness_with_air_dates(first: &str, second: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let root = dir.path().join("library");
    let downloads = dir.path().join("downloads");
    for path in [&assets, &root, &downloads] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(assets.join("index.html"), "<!doctype html>").unwrap();
    let db_path = dir.path().join("gather.sqlite3");
    let db = Db::open(&db_path).unwrap();
    let token = db
        .write(|conn| {
            soh_core::schema::initialize_full(conn)?;
            conn.execute(
                "INSERT INTO gather_user(id,username,display_name,is_admin,can_request) VALUES(1,'owner','Owner',1,1)",
                [],
            )?;
            soh_core::engine::initialize(conn).map_err(soh_core::Error::Invalid)?;
            soh_core::monitor::ensure(conn).map_err(soh_core::Error::Invalid)?;
            // Calendar queries use a fixed window; nextAiring uses the UTC clock.
            conn.execute(
                "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(22,'tv','tvdb','3001','Example Show',?)",
                [json!({
                    "kind": "tv",
                    "title": "Example Show",
                    "tvdbId": 3001,
                    "year": 2026,
                    "firstAirDate": "2026-12-20",
                    "episodes": [
                        {"season": 1, "number": 1, "airDate": first, "title": "Winter Premiere"},
                        {"season": 1, "number": 2, "airDate": second, "title": "Second Episode"}
                    ]
                })
                .to_string()],
            )?;
            conn.execute(
                "INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(22,1,22,'2026-12-25')",
                [],
            )?;
            conn.execute(
                "INSERT INTO episode_numbering(catalog_id,season,episode,payload) VALUES(22,1,1,?)",
                [json!({"canonicalId": 101, "season": 1, "episode": 1, "absolute": 1}).to_string()],
            )?;
            conn.execute(
                "INSERT INTO episode_numbering(catalog_id,season,episode,payload) VALUES(22,1,2,?)",
                [json!({"canonicalId": 102, "season": 1, "episode": 2, "absolute": 2}).to_string()],
            )?;
            // Monitored movie (20) and unmonitored movie (21), both in window.
            for (catalog, title, policy) in [
                (20, "Example Film", "all"),
                (21, "Unmonitored Missing Film", "none"),
            ] {
                conn.execute(
                    "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(?, 'movie','tmdb',?, ?, ?)",
                    rusqlite::params![
                        catalog,
                        catalog.to_string(),
                        title,
                        json!({
                            "kind": "movie",
                            "title": title,
                            "tmdbId": catalog,
                            "year": 2026,
                            "releaseDate": format!("2026-12-1{}T00:00:00Z", if catalog == 20 { 8 } else { 9 })
                        })
                        .to_string()
                    ],
                )?;
                conn.execute(
                    "INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(?,1,?,'2026-12-25')",
                    rusqlite::params![catalog + 0, catalog],
                )?;
                conn.execute(
                    "INSERT INTO title_monitor(catalog_id,policy,monitor_new) VALUES(?,?,'ask')",
                    rusqlite::params![catalog, policy],
                )?;
            }
            soh_core::api_keys::ensure(conn).map_err(soh_core::Error::Invalid)?;
            let created = soh_core::api_keys::create(conn, 1, &json!({"name": "Sonarr", "scope": "read"}))
                .map_err(soh_core::Error::Invalid)?;
            Ok(created["token"].as_str().unwrap().to_string())
        })
        .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {
            "library_root": root,
            "existing_root": root,
            "downloads_root": downloads,
            "import_mode": "shared-library",
            "library_write_roots": [root]
        }
    }))
    .unwrap();
    let state = AppState::new(config, db, assets);
    let app = router(state);
    Harness { app, token, _dir: dir }
}

async fn get(h: &Harness, uri: &str) -> (StatusCode, Value) {
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .header(header::HOST, "stories.example.test")
                .header("x-api-key", &h.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)})))
}

fn calendar_uri(params: &str) -> String {
    format!("/api/v3/calendar?start={WINDOW_START}&end={WINDOW_END}{params}")
}

#[tokio::test]
async fn calendar_requires_api_key() {
    let h = harness();
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(calendar_uri(""))
                .header(header::HOST, "stories.example.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn calendar_rejects_bad_dates() {
    let h = harness();
    let (status, _) = get(&h, "/api/v3/calendar?start=not-a-date&end=2027-01-31").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn calendar_scopes_keep_movie_and_episode_clients_separate() {
    let h = harness();
    for (query, count, key) in [
        ("&type=sonarr", 2, "seriesId"),
        ("&type=sonarr&includeSeries=true", 2, "seriesId"),
        ("&type=sonarr&unmonitored=true", 2, "seriesId"),
        ("&type=radarr", 1, "tmdbId"),
        ("&type=radarr&unmonitored=true", 2, "tmdbId"),
    ] {
        let (status, body) = get(&h, &calendar_uri(query)).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), count, "{query}");
        assert!(rows.iter().all(|row| row.get(key).is_some()));
    }
}

#[tokio::test]
async fn calendar_returns_episodes_and_monitored_movies() {
    let h = harness();
    let (status, body) = get(&h, &calendar_uri("")).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("calendar returns an array");
    let episodes: Vec<&Value> = items.iter().filter(|item| item.get("seriesId").is_some()).collect();
    let movies: Vec<&Value> = items
        .iter()
        .filter(|item| item.get("calendarReleaseType").is_some())
        .collect();
    assert_eq!(episodes.len(), 2, "both episodes in window: {body}");
    assert_eq!(movies.len(), 1, "only the monitored movie without unmonitored: {body}");
    let first = episodes[0];
    assert_eq!(first["seriesTitle"], "Example Show");
    assert_eq!(first["seasonNumberRaw"], first["seasonNumber"]);
    assert!(first.get("title").is_some());
    assert!(first.get("airDate").is_some());
    assert!(first.get("airDateUtc").is_some());
    assert!(first.get("series").is_some(), "default embed matches the reference shape");
    assert_eq!(first["series"]["title"], "Example Show");
    let movie = movies[0];
    assert_eq!(movie["id"], 20, "monitored movie only");
}

#[tokio::test]
async fn calendar_unmonitored_adds_the_unmonitored_movie() {
    let h = harness();
    let (status, body) = get(&h, &calendar_uri("&unmonitored=true")).await;
    assert_eq!(status, StatusCode::OK);
    let movies: Vec<&Value> = body
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item.get("calendarReleaseType").is_some())
        .collect();
    assert_eq!(movies.len(), 2, "unmonitored adds the second movie: {body}");
}

#[tokio::test]
async fn calendar_include_series_embeds_the_full_series() {
    let h = harness();
    let (status, body) = get(&h, &calendar_uri("&includeSeries=true")).await;
    assert_eq!(status, StatusCode::OK);
    let episodes: Vec<&Value> = body
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item.get("seriesId").is_some())
        .collect();
    let embedded = &episodes[0]["series"];
    assert_eq!(embedded["title"], "Example Show");
    assert!(embedded.get("seasons").is_some(), "full series object, not just the summary");
    assert!(embedded.get("statistics").is_some());
}

#[tokio::test]
async fn series_reports_next_airing() {
    use soh_core::calendar::{add_days, today_utc};
    let today = today_utc();
    let past = add_days(&today, -7).unwrap();
    // A two-day margin keeps the fixture valid across midnight during the test.
    let soon = add_days(&today, 2).unwrap();
    let later = add_days(&today, 9).unwrap();
    for (first, second, expected) in [
        (later.as_str(), soon.as_str(), soon.as_str()),
        (today.as_str(), later.as_str(), later.as_str()),
        (past.as_str(), today.as_str(), ""),
    ] {
        let h = harness_with_air_dates(first, second);
        let (status, body) = get(&h, "/api/v3/series").await;
        assert_eq!(status, StatusCode::OK);
        let items = body.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["nextAiring"], expected, "earliest future episode air date: {body}");
    }
}

#[tokio::test]
async fn episodes_carry_season_number_raw_and_series_title() {
    let h = harness();
    let (status, body) = get(&h, "/api/v3/episode?seriesId=22").await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().unwrap();
    assert_eq!(items.len(), 2, "episode numbering seeded: {body}");
    for item in items {
        assert_eq!(item["seriesTitle"], "Example Show");
        assert_eq!(item["seasonNumberRaw"], 1);
    }
}
