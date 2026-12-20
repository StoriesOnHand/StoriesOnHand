//! Optional publisher provenance; never used to select series members.
//! Mirrors Python `bibliographies.py`.

use serde_json::{Value, json};

use crate::reading_identity::{person_matches, words};

/// Return reviewed publisher provenance only when series, member title, and author all match.
pub fn bibliography(item: &Value, option: &Value) -> Option<Value> {
    if option.get("ref").and_then(Value::as_str) != Some("hardcover:series:2716") {
        return None;
    }
    let record = json!({
        "title": "House of Night",
        "authors": ["P. C. Cast", "Kristin Cast"],
        "titles": ["Marked", "Betrayed", "Chosen", "Untamed", "Hunted", "Tempted",
                   "Burned", "Awakened", "Destined", "Hidden", "Revealed", "Redeemed"],
        "source": "https://us.macmillan.com/books/9781466882591/thehouseofnightseriesbooks112/",
        "verifiedAt": "2026-11-27"
    });
    let option_title = option.get("title").and_then(Value::as_str).unwrap_or("");
    if words(option_title) != words(record["title"].as_str().unwrap()) {
        return None;
    }
    let item_title = words(item.get("title").and_then(Value::as_str).unwrap_or(""));
    if !record["titles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|title| words(title.as_str().unwrap()) == item_title)
    {
        return None;
    }
    let item_authors = item
        .get("authors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let record_authors = record["authors"].as_array().unwrap();
    if !item_authors
        .iter()
        .any(|a| record_authors.iter().any(|b| person_matches(a, b)))
    {
        return None;
    }
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bibliography_requires_series_title_member_and_author() {
        let item = json!({"title": "Marked", "authors": ["P.C. Cast"]});
        let option = json!({"ref": "hardcover:series:2716", "title": "House of Night"});
        let record = bibliography(&item, &option).unwrap();
        assert_eq!(record["verifiedAt"], "2026-11-27");
        assert!(
            bibliography(
                &json!({"title": "Unknown", "authors": ["P. C. Cast"]}),
                &option
            )
            .is_none()
        );
        assert!(
            bibliography(
                &json!({"title": "Marked", "authors": ["Someone Else"]}),
                &option
            )
            .is_none()
        );
    }
}
