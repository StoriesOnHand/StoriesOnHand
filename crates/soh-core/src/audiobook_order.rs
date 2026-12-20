//! Conservative disc/track sequencing for audiobook files from one recording.
//! Mirrors Python `audiobook_order.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;
use serde_json::Value;

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        v => v.to_string(),
    }
}

fn number(value: &str) -> Option<(u32, Option<u32>)> {
    let captures = Regex::new(r"^([0-9]{1,3})(?:/([0-9]{1,3}))?$")
        .unwrap()
        .captures(value)?;
    Some((
        captures[1].parse().ok()?,
        captures.get(2).and_then(|m| m.as_str().parse().ok()),
    ))
}

fn tags(record: &Value) -> BTreeMap<String, String> {
    record
        .get("format")
        .and_then(|v| v.get("tags"))
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.to_lowercase(), text(v))).collect())
        .unwrap_or_default()
}

pub fn consecutive(pairs: &[(u32, u32)]) -> bool {
    let mut discs: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(disc, track) in pairs {
        discs.entry(disc).or_default().push(track);
    }
    if discs.is_empty() || discs.keys().copied().ne(1..=discs.len() as u32) {
        return false;
    }
    discs.values_mut().all(|tracks| {
        tracks.sort_unstable();
        tracks.iter().copied().eq(1..=tracks.len() as u32)
    })
}

/// Return disc/track identities in input order, or an empty vector if not proven.
pub fn tagged_order(records: &[Value]) -> Vec<(u32, u32)> {
    let mut pairs = Vec::new();
    let mut disc_totals = BTreeSet::new();
    let mut track_totals: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for record in records {
        let values = tags(record);
        let Some((disc, disc_total)) =
            number(values.get("disc").map(String::as_str).unwrap_or("1"))
        else {
            return vec![];
        };
        let Some((track, track_total)) = values.get("track").and_then(|v| number(v)) else {
            return vec![];
        };
        pairs.push((disc, track));
        if let Some(total) = disc_total {
            disc_totals.insert(total);
        }
        if let Some(total) = track_total {
            track_totals.entry(disc).or_default().insert(total);
        }
    }
    if !consecutive(&pairs) {
        return vec![];
    }
    let mut counts = BTreeMap::new();
    for (disc, _) in &pairs {
        *counts.entry(*disc).or_insert(0u32) += 1;
    }
    if !disc_totals.is_empty() && disc_totals != BTreeSet::from([counts.len() as u32]) {
        return vec![];
    }
    if track_totals
        .iter()
        .any(|(disc, totals)| *totals != BTreeSet::from([counts[disc]]))
    {
        return vec![];
    }
    pairs
}

pub fn path_sequence<R: AsRef<Path>, P: AsRef<Path>>(group: &[(R, P)]) -> Vec<(u32, u32)> {
    let part =
        Regex::new(r"(?i)^(?:(part|track|chapter)[ ._-]+)?([0-9]{1,3})(?:[ ._-]+.+)?$").unwrap();
    let disc_rx = Regex::new(r"(?i)^(?:disc|disk|cd)[ ._-]*([0-9]{1,3})$").unwrap();
    let inline_rx = Regex::new(
        r"(?i)^(?:disc|disk|cd)[ ._-]*([0-9]{1,3})[ ._-]+track[ ._-]*([0-9]{1,3})(?:[ ._-]+.+)?$",
    )
    .unwrap();
    let mut scopes = BTreeSet::new();
    let mut pairs = Vec::new();
    let mut folders: BTreeMap<u32, String> = BTreeMap::new();
    for (root, path) in group {
        let root = root.as_ref();
        let path = path.as_ref();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        let folder_name = parent.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let inline = inline_rx.captures(stem);
        let folder = disc_rx.captures(folder_name);
        let part_match = part.captures(stem);
        let pair;
        if let Some(c) = inline.filter(|_| folder.is_none()) {
            scopes.insert(format!("{}\0{}\0inline", root.display(), parent.display()));
            pair = (c[1].parse().unwrap(), c[2].parse().unwrap());
        } else if let Some(c) = part_match {
            let family = c
                .get(1)
                .map(|m| m.as_str().to_lowercase())
                .unwrap_or_default();
            let (scope_parent, layout, disc) = if let Some(f) = folder {
                (
                    parent.parent().unwrap_or_else(|| Path::new("")),
                    "folders",
                    f[1].parse().unwrap(),
                )
            } else {
                (parent, "flat", 1)
            };
            scopes.insert(format!(
                "{}\0{}\0{}\0{}",
                root.display(),
                scope_parent.display(),
                layout,
                family
            ));
            pair = (disc, c[2].parse().unwrap());
            if layout == "folders" {
                let folder_text = parent.to_string_lossy().into_owned();
                if folders.get(&disc).is_some_and(|old| old != &folder_text) {
                    return vec![];
                }
                folders.insert(disc, folder_text);
            }
        } else {
            return vec![];
        }
        pairs.push(pair);
    }
    if scopes.len() != 1 || !consecutive(&pairs) {
        vec![]
    } else {
        pairs
    }
}

