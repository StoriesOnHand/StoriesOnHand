//! Episode evidence shared by release selection and downloaded-file validation.
//! Mirrors Python `episode_identity.py` using fancy-regex for lookaround parity.
use std::collections::BTreeSet;
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::Value;

static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<![a-z0-9])(?:s(\d{1,3})[ ._-]*e(\d{1,4})|(\d{1,3})x(\d{2,4}))(?!\d)").unwrap()
});
static MULTI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:s\d{1,3}[ ._-]*e\d{1,4}|\d{1,3}x\d{2,4})(?:[ ._-]*e\d+|[ ._-]*x(?!26[45]\b)\d+|[ ._]*-[ ._]*(?:e|x)?\d{1,4}(?![\dp]))").unwrap()
});
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)((?:19|20)\d{2})[ ._-](\d{2})[ ._-](\d{2})(?!\d)").unwrap());
static ABSOLUTE_MULTI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*|^)\d{1,4}(?:v\d)?[ ._]*(?:[-~+&,]|to\b|[ ._]+ep?)[ ._]*(?:(?:ep|e)[ ._-]*)?\d{1,4}(?![\dp])").unwrap()
});
static RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?<![a-z0-9])(?:s(?P<season>\d{1,3})e(?P<first>\d{1,4})",
        r"(?:-(?:s(?P<end_season>\d{1,3})e|e)?(?P<last>\d{1,4})|(?P<listed>(?:e\d{1,4})+))",
        r"|(?P<x_season>\d{1,3})x(?P<x_first>\d{2,4})-(?P<x_end_season>\d{1,3})x(?P<x_last>\d{2,4}))(?![a-z0-9])"
    ))
    .unwrap()
});
static TAIL_RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:[ ._]*[-~+&,][ ._]*(?:e|x)?\d+(?![\dp])|[ ._]*[ex]\d+)").unwrap()
});
static REMAINDER_SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?<![a-z0-9])(?:s|seasons?[ ._-]+)\d{1,3}(?![a-z0-9])").unwrap()
});
static ABS_TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[.]\d|[ ._-]*(?:0[ .]|ch\b|channels?\b|bits?\b|hz\b|kbps\b)").unwrap());
static ABS_FULL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,4}(?:v\d)?").unwrap());
static ABS_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*)(\d{1,4})(?:v\d)?(?=$|[ ._\[\]()\-])").unwrap()
});
static DIGITS_HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+").unwrap());
static COMBINED_ADD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:s\d{1,3}e\d{1,4}|\d{1,3}x\d{2,4})[ ._]*[+&,~][ ._]*(?:e|x)?\d+").unwrap()
});

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Evidence {
    pub pairs: BTreeSet<(i64, i64)>,
    pub dates: BTreeSet<String>,
    pub absolute: BTreeSet<i64>,
    pub multi: bool,
}

impl Evidence {
    pub fn any(&self) -> bool {
        !self.pairs.is_empty() || !self.dates.is_empty() || !self.absolute.is_empty() || self.multi
    }
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn valid_date(y: i64, m: i64, d: i64) -> bool {
    if !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    d <= days
}

/// Return the exact range only when the rest of the name adds no episode evidence.
/// Single-season ranges only; a range spanning seasons is returned by
/// [`combined_range`].
pub fn combined(name: &str) -> Option<(i64, i64, i64)> {
    let (season, first, end_season, last) = combined_range(name)?;
    if end_season != season {
        return None;
    }
    Some((season, first, last))
}

/// Exact release range, including a bounded multi-season range such as
/// `S01E01-S03E10`. Returns `(start_season, start_episode, end_season, end_episode)`.
pub fn combined_range(name: &str) -> Option<(i64, i64, i64, i64)> {
    let found: Vec<_> = RANGE.captures_iter(name).flatten().take(2).collect();
    if found.len() != 1 {
        return None;
    }
    let caps = &found[0];
    let mm = caps.get(0)?;
    let group = |n: &str| caps.name(n).map(|x| x.as_str().to_string());
    let (season, first, end_season, last);
    if group("x_season").is_some() {
        season = group("x_season")?.parse::<i64>().ok()?;
        first = group("x_first")?.parse::<i64>().ok()?;
        end_season = group("x_end_season")?.parse::<i64>().ok()?;
        last = group("x_last")?.parse::<i64>().ok()?;
    } else {
        season = group("season")?.parse::<i64>().ok()?;
        first = group("first")?.parse::<i64>().ok()?;
        end_season = match group("end_season") {
            Some(value) => value.parse::<i64>().ok()?,
            None => season,
        };
        if let Some(value) = group("last") {
            last = value.parse::<i64>().ok()?;
        } else {
            let listed_text = group("listed")?;
            let mut listed = Vec::new();
            for n in listed_text.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()) {
                listed.push(n.parse::<i64>().ok()?);
            }
            if listed.len() > 299
                || listed
                    .iter()
                    .enumerate()
                    .any(|(i, number)| *number != first + (i as i64 + 1))
            {
                return None;
            }
            last = *listed.last()?;
        }
    }
    if end_season < season {
        return None;
    }
    if end_season == season {
        if !(0 < first && first < last && last <= 10000 && last <= first + 299) {
            return None;
        }
    } else if !(0 < first && 0 < last && end_season - season <= 100 && first <= 10000 && last <= 10000) {
        return None;
    }
    let tail = &name[mm.end()..];
    if TAIL_RANGE.is_match(tail).unwrap_or(false) {
        return None;
    }
    let remainder = format!("{} {}", &name[..mm.start()], tail);
    if REMAINDER_SEASON.is_match(&remainder).unwrap_or(false) {
        return None;
    }
    let other = evidence(&remainder);
    if other.any() {
        return None;
    }
    Some((season, first, end_season, last))
}

