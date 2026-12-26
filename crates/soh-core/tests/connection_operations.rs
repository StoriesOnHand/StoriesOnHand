use serde_json::{Value, json};
use soh_core::{connections::ConnectionSettings, engine_clients, services};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn fixture(handler: fn(&str) -> (u16, &'static str)) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut r = BufReader::new(&stream);
            let mut req = String::new();
            while !req.ends_with("\r\n\r\n") {
                if r.read_line(&mut req).unwrap() == 0 {
                    return;
                }
            }
            let size = req
                .to_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; size];
            r.read_exact(&mut body).unwrap();
            req.push_str(std::str::from_utf8(&body).unwrap());
            let (code, data) = handler(&req.to_lowercase());
            let cookie = if code == 204 {
                "Set-Cookie: QBT_SID_1234=fixture; Path=/\r\n"
            } else {
                ""
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {code} Fixture\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{data}",
                data.len()
            );
        }
    });
    url
}

fn config(url: &str) -> Value {
    json!({"session_secret":"local-test-only","indexer_connector":{"url":url,"api_key":"fixture"},
        "download_clients":{"sabnzbd":{"url":url,"api_key":"fixture"},"qbittorrent":{"url":url,"username":"fixture","password":"fixture"}},
        "services":{"plex":{"url":url},"jellyfin":{"url":url},"emby":{"url":url}},
        "user_directory":{"plex":{"token":"fixture"},"jellyfin":{"api_key":"fixture"},"emby":{"api_key":"fixture"}}})
}
fn error_server(req: &str) -> (u16, &'static str) {
    if req.starts_with("post /api/v2/auth/login") {
        return (204, "");
    }
    if req.starts_with("get /identity ") {
        return (200, r#"<MediaContainer machineIdentifier="abc"/>"#);
    }
    if req.starts_with("get /system/info/public ") {
        return (200, r#"{"Id":"abc"}"#);
    }
    if req.starts_with("get /users ") {
        return (200, "[]");
    }
    (200, r#"{"version":"1.2.3","error":"upstream failure"}"#)
}
#[test]
fn error_envelopes_are_not_empty_queues() {
    let q = engine_clients::queue(&config(&fixture(error_server)));
    for key in ["sabnzbd", "qbittorrent"] {
        assert_eq!(q["clients"][key]["ok"], false, "{key}");
    }
}
#[test]
fn error_envelope_is_not_an_empty_search() {
    assert!(
        engine_clients::prowlarr_search(
            &config(&fixture(error_server)),
            &json!({"kind":"movie","title":"The Matrix","year":1999}),
            &json!({})
        )
        .is_err()
    );
}
#[test]
fn health_rejects_version_only_and_error_envelopes() {
    let health = services::health(&config(&fixture(error_server)));
    assert_eq!(health.len(), 6);
    assert!(health.iter().all(|x| x["status"] == "error"), "{health:?}");
}
#[test]
fn settings_probe_checks_operations_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let bad = ConnectionSettings::load(&config(&fixture(error_server)), dir.path()).unwrap();
    let url = fixture(|req| {
        if req.starts_with("get /api/v1/indexer/categories ") && req.contains("x-api-key: fixture")
        {
            return (200, r#"[{"id":2000}]"#);
        }
        if req.contains("mode=queue") && req.contains("apikey=fixture") {
            return (200, r#"{"queue":{"slots":[]}}"#);
        }
        if req.starts_with("get /api/v2/torrents/info")
            && req.contains("cookie: qbt_sid_1234=fixture")
        {
            return (200, "[]");
        }
        if req.starts_with("get /library/sections ") && req.contains("x-plex-token: fixture") {
            return (200, r#"{"MediaContainer":{"size":0}}"#);
        }
        if req.starts_with("get /library/virtualfolders ")
            && req.contains("authorization: mediabrowser ")
        {
            return (200, "[]");
        }
        error_server(req)
    });
    let good = ConnectionSettings::load(&config(&url), dir.path()).unwrap();
    for key in [
        "sabnzbd",
        "qbittorrent",
        "prowlarr",
        "plex",
        "emby",
        "jellyfin",
    ] {
        assert!(bad.test(key, &json!({})).is_err(), "{key} false positive");
        good.test(key, &json!({}))
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    assert!(!dir.path().join("connections.enc").exists());
    let health = services::health(&config(&url));
    assert!(
        health.iter().all(|x| x["status"] == "connected"),
        "{health:?}"
    );
}
#[test]
fn push_failure_then_retry_after_reload_uses_only_local_transport() {
    use soh_core::webpush::{BrowserPush, PushKeys, PushSubscription, PushTransport};
    struct Local(u16);
    impl PushTransport for Local {
        fn send(&self, _: &PushSubscription, key: &str, payload: &Value) -> Result<u16, String> {
            assert!(!key.is_empty());
            assert_eq!(payload["url"], "/notifications");
            Ok(self.0)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut push = BrowserPush::load(dir.path(), "fixture").unwrap();
    let subscription = PushSubscription {
        endpoint: "https://fcm.googleapis.com/fcm/send/test-capability".into(),
        keys: PushKeys {
            p256dh: push.public_key().unwrap(),
            auth: "MDEyMzQ1Njc4OWFiY2RlZg".into(),
        },
    };
    let id = push.save(7, "Firefox", subscription).unwrap();
    assert!(push.deliver(&id, &Local(503)).is_err());
    let reopened = BrowserPush::load(dir.path(), "fixture").unwrap();
    reopened.deliver(&id, &Local(201)).unwrap();
}

#[test]
fn stalled_probe_is_bounded() {
    let url = fixture(|_| {
        std::thread::sleep(Duration::from_secs(11));
        (200, "[]")
    });
    let dir = tempfile::tempdir().unwrap();
    let c = ConnectionSettings::load(&config(&url), dir.path()).unwrap();
    let start = Instant::now();
    assert!(c.test("prowlarr", &json!({})).is_err());
    assert!((7..11).contains(&start.elapsed().as_secs()));
}
