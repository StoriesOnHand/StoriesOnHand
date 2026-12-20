use rusqlite::Connection;
use serde_json::json;
use soh_core::reading_bundle::{
    FORMAT, NOTEBOOK, Scope, apply, export_bundle, fingerprint, validate_document,
};

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT,provider TEXT,provider_id TEXT,metadata TEXT); CREATE TABLE book_position(owner_id INTEGER,catalog_id INTEGER,edition TEXT,chapter INTEGER,offset INTEGER,PRIMARY KEY(owner_id,catalog_id,edition)); CREATE TABLE book_annotation(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,edition TEXT,kind TEXT,chapter INTEGER,offset INTEGER,text TEXT,created_at TEXT,updated_at TEXT); CREATE TABLE reading_shelf(id INTEGER PRIMARY KEY,owner_id INTEGER,name TEXT); CREATE TABLE reading_shelf_title(shelf_id INTEGER,catalog_id INTEGER,PRIMARY KEY(shelf_id,catalog_id)); CREATE TABLE imported_reader_notebook(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,edition TEXT,digest TEXT,markdown TEXT); INSERT INTO catalog VALUES(2,'Dune','book','openlibrary','OL1W','{}');").unwrap();
    conn
}

#[test]
fn native_bundle_validates_applies_and_exports() {
    let conn = db();
    let scope = Scope {
        owner_id: 1,
        catalog_id: 2,
        edition: "a".repeat(64),
    };
    let raw = json!({"format":FORMAT,"sha256":"b".repeat(64),"position":{"chapter":1,"offset":20},"annotations":[{"kind":"note","chapter":1,"offset":20,"text":" hello "},{"kind":"bookmark","chapter":2,"offset":0,"text":""}],"shelves":["Favorites","favorites"],"notebooks":["# Notes"]});
    let normalized = validate_document(&raw).unwrap();
    let changes = apply(&conn, &scope, &normalized, true).unwrap();
    assert_eq!(changes["positionSaved"], true);
    assert_eq!(changes["annotationsAdded"], 2);
    assert_eq!(changes["shelvesAdded"], 1);
    assert_eq!(changes["notebooksAdded"], 1);
    let exported = export_bundle(
        &conn,
        &scope,
        &"b".repeat(64),
        "Dune",
        Some("openlibrary:book:OL1W"),
    )
    .unwrap();
    assert_eq!(exported["bookTitle"], "Dune");
    assert_eq!(exported["bookRef"], "openlibrary:book:OL1W");
    assert_eq!(exported["annotations"].as_array().unwrap().len(), 2);
}

#[test]
fn documents_enforce_limits_and_fingerprints_are_stable() {
    let note = validate_document(&json!({"format":NOTEBOOK,"markdown":"\r\n hello \r\n"})).unwrap();
    assert_eq!(note["markdown"], "hello");
    assert_eq!(
        fingerprint(&json!({"b":2,"a":1})),
        fingerprint(&json!({"a":1,"b":2}))
    );
    let error = validate_document(
        &json!({"format":FORMAT,"sha256":"x","position":null,"annotations":[],"shelves":[]}),
    )
    .unwrap_err();
    assert_eq!(error.status(), 400);
}
