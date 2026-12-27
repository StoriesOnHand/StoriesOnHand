//! The same persisted monitor policy must govern lists, calendars and episode rows.
use rusqlite::Connection;
use serde_json::{Value, json};
use soh_core::{arr_v3, monitor, schema};

fn catalog() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    schema::initialize_full(&db).unwrap();
    monitor::ensure(&db).unwrap();
    db.execute_batch("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES
        (21,'movie','tmdb','11','Film','{\"releaseDate\":\"2026-01-01\"}'),
        (22,'tv','tvdb','777','Show','{\"episodes\":[{\"season\":1,\"number\":1,\"airDate\":\"2026-01-02\"},{\"season\":2,\"number\":1,\"airDate\":\"2026-01-03\"}]}');
        INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(71,1,21,'0'),(72,1,22,'0');
        INSERT INTO episode_numbering(catalog_id,season,episode,payload) VALUES (22,1,1,'{}'),(22,2,1,'{}');
        INSERT INTO title_monitor(catalog_id,policy,monitor_new) VALUES (21,'none','none'),(22,'none','none');").unwrap();
    db
}

fn calendar(db: &Connection, include_unmonitored: bool) -> Value {
    arr_v3::calendar(db, "2026-01-01", "2026-01-31", include_unmonitored, true)
}

#[test]
fn movie_policy_and_catalog_id_survive_list_projection() {
    let db = catalog();
    let movies = arr_v3::movies(&db);
    assert_eq!(movies[0]["monitored"], false);
    assert_eq!(movies[0]["tmdbId"], 11);
    assert_eq!(arr_v3::import_list(&db, "movie")["items"][0]["monitored"], false);
    let mixed = calendar(&db, true);
    let movie = mixed.as_array().unwrap().iter().find(|r| r["id"] == 71).unwrap();
    assert_eq!(movie["monitored"], false);
    assert_eq!(movie["tmdbId"], 11);
}

#[test]
fn unmonitored_title_is_excluded_except_on_explicit_opt_in() {
    let db = catalog();
    assert_eq!(calendar(&db, false), json!([]));
    let all = calendar(&db, true);
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert!(all.as_array().unwrap().iter().all(|r| r["monitored"] == false));
    let series = arr_v3::series(&db);
    assert_eq!(series[0]["monitored"], false);
    assert_eq!(series[0]["tvdbId"], 777);
    assert!(arr_v3::episodes(&db, Some(72), None).as_array().unwrap().iter().all(|r| r["monitored"] == false));
}

#[test]
fn season_and_episode_scope_narrow_but_never_override_a_disabled_title() {
    let db = catalog();
    db.execute("INSERT INTO request_tv_scope VALUES(72,?)", [json!({"mode":"selected","seasons":[1]}).to_string()]).unwrap();
    assert_eq!(calendar(&db, false), json!([]));
    db.execute("UPDATE title_monitor SET policy='all' WHERE catalog_id=22", []).unwrap();
    let wanted = calendar(&db, false);
    assert_eq!(wanted.as_array().unwrap().len(), 1);
    assert_eq!(wanted[0]["seasonNumber"], 1);
    let episodes = arr_v3::episodes(&db, Some(72), None);
    assert_eq!(episodes[0]["monitored"], true);
    assert_eq!(episodes[1]["monitored"], false);
    db.execute("UPDATE request_tv_scope SET policy=? WHERE request_id=72", [json!({"mode":"all","excludedEpisodes":{"1":[1]}}).to_string()]).unwrap();
    let filtered = calendar(&db, false);
    assert_eq!(filtered.as_array().unwrap().len(), 1);
    assert_eq!(filtered[0]["seasonNumber"], 2);
}
