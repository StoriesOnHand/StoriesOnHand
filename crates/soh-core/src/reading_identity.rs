//! Native work/edition evidence and reading profiles. Mirrors Python
//! `reading_identity.py`. Unknown evidence never becomes a verified identifier
//! or a complete recording.

use std::collections::{BTreeMap, BTreeSet};

use fancy_regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::languages::language;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid static regex")
}

fn is_re(rx: &Regex, text: &str) -> bool {
    rx.is_match(text).unwrap_or(false)
}

/// Python `reading_identity.words`.
pub fn words(value: &str) -> String {
    let folded: String = value.nfkd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase();
    let mut out = String::new();
    let mut pending_space = false;
    for c in folded.chars() {
        if c.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else {
            pending_space = true;
        }
    }
    out
}

pub fn isbn(value: &Value) -> Option<String> {
    let raw = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let upper = raw.to_uppercase();
    let upper = upper.strip_prefix("URN:ISBN:").unwrap_or(&upper);
    let cleaned: String = upper.chars().filter(|c| c.is_ascii_digit() || *c == 'X').collect();
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() == 10 && chars[..9].iter().all(|c| c.is_ascii_digit()) && (chars[9].is_ascii_digit() || chars[9] == 'X') {
        let sum: i64 = chars
            .iter()
            .enumerate()
            .map(|(i, c)| (10 - i as i64) * if *c == 'X' { 10 } else { c.to_digit(10).unwrap() as i64 })
            .sum();
        if sum % 11 != 0 {
            return None;
        }
        let base = format!("978{}", chars[..9].iter().collect::<String>());
        let check: i64 = base
            .chars()
            .enumerate()
            .map(|(i, c)| c.to_digit(10).unwrap() as i64 * if i % 2 == 0 { 1 } else { 3 })
            .sum();
        return Some(format!("{base}{}", (-check).rem_euclid(10)));
    }
    if chars.len() == 13
        && chars.iter().all(|c| c.is_ascii_digit())
        && (cleaned.starts_with("978") || cleaned.starts_with("979"))
    {
        let sum: i64 = chars
            .iter()
            .enumerate()
            .map(|(i, c)| c.to_digit(10).unwrap() as i64 * if i % 2 == 0 { 1 } else { 3 })
            .sum();
        return if sum % 10 == 0 { Some(cleaned) } else { None };
    }
    None
}

pub fn identifiers(value: &Value) -> BTreeSet<String> {
    let values: Vec<Value> = match value {
        Value::Array(a) => a.clone(),
        Value::Null => vec![Value::Null],
        other => vec![other.clone()],
    };
    values.iter().filter_map(isbn).collect()
}

fn person_parts(value: &Value) -> Vec<String> {
    let mut text = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.matches(',').count() == 1 {
        let (surname, given) = text.split_once(',').unwrap();
        text = format!("{given} {surname}");
    }
    words(&text).split_whitespace().map(str::to_string).collect()
}

/// Python `reading_identity.person_matches`.
pub fn person_matches(expected: &Value, actual: &Value) -> bool {
    let a = person_parts(expected);
    let mut b = person_parts(actual);
    if !a.is_empty() && !b.is_empty() && a[a.len() - 1] != b[b.len() - 1] && a[a.len() - 1] == b[0] {
        b.rotate_left(1);
    }
    if a.is_empty() || b.is_empty() || a[a.len() - 1] != b[b.len() - 1] {
        return false;
    }
    if a.len() == 1 || b.len() == 1 {
        return a == b;
    }
    if a[..a.len() - 1].iter().all(|t| t.chars().count() == 1)
        && a[..a.len() - 1].concat() == b[..b.len() - 1].concat()
    {
        return true;
    }
    a[..a.len() - 1].iter().zip(b[..b.len() - 1].iter()).all(|(x, y)| {
        x == y
            || (x.chars().count() == 1 && y.starts_with(x.as_str()))
            || (y.chars().count() == 1 && x.starts_with(y.as_str()))
    })
}

