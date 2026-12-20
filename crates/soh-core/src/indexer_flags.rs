//! Exact common Prowlarr names translated into the selected profile's enum.
//! Mirrors Python `indexer_flags.py`.

use serde_json::Value;

pub const COMMON: &[(&str, u32, u32)] = &[
    ("freeleech", 1, 1),
    ("halfleech", 2, 2),
    ("doubleupload", 4, 4),
    ("internal", 32, 8),
    ("scene", 128, 16),
];

/// Python `indexer_flags.value(flags, application)`; None when unverifiable.
pub fn value(flags: &Value, application: &str) -> Option<u32> {
    if let Some(n) = flags.as_i64() {
        // Python type(flags) is int and 0 <= flags <= 2**32.
        if (0..=4_294_967_296).contains(&n) {
            return Some(n as u32);
        }
        return None;
    }
    let list = flags.as_array()?;
    if list.len() > 64 {
        return None;
    }
    let mut result: u32 = 0;
    for name in list {
        let name = name.as_str()?;
        let (_, radarr, sonarr) = COMMON.iter().find(|(n, _, _)| *n == name)?;
        result |= if application == "radarr" { *radarr } else { *sonarr };
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_masks_and_names() {
        assert_eq!(value(&json!(33), "radarr"), Some(33));
        assert_eq!(value(&json!(-1), "radarr"), None);
        assert_eq!(value(&json!(["internal", "scene"]), "radarr"), Some(32 | 128));
        assert_eq!(value(&json!(["internal", "scene"]), "sonarr"), Some(8 | 16));
        assert_eq!(value(&json!(["unknown"]), "radarr"), None);
        assert_eq!(value(&json!("internal"), "radarr"), None);
    }
}