pub fn episode_count(unit: &Value) -> i64 {
    if let Some(pack) = unit.get("_pack").and_then(Value::as_array) {
        if !pack.is_empty() {
            return pack.len() as i64;
        }
    }
    let first = unit.get("episode").and_then(Value::as_i64);
    let last = unit.get("episodeEnd").and_then(Value::as_i64);
    if let (Some(a), Some(b)) = (first, last) {
        if 0 < a && a < b && b <= a + 299 {
            return b - a + 1;
        }
    }
    1
}

/// Keep punctuation: AAC 2.0 and a CRC must never become episode numbers.
pub fn evidence(name: &str) -> Evidence {
    let text = name;
    let mut pairs = BTreeSet::new();
    for caps in PAIR.captures_iter(text).flatten() {
        let get = |i: usize| caps.get(i).and_then(|m| m.as_str().parse::<i64>().ok());
        let season = get(1).or_else(|| get(3));
        let episode = get(2).or_else(|| get(4));
        if let (Some(s), Some(e)) = (season, episode) {
            pairs.insert((s, e));
        }
    }
    let mut dates = BTreeSet::new();
    for caps in DATE.captures_iter(text).flatten() {
        let y = caps.get(1).and_then(|m| m.as_str().parse::<i64>().ok());
        let mo = caps.get(2).and_then(|m| m.as_str().parse::<i64>().ok());
        let d = caps.get(3).and_then(|m| m.as_str().parse::<i64>().ok());
        if let (Some(y), Some(mo), Some(d)) = (y, mo, d) {
            if valid_date(y, mo, d) {
                dates.insert(format!("{y:04}-{mo:02}-{d:02}"));
            }
        }
    }
    let mut absolute = BTreeSet::new();
    for caps in ABS_LABEL.captures_iter(text).flatten() {
        let Some(m) = caps.get(0) else { continue };
        let tail = &text[m.end()..];
        if ABS_TAIL.is_match(tail).unwrap_or(false) {
            continue;
        }
        if let Some(n) = caps.get(1).and_then(|x| x.as_str().parse::<i64>().ok()) {
            if n > 0 {
                absolute.insert(n);
            }
        }
    }
    if ABS_FULL.is_match(text).unwrap_or(false) {
        if let Some(m) = DIGITS_HEAD.find(text).ok().flatten() {
            if let Ok(n) = m.as_str().parse::<i64>() {
                absolute.insert(n);
            }
        }
    }
    let multi = MULTI.is_match(text).unwrap_or(false)
        || ABSOLUTE_MULTI.is_match(text).unwrap_or(false)
        || COMBINED_ADD.is_match(text).unwrap_or(false);
    Evidence { pairs, dates, absolute, multi }
}

pub fn unit_pair(unit: &Value) -> Option<(i64, i64)> {
    Some((unit.get("season")?.as_i64()?, unit.get("episode")?.as_i64()?))
}

