//! Release identity helpers: text normalisation, episode evidence/ranges,
//! season packs and movie edition markers. Mirrors Python
//! `acquisition.normalize`, `episode_identity.py`, `season_packs.py` and
//! `video_editions.py` without network or database access.

use fancy_regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// Python `acquisition.normalize`: NFKD, ASCII-only, case-fold, keep [a-z0-9] runs.
pub fn normalize(value: &str) -> String {
    let folded: String = value
        .nfkd()
        .filter(|c| c.is_ascii())
        .collect::<String>()
        .to_lowercase()
        .replace(['\'', '`'], "");
    let re = re(r"[a-z0-9]+");
    re.find_iter(&folded)
        .filter_map(Result::ok)
        .map(|m| &folded[m.start()..m.end()])
        .collect::<Vec<_>>()
        .join(" ")
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid static regex")
}

fn m_is(rx: &Regex, text: &str) -> bool {
    rx.is_match(text).unwrap_or(false)
}

fn capture_groups<'a>(rx: &Regex, text: &'a str) -> Vec<fancy_regex::Captures<'a>> {
    rx.captures_iter(text).filter_map(Result::ok).collect()
}

fn ci_re(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("valid static regex")
}

/// Python `episode_identity.evidence(name)` summary.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EpisodeEvidence {
    pub pairs: Vec<(i64, i64)>,
    pub dates: Vec<String>,
    pub absolute: Vec<i64>,
    pub multi: bool,
}

fn pair_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        ci_re(r"(?<![a-z0-9])(?:s(\d{1,3})[ ._-]*e(\d{1,4})|(\d{1,3})x(\d{2,4}))(?!\d)")
    })
}

fn multi_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        ci_re(r"(?:s\d{1,3}[ ._-]*e\d{1,4}|\d{1,3}x\d{2,4})(?:[ ._-]*e\d+|[ ._-]*x(?!26[45]\b)\d+|[ ._]*-[ ._]*(?:e|x)?\d{1,4}(?![\dp]))")
    })
}

fn date_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re(r"(?<!\d)((?:19|20)\d{2})[ ._-](\d{2})[ ._-](\d{2})(?!\d)"))
}

fn absolute_multi_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(||        ci_re(r"(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s+)\d{1,4}(?:v\d)?[ ._]*(?:[-~+&,]|to\b|[ ._]+ep?)[ ._]*(?:(?:ep|e)[ ._-]*)?\d{1,4}(?![\dp])"))
}

fn plus_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci_re(r"(?:s\d{1,3}e\d{1,4}|\d{1,3}x\d{2,4})[ ._]*[+&,~][ ._]*(?:e|x)?\d+"))
}

fn abs_label_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci_re(r"(?:\b(?:ep(?:isode)?|e)[ ._-]*|\s+-\s*)(\d{1,4})(?:v\d)?(?=$|[ ._\[\]()\-])"))
}

fn abs_tail_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci_re(r"[.]\d|[ ._-]*(?:0[ .]|ch\b|channels?\b|bits?\b|hz\b|kbps\b)"))
}

fn pure_number_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re(r"(?i)^\d{1,4}(?:v\d)?$"))
}

fn digits_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re(r"\d+"))
}

/// Validated Gregorian date as ISO string, matching Python `date(...).isoformat()`.
fn valid_date(y: i64, m: i64, d: i64) -> Option<String> {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if d as usize > days[(m - 1) as usize] {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

pub fn evidence(name: &str) -> EpisodeEvidence {
    let text = name.to_string();
    let mut pairs: Vec<(i64, i64)> = Vec::new();
    for m in capture_groups(pair_re(), &text) {
        let a = m.get(1).or_else(|| m.get(3)).and_then(|g| text[g.start()..g.end()].parse().ok());
        let b = m.get(2).or_else(|| m.get(4)).and_then(|g| text[g.start()..g.end()].parse().ok());
        if let (Some(a), Some(b)) = (a, b) {
            let pair = (a, b);
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    let mut dates: Vec<String> = Vec::new();
    for m in capture_groups(date_re(), &text) {
        let grp = |i: usize| m.get(i).map(|g| text[g.start()..g.end()].to_string()).unwrap_or_default();
        let y = grp(1).parse().unwrap_or(0);
        let mo = grp(2).parse().unwrap_or(0);
        let d = grp(3).parse().unwrap_or(0);
        if let Some(iso) = valid_date(y, mo, d) {
            if !dates.contains(&iso) {
                dates.push(iso);
            }
        }
    }
    let mut absolute: Vec<i64> = Vec::new();
    for m in capture_groups(abs_label_re(), &text) {
        let whole = m.get(0).unwrap();
        let tail = &text[whole.end()..];
        if m_is(abs_tail_re(), tail) {
            continue;
        }
        let number: i64 = m
            .get(1)
            .and_then(|g| text[g.start()..g.end()].parse().ok())
            .unwrap_or(0);
        if number > 0 && !absolute.contains(&number) {
            absolute.push(number);
        }
    }
    if m_is(pure_number_re(), &text) {
        if let Some(first) = digits_re().find(&text).ok().flatten() {
            if let Ok(n) = text[first.start()..first.end()].parse::<i64>() {
                if !absolute.contains(&n) {
                    absolute.push(n);
                }
            }
        }
    }
    let multi = m_is(multi_re(), &text) || m_is(absolute_multi_re(), &text) || m_is(plus_re(), &text);
    EpisodeEvidence { pairs, dates, absolute, multi }
}

fn range_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        ci_re(r"(?<![a-z0-9])(?:s(?P<season>\d{1,3})e(?P<first>\d{1,4})(?:-(?:s(?P<end_season>\d{1,3})e|e)?(?P<last>\d{1,4})|(?P<listed>(?:e\d{1,4})+))|(?P<x_season>\d{1,3})x(?P<x_first>\d{2,4})-(?P<x_end_season>\d{1,3})x(?P<x_last>\d{2,4}))(?![a-z0-9])")
    })
}

fn tail_ext_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci_re(r"^[ ._]*[-~+&,][ ._]*(?:e|x)?\d+(?![\dp])"))
}

