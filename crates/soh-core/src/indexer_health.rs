//! Per-indexer health and recent search history backed by Prowlarr.
//!
//! Prowlarr remains the indexer owner (see docs/PARITY.md); this module reads
//! its indexer list, indexer status and bounded history so the admin view can
//! surface disabled indexers and failures without storing indexer credentials.

use std::io::Read;
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexerHealthError {
    Unconfigured,
    Service(String),
}
impl IndexerHealthError {
    pub fn message(&self) -> &str {
        match self {
            Self::Unconfigured => "Connect Prowlarr to view indexer health.",
            Self::Service(message) => message,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Unconfigured => 400,
            Self::Service(_) => 503,
        }
    }
}

pub trait IndexerTransport: Send + Sync {
    fn get(&self, path: &str) -> Result<Vec<u8>, IndexerHealthError>;
}

pub struct ProwlarrIndexerTransport {
    base: String,
    api_key: String,
}
impl ProwlarrIndexerTransport {
    pub fn new(base: &str, api_key: &str) -> Result<Self, IndexerHealthError> {
        let base = base.trim().trim_end_matches('/').to_string();
        let parsed = url::Url::parse(&base).map_err(|_| IndexerHealthError::Unconfigured)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || api_key.trim().is_empty()
            || api_key.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
        {
            return Err(IndexerHealthError::Unconfigured);
        }
        Ok(Self {
            base,
            api_key: api_key.trim().to_string(),
        })
    }
}
impl IndexerTransport for ProwlarrIndexerTransport {
    fn get(&self, path: &str) -> Result<Vec<u8>, IndexerHealthError> {
        let agent = crate::outbound::agent(0, Some(Duration::from_secs(12))).map_err(|_| {
            IndexerHealthError::Service("Prowlarr indexer health is unavailable.".into())
        })?;
        let response = agent
            .get(&format!("{}/{}", self.base, path.trim_start_matches('/')))
            .set("X-Api-Key", &self.api_key)
            .call()
            .map_err(|_| {
                IndexerHealthError::Service("Prowlarr indexer health is unavailable.".into())
            })?;
        if response.status() != 200 {
            return Err(IndexerHealthError::Service(
                "Prowlarr indexer health is unavailable.".into(),
            ));
        }
        let mut reader = response.into_reader().take(4_000_001);
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut body).map_err(|_| {
            IndexerHealthError::Service("Prowlarr indexer health is unavailable.".into())
        })?;
        if body.len() > 4_000_000 {
            return Err(IndexerHealthError::Service(
                "Prowlarr returned too much indexer data.".into(),
            ));
        }
        Ok(body)
    }
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn non_empty(value: Option<&Value>) -> Option<String> {
    let text = text(value);
    if text.is_empty() || text == "null" {
        None
    } else {
        Some(text)
    }
}

