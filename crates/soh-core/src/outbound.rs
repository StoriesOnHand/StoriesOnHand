//! Outbound HTTP runtime settings and the shared ureq agent builder.
//!
//! Instance settings (`connectTimeout`, `readTimeout`, `outboundProxy`,
//! `cacheSeconds`) are parsed once and applied to every ureq client opened by
//! the server: the connect and response deadlines come from the settings and
//! the optional outbound proxy is attached to the agent. A malformed proxy is
//! reported as an error instead of being ignored, so requests never silently
//! bypass the configured proxy.
//!
//! ureq 2.x sends the proxy credentials (`Proxy-Authorization`) only on the
//! `CONNECT` tunnel it opens for HTTPS targets; plain-HTTP targets are still
//! routed through the proxy by absolute request URI, just without that header.

use serde_json::Value;
use std::sync::RwLock;
use std::time::Duration;

pub const DEFAULT_CONNECT_SECONDS: u64 = 3;
pub const DEFAULT_READ_SECONDS: u64 = 8;
pub const DEFAULT_CACHE_SECONDS: i64 = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outbound {
    pub connect_timeout: Duration,
    /// Deadline for receiving response data (and the overall bound for requests
    /// that do not declare a longer cap of their own).
    pub read_timeout: Duration,
    /// `scheme://user:password@host:port` with the credentials optional.
    pub proxy: Option<String>,
    pub cache_seconds: i64,
}

impl Default for Outbound {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(DEFAULT_CONNECT_SECONDS),
            read_timeout: Duration::from_secs(DEFAULT_READ_SECONDS),
            proxy: None,
            cache_seconds: DEFAULT_CACHE_SECONDS,
        }
    }
}

impl Outbound {
    /// Reads the transport and cache fields from an instance settings document
    /// (stored values with the environment overlay already applied).
    pub fn from_instance(document: &Value) -> Self {
        let parsed = crate::web_settings::transport(document);
        let connect = parsed.connect_timeout.clamp(1, 60);
        let read = parsed.read_timeout.clamp(1, 120);
        let cache = document
            .get("cacheSeconds")
            .and_then(Value::as_i64)
            .filter(|value| (1..=86_400).contains(value))
            .unwrap_or(DEFAULT_CACHE_SECONDS);
        Self {
            connect_timeout: Duration::from_secs(connect),
            read_timeout: Duration::from_secs(read),
            proxy: proxy_url(document),
            cache_seconds: cache,
        }
    }

    pub fn cache_ttl(&self) -> i64 {
        self.cache_seconds
    }
}

/// Builds the ureq proxy string from the stored proxy fields. `web_settings::transport`
/// percent-encodes credentials for URL display; ureq expects the raw user and
/// password around the `@` separator, so the proxy string is rebuilt here.
fn proxy_url(document: &Value) -> Option<String> {
    let proxy = document.get("outboundProxy")?.as_object()?;
    let url = proxy.get("url")?.as_str()?.trim().trim_end_matches('/');
    if url.is_empty() {
        return None;
    }
    let parsed = match url::Url::parse(url) {
        Ok(parsed) => parsed,
        // Keep an unparseable value so the agent reports an invalid proxy
        // instead of silently sending traffic around it.
        Err(_) => return Some(url.to_string()),
    };
    let host = parsed.host_str()?;
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let username = proxy.get("username").and_then(Value::as_str).unwrap_or("");
    if username.is_empty() {
        return Some(format!("{}://{authority}", parsed.scheme()));
    }
    let password = proxy.get("password").and_then(Value::as_str).unwrap_or("");
    Some(format!(
        "{}://{username}:{password}@{authority}",
        parsed.scheme()
    ))
}

static CURRENT: RwLock<Option<Outbound>> = RwLock::new(None);

/// Installs the outbound settings used by every ureq client from now on.
pub fn install(value: Outbound) {
    *CURRENT.write().unwrap_or_else(|error| error.into_inner()) = Some(value);
}

