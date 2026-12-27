// Run with scripts/home-clock.sh (isolated test binary only).
use serde_json::json;
use soh_core::{engine, engine_runtime, release_dates};
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Duration,
};
const DAY: &str = "2026-12-24";
fn fixture(physical: Option<&str>, retry: f64) -> rusqlite::Connection {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    soh_core::schema::initialize_full(&c).unwrap();
    engine::initialize(&c).unwrap();
    engine::set_downloads_enabled(&c, true).unwrap();
    let mut m = json!({"title":"Dune: Part Three","year":"2026","kind":"movie","regionalReleaseDates":{"US":{"cinema":"2026-12-18","digital":"2026-12-20","physical":physical},"FR":{"physical":"2026-12-15"}}});
    // With no confirmation the old digital date is deliberately untrusted.
    // A confirmed physical-only response must not vouch for that prediction.
    if physical.is_some() {
        m["regionalReleaseDates"]["US"].as_object_mut().unwrap().remove("digital");
        m["releaseDatesProviderId"] = json!("87");
        m["releaseDatesCheckedAt"] = json!(soh_core::auth::now_secs());
    }
    c.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(87,'movie','tmdb','87','Dune: Part Three',?)",[m.to_string()]).unwrap();
    c.execute_batch("INSERT INTO request(id,owner_id,catalog_id,created_at,variant,edition) VALUES(976,1,87,1,'standard','any');").unwrap();
    c.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated,detached) VALUES(496,976,87,'title',?,'retrying','No match','now',0)",[json!({"_retryAfter":retry,"_retryCount":2}).to_string()]).unwrap();
    c.execute_batch("INSERT INTO job_subscription(request_id,job_id) VALUES(976,496)")
        .unwrap();
    c
}
#[test]
fn existing_retry() {
    let c = fixture(None, 1798129822.19);
    for _ in 0..2 {
        release_dates::reclassify(&c, DAY).unwrap();
    }
    let s: String = c
        .query_row(
            "SELECT state FROM acquisition_job WHERE id=496 AND detached=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(s, "unreleased");
}
#[test]
fn boundary() {
    let c = fixture(Some("2026-12-25"), 0.);
    assert_eq!(
        release_dates::reclassify(&c, DAY).unwrap().demoted,
        vec![496]
    );
    assert_eq!(
        release_dates::reclassify(&c, "2026-12-25")
            .unwrap()
            .promoted,
        vec![496]
    );
    assert!(release_dates::reclassify(&c, "2026-12-25")
        .unwrap()
        .promoted
        .is_empty());
}
fn calls(offset: i64) -> usize {
    let date = soh_core::calendar::add_days(&soh_core::calendar::today_utc(), offset).unwrap();
    let c = fixture(Some(&date), 0.);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    l.set_nonblocking(true).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let spy = std::thread::spawn(move || {
        let mut n = 0;
        while rx.try_recv().is_err() {
            match l.accept() {
                Ok((mut s, _)) => {
                    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let mut b = [0; 4096];
                    let k = s.read(&mut b).unwrap();
                    assert!(b[..k].starts_with(b"GET "));
                    n += 1;
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").unwrap();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("{e}"),
            }
        }
        n
    });
    let config =
        json!({"engine":{"configured":true},"indexer_connector":{"url":url,"api_key":"fixture"}});
    for _ in 0..2 {
        println!("{}", engine_runtime::tick(&c, &config).unwrap());
    }
    tx.send(()).unwrap();
    spy.join().unwrap()
}
#[test]
fn no_early_search() {
    assert_eq!(calls(1), 0);
}
#[test]
fn eligible_control() {
    assert_eq!(calls(0), 1);
}

#[test]
fn metadata_refresh_failure_recovery_and_withdrawal() {
    use soh_core::catalog::{Catalog, CatalogTransport, HttpRequest, HttpResponse, TransportError};
    use soh_core::catalog_store::hydrate_release_dates;
    struct Metadata(u16, serde_json::Value);
    impl CatalogTransport for Metadata {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            assert!(request.url.contains("/movie/87"));
            Ok(HttpResponse {
                status: self.0,
                body: json!({"id":87,"title":"Dune: Part Three","release_date":"2026-12-15",
                    "release_dates":{"results":self.1}})
                .to_string(),
            })
        }
    }
    let c = fixture(None, 0.);
    let refresh = |code, results| {
        let catalog = Catalog::with_transport(
            "fixture".into(),
            std::sync::Arc::new(Metadata(code, results)),
        );
        hydrate_release_dates(&c, 87, &catalog)
    };
    assert!(refresh(503, json!([])).is_err());
    assert_eq!(
        release_dates::reclassify(&c, DAY).unwrap().demoted,
        vec![496]
    );
    let updated = refresh(
        200,
        json!([{"iso_3166_1":"US","release_dates":[
        {"type":5,"release_date":"2026-12-24T00:00:00.000Z"}]}]),
    )
    .unwrap()
    .unwrap();
    assert!(updated["releaseDatesCheckedAt"].is_number());
    assert_eq!(
        release_dates::reclassify(&c, DAY).unwrap().promoted,
        vec![496]
    );
    refresh(200, json!([])).unwrap().unwrap();
    assert_eq!(
        release_dates::reclassify(&c, DAY).unwrap().demoted,
        vec![496]
    );
}

#[test]
fn offsets_and_bad_data_do_not_shift_the_regional_day() {
    use soh_core::movie_availability::regional_dates;
    let dates = regional_dates(&json!([{"iso_3166_1":"US", "release_dates":[
        {"type":4,"note":"PVOD","release_date":"2026-12-01"},
        {"type":4,"note":"not streaming","release_date":"2026-12-02"},
        {"type":5,"release_date":"2026-02-30"},
        {"type":4,"note":"SVOD","release_date":"2026-12-25T00:00:00+14:00"},
        {"type":5,"release_date":"2026-12-26T23:00:00-08:00"}
    ]}]));
    assert_eq!(dates["US"]["digital"], "2026-12-01");
    assert_eq!(dates["US"]["physical"], "2026-12-26");
    let item = json!({"regionalReleaseDates":dates});
    assert_eq!(
        release_dates::home_release(&item, "US"),
        Some(("2026-12-25", "streaming"))
    );
    assert_eq!(release_dates::home_release(&item, "GB"), None);
}

#[test]
fn startup_preserves_remote_client_and_approval_and_idle_polls() {
    let c = fixture(None, 0.);
    c.execute_batch("UPDATE acquisition_job SET state='downloading',client_id='qb:existing',progress=42 WHERE id=496").unwrap();
    engine::recover_worker(&c).unwrap();
    assert!(c.query_row("SELECT state='downloading' AND progress=42 AND client_id='qb:existing' FROM acquisition_job WHERE id=496",[],|r|r.get::<_,bool>(0)).unwrap());
    c.execute_batch("UPDATE acquisition_job SET state='searching',client_id=NULL WHERE id=496")
        .unwrap();
    engine::recover_worker(&c).unwrap();
    let start = std::time::Instant::now();
    let before = c.total_changes();
    for _ in 0..100 {
        assert!(release_dates::reclassify(&c, DAY)
            .unwrap()
            .promoted
            .is_empty());
    }
    assert_eq!(before, c.total_changes());
    println!(
        "100 idle reconciliations: {:?}, zero changed rows",
        start.elapsed()
    );
    c.execute_batch("INSERT INTO request_approval(request_id,state) VALUES(976,'pending')").unwrap();
    c.execute("UPDATE catalog SET metadata=? WHERE id=87", [json!({
        "releaseDatesProviderId":"87", "releaseDatesCheckedAt":soh_core::auth::now_secs(),
        "regionalReleaseDates":{"US":{"dvd":"2020-01-01"}}
    }).to_string()]).unwrap();
    assert!(release_dates::reclassify(&c, DAY)
        .unwrap()
        .promoted
        .is_empty());
    c.execute_batch("UPDATE request_approval SET state='approved' WHERE request_id=976")
        .unwrap();
    assert_eq!(
        release_dates::reclassify(&c, DAY).unwrap().promoted,
        vec![496]
    );
    for expected in [true, false] {
        assert_eq!(
            engine::transition(
                &c,
                496,
                engine::JobChange {
                    state: Some("searching"),
                    ..Default::default()
                }
            )
            .unwrap(),
            expected
        );
    }
}
