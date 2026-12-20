//! Per-account categories and US video rating caps; unrated minors fail closed.
//! Mirrors Python `content_policy.py`.
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub const KINDS: [&str; 9] = [
    "movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon",
];
pub const VIDEO: [&str; 3] = ["movie", "tv", "anime"];
pub const MOVIE: [(&str, i64); 5] = [("G", 0), ("PG", 1), ("PG-13", 2), ("R", 3), ("NC-17", 4)];
pub const TV: [(&str, i64); 7] = [
    ("TV-Y", 0), ("TV-G", 0), ("TV-Y7", 1), ("TV-Y7-FV", 1), ("TV-PG", 2), ("TV-14", 3), ("TV-MA", 4),
];

fn rank(scale: &[(&str, i64)], value: &str) -> Option<i64> {
    scale.iter().find(|(k, _)| *k == value).map(|(_, v)| *v)
}

fn valid_rating(scale: &[(&str, i64)], value: &str) -> bool {
    scale.iter().any(|(k, _)| *k == value)
}

/// Python `video_certification(item)`.
pub fn video_certification(item: &Value) -> Option<&'static str> {
    let scale: &[(&str, i64)] = if item.get("kind").and_then(Value::as_str) == Some("movie") {
        &MOVIE
    } else {
        &TV
    };
    let values = item.get("usRatings").and_then(Value::as_array);
    let raw: Vec<Option<&str>> = match values {
        Some(list) if !list.is_empty() => list.iter().map(|v| v.as_str()).collect(),
        _ => vec![item.get("certification").and_then(Value::as_str)],
    };
    let mut best: Option<(&'static str, i64)> = None;
    for entry in raw.into_iter().flatten() {
        if let Some((name, score)) = scale.iter().find(|(k, _)| *k == entry) {
            if best.map(|(_, s)| *score > s).unwrap_or(true) {
                best = Some((name, *score));
            }
        }
    }
    best.map(|(k, _)| k)
}

fn default_policy() -> Value {
    json!({
        "age": Value::Null,
        "allowedKinds": KINDS.to_vec(),
        "movieRating": Value::Null,
        "tvRating": Value::Null,
        "matureSources": false
    })
}

pub struct ContentPolicies<'a> {
    conn: &'a Connection,
}