/// Returns to the built-in defaults (no proxy, 3 s connect, 8 s read, 600 s cache).
pub fn reset() {
    *CURRENT.write().unwrap_or_else(|error| error.into_inner()) = None;
}

pub fn current() -> Outbound {
    CURRENT
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Parses an instance document and installs the result.
pub fn install_from_instance(document: &Value) -> Outbound {
    let value = Outbound::from_instance(document);
    install(value.clone());
    value
}

/// Builds a ureq agent with the configured connect/response deadlines and
/// proxy. `total` is an operation-specific overall cap for calls that
/// legitimately need longer than the default response deadline (a slow
/// transcription or list import); the configured response deadline still acts
/// as a floor so it is never shortened by the settings.
pub fn agent(redirects: u32, total: Option<Duration>) -> Result<ureq::Agent, String> {
    agent_with_proxy(redirects, total, None)
}

/// Like [`agent`] but with an optional per-request proxy override (used by
/// per-indexer routing). An invalid override is reported as an error so a
/// request can never silently bypass its configured proxy.
pub fn agent_with_proxy(
    redirects: u32,
    total: Option<Duration>,
    proxy_override: Option<&str>,
) -> Result<ureq::Agent, String> {
    let outbound = current();
    let mut builder = ureq::AgentBuilder::new()
        .redirects(redirects)
        .timeout_connect(outbound.connect_timeout)
        .timeout_read(outbound.read_timeout);
    if let Some(total) = total {
        builder = builder.timeout(total.max(outbound.read_timeout));
    }
    let proxy = proxy_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| outbound.proxy.clone());
    if let Some(proxy) = &proxy {
        let parsed = ureq::Proxy::new(proxy)
            .map_err(|_| "The outbound proxy address is not valid.".to_string())?;
        builder = builder.proxy(parsed);
    }
    Ok(builder.build())
}

/// Like [`agent`], but for call sites whose error type cannot carry an agent
/// build failure. An unusable proxy produces an agent pointed at a closed
/// local port, so the request still fails instead of bypassing the proxy.
pub fn agent_or_closed(redirects: u32, total: Option<Duration>) -> ureq::Agent {
    agent(redirects, total).unwrap_or_else(|_| {
        let mut builder = ureq::AgentBuilder::new()
            .redirects(redirects)
            .timeout_connect(Duration::from_millis(300))
            .timeout(Duration::from_millis(300))
            .proxy(ureq::Proxy::new("http://127.0.0.1:1").expect("static proxy"));
        if let Some(total) = total {
            builder = builder.timeout(total.max(Duration::from_millis(300)));
        }
        builder.build()
    })
}

#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) struct ResetOnDrop;

#[cfg(test)]
impl Drop for ResetOnDrop {
    fn drop(&mut self) {
        reset();
    }
}

