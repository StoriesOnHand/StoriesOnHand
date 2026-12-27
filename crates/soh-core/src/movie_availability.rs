//! Regional movie release windows from TMDB's release-date records.
//! Mirrors Python `movie_availability.py`.
use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::auth::now_secs;

pub const WINDOWS: [&str; 3] = ["announced", "cinema", "home"];

pub fn validate(value: &Value) -> Result<Value, String> {
    let error = || "Choose a release window and a two-letter country code.".to_string();
    let Some(obj) = value.as_object() else { return Err(error()) };
    if obj.len() != 2 || !obj.contains_key("window") || !obj.contains_key("country") {
        return Err(error());
    }
    // Keep the explicit preference (including `cinema`) so it round-trips and is
    // shown back to the user. Download eligibility is gated by the confirmed
    // home (physical/streaming) release in `waiting()` and `release_dates`,
    // independently of this stored preference.
    let window = match obj.get("window").and_then(Value::as_str) {
        Some(w) if WINDOWS.contains(&w) => w,
        _ => return Err("Choose announced, theatrical or home release.".to_string()),
    };
    let country = match obj.get("country").and_then(Value::as_str) {
        Some(c) if Regex::new("^[A-Za-z]{2}$").unwrap().is_match(c) => c.to_ascii_uppercase(),
        _ => return Err("Enter a two-letter country code such as US or GB.".to_string()),
    };
    Ok(json!({"window": window, "country": country}))
}

pub fn policy(conn: &Connection) -> Result<Value, String> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM engine_setting WHERE key='movie-window'", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    match raw {
        Some(text) => validate(&serde_json::from_str(&text).map_err(|e| e.to_string())?),
        None => Ok(json!({"window": "home", "country": "US"})),
    }
}

