//! Series-wide work reconciliation without title/author-specific exceptions.
//! Mirrors Python `series_identity.py`.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::reading_identity::{identifiers, person_matches, words};

static EDITION_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[:(\[]?\s*(?:(?:\d+\w*\s+)?anniversary|deluxe|special|illustrated|collector.?s|revised)\s+edition\s*[)\]]?\s*$").unwrap()
});
static ORDINAL_EDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s+\d+(?:st|nd|rd|th)\s+edition(?:\s+\d+(?:st|nd|rd|th)\s+print(?:ing)?)?\s*[!.,]*$",
    )
    .unwrap()
});
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:untitled|tba|tbd|upcoming)$").unwrap());
static PLACEHOLDER_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:untitled|tba|tbd|upcoming)\b.*(?:#\s*\d|\bbook\s*\d|\bseries\b)").unwrap()
});
static PLACEHOLDER_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:#\s*\d|\bbook\s*\d).*(?:\buntitled\b|\btba\b|\btbd\b)").unwrap()
});
static COMPILATION_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:paket|bundle|box|pack|collection|omnibus)\b").unwrap());
static COMPILATION_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bbox[ -]?set\b|\b(?:books|volumes)\s+\d+\s*[-–]\s*\d+|\b\d+\s+books?\s+(?:set|collection)\b").unwrap()
});

#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub titles: BTreeSet<String>,
    pub isbn: BTreeSet<String>,
    pub languages: BTreeSet<String>,
    pub originals: BTreeSet<String>,
    pub authors: Vec<Value>,
}

fn py_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn base_title(title: &str) -> String {
    let stripped = EDITION_LABEL.replace(title, "");
    words(&ORDINAL_EDITION.replace(&stripped, ""))
}

pub fn authors(row: &Value) -> Vec<Value> {
    row.get("contributions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| p.get("author")?.get("name"))
        .filter(|name| !name.as_str().unwrap_or("").is_empty())
        .cloned()
        .collect()
}

pub fn compatible(a: &[Value], b: &[Value]) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|x| b.iter().any(|y| person_matches(x, y)))
}

pub fn evidence(row: &Value) -> Evidence {
    let mut out = Evidence::default();
    out.titles.insert(base_title(
        row.get("title").and_then(Value::as_str).unwrap_or(""),
    ));
    if let Some(titles) = row.get("alternative_titles").and_then(Value::as_array) {
        for title in titles.iter().filter_map(Value::as_str) {
            out.titles.insert(base_title(title));
        }
    }
    if let Some(editions) = row.get("editions").and_then(Value::as_array) {
        for edition in editions
            .iter()
            .filter(|e| e.get("compilation") != Some(&Value::Bool(true)))
        {
            out.isbn.extend(identifiers(&json!([
                edition.get("isbn_10").cloned().unwrap_or(Value::Null),
                edition.get("isbn_13").cloned().unwrap_or(Value::Null)
            ])));
            if let Some(title) = edition.get("title").and_then(Value::as_str) {
                if !title.is_empty() {
                    out.titles.insert(base_title(title));
                }
            }
            if let Some(code) = edition
                .get("language")
                .and_then(Value::as_object)
                .and_then(|l| l.get("code2"))
                .and_then(Value::as_str)
            {
                out.languages.insert(code.to_string());
            }
            if let Some(id) = edition.get("original_book_id").filter(|v| !v.is_null()) {
                out.originals.insert(py_string(id));
            }
        }
    }
    out.titles.remove("");
    out.authors = authors(row);
    out
}

pub fn placeholder(title: &str) -> bool {
    let value = title.trim();
    PLACEHOLDER.is_match(value)
        || PLACEHOLDER_PREFIX.is_match(value)
        || PLACEHOLDER_SUFFIX.is_match(value)
}

pub fn compilation(entry: &Value) -> bool {
    let row = entry.get("book").unwrap_or(&Value::Null);
    if entry.get("compilation") == Some(&Value::Bool(true)) {
        return true;
    }
    let flagged = row
        .get("compilation")
        .is_some_and(|v| v != &Value::Bool(false) && !v.is_null());
    if flagged && entry.get("compilation") != Some(&Value::Bool(false)) {
        return true;
    }
    let title = row.get("title").and_then(Value::as_str).unwrap_or("");
    (flagged && (title.contains('/') || COMPILATION_WORD.is_match(title)))
        || COMPILATION_TITLE.is_match(title)
}

