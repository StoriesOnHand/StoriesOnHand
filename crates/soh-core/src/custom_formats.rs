//! Bounded native guide-rule evaluation. No scripts or external managers execute.
//! Mirrors Python `custom_formats.py`.

use fancy_regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::arr_identity::edition_info;
use crate::indexer_flags;
use crate::languages::{language, release_languages};

pub const SUPPORTED: &[&str] = &[
    "ReleaseTitleSpecification",
    "ReleaseGroupSpecification",
    "EditionSpecification",
    "ResolutionSpecification",
    "SourceSpecification",
    "QualityModifierSpecification",
    "IndexerFlagSpecification",
    "LanguageSpecification",
    "SizeSpecification",
    "ReleaseTypeSpecification",
];

pub const REGEX_TYPES: &[&str] = &[
    "ReleaseTitleSpecification",
    "ReleaseGroupSpecification",
    "EditionSpecification",
];

pub const LANGUAGE_IDS: &[(i64, &str)] = &[
    (1, "en"), (2, "fr"), (3, "es"), (4, "de"), (5, "it"), (6, "da"), (7, "nl"),
    (8, "ja"), (9, "is"), (10, "zh"), (11, "ru"), (12, "pl"), (13, "vi"), (14, "sv"),
    (15, "no"), (16, "fi"), (17, "tr"), (18, "pt"), (19, "nl"), (20, "el"), (21, "ko"),
    (22, "hu"), (23, "he"), (24, "lt"), (25, "cs"),
];

pub const LANGUAGE_TAILS_RADARR: &[(i64, &str)] = &[
    (26, "hi"), (27, "ro"), (28, "th"), (29, "bg"), (30, "pt"), (31, "ar"), (32, "uk"),
    (33, "fa"), (34, "bn"), (35, "sk"), (36, "lv"), (37, "es"),
];

pub const LANGUAGE_TAILS_SONARR: &[(i64, &str)] = &[
    (26, "ar"), (27, "hi"), (28, "bg"), (29, "ml"), (30, "uk"), (31, "sk"), (32, "th"),
    (33, "pt"), (34, "es"), (35, "ro"), (36, "lv"), (37, "fa"),
];

fn cache() -> &'static Mutex<HashMap<String, Result<Regex, String>>> {
    static C: OnceLock<Mutex<HashMap<String, Result<Regex, String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn compile_pattern(value: &str) -> Result<Regex, String> {
    if value.is_empty() || value.chars().count() > 2048 {
        return Err("A custom format pattern must contain 1–2048 characters.".into());
    }
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(value) {
        return found.clone();
    }
    if guard.len() >= 8192 {
        guard.clear();
    }
    // Python regex.I | regex.VERSION0: case-insensitive, no free-spacing/verbose.
    let compiled = fancy_regex::RegexBuilder::new(&format!("(?i){value}"))
        .backtrack_limit(200_000)
        .build()
        .map_err(|_| "A custom format pattern is not supported by this evaluator.".to_string());
    guard.insert(value.to_string(), compiled.clone());
    compiled
}

fn pattern_value(value: Option<&Value>) -> Result<Regex, String> {
    match value {
        Some(Value::String(s)) => compile_pattern(s),
        _ => Err("A custom format pattern must contain 1–2048 characters.".into()),
    }
}

fn err_unavailable(msg: &str) -> String {
    msg.to_string()
}