/// Explicit contradictions win; opaque client filenames carry no new proof.
#[allow(clippy::too_many_arguments)]
pub fn matches(
    name: &str,
    unit: &Value,
    anime: bool,
    allow_opaque: bool,
    given: Option<&Evidence>,
    canonical: bool,
    verified_pack_span: Option<(i64, i64, i64)>,
) -> bool {
    let info_owned = if given.is_none() { Some(evidence(name)) } else { None };
    let info = given.unwrap_or_else(|| info_owned.as_ref().unwrap());
    let pair = (unit.get("season").and_then(Value::as_i64), unit.get("episode").and_then(Value::as_i64));
    let mut expected: Option<(i64, i64)> = match pair {
        (Some(s), Some(e)) => Some((s, e)),
        _ => None,
    };
    let mut expected_set: BTreeSet<(i64, i64)> = expected.into_iter().collect();
    let scene = unit.get("scene");
    let alternate = !canonical && unit.get("_numberingScheme").and_then(Value::as_str) == Some("alternate");
    let scene_pair = scene.and_then(|s| {
        Some((s.get("season")?.as_i64()?, s.get("episode")?.as_i64()?))
    });
    if alternate {
        expected_set = scene_pair.into_iter().collect();
    } else if !canonical && scene_pair.is_some() {
        expected_set = scene_pair.into_iter().collect();
    }
    expected = None;
    let _ = expected;
    if unit.get("episodeEnd").map(|v| !v.is_null()).unwrap_or(false) {
        if let Some(span) = verified_pack_span {
            return combined(name) == Some(span);
        }
        let episode_end = unit.get("episodeEnd").and_then(Value::as_i64);
        let has_scene = scene.map(|v| !v.is_null()).unwrap_or(false);
        return !has_scene
            && unit.get("_numberingScheme").and_then(Value::as_str) != Some("alternate")
            && matches!((pair.0, pair.1, episode_end), (Some(a), Some(b), Some(c)) if combined(name) == Some((a, b, c)));
    }
    if info.multi {
        return false;
    }
    if !info.pairs.is_empty() {
        return info.pairs.len() == 1 && info.pairs.is_subset(&expected_set);
    }
    if !info.dates.is_empty() {
        let air = unit.get("airDate").and_then(Value::as_str).map(|s| s.to_string());
        return unit.get("dateUnique") == Some(&Value::Bool(true))
            && air.is_some_and(|a| info.dates.len() == 1 && info.dates.contains(&a));
    }
    if !info.absolute.is_empty() {
        return anime
            && unit.get("absoluteVerified") == Some(&Value::Bool(true))
            && unit.get("absolute").and_then(Value::as_i64).is_some_and(|n| {
                info.absolute.len() == 1 && info.absolute.contains(&n)
            });
    }
    allow_opaque && !expected_set.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn combined_ranges_are_conservative() {
        assert_eq!(combined("Show.S01E01-E03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.S01E01E02E03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.S01E01.E02.1080p"), None);
        assert_eq!(combined("Show.S01E01-E03.E04.1080p"), None);
        assert_eq!(combined("Show.S01E03-E01.1080p"), None);
        assert_eq!(combined("Show.1x01-1x02.1080p"), Some((1, 1, 2)));
        assert_eq!(combined("Show.1x01-2x02.1080p"), None);
        assert_eq!(combined("Show.S01E01-E03.Season.2.1080p"), None);
    }

    #[test]
    fn evidence_keeps_punctuation_and_explicit_labels() {
        let e = evidence("Show.S02E05.1080p.AAC.2.0");
        assert_eq!(e.pairs, BTreeSet::from([(2, 5)]));
        assert!(e.absolute.is_empty());
        let e = evidence("Show - 002 [ABCD1234]");
        assert_eq!(e.absolute, BTreeSet::from([2]));
        let e = evidence("Show.S01E01E02");
        assert!(e.multi);
        let e = evidence("Show.2024-02-30");
        assert!(e.dates.is_empty());
        let e = evidence("Show.2024-02-29");
        assert!(e.dates.contains("2024-02-29"));
    }

    #[test]
    fn matches_checks_scene_and_ranges() {
        let unit = json!({"season": 1, "episode": 5, "scene": {"season": 1, "episode": 105}});
        assert!(matches("Show.S01E105.1080p", &unit, false, false, None, false, None));
        assert!(!matches("Show.S01E05.1080p", &unit, false, false, None, false, None));
        // Canonical numbering ignores the scene mapping when canonical=true.
        assert!(matches("Show.S01E05.1080p", &unit, false, false, None, true, None));
        let pack = json!({"season": 1, "episode": 1, "episodeEnd": 3});
        assert!(matches("Show.S01E01-E03.1080p", &pack, false, false, None, false, None));
        assert!(!matches("Show.S01E01-E02.1080p", &pack, false, false, None, false, None));
        let date_unit = json!({"season": 1, "episode": 1, "dateUnique": true, "airDate": "2024-02-29"});
        assert!(matches("Show.2024-02-29.1080p", &date_unit, false, false, None, false, None));
    }

    #[test]
    fn episode_counts_follow_pack_manifest() {
        assert_eq!(episode_count(&json!({"_pack": [{"episode": 1}, {"episode": 2}]})), 2);
        assert_eq!(episode_count(&json!({"episode": 4, "episodeEnd": 6})), 3);
        assert_eq!(episode_count(&json!({"episode": 4})), 1);
    }
}
