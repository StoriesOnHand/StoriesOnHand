//! A movie can remain monitored without being eligible to search or grab.
use rusqlite::Connection;
use serde_json::{Value, json};
use soh_core::{auth::now_secs, calendar, engine, movie_availability, release_dates, schema};

fn movie() -> Value {
    json!({"provider":"tmdb", "providerId":"12345", "kind":"movie", "title":"Fixture Movie",
        "releaseDatesProviderId":"12345", "releaseDatesCheckedAt":now_secs(),
        "regionalReleaseDates":{"US":{"physical":"2020-02-15"}}})
}

fn seeded(metadata: &Value) -> Connection {
    let c = Connection::open_in_memory().unwrap();
    schema::initialize_full(&c).unwrap();
    engine::initialize(&c).unwrap();
    c.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(1,'movie','tmdb','12345','Fixture Movie',?)", [metadata.to_string()]).unwrap();
    c.execute_batch("INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(5,1,1,0);
        INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,updated) VALUES(9,5,1,'title','{}','retrying','0');
        INSERT INTO job_subscription(request_id,job_id) VALUES(5,9);").unwrap();
    c
}

fn state(c: &Connection) -> String {
    c.query_row("SELECT state FROM acquisition_job WHERE id=9", [], |r| r.get(0)).unwrap()
}

#[test]
fn stale_or_wrong_film_evidence_never_revives_a_job() {
    for (name, field, value) in [
        ("stale", "releaseDatesCheckedAt", json!(now_secs() - 90_000.0)),
        ("failed", "releaseDatesRefreshFailed", json!(true)),
        ("future clock", "releaseDatesCheckedAt", json!(now_secs() + 3600.0)),
        ("missing stamp", "releaseDatesCheckedAt", Value::Null),
        ("other film", "releaseDatesProviderId", json!("99999")),
        ("unbound", "releaseDatesProviderId", Value::Null),
    ] {
        let mut m = movie();
        m[field] = value;
        let c = seeded(&m);
        engine::recover_worker(&c).unwrap();
        assert_eq!(state(&c), "unreleased", "{name}");
        let status = release_dates::row_release(&c, 1, "movie", "title", &calendar::today_utc()).unwrap();
        assert!(status["message"].as_str().unwrap().contains("Waiting for home release"), "{name}: {status}");
        assert_eq!(status["released"], false);
        assert!(status["nextCheck"].is_number());
        assert_eq!(c.query_row("SELECT count(*) FROM job_subscription WHERE job_id=9", [], |r| r.get::<_,i64>(0)).unwrap(), 1);
    }
}

#[test]
fn trusted_catalog_identity_completes_redundant_fields_but_not_conflicts() {
    let mut m = movie();
    let fields = m.as_object_mut().unwrap();
    fields.remove("provider");
    fields.remove("providerId");
    let c = seeded(&m);
    assert!(release_dates::eligible_now(&c, 9).unwrap());
    assert_eq!(release_dates::row_release(&c, 1, "movie", "title", &calendar::today_utc()).unwrap()["released"], true);
    for (key, value) in [("provider", json!("other")), ("providerId", json!(99999)),
        ("ref", json!("tmdb:tv:12345")), ("tmdbId", json!("99999")), ("kind", json!("tv"))] {
        let mut conflict = m.clone();
        conflict[key] = value;
        assert!(!release_dates::eligible_now(&seeded(&conflict), 9).unwrap(), "{key}");
    }
}

#[test]
fn a_confirmed_regional_digital_release_is_positive_evidence() {
    let mut m = movie();
    m["regionalReleaseDates"] = movie_availability::regional_dates(&json!([{"iso_3166_1":"US","release_dates":[
        {"type":4,"release_date":"2020-02-02T00:00:00Z","note":"Digital release"}
    ]}]));
    let c = seeded(&m);
    engine::recover_worker(&c).unwrap();
    assert_eq!(state(&c), "retrying");
    let status = release_dates::row_release(&c, 1, "movie", "title", &calendar::today_utc()).unwrap();
    assert_eq!(status["released"], true);
    assert_eq!(status["window"], "digital");
    assert_eq!(status["date"], "2020-02-02");
}

#[test]
fn preorders_estimates_conflicts_and_wrong_regions_are_not_home_releases() {
    for records in [
        json!([{"type":5,"release_date":"2020-02-02","note":"Blu-ray pre-order"}]),
        json!([{"type":4,"release_date":"2020-02-02","note":"Estimated streaming date"}]),
        json!([{"type":5,"release_date":"2020-02-02"},{"type":5,"release_date":"2199-02-01"}]),
        json!([{"type":3,"release_date":"2020-02-02"}]),
        json!([{"type":4,"release_date":"2199-02-01"}]),
    ] {
        let mut m = movie();
        m["status"] = json!("Released");
        m["regionalReleaseDates"] = movie_availability::regional_dates(&json!([
            {"iso_3166_1":"US","release_dates":records},
            {"iso_3166_1":"CA","release_dates":[{"type":5,"release_date":"2018-01-01"}]}
        ]));
        let c = seeded(&m);
        engine::recover_worker(&c).unwrap();
        assert_eq!(state(&c), "unreleased", "{records}");
    }
}

#[test]
fn delayed_release_needs_reconfirmation_after_crossing_the_day_boundary() {
    let mut m = movie();
    m["releaseDatesCheckedAt"] = json!((movie_availability::today_utc() * 86400 - 1) as f64);
    m["regionalReleaseDates"]["US"]["physical"] = json!(calendar::today_utc());
    let c = seeded(&m);
    engine::recover_worker(&c).unwrap();
    assert_eq!(state(&c), "unreleased");
    c.execute("UPDATE catalog SET metadata=json_set(metadata,'$.releaseDatesCheckedAt',?) WHERE id=1", [now_secs()]).unwrap();
    assert_eq!(release_dates::reclassify(&c, &calendar::today_utc()).unwrap().promoted, vec![9]);
    assert!(release_dates::reclassify(&c, &calendar::today_utc()).unwrap().promoted.is_empty());
}
