//! Per-account request language snapshots and release language evidence.
//! Mirrors Python `languages.py` (pure parts; preferences live in admin.rs).

use fancy_regex::Regex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;


pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("tr", "Turkish"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("ro", "Romanian"),
    ("hu", "Hungarian"),
    ("he", "Hebrew"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("id", "Indonesian"),
    ("el", "Greek"),
    ("fa", "Persian"),
    ("bn", "Bengali"),
    ("ta", "Tamil"),
];

const ALIASES: &[(&str, &str)] = &[
    ("eng", "en"), ("spa", "es"), ("fre", "fr"), ("fra", "fr"), ("ger", "de"), ("deu", "de"),
    ("ita", "it"), ("por", "pt"), ("dut", "nl"), ("nld", "nl"), ("pol", "pl"), ("rus", "ru"),
    ("ukr", "uk"), ("jpn", "ja"), ("jap", "ja"), ("kor", "ko"), ("chi", "zh"), ("zho", "zh"),
    ("cmn", "zh"), ("yue", "zh"), ("ara", "ar"), ("hin", "hi"), ("tur", "tr"), ("swe", "sv"),
    ("nor", "no"), ("nob", "no"), ("nb", "no"), ("nno", "no"), ("nn", "no"), ("dan", "da"),
    ("fin", "fi"), ("cze", "cs"), ("ces", "cs"), ("rum", "ro"), ("ron", "ro"), ("hun", "hu"),
    ("heb", "he"), ("tha", "th"), ("vie", "vi"), ("ind", "id"), ("gre", "el"), ("ell", "el"),
    ("per", "fa"), ("fas", "fa"), ("ben", "bn"), ("tam", "ta"),
];

pub fn language(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    let lowered = value.trim().to_lowercase().replace('_', "-");
    let primary = lowered.split('-').next().unwrap_or("");
    if LANGUAGES.iter().any(|(c, _)| *c == primary) {
        return Some(primary.to_string());
    }
    if let Some((_, code)) = ALIASES.iter().find(|(a, _)| *a == primary) {
        return Some(code.to_string());
    }
    for (code, name) in LANGUAGES {
        if name.to_lowercase() == primary {
            return Some(code.to_string());
        }
    }
    None
}

pub fn browser_language(header: &str) -> Option<String> {
    let truncated: String = header.chars().take(1000).collect();
    let mut candidates: Vec<(f64, i64, String)> = Vec::new();
    for (index, part) in truncated.split(',').enumerate() {
        let pieces: Vec<&str> = part.trim().split(';').collect();
        let code = language(&Value::String(pieces[0].to_string()));
        let mut quality = 1.0_f64;
        let mut bad = false;
        for p in &pieces[1..] {
            let p = p.trim();
            if let Some(rest) = p.strip_prefix("q=") {
                match rest.parse::<f64>() {
                    Ok(q) if q.is_finite() => quality = q,
                    _ => {
                        bad = true;
                        break;
                    }
                }
            }
        }
        if bad {
            continue;
        }
        if let Some(code) = code {
            if quality > 0.0 && quality <= 1.0 {
                candidates.push((quality, -(index as i64), code));
            }
        }
    }
    candidates
        .into_iter()
        .max_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        })
        .map(|(_, _, code)| code)
}

fn names_map() -> &'static BTreeMap<String, String> {
    static NAMES: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut map = BTreeMap::new();
        for (code, name) in LANGUAGES {
            map.insert(code.to_string(), code.to_string());
            map.insert(name.to_lowercase(), code.to_string());
        }
        for (alias, code) in ALIASES {
            map.insert(alias.to_string(), code.to_string());
        }
        map
    })
}

fn codes_of(value: Option<&Value>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let items: Vec<Value> = match value {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other.clone()],
    };
    for v in items {
        let lang = if let Some(obj) = v.as_object() {
            let pick = obj
                .get("iso6391")
                .filter(|x| !x.is_null())
                .or_else(|| obj.get("code").filter(|x| !x.is_null()))
                .or_else(|| obj.get("name").filter(|x| !x.is_null()));
            pick.and_then(language)
        } else {
            language(&v)
        };
        if let Some(l) = lang {
            out.insert(l);
        }
    }
    out
}