/// Parse Prowlarr indexer, status and history payloads into a bounded view.
/// History is optional: a failing history endpoint still reports indexer state.
pub fn summarize(
    indexers: &Value,
    statuses: Option<&Value>,
    history: Option<&Value>,
) -> Result<Vec<Value>, IndexerHealthError> {
    let rows = indexers.as_array().ok_or_else(|| {
        IndexerHealthError::Service("Prowlarr returned an invalid indexer list.".into())
    })?;
    if rows.len() > 1000 {
        return Err(IndexerHealthError::Service(
            "Prowlarr returned too many indexers.".into(),
        ));
    }
    let status_rows = statuses
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let history_rows = history
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut items = Vec::new();
    for row in rows.iter().take(500) {
        let Some(id) = row.get("id").and_then(Value::as_i64).filter(|v| *v > 0) else {
            continue;
        };
        let name = {
            let raw = text(row.get("name"));
            if raw.is_empty() {
                format!("Indexer {id}")
            } else {
                raw.chars().take(120).collect()
            }
        };
        let enable = row
            .get("enable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let protocol = text(row.get("protocol"));
        let status = status_rows.iter().find(|entry| {
            entry.get("indexerId").and_then(Value::as_i64) == Some(id)
        });
        let disabled_till = status.and_then(|s| non_empty(s.get("disabledTill")));
        let most_recent_failure = status.and_then(|s| non_empty(s.get("mostRecentFailure")));
        let initial_failure = status.and_then(|s| non_empty(s.get("initialFailure")));
        let escalation = status
            .and_then(|s| s.get("escalationLevel").and_then(Value::as_i64))
            .unwrap_or(0);
        let mut successes = 0i64;
        let mut failures = 0i64;
        let mut recent_failures = 0i64;
        let mut last_failure_at: Option<String> = None;
        for entry in history_rows {
            if entry.get("indexerId").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if entry.get("successful").and_then(Value::as_bool) == Some(true) {
                successes += 1;
                continue;
            }
            failures += 1;
            recent_failures += 1;
            if last_failure_at.is_none() {
                last_failure_at = non_empty(entry.get("date"));
            }
        }
        let disabled = !enable;
        let state = if disabled {
            "disabled"
        } else if disabled_till.is_some() || escalation > 0 || failures >= 3 && successes == 0 {
            "error"
        } else if most_recent_failure.is_some() || failures > 0 {
            "warning"
        } else {
            "ok"
        };
        items.push(json!({
            "id": id,
            "name": name,
            "protocol": protocol.chars().take(40).collect::<String>(),
            "enable": enable,
            "state": state,
            "healthy": state == "ok",
            "disabled": disabled,
            "disabledTill": disabled_till,
            "mostRecentFailure": most_recent_failure,
            "initialFailure": initial_failure,
            "escalationLevel": escalation.max(0),
            "successes": successes,
            "failures": failures,
            "recentFailures": recent_failures,
            "lastFailureAt": last_failure_at,
        }));
    }
    Ok(items)
}

/// Fetch and summarize indexer health from a Prowlarr transport.
pub fn fetch_health(transport: &dyn IndexerTransport) -> Result<Value, IndexerHealthError> {
    let indexers: Value = serde_json::from_slice(&transport.get("/api/v1/indexer")?)
        .map_err(|_| IndexerHealthError::Service("Prowlarr returned invalid indexer data.".into()))?;
    let status_body = transport.get("/api/v1/indexerstatus").ok();
    let statuses: Option<Value> =
        status_body.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let history_body = transport
        .get("/api/v1/history?page=1&pageSize=100&sortKey=date&sortDirection=descending")
        .ok();
    let history: Option<Value> =
        history_body.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let items = summarize(&indexers, statuses.as_ref(), history.as_ref())?;
    let disabled = items
        .iter()
        .filter(|row| row["disabled"].as_bool() == Some(true))
        .count();
    let failing = items
        .iter()
        .filter(|row| matches!(row["state"].as_str(), Some("warning" | "error")))
        .count();
    Ok(json!({
        "configured": true,
        "items": items,
        "disabled": disabled,
        "failing": failing,
        "checkedAt": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fixture {
        replies: Mutex<Vec<Result<Vec<u8>, IndexerHealthError>>>,
    }
    impl IndexerTransport for Fixture {
        fn get(&self, _path: &str) -> Result<Vec<u8>, IndexerHealthError> {
            self.replies
                .lock()
                .unwrap()
                .remove(0)
        }
    }

    #[test]
    fn summarizes_disabled_and_failing_indexers_with_history() {
        let indexers = json!([
            {"id": 1, "name": "Good", "enable": true, "protocol": "usenet"},
            {"id": 2, "name": "Off", "enable": false, "protocol": "torrent"},
            {"id": 3, "name": "Flaky", "enable": true, "protocol": "torrent"}
        ]);
        let statuses = json!([
            {"indexerId": 3, "disabledTill": "2026-12-23T00:00:00Z", "mostRecentFailure": "timed out", "escalationLevel": 2}
        ]);
        let history = json!([
            {"indexerId": 1, "successful": true, "date": "2026-12-22T01:00:00Z"},
            {"indexerId": 3, "successful": false, "date": "2026-12-22T02:00:00Z"},
            {"indexerId": 3, "successful": false, "date": "2026-12-22T03:00:00Z"}
        ]);
        let rows = summarize(&indexers, Some(&statuses), Some(&history)).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["state"], "ok");
        assert_eq!(rows[0]["successes"], 1);
        assert_eq!(rows[1]["state"], "disabled");
        assert_eq!(rows[1]["disabled"], true);
        assert_eq!(rows[2]["state"], "error");
        assert_eq!(rows[2]["failures"], 2);
        assert_eq!(rows[2]["mostRecentFailure"], "timed out");
        assert_eq!(rows[2]["lastFailureAt"], "2026-12-22T02:00:00Z");
    }

    #[test]
    fn missing_history_still_reports_health() {
        let indexers = json!([{"id": 1, "name": "Only", "enable": true, "protocol": "usenet"}]);
        let rows = summarize(&indexers, None, None).unwrap();
        assert_eq!(rows[0]["state"], "ok");
        assert_eq!(rows[0]["disabledTill"], Value::Null);
        assert!(summarize(&json!({}), None, None).is_err());
    }

    #[test]
    fn fetch_health_tolerates_status_and_history_failures() {
        let fixture = Fixture {
            replies: Mutex::new(vec![
                Ok(json!([{"id": 5, "name": "Works", "enable": true, "protocol": "usenet"}])
                    .to_string()
                    .into_bytes()),
                Err(IndexerHealthError::Service("down".into())),
                Err(IndexerHealthError::Service("down".into())),
            ]),
        };
        let report = fetch_health(&fixture).unwrap();
        assert_eq!(report["configured"], true);
        assert_eq!(report["items"][0]["name"], "Works");
        assert_eq!(report["disabled"], 0);
    }
}
