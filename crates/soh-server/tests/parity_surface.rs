use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use serde::Deserialize;
use serde_json::{Map, json};
use soh_core::{
    Db,
    auth::{now_secs, owner_token_hash},
    config::Config,
    session::{COOKIE_NAME, SessionCodec},
};
use soh_server::app::{AppState, now_unix, router};
use tower::ServiceExt;

const ROUTES_JSON: &str = include_str!("../../../docs/routes.json");
const SECRET: &str = "parity-surface-session-secret-0123456789";
const PUBLIC_URL: &str = "https://stories.example.test";
const OWNER_TOKEN: &str = "parity-owner-session";
const GENERIC_UNAVAILABLE: &str = "The requested page or operation is unavailable.";

// Python exposes these as individual rules, while Axum intentionally dispatches
// them through one operation parameter. Entries remain subject to the HTTP
// assertion below; this list documents intentional shape differences, not gaps.
const DYNAMIC_ROUTE_ALLOWLIST: &[(&str, &str, &str)] = &[
    // Search is handled by the shared job-control operation route.
    (
        "/api/admin/jobs/<int:identity>/search",
        "/api/admin/jobs/{identity}/{operation}",
        "search uses the shared job-control operation route",
    ),
    // Selection is handled by the shared job-control operation route.
    (
        "/api/admin/jobs/<int:identity>/select",
        "/api/admin/jobs/{identity}/{operation}",
        "select uses the shared job-control operation route",
    ),
    // Recovery is handled by the shared job-control operation route.
    (
        "/api/admin/jobs/<int:identity>/recover",
        "/api/admin/jobs/{identity}/{operation}",
        "recover uses the shared job-control operation route",
    ),
];

// Genuine parity gaps stay visible here until the Rust router implements them.
const KNOWN_MISSING: &[(&str, &str)] = &[
    ("/api/admin/guides", "GET"),
    ("/api/admin/manual-import", "POST"),
    ("/api/plex-watchlist", "POST"),
    ("/api/admin/subtitles/translation", "GET"),
];

#[derive(Debug, Deserialize)]
struct PythonRule {
    module: String,
    #[allow(dead_code)]
    blueprint: String,
    rule: String,
    methods: Vec<String>,
    #[allow(dead_code)]
    func: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Surface {
    Api,
    Page,
    Static,
}

fn surface(rule: &PythonRule) -> Surface {
    if rule.rule.starts_with("/api") {
        Surface::Api
    } else if rule.module == "app" && rule.func == "index" {
        Surface::Page
    } else {
        Surface::Static
    }
}

/// Convert either Flask (`<int:id>`, `<path:name>`, `<name>`) or Axum
/// (`{id}`) parameters to stable test values suitable for matching the router.
fn concrete_path(pattern: &str) -> String {
    let mut output = String::with_capacity(pattern.len());
    let bytes = pattern.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let (open, close) = match bytes[cursor] {
            b'<' => (b'<', b'>'),
            b'{' => (b'{', b'}'),
            _ => {
                output.push(bytes[cursor] as char);
                cursor += 1;
                continue;
            }
        };
        let Some(relative_end) = bytes[cursor + 1..].iter().position(|byte| *byte == close) else {
            output.push(open as char);
            cursor += 1;
            continue;
        };
        let end = cursor + 1 + relative_end;
        let token = &pattern[cursor + 1..end];
        let name = token.rsplit(':').next().unwrap_or(token);
        let value = if token.starts_with("int:")
            || matches!(
                name,
                "identity"
                    | "catalog_id"
                    | "chapter"
                    | "exception_id"
                    | "folder_id"
                    | "grant_id"
                    | "job_id"
                    | "number"
                    | "ordinal"
                    | "position"
                    | "shelf"
            ) {
            "1"
        } else if name == "file" || name == "name" && pattern.contains("opds") {
            "test.epub"
        } else if name == "extension" {
            "epub"
        } else if name == "action" {
            if token.starts_with("any(") {
                "apply"
            } else {
                "test"
            }
        } else if name == "operation" {
            pattern
                .rsplit('/')
                .next()
                .filter(|part| !part.starts_with('<') && !part.starts_with('{'))
                .unwrap_or("test")
        } else if token.starts_with("path:") {
            "unknown"
        } else {
            "test"
        };
        output.push_str(value);
        cursor = end + 1;
    }
    output
}

struct Harness {
    app: Router,
    cookie: String,
    _dir: tempfile::TempDir,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    for (name, contents) in [
        ("index.html", "<!doctype html><title>Stories</title>"),
        ("app.js", "console.log('stories')"),
        (
            "service-worker.js",
            "self.addEventListener('fetch', () => {})",
        ),
        ("brand.css", ":root{}"),
        ("stories-mark.png", "fixture"),
        ("stories-wordmark.png", "fixture"),
        ("stories-icon.png", "fixture"),
    ] {
        std::fs::write(assets.join(name), contents).unwrap();
    }