fn esc_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Python `languages.release_languages(release, titles)`.
pub fn release_languages(release: &Value, titles: &[String]) -> (BTreeSet<String>, BTreeSet<String>) {
    let audio_source = release
        .get("languages")
        .filter(|v| truthy(v))
        .or_else(|| release.get("language"));
    let mut audio = codes_of(audio_source);
    let mut subs = codes_of(release.get("subtitleLanguages"));
    let mut title = release
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let word_re = Regex::new(r"\w+").unwrap();
    for known in titles {
        let words: Vec<String> = word_re
            .find_iter(&known.to_lowercase())
            .filter_map(Result::ok)
            .map(|m| known.to_lowercase()[m.start()..m.end()].to_string())
            .collect();
        if words.is_empty() {
            continue;
        }
        let pattern = format!(
            r"(?<!\w){}(?!\w)",
            words
                .iter()
                .map(|w| esc_regex(w))
                .collect::<Vec<_>>()
                .join(r"[\W_]+")
        );
        if let Ok(rx) = Regex::new(&pattern) {
            title = rx.replace_all(&title, " ").into_owned();
        }
    }
    let names = names_map();
    for (token, code) in names {
        let pattern = format!(
            r"(?<![a-z]){}[ ._-]*(?:sub(?:title)?s?|srt|vtt)(?![a-z])",
            esc_regex(token)
        );
        if let Ok(rx) = Regex::new(&pattern) {
            if rx.is_match(&title).unwrap_or(false) {
                subs.insert(code.clone());
            }
        }
    }
    let alternation = names
        .keys()
        .map(|k| esc_regex(k))
        .collect::<Vec<_>>()
        .join("|");
    let stripped_pattern = format!(
        r"(?<![a-z])(?:{alternation})[ ._-]*(?:sub(?:title)?s?|srt|vtt)(?![a-z])"
    );
    let mut stripped = title.clone();
    if let Ok(rx) = Regex::new(&stripped_pattern) {
        stripped = rx.replace_all(&title, " ").into_owned();
    }
    for (token, code) in names {
        if token.chars().count() == 2 {
            continue;
        }
        let pattern = format!(r"(?<![a-z]){}(?![a-z])", esc_regex(token));
        if let Ok(rx) = Regex::new(&pattern) {
            if rx.is_match(&stripped).unwrap_or(false) {
                audio.insert(code.clone());
            }
        }
    }
    (audio, subs)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Policy snapshot as produced by Python `LanguagePreferences.policy`.
pub fn policy_value(language: &str, foreign_audio: &str) -> Value {
    let mut map = Map::new();
    map.insert("language".into(), Value::String(language.to_string()));
    map.insert("foreignAudio".into(), Value::String(foreign_audio.to_string()));
    Value::Object(map)
}

pub fn policy_key(policy: Option<&Value>) -> String {
    match policy {
        Some(p) if truthy(p) => format!(
            "{}:{}",
            p.get("language").and_then(Value::as_str).unwrap_or(""),
            p.get("foreignAudio").and_then(Value::as_str).unwrap_or("")
        ),
        _ => String::new(),
    }
}

/// Python `languages.assess_language(release, item, unit)`.
pub fn assess_language(release: &Value, item: &Value, unit: &Value) -> (Vec<String>, i64, Option<Value>) {
    let policy = unit
        .get("_language")
        .filter(|v| truthy(v))
        .or_else(|| item.get("_language").filter(|v| truthy(v)));
    let policy = match policy {
        Some(p) => p,
        None => return (Vec::new(), 0, None),
    };
    let preferred = policy.get("language").and_then(Value::as_str).unwrap_or("").to_string();
    let original = language(item.get("language").unwrap_or(&Value::Null));
    let foreign = original.as_ref().map(|o| *o != preferred).unwrap_or(false);
    let mut titles: Vec<String> = Vec::new();
    if let Some(t) = item.get("title").and_then(Value::as_str) {
        titles.push(t.to_string());
    }
    if let Some(Value::Array(aliases)) = item.get("aliases") {
        for a in aliases {
            if let Some(s) = a.as_str() {
                titles.push(s.to_string());
            }
        }
    }
    let (audio, subs) = release_languages(release, &titles);
    let mut reasons: Vec<String> = Vec::new();
    let mut score = 0i64;
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let mode = policy.get("foreignAudio").and_then(Value::as_str).unwrap_or("dual");
    if ["movie", "tv", "anime"].contains(&kind) {
        let required = if foreign && mode != "dubbed" {
            original.clone().unwrap_or_default()
        } else {
            preferred.clone()
        };
        if !audio.is_empty() && !audio.contains(&required) {
            reasons.push("Audio does not match the request language preference".into());
        }
        if foreign {
            if !subs.is_empty() && !subs.contains(&preferred) {
                reasons.push("Subtitles do not match the request language".into());
            }
            if subs.contains(&preferred) {
                score += 35;
            }
            if original.as_ref().map(|o| audio.contains(o)).unwrap_or(false) {
                score += 20;
            }
            if mode == "dual"
                && original.as_ref().map(|o| audio.contains(o)).unwrap_or(false)
                && audio.contains(&preferred)
            {
                score += 70;
            }
            if mode == "dubbed" && audio.contains(&preferred) {
                score += 70;
            }
        } else if audio.contains(&preferred) {
            score += 40;
        }
    } else {
        if !audio.is_empty() && !audio.contains(&preferred) {
            reasons.push("Reading or audio edition is in a different language".into());
        }
        if audio.is_empty() && Some(preferred.clone()) != language(item.get("language").unwrap_or(&Value::Null)) {
            reasons.push("The requested edition language is not confirmed".into());
        }
        if audio.contains(&preferred) {
            score += 60;
        }
    }
    let mut summary = Map::new();
    summary.insert("preferred".into(), Value::String(preferred));
    summary.insert("foreignAudio".into(), Value::String(mode.to_string()));
    summary.insert(
        "audio".into(),
        Value::Array(audio.into_iter().map(Value::String).collect()),
    );
    summary.insert(
        "subtitles".into(),
        Value::Array(subs.into_iter().map(Value::String).collect()),
    );
    summary.insert("verified".into(), Value::Bool(false));
    (reasons, score, Some(Value::Object(summary)))
}

/// Python `languages.verify_streams(streams, item)`; Err carries the refusal message.
pub fn verify_streams(streams: &[Value], item: &Value) -> Result<(), String> {
    let policy = match item.get("_language").filter(|v| truthy(v)) {
        Some(p) => p,
        None => return Ok(()),
    };
    let preferred = policy.get("language").and_then(Value::as_str).unwrap_or("").to_string();
    let original = language(item.get("language").unwrap_or(&Value::Null));
    let foreign = original.as_ref().map(|o| *o != preferred).unwrap_or(false);
    let mut audio: BTreeSet<String> = BTreeSet::new();
    let mut subs: BTreeSet<String> = BTreeSet::new();
    for s in streams {
        let tag = s
            .get("tags")
            .and_then(|t| t.get("language"))
            .cloned()
            .unwrap_or(Value::Null);
        let lang = language(&tag);
        match s.get("codec_type").and_then(Value::as_str) {
            Some("audio") => {
                if let Some(l) = lang {
                    audio.insert(l);
                }
            }
            Some("subtitle") => {
                if let Some(l) = lang {
                    subs.insert(l);
                }
            }
            _ => {}
        }
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let is_video = ["movie", "tv", "anime"].contains(&kind);
    let mode = policy.get("foreignAudio").and_then(Value::as_str).unwrap_or("dual");
    let required = if foreign && mode != "dubbed" && is_video {
        original.clone().unwrap_or_default()
    } else {
        preferred.clone()
    };
    if !audio.is_empty() && !audio.contains(&required) {
        return Err("Downloaded audio is in a different language".into());
    }
    if let Some(Value::Array(extra)) = item.get("_externalSubtitles") {
        for e in extra {
            if let Some(s) = e.as_str() {
                subs.insert(s.to_string());
            }
        }
    }
    if foreign && is_video && !subs.contains(&preferred) {
        return Err("Subtitles in the request language could not be verified".into());
    }
    if audio.is_empty() && Some(required.clone()) != original {
        return Err("The requested audio language could not be verified".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn language_normalisation() {
        assert_eq!(language(&json!("en-US")), Some("en".into()));
        assert_eq!(language(&json!("ENG")), Some("en".into()));
        assert_eq!(language(&json!("Spanish")), Some("es".into()));
        assert_eq!(language(&json!("fra")), Some("fr".into()));
        assert_eq!(language(&json!("xx")), None);
        assert_eq!(language(&json!(3)), None);
    }

    #[test]
    fn browser_preference() {
        assert_eq!(browser_language("fr-CA,fr;q=0.9,en;q=0.8"), Some("fr".into()));
        assert_eq!(browser_language("en;q=0.5,de;q=0.9"), Some("de".into()));
        assert_eq!(browser_language(""), None);
        assert_eq!(browser_language("en;q=0"), None);
        assert_eq!(browser_language("xx, yy"), None);
    }

    #[test]
    fn release_language_evidence() {
        let (a, s) = release_languages(
            &json!({"title": "Movie.2020.French.1080p"}), &[]);
        assert!(a.contains("fr"));
        assert!(s.is_empty());
        let (a, s) = release_languages(
            &json!({"title": "Movie.2020.1080p", "languages": [{"iso6391": "eng"}], "subtitleLanguages": ["Spanish"]}), &[]);
        assert!(a.contains("en") && !a.contains("es"));
        assert!(s.contains("es"));
        let (a, s) = release_languages(&json!({"title": "Movie.English.1080p"}), &[]);
        assert!(a.contains("en"));
        assert!(s.is_empty());
        let (_a, s) = release_languages(&json!({"title": "Movie.German.Subs.1080p"}), &[]);
        assert!(s.contains("de"));
        // "It" must not be read as Italian audio.
        let (a, _) = release_languages(&json!({"title": "It.2017.1080p"}), &[]);
        assert!(!a.contains("it"));
        // Known titles are stripped before title parsing.
        let (a, _) = release_languages(&json!({"title": "French.Cuisine.2020.1080p"}), &["French Cuisine".to_string()]);
        assert!(!a.contains("fr"));
    }

    #[test]
    fn assess_and_verify() {
        let item = json!({"title": "Movie", "aliases": [], "language": "fr", "kind": "movie",
            "_language": {"language": "en", "foreignAudio": "dual"}});
        let (reasons, score, summary) = assess_language(&json!({"title": "Movie.2020.FRENCH.ENGLISH.1080p"}), &item, &json!({}));
        assert!(reasons.is_empty());
        assert_eq!(score, 90); // original audio (+20) and dual audio (+70)
        assert_eq!(summary.unwrap()["preferred"], json!("en"));

        let ok_streams = vec![
            json!({"codec_type": "audio", "tags": {"language": "fre"}}),
            json!({"codec_type": "audio", "tags": {"language": "eng"}}),
        ];
        assert_eq!(
            verify_streams(&ok_streams, &item).unwrap_err(),
            "Subtitles in the request language could not be verified"
        );
        let mut with_subs = item.clone();
        with_subs["_externalSubtitles"] = json!(["en"]);
        assert!(verify_streams(&ok_streams, &with_subs).is_ok());
        let bad = vec![json!({"codec_type": "audio", "tags": {"language": "eng"}})];
        assert_eq!(
            verify_streams(&bad, &item).unwrap_err(),
            "Downloaded audio is in a different language"
        );
    }
}
