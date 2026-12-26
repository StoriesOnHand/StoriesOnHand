//! Exact scoped season/absolute packs; filenames never invent episode mappings.
//! Mirrors Python `season_packs.py`.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{json, Value};

use crate::episode_identity::{combined, combined_range, evidence, matches};

static ALL_SEASONS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:all seasons|complete series)\b").unwrap());
static EPISODE_MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bs\d{1,3}e\d|\b\d{1,3}x\d{2}").unwrap());
static SEASON_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:s|seasons?\s+)(\d{1,3})(?:\s*[-~]\s*(?:s|season\s*)?(\d{1,3}))?(?!\d)").unwrap()
});
static ABS_RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<!\d)(?:e|ep)?(\d{1,4})\s*[-~]\s*(?:e|ep)?(\d{1,4})(?!\d)").unwrap()
});

fn count_range(first: i64, last: i64) -> std::ops::RangeInclusive<i64> {
    first..=last
}

/// Validate a bounded, unique manifest and normalize each row's season.
pub fn episodes(unit: &Value) -> Result<Vec<Value>, String> {
    let rows = unit
        .get("_pack")
        .and_then(Value::as_array)
        .filter(|r| (2..=300).contains(&r.len()))
        .ok_or_else(|| "Use a bounded verified episode manifest.".to_string())?;
    let mut result = Vec::with_capacity(rows.len());
    let mut seen = BTreeSet::new();
    let mut absolute = BTreeSet::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            return Err("Invalid episode manifest.".to_string());
        };
        let season = match obj.get("season") {
            Some(v) => v.as_i64(),
            None => unit.get("season").and_then(Value::as_i64),
        };
        let number = obj.get("episode").and_then(Value::as_i64);
        let (Some(season), Some(number)) = (season, number) else {
            return Err("Invalid or duplicate episode identity.".to_string());
        };
        if !(1..=1000).contains(&season)
            || !(1..=10000).contains(&number)
            || !seen.insert((season, number))
        {
            return Err("Invalid or duplicate episode identity.".to_string());
        }
        let Some(absolute_value) = obj.get("absolute") else {
            let mut copy = obj.clone();
            copy.insert("season".to_string(), json!(season));
            result.push(Value::Object(copy));
            continue;
        };
        if !absolute_value.is_null() {
            let Some(value) = absolute_value.as_i64().filter(|v| (1..=10000).contains(v)) else {
                return Err("Invalid absolute episode mapping.".to_string());
            };
            if !absolute.insert(value) {
                return Err("Invalid absolute episode mapping.".to_string());
            }
        }
        let mut copy = obj.clone();
        copy.insert("season".to_string(), json!(season));
        result.push(Value::Object(copy));
    }
    Ok(result)
}

pub fn slot_key(episode: &Value, unit: &Value) -> Result<Value, String> {
    let rows = episodes(unit)?;
    let seasons: BTreeSet<i64> = rows.iter().filter_map(|r| r.get("season").and_then(Value::as_i64)).collect();
    let season = episode.get("season").and_then(Value::as_i64).ok_or("Invalid episode manifest.")?;
    let number = episode.get("episode").and_then(Value::as_i64).ok_or("Invalid episode manifest.")?;
    if seasons.len() > 1 {
        Ok(json!([season, number]))
    } else {
        Ok(json!(number))
    }
}

/// Index by reviewed release numbers, never guess for unmapped alternate rows.
pub fn release_pairs(rows: &[Value]) -> BTreeMap<(i64, i64), Vec<usize>> {
    let mut pairs: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let scene = row.get("scene");
        let scene_pair = match scene {
            Some(Value::Object(s)) => match (s.get("season").and_then(Value::as_i64), s.get("episode").and_then(Value::as_i64)) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => None,
            },
            _ => None,
        };
        let truthy_scene = scene.is_some_and(|s| match s {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => true,
        });
        let pair = if let Some(pair) = scene_pair {
            pair
        } else if row.get("_numberingScheme").and_then(Value::as_str) == Some("alternate") || truthy_scene {
            continue;
        } else {
            match (row.get("season").and_then(Value::as_i64), row.get("episode").and_then(Value::as_i64)) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            }
        };
        pairs.entry(pair).or_default().push(index);
    }
    pairs
}

