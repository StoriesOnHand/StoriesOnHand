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
    annotate_items(conn, &mut out);
    Ok(out)
}

// Provider ids are scoped by kind. A local PK is never a fallback provider id.
struct CardIdentity {
    id: i64,
    refs: Vec<String>,
    seasons: Value,
}

fn identity(conn: &Connection, item: &Value) -> Option<CardIdentity> {
    let kind = item["kind"].as_str()?;
    let supplied = item["catalogId"].as_i64();
    let reference = item["ref"].as_str().unwrap_or_default();
    let mut parts = reference.split(':');
    let provider = item["provider"].as_str().or_else(|| parts.next()).unwrap_or_default();
    let provider_id = match &item["providerId"] {
        Value::String(id) => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => reference.split(':').nth(2).unwrap_or_default().to_owned(),
    };
    let id = match supplied {
        Some(id) if id > 0 => id,
        Some(_) => return None,
        None => conn.prepare_cached("SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?")
            .ok()?.query_row([kind, provider, provider_id.as_str()], |r| r.get(0)).ok()?,
    };
    let (p, key, raw): (String, String, String) = conn.prepare_cached(
        "SELECT provider,provider_id,metadata FROM catalog WHERE id=? AND kind=?")
        .ok()?.query_row(rusqlite::params![id, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
    let canonical = format!("{p}:{kind}:{key}");
    if (!provider.is_empty() && provider != p) || (!provider_id.is_empty() && provider_id != key)
        || (!reference.is_empty() && reference != canonical) { return None; }
    let meta: Value = serde_json::from_str(&raw).ok()?;
    let mut refs = vec![canonical];
    for other in ["imdb", "tmdb", "tvdb", "anilist"] {
        if other == p { continue; }
        let Some(value) = meta.get(format!("{other}Id")).or_else(|| meta.get(format!("{other}_id"))) else { continue };
        let key = match value {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.trim().to_ascii_lowercase(),
            _ => continue,
        };
        let digits = if other == "imdb" { key.strip_prefix("tt").unwrap_or("") } else { &key };
        if digits.parse::<u64>().is_ok_and(|v| v > 0) { refs.push(format!("{other}:{kind}:{key}")); }
    }
    let seasons = meta.get("seasonList").filter(|x| x.as_array().is_some_and(|a| !a.is_empty()))
        .unwrap_or(&item["seasonList"]).clone();
    Some(CardIdentity { id, refs, seasons })
}

fn requested_set(conn: &Connection, ids: &[i64]) -> rusqlite::Result<HashSet<i64>> {
    if !table_exists(conn, "request") || ids.is_empty() { return Ok(HashSet::new()); }
    let marks = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let approved = if table_exists(conn, "request_approval") {
        "AND NOT EXISTS (SELECT 1 FROM request_approval a WHERE a.request_id=r.id AND a.state NOT IN ('pending','approved'))"
    } else { "" };
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT r.catalog_id FROM request r WHERE r.catalog_id IN ({marks}) {approved}"))?;
    stmt.query_map(params_from_iter(ids), |row| row.get::<_, i64>(0))?.collect()
}

fn usable_video(path: &std::path::Path, remote: bool) -> bool {
    path.is_absolute() && crate::media_placement::is_video(path)
        && !path.components().any(|part| part == std::path::Component::ParentDir || part.as_os_str() == ".storiesonhand-recycle")
        && (remote || path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
}

#[derive(Default)]
struct FileEvidence {
    movies: HashSet<i64>,
    episodes: HashMap<i64, HashSet<(i64,i64)>>,
    legacy: HashMap<i64, &'static str>,
}

impl FileEvidence {
    fn collect(conn: &Connection, cards: &[Option<CardIdentity>], ids: &[i64], config: &Value) -> rusqlite::Result<Self> {
        let mut out = Self::default();
        if ids.is_empty() { return Ok(out); }
        let mut aliases: HashMap<&str, i64> = HashMap::new();
        for card in cards.iter().flatten() {
            for key in &card.refs {
                // Do not attribute an ambiguous alias to either title.
                aliases.entry(key).and_modify(|id| if *id != card.id { *id = 0 }).or_insert(card.id);
            }
        }
        if table_exists(conn, "inventory_item") {
            let sql = if has_column(conn, "inventory_item", "source") {
                "SELECT payload,lower(source)='jellyfin' FROM inventory_item"
            } else { "SELECT payload,0 FROM inventory_item" };
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let Ok(entry) = serde_json::from_str::<Value>(&row.get::<_,String>(0)?) else { continue };
                let remote: bool = row.get(1)?;
                for raw in entry["refs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    let (key, suffix) = match raw.rsplit_once(':') {
                        Some((series, unit)) if series.matches(':').count() == 2 => (series, Some(unit)),
                        _ => (raw, None),
                    };
                    let Some(&id) = aliases.get(key).filter(|&&id| id > 0) else { continue };
                    let Some(kind) = key.split(':').nth(1) else { continue };
                    if entry["kind"].as_str().is_some_and(|k| k != kind) { continue; }
                    let paths = entry["paths"].as_array().into_iter().flatten().filter_map(Value::as_str);
                    if !matches!(kind, "movie" | "tv" | "anime") {
                        if paths.into_iter().any(|s| !s.is_empty()) { out.legacy.insert(id, "available"); }
                        continue;
                    }
                    if kind != "movie" && suffix.is_none() { continue; }
                    if !paths.into_iter().any(|path| usable_video(std::path::Path::new(path), remote)) { continue; }
                    out.record(id, kind, suffix.unwrap_or("title"), &Value::Null);
                }
            }
        }
        if !table_exists(conn, "acquisition_job") { return Ok(out); }
        let marks = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
        // Old databases without imported-file manifests only have the job aggregate.
        if !has_column(conn, "acquisition_job", "imported") || !table_exists(conn, "inventory_item") {
            let mut stmt = conn.prepare(&format!("SELECT catalog_id, SUM(state='available'), COUNT(*) FROM acquisition_job
                 WHERE detached=0 AND state<>'expanded' AND catalog_id IN ({marks})
                 GROUP BY catalog_id HAVING SUM(state='available') > 0"))?;
            for row in stmt.query_map(params_from_iter(ids), |row| {
                Ok((row.get(0)?, if row.get::<_, i64>(1)? == row.get::<_, i64>(2)? { "available" } else { "partial" }))
            })? { let (id, status) = row?; out.legacy.insert(id, status); }
            return Ok(out);
        }
        let Ok((root, shared)) = crate::engine_runtime::import_root(config) else { return Ok(out) };
        let Ok(root) = root.canonicalize() else { return Ok(out) };
        let mut stmt = conn.prepare(&format!("SELECT c.id,c.kind,j.unit_key,j.unit,j.imported FROM acquisition_job j
            JOIN catalog c ON c.id=j.catalog_id WHERE j.detached=0 AND j.state='available' AND j.imported IS NOT NULL
            AND j.catalog_id IN ({marks})"))?;
        let mut jobs = stmt.query(params_from_iter(ids))?;
        while let Some(row) = jobs.next()? {
            let Ok(import) = serde_json::from_str::<Value>(&row.get::<_,String>(4)?) else { continue };
            if import["root"] != (if shared { "library" } else { "test" }) { continue; }
            if import["files"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|file| {
                let path = std::path::Path::new(file);
                path.components().all(|p| matches!(p, std::path::Component::Normal(_)))
                    && root.join(path).canonicalize().is_ok_and(|p| p.starts_with(&root) && usable_video(&p, false))
            }) {
                let unit: Value = serde_json::from_str(&row.get::<_,String>(3)?).unwrap_or_default();
                out.record(row.get(0)?, &row.get::<_,String>(1)?, &row.get::<_,String>(2)?, &unit);
            }
        }
        Ok(out)
    }

    fn record(&mut self, id: i64, kind: &str, key: &str, unit: &Value) {
        if kind == "movie" && key == "title" { self.movies.insert(id); }
        if matches!(kind, "tv" | "anime")
            && let Some(pair) = crate::library_breakdown::job_season_episode(key, unit)
                .filter(|&(s, e)| s >= 0 && e > 0)
        {
            self.episodes.entry(id).or_default().insert(pair);
        }
    }

    fn status(&self, card: &CardIdentity) -> &'static str {
        if self.movies.contains(&card.id) { return "available"; }
        if let Some(owned) = self.episodes.get(&card.id) {
            let mut known = false;
            let mut complete = true;
            for row in card.seasons.as_array().into_iter().flatten() {
                let Some(s) = row["number"].as_i64().or_else(|| row["seasonNumber"].as_i64()).or_else(|| row["season"].as_i64()) else { continue };
                if s <= 0 { continue; }
                let n = row["episodeCount"].as_i64().unwrap_or(0);
                known = true;
                complete &= n > 0 && owned.iter().filter(|(season, ep)| *season == s && *ep <= n).count() as i64 == n;
            }
            return if known && complete { "available" } else { "partial" };
        }
        self.legacy.get(&card.id).copied().unwrap_or("missing")
    }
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
    annotate_with_config(conn, items, &Value::Null);
}

/// Only expose viewer-neutral flags; request/approver identities stay in their own routes.
pub fn annotate_with_config(conn: &Connection, items: &mut [Value], config: &Value) {
    if items.is_empty() { return; }
    let cards: Vec<_> = items.iter().map(|item| identity(conn, item)).collect();
    let ids: Vec<_> = cards.iter().flatten().map(|card| card.id).collect();
    let requested = requested_set(conn, &ids);
    let evidence = FileEvidence::collect(conn, &cards, &ids, config);
    let release_cols = has_column(conn, "catalog", "release_state");
    for (item, card) in items.iter_mut().zip(cards) {
        let Some(object) = item.as_object_mut() else { continue };
        let (Some(card), Ok(requested), Ok(evidence)) = (card, &requested, &evidence) else {
            object.insert("ownershipKnown".into(), json!(false));
            object.insert("availability".into(), json!("unknown"));
            object.remove("inLibrary");
            object.remove("requestedGlobally");
            continue;
        };
        let id = card.id;
        let availability = evidence.status(&card);
        object.remove("ownershipKnown");
        object.insert("catalogId".into(), json!(id));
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
