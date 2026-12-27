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
    calendar_install(first, second, false)
}

fn calendar_install(first: &str, second: &str, demo: bool) -> Harness {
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
                        {"season": 1, "number": 1, "airDate": first, "airDateUtc": format!("{first}T02:00:00Z"), "title": "Winter Premiere"},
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
        "public_url_aliases": ["https://alias.example.test"],
        "demo": demo,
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
async fn calendar_clients_choose_their_family_by_base_url_without_a_type_parameter() {
    let h = harness();
    for (client, query, count) in [
        ("sonarr", "", 2),
        ("sonarr", "&includeSeries=true", 2),
        ("sonarr", "&unmonitored=true", 2),
        ("radarr", "", 1),
        ("radarr", "&unmonitored=true", 2),
    ] {
        let uri = format!("/{client}{}", calendar_uri(query));
        let (status, body) = get(&h, &uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), count, "{uri}");
        for row in rows {
            assert_eq!(row.get("seriesId").is_some(), client == "sonarr", "{uri}");
            assert_eq!(
                row.get("calendarReleaseType").is_some(),
                client == "radarr",
                "{uri}"
            );
        }
        let scoped = calendar_uri(&format!("{query}&type={client}"));
        assert_eq!(get(&h, &scoped).await, (status, body), "{uri}");
    }
    // The same key and query on the unprefixed host still select a mixed feed.
    let (_, mixed) = get(&h, &calendar_uri("")).await;
    assert_eq!(mixed.as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn client_bases_keep_discovery_keyed_and_do_not_mount_the_whole_app() {
    let h = harness();
    for (client, resource, other) in [("sonarr", "series", "movie"), ("radarr", "movie", "series")]
    {
        let base = format!("/{client}/api/v3");
        for endpoint in [
            "system/status",
            "qualityprofile",
            "rootfolder",
            "languageprofile",
            "health",
            "tag",
            resource,
            "calendar",
        ] {
            let uri = format!("{base}/{endpoint}");
            let request = |path: String| {
                Request::builder()
                    .uri(path)
                    .header(header::HOST, "alias.example.test")
                    .body(Body::empty())
                    .unwrap()
            };
            for path in [uri.clone(), format!("{uri}?apikey=invalid")] {
                let response = h.app.clone().oneshot(request(path)).await.unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
                assert!(!response.headers().contains_key(header::LOCATION));
            }
            let keyed = request(format!("{uri}?apikey={}", h.token));
            let response = h.app.clone().oneshot(keyed).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(get(&h, &uri).await.0, StatusCode::OK, "{uri}");
        }
        for uri in [
            format!("{base}/{other}"),
            format!("{base}/history"),
            format!("/{client}/api/session"),
            format!("/{client}/api/admin/api-keys"),
        ] {
            let (status, body) = get(&h, &uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
            assert!(body.get("message").is_some(), "{uri}");
        }
        for ty in [other, "unknown"] {
            let uri = format!("{base}/calendar?type={ty}");
            assert_eq!(get(&h, &uri).await.0, StatusCode::BAD_REQUEST, "{uri}");
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/calendar"))
            .header(header::HOST, "stories.example.test")
            .header("x-api-key", &h.token)
            .body(Body::empty())
            .unwrap();
        let response = h.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn client_discovery_and_calendar_use_the_same_key_check_once_per_request() {
    let h = harness();
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE key_uses(id INTEGER);
         CREATE TRIGGER record_key_use AFTER UPDATE OF last_used ON api_key
         BEGIN INSERT INTO key_uses VALUES(NEW.id); END;",
    )
    .unwrap();
    for path in ["/sonarr/api/v3/system/status", "/radarr/api/v3/calendar"] {
        assert_eq!(get(&h, path).await.0, StatusCode::OK);
    }
    let uses: i64 = db
        .query_row("SELECT COUNT(*) FROM key_uses", [], |row| row.get(0))
        .unwrap();
    assert_eq!(uses, 2);
    db.execute("UPDATE api_key SET revoked=1", []).unwrap();
    for path in ["/sonarr/api/v3/calendar", "/radarr/api/v3/system/status"] {
        assert_eq!(get(&h, path).await.0, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn browser_local_and_demo_sessions_do_not_replace_a_calendar_key() {
    use axum::extract::ConnectInfo;
    use soh_core::auth::{now_secs, owner_token_hash};
    use soh_core::session::{COOKIE_NAME, SessionCodec};
    use std::net::SocketAddr;

    let h = harness();
    let browser = "calendar-test-browser";
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO owner_session VALUES(?,?,?)",
        rusqlite::params![owner_token_hash(browser), now_secs(), now_secs()],
    )
    .unwrap();
    let session = json!({"user_id": 1, "owner_session": browser});
    let signed =
        SessionCodec::new(SECRET).encode(session.as_object().unwrap(), soh_server::app::now_unix());
    let cipher =
        soh_core::crypto::StoreCipher::new(SECRET, soh_core::crypto::Store::InstanceSettings);
    std::fs::write(
        h._dir.path().join("instance.enc"),
        cipher.encrypt_json(&json!({"localAddressAuth": true})),
    )
    .unwrap();
    let demo = calendar_install("2026-12-27", "2027-01-03", true);
    for mode in ["browser", "local", "demo"] {
        let app = if mode == "demo" { &demo.app } else { &h.app };
        let request = |uri: &str| {
            let builder = Request::builder()
                .uri(uri)
                .header(header::HOST, "stories.example.test");
            let builder = match mode {
                "browser" => builder.header(header::COOKIE, format!("{COOKIE_NAME}={signed}")),
                "local" => builder.extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234)))),
                _ => builder,
            };
            builder.body(Body::empty()).unwrap()
        };
        let response = app.clone().oneshot(request("/api/session")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{mode}");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["user"].is_object(), "no user for {mode}");
        for path in [
            "/api/v3/calendar",
            "/api/v3/queue",
            "/sonarr/api/v3/system/status",
            "/radarr/api/v3/calendar",
        ] {
            let response = app.clone().oneshot(request(path)).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{mode} {path}");
        }
    }
    assert_eq!(
        get(&demo, "/sonarr/api/v3/calendar").await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn client_bases_follow_instance_mount_and_host_policy_without_redirects() {
    let h = harness();
    let cipher =
        soh_core::crypto::StoreCipher::new(SECRET, soh_core::crypto::Store::InstanceSettings);
    std::fs::write(
        h._dir.path().join("instance.enc"),
        cipher.encrypt_json(&json!({"urlBase": "/soh"})),
    )
    .unwrap();
    for (client, expected) in [("sonarr", 2), ("radarr", 1)] {
        let path = format!("/{client}{}", calendar_uri(""));
        for (prefix, host, status) in [
            ("", "stories.example.test", StatusCode::NOT_FOUND),
            ("/soh", "untrusted.example.test", StatusCode::BAD_REQUEST),
            ("/soh", "alias.example.test", StatusCode::OK),
        ] {
            let req = Request::builder()
                .uri(format!("{prefix}{path}&apikey={}", h.token))
                .header(header::HOST, host)
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap();
            let response = h.app.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), status, "{prefix}{path}: {host}");
            assert!(!response.headers().contains_key(header::LOCATION));
            if status == StatusCode::OK {
                let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                    .await
                    .unwrap();
                let rows: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(rows.len(), expected);
            }
        }
    }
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
async fn episode_details_match_the_calendar_instead_of_reusing_series_dates() {
    let h = harness();
    let (status, calendar) = get(&h, &format!("/sonarr{}", calendar_uri(""))).await;
    assert_eq!(status, StatusCode::OK);
    let events = calendar.as_array().unwrap();
    assert_eq!(events.len(), 2);
    for base in ["", "/sonarr"] {
        let (status, body) = get(
            &h,
            &format!("{base}/api/v3/episode?seriesId=22&seasonNumber=1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (number, title, day, utc) in [
            (1, "Winter Premiere", "2026-12-27", "2026-12-27T02:00:00Z"),
            (2, "Second Episode", "2027-01-03", ""),
        ] {
            let row = rows
                .iter()
                .find(|item| item["episodeNumber"] == number)
                .unwrap();
            let event = events.iter().find(|item| item["id"] == row["id"]).unwrap();
            assert_eq!(row["title"], title);
            assert_eq!(row["airDate"], day);
            assert_eq!(row["airDateUtc"], utc);
            for field in [
                "seriesId",
                "seasonNumber",
                "episodeNumber",
                "title",
                "airDate",
                "airDateUtc",
                "monitored",
            ] {
                assert_eq!(row[field], event[field], "{base} episode {number}: {field}");
            }
        }
    }
}

#[tokio::test]
async fn missing_episode_metadata_never_borrows_another_season_or_the_series_premiere() {
    let h = harness();
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO episode_numbering(catalog_id,season,episode,payload) VALUES(22,2,1,'{}')",
        [],
    )
    .unwrap();
    let (status, body) = get(&h, "/sonarr/api/v3/episode?seriesId=22&seasonNumber=2").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["airDate"], "");
    assert_eq!(body[0]["airDateUtc"], "");
    assert_eq!(body[0]["title"], "S02E01");
    let (status, calendar) = get(&h, &calendar_uri("&type=tv&unmonitored=true")).await;
    assert_eq!(status, StatusCode::OK);
    let events = calendar.as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event["seasonNumber"] == 1));
}

#[tokio::test]
async fn sparse_episode_metadata_joins_on_number_without_creating_unrequested_rows() {
    let h = harness();
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    db.execute(
        "UPDATE catalog SET metadata=json_set(metadata,'$.episodes',json(?)) WHERE id=22",
        [json!([
            {"season": 1, "number": 1, "title": "First title"},
            {"season": 1, "number": 1, "title": "Later title", "airDate": "2026-12-28"},
            {"season": 1, "number": 1, "airDateUtc": "2026-12-28T11:30:00Z"},
            {"season": 1, "number": 9, "title": "Unnumbered", "airDate": "2026-12-30"},
            {"season": 1, "title": "Incomplete row", "airDate": "2026-12-29"}
        ])
        .to_string()],
    )
    .unwrap();
    for (path, count) in [
        (calendar_uri("&type=tv"), 1),
        ("/api/v3/episode?seriesId=22".to_owned(), 2),
    ] {
        let (status, body) = get(&h, &path).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), count);
        assert!(rows.iter().all(|row| row["episodeNumber"] != 9));
        let row = rows.iter().find(|row| row["episodeNumber"] == 1).unwrap();
        assert_eq!(row["title"], "First title");
        assert_eq!(row["airDate"], "2026-12-28");
        assert_eq!(row["airDateUtc"], "2026-12-28T11:30:00Z");
    }
}

