//! Live-event feed analogue for the Sonarr/Radarr v3 surface (parity row 151).
//!
//! Bazarr keeps its library in sync from Sonarr/Radarr through two channels:
//! read-only `/api/v3` REST reads plus the server's SignalR event feed for live
//! updates. This module supplies the second channel as a read-only broadcast of
//! library-change events, authenticated with the same SOH API key as `/api/v3`.
//!
//! Two wire transports are accepted so both Bazarr client generations can
//! subscribe to a Stories on Hand server:
//!
//! * **SignalR JSON hub protocol** (`/signalr/messages`): `POST .../negotiate`,
//!   WebSocket upgrade, the `{"protocol":"json","version":1}` handshake and
//!   `receiveMessage` invocations carrying `{"name","body":{...}}` events. This
//!   is what Bazarr's `signalrcore` client (Sonarr/Radarr v4) consumes.
//! * **Legacy ASP.NET SignalR 1.5 transport** (`/signalr`): `GET .../negotiate`
//!   answering `TryWebSockets: true` and a `ConnectionToken`, WebSocket upgrade
//!   on `.../connect`, `GET .../start`, and `{"C","M":[{"H":"","M":"<event>","A":[...]}]}`
//!   frames. This is what Bazarr's legacy python client consumes when
//!   `/api/v3/system/status` reports a 0.x/2.x/3.x version (SOH reports `0.1.0`).
//!
//! The feed is read-only: hub method invocations from clients are answered with
//! a read-only error completion and never dispatched. Event payloads are the
//! Sonarr/Radarr `{"name":"movie"|"series"|"episode","body":{"action":"updated"|
//! "deleted","resource":{...}}}` shape Bazarr's `feed_queue`/`dispatcher`
//! expect, where `resource` is the same object `/api/v3/movie/{id}` or
//! `/api/v3/series/{id}` serves.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use rand::RngCore;
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast::error::RecvError;

use crate::app::AppState;

/// SignalR JSON hub protocol record separator.
const RECORD_SEPARATOR: char = '\u{1e}';
/// Upper bound for a single client WebSocket frame or fragmented message.
const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Interval of server keep-alive frames (SignalR JSON ping / legacy `{}`).
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// Fixed GUID appended to `Sec-WebSocket-Key` when computing the accept token.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedMode {
    /// ASP.NET Core SignalR JSON hub protocol (`/signalr/messages`).
    JsonHub,
    /// Legacy ASP.NET SignalR 1.5 transport (`/signalr/connect`).
    Legacy,
}

fn key_from(headers: &HeaderMap, params: &HashMap<String, String>) -> String {
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| {
            params
                .get("access_token")
                .or_else(|| params.get("apikey"))
                .cloned()
        })
        .unwrap_or_default()
}

fn authorize(state: &AppState, headers: &HeaderMap, params: &HashMap<String, String>) -> Result<(), Response> {
    let key = key_from(headers, params);
    if key.trim().is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "API key required.", "error": "Unauthorized"})),
        )
            .into_response());
    }
    let authorized = state
        .db
        .read()
        .ok()
        .and_then(|conn| soh_core::api_keys::verify(&conn, key.trim()).ok().flatten())
        .is_some();
    if authorized {
        return Ok(());
    }
    Err((
        StatusCode::UNAUTHORIZED,
        Json(json!({"message": "Invalid API key.", "error": "Unauthorized"})),
    )
        .into_response())
}

fn query_params(raw: Option<&str>) -> HashMap<String, String> {
    url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .into_owned()
        .collect()
}

fn connection_token() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `POST /signalr/messages/negotiate` (and `POST /signalr/negotiate`): version-1
/// negotiate answer advertising the WebSocket transport SignalR JSON frames.
pub async fn negotiate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    let connection = connection_token();
    Json(json!({
        "negotiateVersion": 1,
        "connectionId": connection,
        "connectionToken": connection,
        "availableTransports": [
            {"transport": "WebSockets", "transferFormats": ["Text", "Binary"]}
        ]
    }))
    .into_response()
}

/// `GET /signalr/negotiate`: ASP.NET SignalR 1.5 negotiate answer for Bazarr's
/// legacy python client. It advertises WebSockets so the client upgrades rather
/// than falling back to long polling.
pub async fn legacy_negotiate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    let connection = connection_token();
    Json(json!({
        "Url": "/signalr",
        "ConnectionToken": connection,
        "ConnectionId": connection,
        "KeepAliveTimeout": 20.0,
        "DisconnectTimeout": 30.0,
        "ConnectionTimeout": 110.0,
        "TryWebSockets": true,
        "ProtocolVersion": "1.5",
        "TransportConnectTimeout": 5.0,
        "LongPollDelay": 0.0
    }))
    .into_response()
}

