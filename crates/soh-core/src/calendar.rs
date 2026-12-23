//! Calendar schedule and iCalendar feed.
//!
//! Builds upcoming and recently released episodes/movies/books from stored
//! catalog metadata (air/release dates), independent of whether a title has a
//! request. The iCal writer is pure so it can be validated without HTTP.
use serde_json::{Value, json};

/// Calendar reads stored catalog metadata; no dedicated table is required.
pub const SCHEMA: &str = "";

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn valid_ymd(y: i64, m: i64, d: i64) -> bool {
    if !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d <= max
}

pub fn parse_date(value: &str) -> Option<(i64, i64, i64)> {
    let value = value.trim();
    if value.len() < 10 {
        return None;
    }
    let head = &value[..10];
    let parts: Vec<&str> = head.split('-').collect();
    if parts.len() != 3 || parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    valid_ymd(y, m, d).then_some((y, m, d))
}

pub fn format_date(y: i64, m: i64, d: i64) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn add_days(date: &str, days: i64) -> Option<String> {
    let (y, m, d) = parse_date(date)?;
    let z = days_from_civil(y, m, d) + days;
    let (y, m, d) = civil_from_days(z);
    Some(format_date(y, m, d))
}

pub fn diff_days(start: &str, end: &str) -> Option<i64> {
    let (y1, m1, d1) = parse_date(start)?;
    let (y2, m2, d2) = parse_date(end)?;
    Some(days_from_civil(y2, m2, d2) - days_from_civil(y1, m1, d1))
}

/// Current UTC date as YYYY-MM-DD.
pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    format_date(y, m, d)
}

fn date_field(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let (y, m, d) = parse_date(text)?;
    Some(format_date(y, m, d))
}

/// The explicit release/air date stored on a catalog item, if present.
pub fn item_date(item: &Value) -> Option<String> {
    for key in [
        "releaseDate",
        "release_date",
        "airDate",
        "air_date",
        "date",
        "publishedDate",
        "published_date",
        "firstPublishDate",
    ] {
        if let Some(date) = date_field(item.get(key)) {
            return Some(date);
        }
    }
    None
}

/// Release date used to gate whether a book becomes wanted. Falls back to the
/// stored publication year when only a year is known.
pub fn book_release_date(item: &Value) -> Option<String> {
    if let Some(date) = item_date(item) {
        return Some(date);
    }
    let year = match item.get("year") {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (1000..=9999).contains(&year).then(|| format!("{year:04}-01-01"))
}

fn metadata_of(row: &Value) -> Value {
    match row.get("metadata") {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({})),
        Some(value @ Value::Object(_)) => value.clone(),
        _ => json!({}),
    }
}

