//! Typed routing tags derived from official catalog fields, never cast or titles.
//! Mirrors Python `catalog_tags.py`.
use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::auth::now_secs;

pub const VIDEO: [&str; 3] = ["movie", "tv", "anime"];
pub const FIELDS: [(&str, &str); 4] = [
    ("genre", "genreIds"),
    ("origin", "originCountries"),
    ("production", "productionCountries"),
    ("keyword", "keywordIds"),
];

static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:genre|keyword):[1-9][0-9]{0,8}|(?:origin|production):[A-Z]{2}|(?:language|spoken):[a-z]{2,3})$").unwrap()
});
static COUNTRY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z]{2}$").unwrap());
static LANG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]{2,3}$").unwrap());

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

pub fn video_destination(item: &Value) -> String {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "anime" {
        return "Anime".to_string();
    }
    let origins: BTreeSet<String> = strings(item.get("originCountries")).into_iter().collect();
    let language = item.get("language").and_then(Value::as_str).unwrap_or("");
    let by_language: &[&str] = match language {
        "ko" => &["KR", "KP"],
        "zh" | "cn" => &["CN", "HK", "TW", "MO"],
        "ja" => &["JP"],
        _ => &[],
    };
    let regional = !origins.is_empty() && origins.iter().all(|o| by_language.contains(&o.as_str()));
    if kind == "tv" {
        return if regional { "Asian TV" } else { "TV Shows" }.to_string();
    }
    let spoken: BTreeSet<String> = strings(item.get("spokenLanguages")).into_iter().collect();
    if regional && spoken.len() == 1 && spoken.contains(language) {
        return "Asian Movies".to_string();
    }
    let has_family = item
        .get("genreIds")
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|v| v.as_i64() == Some(10751)));
    let cert = item.get("certification").and_then(Value::as_str);
    if has_family && matches!(cert, Some("G" | "PG")) {
        return "Kids Movies".to_string();
    }
    "Movies".to_string()
}

pub fn validate(value: &Value, kind: &str) -> Result<Vec<String>, String> {
    let error = "Choose up to eight catalog tags for a video folder.";
    let Some(items) = value.as_array() else { return Err(error.to_string()) };
    if items.len() > 8 || (!items.is_empty() && !VIDEO.contains(&kind)) {
        return Err(error.to_string());
    }
    let mut tags: Vec<String> = Vec::new();
    for entry in items {
        let Some(text) = entry.as_str() else {
            return Err("Choose catalog tags such as genre:878, origin:US or language:en.".to_string());
        };
        if !TAG_RE.is_match(text) {
            return Err("Choose catalog tags such as genre:878, origin:US or language:en.".to_string());
        }
        if !tags.iter().any(|t| t == text) {
            tags.push(text.to_string());
        }
    }
    Ok(tags)
}

pub fn tags(item: &Value) -> BTreeSet<String> {
    let mut values = BTreeSet::new();
    if item.get("provider").and_then(Value::as_str) != Some("tmdb")
        || !item.get("kind").and_then(Value::as_str).is_some_and(|k| VIDEO.contains(&k))
    {
        return values;
    }
    for (key, field) in FIELDS {
        let Some(list) = item.get(field).and_then(Value::as_array) else { continue };
        for value in list {
            if matches!(key, "genre" | "keyword") {
                if let Some(n) = value.as_i64() {
                    if n > 0 && n < 1_000_000_000 {
                        values.insert(format!("{key}:{n}"));
                    }
                }
            } else if matches!(key, "origin" | "production") {
                if let Some(s) = value.as_str().filter(|s| COUNTRY_RE.is_match(s)) {
                    values.insert(format!("{key}:{s}"));
                }
            }
        }
    }
    if let Some(lang) = item.get("language").and_then(Value::as_str).filter(|s| LANG_RE.is_match(s)) {
        values.insert(format!("language:{lang}"));
    }
    for code in strings(item.get("spokenLanguages")) {
        if LANG_RE.is_match(&code) {
            values.insert(format!("spoken:{code}"));
        }
    }
    values
}

