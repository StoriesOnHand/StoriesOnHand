//! Administrator video policies; pure logic with no media or network side effects.
//! Mirrors Python `quality_policy.py`.

use serde_json::{json, Map, Value};

use crate::arr_identity::episode_count;

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn num(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn int_num(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_f64(),
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn s<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Python `quality_policy.validate(value)`.
pub fn validate(value: &Value) -> Result<Value, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "Check the video policy fields.".to_string())?;
    for key in obj.keys() {
        if !["sizes", "upgrades", "seasonPacks", "corrections"].contains(&key.as_str()) {
            return Err("Check the video policy fields.".to_string());
        }
    }
    let sizes = match obj.get("sizes") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return Err("Use at most 50 quality size definitions.".to_string()),
    };
    if sizes.len() > 50 {
        return Err("Use at most 50 quality size definitions.".to_string());
    }
    let mut result: Vec<Value> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for row in &sizes {
        let robj = row
            .as_object()
            .ok_or_else(|| "Each size definition needs a quality and three MB/min values.".to_string())?;
        if robj.len() != 4
            || !["quality", "minimum", "preferred", "maximum"].iter().all(|k| robj.contains_key(*k))
        {
            return Err("Each size definition needs a quality and three MB/min values.".to_string());
        }
        let name = robj["quality"]
            .as_str()
            .ok_or_else(|| "Use a unique quality name for each size definition.".to_string())?;
        if name.is_empty()
            || name.chars().count() > 80
            || names.iter().any(|n| n == name)
            || name.chars().any(|c| c == '\r' || c == '\n' || c == '\0')
        {
            return Err("Use a unique quality name for each size definition.".to_string());
        }
        let values: Vec<Option<f64>> = ["minimum", "preferred", "maximum"]
            .iter()
            .map(|k| int_num(robj.get(*k)))
            .collect();
        let bad = values.iter().any(|v| match v {
            None => true,
            Some(f) => !f.is_finite(),
        });
        if bad {
            return Err("Use 0 ≤ minimum ≤ preferred ≤ maximum, up to 5,000 MB/min.".to_string());
        }
        let (lo, mid, hi) = (
            values[0].unwrap(),
            values[1].unwrap(),
            values[2].unwrap(),
        );
        if !(0.0 <= lo && lo <= mid && mid <= hi && hi <= 5000.0 && hi > 0.0) {
            return Err("Use 0 ≤ minimum ≤ preferred ≤ maximum, up to 5,000 MB/min.".to_string());
        }
        names.push(name.to_string());
        result.push(Value::Object(robj.clone()));
    }
    let upgrades = match obj.get("upgrades") {
        None => Value::Bool(false),
        Some(v @ Value::Bool(_)) => v.clone(),
        Some(_) => return Err("Choose whether to monitor quality upgrades.".to_string()),
    };
    let packs = match obj.get("seasonPacks") {
        None => Value::Bool(false),
        Some(v @ Value::Bool(_)) => v.clone(),
        Some(_) => return Err("Choose whether to search season packs.".to_string()),
    };
    let corrections = match obj.get("corrections") {
        None => "ignore".to_string(),
        Some(Value::String(v)) if ["ignore", "prefer", "upgrade"].contains(&v.as_str()) => v.clone(),
        Some(_) => return Err("Choose how to handle corrected releases.".to_string()),
    };
    let mut out = Map::new();
    out.insert("sizes".into(), Value::Array(result));
    out.insert("upgrades".into(), upgrades);
    out.insert("seasonPacks".into(), packs);
    out.insert("corrections".into(), Value::String(corrections));
    Ok(Value::Object(out))
}

/// Python `quality_policy.policy(definition)`.
pub fn policy(definition: &Value) -> Result<Value, String> {
    let raw = definition
        .get("videoPolicy")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    validate(&raw)
}

