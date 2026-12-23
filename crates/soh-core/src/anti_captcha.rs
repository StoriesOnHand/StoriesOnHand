//! Anti-captcha (CAPTCHA-solving) support for subtitle provider requests.
//!
//! The saved configuration lives in `subtitles::anti_captcha_settings`; the
//! secret itself is only read from the environment variable it names. This
//! module detects a challenge returned by a provider and asks the configured
//! solver (2Captcha, Anti-Captcha or CapSolver) for a token. The token is
//! handed back to the caller, which replays the provider request with an
//! `X-Captcha-Token` header.

use crate::subtitles::{anti_captcha_settings, SubtitleError};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolverConfig {
    pub provider: String,
    pub endpoint: String,
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptchaChallenge {
    pub kind: String,
    pub site_key: String,
    pub page_url: String,
}

/// Load the configured solver. Returns `None` when no provider/endpoint is
/// saved or the named environment variable is empty.
pub fn solver_config(db: &Connection) -> Result<Option<SolverConfig>, SubtitleError> {
    solver_config_with(db, |name| std::env::var(name).ok())
}

pub fn solver_config_with(
    db: &Connection,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<SolverConfig>, SubtitleError> {
    let settings = anti_captcha_settings(db)?;
    let provider = settings
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let endpoint = settings
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_string();
    let env_name = settings
        .get("apiKeyEnv")
        .and_then(Value::as_str)
        .unwrap_or("");
    if provider.is_empty() || endpoint.is_empty() || env_name.is_empty() {
        return Ok(None);
    }
    let Some(api_key) = lookup(env_name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(SolverConfig {
        provider,
        endpoint,
        api_key,
    }))
}

fn attr_value(text: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(start) = text.find(&needle) {
            let rest = &text[start + needle.len()..];
            if let Some(end) = rest.find(quote) {
                let value = rest[..end].trim();
                if !value.is_empty() && value.len() <= 200 {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Detect a CAPTCHA challenge in a provider response. Only 403/429/503
/// responses can carry a challenge. Supported shapes:
/// * JSON `{"captcha": {"type": "recaptcha"|"hcaptcha", "sitekey": "...", "pageurl": "..."}}`
/// * headers `X-Captcha-Sitekey`, optional `X-Captcha-Type`, `X-Captcha-Page-Url`
/// * an HTML page embedding a reCAPTCHA/hCaptcha widget with `data-sitekey`
pub fn detect_challenge(
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
) -> Option<CaptchaChallenge> {
    if !matches!(status, 403 | 429 | 503) {
        return None;
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_string())
    };
    if let Ok(value) = serde_json::from_slice::<Value>(body) {
        if let Some(captcha) = value.get("captcha") {
            let site_key = captcha
                .get("sitekey")
                .or_else(|| captcha.get("siteKey"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if !site_key.is_empty() && site_key.len() <= 200 {
                let kind = match captcha
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("recaptcha")
                {
                    "hcaptcha" => "hcaptcha",
                    _ => "recaptcha",
                };
                let page_url = captcha
                    .get("pageurl")
                    .or_else(|| captcha.get("pageUrl"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| header("x-captcha-page-url"))
                    .unwrap_or_default();
                return Some(CaptchaChallenge {
                    kind: kind.into(),
                    site_key,
                    page_url,
                });
            }
        }
    }
    if let Some(site_key) = header("x-captcha-sitekey").filter(|v| !v.is_empty() && v.len() <= 200) {
        let kind = match header("x-captcha-type").as_deref() {
            Some("hcaptcha") => "hcaptcha",
            _ => "recaptcha",
        };
        return Some(CaptchaChallenge {
            kind: kind.into(),
            site_key,
            page_url: header("x-captcha-page-url").unwrap_or_default(),
        });
    }
    let text = String::from_utf8_lossy(body);
    let lower = text.to_ascii_lowercase();
    if lower.contains("g-recaptcha") || lower.contains("h-captcha") || lower.contains("hcaptcha") {
        if let Some(site_key) = attr_value(&text, "data-sitekey") {
            let kind = if lower.contains("h-captcha") || lower.contains("hcaptcha") {
                "hcaptcha"
            } else {
                "recaptcha"
            };
            return Some(CaptchaChallenge {
                kind: kind.into(),
                site_key,
                page_url: header("x-captcha-page-url").unwrap_or_default(),
            });
        }
    }
    None
}

fn read_body(response: ureq::Response) -> Result<String, String> {
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(65_536)
        .read_to_end(&mut raw)
        .map_err(|_| "The anti-captcha service response could not be read.".to_string())?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()
}

fn two_captcha_method(challenge: &CaptchaChallenge) -> &'static str {
    if challenge.kind == "hcaptcha" {
        "hcaptcha"
    } else {
        "userrecaptcha"
    }
}

fn two_captcha_create(
    agent: &ureq::Agent,
    config: &SolverConfig,
    challenge: &CaptchaChallenge,
) -> Result<String, String> {
    let url = format!("{}/in.php", config.endpoint);
    let response = agent
        .post(&url)
        .send_form(&[
            ("key", config.api_key.as_str()),
            ("method", two_captcha_method(challenge)),
            ("sitekey", challenge.site_key.as_str()),
            ("pageurl", challenge.page_url.as_str()),
            ("json", "1"),
        ])
        .map_err(|error| format!("The anti-captcha service rejected the task ({error})."))?;
    let body = read_body(response)?;
    if let Ok(value) = serde_json::from_str::<Value>(&body) {
        if value.get("status").and_then(Value::as_i64) == Some(1) {
            if let Some(id) = value.get("request").and_then(Value::as_str) {
                return Ok(id.to_string());
            }
        }
        return Err(format!(
            "The anti-captcha service refused the task: {}",
            value
                .get("request")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        ));
    }
    if let Some(id) = body.trim().strip_prefix("OK|") {
        if !id.is_empty() {
            return Ok(id.to_string());
        }
    }
    Err("The anti-captcha service returned an unexpected response.".into())
}

fn two_captcha_poll(
    agent: &ureq::Agent,
    config: &SolverConfig,
    task_id: &str,
) -> Result<Option<String>, String> {
    let url = format!(
        "{}/res.php?key={}&action=get&id={}&json=1",
        config.endpoint,
        url_encode(&config.api_key),
        url_encode(task_id)
    );
    let body = match agent.get(&url).call() {
        Ok(response) => read_body(response)?,
        Err(error) => return Err(format!("The anti-captcha service poll failed ({error}).")),
    };
    if let Ok(value) = serde_json::from_str::<Value>(&body) {
        if value.get("status").and_then(Value::as_i64) == Some(1) {
            if let Some(token) = value.get("request").and_then(Value::as_str) {
                if !token.is_empty() {
                    return Ok(Some(token.to_string()));
                }
            }
        }
        if value.get("request").and_then(Value::as_str) == Some("CAPCHA_NOT_READY") {
            return Ok(None);
        }
    }
    if body.contains("CAPCHA_NOT_READY") {
        return Ok(None);
    }
    if let Some(token) = body.trim().strip_prefix("OK|") {
        if !token.is_empty() {
            return Ok(Some(token.to_string()));
        }
    }
    Err("The anti-captcha service returned an unexpected poll response.".into())
}

fn task_type(config: &SolverConfig, challenge: &CaptchaChallenge) -> &'static str {
    match (config.provider.as_str(), challenge.kind.as_str()) {
        ("capsolver", "hcaptcha") => "HCaptchaTaskProxyLess",
        ("capsolver", _) => "ReCaptchaV2TaskProxyLess",
        (_, "hcaptcha") => "HCaptchaTaskProxyless",
        _ => "RecaptchaV2TaskProxyless",
    }
}

fn task_create(
    agent: &ureq::Agent,
    config: &SolverConfig,
    challenge: &CaptchaChallenge,
) -> Result<String, String> {
    let url = format!("{}/createTask", config.endpoint);
    let body = json!({
        "clientKey": config.api_key,
        "task": {
            "type": task_type(config, challenge),
            "websiteURL": challenge.page_url,
            "websiteKey": challenge.site_key,
        }
    });
    let response = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|error| format!("The anti-captcha service rejected the task ({error})."))?;
    let value: Value = serde_json::from_str(&read_body(response)?)
        .map_err(|_| "The anti-captcha service returned an unexpected response.".to_string())?;
    if let Some(id) = value.get("taskId").and_then(|v| {
        v.as_i64()
            .map(|n| n.to_string())
            .or_else(|| v.as_str().map(str::to_string))
    }) {
        return Ok(id);
    }
    Err(format!(
        "The anti-captcha service refused the task: {}",
        value
            .get("errorDescription")
            .or_else(|| value.get("errorCode"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error")
    ))
}

fn task_poll(
    agent: &ureq::Agent,
    config: &SolverConfig,
    task_id: &str,
) -> Result<Option<String>, String> {
    let url = format!("{}/getTaskResult", config.endpoint);
    let response = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&json!({"clientKey": config.api_key, "taskId": task_id}).to_string())
        .map_err(|error| format!("The anti-captcha service poll failed ({error})."))?;
    let value: Value = serde_json::from_str(&read_body(response)?)
        .map_err(|_| "The anti-captcha service returned an unexpected poll response.".to_string())?;
    match value.get("status").and_then(Value::as_str).unwrap_or("") {
        "ready" => {
            let solution = value.get("solution").cloned().unwrap_or(Value::Null);
            let token = solution
                .get("gRecaptchaResponse")
                .or_else(|| solution.get("token"))
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    "The anti-captcha service returned a solution without a token.".to_string()
                })?;
            Ok(Some(token.to_string()))
        }
        "processing" => Ok(None),
        _ => Err(format!(
            "The anti-captcha service reported an error: {}",
            value
                .get("errorDescription")
                .or_else(|| value.get("errorCode"))
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        )),
    }
}

fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Ask the configured solver to solve `challenge`. Polls once per second for
/// up to two minutes.
pub fn solve_challenge(
    config: &SolverConfig,
    challenge: &CaptchaChallenge,
) -> Result<String, String> {
    solve_challenge_with(config, challenge, Duration::from_secs(1), 120)
}

pub fn solve_challenge_with(
    config: &SolverConfig,
    challenge: &CaptchaChallenge,
    poll_interval: Duration,
    max_polls: u32,
) -> Result<String, String> {
    if challenge.site_key.is_empty() {
        return Err("The provider challenge did not include a site key.".into());
    }
    let agent = agent();
    let task_id = if config.provider == "2captcha" {
        two_captcha_create(&agent, config, challenge)?
    } else {
        task_create(&agent, config, challenge)?
    };
    for _ in 0..max_polls {
        let solved = if config.provider == "2captcha" {
            two_captcha_poll(&agent, config, &task_id)?
        } else {
            task_poll(&agent, config, &task_id)?
        };
        if let Some(token) = solved {
            return Ok(token);
        }
        std::thread::sleep(poll_interval);
    }
    Err("The anti-captcha service did not return a solution in time.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_detection_reads_json_header_and_html_shapes() {
        let headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("X-Captcha-Sitekey".to_string(), "header-key".to_string()),
            ("X-Captcha-Page-Url".to_string(), "https://provider.example/x".to_string()),
        ];
        let json_body = br#"{"captcha":{"type":"hcaptcha","sitekey":"json-key","pageurl":"https://provider.example/a"}}"#;
        let challenge = detect_challenge(403, &headers, json_body).unwrap();
        assert_eq!(challenge.kind, "hcaptcha");
        assert_eq!(challenge.site_key, "json-key");
        assert_eq!(challenge.page_url, "https://provider.example/a");
        // A header-only challenge.
        let challenge = detect_challenge(429, &headers, b"{}").unwrap();
        assert_eq!(challenge.site_key, "header-key");
        assert_eq!(challenge.page_url, "https://provider.example/x");
        // An HTML widget page.
        let html = b"<html><div class=\"g-recaptcha\" data-sitekey=\"html-key\"></div></html>";
        let challenge = detect_challenge(503, &[], html).unwrap();
        assert_eq!(challenge.kind, "recaptcha");
        assert_eq!(challenge.site_key, "html-key");
        // Ordinary error responses and non-challenge statuses are left alone.
        assert!(detect_challenge(403, &[], b"{\"error\":\"forbidden\"}").is_none());
        assert!(detect_challenge(200, &headers, json_body).is_none());
    }

    #[test]
    fn solver_config_needs_saved_settings_and_an_environment_key() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);")
            .unwrap();
        crate::subtitles::initialize(&db).unwrap();
        assert!(solver_config_with(&db, |_| Some("key".into())).unwrap().is_none());
        crate::subtitles::save_anti_captcha_settings(
            &db,
            &json!({"provider":"2captcha","endpoint":"https://solver.example/","apiKeyEnv":"SOH_TEST_SOLVER_KEY"}),
        )
        .unwrap();
        let config = solver_config_with(&db, |name| {
            (name == "SOH_TEST_SOLVER_KEY").then(|| "fixture-key".to_string())
        })
        .unwrap()
        .unwrap();
        assert_eq!(config.provider, "2captcha");
        assert_eq!(config.endpoint, "https://solver.example");
        assert_eq!(config.api_key, "fixture-key");
        assert!(solver_config_with(&db, |_| None).unwrap().is_none());
    }

    #[test]
    fn task_types_match_provider_and_challenge_kind() {
        let config = |provider: &str| SolverConfig {
            provider: provider.into(),
            endpoint: "https://solver.example".into(),
            api_key: "key".into(),
        };
        let recaptcha = CaptchaChallenge {
            kind: "recaptcha".into(),
            site_key: "k".into(),
            page_url: "https://provider.example".into(),
        };
        let hcaptcha = CaptchaChallenge {
            kind: "hcaptcha".into(),
            ..recaptcha.clone()
        };
        assert_eq!(task_type(&config("anticaptcha"), &recaptcha), "RecaptchaV2TaskProxyless");
        assert_eq!(task_type(&config("anticaptcha"), &hcaptcha), "HCaptchaTaskProxyless");
        assert_eq!(task_type(&config("capsolver"), &recaptcha), "ReCaptchaV2TaskProxyLess");
        assert_eq!(task_type(&config("capsolver"), &hcaptcha), "HCaptchaTaskProxyLess");
        assert_eq!(two_captcha_method(&recaptcha), "userrecaptcha");
        assert_eq!(two_captcha_method(&hcaptcha), "hcaptcha");
    }
}
