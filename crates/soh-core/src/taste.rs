//! Personal taste signals: every supplied history item counts, not only the latest.
//! Mirrors Python `taste.py`.
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use regex::Regex;
use serde_json::{Map, Value, json};

const SUBJECT_GENRES: [(&str, i64); 11] = [
    ("science fiction", 878),
    ("fantasy", 14),
    ("romance", 10749),
    ("mystery", 9648),
    ("action", 28),
    ("drama", 18),
    ("thriller", 53),
    ("horror", 27),
    ("comedy", 35),
    ("adventure", 12),
    ("crime", 80),
];

fn genre_name(id: i64) -> Option<&'static str> {
    Some(match id {
        28 => "Action",
        12 => "Adventure",
        16 => "Animation",
        35 => "Comedy",
        80 => "Crime",
        99 => "Documentary",
        18 => "Drama",
        10751 => "Family",
        14 => "Fantasy",
        36 => "History",
        27 => "Horror",
        10402 => "Music",
        9648 => "Mystery",
        10749 => "Romance",
        878 => "Sci-Fi",
        53 => "Thriller",
        10752 => "War",
        37 => "Western",
        10759 => "Action & Adventure",
        10762 => "Kids",
        10764 => "Reality",
        10765 => "Sci-Fi & Fantasy",
        10768 => "War & Politics",
        _ => return None,
    })
}

/// A stable string representation of Python's string-or-tuple identity.
pub fn identity(item: &Value) -> String {
    if item.get("provider").and_then(Value::as_str) == Some("anilist") {
        return format!("anilist:{}", py_scalar(item.get("providerId")));
    }
    if let Some(reference) = item.get("ref").and_then(Value::as_str) {
        if !reference.is_empty() {
            return reference.to_string();
        }
    }
    format!(
        "{}\0{}\0{}",
        py_scalar(item.get("provider")),
        py_scalar(item.get("providerId")),
        py_scalar(item.get("kind"))
    )
}

fn py_scalar(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(v)) => if *v { "True" } else { "False" }.into(),
        Some(v) => v.to_string(),
    }
}

fn subject_text(item: &Value) -> String {
    item.get("subjects")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.to_lowercase(),
                    other => other.to_string().to_lowercase(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

fn subject_matches(text: &str, word: &str) -> bool {
    Regex::new(&format!(r"(?i)\b{}\b", regex::escape(word)))
        .unwrap()
        .is_match(text)
}

pub fn profile(history: &[Value]) -> BTreeMap<i64, i64> {
    let mut genres = BTreeMap::<i64, i64>::new();
    let mut seen = HashSet::new();
    for item in history {
        if !seen.insert(identity(item)) {
            continue;
        }
        let weight = match item.get("feedback").and_then(Value::as_i64) {
            Some(-1) => -1,
            _ => 1,
        };
        let ids: BTreeSet<i64> = item
            .get("genreIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .collect();
        for id in ids {
            *genres.entry(id).or_default() += weight;
        }
        let subjects = subject_text(item);
        for (word, id) in SUBJECT_GENRES {
            if subject_matches(&subjects, word) {
                *genres.entry(id).or_default() += weight;
            }
        }
    }
    genres.retain(|_, weight| *weight > 0);
    genres
}

fn aliases(id: i64) -> &'static [i64] {
    match id {
        10759 => &[10759, 28, 12],
        10765 => &[10765, 878, 14],
        28 => &[28, 10759],
        12 => &[12, 10759],
        878 => &[878, 10765],
        14 => &[14, 10765],
        _ => &[],
    }
}

pub fn matched_genres(item: &Value) -> BTreeSet<i64> {
    let mut matched = BTreeSet::new();
    let ids: BTreeSet<i64> = item
        .get("genreIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .collect();
    for id in ids {
        let expanded = aliases(id);
        if expanded.is_empty() {
            matched.insert(id);
        } else {
            matched.extend(expanded);
        }
    }
    let subjects = subject_text(item);
    for (word, id) in SUBJECT_GENRES {
        if subject_matches(&subjects, word) {
            matched.insert(id);
        }
    }
    matched
}

pub fn rank(candidates: &[Value], history: &[Value], hide_requested: bool) -> Vec<Value> {
    let weights = profile(history);
    let requested: HashSet<String> = history
        .iter()
        .filter(|item| item.get("feedback").and_then(Value::as_i64).unwrap_or(1) > 0)
        .map(identity)
        .collect();
    let rejected: HashSet<String> = history
        .iter()
        .filter(|item| item.get("feedback").and_then(Value::as_i64) == Some(-1))
        .map(identity)
        .collect();
    let mut seen = HashSet::new();
    let mut result: Vec<(i64, f64, Value)> = Vec::new();
    for item in candidates {
        let key = identity(item);
        if !seen.insert(key.clone())
            || rejected.contains(&key)
            || (hide_requested && requested.contains(&key))
        {
            continue;
        }
        let score = matched_genres(item)
            .iter()
            .map(|id| weights.get(id).copied().unwrap_or(0))
            .sum();
        let rating = item.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
        result.push((score, rating, item.clone()));
    }
    result.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal))
    });
    result.into_iter().map(|(_, _, item)| item).collect()
}

