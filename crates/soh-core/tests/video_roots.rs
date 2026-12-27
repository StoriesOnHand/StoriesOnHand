use rusqlite::Connection;
use soh_core::arr_v3;

#[test]
fn retired_roots_and_their_tags_stay_historical() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY, name TEXT, path TEXT, kind TEXT, routing_tags TEXT);").unwrap();
    for kind in ["movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon"] {
        db.execute("INSERT INTO library_folder(name,path,kind,routing_tags) VALUES(?1,'/'||?1,?1,json_array(?1))", [kind]).unwrap();
    }
    let roots = arr_v3::root_folders(&db);
    let tags = arr_v3::tags(&db);
    assert_eq!(roots.as_array().unwrap().len(), 3);
    assert_eq!(tags.as_array().unwrap().len(), 3);
    for kind in ["movie", "tv", "anime"] {
        assert!(roots.as_array().unwrap().iter().any(|r| r["name"] == kind));
        assert!(tags.as_array().unwrap().iter().any(|r| r["label"] == kind));
    }
    assert_eq!(db.query_row("SELECT count(*) FROM library_folder", [], |r| r.get::<_, i64>(0)).unwrap(), 9);
}