/// Python `quality_policy.limits(definition, quality, item, unit)`.
pub fn limits(definition: &Value, quality: &str, item: &Value, unit: &Value) -> Value {
    let rows = match policy(definition) {
        Ok(p) => p.get("sizes").and_then(Value::as_array).cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let row = match rows.iter().find(|r| s(r, "quality") == quality) {
        Some(r) => r,
        None => return Value::Null,
    };
    let duration = if truthy(unit.get("episode")) || truthy(unit.get("_pack")) {
        unit.get("runtime")
    } else {
        item.get("runtime")
    };
    let duration = match num(duration) {
        Some(d) if d.is_finite() && d > 0.0 && d <= 1440.0 * episode_count(unit) as f64 => d,
        _ => return json!({"verified": false}),
    };
    let mut out = Map::new();
    out.insert("verified".into(), Value::Bool(true));
    out.insert("minutes".into(), serde_json::Number::from_f64(duration).map(Value::Number).unwrap_or(Value::Null));
    for key in ["minimum", "preferred", "maximum"] {
        let bytes = num(row.get(key)).unwrap_or(0.0) * duration * 1024.0 * 1024.0;
        out.insert(
            key.into(),
            serde_json::Number::from_f64(bytes).map(Value::Number).unwrap_or(Value::Null),
        );
    }
    Value::Object(out)
}

fn tiers(profile: &Value) -> Vec<Value> {
    profile
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn cutoff_rank(profile: &Value, tiers: &[Value]) -> f64 {
    let cutoff = s(profile, "cutoff");
    for (i, t) in tiers.iter().enumerate() {
        if s(t, "name") == cutoff && truthy(t.get("allowed")) {
            return (tiers.len() - i) as f64;
        }
    }
    0.0
}

fn correction_of<'a>(value: &'a Value) -> Option<&'a Map<String, Value>> {
    match value.get("correction") {
        Some(Value::Object(m)) if !m.is_empty() => Some(m),
        _ => None,
    }
}

/// Python `quality_policy.better(definition, current, candidate)`.
pub fn better(definition: &Value, current: &Value, candidate: &Value) -> bool {
    let settings = match policy(definition) {
        Ok(p) => p,
        Err(_) => return false,
    };
    if !truthy(settings.get("upgrades")) || !truthy(candidate.get("eligible")) {
        return false;
    }
    let profile = definition.get("profile").cloned().unwrap_or(json!({}));
    if !truthy(definition.get("source")) || !truthy(profile.get("upgradeAllowed")) {
        return false;
    }
    let tiers = tiers(&profile);
    let cutoff = cutoff_rank(&profile, &tiers);
    let rank = num(current.get("qualityRank")).unwrap_or(0.0);
    let new_rank = num(candidate.get("qualityRank")).unwrap_or(0.0);
    if rank == 0.0 || new_rank == 0.0 || cutoff == 0.0 {
        return false;
    }
    if new_rank > rank {
        return rank < cutoff;
    }
    if new_rank < rank {
        return false;
    }
    let score = num(current.get("customFormatScore")).unwrap_or(0.0);
    let new_score = num(candidate.get("customFormatScore")).unwrap_or(0.0);
    if s(&settings, "corrections") == "upgrade" && new_score >= score {
        if let (Some(old), Some(new)) = (correction_of(current), correction_of(candidate)) {
            if let (Some(fam_old), Some(fam_new), Some(rev_old), Some(rev_new)) = (
                old.get("family").and_then(Value::as_str),
                new.get("family").and_then(Value::as_str),
                num(old.get("revision")),
                num(new.get("revision")),
            ) {
                if fam_new == fam_old
                    && rev_new > rev_old
                    && candidate.get("quality") == current.get("quality")
                    && (s(candidate.get("correction").unwrap_or(&Value::Null), "kind") == "proper"
                        || s(candidate.get("correction").unwrap_or(&Value::Null), "group")
                            == s(current.get("correction").unwrap_or(&Value::Null), "group"))
                {
                    return true;
                }
            }
        }
    }
    let score_cutoff = num(profile.get("cutoffFormatScore")).unwrap_or(0.0);
    let minimum = num(profile.get("minUpgradeFormatScore")).unwrap_or(1.0).max(1.0);
    score_cutoff > 0.0 && score < score_cutoff && new_score > score && new_score - score >= minimum
}

