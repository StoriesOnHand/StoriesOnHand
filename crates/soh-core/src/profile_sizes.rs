//! Display-only storage planning, never an acquisition limit or quality promise.
//! Mirrors Python `profile_sizes.py`.

use regex::Regex;
use serde_json::{Value, json};

fn rounded(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn value_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

pub fn size_estimate(profile: &Value, application: &str) -> Value {
    let html = value_text(profile.get("trash_description"));
    let tags = Regex::new(r"<[^>]+>").unwrap();
    let text = tags.replace_all(&html, " ");
    let mut published = Vec::new();
    for (media, label) in [("Movie", "Per movie"), ("TV", "Per episode")] {
        let pattern = format!(
            r"(?i)Average\s+{media}\s+Sizes?\s*[:~≈-]*\s*(\d+(?:\.\d+)?)\s*(?:to|[-–])\s*(\d+(?:\.\d+)?)\s*(gb|mb)"
        );
        let rx = Regex::new(&pattern).unwrap();
        if let Some(c) = rx.captures(&text) {
            let low = c[1].parse::<f64>().unwrap_or(0.0);
            let high = c[2].parse::<f64>().unwrap_or(0.0);
            let factor = if c[3].eq_ignore_ascii_case("mb") {
                0.001
            } else {
                1.0
            };
            if low > 0.0 && low <= high {
                published.push(json!({"label": label, "minimumGB": rounded(low * factor),
                    "maximumGB": rounded(high * factor), "source": "guide-description"}));
            }
        }
    }
    if !published.is_empty() {
        return json!({"items": published, "note": "Published guide estimate; actual releases vary."});
    }

    let mut quality = value_text(profile.get("cutoff"));
    let resolution_rx = Regex::new(r"(?:480|576|720|1080|2160)").unwrap();
    if !resolution_rx.is_match(&quality) {
        quality = profile
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("allowed").is_some_and(truthy))
            })
            .and_then(|item| item.get("name"))
            .map(|v| value_text(Some(v)))
            .unwrap_or_default();
    }
    let resolution = [2160, 1080, 720, 576, 480]
        .into_iter()
        .find(|n| quality.contains(&n.to_string()));
    let Some(resolution) = resolution else {
        return json!({"items": [], "note": "This profile does not provide enough information for a size estimate."});
    };
    let remux = quality.to_lowercase().contains("remux");
    let rates: (f64, f64) = match (remux, resolution) {
        (true, 2160) => (40.0, 90.0),
        (true, 1080) => (20.0, 40.0),
        (_, 2160) => (12.0, 28.0),
        (_, 1080) => (4.0, 10.0),
        (_, 720) => (1.5, 4.0),
        (_, 576) => (0.8, 2.0),
        _ => (0.6, 1.5),
    };
    let durations: Vec<(&str, i64)> = if application == "radarr" {
        vec![("Per movie", 120)]
    } else {
        vec![("Per TV episode", 45), ("Per anime episode", 24)]
    };
    let items: Vec<Value> = durations
        .into_iter()
        .map(|(label, minutes)| {
            json!({
                "label": label,
                "minimumGB": rounded(rates.0 * 60.0 * minutes as f64 / 8000.0),
                "maximumGB": rounded(rates.1 * 60.0 * minutes as f64 / 8000.0),
                "minutes": minutes, "bitrateMbps": [rates.0, rates.1], "quality": quality,
                "source": "planning"
            })
        })
        .collect();
    json!({"items": items, "note": "Planning estimate at the preferred quality using assumed total bitrates; not a published TRaSH size target or download limit. Actual size depends on runtime, codec, audio and release."})
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn published_and_planning_estimates_match_python_contract() {
        let published = size_estimate(
            &json!({"trash_description": "<p>Average Movie Sizes: 4 to 8 GB</p>"}),
            "radarr",
        );
        assert_eq!(published["items"][0]["minimumGB"], 4.0);
        assert_eq!(published["items"][0]["source"], "guide-description");
        let planned = size_estimate(&json!({"cutoff": "Bluray-1080p Remux"}), "sonarr");
        assert_eq!(planned["items"].as_array().unwrap().len(), 2);
        assert_eq!(planned["items"][0]["minimumGB"], 6.75);
        assert_eq!(planned["items"][0]["bitrateMbps"], json!([20.0, 40.0]));
        assert!(
            size_estimate(&json!({}), "radarr")["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
