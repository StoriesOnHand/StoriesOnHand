//! Durable, additive TV request scope. Mirrors Python `seasons.py`.
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

pub const SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS request_tv_scope(
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
 policy TEXT NOT NULL);"#;

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|i| i != 0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

fn seasons_of(policy: &Value) -> Vec<i64> {
    policy
        .get("seasons")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

/// Python `whole_season(policy, season)`.
pub fn whole_season(policy: Option<&Value>, season: i64) -> bool {
    match policy {
        None => season >= 1,
        Some(p) if p.get("mode").and_then(Value::as_str) == Some("all") => {
            season >= 1 || (season == 0 && truthy(p.get("includeSpecials")))
        }
        Some(p) => {
            let selected = p.get("seasons").and_then(Value::as_array);
            let Some(selected) = selected else {
                return false;
            };
            if selected.iter().any(|n| n.as_i64() == Some(season)) {
                return true;
            }
            let known_max = p.get("knownMax").and_then(Value::as_i64).unwrap_or(0);
            season > known_max && truthy(p.get("futureSeasons"))
        }
    }
}

fn episode_in(policy: &Value, season: i64, episode: Option<i64>) -> bool {
    let list = |key: &str| -> Vec<i64> {
        policy
            .get(key)
            .and_then(|m| m.get(season.to_string()))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    };
    if let Some(ep) = episode {
        if list("excludedEpisodes").contains(&ep) {
            return false;
        }
    }
    if whole_season(Some(policy), season) {
        return true;
    }
    let numbers = list("episodes");
    match episode {
        None => !numbers.is_empty(),
        Some(ep) => numbers.contains(&ep),
    }
}

/// Python `includes(policy, season, episode=None)`.
pub fn includes(policy: Option<&Value>, season: i64, episode: Option<i64>) -> bool {
    let Some(p) = policy else {
        return whole_season(None, season);
    };
    episode_in(p, season, episode)
}

/// Python `includes_unit(policy, unit)`.
pub fn includes_unit(policy: Option<&Value>, unit: &Value) -> bool {
    if let Some(pack) = unit.get("_pack").and_then(Value::as_array) {
        let fallback = unit.get("season").and_then(Value::as_i64);
        return pack.iter().all(|row| {
            let season = row.get("season").and_then(Value::as_i64).or(fallback).unwrap_or(0);
            let episode = row.get("episode").and_then(Value::as_i64).unwrap_or(0);
            includes(policy, season, Some(episode))
        });
    }
    match unit.get("season").and_then(Value::as_i64) {
        None => true,
        Some(season) => includes(policy, season, unit.get("episode").and_then(Value::as_i64)),
    }
}

fn sorted_json<T: Ord + Clone + serde::Serialize>(items: &[T]) -> Value {
    let mut v = items.to_vec();
    v.sort();
    v.dedup();
    serde_json::to_value(v).unwrap()
}

fn hash_policy(policy: &Value) -> String {
    use sha2::{Digest, Sha256};
    // sort_keys + compact separators, equivalent to Python's json.dumps.
    fn canonical(v: &Value) -> String {
        match v {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let inner: Vec<String> = keys
                    .iter()
                    .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical(&map[k.as_str()])))
                    .collect();
                format!("{{{}}}", inner.join(","))
            }
            Value::Array(a) => {
                let inner: Vec<String> = a.iter().map(canonical).collect();
                format!("[{}]", inner.join(","))
            }
            other => serde_json::to_string(other).unwrap(),
        }
    }
    let digest = Sha256::digest(canonical(policy).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Python `fingerprint(policy)`: empty for no policy, else canonical sha256.
pub fn fingerprint(policy: Option<&Value>) -> String {
    match policy {
        None => String::new(),
        Some(v) if v.is_null() => String::new(),
        Some(v) => hash_policy(v),
    }
}

pub struct SeasonRequests<'a> {
    pub conn: &'a Connection,
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE name=?",
        params![name],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

impl<'a> SeasonRequests<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, String> {
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    pub fn get(&self, request_id: i64) -> Result<Option<Value>, String> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT policy FROM request_tv_scope WHERE request_id=?",
                params![request_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(text) = row {
            return Ok(Some(serde_json::from_str(&text).map_err(|e| e.to_string())?));
        }
        if has_table(&self.conn, "history_import") {
            let mut stmt = self
                .conn
                .prepare("SELECT seasons FROM history_import WHERE request_id=?")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![request_id], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            let mut numbers: Vec<i64> = Vec::new();
            for encoded in rows {
                let encoded = encoded.map_err(|e| e.to_string())?;
                if let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&encoded) {
                    for n in list.iter().filter_map(Value::as_i64) {
                        if (0..=1000).contains(&n) {
                            numbers.push(n);
                        }
                    }
                }
            }
            if !numbers.is_empty() {
                numbers.sort_unstable();
                numbers.dedup();
                let max = *numbers.iter().max().unwrap();
                return Ok(Some(json!({
                    "mode": "selected",
                    "seasons": numbers,
                    "futureSeasons": false,
                    "knownMax": max
                })));
            }
        }
        Ok(None)
    }

    /// Python `validate(selection, item, episode_page=...)`. `episode_page`
    /// receives `(season, page)` and returns `{"season", "page", "items":[{"number":..}]}`.
    pub fn validate<F>(
        selection: &Value,
        item: &Value,
        episode_page: Option<F>,
    ) -> Result<Value, String>
    where
        F: Fn(i64, i64) -> Result<Value, String>,
    {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind != "tv" && kind != "anime" {
            return Err("Season choices are only available for shows.".to_string());
        }
        let sel = selection
            .as_object()
            .ok_or_else(|| "Choose the seasons to request.".to_string())?;
        if sel
            .keys()
            .any(|k| !matches!(k.as_str(), "seasons" | "futureSeasons" | "episodeSelection"))
        {
            return Err("Choose the seasons to request.".to_string());
        }
        let numbers = sel
            .get("seasons")
            .and_then(Value::as_array)
            .ok_or_else(|| "Choose at least one valid season.".to_string())?;
        let future = sel.get("futureSeasons").cloned().unwrap_or(json!(false));
        let future_bool = future
            .as_bool()
            .ok_or_else(|| "Choose at least one valid season.".to_string())?;
        if (numbers.is_empty() && !sel.contains_key("episodeSelection"))
            || numbers.len() > 1001
            || numbers.iter().any(|n| n.as_i64().is_none())
        {
            return Err("Choose at least one valid season.".to_string());
        }
        let numbers: Vec<i64> = numbers.iter().filter_map(Value::as_i64).collect();
        let known: Vec<i64> = item
            .get("seasonList")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|r| r.get("episodeCount").and_then(Value::as_i64).unwrap_or(0) > 0)
                    .filter_map(|r| r.get("number").and_then(Value::as_i64))
                    .collect()
            })
            .unwrap_or_default();
        if known.is_empty() || numbers.iter().any(|n| !known.contains(n)) {
            return Err("The season list changed. Open this title again before requesting.".to_string());
        }
        let regular: Vec<i64> = known.iter().copied().filter(|n| *n > 0).collect();
        let mut selected: Vec<i64> = numbers.clone();
        selected.sort_unstable();
        selected.dedup();
        let known_max = *known.iter().max().unwrap();
        let mut policy = json!({
            "mode": "selected",
            "seasons": selected,
            "futureSeasons": future_bool,
            "knownMax": known_max
        });
        if future_bool && regular.iter().all(|n| selected.contains(n)) {
            policy = json!({"mode": "all", "includeSpecials": selected.contains(&0)});
        }
        if let Some(choice) = sel.get("episodeSelection") {
            let c = choice
                .as_object()
                .ok_or_else(|| "Choose episodes from a listed season.".to_string())?;
            let keys: Vec<&str> = c.keys().map(String::as_str).collect();
            if keys.len() != 3
                || !["season", "page", "numbers"].iter().all(|k| c.contains_key(*k))
            {
                return Err("Choose episodes from a listed season.".to_string());
            }
            let season = c["season"].as_i64();
            let page = c["page"].as_i64();
            let episodes = c["numbers"].as_array();
            let season = match season {
                Some(s) if known.contains(&s) => s,
                _ => return Err("Choose a listed episode page.".to_string()),
            };
            let page = match page {
                Some(p) if (1..=200).contains(&p) => p,
                _ => return Err("Choose a listed episode page.".to_string()),
            };
            let episodes = episodes.ok_or_else(|| "Choose up to 50 listed episodes per page.".to_string())?;
            if episodes.is_empty()
                || episodes.len() > 50
                || episodes.iter().any(|n| !matches!(n.as_i64(), Some(v) if (1..=10000).contains(&v)))
            {
                return Err("Choose up to 50 listed episodes per page.".to_string());
            }
            let page_fn = episode_page.ok_or_else(|| "Episode information is unavailable.".to_string())?;
            let verified = page_fn(season, page)?;
            let verified_numbers: Vec<i64> = verified
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|r| r.get("number").and_then(Value::as_i64)).collect())
                .unwrap_or_default();
            if verified.get("season").and_then(Value::as_i64) != Some(season)
                || verified.get("page").and_then(Value::as_i64) != Some(page)
                || episodes
                    .iter()
                    .filter_map(Value::as_i64)
                    .any(|n| !verified_numbers.contains(&n))
            {
                return Err("The episode list changed. Open the season and choose again.".to_string());
            }
            if !whole_season(Some(&policy), season) {
                let nums: Vec<i64> = episodes.iter().filter_map(Value::as_i64).collect();
                policy["episodes"] = json!({ season.to_string(): sorted_json(&nums) });
            }
        }
        Ok(policy)
    }

    /// Python `merge(request_id, policy, existing_whole=False)`.
    pub fn merge(&self, request_id: i64, policy: &Value, existing_whole: bool) -> Result<Value, String> {
        let mut policy = policy.clone();
        let mut previous = self.get(request_id)?;
        if existing_whole && previous.is_none() {
            previous = Some(json!({"mode": "all", "includeSpecials": false}));
        }
        if let Some(prev) = &previous {
            let addition = policy.clone();
            let mut choices: std::collections::BTreeMap<String, Vec<i64>> = std::collections::BTreeMap::new();
            for source in [prev, &policy] {
                if let Some(eps) = source.get("episodes").and_then(Value::as_object) {
                    for (season, numbers) in eps {
                        let entry = choices.entry(season.clone()).or_default();
                        if let Some(list) = numbers.as_array() {
                            entry.extend(list.iter().filter_map(Value::as_i64));
                        }
                    }
                }
            }
            let prev_all = prev.get("mode").and_then(Value::as_str) == Some("all");
            let new_all = policy.get("mode").and_then(Value::as_str) == Some("all");
            if prev_all || new_all {
                policy = json!({
                    "mode": "all",
                    "includeSpecials": whole_season(Some(prev), 0) || whole_season(Some(&policy), 0)
                });
            } else {
                let mut merged_seasons = seasons_of(prev);
                merged_seasons.extend(seasons_of(&policy));
                let prev_future = truthy(prev.get("futureSeasons"));
                let new_future = truthy(policy.get("futureSeasons"));
                let known_max = if prev_future {
                    prev.get("knownMax").and_then(Value::as_i64).unwrap_or(0)
                        .min(policy.get("knownMax").and_then(Value::as_i64).unwrap_or(0))
                } else {
                    policy.get("knownMax").and_then(Value::as_i64).unwrap_or(0)
                };
                policy = json!({
                    "mode": "selected",
                    "seasons": sorted_json(&merged_seasons),
                    "futureSeasons": prev_future || new_future,
                    "knownMax": known_max
                });
            }
            let mut partial = Map::new();
            for (season, numbers) in &choices {
                let season_num = season.parse::<i64>().unwrap_or(0);
                if !whole_season(Some(&policy), season_num) {
                    partial.insert(season.clone(), sorted_json(numbers));
                }
            }
            if !partial.is_empty() {
                policy["episodes"] = Value::Object(partial);
            }
            let mut exclusions: std::collections::BTreeMap<String, Vec<i64>> = std::collections::BTreeMap::new();
            for source in [prev, &addition] {
                if let Some(excluded) = source.get("excludedEpisodes").and_then(Value::as_object) {
                    for (season, numbers) in excluded {
                        let season_num = season.parse::<i64>().unwrap_or(0);
                        let list = numbers.as_array().cloned().unwrap_or_default();
                        for number in list.iter().filter_map(Value::as_i64) {
                            if !includes(Some(prev), season_num, Some(number))
                                && !includes(Some(&addition), season_num, Some(number))
                            {
                                exclusions.entry(season.clone()).or_default().push(number);
                            }
                        }
                    }
                }
            }
            if !exclusions.is_empty() {
                let mut out = Map::new();
                for (key, list) in exclusions {
                    out.insert(key, sorted_json(&list));
                }
                policy["excludedEpisodes"] = Value::Object(out);
            }
        }
        let episode_count: usize = policy
            .get("episodes")
            .and_then(Value::as_object)
            .map(|m| m.values().filter_map(Value::as_array).map(Vec::len).sum())
            .unwrap_or(0);
        if episode_count > 10000 {
            return Err("Choose whole seasons for selections over 10,000 individual episodes.".to_string());
        }
        if Some(&policy) != previous.as_ref() {
            self.store(request_id, &policy)?;
        }
        Ok(policy)
    }

    pub fn store(&self, request_id: i64, policy: &Value) -> Result<(), String> {
        let mut sorted = policy.clone();
        let canonical = canonical_sorted(&mut sorted);
        self.conn
            .execute(
                "INSERT INTO request_tv_scope VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy",
                params![request_id, serde_json::to_string(&canonical).unwrap()],
            )
            .map_err(|e| e.to_string())?;
        if has_table(&self.conn, "request_tv_refresh") {
            self.conn
                .execute(
                    "INSERT INTO request_tv_refresh(request_id,revision) SELECT ?,? \
                     WHERE EXISTS(SELECT 1 FROM job_subscription WHERE request_id=?) \
                     ON CONFLICT(request_id) DO UPDATE SET revision=excluded.revision",
                    params![request_id, fingerprint(Some(policy)), request_id],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Python `unmonitor(request_id, season, number)`.
    pub fn unmonitor(&self, request_id: i64, season: i64, number: i64) -> Result<(), String> {
        let mut policy = self.get(request_id)?;
        if !includes(policy.as_ref(), season, Some(number)) {
            return Ok(());
        }
        if policy.is_none() {
            policy = Some(json!({"mode": "all", "includeSpecials": false}));
        }
        let mut policy = policy.unwrap();
        let key = season.to_string();
        if whole_season(Some(&policy), season) {
            let mut excluded = policy
                .get("excludedEpisodes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut list: Vec<i64> = excluded
                .get(&key)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            list.push(number);
            excluded.insert(key.clone(), sorted_json(&list));
            let total: usize = excluded
                .values()
                .filter_map(Value::as_array)
                .map(Vec::len)
                .sum();
            if total > 10000 {
                return Err("Use smaller season selections before excluding more episodes.".to_string());
            }
            policy["excludedEpisodes"] = Value::Object(excluded);
        } else {
            if let Some(eps) = policy.get_mut("episodes").and_then(Value::as_object_mut) {
                if let Some(list) = eps.get_mut(&key).and_then(Value::as_array_mut) {
                    list.retain(|n| n.as_i64() != Some(number));
                    if list.is_empty() {
                        eps.remove(&key);
                    }
                }
            }
            if policy
                .get("episodes")
                .and_then(Value::as_object)
                .map(|m| m.is_empty())
                .unwrap_or(false)
            {
                policy.as_object_mut().unwrap().remove("episodes");
            }
        }
        let unit_key = format!("s{season:02}e{number:02}");
        let rows: Vec<(i64, String, String)> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT j.id,j.state,j.unit FROM acquisition_job j \
                     JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 \
                     AND (j.unit_key=? OR j.unit_key LIKE 'season-pack:%')",
                )
                .map_err(|e| e.to_string())?;
            let mapped = stmt
                .query_map(params![request_id, unit_key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| e.to_string())?;
            mapped.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        let mut affected: Vec<i64> = Vec::new();
        for (job_id, state, unit_text) in rows {
            let unit: Value = serde_json::from_str(&unit_text).map_err(|e| e.to_string())?;
            if let Some(pack) = unit.get("_pack").and_then(Value::as_array) {
                let fallback = unit.get("season").and_then(Value::as_i64);
                let contains = pack.iter().any(|entry| {
                    let s = entry.get("season").and_then(Value::as_i64).or(fallback);
                    let e = entry.get("episode").and_then(Value::as_i64);
                    (s, e) == (Some(season), Some(number))
                });
                if !contains {
                    continue;
                }
            }
            if includes_unit(Some(&policy), &unit) {
                continue;
            }
            if matches!(state.as_str(), "submitting" | "downloading" | "importing" | "uncertain") {
                return Err("This episode has an active download or import. Wait for it to finish before changing monitoring.".to_string());
            }
            if state != "available" && state != "removed" {
                affected.push(job_id);
            }
        }
        self.store(request_id, &policy)?;
        for job_id in &affected {
            self.conn
                .execute(
                    "DELETE FROM job_subscription WHERE request_id=? AND job_id=?",
                    params![request_id, job_id],
                )
                .map_err(|e| e.to_string())?;
            self.conn
                .execute(
                    "UPDATE acquisition_job SET detached=1 WHERE id=? \
                     AND NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=?)",
                    params![job_id, job_id],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn canonical_sorted(v: &mut Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                let val = map.get_mut(&k).unwrap();
                let sorted = canonical_sorted(val);
                out.insert(k, sorted);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter_mut().map(canonical_sorted).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("{} CREATE TABLE request(id INTEGER PRIMARY KEY); CREATE TABLE job_subscription(request_id INTEGER, job_id INTEGER, PRIMARY KEY(request_id,job_id)); CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, state TEXT, unit TEXT, unit_key TEXT, detached INTEGER DEFAULT 0);", SCHEMA)).unwrap();
        conn
    }

    #[test]
    fn includes_and_fingerprint() {
        let policy = json!({"mode": "selected", "seasons": [1], "futureSeasons": true, "knownMax": 2});
        assert!(whole_season(Some(&policy), 1));
        assert!(!whole_season(Some(&policy), 2));
        assert!(whole_season(Some(&policy), 3));
        assert!(includes(Some(&policy), 1, None));
        let partial = json!({"mode": "selected", "seasons": [], "futureSeasons": false, "knownMax": 2,
                             "episodes": {"1": [2, 4]}, "excludedEpisodes": {"2": [1]}});
        assert!(includes(Some(&partial), 1, Some(2)));
        assert!(!includes(Some(&partial), 1, Some(3)));
        assert!(!includes(Some(&partial), 2, Some(1)));
        assert_eq!(fingerprint(None), "");
        assert_eq!(fingerprint(Some(&json!({"b": 1, "a": 2}))), fingerprint(Some(&json!({"a": 2, "b": 1}))));
        assert!(!includes_unit(Some(&partial), &json!({"season": 2, "episode": 1})));
        assert!(includes_unit(Some(&partial), &json!({"_pack": [{"season": 1, "episode": 2}]})));
    }

    #[test]
    fn validate_and_merge() {
        let item = json!({"kind": "tv", "seasonList": [{"number": 0, "episodeCount": 2}, {"number": 1, "episodeCount": 10}, {"number": 2, "episodeCount": 10}]});
        let policy = SeasonRequests::validate(&json!({"seasons": [1]}), &item, None::<fn(i64, i64) -> Result<Value, String>>).unwrap();
        assert_eq!(policy, json!({"mode": "selected", "seasons": [1], "futureSeasons": false, "knownMax": 2}));
        let all = SeasonRequests::validate(&json!({"seasons": [0, 1, 2], "futureSeasons": true}), &item, None::<fn(i64, i64) -> Result<Value, String>>).unwrap();
        assert_eq!(all, json!({"mode": "all", "includeSpecials": true}));
        let page = |season: i64, page: i64| Ok(json!({"season": season, "page": page, "items": [{"number": 1}, {"number": 2}]}));
        let picked = SeasonRequests::validate(&json!({"seasons": [], "episodeSelection": {"season": 1, "page": 1, "numbers": [2]}}), &item, Some(page)).unwrap();
        assert_eq!(picked["episodes"], json!({"1": [2]}));
        let err = SeasonRequests::validate(&json!({"seasons": [7]}), &item, None::<fn(i64, i64) -> Result<Value, String>>).unwrap_err();
        assert!(err.contains("season list changed"));
        let db = db();
        let cot = SeasonRequests::new(&db).unwrap();
        cot.conn.execute("INSERT INTO request VALUES(1)", []).unwrap();
        let merged = cot.merge(1, &picked, false).unwrap();
        assert_eq!(merged["episodes"], json!({"1": [2]}));
        let whole = cot.merge(1, &json!({"mode": "all", "includeSpecials": false}), false).unwrap();
        assert_eq!(whole["mode"], "all");
        assert_eq!(cot.get(1).unwrap().unwrap()["mode"], "all");
    }
}
