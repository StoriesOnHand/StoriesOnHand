//! Identify comparable corrected video releases from their published names.
//! Mirrors Python `video_revisions.py`.

use fancy_regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

fn group_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"-([a-zA-Z0-9][a-zA-Z0-9_]{0,31})$").unwrap())
}
fn quality_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)(?<![a-z0-9])(?:480|576|720|1080|2160)[pi](?![a-z0-9])").unwrap())
}
fn mark_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)(?<![a-z0-9])(proper|repack)([1-9]?)(?![a-z0-9])").unwrap())
}
fn separator_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[\W_]+").unwrap())
}
fn ext_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\.(?:mkv|m4v|mp4|avi)$").unwrap())
}
fn prefix_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(?:\b(?:19|20)\d{2}|s\d{1,2}e\d{1,3})[\W_]+$").unwrap()
    })
}

/// Python `video_revisions.evidence(release)`.
pub fn evidence(release: &Value) -> Value {
    let mut out = Map::new();
    let title = match release.get("title").and_then(Value::as_str) {
        Some(t) => t.to_string(),
        None => String::new(),
    };
    if release.get("baselineOnly").map(|v| v.is_truthy_non_null()).unwrap_or(false)
        || title.chars().count() > 1000
    {
        return Value::Object(out);
    }
    let mut name = ext_re().replace(&title, "").trim().to_string();
    let group = match group_re().captures(&name).ok().flatten() {
        Some(c) => c,
        None => return Value::Object(out),
    };
    let whole = group.get(0).unwrap();
    let g = group.get(1).unwrap();
    let group_name = name[g.start()..g.end()].to_string();
    if mark_re().is_match(&group_name).unwrap_or(false) {
        return Value::Object(out);
    }
    let lowered = group_name.to_lowercase();
    if ["dl", "rip", "ray"].contains(&lowered.as_str()) {
        return Value::Object(out);
    }
    if let Some(known) = release.get("releaseGroup") {
        let known = match known {
            Value::String(s) if !s.is_empty() => s.to_lowercase(),
            _ => String::new(),
        };
        if !known.is_empty() && known != lowered {
            return Value::Object(out);
        }
    }
    let stem = name[..whole.start()].to_string();
    let quality = match quality_re().find(&stem).ok().flatten() {
        Some(q) => q,
        None => return Value::Object(out),
    };
    let mut markers: Vec<(usize, usize, String, u32)> = Vec::new();
    for m in mark_re().captures_iter(&stem).filter_map(Result::ok) {
        let w = m.get(0).unwrap();
        let kind = m
            .get(1)
            .map(|g| stem[g.start()..g.end()].to_lowercase())
            .unwrap_or_default();
        let rev: u32 = m
            .get(2)
            .and_then(|g| stem[g.start()..g.end()].parse().ok())
            .unwrap_or(0);
        let before_quality = w.end() <= quality.start();
        let gap_ok = before_quality
            && separator_re()
                .replace_all(&stem[w.end()..quality.start()], "")
                .is_empty();
        let prefix = &stem[..w.start()];
        let year_ok = !before_quality || (gap_ok && prefix_re().is_match(prefix).unwrap_or(false));
        if w.start() >= quality.end() || year_ok {
            markers.push((w.start(), w.end(), kind, rev));
        }
    }
    if markers.len() > 1 {
        return Value::Object(out);
    }
    let (kind, revision) = match markers.first() {
        Some((_, _, kind, rev)) => (kind.clone(), if *rev == 0 { 1 } else { *rev }),
        None => (String::new(), 0),
    };
    if let Some((start, end, _, _)) = markers.first() {
        name = format!("{} {}", &stem[..*start], &stem[*end..]);
    } else {
        name = stem;
    }
    let family = separator_re()
        .replace_all(&name.to_lowercase(), " ")
        .trim()
        .to_string();
    let digest = Sha256::digest(family.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    out.insert("family".into(), Value::String(hex));
    out.insert("group".into(), Value::String(lowered));
    out.insert("kind".into(), Value::String(kind));
    out.insert("revision".into(), Value::from(revision));
    Value::Object(out)
}

trait TruthyNonNull {
    fn is_truthy_non_null(&self) -> bool;
}
impl TruthyNonNull for Value {
    fn is_truthy_non_null(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proper_and_repack_evidence() {
        let a = evidence(&json!({"title": "Movie.2020.1080p.BluRay.x264-GROUP.mkv"}));
        assert_eq!(a["group"], json!("group"));
        assert_eq!(a["kind"], json!(""));
        assert_eq!(a["revision"], json!(0));

        let p1 = evidence(&json!({"title": "Movie.2020.1080p.BluRay.PROPER.x264-GROUP"}));
        let p2 = evidence(&json!({"title": "Movie.2020.1080p.BluRay.REPACK2.x264-GROUP"}));
        assert_eq!(p1["kind"], json!("proper"));
        assert_eq!(p1["revision"], json!(1));
        assert_eq!(p2["kind"], json!("repack"));
        assert_eq!(p2["revision"], json!(2));
        assert_eq!(p1["family"], p2["family"]);

        assert_eq!(evidence(&json!({"title": "Movie.2020.1080p-GROUP", "releaseGroup": "OTHER"})), json!({}));
        assert_eq!(evidence(&json!({"title": "Movie.2020.1080p-GROUP", "baselineOnly": true})), json!({}));
        assert_eq!(evidence(&json!({"title": "Movie.2020.1080p-RIP"})), json!({}));
        // Title word proper before the year is not evidence.
        assert_eq!(evidence(&json!({"title": "A.Proper.Movie.2020.1080p.BluRay-GROUP"}))["kind"], json!(""));
    }
}