#[tokio::test]
async fn provider_episode_names_survive_blank_fields_and_later_date_enrichment() {
    let h = harness();
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    db.execute(
        "UPDATE catalog SET metadata=json_set(metadata,'$.episodes',json(?)) WHERE id=22",
        [json!([
            {"season": 1, "number": 1, "name": "Season opener", "airDate": "2026-12-27"},
            {"season": 1, "number": 2, "title": "  ", "name": "", "airDate": "", "airDateUtc": " "},
            {"season": 1, "number": 2, "title": "Return", "name": "Other", "airDate": "2026-12-28",
             "airDateUtc": "2026-12-28T11:30:00Z"}
        ])
        .to_string()],
    )
    .unwrap();
    for path in [
        "/sonarr/api/v3/episode?seriesId=22".to_owned(),
        calendar_uri("&type=tv"),
    ] {
        let (status, body) = get(&h, &path).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows.iter().find(|row| row["episodeNumber"] == 1).unwrap();
        assert_eq!(first["title"], "Season opener");
        assert_eq!(first["airDate"], "2026-12-27");
        assert_eq!(first["airDateUtc"], "");
        let next = rows.iter().find(|row| row["episodeNumber"] == 2).unwrap();
        assert_eq!(next["title"], "Return");
        assert_eq!(next["airDate"], "2026-12-28");
        assert_eq!(next["airDateUtc"], "2026-12-28T11:30:00Z");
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
