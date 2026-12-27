use base64::Engine as _;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use rusqlite::params;
use serde_json::{Map, Value, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const SECRET: &str = "metadata-calibre-test-session-secret-0123456789";
const TOKEN: &str = "owner-session-token";

struct Harness {
    app: Router,
    codec: SessionCodec,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn db(&self) -> Db {
        Db::open(self._dir.path().join("gather.sqlite3")).unwrap()
    }
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "ok").unwrap();
    let library = dir.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER);
             CREATE TABLE owner_session(token_hash TEXT PRIMARY KEY,created REAL,seen REAL);
             CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,UNIQUE(kind,provider,provider_id));
             INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);",
        )?;
        conn.execute(
            "INSERT INTO owner_session VALUES(?,?,?)",
            params![owner_token_hash(TOKEN), now_secs(), now_secs()],
        )?;
        conn.execute(
            "INSERT INTO catalog VALUES(50,'book','openlibrary','50','Dune',?)",
            [json!({
                "kind": "book",
                "provider": "openlibrary",
                "providerId": "50",
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "subjects": ["Science Fiction"],
                "isbn": "9780441013593",
                "description": "Desert planet"
            })
            .to_string()],
        )?;
        conn.execute(
            "INSERT INTO catalog VALUES(51,'movie','tmdb','51','Film',?)",
            [json!({"kind": "movie", "title": "Film"}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": "https://stories.example.test",
        "session_secret": SECRET,
        "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {"library_root": library}
    }))
    .unwrap();
    Harness {
        app: router(AppState::new(config, db, assets)),
        codec: SessionCodec::new(SECRET),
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
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "stories.example.test");
        request = request.header(header::COOKIE, self.cookie());
        if method != "GET" {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", "csrf-token")
                .header(header::ORIGIN, "https://stories.example.test");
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
        let (status, _, text) = self.raw(method, uri, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

fn fake_calibre() -> (std::net::SocketAddr, Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(String::new()));
    let sink = captured.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(pos) = text.find("\r\n\r\n") {
                let head = &text[..pos];
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + length {
                    break;
                }
            }
        }
        *sink.lock().unwrap() = String::from_utf8_lossy(&buf).to_string();
        let body = r#"{"ok":true}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    (address, captured, server)
}