/// Python `reading_identity.author_in_release`.
pub fn author_in_release(author: &Value, title: &str) -> bool {
    let tokens: Vec<String> = words(title).split_whitespace().map(str::to_string).collect();
    let name: Vec<String> = person_parts(author);
    if name.is_empty() {
        return false;
    }
    if name.len() == 1 {
        return tokens.iter().any(|t| *t == name[0]);
    }
    for (i, token) in tokens.iter().enumerate() {
        if *token != name[name.len() - 1] {
            continue;
        }
        let mut candidates: Vec<String> = Vec::new();
        for length in 1..name.len() {
            let lo = i.saturating_sub(length);
            candidates.push(tokens[lo..=i].join(" "));
        }
        let end = (i + name.len()).min(tokens.len());
        let mut tail: Vec<String> = tokens[i + 1..end].to_vec();
        tail.push(token.clone());
        candidates.push(tail.join(" "));
        if candidates
            .iter()
            .any(|c| person_matches(author, &Value::String(c.clone())))
        {
            return true;
        }
    }
    false
}

/// Python `reading_identity.wanted`.
pub fn wanted(item: &Value) -> Map<String, Value> {
    match item.get("wantedEdition") {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    }
}

pub fn requested_isbns(item: &Value) -> BTreeSet<String> {
    let edition = wanted(item);
    if !edition.is_empty() {
        identifiers(edition.get("isbn").unwrap_or(&json!([])))
    } else {
        identifiers(item.get("isbn").unwrap_or(&json!([])))
    }
}

/// Python `reading_identity.formats`.
pub fn formats(title: &str) -> Vec<&'static str> {
    let folded = title.to_lowercase();
    ["epub", "pdf", "cbz", "m4b", "mp3", "flac"]
        .into_iter()
        .filter(|fmt| is_re(&re(&format!(r"(?<!\w){fmt}(?!\w)")), &folded))
        .collect()
}

pub const DEFAULTS_BOOK: &[(&str, &str)] = &[("epub", "epub"), ("pdf", "pdf")];
pub const DEFAULTS_AUDIO: &[(&str, &str)] = &[("m4b", "m4b"), ("mp3", "mp3"), ("flac", "flac")];

fn default_profile(kind: &str) -> Value {
    if kind == "audiobook" {
        json!({"formats": ["m4b", "mp3", "flac"], "maximumGB": 8, "allowAbridged": false,
               "production": "standard", "convertM4b": false})
    } else {
        json!({"formats": ["epub", "pdf"], "maximumGB": 2})
    }
}

pub struct EditionRequests {
    conn: Connection,
}