    let db = Db::open(dir.path().join("gather.sqlite3")).unwrap();
    db.write(|conn| {
        soh_core::schema::migrate(conn)?;
        conn.execute(
            "INSERT OR REPLACE INTO owner_session(token_hash,created,seen) VALUES(?,?,?)",
            rusqlite::params![owner_token_hash(OWNER_TOKEN), now_secs(), now_secs()],
        )?;
        Ok(())
    })
    .unwrap();
    let config = Config::from_value(json!({
        "public_url": PUBLIC_URL,
        "session_secret": SECRET,
        "owner": {"username":"owner", "password_hash":"scrypt:32768:8:1$salt$abcd"},
        "data_dir": dir.path(),
        "engine": {},
    }))
    .unwrap();
    let app = router(AppState::new(config, db, assets));
    let mut session = Map::new();
    session.insert("user_id".into(), json!(1));
    session.insert("owner_session".into(), json!(OWNER_TOKEN));
    session.insert("csrf".into(), json!("parity-csrf"));
    let cookie = format!(
        "{COOKIE_NAME}={}",
        SessionCodec::new(SECRET).encode(&session, now_unix())
    );
    Harness {
        app,
        cookie,
        _dir: dir,
    }
}

async fn send(h: &Harness, method: &str, path: &str) -> (StatusCode, String, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "stories.example.test")
        .header(header::COOKIE, &h.cookie)
        .header(header::ACCEPT, "text/html,application/json");
    if !matches!(method, "GET" | "HEAD" | "OPTIONS") {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, PUBLIC_URL)
            .header("x-csrf-token", "parity-csrf");
    }
    let response = h
        .app
        .clone()
        .oneshot(request.body(Body::from("{}")).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        content_type,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

#[tokio::test]
async fn python_route_inventory_has_rust_surface_parity() {
    let rules: Vec<PythonRule> = serde_json::from_str(ROUTES_JSON).unwrap();
    assert_eq!(
        rules.len(),
        408,
        "route inventory changed; review its surface classification"
    );
    for (python_rule, _rust_pattern, _rationale) in DYNAMIC_ROUTE_ALLOWLIST {
        assert!(
            rules.iter().any(|rule| rule.rule == *python_rule),
            "stale dynamic-route allowlist entry: {python_rule}"
        );
    }
    let h = harness();
    let mut totals = [0usize; 3];
    let mut missing = Vec::new();
    let mut unexpected_known = Vec::new();

    for rule in &rules {
        let category = surface(rule);
        totals[category as usize] += 1;
        match category {
            Surface::Api => {
                let path = concrete_path(&rule.rule);
                for method in &rule.methods {
                    let (status, _, body) = send(&h, method, &path).await;
                    let absent = status == StatusCode::METHOD_NOT_ALLOWED
                        || (status == StatusCode::NOT_FOUND && body.contains(GENERIC_UNAVAILABLE));
                    let key = (rule.rule.as_str(), method.as_str());
                    if absent {
                        if KNOWN_MISSING.contains(&key) {
                            missing.push(format!("{method} {} (known)", rule.rule));
                        } else {
                            missing.push(format!("{method} {}", rule.rule));
                        }
                    } else if KNOWN_MISSING.contains(&key) {
                        unexpected_known.push(format!("{method} {}", rule.rule));
                    }
                }
            }
            Surface::Page => {
                for method in &rule.methods {
                    let path = concrete_path(&rule.rule);
                    let (status, content_type, body) = send(&h, method, &path).await;
                    assert_eq!(status, StatusCode::OK, "SPA page {method} {}", rule.rule);
                    assert!(
                        content_type.starts_with("text/html"),
                        "SPA page returned {content_type}: {}",
                        rule.rule
                    );
                    assert!(
                        body.contains("<title>Stories</title>"),
                        "SPA shell missing for {}",
                        rule.rule
                    );
                }
            }
            Surface::Static => {}
        }
    }

    // Static files owned by this server (standalone demo/public-site rules in
    // the inventory are separate Python applications, not `router(state)`).
    for path in [
        "/health",
        "/assets/app.js",
        "/brand-assets/brand.css",
        "/brand-assets/stories-mark.png",
        "/brand-assets/stories-wordmark.png",
        "/brand-assets/stories-icon.png",
        "/service-worker.js",
    ] {
        let (status, _, _) = send(&h, "GET", path).await;
        assert_eq!(status, StatusCode::OK, "static/public endpoint {path}");
    }

    missing.sort();
    missing.dedup();
    unexpected_known.sort();
    unexpected_known.dedup();
    println!(
        "route parity summary: api={} page={} static={} missing={} allowlist={}",
        totals[Surface::Api as usize],
        totals[Surface::Page as usize],
        totals[Surface::Static as usize],
        missing.len(),
        DYNAMIC_ROUTE_ALLOWLIST.len(),
    );
    for entry in &missing {
        println!("MISSING {entry}");
    }
    assert!(
        unexpected_known.is_empty(),
        "remove implemented entries from KNOWN_MISSING: {unexpected_known:#?}"
    );
    let unexpected_missing: Vec<_> = missing
        .iter()
        .filter(|entry| !entry.ends_with("(known)"))
        .collect();
    assert!(
        unexpected_missing.is_empty(),
        "missing API routes:\n{}",
        unexpected_missing
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn normalizes_flask_and_axum_route_parameters() {
    assert_eq!(
        concrete_path("/api/catalog/<int:identity>/book/<edition>/<int:chapter>"),
        "/api/catalog/1/book/test/1"
    );
    assert_eq!(
        concrete_path("/api/opds/{identity}/{file}"),
        "/api/opds/1/test.epub"
    );
    assert_eq!(concrete_path("/login/<path:legacy>"), "/login/unknown");
}
