//! Release eligibility and scoring. Mirrors Python `acquisition.py`
//! (`now`, `normalize`, `assess`). Strict identity before preference; rejected
//! results stay visible to admins.

use fancy_regex::Regex;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::arr_identity::{edition_matches, episode_count, episode_matches, pack_identity};
use crate::custom_formats::{evaluate, media_quality};
use crate::languages::assess_language;
use crate::quality_policy::limits_with_global;
use crate::reading_identity::assess_reading;
use crate::release_timing;
use crate::video_revisions::evidence as correction_evidence;

pub fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid static regex")
}

pub fn is_re(rx: &Regex, text: &str) -> bool {
    rx.is_match(text).unwrap_or(false)
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Python `datetime.now(timezone.utc).isoformat()` equivalent (microseconds,
/// `+00:00` suffix).
pub fn now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let micros = dur.subsec_micros();
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{micros:06}+00:00",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Python `acquisition.normalize`: strip accents/NFKD to ASCII, casefold,
/// collapse runs of ASCII alphanumerics.
pub fn normalize(value: &str) -> String {
    let ascii: String = value
        .nfkd()
        .filter(|c| c.is_ascii())
        .collect::<String>()
        .to_lowercase();
    let mut out = String::new();
    let mut run = String::new();
    for c in ascii.chars() {
        if c.is_ascii_alphanumeric() {
            run.push(c);
        } else if !run.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&run);
            run.clear();
        }
    }
    if !run.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&run);
    }
    out
}

