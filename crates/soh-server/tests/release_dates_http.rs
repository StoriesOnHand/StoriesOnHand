//! Release-date awareness across acquisition, detail, requests, wanted and
//! the release calendar.

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use serde_json::{Map, Value, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    calendar::{add_days, today_utc},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "release-dates-test-session-secret-0123456789";
const TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    today: String,
    future: String,
    past: String,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "ok").unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    let today = today_utc();
    let future = add_days(&today, 30).unwrap();
    let past = add_days(&today, -30).unwrap();
    db.write(|conn| {
        soh_core::schema::initialize_full(conn).map_err(soh_core::Error::from)?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(TOKEN), now_secs(), now_secs()],
        )?;
        soh_core::schema::seed_owner(
            conn,
            &json!({"username": "owner", "display_name": "Owner", "password_hash": "scrypt:32768:8:1$salt$abcd"}),
        )?;
        let future_catalog = json!({
            "kind": "movie", "title": "Future Film", "year": 2027, "cover": "future.jpg",
            "regionalReleaseDates": {"US": {"cinema": future}}
        });
        let released_catalog = json!({
            "kind": "movie", "title": "Old Film", "year": 2020,
            "regionalReleaseDates": {"US": {"cinema": past}}
        });
        let show = json!({
            "kind": "tv", "title": "Weekly Show",
            "episodes": [
                {"season": 1, "number": 1, "airDate": add_days(&today, -7).unwrap(), "title": "Pilot"},
                {"season": 1, "number": 2, "airDate": add_days(&today, 7).unwrap(), "title": "Next"}
            ]
        });
        let sneaky = json!({
            "kind": "movie", "title": "Sneaky Film",
            "regionalReleaseDates": {"US": {"cinema": future}}
        });
        for (id, kind, title, metadata) in [
            (50, "movie", "Future Film", future_catalog),
            (51, "movie", "Old Film", released_catalog),
            (52, "movie", "Undated Film", json!({"kind": "movie", "title": "Undated Film"})),
            (53, "tv", "Weekly Show", show),
            (55, "movie", "Sneaky Film", sneaky),
        ] {
            conn.execute(
                "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(?,?,'tmdb',?,?,?)",
                rusqlite::params![id, kind, id.to_string(), title, metadata.to_string()],
            )?;
        }
        conn.execute_batch(
            "INSERT INTO request(id,owner_id,catalog_id,created_at,variant,edition) VALUES(60,1,50,strftime('%s','now'),'standard','any'),(61,1,51,strftime('%s','now'),'standard','any');",
        )?;
        conn.execute_batch(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated,detached) VALUES\
             (101,60,50,'title','{}','queued','','now',0),\
             (102,61,51,'title','{}','queued','','now',0),\
             (104,60,55,'title','{}','available','Ready','now',0);\
             INSERT INTO job_subscription(request_id,job_id) VALUES(60,101),(61,102);",
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": "https://stories.example.test",
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path()
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
        today,
        future,
        past,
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

    async fn raw(
        &self,
        method: &str,
        uri: &str,
        body: Body,
        with_cookie: bool,
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test");
        if with_cookie {
            request = request.header(header::COOKIE, self.cookie());
        }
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
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).to_string(),
        )
    }

    async fn request(&self, method: &str, uri: &str, body: Body) -> (StatusCode, Value) {
        let (status, _, text) = self.raw(method, uri, body, true).await;
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, value)
    }
}

#[tokio::test]
async fn detail_shows_release_dates_status_and_unknown_dates() {
    let h = harness();
    let (status, body) = h.request("GET", "/api/catalog/50", Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["release"]["status"]["state"], "unreleased");
    assert_eq!(body["release"]["status"]["date"], json!(h.future));
    assert!(body["release"]["status"]["daysUntil"].as_i64().unwrap() > 0);
    assert!(body["release"]["status"]["summary"].as_str().unwrap().contains("Releases in 30 days"));
    assert_eq!(body["release"]["override"], Value::Null);
    assert_eq!(body["release"]["minimumAvailability"], "announced");
    assert_eq!(body["release"]["dates"][0]["label"], "Theatrical release");
    assert_eq!(body["release"]["dates"][0]["date"], json!(h.future));

    let (status, body) = h.request("GET", "/api/catalog/51", Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["release"]["status"]["state"], "released");
    assert_eq!(body["release"]["status"]["summary"], format!("Released {}", h.past));

    let (status, body) = h.request("GET", "/api/catalog/52", Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["release"]["status"]["state"], "unknown");
    assert_eq!(body["release"]["status"]["summary"], "Release date unknown");
    assert!(body["release"]["status"]["message"].as_str().unwrap().contains("confirmed"));
}