fn remainder_season_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| ci_re(r"(?<![a-z0-9])(?:s|seasons?[ ._-]+)\d{1,3}(?![a-z0-9])"))
}

/// Python `episode_identity.combined(name)`. Single-season ranges only; a
/// range spanning seasons is returned by [`combined_range`].
pub fn combined(name: &str) -> Option<(i64, i64, i64)> {
    let (season, first, end_season, last) = combined_range(name)?;
    if end_season != season {
        return None;
    }
    Some((season, first, last))
}

/// Exact release range from a name, including a bounded range whose end
/// season differs from its start season (`S01E01-S03E10`). Returns
/// `(start_season, start_episode, end_season, end_episode)`.
pub fn combined_range(name: &str) -> Option<(i64, i64, i64, i64)> {
    let found = capture_groups(range_re(), name);
    if found.len() != 1 {
        return None;
    }
    let m = &found[0];
    let (season, first, end_season, last) = if let Some(xs) = m.name("x_season") {
        let season: i64 = name[xs.start()..xs.end()].parse().ok()?;
        let xf = m.name("x_first")?;
        let first: i64 = name[xf.start()..xf.end()].parse().ok()?;
        let xe = m.name("x_end_season")?;
        let end_season: i64 = name[xe.start()..xe.end()].parse().ok()?;
        let xl = m.name("x_last")?;
        let last: i64 = name[xl.start()..xl.end()].parse().ok()?;
        (season, first, end_season, last)
    } else {
        let sg = m.name("season")?;
        let season: i64 = name[sg.start()..sg.end()].parse().ok()?;
        let fg = m.name("first")?;
        let first: i64 = name[fg.start()..fg.end()].parse().ok()?;
        let end_season: i64 = match m.name("end_season") {
            Some(es) => name[es.start()..es.end()].parse().ok()?,
            None => season,
        };
        let last: i64 = if let Some(last) = m.name("last") {
            name[last.start()..last.end()].parse().ok()?
        } else {
            let lg = m.name("listed")?;
            let listed_text = &name[lg.start()..lg.end()];
            let listed: Vec<i64> = digits_re()
                .find_iter(listed_text)
                .filter_map(Result::ok)
                .filter_map(|d| listed_text[d.start()..d.end()].parse().ok())
                .collect();
            if listed.len() > 299
                || listed
                    .iter()
                    .enumerate()
                    .any(|(i, n)| *n != first + i as i64 + 1)
            {
                return None;
            }
            *listed.last()?
        };
        (season, first, end_season, last)
    };
    if end_season < season {
        return None;
    }
    if end_season == season {
        if !(first > 0 && first < last && last <= (first + 299).min(10000)) {
            return None;
        }
    } else if !(first > 0
        && last > 0
        && end_season - season <= 100
        && first <= 10000
        && last <= 10000)
    {
        // A multi-season range is bounded by the season span and the
        // manifest itself (at most 300 verified rows).
        return None;
    }
    let whole = m.get(0).unwrap();
    let tail = &name[whole.end()..];
    if m_is(tail_ext_re(), tail) {
        return None;
    }
    let remainder = format!("{} {}", &name[..whole.start()], tail);
    if m_is(remainder_season_re(), &remainder) {
        return None;
    }
    let other = evidence(&remainder);
    if !(other.pairs.is_empty()
        && other.dates.is_empty()
        && other.absolute.is_empty()
        && !other.multi)
    {
        return None;
    }
    Some((season, first, end_season, last))
}