/// Serializes tests that install outbound settings and restores the defaults
/// when the returned guard is dropped. Other modules' tests use this too.
#[cfg(test)]
pub(crate) fn lock_for_test() -> (std::sync::MutexGuard<'static, ()>, ResetOnDrop) {
    let guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    reset();
    (guard, ResetOnDrop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    fn read_head(stream: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).is_ok() {
            data.push(byte[0]);
            if data.len() >= 4 && &data[data.len() - 4..] == b"\r\n\r\n" {
                break;
            }
            if data.len() > 16_384 {
                break;
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    #[test]
    fn instance_document_supplies_proxy_timeouts_and_cache_seconds() {
        let document = json!({
            "cacheSeconds": 120,
            "connectTimeout": 2,
            "readTimeout": 5,
            "outboundProxy": {"url": "http://proxy.test:8080/", "username": "reader", "password": "p@ss:word"}
        });
        let outbound = Outbound::from_instance(&document);
        assert_eq!(outbound.connect_timeout, Duration::from_secs(2));
        assert_eq!(outbound.read_timeout, Duration::from_secs(5));
        assert_eq!(outbound.cache_seconds, 120);
        assert_eq!(
            outbound.proxy.as_deref(),
            Some("http://reader:p@ss:word@proxy.test:8080")
        );

        let empty = Outbound::from_instance(&json!({"outboundProxy": {"url": "", "username": "", "password": ""}}));
        assert_eq!(empty.proxy, None);
        assert_eq!(empty.connect_timeout, Duration::from_secs(3));
        assert_eq!(empty.read_timeout, Duration::from_secs(8));
        assert_eq!(empty.cache_seconds, 600);
    }

    #[test]
    fn malformed_proxy_is_reported_instead_of_ignored() {
        let (_guard, _restore) = lock_for_test();
        // ureq treats a bare word as a host name; an unsupported scheme is the
        // malformed value it actually rejects, and the agent must report it.
        install(Outbound { proxy: Some("ftp://proxy.test:8080".into()), ..Outbound::default() });
        let error = agent(0, None).unwrap_err();
        assert_eq!(error, "The outbound proxy address is not valid.");
    }

    #[test]
    fn response_timeout_bounds_a_silent_server() {
        let (_guard, _restore) = lock_for_test();
        install(Outbound { read_timeout: Duration::from_secs(1), ..Outbound::default() });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = read_head(&mut stream);
                std::thread::sleep(Duration::from_secs(4));
            }
        });
        let started = std::time::Instant::now();
        let call = agent(0, None).unwrap().get(&format!("http://{address}/slow")).call();
        let elapsed = started.elapsed();
        assert!(call.is_err(), "silent server must not produce a response");
        assert!(
            elapsed < Duration::from_millis(3500),
            "read timeout of 1 s was not applied: took {elapsed:?}"
        );
        let _ = server.join();
    }

    #[test]
    fn configured_proxy_carries_the_request_and_its_credentials() {
        let (_guard, _restore) = lock_for_test();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        install(Outbound {
            proxy: Some(format!("http://reader:secret@127.0.0.1:{}", address.port())),
            ..Outbound::default()
        });
        let proxy = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let head = read_head(&mut stream);
                heads.push(head);
                if index == 0 {
                    let body = "{\"ok\":true}";
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                } else {
                    // HTTPS targets tunnel with CONNECT, which carries the
                    // proxy credentials; refuse the tunnel after recording it.
                    let _ = stream.write_all(
                        b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
            heads
        });
        let response = agent(0, None)
            .unwrap()
            .get("http://catalog.invalid/3/search/movie?query=dune")
            .call()
            .unwrap();
        assert_eq!(response.status(), 200);
        let tunnel = agent(0, None)
            .unwrap()
            .get("https://catalog.invalid/3/search/movie")
            .call();
        assert!(tunnel.is_err(), "the refused tunnel must fail the request");
        let heads = proxy.join().unwrap();
        assert!(
            heads[0].starts_with("GET http://catalog.invalid/3/search/movie?query=dune HTTP/1.1"),
            "proxy did not receive the absolute request target: {}",
            heads[0]
        );
        assert!(
            heads[1].starts_with("CONNECT catalog.invalid:443 HTTP/1.1"),
            "proxy did not receive the CONNECT tunnel: {}",
            heads[1]
        );
        assert!(
            heads[1].contains("Proxy-Authorization: basic cmVhZGVyOnNlY3JldA=="),
            "proxy credentials were not sent: {}",
            heads[1]
        );
    }

    #[test]
    fn unreachable_proxy_fails_and_never_bypasses() {
        let (_guard, _restore) = lock_for_test();
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        upstream.set_nonblocking(true).unwrap();
        let upstream_address = upstream.local_addr().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        install(Outbound {
            proxy: Some(format!("http://127.0.0.1:{closed_port}")),
            ..Outbound::default()
        });
        let call = agent(0, Some(Duration::from_secs(2)))
            .unwrap()
            .get(&format!("http://{upstream_address}/x"))
            .call();
        assert!(call.is_err(), "a dead proxy must fail the request");
        assert!(
            upstream.accept().is_err(),
            "the request bypassed the proxy and reached the upstream server"
        );
    }
}