fn episode_rows(metadata: &Value) -> Vec<Value> {
    metadata
        .get("episodes")
        .and_then(Value::as_array)
        .or_else(|| metadata.get("seasonEpisodes").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

fn season_rows(metadata: &Value) -> Vec<Value> {
    metadata
        .get("seasonList")
        .and_then(Value::as_array)
        .or_else(|| metadata.get("seasons").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

/// Release dates for a movie. Stored metadata carries `regionalReleaseDates`
/// keyed by region with cinema/home/digital/physical dates. Prefer the US
/// calendar when present, otherwise the first region alphabetically, so one
/// premiere is shown instead of dozens of regional duplicates.
fn movie_release_dates(metadata: &Value) -> Vec<(String, String)> {
    let Some(regions) = metadata.get("regionalReleaseDates") else {
        return Vec::new();
    };
    let Some(map) = regions.as_object() else {
        return Vec::new();
    };
    let chosen = if map.contains_key("US") {
        map.get("US")
    } else {
        map.iter().min_by(|a, b| a.0.cmp(b.0)).map(|(_, v)| v)
    };
    let Some(entries) = chosen.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for key in ["digital", "physical", "home", "cinema"] {
        if let Some(date) = entries.get(key).and_then(|v| date_field(Some(v))) {
            if seen.insert(date.clone()) {
                out.push((date, key.to_string()));
            }
        }
    }
    if out.is_empty() {
        for (key, value) in entries {
            if let Some(date) = date_field(Some(value)) {
                if seen.insert(date.clone()) {
                    out.push((date, key.clone()));
                }
            }
        }
    }
    out
}

fn cancelled(metadata: &Value) -> bool {
    metadata
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase().contains("cancel"))
        .unwrap_or(false)
}

/// Build calendar events from stored catalog rows.
///
/// Each row must carry `catalogId`, `kind`, `title` and `metadata` (object or
/// JSON string). Episodes are expanded from `metadata.episodes` /
/// `seasonEpisodes`; item-level release dates are used for movies and books.
/// Past entries from cancelled titles are excluded.
pub fn schedule_at(
    rows: &[Value],
    start: &str,
    end: &str,
    kinds: &[String],
    today: &str,
) -> Vec<Value> {
    let mut events: Vec<Value> = Vec::new();
    for row in rows {
        let metadata = metadata_of(row);
        let kind = row
            .get("kind")
            .and_then(Value::as_str)
            .or_else(|| metadata.get("kind").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        if !kinds.is_empty() && !kinds.iter().any(|k| k == &kind) {
            continue;
        }
        let catalog_id = row.get("catalogId").and_then(Value::as_i64);
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| metadata.get("title").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let owner = row.get("ownerId").cloned();
        let is_cancelled = cancelled(&metadata);
        let episodes = episode_rows(&metadata);
        let mut emitted_episode = false;
        for episode in &episodes {
            let Some(date) = episode
                .get("airDate")
                .or_else(|| episode.get("air_date"))
                .or_else(|| episode.get("date"))
                .and_then(|v| date_field(Some(v)))
            else {
                continue;
            };
            if is_cancelled && date.as_str() <= today {
                continue;
            }
            if date < start.to_string() || date > end.to_string() {
                continue;
            }
            let season = episode
                .get("season")
                .or_else(|| episode.get("seasonNumber"))
                .and_then(Value::as_i64);
            let number = episode
                .get("number")
                .or_else(|| episode.get("episode"))
                .or_else(|| episode.get("episodeNumber"))
                .and_then(Value::as_i64);
            let mut event = json!({
                "catalogId": catalog_id,
                "kind": kind,
                "title": title,
                "date": date,
                "episodeTitle": episode.get("title").or_else(|| episode.get("name")).cloned().unwrap_or(Value::Null),
            });
            if let Some(season) = season {
                event["season"] = json!(season);
            }
            if let Some(number) = number {
                event["episode"] = json!(number);
            }
            if let (Some(season), Some(number)) = (season, number) {
                event["unit"] = json!(format!("S{season:02}E{number:02}"));
            }
            if let Some(owner) = &owner {
                event["ownerId"] = owner.clone();
            }
            events.push(event);
            emitted_episode = true;
        }
        if !emitted_episode {
            // Series metadata commonly stores season-level air dates without
            // episode objects. Use those so upcoming premieres are visible.
            let seasons = if matches!(kind.as_str(), "tv" | "anime") {
                season_rows(&metadata)
            } else {
                Vec::new()
            };
            let mut emitted_season = false;
            for season in &seasons {
                let Some(date) = season
                    .get("airDate")
                    .or_else(|| season.get("air_date"))
                    .or_else(|| season.get("date"))
                    .and_then(|v| date_field(Some(v)))
                else {
                    continue;
                };
                if is_cancelled && date.as_str() <= today {
                    continue;
                }
                if date < start.to_string() || date > end.to_string() {
                    continue;
                }
                let number = season
                    .get("number")
                    .or_else(|| season.get("seasonNumber"))
                    .and_then(Value::as_i64);
                let mut event = json!({
                    "catalogId": catalog_id,
                    "kind": kind,
                    "title": title,
                    "date": date,
                    "episodeTitle": season.get("name").cloned().unwrap_or(Value::Null),
                    "premiere": true,
                });
                if let Some(number) = number {
                    event["season"] = json!(number);
                    event["unit"] = json!(format!("S{number:02}"));
                }
                if let Some(owner) = &owner {
                    event["ownerId"] = owner.clone();
                }
                events.push(event);
                emitted_season = true;
            }
            if emitted_season {
                continue;
            }
            if let Some(date) = item_date(&metadata) {
                if is_cancelled && date.as_str() <= today {
                    continue;
                }
                if date < start.to_string() || date > end.to_string() {
                    continue;
                }
                let mut event = json!({
                    "catalogId": catalog_id,
                    "kind": kind,
                    "title": title,
                    "date": date,
                });
                if let Some(owner) = &owner {
                    event["ownerId"] = owner.clone();
                }
                events.push(event);
                continue;
            }
            // Movies store regional release dates instead of one date field.
            for (date, release_type) in movie_release_dates(&metadata) {
                if date < start.to_string() || date > end.to_string() {
                    continue;
                }
                let mut event = json!({
                    "catalogId": catalog_id,
                    "kind": kind,
                    "title": title,
                    "date": date,
                    "releaseType": release_type,
                });
                if let Some(owner) = &owner {
                    event["ownerId"] = owner.clone();
                }
                events.push(event);
            }
        }
    }
    events.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                v.get("date").and_then(Value::as_str).unwrap_or("").to_string(),
                v.get("catalogId").and_then(Value::as_i64).unwrap_or(0),
                v.get("season").and_then(Value::as_i64).unwrap_or(0),
                v.get("episode").and_then(Value::as_i64).unwrap_or(0),
            )
        };
        key(a).cmp(&key(b))
    });
    events
}