#[tokio::test]
async fn sync_parks_unreleased_jobs_and_audit_reports_available_ones() {
    let h = harness();
    let (status, synced) = h
        .request("POST", "/api/admin/releases/sync", Body::from("{}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    assert_eq!(synced["parked"], 1);
    assert_eq!(synced["promoted"], 0);

    let (status, audit) = h
        .request("GET", "/api/admin/releases/audit", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let report = &audit["audit"];
    assert_eq!(report["today"], json!(h.today));
    assert_eq!(report["availableJobs"], 1);
    assert_eq!(report["availableUnreleased"], 1);
    assert_eq!(report["availableUnreleasedJobs"][0]["jobId"], 104);
    let blocked = report["blockedJobsList"].as_array().unwrap();
    assert!(blocked.iter().any(|row| row["jobId"] == 101 && row["state"] == "unreleased"), "{blocked:?}");
    assert!(blocked.iter().all(|row| row["jobId"] != 104), "available jobs are not in the blocked list");
    assert!(blocked.iter().all(|row| row["jobId"] != 102), "released job not blocked");
    assert!(blocked[0]["release"]["summary"].as_str().unwrap().contains("Releases in 30 days"));
}

#[tokio::test]
async fn requests_and_wanted_show_release_summary() {
    let h = harness();
    let (status, _) = h
        .request("POST", "/api/admin/releases/sync", Body::from("{}"))
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, listed) = h
        .request("GET", "/api/requests?page=1&per_page=50", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let items = listed["items"].as_array().unwrap();
    let future = items
        .iter()
        .find(|row| row["catalogId"] == 50)
        .expect("future request row");
    assert_eq!(future["state"], "unreleased");
    assert_eq!(future["release"]["state"], "unreleased");
    assert!(future["release"]["summary"].as_str().unwrap().contains("Releases in 30 days"));
    let old = items
        .iter()
        .find(|row| row["catalogId"] == 51)
        .expect("released request row");
    assert_eq!(old["release"]["state"], "released");

    let (status, missing) = h
        .request("GET", "/api/wanted/missing?page=1&per_page=50", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{missing}");
    let rows = missing["items"].as_array().unwrap();
    let waiting = rows
        .iter()
        .find(|row| row["jobId"] == 101)
        .expect("parked job in wanted");
    assert_eq!(waiting["state"], "unreleased");
    assert_eq!(waiting["release"]["date"], json!(h.future));
    assert!(waiting["release"]["summary"].as_str().unwrap().contains("Releases in 30 days"));
    assert_eq!(waiting["message"], format!("Not released yet — releases in 30 days ({}).", h.future));
}

#[tokio::test]
async fn calendar_filters_tracked_titles_and_labels_state() {
    let h = harness();
    let end = add_days(&h.today, 42).unwrap();
    let (status, body) = h
        .request(
            "GET",
            &format!(
                "/api/calendar?start={}&end={end}&filter=tracked",
                add_days(&h.today, -1).unwrap()
            ),
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().unwrap();
    let film = items
        .iter()
        .find(|row| row["catalogId"] == 50)
        .expect("requested future film in calendar");
    assert_eq!(film["date"], json!(h.future));
    assert_eq!(film["state"], "requested");
    assert_eq!(film["status"]["state"], "unreleased");
    assert_eq!(film["cover"], "future.jpg");
    assert_eq!(film["requested"], true);
    assert_eq!(film["monitored"], false);
    assert!(items.iter().all(|row| row["catalogId"] != 53), "unrequested show excluded by tracked filter");

    let (status, all) = h
        .request(
            "GET",
            &format!(
                "/api/calendar?start={}&end={end}&filter=all",
                add_days(&h.today, -1).unwrap()
            ),
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{all}");
    let rows = all["items"].as_array().unwrap();
    let show = rows
        .iter()
        .find(|row| row["catalogId"] == 53)
        .expect("unrequested show visible with filter=all");
    assert_eq!(show["state"], "unreleased");
    assert_eq!(show["status"]["state"], "unreleased");

    let (status, requested) = h
        .request(
            "GET",
            &format!(
                "/api/calendar?start={}&end={end}&filter=requested",
                add_days(&h.today, -1).unwrap()
            ),
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(requested["filter"], "requested");

    let (status, _) = h
        .request(
            "GET",
            &format!("/api/calendar?start={}&end={end}&filter=tracked", h.today),
            Body::empty(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn release_override_promotes_and_clear_parks_again() {
    let h = harness();
    let (status, _) = h
        .request("POST", "/api/admin/releases/sync", Body::from("{}"))
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, saved) = h
        .request(
            "POST",
            "/api/admin/catalog/50/release-override",
            Body::from(json!({"window": "cinema", "date": h.past, "note": "Early screening"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["promoted"], 1);
    assert_eq!(saved["override"]["date"], json!(h.past));
    assert_eq!(saved["override"]["note"], "Early screening");

    let (status, detail) = h.request("GET", "/api/catalog/50", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["status"]["state"], "released");
    assert_eq!(detail["release"]["override"]["date"], json!(h.past));

    let (status, audit) = h
        .request("GET", "/api/admin/releases/audit", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(audit["audit"]["availableUnreleased"], 1, "the unrequested future film is still flagged");
    assert_eq!(audit["audit"]["blockedJobs"], 0);

    let (status, cleared) = h
        .request(
            "POST",
            "/api/admin/catalog/50/release-override",
            Body::from("{\"clear\":true}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["override"], Value::Null);
    assert_eq!(cleared["parked"], 1);
    let (status, detail) = h.request("GET", "/api/catalog/50", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["status"]["state"], "unreleased");

    let (status, bad) = h
        .request(
            "POST",
            "/api/admin/catalog/50/release-override",
            Body::from(json!({"window": "dvd"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    let (status, missing) = h
        .request(
            "POST",
            "/api/admin/catalog/999999/release-override",
            Body::from(json!({"date": h.past}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");

    // Changing the minimum availability window is honoured immediately.
    let (status, policy) = h
        .request(
            "POST",
            "/api/admin/movie-window",
            Body::from("{\"window\":\"home\",\"country\":\"US\"}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{policy}");
    let (status, detail) = h.request("GET", "/api/catalog/51", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["minimumAvailability"], "home");
    // Old Film has no digital/physical date, so the home window parks it.
    assert_eq!(detail["release"]["status"]["state"], "unknown");
    let (status, audit) = h
        .request("GET", "/api/admin/releases/audit", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(audit["audit"]["blockedJobsList"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["jobId"] == 102 && row["state"] == "unreleased"));
}