/// Python `quality_policy.can_improve(definition, current)`.
pub fn can_improve(definition: &Value, current: &Value) -> bool {
    let profile = definition.get("profile").cloned().unwrap_or(json!({}));
    let settings = match policy(definition) {
        Ok(p) => p,
        Err(_) => return false,
    };
    if !truthy(settings.get("upgrades"))
        || !truthy(definition.get("source"))
        || !truthy(profile.get("upgradeAllowed"))
    {
        return false;
    }
    let tiers = tiers(&profile);
    let rank = num(current.get("qualityRank")).unwrap_or(0.0);
    let cutoff = cutoff_rank(&profile, &tiers);
    if rank == 0.0 || cutoff == 0.0 {
        return false;
    }
    if s(&settings, "corrections") == "upgrade" {
        let revision = current
            .get("correction")
            .and_then(|c| c.get("revision"))
            .and_then(Value::as_f64)
            .unwrap_or(9.0);
        if revision < 9.0 {
            return true;
        }
    }
    for (i, t) in tiers.iter().enumerate() {
        if truthy(t.get("allowed")) && (tiers.len() - i) as f64 > rank && rank < cutoff {
            return true;
        }
    }
    let score = num(current.get("customFormatScore")).unwrap_or(0.0);
    let maximum: f64 = definition
        .get("formats")
        .and_then(Value::as_array)
        .map(|f| f.iter().map(|x| num(x.get("score")).unwrap_or(0.0).max(0.0)).sum())
        .unwrap_or(0.0);
    let minimum = num(profile.get("minUpgradeFormatScore")).unwrap_or(1.0).max(1.0);
    score < num(profile.get("cutoffFormatScore")).unwrap_or(0.0) && maximum - score >= minimum
}