fn int_of(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

fn bool_of(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}

/// Python `episode_identity.episode_count(unit)`.
pub fn episode_count(unit: &Value) -> i64 {
    if let Some(Value::Array(pack)) = unit.get("_pack") {
        if !pack.is_empty() {
            return pack.len() as i64;
        }
    }
    let first = int_of(unit.get("episode"));
    let last = int_of(unit.get("episodeEnd"));
    if let (Some(first), Some(last)) = (first, last) {
        if first > 0 && first > first - 1 && first < last && last <= first + 299 {
            return last - first + 1;
        }
    }
    1
}

/// Python `episode_identity.matches(name, unit, ...)`.
pub fn episode_matches(
    name: &str,
    unit: &Value,
    anime: bool,
    allow_opaque: bool,
    canonical: bool,
    verified_pack_span: Option<(i64, i64, i64)>,
) -> bool {
    let info = evidence(name);
    let pair = (
        int_of(unit.get("season")).unwrap_or(0),
        int_of(unit.get("episode")).unwrap_or(0),
    );
    let scene = unit.get("scene");
    let mut expected: Vec<(i64, i64)> = vec![pair];
    let scheme = unit.get("_numberingScheme").and_then(Value::as_str);
    if !canonical && scheme == Some("alternate") {
        expected = match scene {
            Some(s) if s.is_object() => {
                match (int_of(s.get("season")), int_of(s.get("episode"))) {
                    (Some(a), Some(b)) => vec![(a, b)],
                    _ => vec![],
                }
            }
            _ => vec![],
        };
    } else if !canonical {
        if let Some(s) = scene.filter(|s| s.is_object()) {
            if let (Some(a), Some(b)) = (int_of(s.get("season")), int_of(s.get("episode"))) {
                expected = vec![(a, b)];
            }
        }
    }
    if unit.get("episodeEnd").map(|v| !v.is_null()).unwrap_or(false) {
        if let Some(span) = verified_pack_span {
            return combined(name) == Some(span);
        }
        let end = int_of(unit.get("episodeEnd")).unwrap_or(0);
        return !scene.map(|s| !s.is_null()).unwrap_or(false)
            && scheme != Some("alternate")
            && combined(name) == Some((pair.0, pair.1, end));
    }
    if info.multi {
        return false;
    }
    let date_unique = bool_of(unit.get("dateUnique"));
    let air = unit.get("airDate").and_then(Value::as_str);
    // Daily series use air date as the identity. A release that includes the
    // date must match it, even when the embedded SxxExx uses alternate
    // numbering (and must be rejected when the date is wrong).
    if date_unique && air.is_some() && !info.dates.is_empty() {
        return info.dates.len() == 1 && air == Some(info.dates[0].as_str());
    }
    if !info.pairs.is_empty() {
        return info.pairs.len() == 1 && info.pairs.iter().all(|p| expected.contains(p));
    }
    if !info.dates.is_empty() {
        return date_unique
            && air.is_some()
            && info.dates.len() == 1
            && air.map(|a| info.dates[0] == a).unwrap_or(false);
    }
    if !info.absolute.is_empty() {
        // Anime absolute numbering is valid from season one (episode number is
        // absolute) or whenever the unit carries an absolute mapping. Reviewed
        // mappings mark absoluteVerified, but absence of that marker must not
        // disable ordinary absolute-numbered anime releases.
        let abs = int_of(unit.get("absolute"))
            .or_else(|| (pair.0 == 1 && pair.1 > 0).then_some(pair.1));
        return anime
            && abs.is_some()
            && info.absolute.len() == 1
            && abs.map(|a| info.absolute[0] == a).unwrap_or(false);
    }
    allow_opaque && !expected.is_empty()
}

fn editions_patterns() -> Vec<(&'static str, Regex)> {
    vec![
        ("theatrical", re(r"\btheatrical(?: cut| edition)?\b")),
        ("extended", re(r"\bextended(?: cut| edition)?\b")),
        ("directors", re(r"\bdirector(?: s|s)? cut\b")),
        ("unrated", re(r"\bunrated\b")),
        ("uncut", re(r"\buncut\b")),
        ("imax", re(r"\bimax\b")),
        ("ultimate", re(r"\bultimate(?: cut| edition)?\b")),
        ("final", re(r"\bfinal cut\b")),
        ("redux", re(r"\bredux\b")),
        ("encore", re(r"\bencore\b")),
        ("special", re(r"\bspecial edition\b")),
    ]
}

pub fn edition_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "any" => "Any edition",
        "theatrical" => "Theatrical",
        "extended" => "Extended Edition",
        "directors" => "Director's Cut",
        "unrated" => "Unrated",
        "uncut" => "Uncut",
        "imax" => "IMAX",
        "ultimate" => "Ultimate Edition",
        "final" => "Final Cut",
        "redux" => "Redux",
        "encore" => "Encore",
        "special" => "Special Edition",
        _ => return None,
    })
}

