//! Bounded native movie-cut evidence; an unlabelled copy is not theatrical proof.
//! Mirrors Python `video_editions.py`.
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::acquisition::normalize;

pub const EDITIONS: [(&str, &str); 12] = [
    ("any", "Any edition"),
    ("theatrical", "Theatrical"),
    ("extended", "Extended Edition"),
    ("directors", "Director's Cut"),
    ("unrated", "Unrated"),
    ("uncut", "Uncut"),
    ("imax", "IMAX"),
    ("ultimate", "Ultimate Edition"),
    ("final", "Final Cut"),
    ("redux", "Redux"),
    ("encore", "Encore"),
    ("special", "Special Edition"),
];

static PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("theatrical", r"\btheatrical(?: cut| edition)?\b"),
        ("extended", r"\bextended(?: cut| edition)?\b"),
        ("directors", r"\bdirector(?: s|s)? cut\b"),
        ("unrated", r"\bunrated\b"),
        ("uncut", r"\buncut\b"),
        ("imax", r"\bimax\b"),
        ("ultimate", r"\bultimate(?: cut| edition)?\b"),
        ("final", r"\bfinal cut\b"),
        ("redux", r"\bredux\b"),
        ("encore", r"\bencore\b"),
        ("special", r"\bspecial edition\b"),
    ]
    .into_iter()
    .map(|(k, p)| (k, Regex::new(p).unwrap()))
    .collect()
});

static LABEL_WORDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    ["remastered", "restored", "criterion"]
        .into_iter()
        .map(|word| Regex::new(&format!(r"\b{word}\b")).unwrap())
        .collect()
});

static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\{edition-([^{}\r\n]{1,100})\}").unwrap());

pub fn label(key: &str) -> String {
    EDITIONS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.to_string())
        .unwrap_or_default()
}

fn json_strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Return detected cut keys and the bounded display text.
pub fn info(name: &str, item: Option<&Value>, declared: Option<&str>) -> Value {
    let source: String = name.chars().take(2000).collect();
    let mut text = normalize(&source);
    let empty = json!({});
    let item = item.unwrap_or(&empty);
    let mut titles: Vec<String> = Vec::new();
    if let Some(title) = item.get("title").and_then(Value::as_str) {
        titles.push(normalize(title));
    }
    for alias in json_strings(item.get("aliases")) {
        titles.push(normalize(&alias));
    }
    titles.retain(|t| !t.is_empty());
    titles.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
    titles.dedup();
    for title in &titles {
        let pattern = format!(r"\b{}\b", regex::escape(title));
        if let Ok(re) = Regex::new(&pattern) {
            text = re.replacen(&text, 1, " ").into_owned();
        }
    }
    let markers: Vec<String> = MARKER
        .captures_iter(&source)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect();
    let extra = match declared {
        Some(d) if d.chars().count() <= 160 => normalize(d),
        _ => String::new(),
    };
    let mut combined = vec![text];
    combined.push(extra.clone());
    combined.extend(markers.iter().map(|m| normalize(m)));
    let text = combined.join(" ");
    let cuts: Vec<&str> = PATTERNS
        .iter()
        .filter(|(_, p)| p.is_match(&text))
        .map(|(k, _)| *k)
        .collect();
    let mut labels: Vec<String> = cuts.iter().map(|k| label(k)).collect();
    for (word, re) in ["remastered", "restored", "criterion"].into_iter().zip(LABEL_WORDS.iter()) {
        if re.is_match(&text) {
            labels.push(word.to_string());
        }
    }
    let mut order: Vec<String> = Vec::new();
    for part in labels
        .into_iter()
        .chain(markers.iter().cloned())
        .chain(if extra.is_empty() { Vec::new() } else { vec![declared.unwrap_or("").to_string()] })
    {
        if !order.contains(&part) {
            order.push(part);
        }
    }
    let display: String = order.join(" ").chars().take(500).collect();
    json!({"cuts": cuts, "text": display})
}

pub fn wanted(item: &Value) -> String {
    item.get("_requestOptions")
        .and_then(|o| o.get("edition"))
        .and_then(Value::as_str)
        .unwrap_or("any")
        .to_string()
}