#[tokio::test]
async fn calibre_write_back_pushes_metadata_for_reading_items_only() {
    let h = harness();
    let (address, captured, server) = fake_calibre();
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/calibre/write-back",
            Body::from(
                json!({
                    "catalogId": 50,
                    "calibreId": 7,
                    "serverUrl": format!("http://{address}"),
                    "token": "calibre-token"
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["calibreId"], json!(7));
    server.join().unwrap();
    let request = captured.lock().unwrap().clone();
    let lower = request.to_ascii_lowercase();
    assert!(request.starts_with("PUT /ajax/books/7 "), "{request}");
    assert!(lower.contains("x-calibre-token: calibre-token"), "{request}");
    assert!(request.contains("\"title\":\"Dune\""), "{request}");
    assert!(request.contains("9780441013593"), "{request}");

    // A movie is out of scope and never reaches the server.
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/calibre/write-back",
            Body::from(
                json!({
                    "catalogId": 51,
                    "calibreId": 8,
                    "serverUrl": "http://127.0.0.1:9",
                    "token": "t"
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/calibre/write-back",
            Body::from(json!({"catalogId": 999, "calibreId": 8, "serverUrl": "http://127.0.0.1:9"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn calibre_write_back_also_pushes_supplied_cover_bytes() {
    let h = harness();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = captured.clone();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut header_end = None;
            let mut length = 0usize;
            let mut tmp = [0u8; 4096];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + length {
                        break;
                    }
                }
            }
            sink.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
            let body = r#"{"ok":true}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    let cover = base64::engine::general_purpose::STANDARD.encode(b"\xFF\xD8\xFF\xE0cover");
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/calibre/write-back",
            Body::from(
                json!({
                    "catalogId": 50,
                    "calibreId": 7,
                    "serverUrl": format!("http://{address}"),
                    "token": "calibre-token",
                    "coverBase64": cover
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["cover"]["ok"], json!(true));
    assert_eq!(body["cover"]["coverBytes"], json!(9));
    server.join().unwrap();
    let requests = captured.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].starts_with("PUT /ajax/books/7 "), "{}", requests[0]);
    assert!(requests[1].contains("POST /cdb/set-cover/7 "), "{}", requests[1]);
    let lower = requests[1].to_ascii_lowercase();
    assert!(lower.contains("x-calibre-token: calibre-token"), "{}", requests[1]);
    assert!(lower.contains("content-type: image/jpeg"), "{}", requests[1]);
    assert!(requests[1].contains("cover"), "{}", requests[1]);

    // A malformed cover is rejected before any Calibre call.
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/calibre/write-back",
            Body::from(
                json!({
                    "catalogId": 50,
                    "calibreId": 7,
                    "serverUrl": "http://127.0.0.1:9",
                    "token": "t",
                    "coverBase64": "not base64!!"
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn metadata_refresh_status_lists_detected_changes() {
    let h = harness();
    let (status, body) = h
        .request("GET", "/api/admin/metadata-refresh", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changes"], json!([]));

    // The change-feed module records a change for a stored title.
    h.db().write(|conn| {
        soh_core::metadata_refresh::initialize(conn).map_err(soh_core::Error::Invalid)?;
        conn.execute(
            "INSERT INTO metadata_change(catalog_id,kind,title,provider,previous_digest,next_digest,changed_fields,detected_at) \
             VALUES(51,'movie','Film','tmdb','old','new','[\"description\"]','123')",
            [],
        )?;
        // More recent, retired rows must not crowd a video out of the 50-row feed.
        conn.execute_batch(
            "WITH RECURSIVE entries(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM entries WHERE n<50)
             INSERT INTO metadata_change(catalog_id,kind,title,provider,next_digest)
             SELECT 50,'book','Dune','openlibrary',CAST(n AS TEXT) FROM entries;",
        )?;
        conn.execute(
            "INSERT INTO engine_setting VALUES('metadata-refresh-status','{\"checked\":1,\"changed\":1}')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let (status, body) = h
        .request("GET", "/api/admin/metadata-refresh", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changes = body["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["title"], json!("Film"));
    assert_eq!(changes[0]["catalogId"], 51);
    assert_eq!(changes[0]["kind"], "movie");
    assert_eq!(changes[0]["changedFields"], json!(["description"]));
    assert_eq!(body["status"]["changed"], json!(1));
}

#[tokio::test]
async fn download_controls_route_round_trips_new_options() {
    let h = harness();
    let (status, saved) = h
        .request(
            "POST",
            "/api/admin/download-controls",
            Body::from(
                json!({
                    "sabCategory": "books",
                    "sabPriority": 1,
                    "qbCategory": "books",
                    "startPaused": true,
                    "removeCompleted": true,
                    "seedRatio": 1.5,
                    "preferredProtocol": "torrent",
                    "usenetClient": "nzbget",
                    "torrentClient": "transmission"
                    })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["controls"]["startPaused"], json!(true));
    assert_eq!(saved["controls"]["removeCompleted"], json!(true));
    assert_eq!(saved["controls"]["seedRatio"], json!(1.5));
    assert_eq!(saved["controls"]["preferredProtocol"], json!("torrent"));
    let (status, loaded) = h
        .request("GET", "/api/admin/download-controls", Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(loaded["controls"], saved["controls"]);
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/download-controls",
            Body::from(json!({"startPaused": "yes"}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name = name.as_bytes();
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let directory_offset = out.len() as u32;
    let directory_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&directory_size.to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[tokio::test]
async fn ebook_metadata_write_back_route_requires_approved_path_and_creates_backup() {
    let h = harness();
    let library = h._dir.path().join("library");
    let book = library.join("Dune.epub");
    let original = stored_zip(&[
        ("mimetype", b"application/epub+zip"),
        (
            "META-INF/container.xml",
            br#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "OEBPS/content.opf",
            br#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Old</dc:title></metadata><manifest><item id="c1" href="chapter1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        ),
        ("OEBPS/chapter1.xhtml", b"<html><body>Hello</body></html>"),
    ]);
    std::fs::write(&book, &original).unwrap();
    let cover = base64::engine::general_purpose::STANDARD.encode(b"\xFF\xD8\xFF\xE0cover");
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/ebooks/metadata",
            Body::from(
                json!({
                    "catalogId": 50,
                    "path": book,
                    "coverBase64": cover,
                    "writeSidecar": true
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], json!(true));
    let backup = h._dir.path().join("library/Dune.epub.bak");
    assert!(backup.exists());
    assert_eq!(std::fs::read(&backup).unwrap(), original);
    assert_ne!(std::fs::read(&book).unwrap(), original);
    let sidecar = h._dir.path().join("library/Dune.opf");
    let opf = std::fs::read_to_string(&sidecar).unwrap();
    assert!(opf.contains("<dc:title>Dune</dc:title>"), "{opf}");
    // A path outside the approved library root is rejected.
    let outside = h._dir.path().join("outside.epub");
    std::fs::copy(&book, &outside).unwrap();
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/ebooks/metadata",
            Body::from(json!({"catalogId": 50, "path": outside}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn media_sidecar_route_writes_nfo_plexmatch_artwork_and_refuses_overwrite() {
    let h = harness();
    let library = h._dir.path().join("library");
    let media = library.join("Film.mkv");
    std::fs::write(&media, b"video").unwrap();
    let poster = base64::engine::general_purpose::STANDARD.encode(b"poster-bytes");
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/media/sidecars",
            Body::from(
                json!({
                    "catalogId": 51,
                    "path": media,
                    "posterBase64": poster,
                    "kinds": ["nfo", "plexmatch", "artwork"]
                })
                .to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], json!(3));
    assert!(library.join("Film.nfo").exists());
    assert!(library.join("Film.plexmatch").exists());
    assert_eq!(std::fs::read(library.join("Film-poster.jpg")).unwrap(), b"poster-bytes");
    // A hand-edited sidecar is preserved and reported as a conflict.
    std::fs::write(library.join("Film.nfo"), "<movie>hand edited</movie>").unwrap();
    let (status, body) = h
        .request(
            "POST",
            "/api/admin/media/sidecars",
            Body::from(json!({"catalogId": 51, "path": media}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        std::fs::read_to_string(library.join("Film.nfo")).unwrap(),
        "<movie>hand edited</movie>"
    );
    // Invalid sidecar kinds and malformed artwork are rejected.
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/media/sidecars",
            Body::from(json!({"catalogId": 51, "path": media, "kinds": ["subtitle"]}).to_string()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = h
        .request(
            "POST",
            "/api/admin/media/sidecars",
            Body::from(
                json!({"catalogId": 51, "path": media, "posterBase64": "not base64!!"}).to_string(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