/// Python `video_editions.info(...)`.
pub fn edition_info(name: &str, item: Option<&Value>, declared: Option<&str>) -> (Vec<String>, String) {
    let raw: String = name.chars().take(2000).collect();
    let mut text = normalize(&raw);
    let mut titles: Vec<String> = Vec::new();
    if let Some(item) = item {
        let mut candidates: Vec<String> = Vec::new();
        if let Some(t) = item.get("title").and_then(Value::as_str) {
            candidates.push(t.to_string());
        }
        if let Some(Value::Array(aliases)) = item.get("aliases") {
            for alias in aliases {
                if let Some(a) = alias.as_str() {
                    candidates.push(a.to_string());
                }
            }
        }
        let mut normalized: Vec<String> = candidates
            .iter()
            .map(|t| normalize(t))
            .filter(|t| !t.is_empty())
            .collect();
        normalized.sort_by_key(|t| std::cmp::Reverse(t.len()));
        normalized.dedup();
        titles = normalized;
    }
    for title in &titles {
        let pattern = format!(r"(?<!\w){}(?!\w)", regex::escape(title));
        if let Ok(rx) = Regex::new(&pattern) {
            let mut done = false;
            let replaced = rx.replacen(&text, 1, " ");
            if replaced != text {
                done = true;
            }
            if done {
                text = replaced.into_owned();
            }
        }
    }
    let marker_re = Regex::new(r"(?i)\{edition-([^{}\r\n]{1,100})\}").unwrap();
    let markers: Vec<String> = capture_groups(&marker_re, &raw)
        .iter()
        .map(|m| {
            m.get(1)
                .map(|g| raw[g.start()..g.end()].to_string())
                .unwrap_or_default()
        })
        .collect();
    let extra = match declared {
        Some(d) if d.chars().count() <= 160 => normalize(d),
        _ => String::new(),
    };
    let mut joined = vec![text.clone()];
    if !extra.is_empty() {
        joined.push(extra.clone());
    }
    for m in &markers {
        joined.push(normalize(m));
    }
    let combined_text = joined.join(" ");
    let mut cuts: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    for (key, rx) in editions_patterns() {
        if m_is(&rx, &combined_text) {
            cuts.push(key.to_string());
            labels.push(edition_label(key).unwrap_or("").to_string());
        }
    }
    for word in ["remastered", "restored", "criterion"] {
        let rx = Regex::new(&format!(r"\b{word}\b")).unwrap();
        if m_is(&rx, &combined_text) {
            let mut chars = word.chars();
            let title: String = match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            };
            labels.push(title);
        }
    }
    let mut display_parts: Vec<String> = Vec::new();
    for l in &labels {
        if !display_parts.contains(l) {
            display_parts.push(l.clone());
        }
    }
    for m in &markers {
        if !display_parts.contains(m) {
            display_parts.push(m.clone());
        }
    }
    if !extra.is_empty() {
        if let Some(d) = declared {
            if !display_parts.contains(&d.to_string()) {
                display_parts.push(d.to_string());
            }
        }
    }
    let display: String = display_parts.join(" ").chars().take(500).collect();
    (cuts, display)
}

/// Python `video_editions.wanted(item)` looking up `_requestOptions.edition`.
pub fn wanted_edition(item: &Value) -> String {
    item.get("_requestOptions")
        .and_then(|o| o.get("edition"))
        .and_then(Value::as_str)
        .unwrap_or("any")
        .to_string()
}

/// Python `video_editions.matches(name, item, declared=...)`.
pub fn edition_matches(name: &str, item: &Value, declared: Option<&str>) -> bool {
    let choice = wanted_edition(item);
    if choice == "any" {
        return true;
    }
    let (cuts, _) = edition_info(name, Some(item), declared);
    cuts.iter().any(|c| c == &choice)
        && !(cuts.iter().any(|c| c == "theatrical") && cuts.iter().any(|c| c != "theatrical"))
}

/// Python `video_editions.marker(item)`.
pub fn edition_marker(item: &Value) -> String {
    let choice = wanted_edition(item);
    match edition_label(&choice) {
        Some(label) if choice != "any" => format!(" {{edition-{label}}}"),
        _ => String::new(),
    }
}

