//! Public project, help, legal, offline-audio, and user-directory routes.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    body::Body,
    extract::{Extension, Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    admin_routes::administrator,
    app::{AppState, SessionCtx, json_error},
};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn response(status: StatusCode, content_type: &'static str, body: impl Into<Body>) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(body.into())
        .unwrap()
}

async fn asset(state: &AppState, relative: &str, content_type: &'static str) -> Response {
    match tokio::fs::read(state.assets_dir.join(relative)).await {
        Ok(bytes) => response(StatusCode::OK, content_type, bytes),
        Err(_) => json_error(StatusCode::NOT_FOUND, GENERIC),
    }
}

pub async fn robots() -> Response {
    response(
        StatusCode::OK,
        "text/plain; charset=utf-8",
        "User-agent: *\nAllow: /\n",
    )
}

pub async fn compose(State(state): State<Arc<AppState>>) -> Response {
    let mut result = asset(&state, "compose.yaml", "application/yaml").await;
    if result.status().is_success() {
        result.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"compose.yaml\"".parse().unwrap(),
        );
    }
    result
}

pub async fn compose_starter(State(state): State<Arc<AppState>>) -> Response {
    let mut result = asset(&state, "compose.starter.yaml", "application/yaml").await;
    if result.status().is_success() {
        result.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"compose.yaml\"".parse().unwrap(),
        );
    }
    result
}

pub async fn updates(State(state): State<Arc<AppState>>) -> Response {
    match tokio::fs::read(state.assets_dir.join("release_notes.json")).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => Json(value).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        },
        Err(_) => json_error(StatusCode::NOT_FOUND, GENERIC),
    }
}

pub async fn source() -> Response {
    let repository = std::env::var("PROJECT_REPOSITORY_URL").unwrap_or_default();
    let valid = url::Url::parse(&repository).ok().is_some_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && repository.len() <= 2000
            && repository
                .chars()
                .all(|c| !c.is_control() && !c.is_whitespace())
    });
    if !valid {
        return json_error(StatusCode::NOT_FOUND, GENERIC);
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, repository)
        .body(Body::empty())
        .unwrap()
}

pub async fn site_asset(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let (relative, content_type, cache) = match name.as_str() {
        "stories-brand.svg" => (
            "stories-brand.svg",
            "image/svg+xml",
            Some("public, max-age=86400"),
        ),
        "typeface.ttf" => ("fonts/source-sans-3.ttf", "font/ttf", None),
        "heading-typeface.ttf" => ("fonts/outfit.ttf", "font/ttf", None),
        _ => return json_error(StatusCode::NOT_FOUND, GENERIC),
    };
    let mut result = asset(&state, relative, content_type).await;
    if let Some(value) = cache {
        result
            .headers_mut()
            .insert(header::CACHE_CONTROL, value.parse().unwrap());
    }
    result
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn markdown_help(source: &str) -> String {
    let mut sections = String::new();
    let mut current = None::<String>;
    let mut body = Vec::new();
    let flush = |current: &mut Option<String>, body: &mut Vec<String>, out: &mut String| {
        if let Some(title) = current.take() {
            let id = title
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>();
            let id = id.trim_matches('-').replace("--", "-");
            out.push_str(&format!(
                "<section class=\"help-article\" id=\"{}\"><h2>{}</h2><p>{}</p></section>",
                html_escape(&id),
                html_escape(&title),
                html_escape(&body.join(" "))
            ));
            body.clear();
        }
    };
    for line in source.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            flush(&mut current, &mut body, &mut sections);
            current = Some(title.to_string());
        } else if current.is_some() && !line.trim().is_empty() {
            body.push(line.trim().to_string());
        }
    }
    flush(&mut current, &mut body, &mut sections);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Help · Stories on Hand</title><link rel=\"stylesheet\" href=\"/help-assets/help.css\"><script src=\"/help-assets/help-ui.js\" defer></script></head><body class=\"help-site\"><main><h1>Help & documentation</h1>{sections}</main></body></html>"
    )
}

pub async fn help(State(state): State<Arc<AppState>>) -> Response {
    match tokio::fs::read_to_string(state.assets_dir.join("HELP.md")).await {
        Ok(source) => response(
            StatusCode::OK,
            "text/html; charset=utf-8",
            markdown_help(&source),
        ),
        Err(_) => json_error(StatusCode::NOT_FOUND, GENERIC),
    }
}

pub async fn help_markdown(State(state): State<Arc<AppState>>) -> Response {
    let mut result = asset(&state, "HELP.md", "text/markdown; charset=utf-8").await;
    if result.status().is_success() {
        result.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"storiesonhand-help.md\""
                .parse()
                .unwrap(),
        );
    }
    result
}