/// Title comparison folds apostrophes away so `Journey's End` matches the
/// release spelling `Journeys End` (and `Frieren's` matches `Frierens`).
/// Other punctuation keeps the normal word-splitting behaviour.
fn normalize_title(value: &str) -> String {
    let stripped: String = value
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}' | '\u{2018}' | '`'))
        .collect();
    normalize(&stripped)
}

/// Video codec named by a release title, as a canonical codec label.
///
/// Mirrors the codec tokens the upstream title parser accepts, including the
/// H.266 additions: `.H.266.` / `.H266.` / `.VVC.` (and `x266`) are H.266,
/// while a bare `h26` is not evidence. `.H.265.` / `.x265.` / `.HEVC.` are
/// H.265. Order matters: H.266 is checked before H.265 so a title carrying
/// both is attributed to the newer codec.
pub fn release_codec(title: &str) -> Option<&'static str> {
    let name = normalize(title);
    [
        ("H.266", r"\b(?:h ?266|x266|vvc)\b"),
        ("H.265", r"\b(?:h ?265|x265|hevc)\b"),
        ("H.264", r"\b(?:h ?264|x264|avc)\b"),
        ("VP9", r"\bvp9\b"),
        ("AV1", r"\bav1\b"),
    ]
    .into_iter()
    .find(|(_, pattern)| is_re(&re(pattern), &name))
    .map(|(codec, _)| codec)
}

fn escape_regex(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '\\' | '|' | '/' ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn int_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_f64()
            .map(|f| {
                if f.is_finite() {
                    f.trunc() as i64
                } else {
                    0
                }
            })
            .unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(s)) => s.trim().parse::<f64>().map(|f| f.trunc() as i64).unwrap_or(0),
        _ => 0,
    }
}

fn as_int256(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64(),
        _ => None,
    }
}

fn num_fmt_g(value: f64) -> String {
    // Python `f'{value:g}'`: 6 significant digits, no trailing zeros.
    if value == value.trunc() && value.abs() < 1e6 {
        return format!("{}", value as i64);
    }
    let formatted = format!("{value:.6e}");
    // Fallback: replicate %g roughly.
    let abs = value.abs();
    if abs == 0.0 {
        return "0".to_string();
    }
    let exp = abs.log10().floor() as i32;
    if exp < -4 || exp >= 6 {
        let mant = value / 10f64.powi(exp);
        let s = format!("{mant:.5}");
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        let e = format!("e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
        format!("{s}{e}")
    } else {
        let decimals = (5 - exp).max(0) as usize;
        let s = format!("{value:.decimals$}");
        let s = if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        };
        let _ = formatted;
        s
    }
}

fn round_half_even(value: f64) -> f64 {
    let rounded = value.round();
    if (value - value.trunc()).abs() == 0.5 && rounded % 2.0 != 0.0 {
        rounded - value.signum()
    } else {
        rounded
    }
}

/// Python `acquisition.assess`.
pub fn assess(release: &Value, item: &Value, unit: &Value, verified_pack_span: Option<(i64, i64, i64)>) -> Value {
    let title_raw = text_of(release.get("title").unwrap_or(&Value::Null));
    let name = normalize_title(&title_raw);
    let mut titles: Vec<String> = Vec::new();
    if let Some(t) = item.get("title").and_then(Value::as_str) {
        titles.push(normalize_title(t));
    }
    if let Some(Value::Array(aliases)) = item.get("aliases") {
        for a in aliases {
            if let Some(s) = a.as_str() {
                titles.push(normalize_title(s));
            }
        }
    }
    let title_name = normalize_title(&title_raw);
    let mut reasons: Vec<String> = Vec::new();
    let mut identity = true;
    let mut reading_evidence: Option<Value> = None;
    let mut quality_details = Map::new();

    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let video = matches!(kind, "movie" | "tv" | "anime");
    let title_matches = titles.iter().any(|title| {
        if title.is_empty() {
            return false;
        }
        if video {
            // Video releases start with the title (optionally after a short
            // release-group prefix). A substring match deep inside another
            // show's release name (e.g. an episode title) is not a match.
            let wanted: Vec<&str> = title.split_whitespace().collect();
            let candidate: Vec<&str> = title_name.split_whitespace().collect();
            if wanted.is_empty() || candidate.len() < wanted.len() {
                return false;
            }
            candidate
                .windows(wanted.len())
                .enumerate()
                .any(|(index, window)| index <= 3 && window == wanted.as_slice())
        } else {
            is_re(
                &re(&format!(r"(?<!\w){}(?!\w)", escape_regex(title))),
                &name,
            )
        }
    });
    if !title_matches {
        reasons.push("Title does not match".into());
        identity = false;
    }
    if unit.get("_pack").map(truthy).unwrap_or(false) {
        if !matches!(kind, "tv" | "anime") || !pack_identity(&title_raw, unit) {
            reasons.push("Season pack does not match the requested season".into());
            identity = false;
        }
    }
    let years: Vec<String> = match item.get("releaseYears") {
        Some(Value::Array(a)) if !a.is_empty() => a.iter().map(|y| text_of(y)).collect(),
        _ => item
            .get("year")
            .filter(|y| truthy(y))
            .map(|y| vec![text_of(y)])
            .unwrap_or_default(),
    };
    let years: Vec<String> = years
        .into_iter()
        .filter(|y| is_re(&re(r"^[12]\d{3}$"), y))
        .collect();
    if kind == "movie"
        && item.get("year").map(truthy).unwrap_or(false)
        && !years
            .iter()
            .any(|year| is_re(&re(&format!(r"\b{year}\b")), &name))
    {
        reasons.push("Movie year is missing or different".into());
        identity = false;
    }
    if kind == "movie" {
        let options = unit
            .get("_requestOptions")
            .filter(|v| truthy(v))
            .or_else(|| item.get("_requestOptions"))
            .cloned()
            .unwrap_or(json!({}));
        let mut item_with_options = item.clone();
        if let Value::Object(o) = &mut item_with_options {
            o.insert("_requestOptions".into(), options);
        }
        let declared = release.get("edition").and_then(Value::as_str);
        if !edition_matches(&title_raw, &item_with_options, declared) {
            reasons.push("The requested movie edition is not confirmed".into());
            identity = false;
        }
    }
    if unit.get("episode").map(truthy).unwrap_or(false) {
        if !episode_matches(
            &title_raw,
            unit,
            kind == "anime",
            false,
            false,
            verified_pack_span,
        ) {
            reasons.push("Episode does not match".into());
            identity = false;
        }
    }
    if matches!(kind, "book" | "audiobook") {
        for title in &titles {
            if title.is_empty() {
                continue;
            }
            let pattern = format!(
                r"(?<!\w){}\s+(?:(?:book|vol|volume)\s+)?(\d{{1,3}})(?!\d)\b",
                escape_regex(title)
            );
            if let Ok(Some(caps)) = re(&pattern).captures(&name) {
                if let Some(m) = caps.get(1) {
                    let number: i64 = m.as_str().parse().unwrap_or(0);
                    let pos = item.get("seriesPosition").and_then(Value::as_i64);
                    if number > 1 && pos != Some(number) {
                        reasons.push("This is a different numbered book in the series".into());
                        identity = false;
                        break;
                    }
                }
            }
        }
    }
    let unsafe_re = re(r"\b(?:cam|hdcam|telesync|hdts|workprint|password|exe)\b");
    if is_re(&unsafe_re, &name) {
        reasons.push("Unsafe or low-quality release".into());
    }
    let mut safe = !is_re(&unsafe_re, &name);
    if is_re(&re(r"\b(?:password|exe)\b"), &name) {
        identity = false;
    }
    // Tag-bound release profiles: must-not-contain / must-contain reject the
    // release before selection; preferred words contribute to the score.
    let mut release_profile_score = 0.0;
    if let Some(profiles) = item.get("_releaseProfiles").and_then(Value::as_array) {
        let indexer = release
            .get("provider")
            .and_then(Value::as_str)
            .or_else(|| release.get("indexer").and_then(Value::as_str));
        let outcome = crate::release_profiles::evaluate(profiles, &title_raw, indexer);
        release_profile_score = outcome.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(reason) = outcome.get("reason").and_then(Value::as_str) {
            reasons.push(reason.to_string());
            safe = false;
        }
    }
    let size = int_of(release.get("size"));
    let resolution: Option<i64> = [2160i64, 1080, 720, 480]
        .into_iter()
        .find(|n| is_re(&re(&format!(r"\b{n}p?\b")), &name));
    let mut score: f64 = 0.0;
    let options = unit
        .get("_requestOptions")
        .filter(|v| truthy(v))
        .or_else(|| item.get("_requestOptions"))
        .cloned()
        .unwrap_or(json!({}));
    let variant: Option<String> = if video {
        options.get("variant").and_then(Value::as_str).map(str::to_string)
    } else {
        None
    };
    if let Some(v) = &variant {
        let mismatch = if v == "4k" {
            resolution != Some(2160)
        } else {
            !matches!(resolution, Some(480) | Some(720) | Some(1080))
        };
        if mismatch {
            reasons.push("This release does not match the requested HD/4K variant".into());
            identity = false;
        }
    }
    if video && !identity {
        return json!({
            "eligible": false, "identityMatches": false, "selectable": false,
            "reasons": reasons, "score": 0, "language": {},
            "resolution": resolution, "size": size,
            "releaseProfileScore": release_profile_score
        });
    }
    let protocol = release.get("protocol").and_then(Value::as_str).unwrap_or("");
    if protocol == "chapters" {
        let valid = matches!(kind, "manga" | "manhwa" | "webtoon")
            && as_int256(unit.get("chapterId")).map(|v| v > 0).unwrap_or(false)
            && as_int256(release.get("chapterId")) == as_int256(unit.get("chapterId"))
            && as_int256(unit.get("sourceMangaId")).map(|v| v > 0).unwrap_or(false)
            && as_int256(release.get("sourceMangaId")) == as_int256(unit.get("sourceMangaId"));
        if !valid {
            reasons.push("Chapter source identity is not verified".into());
            identity = false;
            safe = false;
        }
    } else if video {
        let profile = item.get("_quality").cloned().unwrap_or(json!({}));
        if profile.get("source").map(truthy).unwrap_or(false) {
            if profile.get("acquisitionReady") != Some(&Value::Bool(true))
                || profile.get("implementationStatus").and_then(Value::as_str) != Some("custom-formats-v1")
            {
                reasons.push("The selected guide profile has not been reviewed and activated".into());
                safe = false;
            } else {
                // Imported TRaSH/Profilarr profiles carry dozens of custom
                // formats with hundreds of regexes; the 80 ms native budget
                // rejects every one of them, so give guide profiles a
                // bounded larger window.
                match evaluate(&profile, release, item, 0.5) {
                    Ok(details) => {
                        quality_details = match details.as_object() {
                            Some(o) => o.clone(),
                            None => Map::new(),
                        };
                        if profile.get("arrMigration").map(truthy).unwrap_or(false) {
                            quality_details.insert("arrOrder".into(), Value::Bool(true));
                        }
                        let rank = quality_details.get("qualityRank").and_then(Value::as_i64).unwrap_or(0);
                        if rank == 0 {
                            reasons.push("Quality is not enabled in this guide profile".into());
                        }
                        if !quality_details.get("meetsMinimum").map(truthy).unwrap_or(false) {
                            reasons.push("Custom format score is below this profile’s minimum".into());
                        }
                        let base_max = quality_details
                            .get("maximumSizeGB")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let maximum = base_max * episode_count(unit) as f64;
                        quality_details.insert("maximumSizeGB".into(), json!(maximum));
                        let limit_bytes = maximum * 1024.0 * 1024.0 * 1024.0;
                        if !(size > 0 && (size as f64) <= limit_bytes) {
                            reasons.push(format!("Outside the {} GB file limit", num_fmt_g(maximum)));
                        }
                        score += quality_details
                            .get("customFormatScore")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                    }
                    Err(_) => {
                        reasons.push("The guide profile could not verify its required rules or metadata".into());
                        safe = false;
                    }
                }
            }
        } else if kind == "movie" {
            let preferred = profile.get("preferredResolution").and_then(Value::as_i64).unwrap_or(2160);
            let mut allowed: Vec<i64> = match profile.get("allowedResolutions") {
                Some(Value::Array(a)) if !a.is_empty() => a.iter().filter_map(Value::as_i64).collect(),
                _ => vec![preferred],
            };
            let movie_variant = item
                .get("_variant")
                .and_then(Value::as_str)
                .or_else(|| options.get("variant").and_then(Value::as_str));
            if movie_variant == Some("4k") {
                allowed = vec![2160];
            } else if movie_variant == Some("standard") {
                let filtered: Vec<i64> = allowed.iter().copied().filter(|v| *v != 2160).collect();
                allowed = if filtered.is_empty() { vec![1080] } else { filtered };
            }
            let fallback = resolution != Some(preferred);
            let target: Vec<f64> = if fallback {
                profile
                    .get("fallbackTargetSizeGB")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_f64).collect())
                    .unwrap_or_else(|| vec![6.0, 14.0])
            } else {
                profile
                    .get("targetSizeGB")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_f64).collect())
                    .unwrap_or_else(|| vec![18.0, 20.0])
            };
            let maximum = *target.last().unwrap_or(&0.0);
            if !resolution.map(|r| allowed.contains(&r)).unwrap_or(false) {
                let label = if allowed == vec![2160] {
                    "Requires 4K".to_string()
                } else {
                    format!(
                        "Requires {}",
                        allowed
                            .iter()
                            .map(|v| if *v == 2160 { "4K".to_string() } else { format!("{v}p") })
                            .collect::<Vec<_>>()
                            .join(" or ")
                    )
                };
                reasons.push(label);
            }
            if !(size > 0 && (size as f64) <= maximum * 1024.0 * 1024.0 * 1024.0) {
                reasons.push(format!("Outside the {} GB movie limit", num_fmt_g(maximum)));
            }
            let avg: f64 = if target.is_empty() {
                0.0
            } else {
                target.iter().sum::<f64>() / target.len() as f64
            };
            let gb = size as f64 / (1024.0_f64.powi(3));
            score += (100.0 - (gb - avg).abs() * 4.0).max(0.0) + if fallback { 0.0 } else { 200.0 };
        } else {
            let allowed: Vec<i64> = match profile.get("allowedResolutions") {
                Some(Value::Array(a)) if !a.is_empty() => a.iter().filter_map(Value::as_i64).collect(),
                _ => vec![720, 1080, 480],
            };
            if !resolution.map(|r| allowed.contains(&r)).unwrap_or(false) {
                reasons.push("Quality is outside the selected profile".into());
            }
            let gb_factor = if resolution == Some(2160) {
                20.0
            } else if resolution == Some(1080) {
                3.0
            } else {
                1.8
            };
            let limit = gb_factor * 1024.0 * 1024.0 * 1024.0 * episode_count(unit) as f64;
            if !(size > 0 && (size as f64) <= limit) {
                reasons.push("Too large for a single episode".into());
            }
            let preferred = profile.get("preferredResolution").and_then(Value::as_i64).unwrap_or(720);
            score += if resolution == Some(preferred) {
                100.0
            } else {
                match resolution {
                    Some(1080) | Some(720) => 50.0,
                    Some(480) => 25.0,
                    _ => 0.0,
                }
            };
        }
        if !profile.get("source").map(truthy).unwrap_or(false) {
            if is_re(&re(r"\b(?:webrip|web dl|webdl|bluray|blu ray)\b"), &name) {
                score += 10.0;
            }
            if matches!(release_codec(&name), Some("H.265" | "H.266")) {
                score += 5.0;
            }
            // User-created custom formats score native profiles too.
            if profile
                .get("formats")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty())
            {
                let mut eval_def = profile.clone();
                if eval_def.get("application").and_then(Value::as_str).is_none() {
                    eval_def["application"] = json!(if kind == "movie" { "radarr" } else { "sonarr" });
                }
                match evaluate(&eval_def, release, item, 0.08) {
                    Ok(details) => {
                        if let Some(value) = details.get("customFormatScore") {
                            quality_details.insert("customFormatScore".into(), value.clone());
                            score += value.as_f64().unwrap_or(0.0);
                        }
                        if let Some(value) = details.get("customFormats") {
                            quality_details.insert("customFormats".into(), value.clone());
                        }
                    }
                    Err(_) => {
                        reasons.push("The custom-format rules could not be verified".into());
                        safe = false;
                    }
                }
            }
        }
    } else if matches!(kind, "book" | "audiobook") {
        let reading = assess_reading(release, item);
        let reading_reasons: Vec<String> = reading
            .get("reasons")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        reasons.extend(reading_reasons);
        identity = identity && reading.get("identity").map(truthy).unwrap_or(false);
        safe = safe && reading.get("safe").map(truthy).unwrap_or(false);
        score += reading.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        reading_evidence = reading.get("evidence").cloned();
        if kind == "book" && !is_re(&re(r"\b(?:epub|pdf|ebook)\b"), &name) {
            reasons.push("Reading format is not confirmed".into());
        }
        if kind == "book"
            && is_re(
                &re(r"\b(?:boxset|box set|complete collection|complete series|omnibus|books \d+ \d+)\b"),
                &name,
            )
        {
            reasons.push("A collection cannot fulfill a single-book request".into());
            safe = false;
        }
    }
    if kind == "audiobook" {
        if !is_re(&re(r"\b(?:audiobook|m4b|mp3|unabridged)\b"), &name) {
            reasons.push("Not confirmed as an audiobook".into());
        }
    } else if !matches!(kind, "movie" | "tv" | "anime" | "book") && protocol != "chapters" {
        if !is_re(&re(r"\b(?:epub|cbz|cbr|pdf|mobi|ebook|comics?)\b"), &name) {
            reasons.push("Reading format is not confirmed".into());
        }
        if !(size > 0 && size <= 2 * 1024 * 1024 * 1024) {
            reasons.push("Outside the reading size limit".into());
        }
        if is_re(&re(r"\b(?:mobi|azw3?|cbr)\b"), &name)
            && !is_re(&re(r"\b(?:epub|pdf|cbz)\b"), &name)
        {
            reasons.push("This reading format is not supported yet".into());
            safe = false;
        }
        score += if is_re(&re(r"\bepub\b"), &name) {
            30.0
        } else if is_re(&re(r"\bcbz\b"), &name) {
            10.0
        } else {
            0.0
        };
    }
    if protocol == "torrent" && int_of(release.get("seeders")) < 1 {
        reasons.push("No known seeders".into());
    }
    if video {
        let definition = item.get("_quality").cloned().unwrap_or(json!({}));
        let quality_name = quality_details
            .get("quality")
            .filter(|q| truthy(q))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                media_quality(
                    &title_raw,
                    if kind == "movie" { "radarr" } else { "sonarr" },
                )
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
            });
        let bound = limits_with_global(
            &definition,
            item.get("_qualityDefinitions"),
            &quality_name,
            item,
            unit,
        );
        let corrections = definition
            .get("videoPolicy")
            .and_then(|v| v.get("corrections"))
            .and_then(Value::as_str);
        if matches!(corrections, Some("prefer") | Some("upgrade")) {
            let correction = correction_evidence(release);
            if truthy(&correction) {
                quality_details.insert("correction".into(), correction);
            }
        }
        if !bound.is_null() {
            if !bound.get("verified").map(truthy).unwrap_or(false) {
                reasons.push("Verified runtime is required for this quality size definition".into());
                safe = false;
            } else {
                let minimum = bound.get("minimum").and_then(Value::as_f64).unwrap_or(0.0);
                let maximum = bound.get("maximum").and_then(Value::as_f64).unwrap_or(0.0);
                let preferred = bound.get("preferred").and_then(Value::as_f64).unwrap_or(0.0);
                if !((size as f64) >= minimum && (size as f64) <= maximum) {
                    reasons.push("Outside this quality’s MB/min size limits".into());
                    safe = false;
                }
                score += (20.0 - (size as f64 - preferred).abs() / preferred.max(1.0) * 20.0).max(0.0);
                let mut size_limits = Map::new();
                if let Value::Object(o) = &bound {
                    for (k, v) in o {
                        if k != "verified" {
                            size_limits.insert(k.clone(), v.clone());
                        }
                    }
                }
                quality_details.insert("sizeLimits".into(), Value::Object(size_limits));
                let current_max = quality_details
                    .get("maximumSizeGB")
                    .and_then(Value::as_f64)
                    .unwrap_or(500.0);
                quality_details.insert(
                    "maximumSizeGB".into(),
                    json!(current_max.min(maximum / (1024.0_f64.powi(3)))),
                );
            }
        }
    }
    let delays = item.get("_releaseDelays").cloned().unwrap_or(json!({}));
    let (delay, ready) = release_timing::evaluate(release, &delays, None);
    let grace_hours = item
        .get("_releaseGraceHours")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if let Some(reason) = release_timing::pre_release_reason(release, item, unit, grace_hours, None) {
        reasons.push(reason);
    }
    let (language_reasons, language_score, language_info) = assess_language(release, item, unit);
    reasons.extend(language_reasons.iter().cloned());
    score += language_score as f64;
    score += release_profile_score;
    let mut timing = Map::new();
    if let Some(delay_text) = delay {
        if reasons.is_empty() {
            timing.insert("timingHeld".into(), Value::Bool(true));
            if let Some(ready_at) = ready {
                timing.insert("eligibleAfter".into(), json!(ready_at));
            }
        }
        reasons.push(delay_text);
    }
    let mut result = Map::new();
    for (k, v) in timing {
        result.insert(k, v);
    }
    result.insert("eligible".into(), Value::Bool(reasons.is_empty()));
    result.insert("identityMatches".into(), Value::Bool(identity));
    result.insert(
        "selectable".into(),
        Value::Bool(identity && safe && language_reasons.is_empty()),
    );
    result.insert("reasons".into(), json!(reasons));
    result.insert("score".into(), json!(round_half_even(score) as i64));
    result.insert(
        "language".into(),
        language_info.unwrap_or(Value::Object(Map::new())),
    );
    result.insert("resolution".into(), json!(resolution));
    result.insert("size".into(), json!(size));
    result.insert("releaseProfileScore".into(), json!(release_profile_score));
    for (k, v) in quality_details {
        result.insert(k, v);
    }
    if matches!(kind, "book" | "audiobook") {
        if let Some(evidence) = reading_evidence {
            result.insert("reading".into(), evidence);
        }
    }
    Value::Object(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_matches_python() {
        assert_eq!(normalize("Café: The Movie (2020)"), "cafe the movie 2020");
        assert_eq!(normalize("  The.Matrix.1999.1080p.BluRay  "), "the matrix 1999 1080p bluray");
        assert_eq!(normalize("Amélie—Édition"), "amelieedition");
    }

    #[test]
    fn now_is_rfc3339_utc() {
        let stamp = now();
        assert!(is_re(&re(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}\+00:00$"), &stamp), "{stamp}");
    }

    #[test]
    fn movie_assessment() {
        let item = json!({
            "kind": "movie", "title": "Dune", "aliases": [], "year": 2021,
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080, 720],
                          "targetSizeGB": [18, 20], "fallbackTargetSizeGB": [6, 14]}
        });
        let unit = json!({});
        let release = json!({"title": "Dune.2021.1080p.BluRay.x264-GRP", "size": 19 * 1024 * 1024 * 1024_i64, "protocol": "torrent", "seeders": 5});
        let result = assess(&release, &item, &unit, None);
        assert!(result["identityMatches"].as_bool().unwrap());
        assert!(result["eligible"].as_bool().unwrap(), "{result}");
        assert!(result["selectable"].as_bool().unwrap());
        assert_eq!(result["resolution"], 1080);
        assert_eq!(result["score"], 310); // 100 size fit + 200 preferred resolution + 10 BluRay
        // Wrong year and title.
        let bad = assess(&json!({"title": "Dune.1984.1080p.BluRay.x264-GRP", "size": 100}), &item, &unit, None);
        assert!(!bad["identityMatches"].as_bool().unwrap());
        assert_eq!(bad["reasons"], json!(["Movie year is missing or different"]));
        // Unsafe release.
        let cam = assess(&json!({"title": "Dune.2021.HDCAM.x264", "size": 100}), &item, &unit, None);
        assert!(!cam["selectable"].as_bool().unwrap());
        assert!(cam["reasons"].as_array().unwrap().iter().any(|r| r == "Unsafe or low-quality release"));
    }

    #[test]
    fn video_title_must_appear_at_release_start() {
        let item = json!({"kind":"tv","title":"Sweetpea","aliases":[],"year":2024});
        let unit = json!({"season":1,"episode":1});
        let wrong = assess(
            &json!({"title":"Pajanimals.S01E05.Happy.Birthday.Sweetpea.Sue.720p.WEB-DL","size":100}),
            &item,
            &unit,
            None,
        );
        assert!(!wrong["identityMatches"].as_bool().unwrap(), "{wrong}");
        assert!(wrong["reasons"].as_array().unwrap().iter().any(|r| r == "Title does not match"));
        let right = assess(
            &json!({"title":"Sweetpea.2024.S01E01.1080p.WEB-DL","size":100}),
            &item,
            &unit,
            None,
        );
        assert!(right["identityMatches"].as_bool().unwrap(), "{right}");
        let prefixed = assess(
            &json!({"title":"[SubsPlease] Sweetpea S01E01 (1080p)","size":100}),
            &item,
            &unit,
            None,
        );
        assert!(prefixed["identityMatches"].as_bool().unwrap(), "{prefixed}");
    }

    #[test]
    fn book_assessment() {
        let item = json!({"kind": "book", "title": "Dune", "aliases": [], "authors": ["Frank Herbert"], "isbn": ["9780441013593"]});
        let result = assess(&json!({"title": "Dune - Frank Herbert [EPUB]", "size": 1_000_000}), &item, &json!({}), None);
        assert!(result["identityMatches"].as_bool().unwrap());
        assert!(result["eligible"].as_bool().unwrap(), "{result}");
        assert_eq!(result["score"], 60);
        assert_eq!(result["reading"]["formats"], json!(["epub"]));
        let mobi = assess(&json!({"title": "Dune - Frank Herbert [MOBI]", "size": 1_000_000}), &item, &json!({}), None);
        assert!(!mobi["selectable"].as_bool().unwrap());
        assert!(mobi["reasons"].as_array().unwrap().contains(&json!("This reading format is not supported yet")));
    }

    #[test]
    fn native_profile_custom_formats_score_and_do_not_reject() {
        let base = json!({
            "kind": "movie", "title": "Dune", "aliases": [], "year": 2021,
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080, 720],
                          "targetSizeGB": [18, 20], "fallbackTargetSizeGB": [6, 14]}
        });
        let release = json!({"title": "Dune.2021.1080p.WEB-DL.x265-GRP", "size": 8 * 1024 * 1024 * 1024u64});
        let plain = assess(&release, &base, &json!({}), None);
        assert!(plain["eligible"].as_bool().unwrap(), "{plain}");
        let mut scored_item = base.clone();
        scored_item["_quality"]["formats"] = json!([{
            "id": "custom:1", "name": "x265", "score": 40,
            "specifications": [{"implementation": "ReleaseTitleSpecification", "negate": false,
                                 "required": false, "fields": {"value": "(?i)\\bx265\\b"}}]
        }]);
        let scored = assess(&release, &scored_item, &json!({}), None);
        assert_eq!(scored["customFormatScore"], json!(40), "{scored}");
        assert_eq!(scored["customFormats"][0]["name"], json!("x265"));
        assert_eq!(
            scored["score"].as_i64().unwrap(),
            plain["score"].as_i64().unwrap() + 40
        );
        // Other media keeps the profile untouched and gains nothing.
        let other = assess(&json!({"title": "Dune.2021.1080p.WEB-DL.x265-GRP", "size": 100}), &base, &json!({}), None);
        assert!(other.get("customFormatScore").is_none());
    }

    #[test]
    fn release_profiles_reject_and_score_releases() {
        let item = json!({
            "kind": "book", "title": "Dune", "aliases": [], "authors": ["Frank Herbert"],
            "_releaseProfiles": [{
                "name": "Books", "mustContain": ["epub"], "mustNotContain": ["sample"],
                "preferred": [{"word": "retail", "score": 25}], "indexers": [], "tags": []
            }]
        });
        let rejected = assess(
            &json!({"title": "Dune - Frank Herbert [EPUB] sample", "size": 1_000_000}),
            &item,
            &json!({}),
            None,
        );
        assert!(!rejected["eligible"].as_bool().unwrap(), "{rejected}");
        assert!(!rejected["selectable"].as_bool().unwrap(), "{rejected}");
        assert!(rejected["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap_or("").contains("release-profile")));
        let accepted = assess(
            &json!({"title": "Dune - Frank Herbert retail [EPUB]", "size": 1_000_000}),
            &item,
            &json!({}),
            None,
        );
        assert!(accepted["eligible"].as_bool().unwrap(), "{accepted}");
        assert_eq!(accepted["releaseProfileScore"], 25.0);
        assert_eq!(accepted["score"], 85); // 60 reading + 25 preferred word
    }

    #[test]
    fn pre_release_grace_controls_rejection() {
        let air = 1767571200.0_f64; // 2026-01-05T00:00:00Z
        let release = json!({
            "title": "Show.S01E01.720p.WEB-DL", "size": 500_000_000,
            "protocol": "usenet", "published": air - 2.0 * 3600.0
        });
        let unit = json!({"season": 1, "episode": 1, "airDate": "2026-01-05"});
        let strict = json!({
            "kind": "tv", "title": "Show", "aliases": [], "year": 2026,
            "_releaseGraceHours": 0.0
        });
        let strict_result = assess(&release, &strict, &unit, None);
        assert!(!strict_result["eligible"].as_bool().unwrap(), "{strict_result}");
        assert!(strict_result["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "Release was published before its air date"));
        let lenient = json!({
            "kind": "tv", "title": "Show", "aliases": [], "year": 2026,
            "_releaseGraceHours": 6.0
        });
        let lenient_result = assess(&release, &lenient, &unit, None);
        assert!(lenient_result["eligible"].as_bool().unwrap(), "{lenient_result}");
    }

    #[test]
    fn release_codec_recognises_h266_and_vvc() {
        assert_eq!(release_codec("Movie.2020.2160p.UHD.BluRay.H.266-GRP"), Some("H.266"));
        assert_eq!(release_codec("Movie.2020.2160p.UHD.BluRay.H266-GRP"), Some("H.266"));
        assert_eq!(release_codec("Movie.2020.2160p.UHD.BluRay.VVC-GRP"), Some("H.266"));
        assert_eq!(release_codec("Movie.2020.2160p.UHD.BluRay.H 266-GRP"), Some("H.266"));
        // Near-misses and existing codecs are not misread as H.266.
        assert_eq!(release_codec("Movie.2020.H26.1080p"), None);
        assert_eq!(release_codec("Movie.2020.H.26.1080p-GRP"), None);
        assert_eq!(release_codec("Movie.2020.H2660.1080p"), None);
        assert_eq!(release_codec("Movie.2020.1080p.BluRay.x265-GRP"), Some("H.265"));
        assert_eq!(release_codec("Movie.2020.1080p.BluRay.HEVC-GRP"), Some("H.265"));
        assert_eq!(release_codec("Movie.2020.1080p.BluRay.x264-GRP"), Some("H.264"));
        assert_eq!(release_codec("Dune.2021.1080p.BluRay-GRP"), None);
    }

    #[test]
    fn h266_release_scores_like_h265_and_encore_edition_is_assessed() {
        let item = json!({
            "kind": "movie", "title": "Dune", "aliases": [], "year": 2021,
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080, 720],
                          "targetSizeGB": [18, 20], "fallbackTargetSizeGB": [6, 14]}
        });
        let unit = json!({});
        let size = 19 * 1024 * 1024 * 1024_i64;
        let score = |title: &str| {
            let release = json!({"title": title, "size": size, "protocol": "torrent", "seeders": 5});
            let result = assess(&release, &item, &unit, None);
            assert!(result["eligible"].as_bool().unwrap(), "{result}");
            result["score"].as_i64().unwrap()
        };
        // 100 size fit + 200 preferred resolution + 10 BluRay + 5 H.26x codec.
        assert_eq!(score("Dune.2021.1080p.BluRay.x265-GRP"), 315);
        assert_eq!(score("Dune.2021.1080p.BluRay.H.266-GRP"), 315);
        assert_eq!(score("Dune.2021.1080p.BluRay.H266-GRP"), 315);
        assert_eq!(score("Dune.2021.1080p.BluRay.VVC-GRP"), 315);
        // x264 and the h26 near-miss get neither the H.265 nor the H.266 bonus.
        assert_eq!(score("Dune.2021.1080p.BluRay.x264-GRP"), 310);
        assert_eq!(score("Dune.2021.1080p.BluRay.H26-GRP"), 310);

        let encore_item = json!({
            "kind": "movie", "title": "Dune", "aliases": [], "year": 2021,
            "_requestOptions": {"edition": "encore"},
            "_quality": {"preferredResolution": 1080, "allowedResolutions": [1080, 720],
                          "targetSizeGB": [18, 20], "fallbackTargetSizeGB": [6, 14]}
        });
        let wanted = assess(
            &json!({"title": "Dune.2021.Encore.1080p.BluRay.H.266-GRP", "size": size, "protocol": "torrent", "seeders": 5}),
            &encore_item,
            &unit,
            None,
        );
        assert!(wanted["identityMatches"].as_bool().unwrap(), "{wanted}");
        assert!(wanted["eligible"].as_bool().unwrap(), "{wanted}");
        let plain = assess(
            &json!({"title": "Dune.2021.1080p.BluRay.H.266-GRP", "size": size, "protocol": "torrent", "seeders": 5}),
            &encore_item,
            &unit,
            None,
        );
        assert!(!plain["identityMatches"].as_bool().unwrap(), "{plain}");
        assert!(plain["reasons"].as_array().unwrap().iter().any(|r| r == "The requested movie edition is not confirmed"));
    }
}
