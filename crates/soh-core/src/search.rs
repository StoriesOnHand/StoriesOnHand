//! Local catalog search: normalization, relevance ranking and typo tolerance.
//!
//! Search is served from the local `catalog` table first (fast, works without
//! the network) and live provider results are merged in afterward. The same
//! scorer decides relevance for both, so a provider result that merely
//! mentions the query (e.g. Open Library returning "Cosmos" for "dune part
//! two") is dropped instead of polluting the list.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Lowercase, strip diacritics, replace punctuation with single spaces.
pub fn normalize(input: &str) -> String {
    let decomposed: String = input.nfkd().collect();
    let mut out = String::with_capacity(decomposed.len());
    let mut pending_space = false;
    for ch in decomposed.chars() {
        if is_combining_mark(ch) {
            continue;
        }
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else {
            pending_space = true;
        }
    }
    out
}

fn compact(normalized: &str) -> String {
    normalized.chars().filter(|ch| *ch != ' ').collect()
}

/// Optimal string alignment distance (Damerau-Levenshtein), early exit above
/// `limit` to stay cheap on long titles.
pub fn edit_distance_within(a: &str, b: &str, limit: usize) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > limit {
        return false;
    }
    let mut prev2: Vec<usize> = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut value = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(prev2[j - 2] + 1);
            }
            cur[j] = value;
            row_min = row_min.min(value);
        }
        if row_min > limit {
            return false;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()] <= limit
}

fn fuzzy_limit(token: &str) -> usize {
    match token.chars().count() {
        0..=3 => 0,
        4..=6 => 1,
        7..=10 => 2,
        _ => 2,
    }
}

fn token_fuzzy_match(query_token: &str, title_tokens: &[String]) -> bool {
    let limit = fuzzy_limit(query_token);
    if limit == 0 {
        return title_tokens.iter().any(|token| token == query_token);
    }
    title_tokens.iter().any(|token| {
        edit_distance_within(query_token, token, limit)
            || token.starts_with(query_token)
            || query_token.starts_with(token.as_str()) && token.chars().count() >= 4
    })
}

/// Relevance score of one name (title or alias) against a normalized query.
/// Higher is better; `None` means it does not match.
pub fn score_name(query: &str, name: &str) -> Option<i64> {
    let q = normalize(query);
    let n = normalize(name);
    if q.is_empty() || n.is_empty() {
        return None;
    }
    if n == q {
        return Some(1000);
    }
    let q_tokens: Vec<&str> = q.split_whitespace().collect();
    let n_tokens: Vec<String> = n.split_whitespace().map(str::to_string).collect();
    if n.starts_with(&q) {
        // A title that merely extends what was typed (Spider-Man for "spid")
        // should compete with an exact hit on a short obscure title ("Spid"):
        // they share the top band and popularity/rating/year break the tie.
        let extra = n_tokens.len().saturating_sub(q_tokens.len()) as i64;
        let beyond_first = (extra - 1).max(0);
        return Some(1000 - (beyond_first * 4).min(24) - (n.chars().count().saturating_sub(q.chars().count()) / 16) as i64);
    }
    // Every query token prefixes a title token. Prefer when the first token
    // matches the first title token (title starts with what was typed).
    if !q_tokens.is_empty()
        && q_tokens.iter().all(|token| n_tokens.iter().any(|title_token| title_token.starts_with(token)))
    {
        let first_match = n_tokens
            .first()
            .is_some_and(|first| first.starts_with(q_tokens[0]));
        let extra = n_tokens.len().saturating_sub(q_tokens.len()) as i64;
        return Some((if first_match { 850 } else { 800 }) - extra.min(40));
    }
    if n.contains(&q) {
        return Some(700);
    }
    // Every query token appears somewhere in the title ("two dune part").
    if !q_tokens.is_empty()
        && q_tokens
            .iter()
            .all(|token| n_tokens.iter().any(|title_token| title_token.contains(token)))
    {
        return Some(650);
    }
    // No-space typing ("duneparttwo").
    let qc = compact(&q);
    let nc = compact(&n);
    if qc.chars().count() >= 4 {
        if nc == qc {
            return Some(1000);
        }
        if nc.starts_with(&qc) {
            return Some(880);
        }
        if nc.contains(&qc) {
            return Some(690);
        }
        if edit_distance_within(&qc, &nc, 1) {
            return Some(460);
        }
        if nc.len() > qc.len() && nc.len() - qc.len() <= 4 && nc.split_once(&qc).is_some() {
            return Some(690);
        }
    }
    // Typo tolerance: every query token must be within the edit budget of a
    // title token.
    if q_tokens.len() <= 4
        && q_tokens.iter().all(|token| token_fuzzy_match(token, &n_tokens))
    {
        return Some(420 - (n_tokens.len().saturating_sub(q_tokens.len()) as i64).min(30));
    }
    None
}