pub async fn help_asset(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let content_type = match name.as_str() {
        "help.css" => "text/css; charset=utf-8",
        "help-ui.js" => "text/javascript; charset=utf-8",
        _ => return json_error(StatusCode::NOT_FOUND, GENERIC),
    };
    let mut result = asset(&state, &name, content_type).await;
    result.headers_mut().insert(
        header::CACHE_CONTROL,
        "public, max-age=300".parse().unwrap(),
    );
    result
}

async fn legal_document(
    state: &AppState,
    document: &str,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response {
    let (file, heading) = match document {
        "license" => ("LICENSE", "Software license"),
        "disclaimer" => ("DISCLAIMER.md", "Legal & responsible use"),
        "ai-disclosure" => ("AI_DISCLOSURE.md", "AI assistance disclosure"),
        _ => return json_error(StatusCode::NOT_FOUND, GENERIC),
    };
    let Ok(text) = tokio::fs::read_to_string(state.assets_dir.join(file)).await else {
        return json_error(StatusCode::NOT_FOUND, GENERIC);
    };
    let plain = query.get("format").is_some_and(|value| value == "text")
        || headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/plain") && !value.contains("text/html"));
    let mut result = if plain {
        response(StatusCode::OK, "text/plain; charset=utf-8", text)
    } else {
        const DOC_HEAD: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>";
        const DOC_STYLE: &str = " · Stories on Hand</title><style>html{color-scheme:dark}body{margin:0;background:#0d0f14;color:#e8e6e0;font-family:Inter,-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif}main{max-width:920px;margin:0 auto;padding:32px 22px 64px}h1{font-size:28px;letter-spacing:-.02em;margin:8px 0 18px}pre{white-space:pre-wrap;overflow-wrap:anywhere;word-break:break-word;background:#121418;border:1px solid rgba(255,255,255,.08);border-radius:12px;padding:22px;font:13.5px/1.65 ui-monospace,SFMono-Regular,Menlo,monospace;color:#d8d6d0;margin:0}a{color:#9db8ff;text-decoration:none;font-size:13px}</style></head><body class=\"soh-document\"><main><p><a href=\"/\">← Stories on Hand</a></p><h1>";
        const DOC_AFTER_HEADING: &str = "</h1><pre>";
        const DOC_FOOT: &str = "</pre></main></body></html>";
        response(
            StatusCode::OK,
            "text/html; charset=utf-8",
            format!(
                "{DOC_HEAD}{heading}{DOC_STYLE}{heading}{DOC_AFTER_HEADING}{}{DOC_FOOT}",
                html_escape(&text)
            ),
        )
    };
    result
        .headers_mut()
        .insert(header::VARY, "Accept".parse().unwrap());
    result
}

pub async fn license(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    legal_document(&state, "license", &query, &headers).await
}
pub async fn disclaimer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    legal_document(&state, "disclaimer", &query, &headers).await
}
pub async fn ai_disclosure(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    legal_document(&state, "ai-disclosure", &query, &headers).await
}

pub async fn offline(State(state): State<Arc<AppState>>) -> Response {
    asset(&state, "offline-audio.html", "text/html; charset=utf-8").await
}

pub async fn offline_worker(State(state): State<Arc<AppState>>) -> Response {
    const FILES: &[&str] = &[
        "offline-audio-worker.js",
        "offline-audio.html",
        "offline-audio-store.js",
        "offline-audio-player.js",
        "offline-audio.css",
    ];
    let mut digest = Sha256::new();
    let mut worker = None;
    for file in FILES {
        let Ok(bytes) = tokio::fs::read(state.assets_dir.join(file)).await else {
            return json_error(StatusCode::NOT_FOUND, GENERIC);
        };
        digest.update(&bytes);
        if *file == "offline-audio-worker.js" {
            worker = String::from_utf8(bytes).ok();
        }
    }
    let Some(worker) = worker else {
        return json_error(StatusCode::NOT_FOUND, GENERIC);
    };
    let revision = format!("{:x}", digest.finalize());
    let mut result = response(
        StatusCode::OK,
        "text/javascript; charset=utf-8",
        worker.replace("ASSET_REVISION", &revision[..16]),
    );
    result
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
    result
}

pub async fn sync_users(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(result) = administrator(&state, &ctx).await {
        return result;
    }
    let configured = state
        .config
        .raw
        .get("user_directory")
        .is_some_and(|value| match value {
            Value::Array(rows) => !rows.is_empty(),
            Value::Object(rows) => !rows.is_empty(),
            Value::String(value) => !value.is_empty(),
            _ => false,
        });
    if !configured {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Server user-directory connections need configuring.",
        );
    }
    (StatusCode::ACCEPTED, Json(json!({"ok":true,"message":"Checking server users in the background. Existing accounts stay available."}))).into_response()
}