/// Days since 1970-01-01 for a strict YYYY-MM-DD date.
pub fn parse_day(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-'
        || !bytes.iter().enumerate().all(|(i,b)| i == 4 || i == 7 || b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = text[0..4].parse().ok()?;
    let m: i64 = text[5..7].parse().ok()?;
    let d: i64 = text[8..10].parse().ok()?;
    if y == 0 || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

pub fn today_utc() -> i64 {
    (now_secs() / 86400.0).floor() as i64
}

pub fn regional_dates(groups: &Value) -> Value {
    let mut result: Map<String, Value> = Map::new();
    let country_re = Regex::new("^[A-Z]{2}$").unwrap();
    let Some(groups) = groups.as_array() else { return Value::Object(result) };
    for group in groups {
        let Some(group) = group.as_object() else { continue };
        let Some(country) = group.get("iso_3166_1").and_then(Value::as_str) else { continue };
        if !country_re.is_match(country) {
            continue;
        }
        let entry = result.entry(country.to_string()).or_insert_with(|| json!({}));
        let Some(records) = group.get("release_dates").and_then(Value::as_array) else { continue };
        for record in records {
            let Some(record) = record.as_object() else { continue };
            let kind = match record.get("type").and_then(Value::as_i64) {
                Some(k @ (2 | 3 | 4 | 5)) => k,
                _ => continue,
            };
            let Some(raw) = record.get("release_date").and_then(Value::as_str) else { continue };
            let Some(day) = parse_day(raw.chars().take(10).collect::<String>().as_str()) else { continue };
            let day_text = raw[..10].to_string();
            // Do not convert an estimated date, order opening or withdrawal into availability.
            let note = record.get("note").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
            let compact: String = note.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if matches!(kind, 4 | 5) {
                if ["postpon", "cancel", "withdraw", "delay", "reschedul"].iter().any(|w| compact.contains(w)) {
                    let family = if kind == 5 { "physical" } else { "digital" };
                    entry["conflicts"][family] = json!(true);
                    continue;
                }
                if ["preorder", "presale", "estimate", "tentative", "expected", "unconfirmed", "notstreaming", "notavailable", "rumor", "tbc", "tbd"].iter().any(|w| compact.contains(w))
                    || ["estimated", "preorder", "tentative"].iter().any(|k| record.get(*k) == Some(&Value::Bool(true))) {
                    continue;
                }
            }
            let windows: &[&str] = match kind {
                5 => &["physical"],
                4 if matches!(note.as_str(), "streaming" | "svod" | "subscription streaming" | "streaming premiere") => &["streaming"],
                4 => &["digital"],
                _ => &["cinema"],
            };
            let map = entry.as_object_mut().unwrap();
            for window in windows {
                let label = match kind {
                    2 => "Limited theatrical",
                    3 => "Theatrical release",
                    4 if *window == "streaming" => "Streaming release",
                    4 if note == "netflix" => "Digital · Netflix",
                    4 => "Digital release",
                    _ => "Physical release",
                };
                // Preserve distinct typed events separately from the acquisition date.
                let event = json!({"type":window,"providerType":kind,"date":day_text,"label":label});
                if let Some(entries) = map.entry("events").or_insert_with(|| json!([])).as_array_mut()
                    && entries.len() < 128 && !entries.contains(&event)
                {
                    entries.push(event);
                }
                let earliest = map.get(*window).and_then(Value::as_str).and_then(parse_day);
                if kind >= 4 && earliest.is_some_and(|prev| (prev > today_utc()) != (day > today_utc())) {
                    map.entry("conflicts").or_insert_with(|| json!({}))[*window] = json!(true);
                }
                if earliest.is_none_or(|e| day < e) {
                    map.insert((*window).to_string(), json!(day_text));
                }
            }
        }
    }
    Value::Object(result)
}

/// Resolve redundant fields from the trusted TMDB movie row, not the other way
/// round. Never create a release stamp or overwrite a conflicting identity.
pub(crate) fn bind_movie(item: &mut Value, provider_id: &str) {
    let Some(fields) = item.as_object_mut() else { return };
    if provider_id.is_empty()
        || fields.get("releaseDatesProviderId").and_then(Value::as_str) != Some(provider_id)
    {
        fields.remove("releaseDatesProviderId");
        return;
    }
    fields.entry("provider").or_insert_with(|| json!("tmdb"));
    fields.entry("providerId").or_insert_with(|| json!(provider_id));
}

/// A stamp is valid only for the provider identity that returned the dates.
pub fn identity_verified(item: &Value) -> bool {
    let Some(id) = item["releaseDatesProviderId"].as_str() else { return false };
    let matches_id = |v: &Value| v.as_str() == Some(id)
        || v.as_u64().is_some_and(|value| value.to_string() == id);
    item["provider"] == "tmdb" && id.parse::<u64>().is_ok_and(|v| v > 0 && v.to_string() == id)
        && matches_id(&item["providerId"])
        && item.get("kind").is_none_or(|v| v == "movie")
        && item.get("ref").is_none_or(|v| v == &format!("tmdb:movie:{id}"))
        && ["tmdbId", "tmdb_id"].iter().all(|&key| item.get(key).is_none_or(|v| v.is_null() || matches_id(v)))
}

/// Refresh schedules are separate from positive evidence. A network failure
/// sets a retry deadline, never a successful release timestamp.
pub fn next_check(item: &Value, country: &str, now: i64) -> i64 {
    if item["releaseDatesRefreshFailed"] == true {
        return item["releaseDatesRetryAt"].as_i64().filter(|v| *v <= now + 86_400).unwrap_or(now);
    }
    let checked = item["releaseDatesCheckedAt"].as_f64().unwrap_or_default() as i64;
    if checked <= 0 || checked > now || !identity_verified(item) { return now; }
    let mut next = checked.saturating_add(86_400);
    if let Some((date, _)) = crate::release_dates::home_release(item, country)
        && let Some(starts) = parse_day(date).map(|day| day * 86_400).filter(|day| *day > checked)
    {
        next = next.min(starts);
    }
    next
}

pub fn waiting(item: &Value, settings: &Value, today: Option<i64>) -> Option<String> {
    if item.get("kind").and_then(Value::as_str) != Some("movie") {
        return None;
    }
    let country = settings.get("country").and_then(Value::as_str).unwrap_or("US");
    let day = crate::release_dates::home_release(item,country).map(|v| v.0);
    let label = "physical or streaming";
    let Some(day) = day else {
        return Some(format!("Waiting for a confirmed {label} release date in {country}."));
    };
    let Some(released) = parse_day(day) else {
        return Some(format!("Waiting for a confirmed {label} release date in {country}."));
    };
    if released > today.unwrap_or_else(today_utc) {
        return Some(format!("Waiting for the {label} release in {country} on {day}."));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_policy_and_dates() {
        assert_eq!(validate(&json!({"window":"home","country":"gb"})).unwrap(), json!({"window":"home","country":"GB"}));
        // Explicit preferences round-trip instead of being normalised away.
        assert_eq!(validate(&json!({"window":"cinema","country":"us"})).unwrap(), json!({"window":"cinema","country":"US"}));
        assert_eq!(validate(&json!({"window":"announced","country":"US"})).unwrap(), json!({"window":"announced","country":"US"}));
        assert!(validate(&json!({"window":"announced","country":"USA"})).is_err());
        assert!(validate(&json!({"window":"dvd","country":"US"})).is_err());
        assert!(parse_day("2024-02-29").is_some());
        assert!(parse_day("2023-02-29").is_none());
        assert_eq!(parse_day("1970-01-01"), Some(0));
        assert_eq!(parse_day("2024-03-01").unwrap() - parse_day("2024-02-28").unwrap(), 2);
    }

    #[test]
    fn regional_dates_pick_earliest_window() {
        let groups = json!([
            {"iso_3166_1": "US", "release_dates": [
                {"type": 4, "release_date": "2024-01-10T00:00:00.000Z"},
                {"type": 5, "release_date": "2024-01-05T00:00:00.000Z"},
                {"type": 4, "release_date": "2024-01-20T00:00:00.000Z"},
                {"type": 3, "release_date": "2024-02-01T00:00:00.000Z"},
                {"type": 2, "release_date": "2024-02-01T00:00:00.000Z"}
            ]},
            {"iso_3166_1": "usa", "release_dates": [{"type": 4, "release_date": "2099-01-01"}]}
        ]);
        let got = regional_dates(&groups);
        assert_eq!(got["US"]["cinema"], "2024-02-01");
        assert_eq!(got["US"]["physical"], "2024-01-05");
        assert_eq!(got["US"]["digital"], "2024-01-10");
        assert!(got.get("usa").is_none());
    }

    #[test]
    fn default_policy_is_home_and_stored_cinema_round_trips() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL)").unwrap();
        // Unset: the safety default stays the home (physical/streaming) release.
        assert_eq!(policy(&conn).unwrap(), json!({"window": "home", "country": "US"}));
        conn.execute(
            "INSERT INTO engine_setting(key,value) VALUES('movie-window',?)",
            [r#"{"window":"cinema","country":"GB"}"#],
        )
        .unwrap();
        assert_eq!(policy(&conn).unwrap(), json!({"window": "cinema", "country": "GB"}));
    }

    #[test]
    fn cinema_preference_never_releases_a_movie_before_its_home_release() {
        // Only a theatrical date is known: a cinema preference must still wait
        // for the confirmed physical/streaming release.
        let item = json!({"kind": "movie", "regionalReleaseDates": {"US": {"cinema": "2024-05-01"}}});
        let cinema = json!({"window": "cinema", "country": "US"});
        assert_eq!(
            waiting(&item, &cinema, Some(parse_day("2024-05-02").unwrap())).unwrap(),
            "Waiting for a confirmed physical or streaming release date in US."
        );
        let both = json!({"kind": "movie", "regionalReleaseDates": {"US": {"cinema": "2024-05-01", "physical": "2024-06-01"}}});
        assert_eq!(
            waiting(&both, &cinema, Some(parse_day("2024-05-02").unwrap())).unwrap(),
            "Waiting for the physical or streaming release in US on 2024-06-01."
        );
        // The same gate applies to the home preference.
        let home = json!({"window": "home", "country": "US"});
        assert!(waiting(&both, &home, Some(parse_day("2024-05-31").unwrap())).is_some());
        assert!(waiting(&both, &cinema, Some(parse_day("2024-06-01").unwrap())).is_none());
    }

    #[test]
    fn waiting_reports_confirmed_future_dates() {
        let item = json!({"kind": "movie", "regionalReleaseDates": {"US": {"physical": "2024-06-01"}}});
        let settings = json!({"window": "cinema", "country": "US"});
        assert_eq!(waiting(&item, &settings, Some(parse_day("2024-05-01").unwrap())).unwrap(), "Waiting for the physical or streaming release in US on 2024-06-01.");
        assert!(waiting(&item, &settings, Some(parse_day("2024-06-01").unwrap())).is_none());
        let missing = json!({"kind": "movie"});
        assert_eq!(waiting(&missing, &settings, None).unwrap(), "Waiting for a confirmed physical or streaming release date in US.");
        assert!(waiting(&missing, &json!({"window": "announced", "country": "US"}), None).is_some());
    }
}
