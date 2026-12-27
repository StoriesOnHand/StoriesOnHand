// Offline: the DB is in memory and fake media paths point to tempfile files.
use std::{fs, path::Path};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use soh_core::{accounts, inventory, library, release_dates, request_policy, search::annotate_items};

const SEED_CATALOG: &str = r#"
    INSERT INTO catalog (id, kind, provider, provider_id, title, metadata) VALUES
      (41, 'movie', 'tmdb', '603', 'The Matrix', '{"ref":"tmdb:movie:603","imdbId":"tt0133093"}'),
      (603, 'tv', 'tmdb', '603', 'The Matrix', '{"ref":"tmdb:tv:603"}'),
      (42, 'tv', 'tmdb', '100', 'Fixture Series',
        '{"ref":"tmdb:tv:100","seasonList":[{"number":1,"episodeCount":2}]}');
    UPDATE catalog SET release_state='released', release_date='1999-03-31' WHERE id=41;
"#;
const SEED_REQUESTS: &str = r#"
    INSERT INTO gather_user (id, username, display_name, is_admin) VALUES
      (70, 'fixture-requester', 'Fixture Private Requester', 0),
      (71, 'fixture-other', 'Fixture Other Requester', 0),
      (72, 'fixture-admin', 'Fixture Private Approver', 1);
    INSERT INTO request (id, owner_id, catalog_id, created_at) VALUES
      (801, 70, 41, '2026-01-01T00:00:00Z'),
      (802, 71, 41, '2026-01-02T00:00:00Z');
    INSERT INTO request_approval (request_id, state, decided_by, decided_at) VALUES
      (801, 'approved', 72, 1767225600),
      (802, 'declined', 72, 1767312000);
"#;
const CANCEL_APPROVED: &str = "DELETE FROM request WHERE id=801";
const PUT_INVENTORY: &str = "INSERT INTO inventory_item (source, identity, payload) VALUES ('manifest', ?1, ?2)";
const CLEAR_MOVIE: &str = "DELETE FROM inventory_item WHERE source='manifest' AND identity='movie'";

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    for schema in [library::SCHEMA, accounts::SCHEMA, request_policy::SCHEMA, inventory::SCHEMA] {
        db.execute_batch(schema).unwrap();
    }
    release_dates::migrate_columns(&db).unwrap();
    db.execute_batch(SEED_CATALOG).unwrap();
    db
}

fn card(kind: &str, provider_id: &str, title: &str, local_id: Option<i64>) -> Value {
    let mut item = json!({
        "kind": kind, "provider": "tmdb", "providerId": provider_id,
        "ref": format!("tmdb:{kind}:{provider_id}"), "title": title,
    });
    if let Some(id) = local_id {
        item["catalogId"] = json!(id);
    }
    item
}

fn movie(local_id: Option<i64>) -> Value {
    let mut item = card("movie", "603", "The Matrix", local_id);
    item["imdbId"] = json!("tt0133093");
    item
}

fn inventory_row(db: &Connection, identity: &str, entry: Value) {
    db.execute(PUT_INVENTORY, params![identity, entry.to_string()]).unwrap();
}

fn media_file(root: &Path, relative: &str) -> String {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"fixture only; not playable media").unwrap();
    path.to_str().unwrap().to_owned()
}

fn check_status(item: &Value, availability: &str, requested: bool) {
    assert_eq!(item["availability"], availability, "{item}");
    assert_eq!(item["inLibrary"], availability != "missing", "{item}");
    assert_eq!(item["requestedGlobally"], requested, "{item}");
}

#[test]
fn catalog_movie_ownership_does_not_cross_typed_ids() {
    let db = fixture();
    let dir = tempfile::tempdir().unwrap();
    let path = media_file(dir.path(), "Movies/The Matrix (1999)/The Matrix (1999).mkv");
    inventory_row(&db, "movie", json!({"kind":"movie", "refs":["tmdb:movie:603"], "paths":[path]}));

    // The unrelated TV catalog's local PK happens to be the movie's TMDB ID.
    let mut cards = [movie(Some(41)), movie(None), card("tv", "603", "The Matrix", Some(603))];
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "available", false);
    check_status(&cards[1], "available", false);
    check_status(&cards[2], "missing", false);
}

#[test]
fn catalog_movie_can_use_a_path_backed_external_alias() {
    let db = fixture();
    let dir = tempfile::tempdir().unwrap();
    let path = media_file(dir.path(), "Movies/The Matrix (1999)/The Matrix (1999).mkv");
    // The manifest knows only the IMDb alias; the card's main ref is TMDB.
    inventory_row(&db, "movie", json!({"kind":"movie", "refs":["imdb:movie:tt0133093"], "paths":[path]}));
    let mut cards = [movie(Some(41)), card("tv", "603", "The Matrix", Some(603))];
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "available", false);
    assert_eq!(cards[0]["ref"], "tmdb:movie:603");
    check_status(&cards[1], "missing", false);
}