pub fn matches(name: &str, item: &Value, declared: Option<&str>) -> bool {
    let choice = wanted(item);
    if choice == "any" {
        return true;
    }
    let found = info(name, Some(item), declared);
    let cuts: Vec<String> = found["cuts"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    cuts.iter().any(|c| *c == choice)
        && !(cuts.iter().any(|c| c == "theatrical") && cuts.iter().any(|c| c != "theatrical"))
}

pub fn marker(item: &Value) -> String {
    let choice = wanted(item);
    if choice != "any" && EDITIONS.iter().any(|(k, _)| *k == choice) {
        format!(" {{edition-{}}}", label(&choice))
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cuts_and_removes_title_words() {
        let item = json!({"title": "The Final Cut", "aliases": []});
        let got = info("The.Final.Cut.2004.Extended.1080p", Some(&item), None);
        assert_eq!(got["cuts"], json!(["extended"]));
        let got = info("Movie.2020.Directors.Cut.Unrated", Some(&json!({"title":"Movie"})), None);
        assert_eq!(got["cuts"], json!(["directors", "unrated"]));
        assert!(info("Movie.2020.IMAX", None, None)["text"].as_str().unwrap().contains("IMAX"));
        let marker_only = info("Movie {edition-Final Cut}", None, None);
        assert_eq!(marker_only["cuts"], json!(["final"]));
    }

    #[test]
    fn request_edition_requires_unambiguous_evidence() {
        let item = json!({"title": "Movie", "_requestOptions": {"edition": "theatrical"}});
        assert!(matches("Movie.2020.Theatrical.1080p", &item, None));
        assert!(!matches("Movie.2020.Extended.1080p", &item, None));
        assert!(!matches("Movie.2020.Theatrical.Extended.1080p", &item, None));
        let any = json!({"title": "Movie", "_requestOptions": {"edition": "any"}});
        assert!(matches("Movie.2020.1080p", &any, None));
        assert_eq!(marker(&item), " {edition-Theatrical}");
        assert_eq!(marker(&any), "");
    }

    #[test]
    fn encore_edition_is_detected_and_required_by_request() {
        let item = json!({"title": "Movie", "aliases": [], "_requestOptions": {"edition": "encore"}});
        let found = info("Movie.2020.Encore.1080p", Some(&item), None);
        assert_eq!(found["cuts"], json!(["encore"]));
        assert_eq!(found["text"], json!("Encore"));
        assert_eq!(label("encore"), "Encore");
        assert_eq!(marker(&item), " {edition-Encore}");
        assert!(matches("Movie.2020.Encore.1080p", &item, None));
        assert!(!matches("Movie.2020.1080p", &item, None));
        assert!(!matches("Movie.2020.Redux.1080p", &item, None));
        // Catalog title words containing "Encore" are not cut evidence.
        let titled = json!({"title": "Encore", "aliases": []});
        let title_only = info("Encore.2020.1080p", Some(&titled), None);
        assert_eq!(title_only["cuts"], json!([]));
        assert_eq!(title_only["text"], json!(""));
        let longer = json!({"title": "The Encore", "aliases": []});
        assert_eq!(info("The.Encore.2020.1080p", Some(&longer), None)["cuts"], json!([]));
        // A title that itself ends in "Encore" still leaves a real edition cut.
        let repeated = json!({"title": "Encore", "aliases": []});
        assert_eq!(info("Encore.2020.Encore.1080p", Some(&repeated), None)["cuts"], json!(["encore"]));
    }

    #[test]
    fn redux_edition_request_still_matches() {
        let item = json!({"title": "Movie", "aliases": [], "_requestOptions": {"edition": "redux"}});
        assert_eq!(info("Movie.2020.Redux.1080p", Some(&item), None)["cuts"], json!(["redux"]));
        assert_eq!(info("Movie.2020.Redux.1080p", Some(&item), None)["text"], json!("Redux"));
        assert!(matches("Movie.2020.Redux.1080p", &item, None));
        assert!(!matches("Movie.2020.Encore.1080p", &item, None));
        assert!(!matches("Movie.2020.1080p", &item, None));
    }
}