/// Explanations are request-local and must never be stored in shared metadata.
pub fn explain(items: &[Value], history: &[Value]) -> Value {
    let weights = profile(history);
    if weights.is_empty() {
        return json!({});
    }
    let mut strongest: Vec<i64> = weights.values().copied().collect();
    strongest.sort_by(|a, b| b.cmp(a));
    let ceiling: i64 = strongest.into_iter().take(3).sum();
    let mut result = Map::new();
    for item in items {
        let mut hits: Vec<i64> = matched_genres(item)
            .into_iter()
            .filter(|id| weights.get(id).copied().unwrap_or(0) > 0)
            .collect();
        hits.sort_by(|a, b| weights[b].cmp(&weights[a]).then_with(|| b.cmp(a)));
        let score: i64 = hits.iter().map(|id| weights[id]).sum();
        if score == 0 {
            continue;
        }
        let rounded = ((100.0 * score as f64 / ceiling as f64).round() as i64).min(100);
        let mut names = Vec::new();
        for id in hits {
            if let Some(name) = genre_name(id) {
                if !names.contains(&name) {
                    names.push(name);
                }
                if names.len() == 2 {
                    break;
                }
            }
        }
        result.insert(identity(item), json!({"score": rounded, "genres": names}));
    }
    Value::Object(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_deduplicates_and_rank_filters_history() {
        let history = vec![
            json!({"ref":"a","genreIds":[878,14],"feedback":1}),
            json!({"ref":"a","genreIds":[878],"feedback":1}),
            json!({"ref":"b","genreIds":[14],"feedback":-1}),
            json!({"ref":"c","subjects":["Science Fiction"]}),
        ];
        let weights = profile(&history);
        assert_eq!(weights.get(&878), Some(&2));
        assert!(!weights.contains_key(&14));
        let ranked = rank(
            &[
                json!({"ref":"a","rating":9,"genreIds":[14]}),
                json!({"ref":"b","rating":10,"genreIds":[878]}),
                json!({"ref":"d","rating":7,"genreIds":[10765]}),
                json!({"ref":"e","rating":8,"genreIds":[]}),
            ],
            &history,
            true,
        );
        assert_eq!(
            ranked
                .iter()
                .map(|v| v["ref"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["d", "e"]
        );
    }

    #[test]
    fn explain_scores_alias_matches() {
        let history = vec![
            json!({"ref":"a","genreIds":[878]}),
            json!({"ref":"b","genreIds":[14]}),
        ];
        let result = explain(&[json!({"ref":"x","genreIds":[10765]})], &history);
        assert_eq!(result["x"]["score"], 100);
        assert_eq!(result["x"]["genres"], json!(["Sci-Fi", "Fantasy"]));
    }
}