/// Score a normalized query against a title and any aliases/authors.
fn score_item(query: &str, item: &Value) -> Option<i64> {
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let mut best = score_name(query, title);
    if let Some(aliases) = item.get("aliases").and_then(Value::as_array) {
        for alias in aliases.iter().filter_map(Value::as_str).take(20) {
            if let Some(score) = score_name(query, alias) {
                best = Some(best.map_or(score, |current| current.max(score - 5)));
            }
        }
    }
    if let Some(authors) = item.get("authors").and_then(Value::as_array) {
        let q = normalize(query);
        let q_tokens: Vec<&str> = q.split_whitespace().collect();
        if !q_tokens.is_empty() {
            let names: Vec<String> = authors
                .iter()
                .filter_map(Value::as_str)
                .take(8)
                .map(normalize)
                .collect();
            if names.iter().any(|name| {
                name == &q
                    || name.starts_with(&q)
                    || q_tokens.iter().all(|token| name.split_whitespace().any(|part| part.starts_with(token)))
            }) {
                let author_score = if names.iter().any(|name| name == &q) { 360 } else { 320 };
                best = Some(best.map_or(author_score, |current| current.max(author_score)));
            }
        }
    }
    best
}

fn number(item: &Value, key: &str) -> f64 {
    match item.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn year_value(item: &Value) -> i64 {
    item.get("year")
        .and_then(Value::as_str)
        .and_then(|text| text.get(..4))
        .and_then(|text| text.parse().ok())
        .or_else(|| item.get("year").and_then(Value::as_i64))
        .unwrap_or(0)
}

fn sort_ranked(ranked: &mut [(i64, Value)]) {
    ranked.sort_by(|(score_a, item_a), (score_b, item_b)| {
        score_b
            .cmp(score_a)
            .then_with(|| number(item_b, "popularity").partial_cmp(&number(item_a, "popularity")).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| number(item_b, "rating").partial_cmp(&number(item_a, "rating")).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| year_value(item_b).cmp(&year_value(item_a)))
            .then_with(|| item_a.get("catalogId").and_then(Value::as_i64).cmp(&item_b.get("catalogId").and_then(Value::as_i64)))
    });
}

fn dedupe_key(item: &Value) -> String {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let title = normalize(item.get("title").and_then(Value::as_str).unwrap_or(""));
    let year = year_value(item);
    if year == 0 {
        format!("{kind}|{title}|")
    } else {
        format!("{kind}|{title}|{year}")
    }
}

/// Filter, rank and de-duplicate an already-normalized item list (used when
/// merging live provider results into local catalog hits).
pub fn rank_items(query: &str, items: Vec<Value>) -> Vec<Value> {
    let mut ranked: Vec<(i64, Value)> = Vec::new();
    for item in items {
        if let Some(score) = score_item(query, &item) {
            ranked.push((score, item));
        }
    }
    sort_ranked(&mut ranked);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, item) in ranked {
        let key = dedupe_key(&item);
        if key.ends_with("||") {
            out.push(item);
            continue;
        }
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    rows.filter_map(Result::ok).any(|name| name == column)
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [table],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

const DEFAULT_LIMIT: usize = 160;

/// Search the local catalog by title, alias and author.
///
/// The returned items are ranked by relevance, de-duplicated and annotated
/// with `inLibrary`, `requestedGlobally`, `releaseState` and `releaseDate`.
pub fn local_search(
    conn: &Connection,
    query: &str,
    kinds: &[&str],
    limit: usize,
) -> Result<Vec<Value>, rusqlite::Error> {
    let q = normalize(query);
    if q.is_empty() || kinds.is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.max(1);
    let release_expr = if has_column(conn, "catalog", "release_state") {
        "COALESCE(release_state,'')"
    } else {
        "''"
    };
    let date_expr = if has_column(conn, "catalog", "release_date") {
        "COALESCE(release_date,'')"
    } else {
        "''"
    };
    let marks = std::iter::repeat_n("?", kinds.len()).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id,kind,provider,provider_id,title,metadata,{release_expr},{date_expr},
                CASE WHEN json_valid(metadata) THEN json_extract(metadata,'$.aliases') ELSE NULL END,
                CASE WHEN json_valid(metadata) THEN json_extract(metadata,'$.authors') ELSE NULL END
         FROM catalog WHERE kind IN ({marks})"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(kinds.iter()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
        ))
    })?;

    let mut hits: Vec<(i64, i64, String, String, String, String, String, String, String, String)> = Vec::new();
    for row in rows {
        let (id, kind, provider, provider_id, title, metadata, release_state, release_date, aliases, authors) = row?;
        let mut score = score_name(&q, &title);
        if let Some(raw) = aliases.as_deref() {
            if let Ok(Value::Array(values)) = serde_json::from_str::<Value>(raw) {
                for alias in values.iter().filter_map(Value::as_str).take(20) {
                    if let Some(alias_score) = score_name(&q, alias) {
                        let adjusted = alias_score - 5;
                        score = Some(score.map_or(adjusted, |current| current.max(adjusted)));
                    }
                }
            }
        }
        if let Some(raw) = authors.as_deref() {
            if let Ok(Value::Array(values)) = serde_json::from_str::<Value>(raw) {
                let q_tokens: Vec<&str> = q.split_whitespace().collect();
                let names: Vec<String> = values.iter().filter_map(Value::as_str).take(8).map(normalize).collect();
                if !q_tokens.is_empty()
                    && names.iter().any(|name| {
                        name == &q
                            || name.starts_with(&q)
                            || q_tokens.iter().all(|token| name.split_whitespace().any(|part| part.starts_with(token)))
                    })
                {
                    let author_score = if names.iter().any(|name| name == &q) { 360 } else { 320 };
                    score = Some(score.map_or(author_score, |current| current.max(author_score)));
                }
            }
        }
        let Some(score) = score else { continue };
        hits.push((score, id, kind, provider, provider_id, title, metadata, release_state, release_date, String::new()));
    }
    // Best matches first; fetch metadata for a bounded pool so ranking can use
    // popularity / rating / year without parsing the whole catalog.
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let pool: Vec<_> = hits.into_iter().take(limit.saturating_mul(3).min(600)).collect();
    if pool.is_empty() {
        return Ok(Vec::new());
    }

    // Annotate availability once for the candidate pool.
    let ids: Vec<i64> = pool.iter().map(|hit| hit.1).collect();
    let requested = requested_set(conn, &ids);
    let library_refs = library_refs(conn);
    let available_jobs = available_job_set(conn, &ids);

    let mut ranked: Vec<(i64, Value)> = Vec::new();
    for (score, id, kind, provider, provider_id, title, metadata, release_state, release_date, _) in pool {
        let mut item: Value = serde_json::from_str(&metadata).unwrap_or_else(|_| json!({}));
        let Some(object) = item.as_object_mut() else { continue };
        object.insert("catalogId".into(), json!(id));
        object.insert("kind".into(), json!(kind));
        object.insert("provider".into(), json!(provider));
        object.insert("providerId".into(), json!(provider_id));
        object.insert("title".into(), json!(title));
        object.entry("ref").or_insert_with(|| json!(format!("{provider}:{kind}:{provider_id}")));
        object.insert("releaseState".into(), json!(release_state));
        if !release_date.is_empty() {
            object.insert("releaseDate".into(), json!(release_date));
        }
        let reference = object.get("ref").and_then(Value::as_str).unwrap_or("").to_string();
        let availability = library_status(&reference, &library_refs, available_jobs.get(&id), object.get("seasonList"));
        object.insert("inLibrary".into(), json!(availability != "missing"));
        object.insert("availability".into(), json!(availability));
        object.insert("requestedGlobally".into(), json!(requested.contains(&id)));
        ranked.push((score, item));
    }
    sort_ranked(&mut ranked);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, item) in ranked {
        let key = dedupe_key(&item);
        if key.ends_with("||") {
            out.push(item);
        } else if seen.insert(key) {
            out.push(item);
        }
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

fn requested_set(conn: &Connection, ids: &[i64]) -> HashSet<i64> {
    let mut set = HashSet::new();
    if !table_exists(conn, "request") || ids.is_empty() {
        return set;
    }
    let marks = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let Ok(mut stmt) = conn.prepare(&format!("SELECT DISTINCT catalog_id FROM request WHERE catalog_id IN ({marks})")) else {
        return set;
    };
    if let Ok(rows) = stmt.query_map(params_from_iter(ids.iter()), |row| row.get::<_, i64>(0)) {
        for id in rows.flatten() {
            set.insert(id);
        }
    }
    set
}

fn available_job_set(conn: &Connection, ids: &[i64]) -> HashMap<i64, &'static str> {
    let mut statuses = HashMap::new();
    if !table_exists(conn, "acquisition_job") || ids.is_empty() {
        return statuses;
    }
    let marks = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT catalog_id, SUM(state='available'), COUNT(*) FROM acquisition_job
         WHERE detached=0 AND state<>'expanded' AND catalog_id IN ({marks})
         GROUP BY catalog_id HAVING SUM(state='available') > 0"
    )) else {
        return statuses;
    };
    if let Ok(rows) = stmt.query_map(params_from_iter(ids.iter()), |row| {
        let ready = row.get::<_, i64>(1)?;
        let total = row.get::<_, i64>(2)?;
        Ok((row.get::<_, i64>(0)?, if ready == total { "available" } else { "partial" }))
    }) {
        statuses.extend(rows.flatten());
    }
    statuses
}

