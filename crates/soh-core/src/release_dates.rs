//! Release-date awareness.
//!
//! A title with no confirmed release date, or one in the future, must never be
//! searched, grabbed or imported. The acquisition queue therefore evaluates
//! catalog metadata (TMDB regional release dates for movies, air dates for
//! episodes, publication dates for books) together with the minimum
//! availability policy and any per-title override, and parks work in the
//! `unreleased` job state until the date passes.
//!
//! `catalog.release_date` / `release_state` keep a queryable copy of the
//! effective date so SQL can index "released yet?" without parsing JSON.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::calendar::{add_days, diff_days, format_date, parse_date, today_utc};

/// Per-title release timing override (Radarr "minimum availability" per movie).
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS movie_postponement(
 catalog_id INTEGER PRIMARY KEY, country TEXT NOT NULL,
 previous TEXT NOT NULL, current_date_text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS catalog_release_override(
 catalog_id INTEGER PRIMARY KEY,
 window TEXT NOT NULL DEFAULT '',
 date TEXT,
 note TEXT NOT NULL DEFAULT '',
 updated TEXT NOT NULL DEFAULT '');
"#;

/// Media kinds whose acquisition is gated by a release/air date.
pub const GATED: [&str; 5] = ["movie", "book", "audiobook", "tv", "anime"];
/// Minimum-availability windows that make sense for a movie.
pub const WINDOWS: [&str; 3] = ["announced", "cinema", "home"];

/// Add the release-date columns and indexes to `catalog` / `acquisition_job`
/// when those tables exist. Safe to call repeatedly: a fresh database creates
/// `catalog` from the library feature schema after the numbered migrations, so
/// the columns cannot live in a plain `ALTER TABLE` migration script.
pub fn migrate_columns(conn: &Connection) -> rusqlite::Result<()> {
    if !has_table(conn, "catalog") {
        return Ok(());
    }
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(catalog)")?
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    for (column, ddl) in [
        ("release_date", "ALTER TABLE catalog ADD COLUMN release_date TEXT"),
        ("release_state", "ALTER TABLE catalog ADD COLUMN release_state TEXT NOT NULL DEFAULT ''"),
        ("release_kind", "ALTER TABLE catalog ADD COLUMN release_kind TEXT NOT NULL DEFAULT ''"),
        ("release_country", "ALTER TABLE catalog ADD COLUMN release_country TEXT NOT NULL DEFAULT ''"),
    ] {
        if !columns.iter().any(|name| name == column) {
            conn.execute_batch(ddl)?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS catalog_release_date ON catalog(release_date);
         CREATE TABLE IF NOT EXISTS catalog_release_override(
          catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE,
          window TEXT NOT NULL DEFAULT '',
          date TEXT,
          note TEXT NOT NULL DEFAULT '',
          updated TEXT NOT NULL DEFAULT '');",
    )?;
    if has_table(conn, "acquisition_job") {
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS acquisition_job_release_state ON acquisition_job(state, detached);",
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// `released`, `unreleased`, `unknown` or `na` (kind not date-gated).
    pub state: String,
    /// Effective release/air date (YYYY-MM-DD) when known.
    pub date: Option<String>,
    /// Evidence type: digital, streaming, physical, air date or override.
    pub window: String,
    /// Short human label, e.g. "theatrical or home release".
    pub label: String,
    pub country: String,
    /// Days from today until the effective date (negative when past).
    pub days_until: Option<i64>,
    home_hold: Option<(&'static str, i64)>,
}

impl Release {
    pub fn not_applicable() -> Self {
        Self {
            state: "na".into(),
            date: None,
            window: String::new(),
            label: String::new(),
            country: String::new(),
            days_until: None,
            home_hold: None,
        }
    }
    pub fn is_gated(&self) -> bool {
        self.state != "na"
    }
    /// True only when the title may be searched/grabbed now.
    pub fn available_now(&self) -> bool {
        self.state == "released" || self.state == "na"
    }
    /// True when acquisition must stay parked.
    pub fn blocked(&self) -> bool {
        self.state == "unreleased" || self.state == "unknown"
    }
    /// One short line for UI lists: "Released 2024-05-01" / "Releases in 12 days".
    pub fn summary(&self) -> String {
        match self.state.as_str() {
            "released" => match &self.date {
                Some(date) => format!("Released {date}"),
                None => "Released".into(),
            },
            "unreleased" => match (&self.date, self.days_until) {
                (_, Some(0)) => "Releases today".into(),
                (Some(date), Some(days)) if days > 0 => format!("Releases in {} ({date})", day_count(days)),
                (Some(date), _) => format!("Releases {date}"),
                _ => "Not released yet".into(),
            },
            "unknown" => "Release date unknown".into(),
            _ => String::new(),
        }
    }
    /// Longer job message explaining why work is parked.
    pub fn message(&self) -> String {
        if let Some((reason, _)) = self.home_hold {
            let date = self.date.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
            return format!("Waiting for home release — {reason}{date}. TMDB · {}. Monitoring continues.", self.country);
        }
        match self.state.as_str() {
            "released" => match &self.date {
                Some(date) => format!("Released {date} — queued for automatic acquisition."),
                None => "Released — queued for automatic acquisition.".into(),
            },
            "unreleased" => match &self.date {
                Some(date) => format!(
                    "Not released yet — releases {} ({date}).",
                    day_phrase(self.days_until.unwrap_or(1).max(0))
                ),
                None => "Not released yet.".into(),
            },
            "unknown" => {
                let what = if self.label.is_empty() {
                    "release date"
                } else {
                    self.label.as_str()
                };
                match self.country.is_empty() {
                    true => format!("Waiting for a confirmed {what}."),
                    false => format!("Waiting for a confirmed {what} in {}.", self.country),
                }
            }
            _ => String::new(),
        }
    }
    pub fn to_json(&self) -> Value {
        let mut result = json!({
            "state": self.state,
            "released": self.state == "released",
            "date": self.date,
            "window": self.window,
            "label": self.label,
            "country": self.country,
            "daysUntil": self.days_until,
            "summary": self.summary(),
            "message": self.message(),
        });
        if let Some((reason, next)) = self.home_hold {
            result["reason"] = json!(reason);
            result["nextCheck"] = json!(next);
            result["source"] = json!("TMDB");
        }
        result
    }
}

fn day_count(days: i64) -> String {
    if days == 1 {
        "1 day".into()
    } else {
        format!("{days} days")
    }
}

fn day_phrase(days: i64) -> String {
    if days == 0 {
        "today".into()
    } else {
        format!("in {}", day_count(days))
    }
}

fn day_text(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let (y, m, d) = parse_date(text)?;
    Some(format_date(y, m, d))
}

fn earliest(candidates: &[Option<&str>]) -> Option<String> {
    candidates
        .iter()
        .filter_map(|v| *v)
        .filter(|s| !s.is_empty())
        .min()
        .map(str::to_string)
}

/// Normalized movie release dates read from stored catalog metadata.
#[derive(Debug, Default, Clone)]
pub struct MovieDates {
    pub cinema: Option<String>,
    pub digital: Option<String>,
    pub physical: Option<String>,
    pub home: Option<String>,
    pub announced: Option<String>,
}

impl MovieDates {
    pub fn any(&self) -> Option<String> {
        earliest(&[
            self.cinema.as_deref(),
            self.digital.as_deref(),
            self.physical.as_deref(),
            self.home.as_deref(),
        ])
    }
}

/// Read release windows for one movie from `metadata.regionalReleaseDates`
/// (`{country: {cinema, digital, physical, home}}`) plus legacy flat fields.
/// A release in any region counts as a real date; the policy country only
/// chooses which window is preferred for the display list.
pub fn movie_dates(item: &Value) -> MovieDates {
    let mut cinema: Vec<String> = Vec::new();
    let mut digital: Vec<String> = Vec::new();
    let mut physical: Vec<String> = Vec::new();
    let mut home: Vec<String> = Vec::new();
    let mut announced: Vec<String> = Vec::new();
    if let Some(map) = item.get("regionalReleaseDates").and_then(Value::as_object) {
        for (_country, windows) in map {
            let Some(windows) = windows.as_object() else {
                continue;
            };
            let get = |keys: &[&str]| -> Option<String> {
                keys.iter()
                    .find_map(|key| windows.get(*key).and_then(normalize_date))
            };
            if let Some(v) = get(&["cinema", "theatrical"]) {
                announced.push(v.clone());
                cinema.push(v);
            }
            if let Some(v) = get(&["digital", "streaming"]) {
                announced.push(v.clone());
                digital.push(v);
            }
            if let Some(v) = get(&["physical"]) {
                announced.push(v.clone());
                physical.push(v);
            }
            if let Some(v) = get(&["home"]) {
                announced.push(v.clone());
                home.push(v);
            }
        }
    }
    let flat = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|key| item.get(*key).and_then(normalize_date))
    };
    if let Some(v) = flat(&["releaseDate", "release_date", "theatricalReleaseDate"]) {
        announced.push(v.clone());
        cinema.push(v);
    }
    if let Some(v) = flat(&["digitalReleaseDate", "streamingReleaseDate"]) {
        announced.push(v.clone());
        digital.push(v);
    }
    if let Some(v) = flat(&["physicalReleaseDate"]) {
        announced.push(v.clone());
        physical.push(v);
    }
    if let Some(v) = flat(&["releaseDate", "release_date", "date"]) {
        announced.push(v.clone());
        home.push(v);
    }
    let minof = |values: &[String]| -> Option<String> {
        values
            .iter()
            .filter(|s| !s.is_empty())
            .min()
            .cloned()
    };
    let mut all_home: Vec<String> = Vec::new();
    all_home.extend(home.iter().cloned());
    all_home.extend(digital.iter().cloned());
    all_home.extend(physical.iter().cloned());
    MovieDates {
        cinema: minof(&cinema),
        digital: minof(&digital),
        physical: minof(&physical),
        home: minof(&all_home),
        announced: minof(&announced),
    }
}

fn normalize_date(value: &Value) -> Option<String> {
    day_text(value)
}

/// A generic legacy `home` field is not evidence. Digital needs a verified provider response.
pub fn home_release<'a>(item: &'a Value, country: &str) -> Option<(&'a str, &'static str)> {
    let region = item.get("regionalReleaseDates")?.get(country.to_ascii_uppercase())?;
    if region.get("homeConflict").and_then(Value::as_bool) == Some(true) { return None; }
    [("physical", "physical"), ("dvd", "physical"), ("streaming", "streaming"), ("digital", "digital")]
        .into_iter().filter_map(|(key, kind)| {
            if key == "digital" && !crate::movie_availability::identity_verified(item) { return None; }
            if region["conflicts"][kind] == true { return None; }
            let day = region.get(key)?.as_str()?;
            crate::movie_availability::parse_day(day)?;
            Some((day, kind))
        }).min()
}

/// Every known release date for one movie, for title details and the calendar.
/// Only dates from the selected region; a display event is not a search authorization.
pub fn display_dates(item: &Value, country: &str) -> Vec<Value> {
    let country = if country.trim().is_empty() { "US" } else { country };
    let mut out = Vec::new();
    let Some(map) = item.get("regionalReleaseDates").and_then(Value::as_object) else {
        return out;
    };
    let chosen = map.get(&country.to_ascii_uppercase()).and_then(Value::as_object);
    let Some(windows) = chosen else {
        return out;
    };
    // New provider records carry each event separately. Older metadata keeps
    // a single date per window; use it only if that event was not represented.
    let mut seen = std::collections::HashSet::new();
    for row in windows.get("events").and_then(Value::as_array).into_iter().flatten().take(128) {
        let Some(day) = normalize_date(&row["date"]) else { continue };
        let key = row["type"].as_str().unwrap_or("");
        if !matches!(key, "cinema" | "digital" | "streaming" | "physical") { continue; }
        let Some(label) = row["label"].as_str().filter(|s| !s.is_empty() && s.len() <= 80) else { continue };
        if !seen.insert((key.to_string(), day.clone(), label.to_string())) { continue; }
        out.push(json!({"type":key, "label":label, "date":day, "country":country, "providerType":row["providerType"]}));
    }
    for (key, label, kind) in [
        ("cinema", "Theatrical release", "cinema"),
        ("digital", "Digital release", "digital"),
        ("physical", "Physical release", "physical"),
        ("dvd", "DVD release", "physical"),
        ("streaming", "Streaming release", "streaming"),
    ] {
        if let Some(date) = windows.get(key).and_then(normalize_date)
            && !out.iter().any(|row| row["type"] == kind && row["date"] == date)
        {
            out.push(json!({"type":kind, "label":label, "date":date, "country":country}));
        }
    }
    out.sort_by(|a,b| a["date"].as_str().cmp(&b["date"].as_str()));
    out
}

fn parse_unit_key(key: &str) -> (Option<i64>, Option<i64>) {
    let rest = key.trim();
    let lower = rest.to_ascii_lowercase();
    if let Some(prefix) = lower.strip_prefix('s') {
        if let Some((s, e)) = prefix.split_once('e') {
            let season = s.trim_start_matches('0').parse::<i64>().ok().or(Some(0));
            let episode = e.trim_start_matches('0').parse::<i64>().ok();
            if let (Some(season), Some(episode)) = (season, episode) {
                return (Some(season), Some(episode));
            }
        }
    }
    (None, None)
}

/// `(season, episode)` for an acquisition unit, from its JSON fields or unit key.
pub fn unit_coords(unit_key: &str, unit: &Value) -> (Option<i64>, Option<i64>) {
    let season = unit.get("season").and_then(Value::as_i64);
    let episode = unit.get("episode").and_then(Value::as_i64);
    if season.is_some() || episode.is_some() {
        return (season, episode);
    }
    parse_unit_key(unit_key)
}

fn episode_rows(item: &Value) -> Vec<Value> {
    item.get("episodes")
        .and_then(Value::as_array)
        .or_else(|| item.get("seasonEpisodes").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

fn season_rows(item: &Value) -> Vec<Value> {
    item.get("seasonList")
        .and_then(Value::as_array)
        .or_else(|| item.get("seasons").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

/// Air date for one episode: the exact stored air date, else the season
/// premiere projected weekly from the episode number. Unknown when neither the
/// episode nor its season carries a date.
pub fn episode_date(item: &Value, season: i64, episode: i64) -> Option<String> {
    for row in episode_rows(item) {
        let row_season = row
            .get("season")
            .or_else(|| row.get("seasonNumber"))
            .and_then(Value::as_i64);
        let row_episode = row
            .get("number")
            .or_else(|| row.get("episode"))
            .or_else(|| row.get("episodeNumber"))
            .and_then(Value::as_i64);
        if row_season == Some(season) && row_episode == Some(episode) {
            if let Some(date) = row
                .get("airDate")
                .or_else(|| row.get("air_date"))
                .or_else(|| row.get("date"))
                .and_then(normalize_date)
            {
                return Some(date);
            }
        }
    }
    for row in season_rows(item) {
        let number = row.get("number").and_then(Value::as_i64);
        if number != Some(season) {
            continue;
        }
        let premiere = row
            .get("airDate")
            .or_else(|| row.get("air_date"))
            .and_then(normalize_date)?;
        return add_days(&premiere, 7 * (episode - 1).max(0));
    }
    None
}

fn earliest_air_date(item: &Value) -> Option<String> {
    let mut dates: Vec<String> = Vec::new();
    for row in episode_rows(item) {
        if let Some(date) = row
            .get("airDate")
            .or_else(|| row.get("air_date"))
            .and_then(normalize_date)
        {
            dates.push(date);
        }
    }
    for row in season_rows(item) {
        let count = row
            .get("episodeCount")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        if count <= 0 {
            continue;
        }
        if let Some(date) = row
            .get("airDate")
            .or_else(|| row.get("air_date"))
            .and_then(normalize_date)
        {
            dates.push(date);
        }
    }
    dates.into_iter().min()
}

/// Whether a TV/anime title can still be expanded into episode jobs from its
/// stored season list. Such title jobs are gated per episode after expansion.
pub fn expandable_tv(item: &Value) -> bool {
    !season_rows(item).is_empty()
}

fn gated(kind: &str) -> bool {
    GATED.contains(&kind)
}

/// Pure evaluation of one acquisition unit.
#[allow(clippy::too_many_arguments)]
pub fn evaluate(
    item: &Value,
    kind: &str,
    season: Option<i64>,
    episode: Option<i64>,
    _policy_window: &str,
    country: &str,
    _override_window: Option<&str>,
    override_date: Option<&str>,
    today: &str,
) -> Release {
    if !gated(kind) {
        return Release::not_applicable();
    }
    let country = if country.trim().is_empty() { "US" } else { country };
    // A legacy override is not evidence of home availability.
    if kind == "movie" {
        let region = country.to_ascii_uppercase();
        let now = crate::auth::now_secs() as i64;
        let checked = item["releaseDatesCheckedAt"].as_f64().unwrap_or_default() as i64;
        let next = crate::movie_availability::next_check(item, &region, now);
        let evidence = home_release(item, &region);
        let mut result = match evidence {
            Some((day, source)) => decided(Some(day.to_string()), source.into(), format!("{source} release"), region.clone(), today),
            None => decided(None, "home".into(), "confirmed home release".into(), region.clone(), today),
        };
        let reason = if region.len() != 2 || !region.bytes().all(|b| b.is_ascii_uppercase()) {
            Some("the configured release region could not be verified")
        } else if item["releaseDatesRefreshFailed"] == true {
            Some("the most recent metadata refresh failed")
        } else if evidence.is_none() && (item["regionalReleaseDates"][&region]["homeConflict"] == true
            || item["regionalReleaseDates"][&region]["conflicts"].is_object()) {
            Some("the provider reports conflicting or postponed release dates")
        } else if evidence.is_none() {
            Some("no confirmed digital, streaming or physical release in this region")
        } else if result.state == "unreleased" {
            Some("Not released yet")
        } else if !crate::movie_availability::identity_verified(item) {
            Some("the date is not bound to this film")
        } else if checked <= 0 || checked > now || now - checked >= 86_400 {
            Some("the release information is missing or stale")
        } else if result.date.as_deref().and_then(crate::movie_availability::parse_day)
            .is_none_or(|day| day > checked.div_euclid(86_400)) {
            Some("the scheduled date has not been reconfirmed")
        } else { None };
        if let Some(why) = reason {
            if why != "Not released yet" {
                result.date = None;
                result.state = "unknown".into();
                result.days_until = None;
            }
            result.home_hold = Some((why, next));
        }
        return result;
    }
    let ov_date = override_date.and_then(|value| {
        let (y, m, d) = parse_date(value)?;
        Some(format_date(y, m, d))
    });
    if let Some(date) = ov_date {
        return decided(Some(date), "override".into(), "release override".into(), country.to_string(), today);
    }
    match kind {

        "book" | "audiobook" => {
            let date = crate::calendar::book_release_date(item);
            decide(date, "book".into(), "publication date".into(), country.to_string(), today)
        }
        "tv" | "anime" => {
            if let (Some(season), Some(episode)) = (season, episode) {
                let date = episode_date(item, season, episode);
                decide(date, "airdate".into(), "air date".into(), country.to_string(), today)
            } else {
                let date = earliest_air_date(item);
                decide(date, "airdate".into(), "air date".into(), country.to_string(), today)
            }
        }
        _ => Release::not_applicable(),
    }
}

fn decided(
    date: Option<String>,
    window: String,
    label: String,
    country: String,
    today: &str,
) -> Release {
    let Some(date) = date else {
        return Release {
            state: "unknown".into(),
            date: None,
            window,
            label,
            country,
            days_until: None,
            home_hold: None,
        };
    };
    let days = diff_days(today, &date).unwrap_or(0);
    if date.as_str() > today {
        Release {
            state: "unreleased".into(),
            date: Some(date),
            window,
            label,
            country,
            days_until: Some(days),
            home_hold: None,
        }
    } else {
        Release {
            state: "released".into(),
            date: Some(date),
            window,
            label,
            country,
            days_until: Some(days),
            home_hold: None,
        }
    }
}

fn decide(
    date: Option<String>,
    window: String,
    label: String,
    country: String,
    today: &str,
) -> Release {
    decided(date, window, label, country, today)
}

/// Current minimum-availability policy (`window`, `country`) from engine settings.
pub fn policy(conn: &Connection) -> (String, String) {
    match crate::movie_availability::policy(conn) {
        Ok(value) => (
            value
                .get("window")
                .and_then(Value::as_str)
                .unwrap_or("announced")
                .to_string(),
            value
                .get("country")
                .and_then(Value::as_str)
                .unwrap_or("US")
                .to_string(),
        ),
        Err(_) => ("home".into(), "invalid".into()),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Override {
    pub window: Option<String>,
    pub date: Option<String>,
    pub note: String,
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

pub fn override_for(conn: &Connection, catalog_id: i64) -> Option<Override> {
    if !has_table(conn, "catalog_release_override") {
        return None;
    }
    conn.query_row(
        "SELECT window,date,note FROM catalog_release_override WHERE catalog_id=?",
        [catalog_id],
        |row| {
            Ok(Override {
                window: row.get::<_, String>(0).ok().filter(|v| !v.is_empty()),
                date: row.get::<_, Option<String>>(1).ok().flatten().filter(|v| !v.is_empty()),
                note: row.get::<_, String>(2).unwrap_or_default(),
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn catalog_kind_item(
    conn: &Connection,
    catalog_id: i64,
) -> Result<Option<(String, Value)>, String> {
    let row: Option<(String, String)> = conn
        .query_row("SELECT kind,metadata FROM catalog WHERE id=?", [catalog_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((kind, raw)) = row else { return Ok(None) };
    let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    if kind == "movie" && item.is_object() {
        // Read identity from the catalog columns, not from an attached JSON blob.
        let provider_id: String = conn.query_row(
            "SELECT CAST(provider_id AS TEXT) FROM catalog WHERE id=? AND kind='movie' AND provider='tmdb'",
            [catalog_id], |r| r.get(0),
        ).unwrap_or_default();
        crate::movie_availability::bind_movie(&mut item, &provider_id);
    }
    Ok(Some((kind, item)))
}

/// Evaluate an acquisition unit against its stored catalog metadata, the
/// current minimum-availability policy and any per-title override.
pub fn evaluate_job(
    conn: &Connection,
    catalog_id: i64,
    unit_key: &str,
    unit: &Value,
    today: &str,
) -> Release {
    let Ok(Some((kind, item))) = catalog_kind_item(conn, catalog_id) else {
        return decided(None, "home".into(), "verified catalog identity".into(), String::new(), today);
    };
    if !gated(&kind) {
        return Release::not_applicable();
    }
    let (window, country) = policy(conn);
    let ov = override_for(conn, catalog_id);
    let (season, episode) = unit_coords(unit_key, unit);
    evaluate(
        &item,
        &kind,
        season,
        episode,
        &window,
        &country,
        ov.as_ref().and_then(|o| o.window.as_deref()),
        ov.as_ref().and_then(|o| o.date.as_deref()),
        today,
    )
}

/// Whether a job should be gated before its first search. Expandable TV/anime
/// title jobs are gated per episode by the expansion step instead.
pub fn job_gated(conn: &Connection, catalog_id: i64, unit_key: &str, unit: &Value) -> bool {
    let Ok(Some((kind, item))) = catalog_kind_item(conn, catalog_id) else {
        return true;
    };
    if !gated(&kind) {
        return false;
    }
    if matches!(kind.as_str(), "tv" | "anime") && unit_key == "title" && expandable_tv(&item) {
        return false;
    }
    let _ = unit;
    true
}

/// Suppress duplicate or premature work without changing ownership, history,
/// subscriptions or transfers. Only equivalent variants share the guard.
pub fn search_slot_open(conn: &Connection, job_id: i64, id: i64, unit: &Value, now: f64) -> Result<bool, String> {
    if unit["_nextMovieSearch"].as_f64().is_some_and(|due| due > now) { return Ok(false); }
    if crate::monitor::get(conn, id)?.is_some_and(|(policy, _)| policy == "none") { return Ok(false); }
    let duplicate: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM acquisition_job wanted JOIN acquisition_job other
           ON wanted.catalog_id=other.catalog_id AND wanted.unit_key=other.unit_key
          AND wanted.scope_key=other.scope_key AND wanted.language_key=other.language_key
          AND wanted.id<>other.id JOIN catalog c ON c.id=wanted.catalog_id
          WHERE wanted.id=? AND c.kind='movie' AND other.detached=0 AND (
           other.state IN ('searching','submitting','downloading','importing','uncertain')
           OR (?=0 AND other.state IN ('available','completed','ready'))))",
        params![job_id, unit["_upgrade"] == true], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    Ok(!duplicate)
}

/// Final use-site guard, also used for saved feed jobs and retries. Only a
/// pending, approved video job without an existing client may initiate a grab.
pub fn eligible_now(conn: &Connection, job_id: i64) -> Result<bool, String> {
    let row: Option<(i64, String, String, String)> = conn.query_row(
        "SELECT j.catalog_id,j.unit_key,j.unit,c.kind FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
         WHERE j.id=? AND j.detached=0 AND j.client_id IS NULL AND j.state IN ('queued','retrying','waiting','searching','submitting','manual')",
        [job_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).optional().map_err(|e| e.to_string())?;
    let Some((id, key, raw, kind)) = row else { return Ok(false) };
    if !matches!(kind.as_str(), "movie" | "tv" | "anime") || !approved(conn, job_id)? { return Ok(false); }
    let Ok(unit) = serde_json::from_str::<Value>(&raw) else { return Ok(false) };
    if !search_slot_open(conn, job_id, id, &unit, crate::auth::now_secs())? { return Ok(false); }
    Ok(!job_gated(conn, id, &key, &unit) || evaluate_job(conn, id, &key, &unit, &today_utc()).available_now())
}

/// Recompute and store the queryable release fields on one catalog row.
/// Returns true when anything changed.
pub fn refresh_catalog(conn: &Connection, catalog_id: i64) -> Result<bool, String> {
    refresh_one(conn, catalog_id, true)
}

fn refresh_one(conn: &Connection, catalog_id: i64, immediate: bool) -> Result<bool, String> {
    let Some((kind, item)) = catalog_kind_item(conn, catalog_id)? else {
        return Ok(false);
    };
    if !has_release_columns(conn) {
        return Ok(false);
    }
    let (window, country) = policy(conn);
    let ov = override_for(conn, catalog_id);
    let status = evaluate(
        &item,
        &kind,
        None,
        None,
        &window,
        &country,
        ov.as_ref().and_then(|o| o.window.as_deref()),
        ov.as_ref().and_then(|o| o.date.as_deref()),
        &today_utc(),
    );
    let (state, date, release_kind) = if status.state == "na" {
        ("".to_string(), None, String::new())
    } else {
        (
            status.state.clone(),
            status.date.clone(),
            status.window.clone(),
        )
    };
    if kind == "movie" && has_table(conn,"movie_postponement") {
        conn.execute("INSERT OR REPLACE INTO movie_postponement(catalog_id,country,previous,current_date_text)
            SELECT id,release_country,release_date,?1 FROM catalog WHERE id=?2 AND release_country=?3
            AND release_kind IN ('digital','streaming','physical') AND release_date < ?1",
            params![date,catalog_id,country]).map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM movie_postponement WHERE catalog_id=? AND (country<>? OR current_date_text IS NOT ?)",
            params![catalog_id,country,date]).map_err(|e| e.to_string())?;
    }
    let changed = conn
        .execute(
            "UPDATE catalog SET release_date=?,release_state=?,release_kind=?,release_country=? \
             WHERE id=? AND (release_date IS NOT ? OR release_state IS NOT ? OR release_kind IS NOT ? OR release_country IS NOT ?)",
            params![date, state, release_kind, country, catalog_id, date, state, release_kind, country],
        )
        .map_err(|e| e.to_string())?;
    if immediate && changed > 0 && kind == "movie" && has_table(conn,"acquisition_job") {
        reconcile(conn, &today_utc(), Some(catalog_id), false)?;
    }
    Ok(changed > 0)
}

fn has_release_columns(conn: &Connection) -> bool {
    let Ok(mut stmt) = conn.prepare("PRAGMA table_info(catalog)") else {
        return false;
    };
    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    names.iter().any(|name| name == "release_state")
}

/// Refresh stored release fields for every catalog row that has them.
pub fn sync_all(conn: &Connection) -> Result<usize, String> {
    if !has_release_columns(conn) {
        return Ok(0);
    }
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM catalog WHERE kind IN ('movie','book','audiobook','tv','anime') OR release_state<>''")
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| e.to_string())?
            .filter_map(|r| r.ok())
            .collect()
    };
    let mut changed = 0;
    for id in ids {
        if refresh_one(conn, id, false)? {
            changed += 1;
        }
    }
    Ok(changed)
}

#[derive(Debug, Default, Clone)]
pub struct Reclass {
    pub promoted: Vec<i64>,
    pub demoted: Vec<i64>,
}

fn set_job_state(
    conn: &Connection,
    id: i64,
    state: &str,
    message: &str,
    strip_retry: bool,
) -> Result<bool, String> {
    let changed = if strip_retry {
        let text: Option<String> = conn
            .query_row("SELECT unit FROM acquisition_job WHERE id=?", [id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        let unit_text = text.map(|raw| {
            let mut unit: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            if let Some(object) = unit.as_object_mut() {
                object.remove("_retryAfter");
                object.remove("_retryCount");
            }
            unit.to_string()
        });
        match unit_text {
            Some(unit) => conn
                .execute(
                    "UPDATE acquisition_job SET state=?1,message=?2,unit=?3,updated=?4 WHERE id=?5 AND detached=0 AND client_id IS NULL
                     AND ((?1='queued' AND state='unreleased') OR (?1='unreleased' AND state IN ('queued','waiting','retrying')))",
                    params![state, message, unit, crate::acquisition::now(), id],
                )
                .map_err(|e| e.to_string())?,
            None => 0,
        }
    } else {
        conn.execute(
            "UPDATE acquisition_job SET state=?,message=?,updated=? WHERE id=? AND detached=0 AND client_id IS NULL AND state IN ('queued','waiting','retrying')",
            params![state, message, crate::acquisition::now(), id],
        )
        .map_err(|e| e.to_string())?
    };
    if changed > 0 {
        let _ = crate::notifications::job_event(conn, id, state);
    }
    Ok(changed > 0)
}

struct JobRow {
    id: i64,
    catalog_id: i64,
    unit_key: String,
    unit: Value,
}

fn job_rows(conn: &Connection, states: &[&str]) -> Result<Vec<JobRow>, String> {
    if !has_table(conn, "acquisition_job") || !has_table(conn, "catalog") {
        return Ok(Vec::new());
    }
    let marks = std::iter::repeat_n("?", states.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT id,catalog_id,unit_key,unit FROM acquisition_job \
         WHERE detached=0 AND client_id IS NULL AND state IN ({marks})
           ORDER BY id"
    );
    let values: Vec<rusqlite::types::Value> = states.iter().map(|s| (*s).to_string().into()).collect();
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(values), |row| {
            let unit_text: String = row.get(3)?;
            Ok(JobRow {
                id: row.get(0)?,
                catalog_id: row.get(1)?,
                unit_key: row.get(2)?,
                unit: serde_json::from_str(&unit_text).unwrap_or_else(|_| json!({})),
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

/// Move jobs between `unreleased` and the normal acquisition queue:
/// * `unreleased` jobs whose date has passed become `queued` (normal schedule);
/// * queued/retrying/waiting jobs whose title is unreleased or undated are
///   parked in `unreleased` so no search, grab or import can run.
pub fn reclassify(conn: &Connection, today: &str) -> Result<Reclass, String> {
    reconcile(conn,today,None,true)
}

fn reconcile(conn: &Connection, today: &str, catalog: Option<i64>, promote: bool) -> Result<Reclass, String> {
    let mut out = Reclass::default();
    for job in job_rows(conn, &["unreleased"])? {
        if catalog.is_some_and(|id| id != job.catalog_id) { continue; }
        let status = evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, today);
        if status.blocked() {
            conn.execute("UPDATE acquisition_job SET message=?1, unit=CASE WHEN json_valid(unit) THEN json_remove(unit,'$._retryCount','$._retryAfter') ELSE unit END
                WHERE id=?2 AND state='unreleased' AND detached=0 AND client_id IS NULL
                AND (message IS NOT ?1 OR unit LIKE '%_retry%')",params![status.message(),job.id]).map_err(|e|e.to_string())?;
        } else if promote && approved(conn,job.id)? {
            let message = if status.state == "na" {
                "Release restriction removed — queued for automatic acquisition.".to_string()
            } else {
                status.message()
            };
            if set_job_state(conn, job.id, "queued", &message, true)? {
                out.promoted.push(job.id);
            }
        }
    }
    // Skip expandable TV/anime title jobs: the expansion step creates episode
    // jobs and gates each episode individually.
    for job in job_rows(conn, &["queued", "retrying", "waiting"])? {
        if catalog.is_some_and(|id| id != job.catalog_id) { continue; }
        let gate = job_gated(conn, job.catalog_id, &job.unit_key, &job.unit);
        if !gate {
            continue;
        }
        let status = evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, today);
        if status.blocked() {
            if set_job_state(conn, job.id, "unreleased", &status.message(), true)? {
                out.demoted.push(job.id);
            }
        }
    }
    Ok(out)
}

pub fn approved(conn: &Connection, id: i64) -> Result<bool,String> {
    if !has_table(conn,"request_approval") || !has_table(conn,"job_subscription") { return Ok(true); }
    conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM job_subscription s JOIN request_approval a ON a.request_id=s.request_id WHERE s.job_id=?1)
        OR EXISTS(SELECT 1 FROM job_subscription s JOIN request_approval a ON a.request_id=s.request_id WHERE s.job_id=?1 AND a.state='approved')",
        [id],|r|r.get(0)).map_err(|e|e.to_string())
}

/// Remove a release gate after an override removed or metadata hydrated a date.
pub fn reclassify_catalog(
    conn: &Connection,
    catalog_id: i64,
    today: &str,
) -> Result<Reclass, String> {
    reconcile(conn,today,Some(catalog_id),true)
}

/// Audit the queue: how many `available` jobs are really unreleased, and which
/// queued/parked jobs are waiting for a date. Counts include detached rows for
/// `available` so the report matches what the database actually contains.
pub fn audit(conn: &Connection, today: &str) -> Value {
    let mut by_state: Vec<(String, i64, i64)> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT state,sum(detached=0),count(*) FROM acquisition_job GROUP BY state ORDER BY count(*) DESC",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        }) {
            for row in rows.flatten() {
                by_state.push(row);
            }
        }
    }
    let available_total: i64 = by_state
        .iter()
        .filter(|row| row.0 == "available")
        .map(|row| row.2)
        .sum();
    let mut available_unreleased: Vec<Value> = Vec::new();
    let mut available_unknown: Vec<Value> = Vec::new();
    let mut parked_searchable: Vec<Value> = Vec::new();
    let mut unreleased_by_kind: std::collections::BTreeMap<String, i64> =
        std::collections::BTreeMap::new();
    let rows = job_rows(conn, &["available", "queued", "retrying", "waiting", "unreleased"])
        .unwrap_or_default();
    for job in rows {
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=?", [job.id], |r| r.get(0))
            .unwrap_or_default();
        let status = evaluate_job(conn, job.catalog_id, &job.unit_key, &job.unit, today);
        if state == "unreleased" {
            let kind: String = conn
                .query_row("SELECT kind FROM catalog WHERE id=?", [job.catalog_id], |r| r.get(0))
                .unwrap_or_default();
            *unreleased_by_kind.entry(kind).or_default() += 1;
        }
        if !status.blocked() {
            continue;
        }
        let info: Value = conn
            .query_row(
                "SELECT c.title,c.kind,c.metadata FROM catalog c WHERE c.id=?",
                [job.catalog_id],
                |r| {
                    let title: String = r.get(0)?;
                    let kind: String = r.get(1)?;
                    let raw: String = r.get(2)?;
                    let year = serde_json::from_str::<Value>(&raw)
                        .ok()
                        .and_then(|v| v.get("year").cloned())
                        .unwrap_or(Value::Null);
                    Ok(json!({
                        "jobId": job.id,
                        "catalogId": job.catalog_id,
                        "unit": job.unit_key,
                        "title": title,
                        "kind": kind,
                        "year": year,
                        "state": state,
                        "release": status.to_json(),
                    }))
                },
            )
            .unwrap_or(Value::Null);
        match state.as_str() {
            // `available` means the file is already in the library, so these
            // are reported for information only — never reclassified. A
            // confirmed future date is the actionable signal; unknown dates
            // are counted separately because they usually just lack metadata.
            "available" => {
                if status.state == "unreleased" {
                    available_unreleased.push(info);
                } else {
                    available_unknown.push(info);
                }
            }
            "queued" | "retrying" | "waiting" | "unreleased" => parked_searchable.push(info),
            _ => {}
        }
    }
    json!({
        "today": today,
        "availableJobs": available_total,
        "availableUnreleased": available_unreleased.len(),
        "availableUnreleasedJobs": available_unreleased,
        "availableUnknown": available_unknown.len(),
        "blockedJobs": parked_searchable.len(),
        "blockedJobsList": parked_searchable,
        "unreleasedJobsByKind": unreleased_by_kind,
        "states": by_state.iter().map(|(state,live,total)| json!({"state":state,"active":live,"total":total})).collect::<Vec<_>>(),
    })
}

/// Validate and store a per-title release override, then re-evaluate its jobs.
pub fn save_override(conn: &Connection, catalog_id: i64, body: &Value) -> Result<Value, String> {
    let Some(object) = body.as_object() else {
        return Err("Choose a release window or date.".into());
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "window" | "date" | "note" | "clear"))
    {
        return Err("Choose a release window or date.".into());
    }
    if !has_table(conn, "catalog") {
        return Err("Title not found.".into());
    }
    let exists: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM catalog WHERE id=?)", [catalog_id], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    if !exists {
        return Err("Title not found.".into());
    }
    let clear = object.get("clear").and_then(Value::as_bool) == Some(true);
    let window = object
        .get("window")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if !window.is_empty() && !WINDOWS.contains(&window.as_str()) {
        return Err("Choose announced, theatrical or home release.".into());
    }
    let date = match object.get("date") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => {
            let (y, m, d) =
                parse_date(text).ok_or_else(|| "Enter the release date as YYYY-MM-DD.".to_string())?;
            Some(format_date(y, m, d))
        }
        Some(_) => return Err("Enter the release date as YYYY-MM-DD.".into()),
    };
    let note = object
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect::<String>();
    if clear || (window.is_empty() && date.is_none()) {
        conn.execute("DELETE FROM catalog_release_override WHERE catalog_id=?", [catalog_id])
            .map_err(|e| e.to_string())?;
    } else {
        conn.execute(
            "INSERT INTO catalog_release_override(catalog_id,window,date,note,updated) VALUES(?,?,?,?,?) \
             ON CONFLICT(catalog_id) DO UPDATE SET window=excluded.window,date=excluded.date,note=excluded.note,updated=excluded.updated",
            params![catalog_id, window, date, note, crate::acquisition::now()],
        )
        .map_err(|e| e.to_string())?;
    }
    refresh_catalog(conn, catalog_id)?;
    let today = today_utc();
    let changed = reclassify_catalog(conn, catalog_id, &today)?;
    let effective = override_for(conn, catalog_id);
    Ok(json!({
        "catalogId": catalog_id,
        "override": match effective {
            Some(o) => json!({"window": o.window, "date": o.date, "note": o.note}),
            None => Value::Null,
        },
        "promoted": changed.promoted.len(),
        "parked": changed.demoted.len(),
    }))
}

/// Detail payload for the title page: every known date plus current status.
pub fn detail(conn: &Connection, catalog_id: i64, item: &Value, kind: &str, today: &str) -> Value {
    let (window, country) = policy(conn);
    let ov = override_for(conn, catalog_id);
    let status = evaluate(
        item,
        kind,
        None,
        None,
        &window,
        &country,
        ov.as_ref().and_then(|o| o.window.as_deref()),
        ov.as_ref().and_then(|o| o.date.as_deref()),
        today,
    );
    let mut dates: Vec<Value> = Vec::new();
    match kind {
        "movie" => dates = display_dates(item, &country),
        "book" | "audiobook" => {
            if let Some(date) = crate::calendar::book_release_date(item) {
                dates.push(json!({"type": "book", "label": "Publication date", "date": date}));
            }
        }
        "tv" | "anime" => {
            if let Some(date) = earliest_air_date(item) {
                dates.push(json!({"type": "air", "label": "First air date", "date": date}));
            }
            let upcoming = earliest_upcoming_air(item, today);
            if let Some(date) = upcoming {
                dates.push(json!({"type": "next-air", "label": "Next episode", "date": date}));
            }
        }
        _ => {}
    }
    json!({
        "status": status.to_json(),
        "dates": dates,
        "country": country,
        "minimumAvailability": window,
        "override": match &ov {
            Some(o) => json!({"window": o.window, "date": o.date, "note": o.note}),
            None => Value::Null,
        },
    })
}

fn earliest_upcoming_air(item: &Value, today: &str) -> Option<String> {
    let mut dates: Vec<String> = Vec::new();
    for row in episode_rows(item) {
        if let Some(date) = row
            .get("airDate")
            .or_else(|| row.get("air_date"))
            .and_then(normalize_date)
        {
            if date.as_str() > today {
                dates.push(date);
            }
        }
    }
    if dates.is_empty() {
        for row in season_rows(item) {
            if let Some(date) = row
                .get("airDate")
                .or_else(|| row.get("air_date"))
                .and_then(normalize_date)
            {
                if date.as_str() > today {
                    dates.push(date);
                }
            }
        }
    }
    dates.into_iter().min()
}

/// Release info for one wanted/request row: uses the unit coordinates when the
/// row is an episode job so air dates resolve per episode.
pub fn row_release(
    conn: &Connection,
    catalog_id: i64,
    kind: &str,
    unit_key: &str,
    today: &str,
) -> Option<Value> {
    if !gated(kind) {
        return None;
    }
    let status = evaluate_job(conn, catalog_id, unit_key, &json!({}), today);
    Some(status.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cinema_is_not_home() {
        let item = movie(json!({"US":{"cinema":"2026-12-18","digital":"2026-12-19","home":"2026-12-19"},"CA":{"physical":"2026-12-20"}}));
        assert_eq!(evaluate(&item,"movie",None,None,"announced","US",None,None,"2026-12-24").state,"unknown");
    }

    fn movie(rrd: Value) -> Value {
        json!({"kind":"movie","title":"Film","regionalReleaseDates": rrd})
    }

    #[test]
    fn future_and_undated_movies_are_never_available() {
        let future = movie(json!({"US": {"physical": "2027-05-28"}}));
        let today = "2026-12-23";
        let r = evaluate(&future, "movie", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        assert!(r.blocked());
        assert_eq!(r.date.as_deref(), Some("2027-05-28"));
        assert_eq!(r.days_until, Some(156));
        assert!(r.summary().contains("Releases in 156 days"));
        assert!(r.message().contains("2027-05-28"));

        let undated = movie(json!({}));
        let r = evaluate(&undated, "movie", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "unknown");
        assert!(r.blocked());
        assert_eq!(r.summary(), "Release date unknown");
        assert!(r.message().contains("confirmed"));

        let mut past = movie(json!({"US": {"streaming": "2024-01-05"}}));
        past["provider"] = json!("tmdb");
        past["providerId"] = json!("1");
        past["releaseDatesProviderId"] = json!("1");
        past["releaseDatesCheckedAt"] = json!(crate::auth::now_secs());
        let r = evaluate(&past, "movie", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "released");
        assert!(r.available_now());
        assert_eq!(r.summary(), "Released 2024-01-05");
    }

    #[test]
    fn windows_follow_minimum_availability_and_overrides() {
        let item = movie(json!({"US": {"cinema": "2024-06-01", "streaming": "2024-09-01", "digital": "2024-06-10", "physical":"2024-10-01"}}));
        let today = "2024-07-01";
        // Neither old policy nor overrides qualify as release evidence.
        let r = evaluate(&item, "movie", None, None, "cinema", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        assert_eq!(r.window, "streaming");
        let r = evaluate(&item, "movie", None, None, "home", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        assert_eq!(r.date.as_deref(), Some("2024-09-01"));
        let r = evaluate(&item, "movie", None, None, "home", "US", None, Some("2024-06-15"), today);
        assert_eq!(r.state, "unreleased");
        let r = evaluate(&item, "movie", None, None, "cinema", "US", None, Some("2024-08-01"), today);
        assert_eq!(r.state, "unreleased");
        let r = evaluate(&item, "movie", None, None, "home", "US", Some("cinema"), None, today);
        assert_eq!(r.state, "unreleased");
    }

    #[test]
    fn episodes_gate_by_air_date_and_fall_back_to_the_season_premiere() {
        let show = json!({"kind":"tv","seasonList":[{"number":1,"episodeCount":3,"airDate":"2026-12-01"}],
                          "episodes":[{"season":1,"number":1,"airDate":"2026-12-01"}]});
        let today = "2026-12-05";
        let r = evaluate(&show, "tv", Some(1), Some(1), "announced", "US", None, None, today);
        assert_eq!(r.state, "released");
        // Episode 2 has no explicit air date: projected one week after premiere.
        let r = evaluate(&show, "tv", Some(1), Some(2), "announced", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        assert_eq!(r.date.as_deref(), Some("2026-12-08"));
        // Episode 3 projected 2026-12-15: still in the future.
        let r = evaluate(&show, "tv", Some(1), Some(3), "announced", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        // Title level: a released pilot makes the title eligible to expand.
        let r = evaluate(&show, "tv", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "released");
        let future_show = json!({"kind":"tv","seasonList":[{"number":1,"episodeCount":2,"airDate":"2027-03-01"}]});
        let r = evaluate(&future_show, "tv", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        let undated_show = json!({"kind":"tv","seasonList":[{"number":1,"episodeCount":2}]});
        let r = evaluate(&undated_show, "tv", Some(1), Some(1), "announced", "US", None, None, today);
        assert_eq!(r.state, "unknown");
    }

    #[test]
    fn books_use_publication_dates() {
        let today = "2026-12-23";
        let future = json!({"kind":"book","releaseDate":"2027-02-01"});
        let r = evaluate(&future, "book", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "unreleased");
        let dated = json!({"kind":"book","year":1999});
        let r = evaluate(&dated, "book", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "released");
        let undated = json!({"kind":"book"});
        let r = evaluate(&undated, "book", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "unknown");
        // Reading kinds are never date-gated.
        let manga = json!({"kind":"manga"});
        let r = evaluate(&manga, "manga", None, None, "announced", "US", None, None, today);
        assert_eq!(r.state, "na");
        assert!(r.available_now());
    }

    #[test]
    fn unit_coords_reads_keys_and_json_fields() {
        assert_eq!(unit_coords("s02e11", &json!({})), (Some(2), Some(11)));
        assert_eq!(unit_coords("title", &json!({"season":1,"episode":4})), (Some(1), Some(4)));
        assert_eq!(unit_coords("title", &json!({})), (None, None));
    }

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT,provider TEXT DEFAULT 'tmdb',provider_id TEXT GENERATED ALWAYS AS (CAST(id AS TEXT)) VIRTUAL,release_date TEXT,release_state TEXT,release_kind TEXT,release_country TEXT DEFAULT '');\
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,request_id INTEGER,catalog_id INTEGER NOT NULL,unit_key TEXT NOT NULL,unit TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'queued',message TEXT NOT NULL DEFAULT '',selected_release INTEGER,client_id TEXT,progress REAL NOT NULL DEFAULT 0,imported TEXT,updated TEXT NOT NULL,detached INTEGER NOT NULL DEFAULT 0,scope_key TEXT NOT NULL DEFAULT '',language_key TEXT NOT NULL DEFAULT '');\
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);\
             CREATE TABLE job_subscription(request_id INTEGER,job_id INTEGER);\
             CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,job_id INTEGER,fingerprint TEXT,payload TEXT,rejected INTEGER DEFAULT 0,failed_at REAL);\
             CREATE TABLE acquisition_upgrade(job_id INTEGER PRIMARY KEY,next_check REAL,previous TEXT,message TEXT);\
             CREATE TABLE acquisition_transfer_estimate(job_id INTEGER,client_id TEXT,sampled_at INTEGER,seconds INTEGER);",
        )
        .unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    #[test]
    fn reclassify_parks_unreleased_and_promotes_after_release() {
        let conn = test_db();
        let today = today_utc();
        let future = add_days(&today, 30).unwrap();
        let tomorrow = add_days(&today, 1).unwrap();
        conn.execute(
            "INSERT INTO catalog(id,kind,title,metadata) VALUES (1,'movie','Future',?),(2,'movie','Unknown',?),(3,'movie','Out',?)",
            params![
                json!({"kind":"movie","title":"Future","regionalReleaseDates":{"US":{"physical": tomorrow}}}).to_string(),
                json!({"kind":"movie","title":"Unknown"}).to_string(),
                json!({"kind":"movie","title":"Out","provider":"tmdb","providerId":"3","releaseDatesProviderId":"3","releaseDatesCheckedAt":crate::auth::now_secs(),"regionalReleaseDates":{"US":{"physical":"2020-01-01"}}}).to_string()
            ],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated,detached) VALUES \
             (1,1,1,'title','{}','retrying','No new eligible release found.','now',0),\
             (2,1,2,'title','{\"_retryAfter\":9999999999}','queued','','now',0),\
             (3,1,3,'title','{}','queued','','now',0),\
             (4,1,1,'title','{}','available','Ready','now',0);",
        )
        .unwrap();
        let first = reclassify(&conn, &today).unwrap();
        assert_eq!(first.demoted, vec![1, 2]);
        assert!(first.promoted.is_empty());
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "unreleased");
        let message: String = conn
            .query_row("SELECT message FROM acquisition_job WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert!(message.contains("Not released yet"), "{message}");
        // Available (already imported) jobs are never reclassified.
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=4", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "available");
        // Later, when the release date arrives, an unreleased job is promoted.
        conn.execute(
            "UPDATE catalog SET metadata=? WHERE id=1",
            [json!({"kind":"movie","title":"Future","provider":"tmdb","providerId":"1","releaseDatesProviderId":"1","releaseDatesCheckedAt":crate::auth::now_secs(),"regionalReleaseDates":{"US":{"physical": add_days(&today,-1).unwrap()}}}).to_string()],
        )
        .unwrap();
        let _ = future;
        conn.execute("UPDATE acquisition_job SET state='unreleased',message='Not released yet.' WHERE id=3", []).unwrap();
        let second = reclassify(&conn, &today).unwrap();
        assert!(second.promoted.contains(&3));
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=3", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "queued");
    }

    #[test]
    fn overrides_and_catalog_refresh_drive_job_state() {
        let conn = test_db();
        let today = today_utc();
        let future = add_days(&today, 45).unwrap();
        let past = add_days(&today, -3).unwrap();
        conn.execute(
            "INSERT INTO catalog(id,kind,title,metadata) VALUES (7,'movie','Big Film',?)",
            [json!({"kind":"movie","title":"Big Film","regionalReleaseDates":{"US":{"physical": future}}}).to_string()],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,updated,detached) VALUES \
             (10,1,7,'title','{}','queued','','now',0);",
        )
        .unwrap();
        let r = reclassify(&conn, &today).unwrap();
        assert_eq!(r.demoted, vec![10]);
        assert!(refresh_catalog(&conn, 7).unwrap());
        let row: (String, Option<String>) = conn
            .query_row("SELECT release_state,release_date FROM catalog WHERE id=7", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(row, ("unreleased".to_string(), Some(future.clone())));
        // Preserve the note, not the obsolete early-release bypass.
        let saved = save_override(&conn, 7, &json!({"window":"cinema","date": past,"note":"Early digital"})).unwrap();
        assert_eq!(saved["promoted"], json!(0));
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=10", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "unreleased");
        let detail = detail(&conn, 7, &json!({"kind":"movie","title":"Big Film","regionalReleaseDates":{"US":{"physical": future}}}), "movie", &today);
        assert_eq!(detail["override"]["note"], json!("Early digital"));
        assert_eq!(detail["status"]["state"], "unreleased");
        // Clearing the override restores the date gate.
        save_override(&conn, 7, &json!({"clear": true})).unwrap();
        assert!(override_for(&conn, 7).is_none());
        let state: String = conn
            .query_row("SELECT state FROM acquisition_job WHERE id=10", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "unreleased");
        assert!(save_override(&conn, 7, &json!({"window":"dvd"})).is_err());
        assert!(save_override(&conn, 7, &json!({"date":"tomorrow"})).is_err());
        // Policy change is honoured by the evaluator.
        conn.execute("INSERT INTO engine_setting(key,value) VALUES('movie-window','{\"window\":\"home\",\"country\":\"US\"}') ON CONFLICT DO NOTHING", []).unwrap();
        let item = json!({"kind":"movie","regionalReleaseDates":{"US":{"cinema": past,"physical": future}}});
        let r = evaluate(&item, "movie", None, None, &policy(&conn).0, "US", None, None, &today);
        assert_eq!(r.state, "unreleased");
        assert_eq!(r.window, "physical");
    }
}