pub fn mapped_range(span: (i64, i64, i64), pairs: &BTreeMap<(i64, i64), Vec<usize>>) -> Vec<usize> {
    let (season, first, last) = span;
    let mut rows = Vec::new();
    if last < first {
        return rows;
    }
    for episode in count_range(first, last) {
        match pairs.get(&(season, episode)) {
            Some(matches) if matches.len() == 1 => rows.push(matches[0]),
            _ => return Vec::new(),
        }
    }
    rows
}

/// Map a release range onto manifest rows. Multi-season ranges must cover
/// exactly the manifest's season scope: unique release-pair mapping, every
/// season from start to end present, and release endpoints equal to the
/// manifest's first and last episode.
pub fn mapped_span(
    span: (i64, i64, i64, i64),
    pairs: &BTreeMap<(i64, i64), Vec<usize>>,
) -> Vec<usize> {
    let (season, first, end_season, last) = span;
    if end_season == season {
        return mapped_range((season, first, last), pairs);
    }
    if end_season < season || pairs.is_empty() {
        return Vec::new();
    }
    let total: usize = pairs.values().map(Vec::len).sum();
    if pairs.len() != total || pairs.values().any(|rows| rows.len() != 1) {
        return Vec::new();
    }
    for number in season..=end_season {
        if !pairs.keys().any(|(s, _)| *s == number) {
            return Vec::new();
        }
    }
    for ((s, e), _) in pairs {
        if *s < season
            || *s > end_season
            || (*s == season && *e < first)
            || (*s == end_season && *e > last)
        {
            return Vec::new();
        }
    }
    let min = *pairs.keys().next().unwrap();
    let max = *pairs.keys().next_back().unwrap();
    if min != (season, first) || max != (end_season, last) {
        return Vec::new();
    }
    pairs.values().map(|rows| rows[0]).collect()
}

fn has_alternate(rows: &[Value]) -> bool {
    rows.iter().any(|row| {
        row.get("scene").is_some_and(|s| !s.is_null() && s != &json!(false))
            || row.get("_numberingScheme").and_then(Value::as_str) == Some("alternate")
    })
}

/// Prefer an explicit mapped range when a season label is insufficient.
pub fn search_range(unit: &Value) -> String {
    let Ok(rows) = episodes(unit) else { return String::new() };
    if !has_alternate(&rows) {
        return String::new();
    }
    let pairs = release_pairs(&rows);
    if pairs.len() != rows.len() {
        return String::new();
    }
    let Some(first) = pairs.keys().next().copied() else { return String::new() };
    let last = *pairs.keys().next_back().unwrap();
    if first.0 != last.0 || last.1 - first.1 + 1 != rows.len() as i64 {
        return String::new();
    }
    format!(" S{:02}E{:02}-E{:02}", first.0, first.1, last.1)
}

pub fn pack_identity(title: &str, unit: &Value) -> bool {
    let Ok(rows) = episodes(unit) else { return false };
    let name = Regex::new(r"[._]+").unwrap().replace_all(&title.to_lowercase(), " ").to_string();
    if ALL_SEASONS.is_match(&name).unwrap_or(false) {
        return false;
    }
    if let Some(span) = combined_range(title) {
        return mapped_span(span, &release_pairs(&rows)).len() == rows.len();
    }
    // A season label gives no end point in alternate numbering. The requested
    // canonical scope can cover only part of the named release season.
    let alternate = has_alternate(&rows);
    let wanted: BTreeSet<i64> = rows.iter().filter_map(|e| e.get("season").and_then(Value::as_i64)).collect();
    if EPISODE_MARK.is_match(&name).unwrap_or(false) {
        return false;
    }
    let mut found = BTreeSet::new();
    for caps in SEASON_LABEL.captures_iter(&name).flatten() {
        let first: i64 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let last: i64 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(first);
        if last < first || last - first > 100 {
            return false;
        }
        for n in count_range(first, last) {
            // Overlapping season labels are an ambiguous range.
            if !found.insert(n) {
                return false;
            }
        }
    }
    if !found.is_empty() {
        return !alternate && found == wanted;
    }
    if unit.get("_anime").and_then(Value::as_bool) != Some(true)
        || rows.iter().any(|e| {
            e.get("absolute").and_then(Value::as_i64).is_none()
                || e.get("absoluteVerified") != Some(&Value::Bool(true))
        })
    {
        return false;
    }
    let absolute: BTreeSet<i64> = rows.iter().filter_map(|e| e.get("absolute").and_then(Value::as_i64)).collect();
    let matches: Vec<(i64, i64)> = ABS_RANGE
        .captures_iter(&name)
        .flatten()
        .filter_map(|c| Some((c.get(1)?.as_str().parse().ok()?, c.get(2)?.as_str().parse().ok()?)))
        .collect();
    matches.len() == 1
        && (matches[0].0..=matches[0].1).collect::<BTreeSet<i64>>() == absolute
}