#[test]
fn catalog_movie_needs_a_usable_path_not_just_inventory_metadata() {
    let db = fixture();
    let dir = tempfile::tempdir().unwrap();
    let valid = media_file(dir.path(), "Movies/The Matrix (1999)/The Matrix (1999).mkv");
    let stale = dir.path().join("Movies/The Matrix (1999)/Previously Imported.mkv");
    for (label, paths, expected) in [
        ("existing file", Some(json!([valid])), "available"),
        ("metadata only", None, "missing"),
        ("empty paths", Some(json!([])), "missing"),
        ("empty string", Some(json!([""])), "missing"),
        ("relative path", Some(json!(["Movies/The Matrix (1999)/The Matrix (1999).mkv"])), "missing"),
        ("nonexistent file", Some(json!([stale])), "missing"),
        ("directory", Some(json!([dir.path().join("Movies/The Matrix (1999)")])), "missing"),
    ] {
        db.execute(CLEAR_MOVIE, []).unwrap();
        let mut entry = json!({"kind":"movie", "title":"The Matrix", "refs":["tmdb:movie:603"]});
        if let Some(paths) = paths {
            entry["paths"] = paths;
        }
        inventory_row(&db, "movie", entry);
        let mut cards = [movie(Some(41))];
        annotate_items(&db, &mut cards);
        assert_eq!(cards[0]["availability"], expected, "case: {label}");
        check_status(&cards[0], expected, false);
    }
}

#[test]
fn global_request_bit_can_resolve_typed_identity_without_local_id() {
    let db = fixture();
    db.execute_batch(SEED_REQUESTS).unwrap();
    let mut cards = [movie(None), card("tv", "603", "The Matrix", Some(603))];
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "missing", true);
    check_status(&cards[1], "missing", false);
}

#[test]
fn global_request_bit_ignores_declined_and_cancelled_without_leaking_private_fields() {
    let db = fixture();
    db.execute_batch(SEED_REQUESTS).unwrap();
    let input = movie(Some(41));
    let mut cards = [input.clone()];
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "missing", true);

    // Compare the whole card: no requester IDs, names, approval details, or other fields.
    let mut expected = input;
    expected["inLibrary"] = json!(false);
    expected["availability"] = json!("missing");
    expected["requestedGlobally"] = json!(true);
    expected["releaseState"] = json!("released");
    expected["releaseDate"] = json!("1999-03-31");
    assert_eq!(cards[0], expected);

    // The route cancels by deleting the request. The declined row remains.
    assert_eq!(db.execute(CANCEL_APPROVED, []).unwrap(), 1);
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "missing", false);
    expected["requestedGlobally"] = json!(false);
    assert_eq!(cards[0], expected);
}

#[test]
fn series_card_counts_only_path_backed_episodes_not_the_parent_ref() {
    let db = fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut cards = [card("tv", "100", "Fixture Series", Some(42))];
    cards[0]["seasonList"] = json!([{"number":1, "episodeCount":2}]);
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "missing", false);

    let first = media_file(dir.path(), "TV/Fixture Series/Season 01/Fixture Series - S01E01.mkv");
    let second = dir.path().join("TV/Fixture Series/Season 01/Fixture Series - S01E02.mkv");
    // Real inventory shape: both the series ref and the episode ref.
    inventory_row(&db, "ep1", json!({"kind":"tv", "refs":["tmdb:tv:100", "tmdb:tv:100:s01e01"], "paths":[first]}));
    inventory_row(&db, "ep2", json!({"kind":"tv", "refs":["tmdb:tv:100", "tmdb:tv:100:s01e02"], "paths":[second]}));
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "partial", false);

    fs::write(&second, b"fixture only; not playable media").unwrap();
    annotate_items(&db, &mut cards);
    check_status(&cards[0], "available", false);

    fs::remove_file(&first).unwrap();
    fs::remove_file(&second).unwrap();
    annotate_items(&db, &mut cards);
    // Both parent refs still exist in SQLite, but neither episode exists on disk.
    check_status(&cards[0], "missing", false);
}
#[test]
fn conflicting_local_id_and_canonical_movie_ref_cannot_authorize_an_action() {
    let db = fixture();
    db.execute_batch(SEED_REQUESTS).unwrap();
    let mut cards = [movie(Some(603)), card("tv", "603", "Not a film", Some(41))];
    annotate_items(&db, &mut cards);
    for item in cards {
        assert_eq!(item["ownershipKnown"], false);
        assert_ne!(item["requestedGlobally"], true);
    }
}

#[test]
fn a_movie_cannot_be_owned_via_a_sidecar_or_mistyped_inventory_row() {
    let db = fixture();
    let dir = tempfile::tempdir().unwrap();
    let video = media_file(dir.path(), "wrong-kind.mp4");
    let note = media_file(dir.path(), "metadata.nfo");
    for (kind, path) in [("movie", note), ("tv", video)] {
        db.execute(CLEAR_MOVIE, []).unwrap();
        inventory_row(&db, "movie", json!({"kind":kind, "refs":["tmdb:movie:603"], "paths":[path]}));
        let mut cards = [movie(Some(41))];
        annotate_items(&db, &mut cards);
        check_status(&cards[0], "missing", false);
    }
}