impl<'a> ContentPolicies<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, String> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);\
             CREATE TABLE IF NOT EXISTS title_audience(ref TEXT PRIMARY KEY,min_age INTEGER NOT NULL);",
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    pub fn fingerprint(policy: &Value) -> String {
        let mut fields = Map::new();
        for key in ["age", "allowedKinds", "movieRating", "tvRating", "matureSources"] {
            fields.insert(key.to_string(), policy.get(key).cloned().unwrap_or(Value::Null));
        }
        fn canonical(v: &Value) -> String {
            match v {
                Value::Object(m) => {
                    let mut keys: Vec<&String> = m.keys().collect();
                    keys.sort();
                    let inner: Vec<String> = keys
                        .iter()
                        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical(&m[k.as_str()])))
                        .collect();
                    format!("{{{}}}", inner.join(","))
                }
                Value::Array(a) => {
                    format!("[{}]", a.iter().map(canonical).collect::<Vec<_>>().join(","))
                }
                other => serde_json::to_string(other).unwrap(),
            }
        }
        let digest = Sha256::digest(canonical(&Value::Object(fields)).as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn get(&self, user_id: i64) -> Result<Value, String> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT settings FROM user_content_policy WHERE user_id=?",
                params![user_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let mut policy = match row {
            Some(text) => serde_json::from_str(&text).map_err(|e| e.to_string())?,
            None => default_policy(),
        };
        if policy.get("matureSources").is_none() {
            policy["matureSources"] = json!(false);
        }
        let movie = policy.get("movieRating").and_then(Value::as_str).unwrap_or("");
        let tv = policy.get("tvRating").and_then(Value::as_str).unwrap_or("");
        if matches!(movie, "G" | "PG" | "PG-13")
            || matches!(tv, "TV-Y" | "TV-G" | "TV-Y7" | "TV-Y7-FV" | "TV-PG" | "TV-14")
        {
            policy["matureSources"] = json!(false);
        }
        let allowed: Vec<String> = policy
            .get("allowedKinds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_else(|| KINDS.iter().map(|s| s.to_string()).collect());
        let visible: Vec<String> = allowed
            .into_iter()
            .filter(|k| k != "manhwa" || Self::manhwa_allowed(&policy))
            .collect();
        policy["visibleKinds"] = json!(visible);
        Ok(policy)
    }

    pub fn manhwa_allowed(policy: &Value) -> bool {
        if let Some(age) = policy.get("age").and_then(Value::as_i64) {
            if age < 13 {
                return false;
            }
        }
        if let Some(movie) = policy.get("movieRating").and_then(Value::as_str) {
            if rank(&MOVIE, movie).unwrap_or(0) < rank(&MOVIE, "PG-13").unwrap() {
                return false;
            }
        }
        if policy.get("age").map(|v| v.is_null()).unwrap_or(true)
            && policy.get("movieRating").map(|v| v.is_null()).unwrap_or(true)
        {
            if let Some(tv) = policy.get("tvRating").and_then(Value::as_str) {
                if rank(&TV, tv).unwrap_or(0) < rank(&TV, "TV-14").unwrap() {
                    return false;
                }
            }
        }
        true
    }

    pub fn normalize(body: &Value) -> Result<Value, String> {
        let Some(obj) = body.as_object() else {
            return Err("Check the content policy fields.".to_string());
        };
        if obj.keys().any(|k| {
            !matches!(k.as_str(), "age" | "allowedKinds" | "movieRating" | "tvRating" | "matureSources")
        }) {
            return Err("Check the content policy fields.".to_string());
        }
        let age = match obj.get("age") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) if n.as_i64().is_some() => {
                // Python `type(age) is int` rejects booleans and floats.
                let value = n.as_i64().unwrap();
                if !(0..=100).contains(&value) {
                    return Err("Choose an age from 0 to 100, or no age limit.".to_string());
                }
                Some(value)
            }
            _ => return Err("Choose an age from 0 to 100, or no age limit.".to_string()),
        };
        let kinds: Vec<String> = match obj.get("allowedKinds") {
            None => KINDS.iter().map(|s| s.to_string()).collect(),
            Some(Value::Array(items)) => {
                let mut out = Vec::new();
                for item in items {
                    let Some(kind) = item.as_str() else {
                        return Err("Choose supported categories.".to_string());
                    };
                    if !KINDS.contains(&kind) {
                        return Err("Choose supported categories.".to_string());
                    }
                    if !out.iter().any(|existing| existing == kind) {
                        out.push(kind.to_string());
                    }
                }
                out
            }
            _ => return Err("Choose supported categories.".to_string()),
        };
        let optional_rating = |key: &str, scale: &[(&str, i64)], message: &str| -> Result<Option<String>, String> {
            match obj.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) if valid_rating(scale, s) => Ok(Some(s.clone())),
                _ => Err(message.to_string()),
            }
        };
        let mut movie = optional_rating("movieRating", &MOVIE, "Choose a US movie rating.")?;
        let mut tv = optional_rating("tvRating", &TV, "Choose a US television rating.")?;
        let mut mature = match obj.get("matureSources") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => return Err("Choose whether to allow mature reading sources.".to_string()),
        };
        if let Some(age) = age {
            if movie.is_none() {
                movie = Some(
                    (if age < 7 {
                        "G"
                    } else if age < 13 {
                        "PG"
                    } else if age < 17 {
                        "PG-13"
                    } else if age < 18 {
                        "R"
                    } else {
                        "NC-17"
                    })
                    .to_string(),
                );
            }
            if tv.is_none() {
                tv = Some(
                    (if age < 7 {
                        "TV-G"
                    } else if age < 14 {
                        "TV-PG"
                    } else if age < 17 {
                        "TV-14"
                    } else {
                        "TV-MA"
                    })
                    .to_string(),
                );
            }
            mature = false;
        }
        Ok(json!({
            "age": age,
            "allowedKinds": kinds,
            "movieRating": movie,
            "tvRating": tv,
            "matureSources": mature
        }))
    }

    pub fn save(&mut self, user_id: i64, body: &Value) -> Result<Value, String> {
        let policy = Self::normalize(body)?;
        self.conn
            .execute(
                "INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings",
                params![user_id, serde_json::to_string(&policy).unwrap()],
            )
            .map_err(|e| e.to_string())?;
        Ok(policy)
    }

    fn policy_setting<'b>(&self, policy: &'b Value, key: &str) -> Option<&'b str> {
        policy.get(key).and_then(Value::as_str)
    }

    pub fn needs_rating(&self, policy: &Value, item: &Value) -> bool {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if !VIDEO.contains(&kind) {
            return false;
        }
        let cap = if kind == "movie" {
            self.policy_setting(policy, "movieRating")
        } else {
            self.policy_setting(policy, "tvRating")
        };
        cap.is_some()
    }

    pub fn permits(&self, policy: &Value, item: &Value) -> Result<bool, String> {
        if !Self::categories_allowed(policy, item) {
            return Ok(false);
        }
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let truthy = |v: Option<&Value>| match v {
            Some(Value::Bool(b)) => *b,
            Some(Value::Null) | None => false,
            Some(Value::Number(n)) => n.as_i64().map(|i| i != 0).unwrap_or(true),
            Some(Value::String(s)) => !s.is_empty(),
            _ => true,
        };
        if !VIDEO.contains(&kind)
            && (truthy(item.get("requiresMature"))
                || truthy(item.get("isAdult"))
                || item.get("sourceMaturity").and_then(Value::as_str) == Some("adult"))
            && !truthy(policy.get("matureSources"))
        {
            return Ok(false);
        }
        if VIDEO.contains(&kind) {
            let scale: &[(&str, i64)] = if kind == "movie" { &MOVIE } else { &TV };
            let cap = if kind == "movie" {
                self.policy_setting(policy, "movieRating")
            } else {
                self.policy_setting(policy, "tvRating")
            };
            if let Some(age) = policy.get("age").and_then(Value::as_i64) {
                if let Some(review) = self.reviewed_age(item, false)? {
                    if review > age {
                        return Ok(false);
                    }
                }
            }
            let Some(cap) = cap else {
                return Ok(true);
            };
            return Ok(match (video_certification(item), rank(scale, cap)) {
                (Some(rating), Some(cap_score)) => {
                    rank(scale, rating).map(|score| score <= cap_score).unwrap_or(false)
                }
                _ => false,
            });
        }
        let mut reading_age = policy.get("age").and_then(Value::as_i64);
        let mut categories: Vec<String> = item
            .get("categories")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if !categories.iter().any(|c| c == kind) {
            categories.push(kind.to_string());
        }
        if reading_age.is_none()
            && categories.iter().any(|c| c == "manhwa")
            && policy.get("movieRating").and_then(Value::as_str).is_some()
        {
            reading_age = match policy["movieRating"].as_str().unwrap() {
                "G" => Some(0),
                "PG" => Some(10),
                "PG-13" => Some(13),
                "R" => Some(17),
                "NC-17" => Some(18),
                _ => None,
            };
        }
        let Some(limit) = reading_age else {
            return Ok(true);
        };
        Ok(matches!(self.reviewed_age(item, true)?, Some(age) if age <= limit))
    }

    fn reviewed_age(&self, item: &Value, inherit: bool) -> Result<Option<i64>, String> {
        let Some(reference) = item.get("ref").and_then(Value::as_str) else {
            return Ok(None);
        };
        let age: Option<i64> = self
            .conn
            .query_row(
                "SELECT min_age FROM title_audience WHERE ref=?",
                params![reference],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if age.is_some() || !inherit {
            return Ok(age);
        }
        let mut series = item.get("seriesRef").and_then(Value::as_str).map(String::from);
        let has_catalog = self
            .conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='catalog'",
                [],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some();
        if series.is_none() && has_catalog {
            let parts: Vec<&str> = reference.splitn(3, ':').collect();
            if parts.len() == 3 {
                let stored: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT metadata FROM catalog WHERE provider=? AND kind=? AND provider_id=?",
                        params![parts[0], parts[1], parts[2]],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some(text) = stored {
                    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&text) {
                        series = m.get("seriesRef").and_then(Value::as_str).map(String::from);
                    }
                }
            }
        }
        let Some(series) = series else {
            return Ok(None);
        };
        self.conn
            .query_row(
                "SELECT min_age FROM title_audience WHERE ref=?",
                params![series],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn rating_details(&self, item: &Value) -> Result<Value, String> {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let video = VIDEO.contains(&kind);
        let rating = if video { video_certification(item) } else { None };
        let provider = item.get("provider").and_then(Value::as_str);
        Ok(json!({
            "certification": rating,
            "ratingSource": if rating.is_some() && provider == Some("tmdb") { Some("TMDB") } else { None },
            "ratingRegion": if rating.is_some() { Some("US") } else { None },
            "minimumAge": self.reviewed_age(item, !video)?,
            "sourceMaturity": if !video { item.get("sourceMaturity").cloned() } else { None },
            "sourceMaturityProvider": if !video { item.get("sourceMaturityProvider").cloned() } else { None },
        }))
    }

    pub fn categories_allowed(policy: &Value, item: &Value) -> bool {
        let mut categories: Vec<String> = item
            .get("categories")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .filter(|k| KINDS.contains(k))
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if categories.is_empty() {
            if let Some(kind) = item.get("kind").and_then(Value::as_str) {
                categories.push(kind.to_string());
            }
        }
        if categories.iter().any(|c| c == "manhwa") && !Self::manhwa_allowed(policy) {
            return false;
        }
        let allowed: Vec<String> = policy
            .get("allowedKinds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        categories.iter().all(|c| allowed.contains(c))
    }

    pub fn audience(&self, reference: &str, min_age: Option<i64>) -> Result<(), String> {
        if let Some(age) = min_age {
            if !(0..=21).contains(&age) {
                return Err("Choose a minimum age from 0 to 21, or clear the review.".to_string());
            }
        }
        match min_age {
            None => self.conn.execute("DELETE FROM title_audience WHERE ref=?", params![reference]),
            Some(age) => self.conn.execute(
                "INSERT INTO title_audience VALUES(?,?) ON CONFLICT(ref) DO UPDATE SET min_age=excluded.min_age",
                params![reference, age],
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn merge(&mut self, target: i64, sources: &[i64]) -> Result<(), String> {
        let mut policies = Vec::new();
        for identity in std::iter::once(target).chain(sources.iter().copied()) {
            policies.push(self.get(identity)?);
        }
        let is_restrictive = |p: &Value| -> bool {
            p.get("age").and_then(Value::as_i64).is_some()
                || p.get("movieRating").and_then(Value::as_str).is_some()
                || p.get("tvRating").and_then(Value::as_str).is_some()
                || !p.get("matureSources").and_then(Value::as_bool).unwrap_or(false)
                || {
                    let set: std::collections::BTreeSet<String> = p["allowedKinds"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    let full: std::collections::BTreeSet<String> = KINDS.iter().map(|s| s.to_string()).collect();
                    set != full
                }
        };
        if !policies.iter().any(is_restrictive) {
            return Ok(());
        }
        let ages: Vec<i64> = policies.iter().filter_map(|p| p.get("age").and_then(Value::as_i64)).collect();
        let movies: Vec<&str> = policies.iter().filter_map(|p| p.get("movieRating").and_then(Value::as_str)).collect();
        let shows: Vec<&str> = policies.iter().filter_map(|p| p.get("tvRating").and_then(Value::as_str)).collect();
        let policy = json!({
            "age": ages.iter().min(),
            "allowedKinds": KINDS.iter().filter(|kind| policies.iter().all(|p| {
                p["allowedKinds"].as_array().map(|a| a.iter().any(|v| v.as_str() == Some(**kind))).unwrap_or(false)
            })).collect::<Vec<_>>(),
            "movieRating": movies.iter().min_by_key(|r| rank(&MOVIE, r).unwrap_or(i64::MAX)),
            "tvRating": shows.iter().min_by_key(|r| rank(&TV, r).unwrap_or(i64::MAX)),
            "matureSources": policies.iter().all(|p| p.get("matureSources").and_then(Value::as_bool).unwrap_or(false)),
        });
        self.conn
            .execute(
                "INSERT INTO user_content_policy VALUES(?,?) ON CONFLICT(user_id) DO UPDATE SET settings=excluded.settings",
                params![target, serde_json::to_string(&policy).unwrap()],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn normalize_derives_age_caps_and_rejects_bad_fields() {
        let p = ContentPolicies::normalize(&json!({"age": 12})).unwrap();
        assert_eq!(p["movieRating"], "PG");
        assert_eq!(p["tvRating"], "TV-PG");
        assert_eq!(p["matureSources"], false);
        assert!(ContentPolicies::normalize(&json!({"age": 101})).is_err());
        assert!(ContentPolicies::normalize(&json!({"age": true})).is_err());
        assert!(ContentPolicies::normalize(&json!({"allowedKinds": ["jazz"]})).is_err());
        assert!(ContentPolicies::normalize(&json!({"matureSources": 1})).is_err());
        assert!(ContentPolicies::normalize(&json!({"mode": "all"})).is_err());
        assert!(ContentPolicies::normalize(&json!({"movieRating": "X"})).is_err());
        let dedup = ContentPolicies::normalize(&json!({"allowedKinds": ["movie", "movie"]})).unwrap();
        assert_eq!(dedup["allowedKinds"], json!(["movie"]));
    }

    #[test]
    fn permits_video_and_reading_items() {
        let conn = Connection::open_in_memory().unwrap();
        let mut cp = ContentPolicies::new(&conn).unwrap();
        let child = cp.save(1, &json!({"age": 10})).unwrap();
        let movie = json!({"ref": "tmdb:movie:1", "kind": "movie", "certification": "PG-13"});
        assert!(!cp.permits(&child, &movie).unwrap());
        let ok_movie = json!({"ref": "tmdb:movie:2", "kind": "movie", "certification": "PG"});
        assert!(cp.permits(&child, &ok_movie).unwrap());
        let unrated = json!({"ref": "tmdb:movie:3", "kind": "movie"});
        assert!(!cp.permits(&child, &unrated).unwrap());
        // Reviewer age alone does not waive an explicit video rating cap.
        cp.audience("tmdb:movie:3", Some(8)).unwrap();
        assert!(!cp.permits(&child, &unrated).unwrap());
        // Cap 17 -> NC-17 means no TV cap; mature sources stay false.
        let adult = cp.save(2, &json!({"age": 17})).unwrap();
        assert_eq!(adult["movieRating"], "R");
        assert_eq!(adult["tvRating"], "TV-MA");
        // Reading: mature sources default off; explicitly allowing them opens the book.
        let cautious = cp.save(3, &json!({})).unwrap();
        let adult_book = json!({"ref": "openlibrary:book:1", "kind": "book", "requiresMature": true});
        assert!(!cp.permits(&cautious, &adult_book).unwrap());
        let open = cp.save(4, &json!({"matureSources": true})).unwrap();
        assert!(cp.permits(&open, &adult_book).unwrap());
        let manhwa = json!({"ref": "mangadex:manhwa:1", "kind": "manhwa", "categories": ["manhwa"]});
        assert!(!ContentPolicies::categories_allowed(&child, &manhwa));
        assert_eq!(ContentPolicies::manhwa_allowed(&child), false);
        assert!(cp.audience("tmdb:movie:3", Some(22)).is_err());
        assert_eq!(cp.reviewed_age(&unrated, false).unwrap(), Some(8));
    }

    #[test]
    fn rating_details_series_inheritance_and_merge() {
        let conn = Connection::open_in_memory().unwrap();
        let mut cp = ContentPolicies::new(&conn).unwrap();
        cp.conn
            .execute_batch(
                "CREATE TABLE catalog(provider TEXT, kind TEXT, provider_id TEXT, metadata TEXT);\
                 INSERT INTO catalog VALUES('tmdb','tv','9','{\"seriesRef\":\"tmdb:tv:8\"}');",
            )
            .unwrap();
        cp.audience("tmdb:tv:8", Some(14)).unwrap();
        let episode = json!({"ref": "tmdb:tv:9", "kind": "tv", "certification": "TV-14"});
        assert_eq!(cp.reviewed_age(&episode, true).unwrap(), Some(14));
        assert_eq!(cp.reviewed_age(&episode, false).unwrap(), None);
        let details = cp.rating_details(&episode).unwrap();
        assert_eq!(details["certification"], "TV-14");
        assert_eq!(details["ratingRegion"], "US");
        assert_eq!(details["ratingSource"], Value::Null);
        cp.audience("tmdb:tv:8", None).unwrap();
        assert_eq!(cp.reviewed_age(&episode, true).unwrap(), None);
        cp.save(10, &json!({"age": 12})).unwrap();
        cp.save(11, &json!({"movieRating": "R", "allowedKinds": ["movie", "book"]})).unwrap();
        cp.merge(10, &[11]).unwrap();
        let merged = cp.get(10).unwrap();
        assert_eq!(merged["movieRating"], "PG");
        assert_eq!(merged["allowedKinds"], json!(["movie", "book"]));
        let fp1 = ContentPolicies::fingerprint(&merged);
        let fp2 = ContentPolicies::fingerprint(&cp.get(10).unwrap());
        assert_eq!(fp1, fp2);
    }
}