/// Stable pack slot key: one library season uses the episode number; packs
/// spanning seasons use the full (season, episode) pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    Episode(i64),
    Pair(i64, i64),
}

/// Reconcile delivered files. `stem` extracts the filename without extension,
/// matching Python's `file.stem`.
pub fn reconcile<T>(
    files: &[T],
    unit: &Value,
    stem: impl Fn(&T) -> &str,
) -> Result<BTreeMap<Slot, T>, String>
where
    T: Copy,
{
    let rows = episodes(unit)?;
    let expected: BTreeSet<(i64, i64)> = rows
        .iter()
        .filter_map(|e| Some((e.get("season")?.as_i64()?, e.get("episode")?.as_i64()?)))
        .collect();
    let multiple_seasons = rows
        .iter()
        .filter_map(|e| e.get("season").and_then(Value::as_i64))
        .collect::<BTreeSet<_>>()
        .len()
        > 1;
    let by_pair = release_pairs(&rows);
    let mut result: BTreeMap<Slot, T> = BTreeMap::new();
    for file in files {
        let name = stem(file);
        let combined_span = combined(name);
        let matching: Vec<usize> = if let Some(span) = combined_span {
            let mapped = mapped_range(span, &by_pair);
            let first = mapped.first().and_then(|i| rows.get(*i));
            let bad = mapped.is_empty()
                || first
                    .map(|f| {
                        let fs = f.get("season").and_then(Value::as_i64).unwrap_or(0);
                        let fe = f.get("episode").and_then(Value::as_i64).unwrap_or(0);
                        mapped.iter().enumerate().any(|(i, idx)| {
                            let row = &rows[*idx];
                            row.get("season").and_then(Value::as_i64) != Some(fs)
                                || row.get("episode").and_then(Value::as_i64)
                                    != Some(fe + i as i64)
                        })
                    })
                    .unwrap_or(true);
            if bad {
                return Err(
                    "A combined file must map to consecutive episodes in one library season, in order."
                        .to_string(),
                );
            }
            if mapped.len() == 0 {
                return Err(
                    "Every video must identify a verified episode or an exact requested range."
                        .to_string(),
                );
            }
            mapped
        } else {
            let info = evidence(name);
            if !info.pairs.is_empty() {
                if info.pairs.len() == 1 && !info.multi {
                    let pair = *info.pairs.iter().next().unwrap();
                    by_pair.get(&pair).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                let anime = unit.get("_anime").and_then(Value::as_bool).unwrap_or(false);
                rows.iter()
                    .enumerate()
                    .filter(|(_, row)| matches(name, row, anime, false, Some(&info), false, None))
                    .map(|(i, _)| i)
                    .collect()
            }
        };
        if combined_span.is_none() && matching.len() != 1 {
            return Err(
                "Every video must identify a verified episode or an exact requested range."
                    .to_string(),
            );
        }
        for index in matching {
            let row = &rows[index];
            let season = row
                .get("season")
                .and_then(Value::as_i64)
                .ok_or("Invalid episode manifest.")?;
            let episode = row
                .get("episode")
                .and_then(Value::as_i64)
                .ok_or("Invalid episode manifest.")?;
            let slot = if multiple_seasons {
                Slot::Pair(season, episode)
            } else {
                Slot::Episode(episode)
            };
            if result.insert(slot, *file).is_some() {
                return Err("The pack contains overlapping episodes.".to_string());
            }
        }
    }
    if result.len() != expected.len() {
        return Err("The pack is missing requested episodes.".to_string());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> Value {
        json!({"_pack": [
            {"season": 1, "episode": 1}, {"season": 1, "episode": 2}, {"season": 1, "episode": 3}
        ]})
    }

    #[test]
    fn manifest_validation_and_slot_keys() {
        let rows = episodes(&unit()).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(slot_key(&rows[0], &unit()).unwrap(), json!(1));
        let multi = json!({"_pack": [{"season": 1, "episode": 1}, {"season": 2, "episode": 1}]});
        assert_eq!(slot_key(&episodes(&multi).unwrap()[1], &multi).unwrap(), json!([2, 1]));
        assert!(episodes(&json!({"_pack": [{"season": 1, "episode": 1}]})).is_err());
        assert!(episodes(&json!({"_pack": [{"season": 1, "episode": 1}, {"season": 1, "episode": 1}]})).is_err());
        assert!(episodes(&json!({"_pack": [{"season": 1, "episode": 1}, {"season": 1, "episode": 2, "absolute": 1}, {"season": 1, "episode": 3, "absolute": 1}]})).is_err());
    }

    #[test]
    fn search_range_and_identity() {
        let u = json!({"_pack": [
            {"season": 1, "episode": 1, "scene": {"season": 1, "episode": 5}},
            {"season": 1, "episode": 2, "scene": {"season": 1, "episode": 6}}
        ]});
        assert_eq!(search_range(&u), " S01E05-E06");
        assert!(pack_identity("Show S01E05-E06 1080p", &u));
        assert!(!pack_identity("Show S01E05-E07 1080p", &u));
        assert!(!pack_identity("Show All Seasons", &u));
        let plain = unit();
        assert!(pack_identity("Show S01 1080p", &plain));
        assert!(pack_identity("Show S01E01-E03 1080p", &plain));
        assert!(!pack_identity("Show S01E01 1080p", &plain));
        let anime = json!({"_anime": true, "season": 1, "_pack": [
            {"episode": 1, "absolute": 1, "absoluteVerified": true},
            {"episode": 2, "absolute": 2, "absoluteVerified": true}
        ]});
        assert!(pack_identity("Show 01-02 1080p", &anime));
    }

    #[test]
    fn reconcile_maps_exact_ranges() {
        let unit = unit();
        let files = ["S01E01-E03", "Extra"];
        let err = reconcile(&files, &unit, |s| s).unwrap_err();
        assert!(err.contains("Every video"));
        let just_range = ["S01E01-E03"];
        let done = reconcile(&just_range, &unit, |s| s).unwrap();
        assert_eq!(done.len(), 3);
        assert_eq!(done[&Slot::Episode(2)], "S01E01-E03");
        let overlap = ["S01E01-E03", "S01E02"];
        assert!(reconcile(&overlap, &unit, |s| s).is_err());
        let missing = ["S01E01-E02"];
        assert!(reconcile(&missing, &unit, |s| s).unwrap_err().contains("missing"));
    }

    #[test]
    fn multi_season_ranges_match_only_when_the_manifest_is_covered() {
        let mut rows = Vec::new();
        for season in 1..=3 {
            for episode in 1..=10 {
                rows.push(json!({"season": season, "episode": episode}));
            }
        }
        let multi = json!({"season": 1, "_pack": rows});
        assert!(pack_identity("Show.S01-S03.1080p", &multi));
        assert!(pack_identity("Show.S01E01-S03E10.1080p", &multi));
        assert!(!pack_identity("Show.S01.1080p", &multi));
        assert!(!pack_identity("Show.S01-S02.1080p", &multi));
        assert!(!pack_identity("Show.S01E01-S03E09.1080p", &multi));
        assert!(!pack_identity("Show.S01E01-S04E10.1080p", &multi));
        assert!(!pack_identity("Show.S01-S03.S02-S04.1080p", &multi));
        assert!(!pack_identity("Show.Complete.Series.1080p", &multi));
        let single = unit();
        assert!(pack_identity("Show.S01.1080p", &single));
        assert!(pack_identity("Show.S01E01-E03.1080p", &single));
        assert!(!pack_identity("Show.S01-S02.1080p", &single));
        assert!(!pack_identity("Show.S01E01-S02E03.1080p", &single));
        assert!(!pack_identity("Show.1x01-2x03.1080p", &single));
    }
}