fn library_status(reference: &str, refs: &(HashSet<String>, crate::inventory::EpisodeIndex), jobs: Option<&&'static str>, seasons: Option<&Value>) -> &'static str {
    if let Some(owned) = refs.1.get(reference) {
        let mut known = false;
        let mut complete = true;
        let mut any = false;
        for row in seasons.and_then(Value::as_array).into_iter().flatten() {
            let Some(s) = row["number"].as_i64().or_else(|| row["seasonNumber"].as_i64()).or_else(|| row["season"].as_i64()) else { continue };
            if s <= 0 { continue; }
            let n = row["episodeCount"].as_i64().unwrap_or(0);
            if n <= 0 { complete = false; continue; }
            known = true;
            let count = owned.iter().filter(|(season, ep)| *season == s && *ep <= n).count() as i64;
            any |= count > 0;
            complete &= count == n;
        }
        if !known || any { return if known && complete { "available" } else { "partial" }; }
    }
    jobs.copied().unwrap_or_else(|| if refs.0.contains(reference) { "available" } else { "missing" })
}

fn library_refs(conn: &Connection) -> (HashSet<String>, crate::inventory::EpisodeIndex) {
    let mut refs = HashSet::new();
    let mut episodes = crate::inventory::EpisodeIndex::new();
    let sql = if has_column(conn, "inventory_item", "source") {
        "SELECT payload,lower(source)='jellyfin' FROM inventory_item"
    } else { "SELECT payload,0 FROM inventory_item" };
    if let Ok(mut stmt) = conn.prepare(sql) {
        if let Ok(rows) = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))) {
            for (raw, jellyfin) in rows.flatten() {
                let Ok(entry) = serde_json::from_str::<Value>(&raw) else { continue };
                if !entry["paths"].as_array().is_some_and(|v| !v.is_empty()) { continue; }
                crate::inventory::index_episodes(&mut episodes, &entry, jellyfin);
                for reference in entry["refs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if reference.split(':').count() == 3 { refs.insert(reference.to_owned()); }
                }
            }
        }
    }
    (refs, episodes)
}

