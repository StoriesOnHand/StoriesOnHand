//! Revision-pinned guide review with explicit native compatibility gates.
//! Mirrors Python `trash_import.py`.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::auth::User;

#[derive(Debug, Clone, PartialEq)]
pub enum TrashImportError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}
impl TrashImportError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(m) | Self::Invalid(m) | Self::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportPreview {
    pub digest: String,
    pub payload_json: String,
    pub blockers: Vec<String>,
}
impl ImportPreview {
    pub fn ready(&self) -> bool {
        self.blockers.is_empty()
    }
}

fn valid_id(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|s| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}
fn invalid(message: &str) -> TrashImportError {
    TrashImportError::Invalid(message.into())
}
fn integer(value: Option<&Value>) -> Option<i64> {
    value.and_then(|v| match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    })
}

fn sorted_value(value: &Value) -> Value {
    match value {
        Value::Object(obj) => {
            let sorted: BTreeMap<&String, &Value> = obj.iter().collect();
            let mut out = Map::new();
            for (key, value) in sorted {
                out.insert(key.clone(), sorted_value(value));
            }
            Value::Object(out)
        }
        Value::Array(values) => Value::Array(values.iter().map(sorted_value).collect()),
        other => other.clone(),
    }
}

fn ascii_json(value: &Value) -> Result<String, TrashImportError> {
    let raw = serde_json::to_string(&sorted_value(value))
        .map_err(|e| TrashImportError::Internal(e.to_string()))?;
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let code = ch as u32;
            if code <= 0xffff {
                out.push_str(&format!("\\u{code:04x}"));
            } else {
                let n = code - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (n >> 10),
                    0xdc00 + (n & 0x3ff)
                ));
            }
        }
    }
    Ok(out)
}
fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn preview(
    principal: &User,
    application: &str,
    revision: &str,
    profile: &Value,
    formats: &[Value],
    supported_implementations: &BTreeSet<String>,
    score_set: &str,
    max_size_gb: Option<f64>,
    allow_default_scores: bool,
    score_overrides: Option<&Value>,
) -> Result<ImportPreview, TrashImportError> {
    if !principal.is_admin {
        return Err(TrashImportError::Forbidden(
            "Only administrators can import quality settings".into(),
        ));
    }
    if !matches!(application, "radarr" | "sonarr") {
        return Err(invalid("Choose movie or television profile data"));
    }
    let maximum_number = max_size_gb.unwrap_or(if application == "radarr" { 20.0 } else { 3.0 });
    if !maximum_number.is_finite() || !(0.1..=500.0).contains(&maximum_number) {
        return Err(invalid(
            "Choose a maximum file size between 0.1 and 500 GB.",
        ));
    }
    let maximum = match max_size_gb {
        Some(value) => json!(value),
        None if application == "radarr" => json!(20),
        None => json!(3),
    };
    if !Regex::new(r"^[0-9a-f]{40}$").unwrap().is_match(revision) {
        return Err(invalid("Pin the official guide data to a source revision"));
    }
    let Some(profile_obj) = profile.as_object() else {
        return Err(invalid("A valid TRaSH quality profile is required"));
    };
    if !valid_id(profile.get("trash_id")) {
        return Err(invalid("A valid TRaSH quality profile is required"));
    }
    if profile
        .get("name")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(invalid("A profile name is required"));
    }
    for field in [
        "minFormatScore",
        "cutoffFormatScore",
        "minUpgradeFormatScore",
    ] {
        if profile_obj.contains_key(field)
            && !integer(profile.get(field)).is_some_and(|v| (-1_000_000..=1_000_000).contains(&v))
        {
            return Err(invalid("Guide score limits must be bounded integers."));
        }
    }
    if profile_obj.contains_key("upgradeAllowed")
        && !matches!(profile.get("upgradeAllowed"), Some(Value::Bool(_)))
    {
        return Err(invalid("The guide upgrade setting must be a boolean."));
    }
    let Some(items) = profile
        .get("items")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    else {
        return Err(invalid(
            "A quality profile must define its quality ordering",
        ));
    };
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(invalid("Invalid quality entry"));
        };
        if item.get("name").and_then(Value::as_str).is_none()
            || !matches!(item.get("allowed"), Some(Value::Bool(_)))
        {
            return Err(invalid("Invalid quality entry"));
        }
        if let Some(group) = obj.get("items") {
            if !group
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string))
            {
                return Err(invalid("Invalid quality group"));
            }
        }
    }
    if !items
        .iter()
        .any(|item| item.get("allowed") == Some(&Value::Bool(true)))
    {
        return Err(invalid("A profile must allow at least one quality"));
    }
    let cutoff = profile.get("cutoff").and_then(Value::as_str);
    if cutoff.is_none()
        || !items.iter().any(|item| {
            item.get("allowed") == Some(&Value::Bool(true))
                && item.get("name").and_then(Value::as_str) == cutoff
        })
    {
        return Err(invalid(
            "The upgrade cutoff must be an enabled quality or group",
        ));
    }
    let empty_references = Map::new();
    let references = match profile.get("formatItems") {
        None => &empty_references,
        Some(Value::Object(values)) => values,
        _ => return Err(invalid("Invalid custom format references")),
    };
    if references
        .iter()
        .any(|(name, id)| name.is_empty() || !valid_id(Some(id)))
    {
        return Err(invalid("Invalid custom format references"));
    }
    let ids: HashSet<&str> = references.values().filter_map(Value::as_str).collect();
    if ids.len() != references.len() {
        return Err(invalid(
            "Each custom format identity may appear only once in a profile.",
        ));
    }
    let empty = Map::new();
    let overrides = match score_overrides {
        None => &empty,
        Some(Value::Object(v)) => v,
        _ => {
            return Err(invalid(
                "Choose bounded scores only for formats in the reviewed profile.",
            ));
        }
    };
    if overrides.iter().any(|(id, value)| {
        !ids.contains(id.as_str())
            || !integer(Some(value)).is_some_and(|v| (-1_000_000..=1_000_000).contains(&v))
    }) {
        return Err(invalid(
            "Choose bounded scores only for formats in the reviewed profile.",
        ));
    }
    if formats.len() > 1000 {
        return Err(invalid("Too many custom formats."));
    }
    let mut by_id = BTreeMap::new();
    for item in formats {
        if !item.is_object() || !valid_id(item.get("trash_id")) {
            return Err(invalid("Invalid custom format identity"));
        }
        let id = item["trash_id"].as_str().unwrap();
        if by_id.insert(id, item).is_some() {
            return Err(invalid("Duplicate custom format identity"));
        }
    }
    let mut normalized = Vec::new();
    let mut blockers = Vec::new();
    for (name, id_value) in references {
        let id = id_value.as_str().unwrap();
        let Some(item) = by_id.get(id).copied() else {
            blockers.push(format!("Missing custom format: {name}"));
            continue;
        };
        let Some(specifications) = item
            .get("specifications")
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
        else {
            blockers.push(format!("Custom format has no supported rules: {name}"));
            continue;
        };
        for specification in specifications {
            let Some(spec) = specification.as_object() else {
                return Err(invalid("Invalid custom format rule"));
            };
            let implementation = specification.get("implementation").and_then(Value::as_str);
            if implementation.is_none_or(|v| !supported_implementations.contains(v)) {
                blockers.push(format!("Unsupported rule in {name}"));
            }
            if !matches!(spec.get("negate"), Some(Value::Bool(_)))
                || !matches!(spec.get("required"), Some(Value::Bool(_)))
                || !matches!(spec.get("fields"), Some(Value::Object(_)))
            {
                return Err(invalid("Invalid custom format rule fields"));
            }
        }
        let scores = item.get("trash_scores").and_then(Value::as_object);
        let mut score = scores
            .and_then(|s| s.get(score_set))
            .cloned()
            .unwrap_or(Value::Null);
        let mut used_set = score_set.to_string();
        if score.is_null() && allow_default_scores {
            score = scores
                .and_then(|s| s.get("default"))
                .cloned()
                .unwrap_or(Value::Null);
            used_set = "default".into();
        }
        let guide_score = score.clone();
        if let Some(operator) = overrides.get(id) {
            score = operator.clone();
            used_set = "operator".into();
        }
        if integer(Some(&score)).is_none() {
            blockers.push(format!("No explicit {score_set} score for {name}"));
        }
        normalized.push(json!({"id":id,"name":name,"score":score,"scoreSet":used_set,"guideScore":guide_score,"specifications":specifications}));
    }
    let payload = json!({"source":"TRaSH-Guides/Guides","revision":revision,"application":application,"scoreSet":score_set,
        "allowDefaultScores":allow_default_scores,"scoreOverrides":Value::Object(overrides.clone()),"maxSizeGB":maximum,"profile":profile,"formats":normalized});
    let serialized = ascii_json(&payload)?;
    Ok(ImportPreview {
        digest: digest(&serialized),
        payload_json: serialized,
        blockers,
    })
}