pub fn same_work(a: &Value, b: &Value, ea: &Evidence, eb: &Evidence) -> bool {
    let aid = py_string(&a["id"]);
    let bid = py_string(&b["id"]);
    if py_string(a.get("canonical_id").unwrap_or(&Value::Null)) == bid
        || py_string(b.get("canonical_id").unwrap_or(&Value::Null)) == aid
    {
        return true;
    }
    if eb.originals.contains(&aid) || ea.originals.contains(&bid) {
        return true;
    }
    compatible(&ea.authors, &eb.authors)
        && (!ea.isbn.is_disjoint(&eb.isbn)
            || eb
                .titles
                .contains(&base_title(a["title"].as_str().unwrap_or("")))
            || ea
                .titles
                .contains(&base_title(b["title"].as_str().unwrap_or(""))))
}

fn info(conflict: bool, merged: usize, alternatives: usize, corroborated: usize) -> Value {
    json!({"conflict":conflict,"merged":merged,"languageAlternatives":alternatives,"corroboratedAlternatives":corroborated})
}

pub fn reconcile_slot(
    input: &[Value],
    origin: &Value,
    preferred_language: &str,
    confirmation: Option<&Value>,
) -> (Option<Value>, Value) {
    let mut unique = BTreeMap::new();
    for row in input {
        unique.insert(py_string(&row["id"]), row.clone());
    }
    let mut rows: Vec<Value> = unique.into_values().collect();
    if rows.is_empty() {
        return (None, info(false, 0, 0, 0));
    }
    if rows.len() > 64 {
        return (
            None,
            json!({"conflict":true,"merged":0,"languageAlternatives":0,"limitExceeded":true}),
        );
    }
    let mut ev: Vec<Evidence> = rows.iter().map(evidence).collect();
    let mut corroborated = 0;
    if let Some(c) = confirmation {
        let expected: BTreeSet<String> = c
            .get("titles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(base_title)
            .collect();
        let ca: Vec<Value> = c
            .get("authors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let accepted: Vec<usize> = ev
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.titles.is_disjoint(&expected) && compatible(&e.authors, &ca))
            .map(|(i, _)| i)
            .collect();
        if !accepted.is_empty() {
            corroborated = rows.len() - accepted.len();
            rows = accepted.iter().map(|&i| rows[i].clone()).collect();
            ev = accepted.iter().map(|&i| ev[i].clone()).collect();
        }
    }
    let preferred = ev.iter().any(|e| e.languages.contains(preferred_language));
    let mut alternatives = 0;
    if preferred {
        let keep: Vec<usize> = ev
            .iter()
            .enumerate()
            .filter(|(_, e)| e.languages.is_empty() || e.languages.contains(preferred_language))
            .map(|(i, _)| i)
            .collect();
        alternatives = rows.len() - keep.len();
        rows = keep.iter().map(|&i| rows[i].clone()).collect();
        ev = keep.iter().map(|&i| ev[i].clone()).collect();
    }
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for i in 0..rows.len() {
        for j in 0..i {
            if same_work(&rows[i], &rows[j], &ev[i], &ev[j]) {
                let a = root(&mut parent, i);
                let b = root(&mut parent, j);
                parent[a] = b;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..rows.len() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let strong: Vec<Vec<usize>> = groups
        .values()
        .filter(|g| g.iter().any(|&i| !ev[i].authors.is_empty()))
        .cloned()
        .collect();
    let weak: Vec<(usize, Vec<usize>)> = groups
        .iter()
        .filter(|(_, g)| !g.iter().any(|&i| !ev[i].authors.is_empty()))
        .map(|(k, g)| (*k, g.clone()))
        .collect();
    for (key, g) in weak {
        let matches: Vec<Vec<usize>> = strong
            .iter()
            .filter(|s| {
                g.iter().any(|&i| {
                    s.iter().any(|&j| {
                        base_title(rows[i]["title"].as_str().unwrap_or(""))
                            == base_title(rows[j]["title"].as_str().unwrap_or(""))
                    })
                })
            })
            .cloned()
            .collect();
        if matches.len() == 1 {
            let target = groups
                .iter()
                .find(|(_, v)| **v == matches[0])
                .map(|(k, _)| *k)
                .unwrap();
            let add = groups.remove(&key).unwrap_or_default();
            groups.get_mut(&target).unwrap().extend(add);
        }
    }
    if groups.len() != 1 {
        return (None, info(true, 0, alternatives, corroborated));
    }
    let indices = groups.into_values().next().unwrap();
    let rank = |&i: &usize| {
        let row = &rows[i];
        let original = origin.get("provider").and_then(Value::as_str) == Some("hardcover")
            && py_string(origin.get("providerId").unwrap_or(&Value::Null)) == py_string(&row["id"]);
        let labelled = base_title(row["title"].as_str().unwrap_or(""))
            != words(row["title"].as_str().unwrap_or(""));
        (
            !original,
            labelled,
            ev[i].authors.is_empty(),
            -row.get("users_count").and_then(Value::as_i64).unwrap_or(0),
            row["id"].as_i64().unwrap_or(i64::MAX),
        )
    };
    let selected = *indices.iter().min_by_key(|i| rank(i)).unwrap();
    if ev[selected].authors.is_empty() {
        return (None, info(true, 0, alternatives, corroborated));
    }
    let original_authors = origin
        .get("authors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let selected_is_origin = origin.get("provider").and_then(Value::as_str) == Some("hardcover")
        && py_string(origin.get("providerId").unwrap_or(&Value::Null))
            == py_string(&rows[selected]["id"]);
    if selected_is_origin
        && !original_authors.is_empty()
        && !compatible(&original_authors, &ev[selected].authors)
    {
        return (None, info(true, 0, alternatives, corroborated));
    }
    let mut row = rows[selected].as_object().cloned().unwrap_or_default();
    let mut aliases = BTreeSet::new();
    let mut editions = Vec::new();
    for &i in &indices {
        if let Some(a) = rows[i].get("alternative_titles").and_then(Value::as_array) {
            for x in a.iter().filter_map(Value::as_str) {
                if !x.trim().is_empty() && x != rows[selected]["title"].as_str().unwrap_or("") {
                    aliases.insert(x.to_string());
                }
            }
        }
        if i != selected {
            if let Some(t) = rows[i]["title"].as_str() {
                if t != rows[selected]["title"].as_str().unwrap_or("") {
                    aliases.insert(t.to_string());
                }
            }
        }
        if let Some(es) = rows[i].get("editions").and_then(Value::as_array) {
            editions.extend(es.iter().cloned());
        }
    }
    row.insert(
        "alternative_titles".into(),
        json!(aliases.into_iter().take(100).collect::<Vec<_>>()),
    );
    row.insert(
        "editions".into(),
        Value::Array(editions.into_iter().take(100).collect()),
    );
    (
        Some(Value::Object(row)),
        info(false, indices.len() - 1, alternatives, corroborated),
    )
}

fn main_position(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => {
            let f = n.as_f64()?;
            if f.is_finite() && f.fract() == 0.0 && (1.0..=1000.0).contains(&f) {
                Some(f as i64)
            } else {
                None
            }
        }
        Value::String(s) => {
            let f = s.parse::<f64>().ok()?;
            if f.is_finite() && f.fract() == 0.0 && (1.0..=1000.0).contains(&f) {
                Some(f as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn reconcile_series(
    entries: &[Value],
    origin: &Value,
    expected: &Value,
    preferred_language: &str,
    confirmation: Option<&Value>,
) -> Value {
    let mut slots: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    let mut excluded = 0;
    let mut extras = 0;
    let mut invalid = 0;
    let mut observed = BTreeSet::new();
    let mut placeholders = Vec::new();
    let mut unresolved = 0;
    for entry in entries {
        let Some(e) = entry.as_object() else {
            invalid += 1;
            continue;
        };
        let Some(row) = e.get("book").and_then(Value::as_object) else {
            invalid += 1;
            continue;
        };
        if row.get("id").is_none()
            || row.get("id").is_some_and(Value::is_null)
            || row
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            invalid += 1;
            continue;
        }
        let p = main_position(e.get("position"));
        if placeholder(row["title"].as_str().unwrap_or("")) {
            if let Some(p) = p {
                observed.insert(p);
            }
            placeholders.push(p);
            continue;
        }
        if compilation(entry) {
            excluded += 1;
            continue;
        }
        if let Some(p) = p {
            observed.insert(p);
            slots.entry(p).or_default().push(Value::Object(row.clone()));
            continue;
        }
        let fractional = e.get("position").and_then(|v| {
            if v.is_boolean() {
                None
            } else {
                v.as_f64().or_else(|| v.as_str()?.parse().ok())
            }
        });
        if fractional.is_some_and(|n| {
            n.is_finite() && (0.0..=1000.0).contains(&n) && (n < 1.0 || n.fract() != 0.0)
        }) {
            extras += 1
        } else {
            unresolved += 1
        }
    }
    let mut selected = Vec::new();
    let mut conflicts = Vec::new();
    let mut merged = 0;
    let mut alternatives = 0;
    let mut corroborated = 0;
    let mut limited = Vec::new();
    for (p, rows) in slots {
        let c = confirmation.and_then(|v| v.get(p.to_string()).or_else(|| v.get(p as usize)));
        let (row, i) = reconcile_slot(&rows, origin, preferred_language, c);
        merged += i["merged"].as_u64().unwrap_or(0);
        alternatives += i["languageAlternatives"].as_u64().unwrap_or(0);
        corroborated += i["corroboratedAlternatives"].as_u64().unwrap_or(0);
        if i["limitExceeded"] == true {
            limited.push(p)
        }
        if i["conflict"] == true {
            conflicts.push(p)
        }
        if let Some(r) = row {
            selected.push(json!([p, r]));
        }
    }
    let mut ids: HashMap<String, Vec<i64>> = HashMap::new();
    for pair in &selected {
        ids.entry(py_string(&pair[1]["id"]))
            .or_default()
            .push(pair[0].as_i64().unwrap());
    }
    for ps in ids.values().filter(|p| p.len() > 1) {
        conflicts.extend(ps)
    }
    conflicts.sort();
    conflicts.dedup();
    selected.retain(|x| !conflicts.contains(&x[0].as_i64().unwrap()));
    let positions: BTreeSet<i64> = selected.iter().filter_map(|x| x[0].as_i64()).collect();
    let total = expected.as_i64().filter(|n| (1..=1000).contains(n));
    let extent = total.unwrap_or_else(|| observed.iter().next_back().copied().unwrap_or(0));
    let missing: Vec<i64> = (1..=extent).filter(|p| !positions.contains(p)).collect();
    let unexpected: Vec<i64> = observed
        .iter()
        .copied()
        .filter(|p| total.is_some_and(|n| *p > n))
        .collect();
    let ph: BTreeSet<i64> = placeholders.iter().flatten().copied().collect();
    json!({"selected":selected,"missing":missing,"conflicts":conflicts,"countMatches":total.is_some_and(|n|positions==(1..=n).collect()),"mergedEditions":merged,"languageAlternatives":alternatives,"excludedCompilations":excluded,"corroboratedAlternatives":corroborated,"correctedPositions":0,"unpositionedCount":unresolved,"placeholderPositions":ph,"unpositionedPlaceholders":placeholders.iter().filter(|p|p.is_none()).count(),"excludedCompanions":extras,"unexpectedPositions":unexpected,"invalidEntries":invalid,"observedPositions":observed,"limitedPositions":limited})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_placeholder_and_compilation_rules() {
        assert_eq!(base_title("Dune: Deluxe Edition"), "dune");
        assert!(placeholder("Untitled Book 3"));
        assert!(compilation(&json!({"book":{"title":"Books 1-3"}})));
    }
    #[test]
    fn slot_reconciliation_merges_supported_editions() {
        let rows = vec![
            json!({"id":1,"title":"Dune","contributions":[{"author":{"name":"Frank Herbert"}}],"editions":[]}),
            json!({"id":2,"title":"Dune: Deluxe Edition","contributions":[{"author":{"name":"F. Herbert"}}],"editions":[]}),
        ];
        let (row, info) = reconcile_slot(&rows, &json!({}), "en", None);
        assert_eq!(row.unwrap()["id"], 1);
        assert_eq!(info["merged"], 1);
    }
    #[test]
    fn series_reports_missing_conflicts_and_companions() {
        let entries = vec![
            json!({"position":1,"book":{"id":1,"title":"One","contributions":[{"author":{"name":"A Writer"}}]}}),
            json!({"position":2.5,"book":{"id":2,"title":"Extra","contributions":[{"author":{"name":"A Writer"}}]}}),
        ];
        let out = reconcile_series(&entries, &json!({}), &json!(2), "en", None);
        assert_eq!(out["missing"], json!([2]));
        assert_eq!(out["excludedCompanions"], 1);
    }
}
