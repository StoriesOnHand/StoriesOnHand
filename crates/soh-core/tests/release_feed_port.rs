use rusqlite::Connection;
use serde_json::json;
use soh_core::release_feed::{
    FeedFilter, FeedTransport, ReleaseFeedError, discover_sources, page_stored, parse_rss,
};
use std::sync::Mutex;

struct Fixture {
    replies: Mutex<Vec<Vec<u8>>>,
}
impl FeedTransport for Fixture {
    fn get(&self, _path: &str, _params: &[(&str, String)]) -> Result<Vec<u8>, ReleaseFeedError> {
        Ok(self.replies.lock().unwrap().remove(0))
    }
}

#[test]
fn discovers_only_rss_sources_and_parses_bounded_releases() {
    let transport = Fixture { replies: Mutex::new(vec![serde_json::to_vec(&json!([{"id":1,"enableRss":true,"minimumSeeders":2}])).unwrap(), serde_json::to_vec(&json!([{"id":7,"name":"Index","appProfileId":1,"enable":true,"supportsRss":true,"protocol":"torrent"},{"id":8,"appProfileId":1,"enable":false,"supportsRss":true,"protocol":"usenet"}])).unwrap()]) };
    let sources = discover_sources(&transport).unwrap();
    assert_eq!(sources.len(), 1);
    let xml = br#"<rss><channel><item><title>Dune EPUB</title><guid>g1</guid><pubDate>Wed, 02 Oct 2002 08:00:00 +0000</pubDate><enclosure url="https://example.test/get/1" length="1000"/><newznab:attr xmlns:newznab="x" name="seeders" value="3"/></item></channel></rss>"#;
    let rows = parse_rss(xml, &sources[0], 1_700_000_000.0, |url, _| {
        url.starts_with("https://example.test/")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["provider"], "Index");
}

#[test]
fn stored_feed_filters_and_paginates_without_network() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY); CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,job_id INTEGER,fingerprint TEXT,payload TEXT,rejected INTEGER DEFAULT 0); INSERT INTO acquisition_job VALUES(1);").unwrap();
    for (id, title, protocol, published) in [
        (1, "Dune EPUB", "torrent", 30),
        (2, "Other", "usenet", 20),
        (3, "Dune PDF", "torrent", 10),
    ] {
        conn.execute("INSERT INTO acquisition_release VALUES(?,?,?,?,0)", rusqlite::params![id,1,format!("f{id}"),json!({"title":title,"protocol":protocol,"provider":"Index","providerId":7,"published":published,"fetched":published,"guid":format!("g{id}"),"url":"https://x","size":100}).to_string()]).unwrap();
    }
    let filter = FeedFilter {
        query: Some("dune".into()),
        protocols: vec!["torrent".into()],
        ..Default::default()
    };
    let first = page_stored(&conn, &filter, None, 1).unwrap();
    assert_eq!(first.items.len(), 1);
    assert!(first.next_cursor.is_some());
    let second = page_stored(&conn, &filter, first.next_cursor.as_deref(), 1).unwrap();
    assert_eq!(second.items[0]["title"], "Dune PDF");
    assert!(second.next_cursor.is_none());
}