/// Keep only items that pass the availability filter. Used by the route for
/// callers that ask for a specific status.
pub fn filter_availability(items: Vec<Value>, availability: &str) -> Vec<Value> {
    if availability.is_empty() || availability == "any" {
        return items;
    }
    items
        .into_iter()
        .filter(|item| {
            let in_library = item.get("inLibrary").and_then(Value::as_bool).unwrap_or(false);
            let requested = item.get("requestedGlobally").and_then(Value::as_bool).unwrap_or(false);
            let release = item.get("releaseState").and_then(Value::as_str).unwrap_or("");
            let unreleased = matches!(release, "unreleased" | "unknown");
            match availability {
                "library" => in_library,
                "requested" => requested && !in_library,
                "unreleased" => unreleased && !in_library,
                "missing" => !in_library && !requested && !unreleased,
                _ => true,
            }
        })
        .collect()
}

/// Attach `inLibrary`, `availability`, `requestedGlobally` and release state to
/// already-normalized items (used after live provider results are stored).
pub fn annotate_items(conn: &Connection, items: &mut [Value]) {
    let ids: Vec<i64> = items
        .iter()
        .filter_map(|item| item.get("catalogId").and_then(Value::as_i64))
        .collect();
    let requested = requested_set(conn, &ids);
    let available_jobs = available_job_set(conn, &ids);
    let library_refs = library_refs(conn);
    let release_cols = has_column(conn, "catalog", "release_state");
    for item in items {
        let Some(object) = item.as_object_mut() else { continue };
        let id = object.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
        let reference = object.get("ref").and_then(Value::as_str).unwrap_or("").to_string();
        let availability = library_status(&reference, &library_refs, available_jobs.get(&id), object.get("seasonList"));
        object.insert("inLibrary".into(), json!(availability != "missing"));
        object.insert("availability".into(), json!(availability));
        object.insert("requestedGlobally".into(), json!(requested.contains(&id)));
        if release_cols && id > 0 {
            if let Ok((state, date)) = conn.query_row(
                "SELECT COALESCE(release_state,''),COALESCE(release_date,'') FROM catalog WHERE id=?",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            ) {
                object.insert("releaseState".into(), json!(state));
                if !date.is_empty() {
                    object.insert("releaseDate".into(), json!(date));
                }
            }
        }
    }
}