pub fn reviewed_payload(
    principal: &User,
    plan: &ImportPreview,
    approved_digest: &str,
) -> Result<Value, TrashImportError> {
    if !principal.is_admin {
        return Err(TrashImportError::Forbidden(
            "Only administrators can accept an import".into(),
        ));
    }
    if !plan.ready() {
        return Err(invalid(
            "Resolve unsupported or missing formats before importing",
        ));
    }
    if approved_digest != plan.digest || digest(&plan.payload_json) != approved_digest {
        return Err(invalid("The import changed; review a fresh preview"));
    }
    serde_json::from_str(&plan.payload_json).map_err(|e| TrashImportError::Internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use serde_json::json;
    use std::collections::BTreeSet;

    fn user(admin: bool) -> User {
        User {
            id: 1,
            username: "u".into(),
            display_name: "U".into(),
            is_admin: admin,
            can_request: false,
        }
    }
    fn valid_profile() -> serde_json::Value {
        json!({"trash_id":"0123456789abcdef0123456789abcdef","name":"HD","items":[{"name":"HD","allowed":true}],"cutoff":"HD","formatItems":{"HDR":"abcdef0123456789abcdef0123456789"}})
    }

    #[test]
    fn preview_blocks_unsupported_and_review_requires_digest() {
        let formats = vec![
            json!({"trash_id":"abcdef0123456789abcdef0123456789","specifications":[{"implementation":"Unknown","negate":false,"required":true,"fields":{}}],"trash_scores":{"default":10}}),
        ];
        let plan = preview(
            &user(true),
            "radarr",
            &"a".repeat(40),
            &valid_profile(),
            &formats,
            &BTreeSet::new(),
            "default",
            None,
            false,
            None,
        )
        .unwrap();
        assert!(!plan.ready());
        assert_eq!(plan.blockers, vec!["Unsupported rule in HDR"]);
        assert!(reviewed_payload(&user(true), &plan, &plan.digest).is_err());
    }

    #[test]
    fn preview_is_canonical_and_reviewed() {
        let formats = vec![
            json!({"trash_id":"abcdef0123456789abcdef0123456789","specifications":[{"implementation":"ReleaseTitleSpecification","negate":false,"required":true,"fields":{}}],"trash_scores":{"default":10}}),
        ];
        let supported = BTreeSet::from(["ReleaseTitleSpecification".to_string()]);
        let plan = preview(
            &user(true),
            "radarr",
            &"a".repeat(40),
            &valid_profile(),
            &formats,
            &supported,
            "default",
            Some(20.0),
            false,
            None,
        )
        .unwrap();
        assert!(plan.ready());
        assert_eq!(
            plan.digest,
            "315a4538e35cc3fd48672a2adcd722af06da57e42f73f738db7038fbc002f171"
        );
        assert_eq!(
            reviewed_payload(&user(true), &plan, &plan.digest).unwrap()["application"],
            "radarr"
        );
        assert_eq!(
            preview(
                &user(false),
                "radarr",
                &"a".repeat(40),
                &valid_profile(),
                &formats,
                &supported,
                "default",
                None,
                false,
                None
            )
            .unwrap_err()
            .status(),
            403
        );
    }
}
