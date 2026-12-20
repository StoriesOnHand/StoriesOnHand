//! An editorial starting shelf with rights links, not an unverified file index.
//! Mirrors Python `free_sources.py`. Links open the publisher's own download page.
use serde_json::{json, Value};

pub const STANDARD: &str = "https://standardebooks.org";
pub const BLENDER_LICENSE: &str = "https://creativecommons.org/licenses/by/3.0/";

fn book(slug: &str, title: &str, author: &str, year: i64, description: &str) -> Value {
    json!({
        "id": format!("standard:{slug}"),
        "kind": "book",
        "title": title,
        "authors": [author],
        "year": year,
        "language": "en",
        "description": description,
        "source": "Standard Ebooks",
        "sourceUrl": format!("{STANDARD}/ebooks/{slug}"),
        "rightsUrl": format!("{STANDARD}/uncopyright"),
        "rightsLabel": "Public domain in the United States",
        "rightsRegion": "US",
        "attribution": format!("{author}; ebook edition by Standard Ebooks"),
        "cover": format!("/assets/free-covers/{}.jpg", slug.replace('/', "_")),
        "actionLabel": "Get the ebook",
        "format": "EPUB and other reader formats"
    })
}

fn blender(
    id: &str,
    title: &str,
    year: i64,
    description: &str,
    source_url: &str,
    rights_url: &str,
    attribution: &str,
) -> Value {
    json!({
        "id": format!("blender:{id}"),
        "kind": "movie",
        "title": title,
        "authors": ["Blender Foundation"],
        "year": year,
        "language": "en",
        "description": description,
        "source": "Blender Foundation",
        "sourceUrl": source_url,
        "cover": format!("/assets/free-covers/{id}.jpg"),
        "rightsUrl": rights_url,
        "licenseUrl": BLENDER_LICENSE,
        "rightsLabel": "Creative Commons Attribution 3.0",
        "rightsRegion": "License terms apply",
        "attribution": attribution,
        "actionLabel": "Watch or download",
        "format": "Animated short · Official download options"
    })
}

pub fn offers() -> Vec<Value> {
    vec![
        book("jane-austen/pride-and-prejudice", "Pride and Prejudice", "Jane Austen", 1813, "Family expectations, first impressions, and a romance that refuses to go smoothly."),
        book("mary-shelley/frankenstein", "Frankenstein", "Mary Shelley", 1818, "A scientist creates life, then struggles with his responsibility to it."),
        book("bram-stoker/dracula", "Dracula", "Bram Stoker", 1897, "Letters and journals trace a vampire’s journey from Transylvania to England."),
        book("h-g-wells/the-time-machine", "The Time Machine", "H. G. Wells", 1895, "A traveller visits humanity’s distant future."),
        book("h-g-wells/the-war-of-the-worlds", "The War of the Worlds", "H. G. Wells", 1898, "An invasion changes ordinary life in Victorian England."),
        book("arthur-conan-doyle/a-study-in-scarlet", "A Study in Scarlet", "Arthur Conan Doyle", 1887, "The first case that brings Sherlock Holmes and Dr. Watson together."),
        book("lewis-carroll/alices-adventures-in-wonderland", "Alice’s Adventures in Wonderland", "Lewis Carroll", 1865, "A curious child follows a rabbit into a world of impossible rules."),
        book("l-frank-baum/the-wonderful-wizard-of-oz", "The Wonderful Wizard of Oz", "L. Frank Baum", 1900, "Dorothy and her companions follow a yellow brick road in search of home."),
        blender("big-buck-bunny", "Big Buck Bunny", 2008, "An animated short about a gentle rabbit and three troublesome woodland neighbours.", "https://peach.blender.org/download/", "https://peach.blender.org/about/", "© 2008 Blender Foundation / www.bigbuckbunny.org · CC BY 3.0"),
        blender("sintel", "Sintel", 2010, "A young woman searches for a dragon she once befriended.", "https://durian.blender.org/download/", "https://durian.blender.org/about/", "© 2010 Blender Foundation / durian.blender.org · CC BY 3.0"),
    ]
}

pub fn catalog(query: &str, kind: &str) -> Result<Vec<Value>, String> {
    if !matches!(kind, "all" | "book" | "movie") {
        return Err("Choose books, movies, or both.".to_string());
    }
    if query.chars().count() > 150 {
        return Err("Keep the search under 150 characters.".to_string());
    }
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    let mut items = Vec::new();
    for offer in offers() {
        let offer_kind = offer["kind"].as_str().unwrap_or("").to_string();
        if kind != "all" && offer_kind.as_str() != kind {
            continue;
        }
        let mut haystack = String::new();
        haystack.push_str(offer["title"].as_str().unwrap_or(""));
        if let Some(authors) = offer["authors"].as_array() {
            for a in authors {
                haystack.push(' ');
                haystack.push_str(a.as_str().unwrap_or(""));
            }
        }
        haystack.push(' ');
        haystack.push_str(offer["source"].as_str().unwrap_or(""));
        let haystack = haystack.to_lowercase();
        if !terms.iter().all(|term| haystack.contains(term)) {
            continue;
        }
        let id = offer["id"].as_str().unwrap_or("").to_string();
        let mut item = offer;
        item["provider"] = json!("free-source");
        item["providerId"] = json!(id);
        item["ref"] = json!(format!("free-source:{offer_kind}:{id}"));
        items.push(item);
    }
    Ok(items)
}

pub fn response(items: Vec<Value>) -> Value {
    json!({
        "items": items,
        "curated": true,
        "automaticImports": false,
        "message": "Read and watch through the original publisher. No subscription needed.",
        "rightsNote": "Public-domain status varies by country. Follow the linked rights statement and keep any required credits. Free to stream does not mean free to download.",
        "audienceNote": "Free does not mean suitable for every age. Your account’s content restrictions still apply."
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_filters_by_kind_and_terms() {
        let all = catalog("", "all").unwrap();
        assert_eq!(all.len(), 10);
        let books = catalog("shelley", "book").unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0]["ref"], "free-source:book:standard:mary-shelley/frankenstein");
        assert_eq!(books[0]["providerId"], "standard:mary-shelley/frankenstein");
        assert!(catalog("bunny", "book").unwrap().is_empty());
        assert_eq!(catalog("blender", "movie").unwrap().len(), 2);
        assert!(catalog("", "music").is_err());
        assert!(catalog(&"x".repeat(151), "all").is_err());
        assert_eq!(all[0]["cover"], "/assets/free-covers/jane-austen_pride-and-prejudice.jpg");
    }
}