pub fn tmdb_fields(item: &Value, row: &Value, detailed: bool) -> Value {
    let mut out = item.as_object().cloned().unwrap_or_default();
    let countries = |values: Vec<Value>| -> Vec<String> {
        let mut set: BTreeSet<String> = BTreeSet::new();
        for v in values {
            if let Some(s) = v.as_str().filter(|s| COUNTRY_RE.is_match(s)) {
                set.insert(s.to_string());
            }
        }
        set.into_iter().collect()
    };
    if let Some(origin) = row.get("origin_country") {
        out.insert("originCountries".into(), json!(countries(origin.as_array().cloned().unwrap_or_default())));
    }
    if detailed {
        out.entry("originCountries".to_string()).or_insert_with(|| json!([]));
        out.insert("productionCountries".to_string(),
            json!(countries(
                row.get("production_countries")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|c| c.get("iso_3166_1").cloned()).collect())
                    .unwrap_or_default()
            )),
        );
        let mut spoken: BTreeSet<String> = BTreeSet::new();
        for c in row.get("spoken_languages").and_then(Value::as_array).cloned().unwrap_or_default() {
            if let Some(code) = c.get("iso_639_1").and_then(Value::as_str).filter(|s| LANG_RE.is_match(s)) {
                spoken.insert(code.to_string());
            }
        }
        out.insert("spokenLanguages".to_string(), json!(spoken.into_iter().collect::<Vec<_>>()));
        let keywords = row.get("keywords").cloned().unwrap_or_else(|| json!({}));
        let list = keywords
            .get("keywords")
            .or_else(|| keywords.get("results"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let pairs: Vec<(i64, Option<String>)> = list
            .iter()
            .take(100)
            .filter_map(|v| {
                let obj = v.as_object()?;
                let id = obj.get("id").and_then(Value::as_i64).filter(|k| *k > 0)?;
                let name = obj.get("name").and_then(Value::as_str).map(|s| s.chars().take(80).collect::<String>());
                Some((id, name))
            })
            .collect();
        out.insert("keywordIds".to_string(), json!(pairs.iter().map(|(k, _)| *k).collect::<Vec<_>>()));
        let mut names: Map<String, Value> = Map::new();
        for (k, n) in &pairs {
            if let Some(n) = n {
                names.insert(k.to_string(), json!(n));
            }
        }
        out.insert("keywordNames".to_string(), Value::Object(names));
        out.insert("routingMetadataVerified".to_string(), json!(true));
        out.insert("routingCheckedAt".to_string(), json!(now_secs()));
    }
    if let Some(lang) = row.get("original_language").and_then(Value::as_str) {
        out.insert("language".to_string(), json!(lang));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_follow_verified_regions() {
        let asian_movie = json!({"kind":"movie","language":"ja","originCountries":["JP"],"spokenLanguages":["ja"]});
        assert_eq!(video_destination(&asian_movie), "Asian Movies");
        let multilingual = json!({"kind":"movie","language":"ja","originCountries":["JP"],"spokenLanguages":["ja","en"]});
        assert_eq!(video_destination(&multilingual), "Movies");
        let tv = json!({"kind":"tv","language":"ko","originCountries":["KR"]});
        assert_eq!(video_destination(&tv), "Asian TV");
        let kids = json!({"kind":"movie","language":"en","genreIds":[10751],"certification":"PG"});
        assert_eq!(video_destination(&kids), "Kids Movies");
        assert_eq!(video_destination(&json!({"kind":"anime"})), "Anime");
    }

    #[test]
    fn validates_tags_and_derives_evidence() {
        assert_eq!(
            validate(&json!(["genre:878", "origin:US", "language:en", "genre:878"]), "movie").unwrap(),
            vec!["genre:878", "origin:US", "language:en"]
        );
        assert!(validate(&json!(["genre:0"]), "movie").is_err());
        assert!(validate(&json!(["genre:1"]), "book").is_err());
        let nine = vec!["x".to_string(); 9];
        assert!(validate(&json!(nine), "movie").is_err());
        let item = json!({"provider":"tmdb","kind":"movie","genreIds":[878],"originCountries":["US"],"language":"en","spokenLanguages":["en","fr"],"keywordIds":[42]});
        let got = tags(&item);
        assert!(got.contains("genre:878") && got.contains("origin:US") && got.contains("language:en") && got.contains("spoken:fr") && got.contains("keyword:42"));
        assert!(tags(&json!({"provider":"other","kind":"movie","genreIds":[878]})).is_empty());
    }
}