pub fn schedule(rows: &[Value], start: &str, end: &str, kinds: &[String]) -> Vec<Value> {
    schedule_at(rows, start, end, kinds, &today_utc())
}

/// The iCal feed window: previous 7 days and next 28 days.
pub fn ical_window(today: &str) -> (String, String) {
    (
        add_days(today, -7).unwrap_or_else(|| today.to_string()),
        add_days(today, 28).unwrap_or_else(|| today.to_string()),
    )
}

fn escape_text(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' | '\r' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

fn compact(date: &str) -> String {
    date.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Render events as an RFC 5545 iCalendar document (CRLF line endings).
pub fn to_ical(events: &[Value]) -> String {
    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".into(),
        "VERSION:2.0".into(),
        "PRODID:-//Stories on Hand//Calendar//EN".into(),
        "CALSCALE:GREGORIAN".into(),
        "METHOD:PUBLISH".into(),
        "X-WR-CALNAME:Stories on Hand".into(),
    ];
    for (index, event) in events.iter().enumerate() {
        let Some(date) = event.get("date").and_then(Value::as_str) else {
            continue;
        };
        let Some(next) = add_days(date, 1) else {
            continue;
        };
        let catalog_id = event.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
        let season = event.get("season").and_then(Value::as_i64).unwrap_or(0);
        let episode = event.get("episode").and_then(Value::as_i64).unwrap_or(0);
        let title = event.get("title").and_then(Value::as_str).unwrap_or("");
        let unit = event
            .get("unit")
            .and_then(Value::as_str)
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        let episode_title = event
            .get("episodeTitle")
            .and_then(Value::as_str)
            .map(|t| format!(" - {t}"))
            .unwrap_or_default();
        let summary = format!("{title}{unit}{episode_title}");
        lines.push("BEGIN:VEVENT".into());
        lines.push(format!(
            "UID:soh-{catalog_id}-{}-{season}-{episode}-{index}@storiesonhand",
            compact(date)
        ));
        lines.push(format!("DTSTAMP:{}T000000Z", compact(date)));
        lines.push(format!("DTSTART;VALUE=DATE:{}", compact(date)));
        lines.push(format!("DTEND;VALUE=DATE:{}", compact(&next)));
        lines.push(format!("SUMMARY:{}", escape_text(&summary)));
        if let Some(kind) = event.get("kind").and_then(Value::as_str) {
            lines.push(format!("CATEGORIES:{}", escape_text(kind)));
        }
        lines.push("END:VEVENT".into());
    }
    lines.push("END:VCALENDAR".into());
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

/// Build the key-authenticated feed covering previous 7 / next 28 days.
pub fn ical_feed(rows: &[Value], today: &str, kinds: &[String]) -> String {
    let (start, end) = ical_window(today);
    let events = schedule_at(rows, &start, &end, kinds, today);
    to_ical(&events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Value> {
        vec![
            json!({
                "catalogId": 1, "kind": "tv", "title": "Show",
                "metadata": {
                    "kind": "tv", "title": "Show",
                    "episodes": [
                        {"season": 1, "number": 1, "airDate": "2026-01-05", "title": "Pilot"},
                        {"season": 1, "number": 2, "airDate": "2026-01-12", "title": "Second"},
                        {"season": 1, "number": 3, "airDate": "2025-12-01", "title": "Old"}
                    ]
                }
            }),
            json!({
                "catalogId": 2, "kind": "movie", "title": "Film",
                "metadata": {"kind": "movie", "title": "Film", "releaseDate": "2026-01-06"}
            }),
            json!({
                "catalogId": 3, "kind": "tv", "title": "Cancelled",
                "metadata": {
                    "kind": "tv", "title": "Cancelled", "status": "Cancelled",
                    "episodes": [{"season": 1, "number": 1, "airDate": "2025-01-01"}]
                }
            }),
            json!({
                "catalogId": 4, "kind": "book", "title": "Novel",
                "metadata": {"kind": "book", "title": "Novel", "releaseDate": "2026-01-10"}
            })
        ]
    }

    #[test]
    fn schedule_expands_episodes_filters_range_kind_and_cancelled() {
        let events = schedule_at(&rows(), "2026-01-01", "2026-01-31", &[], "2026-01-05");
        let ids: Vec<(i64, String, Option<String>)> = events
            .iter()
            .map(|e| {
                (
                    e["catalogId"].as_i64().unwrap(),
                    e["date"].as_str().unwrap().to_string(),
                    e.get("unit").and_then(Value::as_str).map(str::to_string),
                )
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                (1, "2026-01-05".into(), Some("S01E01".into())),
                (2, "2026-01-06".into(), None),
                (4, "2026-01-10".into(), None),
                (1, "2026-01-12".into(), Some("S01E02".into())),
            ]
        );
        let books = schedule_at(&rows(), "2026-01-01", "2026-01-31", &["book".to_string()], "2026-01-05");
        assert_eq!(books.len(), 1);
        assert_eq!(books[0]["title"], "Novel");
        // The cancelled title's past episode is excluded.
        let jan = schedule_at(&rows(), "2025-01-01", "2025-01-31", &[], "2026-01-05");
        assert!(jan.is_empty());
    }

    #[test]
    fn ical_feed_is_valid_and_covers_the_window() {
        let (start, end) = ical_window("2026-01-05");
        assert_eq!(start, "2025-12-29");
        assert_eq!(end, "2026-02-02");
        let feed = ical_feed(&rows(), "2026-01-05", &[]);
        assert!(feed.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(feed.ends_with("END:VCALENDAR\r\n"));
        assert!(feed.contains("VERSION:2.0\r\n"));
        assert!(feed.contains("BEGIN:VEVENT\r\n"));
        assert!(feed.contains("DTSTART;VALUE=DATE:20260105\r\n"));
        assert!(feed.contains("DTEND;VALUE=DATE:20260106\r\n"));
        assert!(feed.contains("SUMMARY:Show S01E01 - Pilot\r\n"));
        assert!(feed.contains("END:VEVENT\r\n"));
        // Episode outside the feed window is not published.
        assert!(!feed.contains("S01E03"));
    }

    #[test]
    fn book_release_date_requires_a_date_or_year() {
        assert_eq!(
            book_release_date(&json!({"releaseDate": "2026-02-01"})),
            Some("2026-02-01".into())
        );
        assert_eq!(book_release_date(&json!({"year": 1965})), Some("1965-01-01".into()));
        assert_eq!(book_release_date(&json!({"title": "No date"})), None);
        assert_eq!(item_date(&json!({"publishedDate": "not-a-date"})), None);
    }
}
