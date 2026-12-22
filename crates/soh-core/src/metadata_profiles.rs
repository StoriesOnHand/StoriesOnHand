//! Metadata profiles gate which titles/items may be added to the library.
//!
//! Rules are stored as JSON per profile and evaluated against the normalized
//! catalog item before a request row is created. A rejection is a clear 400
//! message and leaves no request behind.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS metadata_profile(\
 id INTEGER PRIMARY KEY,\
 name TEXT NOT NULL UNIQUE COLLATE NOCASE,\
 rules TEXT NOT NULL,\
 created REAL NOT NULL,\
 updated REAL NOT NULL);";

pub const REJECTION_PREFIX: &str = "This title does not meet the metadata profile: ";

const RULE_KEYS: [&str; 9] = [
    "minPages",
    "minPopularity",
    "requireIsbn",
    "requireAsin",
    "skipMissingIsbn",
    "skipMissingAsin",
    "allowedStatuses",
    "allowedReleaseTypes",
    "minYear",
];

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Choose a metadata profile name of 1–80 characters.".to_string());
    }
    Ok(name)
}

fn bool_rule(object: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("Choose a yes/no value for {key}.")),
    }
}

fn optional_int(object: &Map<String, Value>, key: &str, max: i64) -> Result<Option<i64>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|value| (0..=max).contains(value))
            .map(Some)
            .ok_or_else(|| format!("Choose a {key} value between 0 and {max}.")),
        Some(_) => Err(format!("Choose a {key} value between 0 and {max}.")),
    }
}

fn optional_number(object: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite() && (0.0..=1_000_000_000.0).contains(value))
            .map(Some)
            .ok_or_else(|| format!("Choose a non-negative {key} value.")),
        Some(_) => Err(format!("Choose a non-negative {key} value.")),
    }
}

fn string_list(object: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > 50 {
                return Err(format!("Use at most 50 {key} values."));
            }
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| format!("{key} must be a list of text values."))?;
                let value: String = text.trim().chars().take(80).collect();
                if value.is_empty() {
                    continue;
                }
                if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&value)) {
                    out.push(value);
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{key} must be a list of text values.")),
    }
}

/// Validate and normalise profile rules. Unknown keys are rejected so a typo
/// never silently disables a gate.
pub fn validate_rules(value: &Value) -> Result<Value, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Choose metadata profile rules.".to_string())?;
    if object
        .keys()
        .any(|key| !RULE_KEYS.contains(&key.as_str()))
    {
        return Err("Choose supported metadata profile rules.".to_string());
    }
    let min_pages = optional_int(object, "minPages", 100_000)?;
    let min_popularity = optional_number(object, "minPopularity")?;
    let min_year = optional_int(object, "minYear", 3000)?;
    let require_isbn = bool_rule(object, "requireIsbn")? || bool_rule(object, "skipMissingIsbn")?;
    let require_asin = bool_rule(object, "requireAsin")? || bool_rule(object, "skipMissingAsin")?;
    let allowed_statuses = string_list(object, "allowedStatuses")?;
    let allowed_release_types = string_list(object, "allowedReleaseTypes")?;
    Ok(json!({
        "minPages": min_pages,
        "minPopularity": min_popularity,
        "minYear": min_year,
        "requireIsbn": require_isbn,
        "requireAsin": require_asin,
        "skipMissingIsbn": require_isbn,
        "skipMissingAsin": require_asin,
        "allowedStatuses": allowed_statuses,
        "allowedReleaseTypes": allowed_release_types,
    }))
}

fn row_value(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw: String = row.get(2)?;
    let rules: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "rules": rules,
        "created": row.get::<_, f64>(3)?,
        "updated": row.get::<_, f64>(4)?,
    }))
}

pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare("SELECT id,name,rules,created,updated FROM metadata_profile ORDER BY name COLLATE NOCASE,id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], row_value)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    conn.query_row(
        "SELECT id,name,rules,created,updated FROM metadata_profile WHERE id=?",
        [id],
        row_value,
    )
    .map_err(|_| "Metadata profile not found.".to_string())
}

pub fn create(conn: &Connection, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = clean_name(input.get("name").and_then(Value::as_str).unwrap_or(""))?;
    let rules = validate_rules(input.get("rules").unwrap_or(&Value::Null))?;
    let duplicate: Option<i64> = conn
        .query_row("SELECT id FROM metadata_profile WHERE name=?", [&name], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A metadata profile with this name already exists.".to_string());
    }
    let stamp = now_epoch();
    conn.execute(
        "INSERT INTO metadata_profile(name,rules,created,updated) VALUES(?,?,?,?)",
        params![name, rules.to_string(), stamp, stamp],
    )
    .map_err(|e| e.to_string())?;
    get(conn, conn.last_insert_rowid())
}