impl EditionRequests {
    pub fn new(conn: Connection) -> Result<Self, String> {
        conn.execute(
            "CREATE TABLE IF NOT EXISTS request_reading_edition(request_id INTEGER PRIMARY KEY \
             REFERENCES request(id) ON DELETE CASCADE,definition TEXT NOT NULL)",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    pub fn get(&self, request_id: i64) -> Result<Value, String> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT definition FROM request_reading_edition WHERE request_id=?",
                params![request_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match raw {
            Some(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
            None => Ok(json!({})),
        }
    }

    pub fn save(&mut self, request_id: i64, body: &Value, commit: bool) -> Result<Value, String> {
        let obj = body
            .as_object()
            .ok_or_else(|| "Check the edition preferences.".to_string())?;
        let allowed = ["isbn", "narrators", "production", "durationSeconds", "trackCount"];
        if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
            return Err("Check the edition preferences.".to_string());
        }
        let mut definition = Map::new();
        for key in ["isbn", "narrators"] {
            let values = obj.get(key).cloned().unwrap_or(json!([]));
            let list = match values {
                Value::Array(a) if a.len() <= 8 => a,
                _ => return Err("Check the edition identifiers or narrators.".to_string()),
            };
            let mut cleaned: Vec<String> = Vec::new();
            for v in &list {
                let s = match v.as_str() {
                    Some(s) if !s.trim().is_empty() && s.chars().count() <= 150 => s,
                    _ => return Err("Check the edition identifiers or narrators.".to_string()),
                };
                cleaned.push(s.to_string());
            }
            if key == "isbn" {
                if list.iter().any(|v| match v.as_str() {
                    Some(s) => isbn(&Value::String(s.to_string())).is_none(),
                    None => true,
                }) {
                    return Err("Enter a valid ISBN-10 or ISBN-13.".to_string());
                }
                let mut set = identifiers(&Value::Array(list.clone()));
                let sorted: Vec<String> = set.drain_filter_compat();
                if !sorted.is_empty() {
                    definition.insert("isbn".into(), json!(sorted));
                }
            } else {
                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                for s in cleaned {
                    let trimmed = s.trim().to_string();
                    if seen.insert(trimmed.clone()) {
                        out.push(trimmed);
                    }
                }
                if !out.is_empty() {
                    definition.insert("narrators".into(), json!(out));
                }
            }
        }
        if let Some(production) = obj.get("production") {
            if truthy(production) {
                let p = production.as_str().unwrap_or("");
                if !["standard", "dramatized", "any"].contains(&p) {
                    return Err("Choose a recording type.".to_string());
                }
                definition.insert("production".into(), Value::String(p.to_string()));
            }
        }
        for (key, maximum) in [("durationSeconds", 7 * 86400), ("trackCount", 300)] {
            if let Some(value) = obj.get(key) {
                match value {
                    Value::Number(n) if (n.is_i64() || n.is_u64()) => {
                        let v = n.as_i64().unwrap_or(0);
                        if !(1..=maximum).contains(&v) {
                            return Err("Check the recording duration or track count.".to_string());
                        }
                        definition.insert(key.into(), json!(v));
                    }
                    _ => return Err("Check the recording duration or track count.".to_string()),
                }
            }
        }
        let result = Value::Object(definition);
        if commit {
            let tx = self.conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO request_reading_edition VALUES(?,?) ON CONFLICT(request_id) \
                 DO UPDATE SET definition=excluded.definition",
                params![request_id, serde_json::to_string(&result).unwrap()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        } else {
            self.conn
                .execute(
                    "INSERT INTO request_reading_edition VALUES(?,?) ON CONFLICT(request_id) \
                     DO UPDATE SET definition=excluded.definition",
                    params![request_id, serde_json::to_string(&result).unwrap()],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(result)
    }

    pub fn scope(&self, request_id: i64) -> Result<String, String> {
        let edition = self.get(request_id)?;
        if match &edition {
            Value::Object(o) => o.is_empty(),
            _ => true,
        } {
            return Ok(String::new());
        }
        let sorted = sort_json(&edition);
        let mut hasher = Sha256::new();
        hasher.update(sorted.as_bytes());
        let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok(format!("reading:{hex}"))
    }
}

trait DrainCompat {
    fn drain_filter_compat(&mut self) -> Vec<String>;
}

impl DrainCompat for BTreeSet<String> {
    fn drain_filter_compat(&mut self) -> Vec<String> {
        self.iter().cloned().collect()
    }
}

/// Python `json.dumps(..., sort_keys=True)` default separators `", "` and `": "`.
fn sort_json(value: &Value) -> String {
    match value {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}: {}",
                        serde_json::to_string(k).unwrap(),
                        sort_json(&o[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(sort_json).collect::<Vec<_>>().join(", ")
        ),
        other => {
            let rendered = serde_json::to_string(other).unwrap();
            rendered
                .chars()
                .map(|c| {
                    if (c as u32) < 0x80 {
                        c.to_string()
                    } else {
                        let mut buf = [0u16; 2];
                        c.encode_utf16(&mut buf)
                            .iter()
                            .map(|u| format!("\\u{:04x}", u))
                            .collect::<String>()
                    }
                })
                .collect()
        }
    }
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

pub struct ReadingProfiles<'a> {
    conn: &'a mut Connection,
}

impl<'a> ReadingProfiles<'a> {
    pub fn new(conn: &'a mut Connection) -> Result<Self, String> {
        conn.execute(
            "CREATE TABLE IF NOT EXISTS reading_profile(kind TEXT PRIMARY KEY,definition TEXT NOT NULL)",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { conn })
    }

    pub fn all(&self) -> Result<Value, String> {
        let mut stored: BTreeMap<String, Value> = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare("SELECT kind,definition FROM reading_profile")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (kind, definition) = row.map_err(|e| e.to_string())?;
            stored.insert(kind, serde_json::from_str(&definition).map_err(|e| e.to_string())?);
        }
        let mut out = Map::new();
        for kind in ["book", "audiobook"] {
            let mut merged = default_profile(kind).as_object().cloned().unwrap_or_default();
            if let Some(Value::Object(overrides)) = stored.get(kind) {
                for (k, v) in overrides {
                    merged.insert(k.clone(), v.clone());
                }
            }
            out.insert(kind.to_string(), Value::Object(merged));
        }
        Ok(Value::Object(out))
    }

    pub fn save(&mut self, kind: &str, definition: &Value) -> Result<(), String> {
        let obj = definition
            .as_object()
            .ok_or_else(|| "Choose books or audiobooks.".to_string())?;
        if !["book", "audiobook"].contains(&kind) {
            return Err("Choose books or audiobooks.".to_string());
        }
        let defaults = default_profile(kind);
        let keys: BTreeSet<&String> = defaults.as_object().unwrap().keys().collect();
        let mut def = obj.clone();
        if kind == "audiobook" {
            let mut without_convert: BTreeSet<String> = keys.iter().map(|k| (*k).clone()).collect();
            without_convert.remove("convertM4b");
            let given: BTreeSet<String> = obj.keys().cloned().collect();
            if given == without_convert {
                let current = self.all()?;
                let convert = current[kind]["convertM4b"].clone();
                def.insert("convertM4b".into(), convert);
            }
        }
        let given: BTreeSet<String> = def.keys().cloned().collect();
        let expected: BTreeSet<String> = keys.iter().map(|k| (*k).clone()).collect();
        if given != expected {
            return Err("Check the reading profile settings.".to_string());
        }
        let allowed: Vec<&str> = if kind == "audiobook" {
            DEFAULTS_AUDIO.iter().map(|(f, _)| *f).collect()
        } else {
            DEFAULTS_BOOK.iter().map(|(f, _)| *f).collect()
        };
        let ordered = match def.get("formats") {
            Some(Value::Array(a)) if !a.is_empty() => a,
            _ => return Err("Choose supported formats in preference order.".to_string()),
        };
        let mut seen = BTreeSet::new();
        for f in ordered {
            match f.as_str() {
                Some(s) if allowed.contains(&s) && seen.insert(s.to_string()) => {}
                _ => return Err("Choose supported formats in preference order.".to_string()),
            }
        }
        let maximum = def.get("maximumGB").and_then(Value::as_f64);
        match maximum {
            Some(m) if (0.01..=32.0).contains(&m) && def.get("maximumGB").map(|v| !matches!(v, Value::Bool(_))).unwrap_or(false) => {}
            _ => return Err("Set a size limit between 0.01 and 32 GB.".to_string()),
        }
        if kind == "audiobook" {
            let abridged = def.get("allowAbridged");
            let production = def.get("production").and_then(Value::as_str).unwrap_or("");
            if !matches!(abridged, Some(Value::Bool(_))) || !["standard", "dramatized", "any"].contains(&production) {
                return Err("Choose the audiobook recording preference.".to_string());
            }
            let convert = match def.get("convertM4b") {
                Some(Value::Bool(b)) => *b,
                _ => return Err("Choose M4B as the preferred format before enabling conversion.".to_string()),
            };
            let first = ordered[0].as_str().unwrap_or("");
            if convert && first != "m4b" {
                return Err("Choose M4B as the preferred format before enabling conversion.".to_string());
            }
        }
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO reading_profile VALUES(?,?) ON CONFLICT(kind) DO UPDATE SET definition=excluded.definition",
            params![kind, serde_json::to_string(&Value::Object(def)).unwrap()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Python `reading_identity.assess_reading`.
pub fn assess_reading(release: &Value, item: &Value) -> Value {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("book");
    let mut profile = default_profile(kind).as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(overrides)) = item.get("_readingProfile") {
        for (k, v) in overrides {
            profile.insert(k.clone(), v.clone());
        }
    }
    let profile_formats: Vec<String> = profile
        .get("formats")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let edition = wanted(item);
    let title = release.get("title").and_then(Value::as_str).unwrap_or("");
    let text = words(title);
    let mut reasons: Vec<String> = Vec::new();
    let mut identity = true;
    let mut safe = true;
    let mut score = 0i64;
    let mut actual = identifiers(release.get("isbn").unwrap_or(&json!([])));
    let expected = requested_isbns(item);
    let isbn_capture = re(r"(?i)\bisbn(?:-1[03])?\s*[:= -]?\s*([0-9][0-9Xx -]{8,23}[0-9Xx])");
    for caps in isbn_capture.captures_iter(title).filter_map(Result::ok) {
        if let Some(m) = caps.get(1) {
            actual.extend(identifiers(&Value::String(m.as_str().to_string())));
        }
    }
    let overlap: Vec<&String> = actual.intersection(&expected).collect();
    let has_overlap = !overlap.is_empty();
    if !actual.is_empty() && !expected.is_empty() {
        if !has_overlap && !edition.is_empty() {
            reasons.push("ISBN identifies a different edition".into());
            identity = false;
            safe = false;
        } else if has_overlap {
            score += 100;
        }
    }
    let authors = item.get("authors").and_then(Value::as_array).cloned().unwrap_or_default();
    if !authors.is_empty() && !has_overlap && !authors.iter().any(|a| author_in_release(a, title)) {
        reasons.push("Author is not confirmed".into());
        identity = false;
    }
    let present = formats(title);
    let matching: Vec<&&str> = present.iter().filter(|f| profile_formats.iter().any(|p| p == *f)).collect();
    if !present.is_empty() && matching.is_empty() {
        reasons.push("Format is outside the reading profile".into());
    }
    if !matching.is_empty() {
        let best = matching
            .iter()
            .filter_map(|f| profile_formats.iter().position(|p| p == **f))
            .min()
            .unwrap_or(0) as i64;
        score += 60 - 10 * best;
    }
    if is_re(&re(r"\b(?:mobi|azw3?|cbr)\b"), &text) && matching.is_empty() {
        reasons.push("This reading format is not supported yet".into());
        safe = false;
    }
    let size: i64 = match release.get("size") {
        Some(Value::Number(n)) => n.as_f64().map(|f| f.trunc() as i64).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<f64>().map(|f| f.trunc() as i64).unwrap_or(0),
        _ => 0,
    };
    let maximum_gb = profile.get("maximumGB").and_then(Value::as_f64).unwrap_or(0.0);
    if !(size > 0 && (size as f64) <= maximum_gb * 1024.0 * 1024.0 * 1024.0) {
        reasons.push("Outside the reading profile size limit".into());
    }
    if kind == "audiobook" {
        let abridged = is_re(&re(r"\babridged\b"), &text);
        let production = if is_re(
            &re(r"\b(?:dramatized|dramatised|graphic audio|graphicaudio|full cast|radio drama)\b"),
            &text,
        ) {
            "dramatized"
        } else {
            "standard"
        };
        let allow_abridged = profile.get("allowAbridged").and_then(Value::as_bool).unwrap_or(false);
        let desired = edition
            .get("production")
            .and_then(Value::as_str)
            .or_else(|| profile.get("production").and_then(Value::as_str))
            .unwrap_or("standard");
        if abridged && !allow_abridged {
            reasons.push("Abridged recording is outside the audiobook profile".into());
            safe = false;
        }
        if desired != "any" && production != desired {
            reasons.push("Recording type does not match the audiobook preference".into());
            safe = false;
        }
        let narrators = edition.get("narrators").and_then(Value::as_array).cloned().unwrap_or_default();
        if !narrators.is_empty() && !narrators.iter().all(|n| author_in_release(n, title)) {
            reasons.push("Requested narrator is not confirmed".into());
            safe = false;
        }
        if !narrators.is_empty() && reasons.is_empty() {
            score += 40;
        }
        if text.split_whitespace().any(|t| t == "unabridged") {
            score += 15;
        }
    }
    json!({
        "reasons": reasons,
        "identity": identity,
        "safe": safe,
        "score": score,
        "evidence": {
            "isbnMatched": has_overlap,
            "formats": present,
            "editionPinned": !edition.is_empty()
        }
    })
}

/// Python `reading_identity.validate_package`; Err carries the ValueError text.
pub fn validate_package(metadata: &Value, item: &Value) -> Result<(), String> {
    let preferred = item
        .get("_language")
        .and_then(|l| l.get("language"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| language(item.get("language").unwrap_or(&Value::Null)))
        .unwrap_or_else(|| "en".to_string());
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
    if let Some(Value::Array(editions)) = item.get("editions") {
        for e in editions {
            if let Some(title) = e.get("title").and_then(Value::as_str) {
                if !title.is_empty() && e.get("language").and_then(Value::as_str) == Some(preferred.as_str()) {
                    titles.push(title.to_string());
                }
            }
        }
    }
    let mut allowed: BTreeSet<String> = titles.iter().map(|t| words(t)).filter(|w| !w.is_empty()).collect();
    if let Some(subtitle) = item.get("subtitle").and_then(Value::as_str) {
        if !subtitle.is_empty() {
            for t in &titles {
                allowed.insert(words(&format!("{t} {subtitle}")));
            }
        }
    }
    let actual = words(metadata.get("title").and_then(Value::as_str).unwrap_or(""));
    let stripped = re(r"\s+(?:a novel|a novella|an? ebook)$").replace_all(&actual, "");
    if !allowed.contains(&actual) && !allowed.contains(stripped.as_ref()) {
        return Err("Book metadata title does not match the requested work.".to_string());
    }
    let expected = item.get("authors").and_then(Value::as_array).cloned().unwrap_or_default();
    let creators = metadata.get("authors").and_then(Value::as_array).cloned().unwrap_or_default();
    if !expected.is_empty()
        && !creators.is_empty()
        && !expected.iter().any(|a| creators.iter().any(|b| person_matches(a, b)))
    {
        return Err("Book metadata author does not match the requested work.".to_string());
    }
    let expected = requested_isbns(item);
    let actual = identifiers(metadata.get("isbn").unwrap_or(&json!([])));
    if !wanted(item).is_empty() && !expected.is_empty() && actual.is_disjoint(&expected) {
        return Err("Book metadata ISBN does not match the requested edition or is missing.".to_string());
    }
    Ok(())
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Python `reading_identity.validate_audio_set`.
pub fn validate_audio_set(records: &[Value], item: &Value) -> Result<(), String> {
    let edition = wanted(item);
    let expected_duration = edition.get("durationSeconds").and_then(Value::as_f64);
    let duration_sum = |records: &[Value]| -> f64 {
        records
            .iter()
            .map(|r| number_of(r.get("format").and_then(|f| f.get("duration"))))
            .sum()
    };
    if duration_sum(records) < 30.0 {
        return Err("Audiobook recording is too short.".to_string());
    }
    if let Some(expected) = expected_duration {
        if expected > 0.0 {
            let duration = duration_sum(records);
            if !(0.85 * expected <= duration && duration <= 1.15 * expected) {
                return Err("Audiobook duration indicates a partial or different recording.".to_string());
            }
        }
    }
    if let Some(total) = edition.get("trackCount").and_then(|v| v.as_i64()) {
        if total > 0 && records.len() as i64 != total {
            return Err("Audiobook tracks are incomplete.".to_string());
        }
    }
    let mut discs: BTreeMap<i64, Vec<Option<(i64, i64)>>> = BTreeMap::new();
    let mut disc_totals: BTreeSet<i64> = BTreeSet::new();
    let mut disc_numbers: BTreeSet<i64> = BTreeSet::new();
    let track_re = re(r"^([0-9]{1,3})/([0-9]{1,3})$");
    let disc_re = re(r"^([0-9]{1,3})(?:/([0-9]{1,3}))?$");
    for data in records {
        let mut tags: BTreeMap<String, Value> = BTreeMap::new();
        if let Some(Value::Object(obj)) = data.get("format").and_then(|f| f.get("tags")) {
            for (k, v) in obj {
                tags.insert(k.to_lowercase(), v.clone());
            }
        }
        if let Some(album) = tags.get("album").filter(|v| truthy(v)) {
            let album = match album {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            validate_package(&json!({"title": album}), item)?;
        }
        let track_text = tags.get("track").map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        }).unwrap_or_default();
        let track = track_re
            .captures(&track_text)
            .ok()
            .flatten()
            .and_then(|c| {
                let a = c.get(1)?.as_str().parse::<i64>().ok()?;
                let b = c.get(2)?.as_str().parse::<i64>().ok()?;
                Some((a, b))
            });
        let disc_text = match tags.get("disc") {
            Some(v) if truthy(v) => match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
            _ => "1".to_string(),
        };
        let number = match disc_re.captures(&disc_text).ok().flatten() {
            Some(c) => {
                let n = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(1);
                disc_numbers.insert(n);
                if let Some(t) = c.get(2).and_then(|m| m.as_str().parse::<i64>().ok()) {
                    disc_totals.insert(t);
                }
                n
            }
            None => 1,
        };
        discs.entry(number).or_default().push(track);
    }
    if !disc_totals.is_empty() {
        let expected_set: BTreeSet<i64> = (1..=*disc_totals.iter().next().unwrap()).collect();
        if disc_totals.len() != 1 || disc_numbers != expected_set {
            return Err("Audiobook discs are incomplete.".to_string());
        }
    }
    for tracks in discs.values() {
        if !tracks.is_empty() && tracks.iter().all(|t| t.is_some()) {
            let pairs: Vec<(i64, i64)> = tracks.iter().map(|t| t.unwrap()).collect();
            let totals: BTreeSet<i64> = pairs.iter().map(|p| p.1).collect();
            let numbers: BTreeSet<i64> = pairs.iter().map(|p| p.0).collect();
            let expected: BTreeSet<i64> = (1..=tracks.len() as i64).collect();
            if totals.len() != 1 || *totals.iter().next().unwrap() != tracks.len() as i64 || numbers != expected {
                return Err("Audiobook track metadata is missing or duplicates a part.".to_string());
            }
        }
    }
    Ok(())
}

/// Python `reading_identity.edition_metadata`.
pub fn edition_metadata(rows: &[Value]) -> Vec<Value> {
    let mut result = Vec::new();
    let mut seen: BTreeSet<(Vec<String>, String, Option<String>)> = BTreeSet::new();
    for row in rows.iter().take(100) {
        let obj = match row.as_object() {
            Some(o) => o,
            None => continue,
        };
        if obj.get("compilation").map(truthy).unwrap_or(false) {
            continue;
        }
        let codes = identifiers(&json!([
            obj.get("isbn_10").cloned().unwrap_or(Value::Null),
            obj.get("isbn_13").cloned().unwrap_or(Value::Null)
        ]));
        let title: String = match obj.get("title").and_then(Value::as_str) {
            Some(t) => t.chars().take(500).collect(),
            None => String::new(),
        };
        let lang = obj.get("language").cloned().unwrap_or(json!({}));
        let code = if let Value::Object(l) = &lang {
            let pick = l
                .get("code2")
                .filter(|v| truthy(v))
                .or_else(|| l.get("code3").filter(|v| truthy(v)))
                .cloned()
                .unwrap_or(Value::Null);
            language(&pick)
        } else {
            language(&lang)
        };
        let isbns: Vec<String> = codes.into_iter().collect();
        let key = (isbns.clone(), title.clone(), code.clone());
        if seen.contains(&key) || (isbns.is_empty() && title.is_empty() && code.is_none()) {
            continue;
        }
        seen.insert(key);
        result.push(json!({"isbn": isbns, "title": title, "language": code}));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_isbn() {
        assert_eq!(words("Café: A Novel!"), "cafe a novel");
        assert_eq!(isbn(&json!("0-306-40615-2")), Some("9780306406157".into()));
        assert_eq!(isbn(&json!("9780306406157")), Some("9780306406157".into()));
        assert_eq!(isbn(&json!("9780306406158")), None);
        assert_eq!(isbn(&json!("urn:isbn:0306406152")), Some("9780306406157".into()));
        assert_eq!(isbn(&json!("12345")), None);
    }

    #[test]
    fn people_and_authors() {
        assert!(person_matches(&json!("King, Stephen"), &json!("Stephen King")));
        assert!(person_matches(&json!("J.R.R. Tolkien"), &json!("J RR Tolkien")));
        assert!(person_matches(&json!("Tolkien, J. R. R."), &json!("J R R Tolkien")));
        assert!(!person_matches(&json!("Stephen King"), &json!("Owen King")));
        assert!(author_in_release(&json!("Stephen King"), "It - Stephen King"));
        assert!(author_in_release(&json!("King, Stephen"), "Stephen King - The Stand"));
        assert!(!author_in_release(&json!("Stephen King"), "The Stand"));
        assert!(author_in_release(&json!("Tolkien"), "The Hobbit Tolkien"));
    }

    #[test]
    fn reading_assessment() {
        let item = json!({"kind": "book", "title": "Dune", "authors": ["Frank Herbert"], "isbn": ["9780441013593"]});
        let release = json!({"title": "Dune - Frank Herbert [EPUB]", "size": 1_000_000});
        let result = assess_reading(&release, &item);
        assert!(result["identity"].as_bool().unwrap());
        assert_eq!(result["score"], 60);
        assert!(result["reasons"].as_array().unwrap().is_empty());
        let wrong = assess_reading(&json!({"title": "Dune - Brian Herbert [MOBI]", "size": 1_000_000}), &item);
        assert!(!wrong["identity"].as_bool().unwrap());
        assert!(!wrong["safe"].as_bool().unwrap());
        let item = json!({"kind": "audiobook", "title": "Dune", "authors": ["Frank Herbert"]});
        let audio = assess_reading(&json!({"title": "Dune - Frank Herbert Unabridged M4B", "size": 500_000_000}), &item);
        assert_eq!(audio["score"], 75);
    }

    #[test]
    fn package_and_audio_set_validation() {
        let item = json!({"title": "Dune", "aliases": [], "authors": ["Frank Herbert"], "language": "en"});
        assert!(validate_package(&json!({"title": "Dune: A Novel", "authors": ["Frank Herbert"]}), &item).is_ok());
        assert_eq!(
            validate_package(&json!({"title": "Dune Messiah", "authors": ["Frank Herbert"]}), &item).unwrap_err(),
            "Book metadata title does not match the requested work."
        );
        assert_eq!(
            validate_package(&json!({"title": "Dune", "authors": ["Brian Herbert"]}), &item).unwrap_err(),
            "Book metadata author does not match the requested work."
        );
        let records = vec![
            json!({"format": {"duration": 3600.0, "tags": {"track": "1/2", "disc": "1/1"}}}),
            json!({"format": {"duration": 3600.0, "tags": {"track": "2/2", "disc": "1/1"}}}),
        ];
        assert!(validate_audio_set(&records, &json!({"wantedEdition": {"durationSeconds": 7200, "trackCount": 2}})).is_ok());
        let dup = vec![
            json!({"format": {"duration": 3600.0, "tags": {"track": "1/2", "disc": "1/1"}}}),
            json!({"format": {"duration": 3600.0, "tags": {"track": "1/2", "disc": "1/1"}}}),
        ];
        assert_eq!(
            validate_audio_set(&dup, &json!({})).unwrap_err(),
            "Audiobook track metadata is missing or duplicates a part."
        );
        assert_eq!(
            validate_audio_set(&[json!({"format": {"duration": 10.0}})], &json!({})).unwrap_err(),
            "Audiobook recording is too short."
        );
    }

    #[test]
    fn edition_metadata_bounds() {
        let rows = vec![
            json!({"title": "Dune", "isbn_13": "9780441013593", "language": {"code2": "en"}}),
            json!({"title": "Dune", "isbn_13": "9780441013593", "language": {"code2": "en"}}),
            json!({"title": "Dune Clone", "compilation": true}),
            json!({"title": "Dune", "isbn_10": "0306406152", "language": "fr"}),
        ];
        let out = edition_metadata(&rows);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["isbn"], json!(["9780441013593"]));
        assert_eq!(out[1]["language"], json!("fr"));
    }
}
