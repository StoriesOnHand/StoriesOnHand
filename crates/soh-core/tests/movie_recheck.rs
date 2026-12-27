//! One movie request, two days of local indexer responses, no real download.
use rusqlite::Connection;
use serde_json::{Value, json};
use soh_core::{auth::now_secs, calendar, engine, engine_runtime, release_dates, schema};
use std::{io::{Read,Write}, net::TcpListener, sync::{Arc, atomic::{AtomicBool,AtomicUsize,Ordering}}, thread, time::Duration};

struct Indexer {
    url: String,
    ready: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    grabs: Arc<AtomicUsize>,
    quit: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}
impl Indexer {
    fn start() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stub = Self {
            url: format!("http://{}",socket.local_addr().unwrap()),
            ready: Arc::new(AtomicBool::new(false)), calls: Arc::new(AtomicUsize::new(0)),
            grabs: Arc::new(AtomicUsize::new(0)), quit: Arc::new(AtomicBool::new(false)), handle: None,
        };
        let ready = stub.ready.clone();
        let calls = stub.calls.clone();
        let grabs = stub.grabs.clone();
        let quit = stub.quit.clone();
        let base = stub.url.clone();
        socket.set_nonblocking(true).unwrap();
        stub.handle = Some(thread::spawn(move || {
            while !quit.load(Ordering::SeqCst) {
                let Ok((mut stream,_)) = socket.accept() else {
                    thread::sleep(Duration::from_millis(3)); continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") && raw.len()<16384 {
                    let mut b=[0]; if stream.read(&mut b).unwrap()==0 {break;} raw.push(b[0]);
                }
                let request = String::from_utf8(raw).unwrap();
                let first = request.lines().next().unwrap();
                let body = if first.contains("/api/v1/search?") {
                    calls.fetch_add(1,Ordering::SeqCst);
                    if ready.load(Ordering::SeqCst) {
                        json!([{"guid":"qualified", "title":"Orchard.2020.1080p.WEB-DL", "tmdbId":123,
                            "size":2_000_000_000_i64, "protocol":"usenet", "downloadUrl":format!("{base}/local-fixture"), "indexerId":1}])
                    } else { json!([]) }
                } else if first.contains("mode=addurl") {
                    grabs.fetch_add(1,Ordering::SeqCst);
                    json!({"status":true,"nzo_ids":["fixture-item"]})
                } else if first.contains("mode=queue") {
                    json!({"queue":{"slots":[{"nzo_id":"fixture-item","status":"Downloading","percentage":"25"}]}})
                } else { json!({"history":{"slots":[]}}) };
                let text=body.to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",text.len()).unwrap();
            }
        }));
        stub
    }
    fn settings(&self) -> Value {
        json!({"engine":{"configured":true},"indexer_connector":{"url":self.url,"api_key":"fixture"},
            "download_clients":{"sabnzbd":{"url":self.url,"api_key":"fixture"}}})
    }
}
impl Drop for Indexer {
    fn drop(&mut self) {
        self.quit.store(true,Ordering::SeqCst);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
    }
}

fn seed(c: &Connection) {
    schema::initialize_full(c).unwrap();
    engine::initialize(c).unwrap();
    engine::set_downloads_enabled(c,true).unwrap();
    let data=json!({"kind":"movie","title":"Orchard","provider":"tmdb","providerId":"123","ref":"tmdb:movie:123",
        "releaseDatesProviderId":"123","releaseDatesCheckedAt":now_secs(),
        "regionalReleaseDates":{"US":{"digital":"2020-01-01","physical":"2199-01-01"}},
        "_quality":{"preferredResolution":1080,"allowedResolutions":[1080],"targetSizeGB":[0.1,8.0]}});
    c.execute("INSERT INTO catalog(id,kind,provider,provider_id,title,metadata) VALUES(1,'movie','tmdb','123','Orchard',?)",[data.to_string()]).unwrap();
    c.execute_batch("INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(1,1,1,0);
        INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,updated) VALUES(1,1,1,'title','{}','queued','0');
        INSERT INTO job_subscription(request_id,job_id) VALUES(1,1);").unwrap();
}

#[test]
fn digital_miss_reopens_once_after_restart_without_waiting_for_disc() {
    let stub=Indexer::start();
    let cfg=stub.settings();
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("app.sqlite3");
    let db=Connection::open(&path).unwrap();
    seed(&db);
    assert!(release_dates::evaluate_job(&db,1,"title",&json!({}),&calendar::today_utc()).available_now());
    let lower=now_secs();
    engine_runtime::tick(&db,&cfg).unwrap();
    assert_eq!(stub.calls.load(Ordering::SeqCst),1,"first search was not immediate");
    assert_eq!(stub.grabs.load(Ordering::SeqCst),0);
    let due: Option<f64>=db.query_row("SELECT json_extract(unit,'$._nextMovieSearch') FROM acquisition_job WHERE id=1",[],|r| r.get(0)).unwrap();
    let due=due.expect("a miss must persist a bounded next search time");
    assert!(due>=lower+86_399.0 && due<=now_secs()+86_401.0);
    drop(db);
    let db=Connection::open(&path).unwrap();
    engine::recover_worker(&db).unwrap();
    db.execute_batch("UPDATE engine_setting SET value='0' WHERE key IN ('indexer-last-search','wanted-last-check');").unwrap();
    stub.ready.store(true,Ordering::SeqCst);
    for _ in 0..3 { engine_runtime::tick(&db,&cfg).unwrap(); }
    assert_eq!(stub.calls.load(Ordering::SeqCst),1);
    // Move the persisted check to the due boundary; a fresh provider stamp is
    // independently required. The provider and request identities stay fixed.
    db.execute_batch("UPDATE acquisition_job SET unit=json_set(unit,'$._nextMovieSearch',0);
        UPDATE catalog SET metadata=json_set(metadata,'$.releaseDatesCheckedAt',1);").unwrap();
    engine_runtime::tick(&db,&cfg).unwrap();
    assert_eq!(stub.calls.load(Ordering::SeqCst),1,"stale evidence must not search");
    db.execute("UPDATE catalog SET metadata=json_set(metadata,'$.releaseDatesCheckedAt',?)",[now_secs()]).unwrap();
    for _ in 0..3 { engine_runtime::tick(&db,&cfg).unwrap(); }
    assert_eq!(stub.calls.load(Ordering::SeqCst),2);
    assert_eq!(stub.grabs.load(Ordering::SeqCst),1);
    assert_eq!(db.query_row("SELECT count(*) FROM acquisition_job",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(db.query_row("SELECT count(*) FROM job_subscription",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn no_due_search_for_a_paused_title_or_existing_transfer() {
    let db=Connection::open_in_memory().unwrap();
    seed(&db);
    soh_core::monitor::ensure(&db).unwrap();
    db.execute_batch("INSERT INTO title_monitor(catalog_id,policy,monitor_new) VALUES(1,'none','none');").unwrap();
    assert!(!release_dates::eligible_now(&db,1).unwrap());
    db.execute_batch("UPDATE title_monitor SET policy='all';").unwrap();
    assert!(release_dates::eligible_now(&db,1).unwrap());
    for state in ["downloading","importing","uncertain","available","completed"] {
        db.execute("INSERT OR REPLACE INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,updated) VALUES(2,1,1,'title','{}',?,'0')",[state]).unwrap();
        assert!(!release_dates::eligible_now(&db,1).unwrap(),"{state}");
    }
}