/// `GET /signalr/start`: legacy client handshake step after `connect`.
pub async fn legacy_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    Json(json!({"Response": "started"})).into_response()
}

/// `GET /signalr/messages`: modern SignalR JSON hub WebSocket endpoint.
pub async fn hub(State(state): State<Arc<AppState>>, request: Request) -> Response {
    upgrade(state, request, FeedMode::JsonHub).await
}

/// `GET /signalr/connect`: legacy SignalR 1.5 WebSocket endpoint.
pub async fn legacy_connect(State(state): State<Arc<AppState>>, request: Request) -> Response {
    upgrade(state, request, FeedMode::Legacy).await
}

async fn upgrade(state: Arc<AppState>, mut request: Request, mode: FeedMode) -> Response {
    let params = query_params(request.uri().query());
    if let Err(response) = authorize(&state, request.headers(), &params) {
        return response;
    }
    let header_value = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let connection = header_value("connection");
    let upgrade_header = header_value("upgrade");
    let version = header_value("sec-websocket-version");
    let key = match request.headers().get("sec-websocket-key").and_then(|value| value.to_str().ok()) {
        Some(key) => key.trim().to_string(),
        None => String::new(),
    };
    let wants_upgrade = connection.split(',').any(|part| part.trim() == "upgrade")
        && upgrade_header == "websocket"
        && version.trim() == "13"
        && !key.is_empty();
    if !wants_upgrade {
        return (
            StatusCode::UPGRADE_REQUIRED,
            [(header::UPGRADE, "websocket")],
            Json(json!({"message": "A WebSocket upgrade is required."})),
        )
            .into_response();
    }

    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    let accept = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());

    let on_upgrade = hyper::upgrade::on(&mut request);
    let connection_id = params
        .get("connectionToken")
        .or_else(|| params.get("id"))
        .cloned()
        .unwrap_or_default();
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let io = hyper_util::rt::TokioIo::new(upgraded);
                serve_feed(io, state, mode, connection_id).await;
            }
            Err(error) => tracing::debug!(%error, "signalr websocket upgrade failed"),
        }
    });

    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header("sec-websocket-accept", accept)
        .body(Body::empty())
        .expect("static 101 response is valid")
}

enum Inbound {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

async fn serve_feed<S>(io: S, state: Arc<AppState>, mode: FeedMode, connection_id: String)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(io);
    let (inbound_tx, mut inbound_rx) = tokio::sync::mpsc::channel::<Inbound>(16);
    tokio::spawn(async move {
        let mut fragments: Vec<u8> = Vec::new();
        loop {
            match read_frame(&mut reader).await {
                Ok(Some((fin, opcode, payload))) => match opcode {
                    0x1 | 0x0 => {
                        if fragments.len() + payload.len() > MAX_FRAME_BYTES {
                            let _ = inbound_tx.send(Inbound::Close).await;
                            break;
                        }
                        fragments.extend_from_slice(&payload);
                        if fin {
                            let text = String::from_utf8_lossy(&fragments).into_owned();
                            fragments.clear();
                            if inbound_tx.send(Inbound::Text(text)).await.is_err() {
                                break;
                            }
                        }
                    }
                    0x8 => {
                        let _ = inbound_tx.send(Inbound::Close).await;
                        break;
                    }
                    0x9 => {
                        if inbound_tx.send(Inbound::Ping(payload)).await.is_err() {
                            break;
                        }
                    }
                    _ => {}
                },
                Ok(None) | Err(_) => {
                    let _ = inbound_tx.send(Inbound::Close).await;
                    break;
                }
            }
        }
    });

    let mut receiver = state.library_events.subscribe();
    let mut handshake_done = mode == FeedMode::Legacy;
    let mut pending = String::new();
    let mut keepalive = tokio::time::interval(KEEP_ALIVE);
    keepalive.tick().await;