pub fn update(conn: &Connection, id: i64, input: &Value) -> Result<Value, String> {
    let existing = get(conn, id)?;
    let name = match input.get("name").and_then(Value::as_str) {
        Some(value) => clean_name(value)?,
        None => existing["name"].as_str().unwrap_or("").to_string(),
    };
    let rules = match input.get("rules") {
        Some(value) => validate_rules(value)?,
        None => existing["rules"].clone(),
    };
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM metadata_profile WHERE name=? AND id<>?",
            params![name, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A metadata profile with this name already exists.".to_string());
    }
    conn.execute(
        "UPDATE metadata_profile SET name=?,rules=?,updated=? WHERE id=?",
        params![name, rules.to_string(), now_epoch(), id],
    )
    .map_err(|e| e.to_string())?;
    get(conn, id)
}

pub fn delete(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let changed = conn
        .execute("DELETE FROM metadata_profile WHERE id=?", [id])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Metadata profile not found.".to_string());
    }
    Ok(())
}

pub fn rules_for(conn: &Connection, id: i64) -> Result<Option<Value>, String> {
    ensure(conn)?;
    let raw: Option<String> = conn
        .query_row("SELECT rules FROM metadata_profile WHERE id=?", [id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    match raw {
        Some(raw) => {
            let value: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            Ok(Some(validate_rules(&value)?))
        }
        None => Ok(None),
    }
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn first_number(item: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| number(item.get(*key)))
}

fn first_text(item: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| item.get(*key))
        .find_map(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
}

fn has_isbn(item: &Value) -> bool {
    let primary = item.get("isbn").unwrap_or(&Value::Null);
    if !crate::reading_identity::identifiers(primary).is_empty() {
        return true;
    }
    let extra = item.get("isbns").unwrap_or(&Value::Null);
    !crate::reading_identity::identifiers(extra).is_empty()
}

fn has_asin(item: &Value) -> bool {
    for key in ["asin", "asins"] {
        match item.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => return true,
            Some(Value::Array(items))
                if items
                    .iter()
                    .any(|value| value.as_str().is_some_and(|text| !text.trim().is_empty())) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn is_reading_kind(kind: &str) -> bool {
    matches!(
        kind,
        "book" | "audiobook" | "comic" | "manga" | "manhwa" | "webtoon"
    )
}

fn is_video_kind(kind: &str) -> bool {
    matches!(kind, "movie" | "tv" | "anime")
}

/// Evaluate normalized rules against a catalog item. Returns a human-readable
/// reason (without the rejection prefix) when the item is refused.
pub fn check(rules: &Value, item: &Value) -> Result<(), String> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if is_reading_kind(kind) {
        if let Some(min_pages) = rules.get("minPages").and_then(Value::as_i64).filter(|v| *v > 0) {
            let pages = first_number(
                item,
                &["pages", "pageCount", "numberOfPages", "number_of_pages", "numPages"],
            );
            match pages {
                Some(pages) if pages >= min_pages as f64 => {}
                Some(_) => {
                    return Err(format!("at least {min_pages} pages are required."));
                }
                None => {
                    return Err(format!(
                        "at least {min_pages} pages are required, but this title has no page count."
                    ));
                }
            }
        }
        if rules.get("requireIsbn").and_then(Value::as_bool) == Some(true) && !has_isbn(item) {
            return Err("an ISBN is required.".to_string());
        }
        if rules.get("requireAsin").and_then(Value::as_bool) == Some(true) && !has_asin(item) {
            return Err("an ASIN is required.".to_string());
        }
    }
    if is_video_kind(kind) {
        if let Some(min_popularity) = rules
            .get("minPopularity")
            .and_then(Value::as_f64)
            .filter(|value| *value > 0.0)
        {
            match number(item.get("popularity")) {
                Some(popularity) if popularity >= min_popularity => {}
                Some(_) => {
                    return Err(format!("minimum popularity is {min_popularity}."));
                }
                None => {
                    return Err(format!(
                        "minimum popularity is {min_popularity}, but this title has no popularity score."
                    ));
                }
            }
        }
        if let Some(min_year) = rules.get("minYear").and_then(Value::as_i64).filter(|v| *v > 0) {
            let year = first_text(item, &["year", "originalYear"])
                .and_then(|text| text.get(..4).map(str::to_string))
                .and_then(|text| text.parse::<i64>().ok());
            match year {
                Some(year) if year >= min_year => {}
                _ => return Err(format!("released in {min_year} or later is required.")),
            }
        }
        if let Some(allowed) = rules
            .get("allowedStatuses")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
        {
            let status = first_text(item, &["status"]).unwrap_or_default();
            let allowed = allowed
                .iter()
                .filter_map(Value::as_str)
                .any(|value| value.eq_ignore_ascii_case(&status));
            if status.is_empty() || !allowed {
                let shown = if status.is_empty() { "missing" } else { status.as_str() };
                let expected: Vec<&str> = allowed_list(rules, "allowedStatuses");
                return Err(format!(
                    "release status \"{shown}\" is not allowed (allowed: {}).",
                    expected.join(", ")
                ));
            }
        }
        if let Some(allowed) = rules
            .get("allowedReleaseTypes")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
        {
            let release_type = first_text(item, &["releaseType", "release_type"]).unwrap_or_default();
            let allowed = allowed
                .iter()
                .filter_map(Value::as_str)
                .any(|value| value.eq_ignore_ascii_case(&release_type));
            if release_type.is_empty() || !allowed {
                let shown = if release_type.is_empty() {
                    "missing"
                } else {
                    release_type.as_str()
                };
                let expected: Vec<&str> = allowed_list(rules, "allowedReleaseTypes");
                return Err(format!(
                    "release type \"{shown}\" is not allowed (allowed: {}).",
                    expected.join(", ")
                ));
            }
        }
    }
    Ok(())
}

fn allowed_list<'a>(rules: &'a Value, key: &str) -> Vec<&'a str> {
    rules
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn crud_validates_rules_and_names() {
        let conn = conn();
        let profile = create(
            &conn,
            &json!({"name":"Long books","rules":{"minPages":100,"skipMissingIsbn":true}}),
        )
        .unwrap();
        assert_eq!(profile["rules"]["minPages"], 100);
        assert_eq!(profile["rules"]["requireIsbn"], true);
        assert_eq!(profile["rules"]["skipMissingIsbn"], true);
        assert!(create(&conn, &json!({"name":"long books","rules":{}})).is_err());
        assert!(create(&conn, &json!({"name":"","rules":{}})).is_err());
        assert!(create(&conn, &json!({"name":"Bad","rules":{"bogus":1}})).is_err());
        assert!(create(&conn, &json!({"name":"Bad","rules":{"minPages":-1}})).is_err());
        let id = profile["id"].as_i64().unwrap();
        let updated = update(&conn, id, &json!({"rules":{"minPopularity":5}})).unwrap();
        assert_eq!(updated["name"], "Long books");
        assert_eq!(updated["rules"]["minPopularity"], 5.0);
        assert_eq!(list(&conn).unwrap().len(), 1);
        delete(&conn, id).unwrap();
        assert!(get(&conn, id).is_err());
    }

    #[test]
    fn book_gate_requires_pages_and_identifiers() {
        let rules = validate_rules(&json!({"minPages":100,"requireIsbn":true,"requireAsin":true})).unwrap();
        let short = json!({"kind":"book","pages":40,"isbn":["9780306406157"],"asin":"B00TEST"});
        assert_eq!(
            check(&rules, &short).unwrap_err(),
            "at least 100 pages are required."
        );
        let missing = json!({"kind":"book","pageCount":200});
        assert_eq!(check(&rules, &missing).unwrap_err(), "an ISBN is required.");
        let no_asin = json!({"kind":"book","pages":200,"isbn":"9780306406157"});
        assert_eq!(check(&rules, &no_asin).unwrap_err(), "an ASIN is required.");
        let good = json!({"kind":"book","pages":200,"isbn":"9780306406157","asin":"B00TEST"});
        assert!(check(&rules, &good).is_ok());
        // Video items ignore book-only rules.
        assert!(check(&rules, &json!({"kind":"movie","title":"Film"})).is_ok());
    }

    #[test]
    fn video_gate_checks_popularity_and_status() {
        let rules = validate_rules(&json!({
            "minPopularity": 10,
            "allowedStatuses": ["Released", "Ended"]
        }))
        .unwrap();
        assert_eq!(
            check(&rules, &json!({"kind":"movie","popularity":5,"status":"Released"})).unwrap_err(),
            "minimum popularity is 10."
        );
        assert_eq!(
            check(&rules, &json!({"kind":"movie","popularity":20,"status":"Planned"})).unwrap_err(),
            "release status \"Planned\" is not allowed (allowed: Released, Ended)."
        );
        assert!(check(&rules, &json!({"kind":"movie","popularity":20,"status":"Released"})).is_ok());
        // Reading items ignore video-only rules.
        assert!(check(&rules, &json!({"kind":"book","pages":10})).is_ok());
    }
}