fn int_of_row(row: &Value, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

/// Python `season_packs.episodes(unit)` validation, returning manifest rows
/// with defaults materialised. Err carries the Python ValueError message.
pub fn pack_episodes(unit: &Value) -> Result<Vec<Value>, String> {
    let rows = unit
        .get("_pack")
        .and_then(Value::as_array)
        .filter(|r| (2..=300).contains(&r.len()))
        .ok_or_else(|| "Use a bounded verified episode manifest.".to_string())?;
    let mut result: Vec<Value> = Vec::new();
    let mut seen: Vec<(i64, i64)> = Vec::new();
    let mut absolute: Vec<i64> = Vec::new();
    let unit_season = int_of(unit.get("season"));
    for row in rows {
        let obj = row
            .as_object()
            .ok_or_else(|| "Invalid episode manifest.".to_string())?;
        let season = obj
            .get("season")
            .and_then(Value::as_i64)
            .or(unit_season)
            .ok_or_else(|| "Invalid or duplicate episode identity.".to_string())?;
        let number = obj
            .get("episode")
            .and_then(Value::as_i64)
            .ok_or_else(|| "Invalid or duplicate episode identity.".to_string())?;
        if !(1..=1000).contains(&season)
            || !(1..=10000).contains(&number)
            || seen.contains(&(season, number))
        {
            return Err("Invalid or duplicate episode identity.".to_string());
        }
        seen.push((season, number));
        let mut copy = obj.clone();
        copy.insert("season".to_string(), Value::from(season));
        let row_value = Value::Object(copy);
        if let Some(abs) = row_value.get("absolute").filter(|v| !v.is_null()) {
            let value = abs
                .as_i64()
                .filter(|v| (1..=10000).contains(v) && !absolute.contains(v))
                .ok_or_else(|| "Invalid absolute episode mapping.".to_string())?;
            absolute.push(value);
        }
        result.push(row_value);
    }
    Ok(result)
}

/// Python `season_packs.slot_key(episode, unit)`.
pub fn pack_slot_key(episode: &Value, unit: &Value) -> Value {
    let rows = match pack_episodes(unit) {
        Ok(r) => r,
        Err(_) => return Value::Null,
    };
    let mut seasons: Vec<i64> = rows.iter().filter_map(|r| int_of_row(r, "season")).collect();
    seasons.sort_unstable();
    seasons.dedup();
    let number = episode.get("episode").cloned().unwrap_or(Value::Null);
    if seasons.len() > 1 {
        serde_json::json!([episode.get("season").cloned().unwrap_or(Value::Null), number])
    } else {
        number
    }
}

fn pair_of(row: &Value) -> Option<(i64, i64)> {
    if let Some(scene) = row.get("scene").filter(|s| s.is_object()) {
        return Some((int_of_row(scene, "season")?, int_of_row(scene, "episode")?));
    }
    if row.get("_numberingScheme").and_then(Value::as_str) == Some("alternate")
        || row.get("scene").map(|s| !s.is_null()).unwrap_or(false)
    {
        return None;
    }
    Some((int_of_row(row, "season")?, int_of_row(row, "episode")?))
}

/// Python `season_packs.release_pairs(rows)`.
pub fn pack_release_pairs(rows: &[Value]) -> Vec<((i64, i64), Vec<Value>)> {
    let mut out: Vec<((i64, i64), Vec<Value>)> = Vec::new();
    for row in rows {
        if let Some(pair) = pair_of(row) {
            match out.iter_mut().find(|(p, _)| *p == pair) {
                Some((_, list)) => list.push(row.clone()),
                None => out.push((pair, vec![row.clone()])),
            }
        }
    }
    out
}

/// Python `season_packs.mapped_range(span, pairs)`.
pub fn pack_mapped_range(
    span: (i64, i64, i64),
    pairs: &[((i64, i64), Vec<Value>)],
) -> Vec<Value> {
    let (season, first, last) = span;
    let mut rows = Vec::new();
    for episode in first..=last {
        let matches = pairs
            .iter()
            .find(|((s, e), _)| *s == season && *e == episode)
            .map(|(_, list)| list.as_slice())
            .unwrap_or(&[]);
        if matches.len() != 1 {
            return vec![];
        }
        rows.push(matches[0].clone());
    }
    rows
}

/// Map a release range onto manifest rows. A single-season range maps every
/// episode in order; a range spanning seasons must cover exactly the
/// manifest's season scope: every release pair maps one row, every season
/// from start to end is present, and the release endpoints equal the
/// manifest's first and last episode. Returns fewer rows than the manifest
/// (or none) when the range does not cover it.
pub fn pack_mapped_span(
    span: (i64, i64, i64, i64),
    pairs: &[((i64, i64), Vec<Value>)],
) -> Vec<Value> {
    let (season, first, end_season, last) = span;
    if end_season == season {
        return pack_mapped_range((season, first, last), pairs);
    }
    if end_season < season {
        return vec![];
    }
    let total: usize = pairs.iter().map(|(_, rows)| rows.len()).sum();
    if pairs.is_empty() || pairs.len() != total || pairs.iter().any(|(_, rows)| rows.len() != 1) {
        return vec![];
    }
    for number in season..=end_season {
        if !pairs.iter().any(|((s, _), _)| *s == number) {
            return vec![];
        }
    }
    for ((s, e), _) in pairs {
        if *s < season
            || *s > end_season
            || (*s == season && *e < first)
            || (*s == end_season && *e > last)
        {
            return vec![];
        }
    }
    let mut rows: Vec<((i64, i64), Value)> = pairs
        .iter()
        .map(|((s, e), list)| ((*s, *e), list[0].clone()))
        .collect();
    rows.sort_by_key(|(pair, _)| *pair);
    let min = rows.first().map(|(pair, _)| *pair).unwrap();
    let max = rows.last().map(|(pair, _)| *pair).unwrap();
    if min != (season, first) || max != (end_season, last) {
        return vec![];
    }
    rows.into_iter().map(|(_, row)| row).collect()
}

/// Python `season_packs.search_range(unit)`.
pub fn pack_search_range(unit: &Value) -> String {
    let rows = match pack_episodes(unit) {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    let special = rows.iter().any(|row| {
        row.get("scene").map(|s| !s.is_null()).unwrap_or(false)
            || row.get("_numberingScheme").and_then(Value::as_str) == Some("alternate")
    });
    if !special {
        return String::new();
    }
    let pairs = pack_release_pairs(&rows);
    if pairs.len() != rows.len() || pairs.is_empty() {
        return String::new();
    }
    let first = pairs.iter().map(|(p, _)| *p).min().unwrap();
    let last = pairs.iter().map(|(p, _)| *p).max().unwrap();
    if first.0 != last.0 || last.1 - first.1 + 1 != rows.len() as i64 {
        return String::new();
    }
    format!(" S{:02}E{:02}-E{:02}", first.0, first.1, last.1)
}

/// Python `season_packs.pack_identity(title, unit)`.
pub fn pack_identity(title: &str, unit: &Value) -> bool {
    let rows = match pack_episodes(unit) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let name = Regex::new(r"[._]+").unwrap().replace_all(&title.to_lowercase(), " ").into_owned();
    if m_is(&re(r"\b(?:all seasons|complete series)\b"), &name) {
        return false;
    }
    if let Some(span) = combined_range(title) {
        let pairs = pack_release_pairs(&rows);
        return pack_mapped_span(span, &pairs).len() == rows.len();
    }
    let alternate = rows.iter().any(|e| {
        e.get("scene").map(|s| !s.is_null()).unwrap_or(false)
            || e.get("_numberingScheme").and_then(Value::as_str) == Some("alternate")
    });
    let mut wanted: Vec<i64> = rows.iter().filter_map(|e| int_of_row(e, "season")).collect();
    wanted.sort_unstable();
    wanted.dedup();
    if m_is(&re(r"\bs\d{1,3}e\d|\b\d{1,3}x\d{2}"), &name) {
        return false;
    }
    let season_re = re(r"\b(?:s|seasons?\s+)(\d{1,3})(?:\s*[-~]\s*(?:s|season\s*)?(\d{1,3}))?(?!\d)");
    let mut found: Vec<i64> = Vec::new();
    for m in capture_groups(&season_re, &name) {
        let first: i64 = m
            .get(1)
            .and_then(|g| name[g.start()..g.end()].parse().ok())
            .unwrap_or(0);
        let last: i64 = m
            .get(2)
            .and_then(|g| name[g.start()..g.end()].parse().ok())
            .unwrap_or(first);
        if last < first || last - first > 100 {
            return false;
        }
        for v in first..=last {
            // Two labels naming the same season are an ambiguous range; a
            // manifest can only be covered by one unambiguous season scope.
            if found.contains(&v) {
                return false;
            }
            found.push(v);
        }
    }
    if !found.is_empty() {
        found.sort_unstable();
        return !alternate && found == wanted;
    }
    let anime = bool_of(unit.get("_anime"));
    if !anime
        || rows.iter().any(|e| {
            int_of_row(e, "absolute").is_none() || !bool_of(e.get("absoluteVerified"))
        })
    {
        return false;
    }
    let mut absolute: Vec<i64> = rows.iter().filter_map(|e| int_of_row(e, "absolute")).collect();
    absolute.sort_unstable();
    let range_re = re(r"(?<!\d)(?:e|ep)?(\d{1,4})\s*[-~]\s*(?:e|ep)?(\d{1,4})(?!\d)");
    let matches = capture_groups(&range_re, &name);
    if matches.len() != 1 {
        return false;
    }
    let a: i64 = matches[0]
        .get(1)
        .and_then(|g| name[g.start()..g.end()].parse().ok())
        .unwrap_or(0);
    let b: i64 = matches[0]
        .get(2)
        .and_then(|g| name[g.start()..g.end()].parse().ok())
        .unwrap_or(0);
    if b < a {
        return false;
    }
    let mut spanned: Vec<i64> = (a..=b).collect();
    spanned.sort_unstable();
    spanned == absolute
}

/// Slot key for a reconciled pack file: canonical episode number for a
/// single-season pack, or `(season, episode)` across seasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReconcileKey {
    Episode(i64),
    SeasonEpisode(i64, i64),
}

/// Python `season_packs.reconcile(files, unit)`. `files` are file stems
/// (names without extensions), like `Path.stem`. Returns slots mapped to the
/// supplied stem strings.
pub fn pack_reconcile(files: &[String], unit: &Value) -> Result<Vec<(ReconcileKey, String)>, String> {
    let rows = pack_episodes(unit)?;
    let multiple_seasons = {
        let mut seasons: Vec<i64> = rows.iter().filter_map(|r| int_of_row(r, "season")).collect();
        seasons.sort_unstable();
        seasons.dedup();
        seasons.len() > 1
    };
    let by_pair = pack_release_pairs(&rows);
    let anime = bool_of(unit.get("_anime"));
    let expected: Vec<(i64, i64)> = rows
        .iter()
        .filter_map(|r| Some((int_of_row(r, "season")?, int_of_row(r, "episode")?)))
        .collect();
    let mut result: Vec<(ReconcileKey, String)> = Vec::new();
    for stem in files {
        let matching: Vec<Value> = match combined(stem) {
            Some(span) => {
                let matching = pack_mapped_range(span, &by_pair);
                let first = matching.first().cloned();
                let ok = !matching.is_empty()
                    && first.as_ref().map(|f| {
                        let fs = int_of_row(f, "season").unwrap_or(0);
                        let fe = int_of_row(f, "episode").unwrap_or(0);
                        matching.iter().enumerate().all(|(i, row)| {
                            int_of_row(row, "season") == Some(fs)
                                && int_of_row(row, "episode") == Some(fe + i as i64)
                        })
                    }).unwrap_or(false);
                if !ok {
                    return Err(
                        "A combined file must map to consecutive episodes in one library season, in order."
                            .to_string(),
                    );
                }
                matching
            }
            None => {
                let info = evidence(stem);
                let matching: Vec<Value> = if !info.pairs.is_empty() {
                    if info.pairs.len() == 1 && !info.multi {
                        by_pair
                            .iter()
                            .find(|(p, _)| *p == info.pairs[0])
                            .map(|(_, list)| list.clone())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                } else {
                    rows.iter()
                        .filter(|row| episode_matches(stem, row, anime, false, false, None))
                        .cloned()
                        .collect()
                };
                if matching.len() != 1 {
                    return Err(
                        "Every video must identify a verified episode or an exact requested range."
                            .to_string(),
                    );
                }
                matching
            }
        };
        for row in matching {
            let season = int_of_row(&row, "season").unwrap_or(0);
            let episode = int_of_row(&row, "episode").unwrap_or(0);
            let key = if multiple_seasons {
                ReconcileKey::SeasonEpisode(season, episode)
            } else {
                ReconcileKey::Episode(episode)
            };
            if result.iter().any(|(k, _)| *k == key) {
                return Err("The pack contains overlapping episodes.".to_string());
            }
            result.push((key, stem.clone()));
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
    use serde_json::json;

    #[test]
    fn reconcile_maps_simple_pack_and_rejects_overlap() {
        let unit = json!({"_pack": [
            {"season": 1, "episode": 1}, {"season": 1, "episode": 2}
        ]});
        let files = vec!["Show.S01E01.1080p".to_string(), "Show.S01E02.1080p".to_string()];
        let out = pack_reconcile(&files, &unit).unwrap();
        assert_eq!(out, vec![
            (ReconcileKey::Episode(1), "Show.S01E01.1080p".to_string()),
            (ReconcileKey::Episode(2), "Show.S01E02.1080p".to_string()),
        ]);
        let dup = vec!["Show.S01E01.1080p".to_string(), "Show.S01E01.2160p".to_string()];
        assert!(pack_reconcile(&dup, &unit).unwrap_err().contains("overlapping"));
        let short = vec!["Show.S01E01.1080p".to_string()];
        assert!(pack_reconcile(&short, &unit).unwrap_err().contains("missing"));
    }

    #[test]
    fn normalize_matches_python_examples() {
        assert_eq!(normalize("The.Matrix.1999.1080p.BluRay"), "the matrix 1999 1080p bluray");
        assert_eq!(normalize("Amélie (2001)"), "amelie 2001");
        assert_eq!(normalize("Sé7en_..."), "se7en");
        assert_eq!(normalize("  --  "), "");
    }

    #[test]
    fn episode_evidence_pairs_and_absolute() {
        let e = evidence("Show.S01E02.1080p-GRP");
        assert_eq!(e.pairs, vec![(1, 2)]);
        assert!(!e.multi);
        let e = evidence("Show.S01E02E03.1080p");
        assert_eq!(e.pairs, vec![(1, 2)]);
        assert!(e.multi);
        let e = evidence("Anime - 002 [720p]");
        assert_eq!(e.absolute, vec![2]);
        let e = evidence("2020.05.17.Show.1080p");
        assert_eq!(e.dates, vec!["2020-05-17".to_string()]);
        let e = evidence("Show.1x02.1080p");
        assert_eq!(e.pairs, vec![(1, 2)]);
    }

    #[test]
    fn combined_ranges() {
        assert_eq!(combined("Show.S01E01-E03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.S01E01-03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.S01E01E02E03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.1x01-1x03.1080p"), Some((1, 1, 3)));
        assert_eq!(combined("Show.S01E01-E03.S01E05.1080p"), None);
        assert_eq!(combined("Show.S01E03-E01.1080p"), None);
    }

    #[test]
    fn episode_matches_cases() {
        let unit = json!({"season": 1, "episode": 2});
        assert!(episode_matches("Show.S01E02.1080p", &unit, false, false, false, None));
        assert!(!episode_matches("Show.S01E03.1080p", &unit, false, false, false, None));
        assert!(!episode_matches("Show.S01E02E03.1080p", &unit, false, false, false, None));
        let opaque = json!({"season": 1, "episode": 2});
        assert!(!episode_matches("a1b2c3", &opaque, false, false, false, None));
        assert!(episode_matches("a1b2c3", &opaque, false, true, false, None));
    }

    #[test]
    fn editions_parity() {
        let item = json!({"title": "Dune", "aliases": ["Dune: Part One"], "_requestOptions": {"edition": "extended"}});
        assert!(edition_matches("Dune.2021.Extended.Cut.1080p", &item, None));
        assert!(!edition_matches("Dune.2021.1080p", &item, None));
        let theatrical = json!({"title": "Dune", "_requestOptions": {"edition": "theatrical"}});
        assert!(edition_matches("Dune.2021.Theatrical.1080p", &theatrical, None));
        assert!(!edition_matches("Dune.2021.Theatrical.Extended.1080p", &theatrical, None));
        assert_eq!(edition_marker(&item), " {edition-Extended Edition}");
        let (cuts, text) = edition_info("Blade.Runner.1982.Final.Cut.Remastered", None, None);
        assert_eq!(cuts, vec!["final".to_string()]);
        assert_eq!(text, "Final Cut Remastered");
        let encore = json!({"title": "Dune", "_requestOptions": {"edition": "encore"}});
        assert!(edition_matches("Dune.2021.Encore.1080p", &encore, None));
        assert!(!edition_matches("Dune.2021.1080p", &encore, None));
        assert_eq!(edition_marker(&encore), " {edition-Encore}");
        assert!(edition_matches(
            "Dune.2021.Redux.1080p",
            &json!({"title": "Dune", "_requestOptions": {"edition": "redux"}}),
            None
        ));
    }

    #[test]
    fn pack_identity_cases() {
        let unit = json!({"_pack": [
            {"episode": 1}, {"episode": 2}, {"episode": 3}
        ], "season": 1});
        assert!(pack_identity("Show S01 1080p", &unit));
        assert!(pack_identity("Show S01E01-E03 1080p", &unit));
        assert!(!pack_identity("Show S01E01 1080p", &unit));
        assert!(!pack_identity("Show Complete Series 1080p", &unit));
        let err = pack_episodes(&json!({"_pack": [{"episode": 1}]})).unwrap_err();
        assert_eq!(err, "Use a bounded verified episode manifest.");
    }

    fn multi_season_manifest(seasons: &[i64], episodes: i64) -> Value {
        let mut rows = Vec::new();
        for season in seasons {
            for episode in 1..=episodes {
                rows.push(json!({"season": season, "episode": episode}));
            }
        }
        json!({"season": seasons.first().copied().unwrap_or(1), "_pack": rows})
    }

    #[test]
    fn combined_range_accepts_bounded_multi_season_ranges() {
        assert_eq!(combined_range("Show.S01E01-S03E10.1080p"), Some((1, 1, 3, 10)));
        assert_eq!(combined_range("Show.1x01-2x02.1080p"), Some((1, 1, 2, 2)));
        assert_eq!(combined_range("Show.S01E01-E03.1080p"), Some((1, 1, 1, 3)));
        // Single-season API keeps its conservative contract.
        assert_eq!(combined("Show.S01E01-S03E10.1080p"), None);
        assert_eq!(combined("Show.1x01-2x02.1080p"), None);
        // Reversed, over-long and ambiguous ranges are still refused.
        assert_eq!(combined_range("Show.S03E01-S01E10.1080p"), None);
        assert_eq!(combined_range("Show.S01E01-S03E10.S02E05.1080p"), None);
    }

    #[test]
    fn multi_season_pack_identity_requires_full_coverage() {
        let multi = multi_season_manifest(&[1, 2, 3], 10);
        let single = multi_season_manifest(&[1], 10);
        // Bounded multi-season manifest: covered ranges match, partial ones do not.
        assert!(pack_identity("Show.S01-S03.1080p", &multi));
        assert!(pack_identity("Show.S01E01-S03E10.1080p", &multi));
        assert!(!pack_identity("Show.S01.1080p", &multi));
        assert!(!pack_identity("Show.S01-S02.1080p", &multi));
        assert!(!pack_identity("Show.S02-S03.1080p", &multi));
        assert!(!pack_identity("Show.S01E01-S03E09.1080p", &multi));
        assert!(!pack_identity("Show.S01E01-S02E10.1080p", &multi));
        assert!(!pack_identity("Show.S02E01-S03E10.1080p", &multi));
        // A range whose end season the manifest does not cover is rejected.
        assert!(!pack_identity("Show.S01E01-S04E10.1080p", &multi));
        assert!(!pack_identity("Show.S01-S04.1080p", &multi));
        // Ambiguous/overlapping ranges and unbounded labels stay rejected.
        assert!(!pack_identity("Show.S01-S03.S02-S04.1080p", &multi));
        assert!(!pack_identity("Show.S01-S03.S03E05-S04E01.1080p", &multi));
        assert!(!pack_identity("Show.Complete.Series.1080p", &multi));
        assert!(!pack_identity("Show.All.Seasons.1080p", &multi));
        // Single-season manifest regression.
        assert!(pack_identity("Show.S01.1080p", &single));
        assert!(pack_identity("Show.S01E01-E10.1080p", &single));
        assert!(!pack_identity("Show.S01-S02.1080p", &single));
        assert!(!pack_identity("Show.S01E01-S02E10.1080p", &single));
        // A manifest with a gap cannot be covered by a continuous range.
        let gapped = multi_season_manifest(&[1, 3], 10);
        assert!(!pack_identity("Show.S01-S03.1080p", &gapped));
        assert!(!pack_identity("Show.S01E01-S03E10.1080p", &gapped));
    }
}