pub fn path_order<R: AsRef<Path>, P: AsRef<Path>>(group: &[(R, P)]) -> Vec<usize> {
    let pairs = path_sequence(group);
    let mut order: Vec<usize> = (0..pairs.len()).collect();
    order.sort_by_key(|index| pairs[*index]);
    order
}

pub fn agrees_with_tags(pairs: &[(u32, u32)], records: &[Value]) -> bool {
    if pairs.is_empty() || pairs.len() != records.len() {
        return false;
    }
    let mut counts = BTreeMap::new();
    for (disc, _) in pairs {
        *counts.entry(*disc).or_insert(0u32) += 1;
    }
    for ((disc, track), record) in pairs.iter().zip(records) {
        let values = tags(record);
        for (key, expected, total) in [
            ("disc", *disc, counts.len() as u32),
            ("track", *track, counts[disc]),
        ] {
            let Some(raw) = values.get(key) else { continue };
            let Some((actual, declared_total)) = number(raw) else {
                return false;
            };
            if actual != expected || declared_total.is_some_and(|v| v != total) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn tags_and_paths_are_ordered_only_when_complete() {
        let records = vec![
            json!({"format": {"tags": {"disc": "1/1", "track": "2/2"}}}),
            json!({"format": {"tags": {"disc": "1/1", "track": "1/2"}}}),
        ];
        assert_eq!(tagged_order(&records), vec![(1, 2), (1, 1)]);
        assert!(tagged_order(&[json!({"format": {"tags": {"track": "2/2"}}})]).is_empty());
        let group = vec![
            (
                PathBuf::from("/library"),
                PathBuf::from("/library/Book/Disc 1/Track 02.mp3"),
            ),
            (
                PathBuf::from("/library"),
                PathBuf::from("/library/Book/Disc 1/Track 01.mp3"),
            ),
        ];
        let pairs = path_sequence(&group);
        assert_eq!(pairs, vec![(1, 2), (1, 1)]);
        assert_eq!(path_order(&group), vec![1, 0]);
        assert!(agrees_with_tags(&pairs, &records));
    }

    #[test]
    fn rejects_gaps_mixed_layouts_and_conflicting_tags() {
        assert!(!consecutive(&[(1, 1), (1, 3)]));
        let mixed = vec![
            (PathBuf::from("/x"), PathBuf::from("/x/Disc 1 Track 1.mp3")),
            (PathBuf::from("/x"), PathBuf::from("/x/Track 2.mp3")),
        ];
        assert!(path_sequence(&mixed).is_empty());
        assert!(!agrees_with_tags(
            &[(1, 1)],
            &[json!({"format": {"tags": {"track": "2"}}})]
        ));
    }
}