/// Counts per kind for facet rails.
pub fn kind_counts(items: &[Value]) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for item in items {
        if let Some(kind) = item.get("kind").and_then(Value::as_str) {
            *counts.entry(kind.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ignores_case_punctuation_and_diacritics() {
        assert_eq!(normalize("Dune: Part Two"), "dune part two");
        assert_eq!(normalize("Amélie!"), "amelie");
        assert_eq!(normalize("Spider-Man"), "spider man");
        assert_eq!(normalize("  The   Lord of the Rings  "), "the lord of the rings");
    }

    #[test]
    fn prefix_and_typo_scores() {
        assert_eq!(score_name("spid", "Spider-Man"), Some(1000));
        assert!(score_name("aveng", "Avengers: Endgame").unwrap() > 800);
        assert!(score_name("dune part two", "Dune: Part Two").unwrap() == 1000);
        assert!(score_name("duneparttwo", "Dune: Part Two").unwrap() >= 880);
        assert!(score_name("spidrman", "Spider-Man").is_some());
        assert!(score_name("avngers", "The Avengers").is_some());
        assert!(score_name("zzzzqqq", "Dune").is_none());
        assert!(score_name("dune", "Cosmos").is_none());
    }

    #[test]
    fn exact_title_beats_longer_title_and_author_matches_are_kept() {
        let items = vec![
            json!({"title":"Spid","kind":"movie","catalogId":1,"year":"2019"}),
            json!({"title":"Spider-Man","kind":"movie","catalogId":2,"year":"2002"}),
            json!({"title":"Spider-Man: No Way Home","kind":"movie","catalogId":3,"year":"2021"}),
            json!({"title":"Spiders","kind":"movie","catalogId":4,"year":"2020"}),
        ];
        let ranked = rank_items("spider", items);
        assert!(ranked.iter().take(3).any(|item| item["title"] == "Spider-Man"));
        assert_eq!(ranked.last().unwrap()["title"], "Spid");
        let authors = vec![json!({"title":"Some Book","kind":"book","authors":["Frank Herbert"]})];
        assert_eq!(rank_items("frank herbert", authors).len(), 1);
    }

    #[test]
    fn duplicates_same_title_and_year_collapse() {
        let items = vec![
            json!({"title":"Dune Part Two","kind":"book","year":"2025","catalogId":1}),
            json!({"title":"Dune: Part Two","kind":"book","year":"2025","catalogId":2}),
            json!({"title":"Dune: Part Two","kind":"movie","year":"2024","catalogId":3}),
        ];
        let ranked = rank_items("dune part two", items);
        assert_eq!(ranked.len(), 2);
        assert!(ranked.iter().any(|item| item["kind"] == "movie"));
        assert!(ranked.iter().any(|item| item["kind"] == "book"));
    }

    #[test]
    fn search_and_provider_results_preserve_partial_library_status() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,release_state TEXT,release_date TEXT);
             CREATE TABLE acquisition_job(catalog_id INTEGER,detached INTEGER,state TEXT);
             INSERT INTO catalog VALUES(1,'tv','tmdb','9','Example','{}','','');
             INSERT INTO acquisition_job VALUES(1,0,'available'),(1,0,'queued'),(1,1,'failed'),(1,0,'expanded');",
        ).unwrap();
        let mut hits = local_search(&conn, "Example", &["tv"], 20).unwrap();
        assert_eq!(hits[0]["availability"], "partial");
        assert_eq!(hits[0]["inLibrary"], true);
        annotate_items(&conn, &mut hits);
        assert_eq!(hits[0]["availability"], "partial");
        conn.execute("UPDATE acquisition_job SET state='available' WHERE state='queued'", []).unwrap();
        annotate_items(&conn, &mut hits);
        assert_eq!(hits[0]["availability"], "available");
    }

    #[test]
    fn local_search_indexes_title_alias_author_and_annotates_status() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,release_state TEXT DEFAULT '',release_date TEXT DEFAULT '');
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);
             INSERT INTO catalog VALUES(1,'manhwa','anilist','1','Solo Leveling','{\"aliases\":[\"honjaman\"]}','','');
             INSERT INTO catalog VALUES(2,'movie','tmdb','2','Dune: Part Two','{}','released','2024-03-01');
             INSERT INTO catalog VALUES(3,'movie','tmdb','3','Cosmos','{\"popularity\":99}','','');
             INSERT INTO request VALUES(1,1);",
        )
        .unwrap();
        let hits = local_search(&conn, "honjaman", &["manhwa"], 20).unwrap();
        assert_eq!(hits[0]["title"], "Solo Leveling");
        assert_eq!(hits[0]["requestedGlobally"], true);
        assert_eq!(hits[0]["inLibrary"], false);
        let hits = local_search(&conn, "dune part two", &["movie"], 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["releaseState"], "released");
        let hits = local_search(&conn, "duneparttwo", &["movie"], 20).unwrap();
        assert_eq!(hits.len(), 1);
        let hits = local_search(&conn, "dune", &["movie"], 20).unwrap();
        assert_eq!(hits.len(), 1, "unrelated Cosmos must not match");
    }
}