/// Python `quality_policy.baseline(definition, assessment)`.
pub fn baseline(definition: &Value, assessment: &Value) -> Value {
    let mut result = assessment.clone();
    let tiers = definition
        .get("profile")
        .and_then(|p| p.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let quality = s(assessment, "quality");
    for (index, tier) in tiers.iter().enumerate() {
        let matches_tier = match tier.get("items").and_then(Value::as_array) {
            Some(items) => items.iter().any(|i| i.as_str() == Some(quality)),
            None => s(tier, "name") == quality,
        };
        if matches_tier {
            if let Some(obj) = result.as_object_mut() {
                obj.insert(
                    "qualityRank".into(),
                    Value::from((tiers.len() - index) as i64),
                );
                obj.insert(
                    "qualityGroup".into(),
                    tier.get("name").cloned().unwrap_or(Value::Null),
                );
            }
            break;
        }
    }
    result
}

/// Python `quality_policy.save(db, principal, identity, value)`.
pub fn save(
    conn: &rusqlite::Connection,
    principal: &crate::auth::User,
    identity: i64,
    value: &Value,
) -> Result<Value, crate::profiles::ProfileError> {
    use crate::profiles::ProfileError;
    use rusqlite::{params, OptionalExtension};
    if !principal.is_admin {
        return Err(ProfileError::Forbidden(
            "Only administrators can change video policies.".to_string(),
        ));
    }
    let stored: Option<String> = conn
        .query_row(
            "SELECT definition FROM quality_profile WHERE id=?",
            params![identity],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| ProfileError::Internal(e.to_string()))?;
    let Some(stored) = stored else {
        return Err(ProfileError::Invalid("Choose a video profile.".to_string()));
    };
    let mut definition: Value =
        serde_json::from_str(&stored).map_err(|e| ProfileError::Internal(e.to_string()))?;
    let mut effective = value.clone();
    if let Some(map) = effective.as_object_mut() {
        if !map.contains_key("corrections") {
            if let Ok(current) = policy(&definition) {
                map.insert(
                    "corrections".to_string(),
                    current.get("corrections").cloned().unwrap_or(json!("ignore")),
                );
            }
        }
    }
    let checked = validate(&effective).map_err(ProfileError::Invalid)?;
    if checked.get("upgrades").and_then(Value::as_bool) == Some(true) {
        let has_source = definition.get("source").is_some_and(|v| !v.is_null())
            && definition.get("source").and_then(Value::as_str) != Some("");
        let upgrade_allowed = definition
            .get("profile")
            .and_then(|p| p.get("upgradeAllowed"))
            .and_then(Value::as_bool)
            == Some(true);
        let ready = definition.get("acquisitionReady").and_then(Value::as_bool) == Some(true);
        if !has_source || !upgrade_allowed || !ready {
            return Err(ProfileError::Invalid(
                "Upgrades require an activated guide profile that allows upgrades.".to_string(),
            ));
        }
    }
    if let Some(obj) = definition.as_object_mut() {
        obj.insert("videoPolicy".to_string(), checked.clone());
    }
    conn.execute(
        "UPDATE quality_profile SET definition=? WHERE id=?",
        params![definition.to_string(), identity],
    )
    .map_err(|e| ProfileError::Internal(e.to_string()))?;
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> Value {
        json!({
            "source": "guide",
            "acquisitionReady": true,
            "videoPolicy": {"sizes": [], "upgrades": true, "seasonPacks": false, "corrections": "ignore"},
            "profile": {
                "upgradeAllowed": true,
                "cutoff": "HD-1080p",
                "cutoffFormatScore": 100,
                "minUpgradeFormatScore": 10,
                "items": [
                    {"name": "UHD-2160p", "allowed": true},
                    {"name": "HD-1080p", "allowed": true},
                    {"name": "SD", "allowed": true}
                ]
            },
            "formats": [{"score": 60}, {"score": 50}, {"score": -10}]
        })
    }

    #[test]
    fn validate_defaults_and_errors() {
        assert_eq!(
            validate(&json!({})).unwrap(),
            json!({"sizes": [], "upgrades": false, "seasonPacks": false, "corrections": "ignore"})
        );
        assert_eq!(
            validate(&json!({"extra": 1})).unwrap_err(),
            "Check the video policy fields."
        );
        let ok = validate(&json!({"sizes": [{"quality": "HDTV-720p", "minimum": 5, "preferred": 50, "maximum": 100}]})).unwrap();
        assert_eq!(ok["sizes"][0]["preferred"], json!(50));
        assert_eq!(
            validate(&json!({"sizes": [{"quality": "x", "minimum": 10, "preferred": 5, "maximum": 100}]})).unwrap_err(),
            "Use 0 ≤ minimum ≤ preferred ≤ maximum, up to 5,000 MB/min."
        );
        assert_eq!(
            validate(&json!({"upgrades": "yes"})).unwrap_err(),
            "Choose whether to monitor quality upgrades."
        );
        assert_eq!(
            validate(&json!({"corrections": "always"})).unwrap_err(),
            "Choose how to handle corrected releases."
        );
    }

    #[test]
    fn limits_use_episode_or_item_runtime() {
        let definition = json!({"videoPolicy": {"sizes": [
            {"quality": "WEBDL-1080p", "minimum": 1, "preferred": 2, "maximum": 3}
        ]}});
        let unit = json!({"season": 1, "episode": 2, "runtime": 45});
        let result = limits(&definition, "WEBDL-1080p", &json!({}), &unit);
        assert_eq!(result["verified"], json!(true));
        assert_eq!(result["minutes"], json!(45.0));
        assert_eq!(result["maximum"], json!(3.0 * 45.0 * 1024.0 * 1024.0));
        assert_eq!(
            limits(&definition, "WEBDL-1080p", &json!({"runtime": 120}), &json!({"episode": 2})),
            json!({"verified": false})
        );
        assert_eq!(limits(&definition, "Other", &json!({}), &unit), Value::Null);
    }

    #[test]
    fn better_and_improve() {
        let d = def();
        let current = json!({"qualityRank": 1.0, "customFormatScore": 20, "quality": "HD-1080p"});
        assert!(better(&d, &current, &json!({"eligible": true, "qualityRank": 2.0, "customFormatScore": 0})));
        // Cutting a higher quality replaces a lower one while below the cutoff.
        assert!(better(&d, &current, &json!({"eligible": true, "qualityRank": 3.0, "customFormatScore": 0})));
        assert!(!better(&d, &current, &json!({"eligible": false, "qualityRank": 2.0})));
        assert!(!better(&d, &current, &json!({"eligible": true, "qualityRank": 1.0, "customFormatScore": 20})));
        assert!(better(&d, &current, &json!({"eligible": true, "qualityRank": 1.0, "customFormatScore": 30})));
        assert!(!better(&d, &current, &json!({"eligible": true, "qualityRank": 1.0, "customFormatScore": 25})));
        assert!(can_improve(&d, &current));
        assert!(can_improve(&d, &json!({"qualityRank": 2.0, "customFormatScore": 0})));
        assert!(can_improve(&d, &json!({"qualityRank": 2.0, "customFormatScore": 50})));
        let base = baseline(&d, &json!({"quality": "UHD-2160p", "qualityRank": 0}));
        assert_eq!(base["qualityRank"], json!(3));
        assert_eq!(base["qualityGroup"], json!("UHD-2160p"));
    }
}