    loop {
        tokio::select! {
            inbound = inbound_rx.recv() => {
                match inbound {
                    Some(Inbound::Text(text)) if mode == FeedMode::JsonHub => {
                        pending.push_str(&text);
                        while let Some(index) = pending.find(RECORD_SEPARATOR) {
                            let record: String = pending.drain(..=index).collect();
                            let record = record.trim_end_matches(RECORD_SEPARATOR);
                            if record.trim().is_empty() {
                                continue;
                            }
                            let Ok(message) = serde_json::from_str::<Value>(record) else {
                                let _ = write_text(&mut writer, "{\"error\":\"Invalid hub message.\"}\u{1e}").await;
                                let _ = write_frame(&mut writer, 0x8, &[0x03, 0xea]).await;
                                return;
                            };
                            if !handshake_done {
                                let protocol_ok = message.get("protocol").and_then(Value::as_str) == Some("json");
                                let version_ok = message.get("version").and_then(Value::as_u64) == Some(1);
                                if protocol_ok && version_ok {
                                    handshake_done = true;
                                    if write_text(&mut writer, "{}\u{1e}").await.is_err() {
                                        return;
                                    }
                                } else {
                                    let _ = write_text(
                                        &mut writer,
                                        "{\"error\":\"Only the JSON hub protocol (version 1) is supported.\"}\u{1e}",
                                    ).await;
                                    let _ = write_frame(&mut writer, 0x8, &[0x03, 0xea]).await;
                                    return;
                                }
                                continue;
                            }
                            match message.get("type").and_then(Value::as_u64) {
                                // Client keep-alive ping: server keep-alive is independent.
                                Some(6) => {}
                                // Hub method invocation: this feed is read-only.
                                Some(1) => {
                                    if let Some(invocation_id) = message.get("invocationId") {
                                        let completion = json!({
                                            "type": 3,
                                            "invocationId": invocation_id,
                                            "error": "The Stories on Hand live-event feed is read-only."
                                        });
                                        if write_text(&mut writer, &format!("{completion}\u{1e}")).await.is_err() {
                                            return;
                                        }
                                    }
                                }
                                Some(7) => {
                                    let _ = write_frame(&mut writer, 0x8, &[0x03, 0xe8]).await;
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Inbound::Text(_)) => {}
                    Some(Inbound::Ping(payload)) => {
                        if write_frame(&mut writer, 0xa, &payload).await.is_err() {
                            return;
                        }
                    }
                    Some(Inbound::Close) | None => {
                        let _ = write_frame(&mut writer, 0x8, &[0x03, 0xe8]).await;
                        return;
                    }
                }
            }
            event = receiver.recv() => {
                match event {
                    Ok(event) => {
                        if !handshake_done {
                            continue;
                        }
                        let text = match mode {
                            FeedMode::JsonHub => {
                                let invocation = json!({
                                    "type": 1,
                                    "target": "receiveMessage",
                                    "arguments": [event]
                                });
                                format!("{invocation}\u{1e}")
                            }
                            FeedMode::Legacy => {
                                let name = event.get("name").and_then(Value::as_str).unwrap_or("");
                                json!({
                                    "C": connection_id,
                                    "M": [{"H": "", "M": name, "A": [event]}]
                                })
                                .to_string()
                            }
                        };
                        if write_text(&mut writer, &text).await.is_err() {
                            return;
                        }
                    }
                    // Slow subscriber: drop missed events like SignalR does; the
                    // client reconnects and re-syncs over /api/v3.
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                }
            }
            _ = keepalive.tick() => {
                if !handshake_done {
                    continue;
                }
                let text = match mode {
                    FeedMode::JsonHub => "{\"type\":6}\u{1e}".to_string(),
                    FeedMode::Legacy => "{}".to_string(),
                };
                if write_text(&mut writer, &text).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<Option<(bool, u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match reader.read_exact(&mut head).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    let length = match head[1] & 0x7f {
        126 => {
            let mut bytes = [0u8; 2];
            reader.read_exact(&mut bytes).await?;
            u16::from_be_bytes(bytes) as usize
        }
        127 => {
            let mut bytes = [0u8; 8];
            reader.read_exact(&mut bytes).await?;
            let length = u64::from_be_bytes(bytes);
            if length > MAX_FRAME_BYTES as u64 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "WebSocket frame too large"));
            }
            length as usize
        }
        other => other as usize,
    };
    if length > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "WebSocket frame too large"));
    }
    let mut mask = [0u8; 4];
    if masked {
        reader.read_exact(&mut mask).await?;
    }
    let mut payload = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut payload).await?;
    }
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    Ok(Some((fin, opcode, payload)))
}

async fn write_text<W: AsyncWrite + Unpin>(writer: &mut W, text: &str) -> std::io::Result<()> {
    write_frame(writer, 0x1, text.as_bytes()).await
}

async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0f));
    let length = payload.len();
    if length < 126 {
        header.push(length as u8);
    } else if length <= 65_535 {
        header.push(126);
        header.extend_from_slice(&(length as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(length as u64).to_be_bytes());
    }
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

/// Broadcast a library-change event to every connected feed subscriber.
/// Returns the number of subscribers that received it (0 when nobody is
/// listening yet, which is not an error).
pub fn publish_library_event(state: &AppState, event: Value) -> usize {
    state.library_events.send(event).unwrap_or(0)
}
