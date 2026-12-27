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
            "regionalReleaseDates": {"US": {"physical": future}}
        });
        let released_catalog = json!({
            "kind": "movie", "title": "Old Film", "year": 2020,
            "provider":"tmdb", "providerId":"51", "releaseDatesProviderId":"51",
                "releaseDatesCheckedAt":now_secs(), "regionalReleaseDates": {"US": {"streaming": past}}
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
            "regionalReleaseDates": {"US": {"physical": future}}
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
        "data_dir": dir.path(),
        "engine": {"test_library": dir.path()}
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
    assert_eq!(body["release"]["minimumAvailability"], "home");
    assert_eq!(body["release"]["dates"][0]["label"], "Physical release");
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
    assert_eq!(waiting["message"], format!("Waiting for home release — Not released yet ({}). TMDB · US. Monitoring continues.", h.future));
    assert!(waiting["release"]["nextCheck"].is_number());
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
    assert_eq!(film["releaseType"], "physical");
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
async fn dune_retry_is_parked_until_one_concurrent_release_then_restart() {
    use soh_core::{engine, engine_runtime, release_dates};
    use std::sync::{Arc, Barrier};
    let h = harness();
    let path = h._dir.path().join("gather.sqlite3");
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mut meta = json!({"title":"Dune: Part Three","kind":"movie","year":"2026",
        "regionalReleaseDates":{"US":{"cinema":"2026-12-18"},"BR":{"cinema":"2026-12-15"}}});
    conn.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata,release_state,release_date,release_country,release_kind)
        VALUES(87,'movie','tmdb','87','Dune: Part Three',?,'released','2026-12-15','US','announced')",[meta.to_string()]).unwrap();
    conn.execute_batch(r#"UPDATE acquisition_job SET detached=1;
        INSERT INTO request(id,owner_id,catalog_id,created_at,variant,edition) VALUES(976,1,87,1,'standard','any');
        INSERT INTO request_approval(request_id,state) VALUES(976,'approved');
        INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated) VALUES
          (496,976,87,'title','{"_retryAfter":1798129822.1983235,"_retryCount":2,"manual":false}','retrying','No match','now');
        INSERT INTO job_subscription(request_id,job_id) VALUES(976,496);
        INSERT OR REPLACE INTO engine_setting(key,value) VALUES('enabled','true');"#).unwrap();
    release_dates::sync_all(&conn).unwrap();
    assert_eq!(release_dates::reclassify(&conn,"2026-12-24").unwrap().demoted,vec![496]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = json!({"engine":{"configured":true},"indexer_connector":{"url":format!("http://{}",listener.local_addr().unwrap()),"api_key":"fixture"}});
    for _ in 0..2 { engine_runtime::tick(&conn,&config).unwrap(); }
    assert!(conn.query_row("SELECT j.state='unreleased' AND c.release_state='unknown' AND c.release_date IS NULL
        AND json_extract(j.unit,'$._retryAfter') IS NULL AND json_extract(j.unit,'$._retryCount') IS NULL
        AND json_extract(j.unit,'$.manual')=0 AND j.detached=0 AND j.client_id IS NULL
        FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=496",[],|r|r.get::<_,bool>(0)).unwrap());
    let calendar = "/api/calendar?start=2026-12-01&end=2026-12-31&filter=requested";
    let (status, body) = h.request("GET",calendar,Body::empty()).await;
    assert_eq!(status,StatusCode::OK);
    assert!(body["items"].as_array().unwrap().iter().all(|r|r["catalogId"]!=87));
    assert!(body["unknown"].as_array().unwrap().iter().any(|r|r["catalogId"]==87));
    let (_, list) = h.request("GET","/api/requests",Body::empty()).await;
    assert!(list["items"].as_array().unwrap().iter().any(|r| r["catalogId"]==87 && r["state"]=="unreleased"));
    println!("Dune 87/976/496: announced Dec 15, US cinema Dec 18, retrying x2 -> unknown, no calendar date, no retries");
    for day in ["2090-02-10","2090-02-20"] {
        meta["regionalReleaseDates"]["US"]["streaming"] = json!(day);
        conn.execute("UPDATE catalog SET metadata=? WHERE id=87",[meta.to_string()]).unwrap();
        release_dates::refresh_catalog(&conn,87).unwrap();
        engine_runtime::tick(&conn,&config).unwrap();
    }
    assert_eq!(listener.accept().unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
    let (_, changed) = h.request("GET","/api/calendar?start=2090-02-01&end=2090-02-28&filter=requested",Body::empty()).await;
    let events: Vec<_> = changed["items"].as_array().unwrap().iter().filter(|v|v["catalogId"]==87).collect();
    assert_eq!(events.len(),1);
    assert_eq!(events[0]["date"],"2090-02-20");
    assert_eq!(events[0]["releaseType"],"streaming");
    assert_eq!(events[0]["postponedFrom"],"2090-02-10");
    assert!(release_dates::reclassify(&conn,"2090-02-19").unwrap().promoted.is_empty());
    // Reaching a predicted date alone cannot promote the job. Confirm a
    // real provider observation for a date that has actually passed first.
    assert!(release_dates::reclassify(&conn,"2090-02-20").unwrap().promoted.is_empty());
    meta["regionalReleaseDates"]["US"]["streaming"] = json!(h.past);
    meta["provider"] = json!("tmdb");
    meta["providerId"] = json!("87");
    meta["releaseDatesProviderId"] = json!("87");
    meta["releaseDatesCheckedAt"] = json!(soh_core::auth::now_secs());
    conn.execute("UPDATE catalog SET metadata=? WHERE id=87", [meta.to_string()]).unwrap();
    drop(conn);
    let gate = Arc::new(Barrier::new(4));
    let threads: Vec<_> = (0..4).map(|_| {
        let gate = gate.clone(); let path = path.clone();
        std::thread::spawn(move || {
            let db = rusqlite::Connection::open(path).unwrap();
            gate.wait();
            release_dates::reclassify(&db,"2090-02-20").unwrap().promoted
        })
    }).collect();
    let ids: Vec<_> = threads.into_iter().flat_map(|t|t.join().unwrap()).collect();
    assert_eq!(ids,vec![496]);
    let conn = rusqlite::Connection::open(path).unwrap();
    assert!(release_dates::reclassify(&conn,"2090-02-20").unwrap().promoted.is_empty());
    assert_eq!(engine::next_job(&conn,&[]).unwrap().unwrap().id,496);
    println!("0 indexer connections before release; postponed Feb 10 -> Feb 20; four concurrent polls + reopen: one eligible job 496");
    release_dates::reclassify(&conn,"2090-02-19").unwrap();
    assert!(engine::cancel(&conn,496).unwrap());
    assert!(release_dates::reclassify(&conn,"2090-02-20").unwrap().promoted.is_empty());
    assert!(engine::next_job(&conn,&[]).unwrap().is_none());
}

#[tokio::test]
async fn release_override_cannot_bypass_home_gate() {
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
    assert_eq!(saved["promoted"], 0);
    assert_eq!(saved["override"]["date"], json!(h.past));
    assert_eq!(saved["override"]["note"], "Early screening");

    let (status, detail) = h.request("GET", "/api/catalog/50", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["status"]["state"], "unreleased");
    assert_eq!(detail["release"]["override"]["date"], json!(h.past));

    let (status, audit) = h
        .request("GET", "/api/admin/releases/audit", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(audit["audit"]["availableUnreleased"], 1, "the unrequested future film is still flagged");
    assert_eq!(audit["audit"]["blockedJobs"], 1);

    let (status, cleared) = h
        .request(
            "POST",
            "/api/admin/catalog/50/release-override",
            Body::from("{\"clear\":true}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["override"], Value::Null);
    assert_eq!(cleared["parked"], 0);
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
            Body::from("{\"window\":\"home\",\"country\":\"GB\"}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{policy}");
    let (status, detail) = h.request("GET", "/api/catalog/51", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["minimumAvailability"], "home");
    // No confirmed GB date; a US release must not count.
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

#[tokio::test]
async fn cinema_preference_round_trips_but_never_bypasses_home_gate() {
    let h = harness();
    let (status, settings) = h.request("GET", "/api/admin/settings", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["movieWindow"], json!({"window": "home", "country": "US"}));

    // Explicit cinema preference is accepted, stored, and reported back verbatim.
    let (status, saved) = h
        .request(
            "POST",
            "/api/admin/movie-window",
            Body::from(json!({"window": "cinema", "country": "us"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, settings) = h.request("GET", "/api/admin/settings", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["movieWindow"], json!({"window": "cinema", "country": "US"}));

    // A cinema-only title (no physical/streaming date) is never released, even
    // with a cinema preference and a cinema release override in the past.
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    let cinema_only = json!({"kind": "movie", "title": "Cinema Only", "regionalReleaseDates": {"US": {"cinema": h.past}}});
    db.execute(
        "INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(56,'movie','tmdb','56','Cinema Only',?)",
        [cinema_only.to_string()],
    )
    .unwrap();
    let (status, detail) = h.request("GET", "/api/catalog/56", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["minimumAvailability"], "cinema");
    assert_eq!(detail["release"]["status"]["state"], "unknown");

    // The queued job for the future film is still parked behind the home gate.
    let (status, synced) = h.request("POST", "/api/admin/releases/sync", Body::from("{}")).await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    let (status, detail) = h.request("GET", "/api/catalog/50", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["release"]["status"]["state"], "unreleased");
    let job: String = db
        .query_row("SELECT state FROM acquisition_job WHERE id=101", [], |r| r.get(0))
        .unwrap();
    assert_eq!(job, "unreleased");

    // Switching back to home keeps the same safety behaviour and default.
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/movie-window",
            Body::from(json!({"window": "home", "country": "US"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn qa_home_calendar() {
    let h = harness();
    let db = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    for days in [8, 15] {
        let home = add_days(&h.today, days).unwrap();
        let cinema = add_days(&h.today, 1).unwrap();
        let meta = json!({"kind":"movie","title":"Future Film","regionalReleaseDates":{"US":{"cinema":cinema,"physical":home}}});
        db.execute("UPDATE catalog SET metadata=? WHERE id=50", [meta.to_string()]).unwrap();
        let url = format!("/api/calendar?start={}&end={}&filter=tracked", h.today, h.future);
        let (code, body) = h.request("GET", &url, Body::empty()).await;
        assert_eq!(code, StatusCode::OK);
        let dates: Vec<_> = body["items"].as_array().unwrap().iter()
            .filter(|item| item["catalogId"] == 50).map(|item| item["date"].clone()).collect();
        assert_eq!(dates, vec![json!(home)]);
    }
}
#[tokio::test]
async fn hub_uses_real_imports_and_reconciles_deleted_files_after_reload() {
    let h = harness();
    let conn = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    let file = h._dir.path().join("Old Film.mkv");
    std::fs::write(&file, b"isolated video fixture").unwrap();
    conn.execute("UPDATE acquisition_job SET state='available', imported=? WHERE id=102",
        [json!({"root":"test","files":["Old Film.mkv"]}).to_string()]).unwrap();
    for present in [true, false] {
        if !present { std::fs::remove_file(&file).unwrap(); }
        for uri in ["/api/catalog/51", "/api/library", "/api/discover?source=local&kind=movie&page=1", "/api/search?q=Old%20Film&kind=movie"] {
            let (code, body) = h.request("GET", uri, Body::empty()).await;
            assert_eq!(code, StatusCode::OK, "{uri}");
            let card = if uri.starts_with("/api/catalog/") { &body["item"] } else {
                body["items"].as_array().unwrap().iter().find(|row| row["catalogId"] == 51).expect("movie card")
            };
            assert_eq!(card["inLibrary"], present, "{uri}");
            assert_eq!(card["requestedGlobally"], true, "{uri}");
        }
    }
}

#[tokio::test]
async fn hub_blocks_duplicate_and_already_owned_requests_without_disclosing_members() {
    let h = harness();
    let conn = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    let file = h._dir.path().join("Undated Film.mkv");
    std::fs::write(&file, b"isolated video fixture").unwrap();
    let payload = json!({"kind":"movie","refs":["tmdb:movie:52"],"paths":[file]});
    conn.execute("INSERT INTO inventory_item(source,identity,payload) VALUES('manifest','movie:52',?)",[payload.to_string()]).unwrap();
    let (_, film) = h.request("GET", "/api/catalog/52", Body::empty()).await;
    assert_eq!(film["item"]["inLibrary"], true);
    let post = || h.request("POST", "/api/requests", Body::from(json!({"catalogId":52}).to_string()));
    assert_eq!(post().await.0, StatusCode::CONFLICT);
    std::fs::remove_file(file).unwrap();
    let (a, b) = tokio::join!(post(), post());
    assert!(a.0.is_success() || b.0.is_success());
    assert!(a.0 == StatusCode::CONFLICT || b.0 == StatusCode::CONFLICT);
    let count = || conn.query_row("SELECT COUNT(*) FROM request WHERE catalog_id=52", [], |r| r.get::<_,i64>(0)).unwrap();
    assert_eq!(count(), 1);
    conn.execute_batch("UPDATE request SET owner_id=2 WHERE catalog_id=52;").unwrap();
    let (code, error) = post().await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(error.get("requestId").is_none() && error.get("ownerId").is_none());
    assert_eq!(count(), 1);
    let (_, film) = h.request("GET", "/api/catalog/52", Body::empty()).await;
    assert_eq!(film["item"]["requestedGlobally"], true);
    assert!(film["requestId"].is_null());
    conn.execute_batch("INSERT OR REPLACE INTO request_approval(request_id,state) SELECT id,'declined' FROM request WHERE catalog_id=52;").unwrap();
    let (_, film) = h.request("GET", "/api/catalog/52", Body::empty()).await;
    assert_eq!(film["item"]["requestedGlobally"], false);
    assert!(post().await.0.is_success());
}

#[tokio::test]
async fn hub_discover_pages_the_visible_video_catalog_by_local_id() {
    let h = harness();
    let conn = rusqlite::Connection::open(h._dir.path().join("gather.sqlite3")).unwrap();
    for id in 100..114 {
        let item = json!({"title":format!("Cached {id}"), "kind":"movie", "provider":"tmdb",
            "providerId":(id + 1000).to_string(), "ref":format!("tmdb:movie:{}", id + 1000)});
        conn.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(?, 'movie', 'tmdb', ?, ?, ?)",
            rusqlite::params![id,(id+1000).to_string(),item["title"].as_str(),item.to_string()]).unwrap();
    }
    let mut seen = std::collections::HashSet::new();
    for page in [1, 2] {
        let uri = format!("/api/discover?source=local&kind=movie&page={page}&per_page=12");
        let (code, body) = h.request("GET", &uri, Body::empty()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["source"], "local");
        assert_eq!(body["hasMore"], page == 1);
        for card in body["items"].as_array().unwrap() {
            assert_eq!(card["kind"], "movie");
            assert!(seen.insert(card["catalogId"].as_i64().unwrap()));
            assert!(card.get("owner").is_none());
        }
    }
    assert!((100..114).all(|id| seen.contains(&id)));
    assert!(!seen.contains(&53));
}