pub fn validate_rule(rule: &Value, application: &str) -> Result<(), String> {
    let obj = match rule.as_object() {
        Some(o) => o,
        None => return Err("This custom format condition is not supported.".into()),
    };
    let implementation = match obj.get("implementation").and_then(Value::as_str) {
        Some(i) if SUPPORTED.contains(&i) => i,
        _ => return Err("This custom format condition is not supported.".into()),
    };
    if !obj.get("negate").map(Value::is_boolean).unwrap_or(false)
        || !obj.get("required").map(Value::is_boolean).unwrap_or(false)
    {
        return Err("Custom format conditions need explicit negate and required flags.".into());
    }
    let fields = match obj.get("fields").and_then(Value::as_object) {
        Some(f) => f,
        None => return Err("This custom format condition has unsupported fields.".into()),
    };
    let allowed: &[&str] = match implementation {
        "SizeSpecification" => &["min", "max"],
        "LanguageSpecification" => &["value", "exceptLanguage"],
        _ => &["value"],
    };
    if fields.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("This custom format condition has unsupported fields.".into());
    }
    if REGEX_TYPES.contains(&implementation) {
        pattern_value(fields.get("value"))?;
    } else if implementation == "SizeSpecification" {
        let lo = fields.get("min").and_then(Value::as_f64);
        let hi = fields.get("max").and_then(Value::as_f64);
        let (lo, hi) = match (lo, hi) {
            (Some(l), Some(h)) if l.is_finite() && h.is_finite() => (l, h),
            _ => return Err("Custom format sizes need a finite minimum and maximum in GB.".into()),
        };
        if !(0.0 <= lo && lo < hi && hi <= 10000.0) {
            return Err("Custom format sizes need a finite minimum and maximum in GB.".into());
        }
    } else {
        let value = match fields.get("value") {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(i64::MIN),
            _ => return Err("A custom format condition value must be an integer.".into()),
        };
        match implementation {
            "ResolutionSpecification" if ![0, 480, 576, 720, 1080, 2160].contains(&value) => {
                return Err("This resolution condition is not supported.".into())
            }
            "SourceSpecification"
                if !(0..if application == "radarr" { 10 } else { 8 }).contains(&value) =>
            {
                return Err("This source condition is not supported.".into())
            }
            "QualityModifierSpecification"
                if application != "radarr" || !(0..6).contains(&value) =>
            {
                return Err(
                    "This quality modifier is not supported for this application.".into(),
                )
            }
            "IndexerFlagSpecification"
                if !(value > 0 && value <= (1i64 << 31) && (value & (value - 1)) == 0) =>
            {
                return Err("Choose a single supported indexer flag.".into())
            }
            "ReleaseTypeSpecification"
                if application != "sonarr" || !(0..5).contains(&value) =>
            {
                return Err(
                    "This release type condition is not supported for this application.".into(),
                )
            }
            "LanguageSpecification" => {
                let tails = if application == "radarr" {
                    LANGUAGE_TAILS_RADARR
                } else {
                    LANGUAGE_TAILS_SONARR
                };
                let valid = value == -2
                    || value == 0
                    || LANGUAGE_IDS.iter().any(|(id, _)| *id == value)
                    || tails.iter().any(|(id, _)| *id == value);
                if !valid {
                    return Err("This language condition is not supported.".into());
                }
                if let Some(ex) = fields.get("exceptLanguage") {
                    if !ex.is_boolean() {
                        return Err("The language exception must be a boolean.".into());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn validate_formats(formats: &Value, application: &str) -> Result<(), String> {
    if !["radarr", "sonarr"].contains(&application) {
        return Err("Choose a supported movie or television guide profile.".into());
    }
    let list = match formats.as_array() {
        Some(l) if l.len() <= 128 => l,
        _ => return Err("Choose a supported movie or television guide profile.".into()),
    };
    let mut count = 0usize;
    for item in list {
        let rules = match item.get("specifications").and_then(Value::as_array) {
            Some(r) if (1..=256).contains(&r.len()) => r,
            _ => return Err("A custom format needs 1–256 conditions.".into()),
        };
        let score = match item.get("score") {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(i64::MAX),
            _ => return Err("A custom format needs a bounded explicit score.".into()),
        };
        if !(-1_000_000..=1_000_000).contains(&score) {
            return Err("A custom format needs a bounded explicit score.".into());
        }
        count += rules.len();
        if count > 5000 {
            return Err("This profile contains too many conditions.".into());
        }
        for rule in rules {
            validate_rule(rule, application)?;
        }
    }
    Ok(())
}

fn re_is(pattern: &str, text: &str) -> bool {
    Regex::new(pattern)
        .map(|rx| rx.is_match(text).unwrap_or(false))
        .unwrap_or(false)
}

/// Conservative source parsing; unknown quality never satisfies an enabled tier.
pub fn media_quality(title: &str, application: &str) -> Value {
    let folded = title.to_lowercase();
    let text = {
        let mut out = String::with_capacity(folded.len());
        let mut prev_sep = false;
        for c in folded.chars() {
            if c == '.' || c == '_' {
                if !prev_sep {
                    out.push(' ');
                }
                prev_sep = true;
            } else {
                out.push(c);
                prev_sep = false;
            }
        }
        out
    };
    let mut resolution = 0;
    for n in [2160, 1080, 720, 576, 480] {
        if re_is(&format!(r"(?<!\d){n}[pi]?(?!\d)"), &text) {
            resolution = n;
            break;
        }
    }
    let mut modifier = 0;
    let mut source = "Unknown";
    if re_is(r"\b(?:bdmv|bd50|bd25|br disk|blu ray disk)\b", &text) {
        source = "BR-DISK";
        modifier = 4;
    } else if re_is(r"\bremux\b", &text) {
        source = "Remux";
        modifier = 5;
    } else if re_is(r"\b(?:bluray|blu ray|bdrip)\b", &text) {
        source = "Bluray";
    } else if re_is(r"\b(?:web[ -]?dl|webdl)\b", &text) {
        source = "WEBDL";
    } else if re_is(r"\bweb[ -]?rip\b", &text) {
        source = "WEBRip";
    } else if re_is(r"\bhdtv\b", &text) {
        source = "HDTV";
    } else if re_is(r"\bsdtv\b", &text) {
        source = "SDTV";
    } else if re_is(r"\b(?:dvd|dvdrip)\b", &text) {
        source = "DVD";
    } else if re_is(r"\braw[ -]?hd\b", &text) {
        source = "Raw-HD";
        modifier = 3;
    }
    let name = if ["DVD", "BR-DISK", "Raw-HD", "SDTV", "Unknown"].contains(&source) {
        source.to_string()
    } else if source == "Remux" && application == "sonarr" {
        if resolution != 0 {
            format!("Bluray-{resolution}p Remux")
        } else {
            "Unknown".to_string()
        }
    } else if resolution != 0 {
        format!("{source}-{resolution}p")
    } else {
        "Unknown".to_string()
    };
    let radarr = [
        ("Unknown", 0), ("DVD", 5), ("HDTV", 6), ("SDTV", 6), ("Raw-HD", 6),
        ("WEBDL", 7), ("WEBRip", 8), ("Bluray", 9), ("Remux", 9), ("BR-DISK", 9),
    ];
    let sonarr = [
        ("Unknown", 0), ("HDTV", 1), ("SDTV", 1), ("Raw-HD", 2), ("WEBDL", 3),
        ("WEBRip", 4), ("DVD", 5), ("Bluray", 6), ("Remux", 7), ("BR-DISK", 7),
    ];
    let table = if application == "radarr" { &radarr } else { &sonarr };
    let source_id = table
        .iter()
        .find(|(k, _)| *k == source)
        .map(|(_, v)| *v)
        .unwrap_or(0);
    json!({"name": name, "resolution": resolution, "source": source_id, "modifier": modifier})
}

pub fn release_type(title: &str) -> i64 {
    let name = title.to_lowercase();
    if re_is(r"\bs\d{1,2}\s*[-–]\s*s\d{1,2}\b", &name) {
        return 4;
    }
    if re_is(r"\bs\d{1,2}e\d{1,3}\s*(?:[-–]\s*)?e\d{1,3}\b", &name) {
        return 2;
    }
    if re_is(r"\bs\d{1,2}e\d{1,3}\b|\b\d{1,2}x\d{2,3}\b", &name) {
        return 1;
    }
    if re_is(r"\bs\d{1,2}\b|\bseason[ ._-]+\d{1,2}\b", &name) {
        return 3;
    }
    0
}

fn language_expected(value: i64, item: &Value, application: &str) -> Option<String> {
    if value == -2 {
        return language(item.get("language").unwrap_or(&Value::Null));
    }
    LANGUAGE_IDS
        .iter()
        .chain(
            if application == "radarr" {
                LANGUAGE_TAILS_RADARR
            } else {
                LANGUAGE_TAILS_SONARR
            }
            .iter(),
        )
        .find(|(id, _)| *id == value)
        .map(|(_, code)| code.to_string())
}

fn condition(
    rule: &Value,
    release: &Value,
    item: &Value,
    quality: &Value,
    application: &str,
    deadline: Instant,
) -> Result<bool, String> {
    if Instant::now() >= deadline {
        return Err(err_unavailable(
            "Custom format evaluation exceeded its time limit.",
        ));
    }
    let implementation = rule.get("implementation").and_then(Value::as_str).unwrap_or("");
    let fields = rule.get("fields").cloned().unwrap_or(json!({}));
    let value = fields.get("value");
    let title = release.get("title").map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }).unwrap_or_default();
    let matched = if REGEX_TYPES.contains(&implementation) {
        let text: String = match implementation {
            "ReleaseTitleSpecification" => title.clone(),
            "EditionSpecification" => {
                let declared = release.get("edition").and_then(Value::as_str);
                edition_info(&title, Some(item), declared).1
            }
            _ => match release.get("releaseGroup").and_then(Value::as_str) {
                Some(g) => g.to_string(),
                None => {
                    let ext = Regex::new(r"(?i)\.(?:mkv|mp4|avi|m4v)$").unwrap();
                    let stripped = ext.replace(&title, "");
                    let bracket = Regex::new(r"^\[([^\]\r\n]{1,80})\]").unwrap();
                    let dash = Regex::new(r"-([A-Za-z0-9][A-Za-z0-9_]{0,79})$").unwrap();
                    if let Ok(Some(c)) = bracket.captures(&stripped) {
                        let m = c.get(1).unwrap();
                        stripped[m.start()..m.end()].to_string()
                    } else if let Ok(Some(c)) = dash.captures(&stripped) {
                        let m = c.get(1).unwrap();
                        stripped[m.start()..m.end()].to_string()
                    } else {
                        String::new()
                    }
                }
            },
        };
        let rx = pattern_value(value)?;
        match rx.is_match(&text) {
            Ok(b) => b,
            Err(_) => {
                return Err(err_unavailable(
                    "Custom format evaluation exceeded its time limit.",
                ))
            }
        }
    } else {
        match implementation {
            "ResolutionSpecification" => quality.get("resolution") == value,
            "SourceSpecification" => quality.get("source") == value,
            "QualityModifierSpecification" => quality.get("modifier") == value,
            "ReleaseTypeSpecification" => Some(&json!(release_type(&title))) == value,
            "SizeSpecification" => {
                let min = fields.get("min").and_then(Value::as_f64).unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0;
                let max = fields.get("max").and_then(Value::as_f64).unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0;
                let size = match release.get("size") {
                    Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).trunc(),
                    Some(Value::String(s)) => s.parse::<f64>().map(|f| f.trunc()).unwrap_or(0.0),
                    _ => 0.0,
                };
                min < size && size <= max
            }
            "IndexerFlagSpecification" => {
                let flags = release.get("indexerFlags").cloned().unwrap_or(json!(0));
                let flags = match indexer_flags::value(&flags, application) {
                    Some(f) => f,
                    None => return Err(err_unavailable("Indexer flags could not be verified.")),
                };
                let wanted = value.and_then(Value::as_i64).unwrap_or(0);
                (flags as i64) & wanted == wanted
            }
            "LanguageSpecification" => {
                let mut titles = vec![item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()];
                if let Some(Value::Array(aliases)) = item.get("aliases") {
                    for a in aliases {
                        if let Some(s) = a.as_str() {
                            titles.push(s.to_string());
                        }
                    }
                }
                let (audio, _) = release_languages(release, &titles);
                if audio.is_empty() {
                    return Err(err_unavailable(
                        "Language tags required by this guide profile are not confirmed.",
                    ));
                }
                let wanted = value.and_then(Value::as_i64).unwrap_or(0);
                let expected = language_expected(wanted, item, application);
                if wanted == -2 && expected.is_none() {
                    return Err(err_unavailable(
                        "The original language required by this profile is not confirmed.",
                    ));
                }
                let expected = expected.unwrap_or_default();
                if fields.get("exceptLanguage").map(|v| *v == Value::Bool(true)).unwrap_or(false) {
                    audio.iter().any(|c| *c != expected)
                } else {
                    audio.contains(&expected)
                }
            }
            _ => {
                return Err(err_unavailable(
                    "This custom format condition is not supported.",
                ))
            }
        }
    };
    let negate = rule.get("negate").map(|v| *v == Value::Bool(true)).unwrap_or(false);
    Ok(if negate { !matched } else { matched })
}

/// Python `custom_formats.evaluate(definition, release, item, seconds=.08)`.
pub fn evaluate(
    definition: &Value,
    release: &Value,
    item: &Value,
    seconds: f64,
) -> Result<Value, String> {
    let application = definition.get("application").and_then(Value::as_str).unwrap_or("");
    let profile = definition.get("profile").cloned().unwrap_or(json!({}));
    let formats = definition
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let title = release.get("title").map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }).unwrap_or_default();
    let quality = media_quality(&title, application);
    let tiers = profile
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rank = 0i64;
    let mut group: Option<String> = None;
    for (index, tier) in tiers.iter().enumerate() {
        let names = tier
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![tier.get("name").cloned().unwrap_or(Value::Null)]);
        let allowed = tier.get("allowed").map(|v| *v == Value::Bool(true)).unwrap_or(false);
        if allowed && names.iter().any(|n| n == &quality["name"]) {
            rank = (tiers.len() - index) as i64;
            group = tier.get("name").and_then(Value::as_str).map(str::to_string);
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    let mut matched_formats: Vec<Value> = Vec::new();
    let mut score = 0i64;
    for item_format in &formats {
        let rules = item_format
            .get("specifications")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut groups: BTreeMap<String, Vec<(bool, bool)>> = BTreeMap::new();
        for rule in &rules {
            let implementation = rule
                .get("implementation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let value = condition(rule, release, item, &quality, application, deadline)?;
            let required = rule.get("required").map(|v| *v == Value::Bool(true)).unwrap_or(false);
            groups.entry(implementation).or_default().push((required, value));
        }
        let all_groups_ok = groups.values().all(|matches| {
            matches.iter().any(|(_, v)| *v)
                && matches.iter().all(|(required, v)| !*required || *v)
        });
        if all_groups_ok {
            let format_score = item_format.get("score").and_then(Value::as_i64).unwrap_or(0);
            score += format_score;
            matched_formats.push(json!({
                "name": item_format.get("name").cloned().unwrap_or(Value::Null),
                "score": format_score
            }));
        }
    }
    let minimum = profile.get("minFormatScore").and_then(Value::as_i64).unwrap_or(0);
    let mut out = Map::new();
    out.insert("quality".into(), quality["name"].clone());
    out.insert("qualityRank".into(), Value::from(rank));
    out.insert("qualityGroup".into(), group.map(Value::String).unwrap_or(Value::Null));
    out.insert("customFormatScore".into(), Value::from(score));
    out.insert("customFormats".into(), Value::Array(matched_formats));
    out.insert("meetsMinimum".into(), Value::Bool(score >= minimum));
    out.insert(
        "maximumSizeGB".into(),
        definition.get("maxSizeGB").cloned().unwrap_or(Value::Null),
    );
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_quality_and_type() {
        let q = media_quality("Movie.2020.1080p.BluRay.x264", "radarr");
        assert_eq!(q["name"], json!("Bluray-1080p"));
        assert_eq!(q["source"], json!(9));
        let q = media_quality("Show.S01E01.2160p.WEB-DL.DDP5.1", "sonarr");
        assert_eq!(q["name"], json!("WEBDL-2160p"));
        let q = media_quality("Show.1080p.BluRay.REMUX", "radarr");
        assert_eq!(q["name"], json!("Remux-1080p"));
        assert_eq!(q["modifier"], json!(5));
        assert_eq!(media_quality("Show.S01", "sonarr")["name"], json!("Unknown"));
        assert_eq!(release_type("Show.S01E01.1080p"), 1);
        assert_eq!(release_type("Show.S01E01-E02.1080p"), 2);
        assert_eq!(release_type("Show.S01.1080p"), 3);
        assert_eq!(release_type("Show.S01-S02"), 4);
        assert_eq!(release_type("Movie.1080p"), 0);
    }

    #[test]
    fn validate_rule_errors_match() {
        let bad = json!({"implementation": "Bogus", "negate": false, "required": false, "fields": {}});
        assert_eq!(validate_rule(&bad, "radarr").unwrap_err(), "This custom format condition is not supported.");
        let noflags = json!({"implementation": "ReleaseTitleSpecification", "fields": {"value": "x"}});
        assert_eq!(validate_rule(&noflags, "radarr").unwrap_err(), "Custom format conditions need explicit negate and required flags.");
        let badregex = json!({"implementation": "ReleaseTitleSpecification", "negate": false, "required": false, "fields": {"value": "("}});
        assert_eq!(validate_rule(&badregex, "radarr").unwrap_err(), "A custom format pattern is not supported by this evaluator.");
        let badsize = json!({"implementation": "SizeSpecification", "negate": false, "required": false, "fields": {"min": 2, "max": 1}});
        assert_eq!(validate_rule(&badsize, "radarr").unwrap_err(), "Custom format sizes need a finite minimum and maximum in GB.");
        let badmod = json!({"implementation": "QualityModifierSpecification", "negate": false, "required": false, "fields": {"value": 1}});
        assert_eq!(validate_rule(&badmod, "sonarr").unwrap_err(), "This quality modifier is not supported for this application.");
        let badlang = json!({"implementation": "LanguageSpecification", "negate": false, "required": false, "fields": {"value": 99}});
        assert_eq!(validate_rule(&badlang, "radarr").unwrap_err(), "This language condition is not supported.");
        assert!(validate_rule(&json!({"implementation": "SourceSpecification", "negate": false, "required": false, "fields": {"value": 9}}), "radarr").is_ok());
        assert!(validate_rule(&json!({"implementation": "ReleaseTypeSpecification", "negate": false, "required": false, "fields": {"value": 1}}), "sonarr").is_ok());
    }

    fn definition() -> Value {
        json!({
            "application": "radarr",
            "maxSizeGB": 100,
            "profile": {"cutoff": "", "items": [
                {"name": "UHD-2160p", "allowed": true, "items": ["Remux-2160p", "WEBDL-2160p", "Bluray-2160p"]},
                {"name": "HD-1080p", "allowed": true, "items": ["Bluray-1080p", "WEBDL-1080p"]}
            ], "minFormatScore": 50},
            "formats": [
                {"name": "Bluray", "score": 60, "specifications": [
                    {"implementation": "SourceSpecification", "negate": false, "required": false, "fields": {"value": 9}}
                ]},
                {"name": "Lang", "score": 40, "specifications": [
                    {"implementation": "LanguageSpecification", "negate": false, "required": false, "fields": {"value": 1}}
                ]}
            ]
        })
    }

    #[test]
    fn evaluate_scores_verified_formats() {
        let release = json!({"title": "Movie.2020.1080p.BluRay.x264-GRP", "languages": [{"iso6391": "eng"}]});
        let item = json!({"title": "Movie", "aliases": [], "language": "en"});
        let result = evaluate(&definition(), &release, &item, 0.08).unwrap();
        assert_eq!(result["quality"], json!("Bluray-1080p"));
        assert_eq!(result["qualityRank"], json!(1));
        assert_eq!(result["qualityGroup"], json!("HD-1080p"));
        assert_eq!(result["customFormatScore"], json!(100));
        assert_eq!(result["meetsMinimum"], json!(true));
        assert_eq!(result["customFormats"][0]["name"], json!("Bluray"));
        // Missing language tags never silently score: evaluation is unavailable.
        let err = evaluate(&definition(), &json!({"title": "Movie.2020.1080p.BluRay.x264-GRP"}), &item, 0.08).unwrap_err();
        assert_eq!(err, "Language tags required by this guide profile are not confirmed.");
    }
}
